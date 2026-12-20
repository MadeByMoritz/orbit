// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Starting programs from desktop entries, detached and without a shell.

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Stdio;

use crate::apps::AppIndex;
use crate::basedir::{BaseDirs, Env};
use crate::desktop_entry::{find_program, DesktopEntry, ExecError};
use crate::mime::{GuessMode, MimeApps, MimeDb};

/// Variables that follow the settings while the desktop runs: the language
/// and the proxy.
const FOLLOWED: [&str; 10] = [
    "LANGUAGE",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "ORBIT_PROXY",
];

/// A fully resolved command, ready to start.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Command {
    /// Program name or path; looked up in `PATH` like `execvp`.
    pub program: String,
    /// Arguments after the program.
    pub args: Vec<String>,
    /// Working directory (`Path=` of the entry).
    pub working_dir: Option<PathBuf>,
    /// Variables to set in the child.
    pub env: Vec<(OsString, OsString)>,
    /// Variables to remove from the child.
    pub env_remove: Vec<OsString>,
}

impl Command {
    /// Builds a command from an argument vector (`argv[0]` is the program).
    pub fn from_argv(argv: Vec<String>) -> Option<Self> {
        let mut it = argv.into_iter();
        let program = it.next()?;
        Some(Self {
            program,
            args: it.collect(),
            ..Self::default()
        })
    }

    /// Hands on what the settings may have changed in `env` since this
    /// process was started.
    pub fn follow(&mut self, env: &Env) {
        for name in FOLLOWED {
            match env.get(name) {
                Some(value) => self.env.push((name.into(), value.into())),
                None => self.env_remove.push(name.into()),
            }
        }
    }

    /// Prepares the environment for XDG activation: the compositor hands out
    /// a token and the client presents it when mapping its first window.
    /// `DESKTOP_STARTUP_ID` carries the same token for X11 programs.
    pub fn set_activation_token(&mut self, token: &str) {
        self.env
            .retain(|(k, _)| k != "XDG_ACTIVATION_TOKEN" && k != "DESKTOP_STARTUP_ID");
        self.env.push(("XDG_ACTIVATION_TOKEN".into(), token.into()));
        self.env.push(("DESKTOP_STARTUP_ID".into(), token.into()));
        self.env_remove
            .retain(|k| k != "XDG_ACTIVATION_TOKEN" && k != "DESKTOP_STARTUP_ID");
    }
}

/// Error while preparing or starting a program.
#[derive(Debug)]
pub enum LaunchError {
    /// The `Exec` line is invalid.
    Exec(ExecError),
    /// The entry has no `Exec` and must be started over D-Bus activation;
    /// the value is the D-Bus name derived from the desktop file ID.
    NeedsDBusActivation(String),
    /// `Terminal=true`, but no terminal emulator was found.
    NoTerminal,
    /// The action does not exist.
    UnknownAction(String),
    /// Starting the process failed.
    Spawn(io::Error),
    /// There is no program for this type of file.
    NoProgram(String),
}

impl fmt::Display for LaunchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LaunchError::Exec(e) => write!(f, "{e}"),
            LaunchError::NeedsDBusActivation(n) => write!(f, "{n} needs D-Bus activation"),
            LaunchError::NoTerminal => write!(f, "no terminal emulator found"),
            LaunchError::UnknownAction(a) => write!(f, "unknown action {a}"),
            LaunchError::Spawn(e) => write!(f, "cannot start program: {e}"),
            LaunchError::NoProgram(kind) => write!(f, "no program for {kind}"),
        }
    }
}

impl std::error::Error for LaunchError {}

/// Options for building launch commands.
#[derive(Debug, Clone, Default)]
pub struct LaunchOptions {
    /// Terminal prefix for `Terminal=true` entries, e.g. `["foot"]` or
    /// `["xterm", "-e"]`. `None` means [`default_terminal`].
    pub terminal: Option<Vec<String>>,
    /// XDG activation token to pass on.
    pub activation_token: Option<String>,
}

/// Known terminal emulators and the arguments that precede the command.
const TERMINALS: &[(&str, &[&str])] = &[
    // The proposed freedesktop default terminal launcher comes first.
    ("xdg-terminal-exec", &[]),
    // The desktop's own one.
    ("komet", &["-e"]),
    ("foot", &[]),
    ("alacritty", &["-e"]),
    ("kitty", &[]),
    ("wezterm", &["start", "--"]),
    ("gnome-terminal", &["--"]),
    ("konsole", &["-e"]),
    ("xfce4-terminal", &["-x"]),
    ("x-terminal-emulator", &["-e"]),
    ("xterm", &["-e"]),
];

/// How to run a command in the terminal a desktop entry stands for.
pub fn terminal_of(entry: &DesktopEntry) -> Option<Vec<String>> {
    let program = entry.expand(&[]).ok()?.first()?.first()?.clone();
    let name = program.rsplit('/').next().unwrap_or(&program);
    let extra = TERMINALS
        .iter()
        .find(|(n, _)| *n == name)
        .map_or(&["-e"][..], |(_, a)| a);
    let mut out = vec![program.clone()];
    out.extend(extra.iter().map(|s| (*s).to_owned()));
    Some(out)
}

/// Finds a terminal emulator: `$TERMINAL` if set and known or installed,
/// otherwise the first installed one from a list of common emulators.
pub fn default_terminal(env: &Env) -> Option<Vec<String>> {
    if let Some(t) = env.get_str("TERMINAL") {
        let name = t.rsplit('/').next().unwrap_or(t);
        if find_program(t, env).is_some() {
            let extra = TERMINALS
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, a)| *a)
                .unwrap_or(&["-e"]);
            let mut v = vec![t.to_owned()];
            v.extend(extra.iter().map(|s| (*s).to_owned()));
            return Some(v);
        }
    }
    TERMINALS.iter().find_map(|(name, extra)| {
        find_program(name, env).map(|_| {
            let mut v = vec![(*name).to_owned()];
            v.extend(extra.iter().map(|s| (*s).to_owned()));
            v
        })
    })
}

/// The D-Bus well-known name of a `DBusActivatable` entry: its file ID
/// without the `.desktop` suffix.
pub fn dbus_name(entry: &DesktopEntry) -> Option<String> {
    entry
        .id
        .as_deref()
        .and_then(|id| id.strip_suffix(".desktop"))
        .map(str::to_owned)
}

/// Builds the commands that start `entry` (or one of its actions) with the
/// given files or URIs. Several commands result when the program accepts
/// only one file per invocation.
pub fn commands_for_entry(
    entry: &DesktopEntry,
    action: Option<&str>,
    targets: &[String],
    options: &LaunchOptions,
    env: &Env,
) -> Result<Vec<Command>, LaunchError> {
    let argvs = match action {
        Some(a) => {
            if !entry.actions.iter().any(|x| x.id == a) {
                return Err(LaunchError::UnknownAction(a.to_owned()));
            }
            entry.expand_action(a, targets)
        }
        None => entry.expand(targets),
    };
    let argvs = match argvs {
        Ok(v) => v,
        Err(ExecError::NoExec) if entry.dbus_activatable => {
            return Err(LaunchError::NeedsDBusActivation(
                dbus_name(entry).unwrap_or_default(),
            ))
        }
        Err(e) => return Err(LaunchError::Exec(e)),
    };
    let terminal = if entry.terminal {
        Some(match &options.terminal {
            Some(t) if !t.is_empty() => t.clone(),
            _ => default_terminal(env).ok_or(LaunchError::NoTerminal)?,
        })
    } else {
        None
    };
    let mut out = Vec::with_capacity(argvs.len());
    for argv in argvs {
        let full = match &terminal {
            Some(t) => t.iter().cloned().chain(argv).collect(),
            None => argv,
        };
        let mut cmd = Command::from_argv(full).ok_or(LaunchError::Exec(ExecError::Empty))?;
        cmd.working_dir = entry.working_dir.clone().filter(|d| d.is_dir());
        // A stale token inherited from our own start must never leak into a
        // child, or the compositor would refuse to focus its window.
        cmd.env_remove = vec!["XDG_ACTIVATION_TOKEN".into(), "DESKTOP_STARTUP_ID".into()];
        // The desktop can speak another language than the process that
        // starts the program grew up with.
        cmd.follow(env);
        if let Some(token) = &options.activation_token {
            cmd.set_activation_token(token);
        }
        out.push(cmd);
    }
    Ok(out)
}

/// Starts a command detached from the caller and returns its PID.
///
/// The child gets its own process group, so signals sent to the desktop
/// shell's group (Ctrl+C in a development terminal, a group kill on restart)
/// do not take launched applications down. Standard input is `/dev/null`.
/// A small thread waits for the child so it never lingers as a zombie, no
/// matter how long the caller lives.
pub fn spawn_detached(cmd: &Command) -> Result<u32, LaunchError> {
    let mut c = std::process::Command::new(&cmd.program);
    c.args(&cmd.args).stdin(Stdio::null()).process_group(0);
    if let Some(dir) = &cmd.working_dir {
        c.current_dir(dir);
    }
    for k in &cmd.env_remove {
        c.env_remove(k);
    }
    for (k, v) in &cmd.env {
        c.env(k, v);
    }
    let mut child = c.spawn().map_err(LaunchError::Spawn)?;
    let pid = child.id();
    let reaper = std::thread::Builder::new()
        .name("orbit-reap".into())
        .stack_size(64 * 1024)
        .spawn(move || {
            let _ = child.wait();
        });
    if let Err(e) = reaper {
        // Without a thread the child would become a zombie when it exits;
        // report it, the process itself is running fine.
        return Err(LaunchError::Spawn(e));
    }
    Ok(pid)
}

/// Only ordinary, argument-free desktop starts may use a Kryorbit grant.
/// The broker checks the encrypted binding before starting the pinned file.
fn approved_start(cmd: &mut Command, entry: &DesktopEntry, home: &std::path::Path) {
    if !entry.path.starts_with("/usr/share/applications") || entry.terminal || !cmd.args.is_empty()
    {
        return;
    }
    let binary = match cmd.program.as_str() {
        "/usr/bin/google-chrome-stable" | "/usr/bin/google-chrome" => "/opt/google/chrome/chrome",
        "/usr/bin/chromium" => "/usr/lib/chromium/chromium",
        path if path.starts_with("/usr/bin/")
            || path.starts_with("/opt/")
            || path.starts_with("/usr/lib/") =>
        {
            path
        }
        _ => return,
    };
    let Some(label) = std::path::Path::new(binary)
        .file_name()
        .and_then(|n| n.to_str())
    else {
        return;
    };
    let file = home.join("kryorbit").join(format!("launch-{label}"));
    let Ok(metadata) = file.symlink_metadata() else {
        return;
    };
    if !metadata.is_file() || metadata.len() > 4096 {
        return;
    }
    let Ok(content) = std::fs::read_to_string(file) else {
        return;
    };
    let Some((id, expected)) = content.split_once('\n') else {
        return;
    };
    if expected != binary
        || id.len() != 32
        || !id
            .bytes()
            .all(|b| b.is_ascii_uppercase() || matches!(b, b'2'..=b'7'))
    {
        return;
    }
    cmd.args = vec!["--approved".into(), id.to_owned(), binary.to_owned()];
    cmd.program = "/usr/bin/kryorbit".into();
}

/// Builds and starts all commands for an entry. Returns the PIDs.
pub fn launch_entry(
    entry: &DesktopEntry,
    action: Option<&str>,
    targets: &[String],
    options: &LaunchOptions,
    env: &Env,
) -> Result<Vec<u32>, LaunchError> {
    let mut cmds = commands_for_entry(entry, action, targets, options, env)?;
    if action.is_none() && targets.is_empty() {
        let home = BaseDirs::from_env(env).data_home;
        for cmd in &mut cmds {
            approved_start(cmd, entry, &home);
        }
    }
    cmds.iter().map(spawn_detached).collect()
}

/// Opens a file with the program for its type, or the folder it is in if
/// there is none. Reads the programs and types anew, so not for a thread
/// that draws.
pub fn open_path(
    path: &std::path::Path,
    options: &LaunchOptions,
    env: &Env,
) -> Result<Vec<u32>, LaunchError> {
    let base = BaseDirs::from_process();
    let (db, index) = (MimeDb::load(&base), AppIndex::load(&base, env));
    let programs = MimeApps::load(&base, env);
    let meta = std::fs::metadata(path).map_err(LaunchError::Spawn)?;
    let kind = db.guess_path(path, &meta, GuessMode::NameThenContent);
    let (entry, target) = programs
        .default_app(&kind, &db, &index)
        .map(|entry| (entry, path))
        .or_else(|| {
            let entry = programs.default_app("inode/directory", &db, &index)?;
            Some((entry, path.parent()?))
        })
        .ok_or(LaunchError::NoProgram(kind))?;
    let target = crate::uri::path_to_uri(target).unwrap_or_default();
    launch_entry(entry, None, &[target], options, env)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::time::{Duration, Instant};

    fn entry(text: &str) -> DesktopEntry {
        DesktopEntry::parse(text.as_bytes(), Path::new("/a/x.desktop"), None).unwrap()
    }

    #[test]
    fn kryorbit_only_routes_the_registered_application() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("kryorbit");
        std::fs::create_dir(&dir).unwrap();
        let mut e=entry("[Desktop Entry]\nType=Application\nName=Example\nExec=/usr/bin/google-chrome-stable %U\n");
        e.path = "/usr/share/applications/google-chrome.desktop".into();
        let cmd = Command::from_argv(vec!["/usr/bin/google-chrome-stable".into()]).unwrap();
        let mut normal = cmd.clone();
        approved_start(&mut normal, &e, home.path());
        assert_eq!(normal, cmd);
        let id = "A".repeat(32);
        std::fs::write(
            dir.join("launch-chrome"),
            format!("{id}\n/opt/google/chrome/chrome"),
        )
        .unwrap();
        approved_start(&mut normal, &e, home.path());
        assert_eq!(normal.program, "/usr/bin/kryorbit");
        assert_eq!(normal.args[1], id);
        let mut other = cmd.clone();
        other.program = "/opt/unrelated/chrome".into();
        approved_start(&mut other, &e, home.path());
        assert_ne!(other.program, normal.program);
        let mut args = cmd.clone();
        args.args.push("--incognito".into());
        approved_start(&mut args, &e, home.path());
        assert_eq!(args.program, cmd.program);
    }

    #[test]
    fn terminal_wrapping_and_token() {
        let e = entry(
            "[Desktop Entry]\nType=Application\nName=Top\nExec=top -d 1\nTerminal=true\nPath=/\n",
        );
        let opts = LaunchOptions {
            terminal: Some(vec!["xterm".into(), "-e".into()]),
            activation_token: Some("tok".into()),
        };
        let cmds = commands_for_entry(&e, None, &[], &opts, &Env::default()).unwrap();
        assert_eq!(cmds.len(), 1);
        assert_eq!(cmds[0].program, "xterm");
        assert_eq!(cmds[0].args, vec!["-e", "top", "-d", "1"]);
        assert_eq!(cmds[0].working_dir.as_deref(), Some(Path::new("/")));
        assert!(cmds[0]
            .env
            .contains(&("XDG_ACTIVATION_TOKEN".into(), "tok".into())));
        assert!(!cmds[0].env_remove.contains(&"XDG_ACTIVATION_TOKEN".into()));
    }

    #[test]
    fn programs_follow_the_proxy_of_the_settings() {
        let e = entry("[Desktop Entry]\nType=Application\nName=Top\nExec=top\n");
        let env = Env::from_pairs([("https_proxy", "http://p:1")]);
        let cmds = commands_for_entry(&e, None, &[], &LaunchOptions::default(), &env).unwrap();
        assert!(cmds[0]
            .env
            .contains(&("https_proxy".into(), "http://p:1".into())));
        assert!(cmds[0].env_remove.contains(&"http_proxy".into()));
    }

    #[test]
    fn no_terminal_found() {
        let e = entry("[Desktop Entry]\nType=Application\nName=Top\nExec=top\nTerminal=true\n");
        let tmp = tempfile::tempdir().unwrap();
        let env = Env::from_pairs([("PATH", tmp.path().as_os_str())]);
        assert!(matches!(
            commands_for_entry(&e, None, &[], &LaunchOptions::default(), &env),
            Err(LaunchError::NoTerminal)
        ));
        let foot = tmp.path().join("foot");
        std::fs::write(&foot, "").unwrap();
        std::fs::set_permissions(&foot, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(default_terminal(&env).unwrap(), vec!["foot"]);
    }

    #[test]
    fn dbus_only_entry() {
        let mut e = entry("[Desktop Entry]\nType=Application\nName=D\nDBusActivatable=true\n");
        e.id = Some("org.example.D.desktop".into());
        match commands_for_entry(&e, None, &[], &LaunchOptions::default(), &Env::default()) {
            Err(LaunchError::NeedsDBusActivation(n)) => assert_eq!(n, "org.example.D"),
            other => panic!("unexpected {other:?}"),
        }
        assert!(matches!(
            commands_for_entry(
                &e,
                Some("nope"),
                &[],
                &LaunchOptions::default(),
                &Env::default()
            ),
            Err(LaunchError::UnknownAction(_))
        ));
    }

    #[test]
    fn spawn_runs_detached_without_shell() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = tmp.path().join("out file");
        // Spaces and quotes reach the program verbatim because no shell is involved.
        let cmd = Command {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                "printf '%s' \"$1\" > \"$2\"".into(),
                "sh".into(),
                "a 'b' \"c\"".into(),
                marker.to_string_lossy().into_owned(),
            ],
            working_dir: Some(tmp.path().to_path_buf()),
            ..Command::default()
        };
        let pid = spawn_detached(&cmd).unwrap();
        assert!(pid > 0);
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            if std::fs::read_to_string(&marker).is_ok_and(|s| s.starts_with("a 'b' \"c\"")) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let text = std::fs::read_to_string(&marker).unwrap();
        assert!(text.starts_with("a 'b' \"c\""));
        // The child is reaped by the helper thread: after it exited, the
        // PID no longer exists as a zombie of ours.
        let proc_stat = format!("/proc/{pid}/stat");
        let start = Instant::now();
        while Path::new(&proc_stat).exists() && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!Path::new(&proc_stat).exists(), "child left a zombie");
    }

    #[test]
    fn spawn_missing_program_fails() {
        let cmd = Command::from_argv(vec!["/nonexistent/program-xyz".into()]).unwrap();
        assert!(matches!(spawn_detached(&cmd), Err(LaunchError::Spawn(_))));
    }
}
