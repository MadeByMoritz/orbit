// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! `orbit-session`: the program a login starts.
//!
//! 1. Session environment (desktop name, theme defaults, environment.d via
//!    the systemd user manager), GTK 4 style sheet for new users.
//! 2. Start the compositor and wait for its IPC socket; learn
//!    `WAYLAND_DISPLAY` and `DISPLAY` from it and hand them to systemd
//!    --user and D-Bus activation.
//! 3. Start the shell parts from `session.toml` (missing programs are
//!    skipped with a log line) and the XDG autostart entries.
//! 4. Supervise: a crashed shell part comes back with growing delay; the
//!    compositor and the windows are not touched. When the compositor
//!    ends, everything ends. SIGTERM, SIGINT and SIGHUP ask the compositor
//!    to log out politely (`logout`).
//!
//! Children are watched through pidfds and signals through a signalfd, so
//! the session sleeps in one `poll` and never polls on a timer.

use std::collections::{BTreeMap, HashMap};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use orbit_ipc::client::Client as Ipc;
use orbit_ipc::{Request, StateData};
use orbit_session::bus::Bus;
use orbit_session::supervise::{Exit, Policy, Restart, Supervisor};
use orbit_session::{config, env, files, leftovers};
use orbit_settings::{language, DesktopSettings, Store};
use orbit_xdg::{BaseDirs, Env};
use rustix::event::{poll, PollFd, PollFlags};
use rustix::process::{pidfd_open, Pid, PidfdFlags};
use tracing::{error, info, warn};
use tracing_subscriber::prelude::*;

/// MoritzEdit, the editor of PinkStarOS.
const EDITOR: &str = "mzed";

/// Started over D-Bus for this session; they hold its display.
const DESKTOP_SERVICES: &[&str] = &[
    "xdg-desktop-portal.service",
    "xdg-desktop-portal-gtk.service",
    "orbit-portal.service",
    KEYRING,
];
/// Kryorbit has to answer before the first program asks for its keys.
const KEYRING: &str = "kryorbit.service";

const SIGNALS: [libc::c_int; 3] = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP];

fn init_logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let journal = std::env::var_os("JOURNAL_STREAM")
        .is_some()
        .then(|| tracing_journald::layer().ok())
        .flatten();
    match journal {
        Some(layer) => tracing_subscriber::registry()
            .with(filter)
            .with(layer)
            .init(),
        None => tracing_subscriber::registry()
            .with(filter)
            .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
            .init(),
    }
}

fn signal_set() -> libc::sigset_t {
    // SAFETY: sigemptyset/sigaddset only write into the local set.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for s in SIGNALS {
            libc::sigaddset(&mut set, s);
        }
        set
    }
}

/// Block the termination signals and read them from a signalfd instead.
fn signal_fd() -> Result<OwnedFd, String> {
    let set = signal_set();
    // SAFETY: the set is initialised; blocking happens before any thread
    // that could miss it is started. signalfd returns a new descriptor
    // that is owned below.
    unsafe {
        if libc::sigprocmask(libc::SIG_BLOCK, &set, std::ptr::null_mut()) != 0 {
            return Err("cannot block signals".into());
        }
        let fd = libc::signalfd(-1, &set, libc::SFD_CLOEXEC | libc::SFD_NONBLOCK);
        if fd < 0 {
            return Err("cannot create a signalfd".into());
        }
        Ok(std::os::fd::FromRawFd::from_raw_fd(fd))
    }
}

/// Drain the signalfd; true if a termination signal arrived.
fn read_signals(fd: &OwnedFd) -> bool {
    let mut buf = [0u8; 128];
    let mut got = false;
    while let Ok(n) = rustix::io::read(fd, &mut buf) {
        if n == 0 {
            break;
        }
        got = true;
    }
    got
}

fn find_program(program: &str, path: Option<&str>) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let ok = |p: &std::path::Path| {
        p.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if program.contains('/') {
        let p = PathBuf::from(program);
        return ok(&p).then_some(p);
    }
    std::env::split_paths(path?)
        .map(|d| d.join(program))
        .find(|p| ok(p))
}

struct Session {
    env: BTreeMap<String, String>,
    children: HashMap<i32, (Child, OwnedFd)>,
}

impl Session {
    fn path(&self) -> Option<String> {
        self.env
            .get("PATH")
            .cloned()
            .or_else(|| std::env::var("PATH").ok())
    }

    fn spawn(&mut self, argv: &[String]) -> Result<i32, String> {
        let (program, args) = argv.split_first().ok_or("empty command")?;
        let mut cmd = Command::new(program);
        cmd.args(args)
            .envs(&self.env)
            .stdin(Stdio::null())
            .process_group(0);
        let set = signal_set();
        // SAFETY: runs in the child between fork and exec; sigprocmask is
        // async-signal-safe and only unblocks what the session blocked.
        unsafe {
            cmd.pre_exec(move || {
                libc::sigprocmask(libc::SIG_UNBLOCK, &set, std::ptr::null_mut());
                Ok(())
            });
        }
        let child = cmd.spawn().map_err(|e| format!("{program}: {e}"))?;
        let pid = child.id() as i32;
        let fd = Pid::from_raw(pid)
            .ok_or("bad pid")
            .and_then(|p| pidfd_open(p, PidfdFlags::empty()).map_err(|_| "pidfd_open failed"))
            .map_err(|e| format!("{program}: {e}"))?;
        self.children.insert(pid, (child, fd));
        Ok(pid)
    }

    /// Reap a child whose pidfd became readable.
    fn reap(&mut self, pid: i32) -> Option<Exit> {
        let (mut child, _) = self.children.remove(&pid)?;
        match child.wait() {
            Ok(status) if status.success() => Some(Exit::Success),
            Ok(status) => {
                warn!(pid, %status, "process ended");
                Some(Exit::Failure)
            }
            Err(_) => Some(Exit::Failure),
        }
    }

    fn signal_all(&self, signal: rustix::process::Signal, except: i32) {
        for pid in self.children.keys().copied().filter(|p| *p != except) {
            if let Some(p) = Pid::from_raw(pid) {
                let _ = rustix::process::kill_process(p, signal);
            }
        }
    }
}

fn ipc_state(socket: &std::path::Path) -> Option<StateData> {
    let mut c = Ipc::connect(socket).ok()?;
    let r = c.request(&Request::State).ok()?;
    serde_json::from_value(r.data?).ok()
}

fn main() -> ExitCode {
    orbit_cli::standard!();
    init_logging();
    match run() {
        Ok(code) => code,
        Err(e) => {
            error!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode, String> {
    let signals = signal_fd()?;
    let base = BaseDirs::from_process();
    let (cfg, warning) = config::load(config::find(&base).as_deref());
    if let Some(w) = warning {
        warn!("{w}");
    }

    // Environment.
    let bus = Bus::connect();
    let manager_env = bus
        .as_ref()
        .map(Bus::manager_environment)
        .unwrap_or_default();
    let current: BTreeMap<String, String> = std::env::vars().collect();
    let mut session = Session {
        env: env::changes(&current, &manager_env),
        children: HashMap::new(),
    };
    // The editor programs in the terminal open (git, sudoedit, crontab).
    for name in ["EDITOR", "VISUAL"] {
        let missing = !current.contains_key(name) && !session.env.contains_key(name);
        if missing && find_program(EDITOR, session.path().as_deref()).is_some() {
            session.env.insert(name.to_owned(), EDITOR.to_owned());
        }
    }
    let store = Store::from_base(&base);
    let mut language_watch = store.watch().map_err(|e| warn!("locale watch: {e}")).ok();
    let desktop = store.load::<DesktopSettings>().value;
    let mut selected = desktop.locale.language;
    let wanted = language::variable(desktop.locale.language);
    if !wanted.is_empty() {
        session
            .env
            .insert(language::VARIABLE.to_owned(), wanted.to_owned());
    }
    // The manager may still have a proxy of the session before.
    let before = manager_env.iter().filter_map(|line| line.split_once('='));
    let own = current.iter().map(|(k, v)| (k.as_str(), v.as_str()));
    let all = Env::from_pairs(before.chain(own));
    if desktop.proxy.concerns(&all) {
        for (name, value) in desktop.proxy.variables() {
            session.env.insert(name.to_owned(), value);
        }
    }
    match files::install_gtk4_css(&base) {
        Ok(Some(path)) => info!(path = %path.display(), "GTK 4 style sheet installed"),
        Ok(None) => {}
        Err(e) => warn!("GTK 4 style sheet not installed: {e}"),
    }

    // Compositor.
    let comp_program = cfg.compositor.first().cloned().unwrap_or_default();
    if find_program(&comp_program, session.path().as_deref()).is_none() {
        return Err(format!("compositor '{comp_program}' not found"));
    }
    let comp_pid = session.spawn(&cfg.compositor)?;
    info!(pid = comp_pid, "compositor started");
    let socket = session
        .env
        .get(orbit_ipc::SOCKET_ENV)
        .map(PathBuf::from)
        .or_else(orbit_ipc::socket_path)
        .ok_or("XDG_RUNTIME_DIR is not set")?;
    let deadline = Instant::now() + Duration::from_secs(20);
    let state = loop {
        if let Some(state) = ipc_state(&socket) {
            break state;
        }
        let gone = session
            .children
            .get_mut(&comp_pid)
            .is_none_or(|(c, _)| matches!(c.try_wait(), Ok(Some(_))));
        if gone || Instant::now() > deadline {
            return Err("the compositor did not start".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let mut exported = vec![
        ("WAYLAND_DISPLAY".to_owned(), state.wayland_display.clone()),
        (
            orbit_ipc::SOCKET_ENV.to_owned(),
            socket.to_string_lossy().into_owned(),
        ),
    ];
    // XWayland comes up right after the first frame.
    let x_deadline = Instant::now() + Duration::from_secs(5);
    let mut x_display = state.xwayland_display;
    while x_display.is_none() && Instant::now() < x_deadline {
        std::thread::sleep(Duration::from_millis(50));
        x_display = ipc_state(&socket).and_then(|s| s.xwayland_display);
    }
    if let Some(n) = x_display {
        exported.push(("DISPLAY".to_owned(), format!(":{n}")));
    }
    for (k, v) in &exported {
        session.env.insert(k.clone(), v.clone());
    }
    if let Some(bus) = &bus {
        let mut vars: Vec<(String, String)> = env::EXPORTED
            .iter()
            .filter(|k| **k != language::VARIABLE)
            .filter_map(|k| session.env.get(*k).map(|v| ((*k).to_owned(), v.clone())))
            .collect();
        vars.push((
            language::VARIABLE.into(),
            language::activation_language(selected).into(),
        ));
        bus.export(&vars);
        bus.start(KEYRING, Duration::from_secs(10));
    }

    // Shell parts.
    let path = session.path();
    let mut parts: Vec<(String, Vec<String>, Restart)> = Vec::new();
    for part in &cfg.parts {
        let program = part.command.first().map(String::as_str).unwrap_or("");
        if find_program(program, path.as_deref()).is_some() {
            parts.push((part.name.clone(), part.command.clone(), part.restart));
        } else {
            warn!(part = %part.name, %program, "not installed, skipped");
        }
    }
    let names: Vec<(String, Restart)> = parts.iter().map(|(n, _, r)| (n.clone(), *r)).collect();
    let mut sup = Supervisor::new(Policy::default(), &names, Instant::now());

    if cfg.autostart {
        let xdg_env = Env::from_pairs(
            std::env::vars()
                .chain(session.env.iter().map(|(k, v)| (k.clone(), v.clone())))
                .collect::<Vec<_>>(),
        );
        for (name, argv) in files::autostart(&base, &xdg_env) {
            match session.spawn(&argv) {
                Ok(pid) => info!(entry = %name, pid, "autostart"),
                Err(e) => warn!(entry = %name, "autostart failed: {e}"),
            }
        }
    }

    // Supervision.
    let mut comp_status = None;
    let mut logout_sent = false;
    let mut stop_deadline: Option<Instant> = None;
    loop {
        let now = Instant::now();
        for i in sup.due(now) {
            let Some((name, argv, _)) = parts.get(i).cloned() else {
                continue;
            };
            match session.spawn(&argv) {
                Ok(pid) => {
                    info!(part = %name, pid, "started");
                    sup.started(i, pid, now);
                }
                Err(e) => {
                    warn!(part = %name, "cannot start: {e}");
                    sup.start_failed(i, now);
                }
            }
        }
        if comp_status.is_some() && session.children.is_empty() {
            break;
        }
        if let Some(at) = stop_deadline {
            if now >= at {
                warn!("parts did not end, killing them");
                session.signal_all(rustix::process::Signal::KILL, -1);
                stop_deadline = None;
            }
        }
        let wake = [sup.next_deadline(), stop_deadline]
            .into_iter()
            .flatten()
            .min();
        let timeout = wake.map(|at| {
            let d = at.saturating_duration_since(Instant::now());
            rustix::event::Timespec {
                tv_sec: d.as_secs() as _,
                tv_nsec: d.subsec_nanos() as _,
            }
        });
        let pids: Vec<i32> = session.children.keys().copied().collect();
        let mut fds: Vec<PollFd<'_>> = Vec::with_capacity(pids.len() + 1);
        fds.push(PollFd::new(&signals, PollFlags::IN));
        for pid in &pids {
            if let Some((_, fd)) = session.children.get(pid) {
                fds.push(PollFd::from_borrowed_fd(fd.as_fd(), PollFlags::IN));
            }
        }
        let language_index = fds.len();
        if let Some(watch) = &language_watch {
            fds.push(PollFd::new(watch, PollFlags::IN));
        }
        match poll(&mut fds, timeout.as_ref()) {
            Ok(_) | Err(rustix::io::Errno::INTR) => {}
            Err(e) => return Err(format!("poll: {e}")),
        }
        let ready: Vec<bool> = fds.iter().map(|f| !f.revents().is_empty()).collect();
        drop(fds);
        if ready.get(language_index) == Some(&true) {
            if let Some(watch) = &mut language_watch {
                if watch
                    .dispatch()
                    .iter()
                    .any(|change| change.file == "desktop.toml")
                {
                    let next = store.load::<DesktopSettings>().value.locale.language;
                    if selected != next {
                        selected = next;
                        session
                            .env
                            .insert(language::VARIABLE.into(), language::variable(next).into());
                        if let Some(bus) = &bus {
                            bus.export(&[(
                                language::VARIABLE.into(),
                                language::activation_language(next).into(),
                            )]);
                        }
                    }
                }
            }
        }
        if ready.first().copied().unwrap_or(false) && read_signals(&signals) && !logout_sent {
            logout_sent = true;
            info!("asked to end, logging out");
            let sent = Ipc::connect(&socket).and_then(|mut c| {
                c.request(&Request::Action {
                    action: "logout".into(),
                })
            });
            if sent.is_err() {
                if let Some(p) = Pid::from_raw(comp_pid) {
                    let _ = rustix::process::kill_process(p, rustix::process::Signal::TERM);
                }
            }
        }
        let now = Instant::now();
        for (pid, ready) in pids.iter().zip(ready.iter().skip(1)) {
            if !ready {
                continue;
            }
            let Some(exit) = session.reap(*pid) else {
                continue;
            };
            if *pid == comp_pid {
                info!(?exit, "compositor ended, ending the session");
                comp_status = Some(exit);
                sup.stopping = true;
                session.signal_all(rustix::process::Signal::TERM, -1);
                stop_deadline = Some(now + Duration::from_secs(3));
                continue;
            }
            if let Some((i, again)) = sup.exited(*pid, exit, now) {
                let name = parts.get(i).map(|p| p.0.as_str()).unwrap_or("?");
                match again {
                    Some(at) => warn!(
                        part = %name,
                        in_ms = at.saturating_duration_since(now).as_millis() as u64,
                        "ended, restarting"
                    ),
                    None => info!(part = %name, "ended"),
                }
            }
        }
    }
    if let Some(bus) = &bus {
        let original = manager_env.iter().find_map(|s| s.strip_prefix("LANGUAGE="));
        bus.export(&[(
            language::VARIABLE.into(),
            original.unwrap_or_default().into(),
        )]);
        bus.unexport(env::EXPORTED);
        if let Some(value) = original {
            bus.export(&[(language::VARIABLE.into(), value.into())]);
        }
        bus.stop(DESKTOP_SERVICES);
    }
    leftovers::end();
    info!("session ended");
    Ok(match comp_status {
        Some(Exit::Success) => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    })
}
