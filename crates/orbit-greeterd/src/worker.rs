// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The session worker: one root process per login attempt or session.
//!
//! The daemon starts `orbit-greeterd --worker` with a socket pair on
//! stdin. The worker owns the PAM handle for its whole life, because
//! `pam_systemd` registers the process that calls `pam_open_session` as the
//! session leader with logind; doing that in the daemon itself would move
//! the daemon into the user's session. Sequence:
//!
//! 1. `Start`: `pam_start`, PAM items and `XDG_*` variables, then the
//!    conversation (forwarded to the daemon) unless it is the greeter.
//! 2. `Launch`: `initgroups`, `pam_setcred`, `pam_open_session`, fork the
//!    session with `setsid`, `setgid`, `setuid` and the login shell.
//! 3. Wait for the session, `pam_close_session`, `pam_setcred(DELETE)`,
//!    `pam_end`, exit.

use std::ffi::CString;
use std::fs::File;
use std::io;
use std::os::fd::AsFd;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use orbit_auth::flow::{self, FlowOptions};
use orbit_auth::pam::{ConvError, Converse, CredAction, Item, MockPam, Pam, PamFactory};
use orbit_auth::protocol::LineReader;
use orbit_auth::users::{self, Passwd};
use orbit_auth::Secret;

use crate::look;
use crate::wire::{self, FromWorker, LaunchSpec, SessionClass, StartSpec, ToWorker};

/// Grace period between SIGTERM and SIGKILL when stopping a session.
const KILL_GRACE: Duration = Duration::from_secs(5);

/// Failure delay of the mock backend in test mode.
pub const TEST_FAIL_DELAY: Duration = Duration::from_millis(500);

/// Default `PATH` for sessions; the login shell profile usually extends it.
const USER_PATH: &str = "/usr/local/bin:/usr/bin:/bin:/usr/local/games:/usr/games";

/// The worker's end of the socket pair. Reading and writing have their
/// own locks: the terminate watcher blocks in a read while the main thread
/// still reports the session end.
struct Channel {
    reader: Mutex<LineReader<UnixStream>>,
    writer: Mutex<UnixStream>,
}

impl Channel {
    fn send(&self, msg: &FromWorker) -> io::Result<()> {
        let mut w = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        wire::send(&mut *w, msg)
    }

    fn recv(&self) -> io::Result<Option<ToWorker>> {
        let mut r = self.reader.lock().unwrap_or_else(PoisonError::into_inner);
        wire::recv(&mut r)
    }
}

type Shared = Arc<Channel>;

/// PAM conversation over the daemon channel.
struct WorkerConv {
    ch: Shared,
}

impl Converse for WorkerConv {
    fn prompt(&mut self, echo: bool, text: &str) -> Result<Secret, ConvError> {
        self.ch
            .send(&FromWorker::Prompt {
                echo,
                text: text.to_owned(),
            })
            .map_err(|_| ConvError)?;
        match self.ch.recv() {
            Ok(Some(ToWorker::Answer { response })) => Ok(response),
            // Cancel, Terminate, a protocol error or a vanished daemon all
            // end the conversation.
            _ => Err(ConvError),
        }
    }

    fn info(&mut self, text: &str) -> Result<(), ConvError> {
        self.ch
            .send(&FromWorker::Info {
                text: text.to_owned(),
            })
            .map_err(|_| ConvError)
    }

    fn error(&mut self, text: &str) -> Result<(), ConvError> {
        self.ch
            .send(&FromWorker::Error {
                text: text.to_owned(),
            })
            .map_err(|_| ConvError)
    }
}

/// True for shells that understand `-l -c 'exec "$@"'`.
pub fn is_posix_shell(shell: &Path) -> bool {
    matches!(
        shell.file_name().and_then(|n| n.to_str()),
        Some("sh" | "bash" | "dash" | "zsh" | "ksh" | "mksh" | "ash" | "yash")
    )
}

/// Runs `command` through the user's login shell so that `/etc/profile`
/// and `~/.profile` set up the environment, then `exec`s the command
/// (the shell does not stay around). Non-POSIX shells get `/bin/sh`.
pub fn login_shell_argv(shell: &Path, command: &[String]) -> Vec<String> {
    let sh = if is_posix_shell(shell) {
        shell.to_string_lossy().into_owned()
    } else {
        "/bin/sh".to_owned()
    };
    let mut argv = vec![
        sh,
        "-l".to_owned(),
        "-c".to_owned(),
        "exec \"$@\"".to_owned(),
        "orbit-session".to_owned(),
    ];
    argv.extend(command.iter().cloned());
    argv
}

/// Environment of the session: basics from the account, then everything
/// PAM collected (`pam_env`, `pam_systemd`), then the launch extras.
pub fn session_env(
    pw: &Passwd,
    pam_env: &[(String, String)],
    extra: &[(String, String)],
) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = vec![
        ("HOME".into(), pw.home.to_string_lossy().into_owned()),
        ("USER".into(), pw.name.clone()),
        ("LOGNAME".into(), pw.name.clone()),
        ("SHELL".into(), pw.shell.to_string_lossy().into_owned()),
        ("PATH".into(), USER_PATH.into()),
    ];
    for (k, v) in pam_env.iter().chain(extra) {
        env.retain(|(ek, _)| ek != k);
        env.push((k.clone(), v.clone()));
    }
    env
}

/// The `XDG_*` variables `pam_systemd` reads when registering the session.
pub fn logind_env(spec: &StartSpec) -> Vec<(String, String)> {
    let mut env = vec![
        ("XDG_SESSION_TYPE".to_owned(), "wayland".to_owned()),
        (
            "XDG_SESSION_CLASS".to_owned(),
            spec.class.as_str().to_owned(),
        ),
        ("XDG_SEAT".to_owned(), spec.seat.clone()),
    ];
    if let Some(vt) = spec.vt {
        env.push(("XDG_VTNR".to_owned(), vt.to_string()));
    }
    env
}

struct Identity {
    uid: u32,
    gid: u32,
}

fn spawn_session(
    argv: &[String],
    env: &[(String, String)],
    cwd: &Path,
    identity: Option<Identity>,
    tty: Option<&File>,
) -> io::Result<std::process::Child> {
    let (prog, args) = argv
        .split_first()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty command"))?;
    let mut cmd = Command::new(prog);
    cmd.args(args)
        .env_clear()
        .envs(env.iter().map(|(k, v)| (k, v)))
        .current_dir(if cwd.is_dir() { cwd } else { Path::new("/") })
        .stdin(Stdio::null());
    let tty_fd = tty.map(|t| t.as_raw_fd());
    // SAFETY: the closure runs in the forked child before exec and only
    // makes async-signal-safe system calls (setsid, ioctl, setgid, setuid)
    // on values computed before the fork. The tty descriptor is opened
    // with O_CLOEXEC, so it is still open here and closed by exec.
    unsafe {
        cmd.pre_exec(move || {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            if let Some(fd) = tty_fd {
                // A controlling terminal is helpful for the session but not
                // required (logind hands out the VT), so failure is ignored.
                libc::ioctl(fd, libc::TIOCSCTTY, 0);
            }
            if let Some(id) = &identity {
                // Supplementary groups were set by initgroups in the worker
                // and are inherited; drop gid before uid.
                if libc::setgid(id.gid) != 0 {
                    return Err(io::Error::last_os_error());
                }
                if libc::setuid(id.uid) != 0 {
                    return Err(io::Error::last_os_error());
                }
                // Paranoia: regaining root must be impossible now.
                if id.uid != 0 && libc::setuid(0) == 0 {
                    return Err(io::Error::from_raw_os_error(libc::EPERM));
                }
            }
            Ok(())
        });
    }
    cmd.spawn()
}

fn initgroups(pw: &Passwd) -> io::Result<()> {
    let name = CString::new(pw.name.as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "user name contains NUL"))?;
    // SAFETY: valid C string; initgroups only changes this process's
    // supplementary groups (the worker serves exactly this user).
    if unsafe { libc::initgroups(name.as_ptr(), pw.gid) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn current_passwd() -> Option<Passwd> {
    // SAFETY: getuid cannot fail.
    let uid = unsafe { libc::getuid() };
    users::all_passwd().into_iter().find(|p| p.uid == uid)
}

/// Worker entry point. Returns the process exit code.
pub fn run(test_mode: bool) -> i32 {
    let stream = match io::stdin()
        .as_fd()
        .try_clone_to_owned()
        .map(UnixStream::from)
    {
        Ok(s) => s,
        Err(e) => {
            tracing::error!(error = %e, "worker has no control socket");
            return 1;
        }
    };
    let reader = match stream.try_clone() {
        Ok(r) => LineReader::new(r),
        Err(e) => {
            tracing::error!(error = %e, "cannot clone control socket");
            return 1;
        }
    };
    let ch: Shared = Arc::new(Channel {
        reader: Mutex::new(reader),
        writer: Mutex::new(stream),
    });
    match serve(&ch, test_mode) {
        Ok(()) => 0,
        Err(message) => {
            tracing::warn!(%message, "worker failed");
            let _ = ch.send(&FromWorker::Failed { message });
            1
        }
    }
}

fn serve(ch: &Shared, test_mode: bool) -> Result<(), String> {
    let start = match ch.recv() {
        Ok(Some(ToWorker::Start(spec))) => spec,
        Ok(None) => return Ok(()),
        _ => return Err("expected start".into()),
    };
    let factory: Box<dyn PamFactory> = if test_mode {
        Box::new(MockPam::demo(TEST_FAIL_DELAY))
    } else {
        Box::new(orbit_auth::pam::SystemPam::new())
    };
    let conv = WorkerConv { ch: ch.clone() };
    let mut pam = factory
        .start(&start.service, start.user.as_deref(), Box::new(conv))
        .map_err(|e| e.to_string())?;
    if let Some(vt) = start.vt {
        pam.set_item(Item::Tty(&format!("tty{vt}")))
            .map_err(|e| e.to_string())?;
    }
    for (k, v) in logind_env(&start) {
        pam.putenv(&k, &v).map_err(|e| e.to_string())?;
    }

    let user = if start.authenticate {
        let ch_exp = ch.clone();
        match flow::authenticate(pam.as_mut(), FlowOptions::login(), &mut || {
            let _ = ch_exp.send(&FromWorker::PasswordExpired);
        }) {
            Ok(user) => user,
            Err(f) => {
                tracing::info!(reason = ?f.reason, detail = %f.detail, "login failed");
                let _ = ch.send(&FromWorker::AuthFailed { reason: f.reason });
                return Ok(());
            }
        }
    } else {
        pam.acct_mgmt(false).map_err(|e| e.to_string())?;
        pam.user().ok_or("no user")?
    };

    // Resolve the account before telling anybody it worked: a user with a
    // nologin shell or without passwd entry cannot get a session.
    let pw = if test_mode {
        current_passwd().ok_or("current user has no passwd entry")?
    } else {
        users::lookup_user(&user).ok_or_else(|| format!("no passwd entry for {user}"))?
    };
    if start.class == SessionClass::User && !test_mode && pw.has_nologin_shell() {
        let _ = ch.send(&FromWorker::AuthFailed {
            reason: orbit_auth::FailureReason::AccessDenied,
        });
        return Ok(());
    }
    if start.authenticate {
        ch.send(&FromWorker::Authenticated { user: user.clone() })
            .map_err(|e| e.to_string())?;
    }

    let launch = match ch.recv() {
        Ok(Some(ToWorker::Launch(l))) => l,
        // Cancel or a closed channel: end the transaction quietly.
        _ => return Ok(()),
    };
    run_session(ch, pam.as_mut(), &start, &pw, &launch, test_mode)
}

fn run_session(
    ch: &Shared,
    pam: &mut dyn Pam,
    start: &StartSpec,
    pw: &Passwd,
    launch: &LaunchSpec,
    test_mode: bool,
) -> Result<(), String> {
    if !test_mode {
        initgroups(pw).map_err(|e| format!("initgroups: {e}"))?;
    }
    pam.setcred(CredAction::Establish)
        .map_err(|e| e.to_string())?;
    if let Err(e) = pam.open_session() {
        let _ = pam.setcred(CredAction::Delete);
        return Err(e.to_string());
    }
    // At the end as well, but a machine that is switched off from the
    // desktop may not get that far.
    let own_look = start.class == SessionClass::User && !test_mode;
    if own_look {
        look::take_over(pw);
    }
    let env = session_env(pw, &pam.env(), &launch.env);
    let argv = match start.class {
        SessionClass::User if !test_mode => login_shell_argv(&pw.shell, &launch.command),
        _ => launch.command.clone(),
    };
    let tty = match start.vt {
        Some(vt) if !test_mode => File::options()
            .read(true)
            .write(true)
            .open(format!("/dev/tty{vt}"))
            .map_err(|e| tracing::warn!(error = %e, "cannot open session tty"))
            .ok(),
        _ => None,
    };
    let identity = (!test_mode).then_some(Identity {
        uid: pw.uid,
        gid: pw.gid,
    });
    let cwd = if test_mode {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"))
    } else {
        pw.home.clone()
    };
    let result = spawn_session(&argv, &env, &cwd, identity, tty.as_ref());
    drop(tty);
    let mut child = match result {
        Ok(c) => c,
        Err(e) => {
            close(pam);
            return Err(format!("cannot start {:?}: {e}", argv.first()));
        }
    };
    let pid = child.id();
    tracing::info!(user = %pw.name, class = start.class.as_str(), pid, "session started");
    let _ = ch.send(&FromWorker::SessionStarted { pid });

    let exited = Arc::new(AtomicBool::new(false));
    // The greeter must not outlive the daemon (a restarted daemon starts a
    // new one); user sessions do survive a daemon restart.
    let stop_on_eof = start.class == SessionClass::Greeter;
    watch_for_terminate(ch, pid, exited.clone(), stop_on_eof);
    let status = child.wait();
    exited.store(true, Ordering::SeqCst);
    end_leftovers(pid);
    let code = match &status {
        Ok(s) => {
            tracing::info!(pid, code = ?s.code(), signal = ?s.signal(), "session ended");
            s.code()
        }
        Err(e) => {
            tracing::warn!(error = %e, "waiting for the session failed");
            None
        }
    };
    if own_look {
        look::take_over(pw);
    }
    close(pam);
    let _ = ch.send(&FromWorker::SessionEnded { code });
    Ok(())
}

/// The session of a process, from the text of `/proc/<pid>/stat`; `None`
/// for one that has ended and only waits to be collected.
pub fn stat_session(stat: &str) -> Option<u32> {
    // The name in parentheses may contain anything, also parentheses.
    let mut fields = stat.rsplit_once(')')?.1.split_ascii_whitespace();
    let state = fields.next()?;
    let session = fields.nth(2)?.parse().ok()?;
    (state != "Z").then_some(session)
}

/// The living processes of session `sid`.
fn session_members(sid: u32) -> Vec<libc::pid_t> {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    dir.flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<libc::pid_t>().ok())
        .filter(|pid| {
            std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .ok()
                .and_then(|stat| stat_session(&stat))
                == Some(sid)
        })
        .collect()
}

fn signal(pids: &[libc::pid_t], signal: libc::c_int) {
    for &pid in pids {
        // SAFETY: plain kill(2); the process was a member of the session
        // of our own child a moment ago.
        unsafe { libc::kill(pid, signal) };
    }
}

/// The session leader has ended; `sid` is the session `setsid` made for
/// it. Normally it stopped everything it started. When it was killed or
/// crashed, the compositor, the panel and the other parts lived on without
/// it: the login screen came back, but the next sign-in found the sockets
/// and bus names of the old session taken and got a desktop without a
/// panel. So what is left of the session ends here: SIGTERM, and SIGKILL
/// after the grace period. Programs with a session of their own (a shell
/// in a terminal, services of the user) are not touched.
fn end_leftovers(sid: u32) {
    let left = session_members(sid);
    if left.is_empty() {
        return;
    }
    tracing::warn!(
        count = left.len(),
        "the session left processes behind, ending them"
    );
    signal(&left, libc::SIGTERM);
    let deadline = std::time::Instant::now() + KILL_GRACE;
    loop {
        std::thread::sleep(Duration::from_millis(50));
        let left = session_members(sid);
        if left.is_empty() {
            return;
        }
        if std::time::Instant::now() >= deadline {
            tracing::warn!(count = left.len(), "they ignored SIGTERM, killing them");
            signal(&left, libc::SIGKILL);
            return;
        }
    }
}

fn close(pam: &mut dyn Pam) {
    if let Err(e) = pam.close_session() {
        tracing::warn!(error = %e, "pam_close_session failed");
    }
    if let Err(e) = pam.setcred(CredAction::Delete) {
        tracing::debug!(error = %e, "pam_setcred(DELETE) failed");
    }
}

/// Reads the channel while the session runs; `Terminate` sends SIGTERM to
/// the session's process group and SIGKILL after a grace period. A closed
/// channel counts as `Terminate` only when `stop_on_eof` is set.
fn watch_for_terminate(ch: &Shared, pid: u32, exited: Arc<AtomicBool>, stop_on_eof: bool) {
    let Ok(pgid) = libc::pid_t::try_from(pid) else {
        return;
    };
    let ch = ch.clone();
    let spawned = std::thread::Builder::new()
        .name("terminate".into())
        .spawn(move || {
            loop {
                match ch.recv() {
                    Ok(Some(ToWorker::Terminate)) => {}
                    Ok(Some(_)) => continue,
                    _ if stop_on_eof => {}
                    _ => return,
                }
                if exited.load(Ordering::SeqCst) {
                    return;
                }
                // SAFETY: plain kill(2) on the process group of our own
                // child; `exited` guards against signalling after reaping.
                unsafe { libc::kill(-pgid, libc::SIGTERM) };
                std::thread::sleep(KILL_GRACE);
                if !exited.load(Ordering::SeqCst) {
                    tracing::warn!(pid, "session ignored SIGTERM, killing it");
                    // SAFETY: as above.
                    unsafe { libc::kill(-pgid, libc::SIGKILL) };
                }
                return;
            }
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "cannot watch for terminate requests");
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn pw(shell: &str) -> Passwd {
        Passwd {
            name: "anna".into(),
            uid: 1000,
            gid: 1000,
            gecos: String::new(),
            home: "/home/anna".into(),
            shell: shell.into(),
        }
    }

    #[test]
    fn login_shell_wrapping() {
        let cmd = vec!["orbit-session".to_owned(), "--x".to_owned()];
        let argv = login_shell_argv(Path::new("/bin/bash"), &cmd);
        assert_eq!(
            argv,
            [
                "/bin/bash",
                "-l",
                "-c",
                "exec \"$@\"",
                "orbit-session",
                "orbit-session",
                "--x"
            ]
        );
        let argv = login_shell_argv(Path::new("/usr/bin/fish"), &cmd);
        assert_eq!(argv[0], "/bin/sh");
    }

    #[test]
    fn login_shell_really_execs_command() {
        let argv = login_shell_argv(
            Path::new("/bin/sh"),
            &[
                "printf".to_owned(),
                "%s|".to_owned(),
                "a b".to_owned(),
                "c".to_owned(),
            ],
        );
        let out = Command::new(&argv[0]).args(&argv[1..]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "a b|c|");
    }

    #[test]
    fn environment_precedence() {
        let env = session_env(
            &pw("/bin/zsh"),
            &[
                ("PATH".into(), "/pam/bin".into()),
                ("XDG_RUNTIME_DIR".into(), "/run/user/1000".into()),
            ],
            &[("XDG_CURRENT_DESKTOP".into(), "PinkStarOS".into())],
        );
        let get = |k: &str| env.iter().find(|(ek, _)| ek == k).map(|(_, v)| v.as_str());
        assert_eq!(get("PATH"), Some("/pam/bin"));
        assert_eq!(get("HOME"), Some("/home/anna"));
        assert_eq!(get("SHELL"), Some("/bin/zsh"));
        assert_eq!(get("XDG_CURRENT_DESKTOP"), Some("PinkStarOS"));
        assert_eq!(env.iter().filter(|(k, _)| k == "PATH").count(), 1);
    }

    #[test]
    fn logind_variables() {
        let mut spec = StartSpec {
            service: "s".into(),
            user: None,
            authenticate: true,
            class: SessionClass::User,
            vt: Some(7),
            seat: "seat0".into(),
        };
        let env = logind_env(&spec);
        assert!(env.contains(&("XDG_VTNR".into(), "7".into())));
        assert!(env.contains(&("XDG_SESSION_CLASS".into(), "user".into())));
        assert!(env.contains(&("XDG_SESSION_TYPE".into(), "wayland".into())));
        spec.vt = None;
        spec.class = SessionClass::Greeter;
        let env = logind_env(&spec);
        assert!(!env.iter().any(|(k, _)| k == "XDG_VTNR"));
        assert!(env.contains(&("XDG_SESSION_CLASS".into(), "greeter".into())));
    }

    #[test]
    fn session_from_proc_stat() {
        let stat = "4242 (orbit-comp) S 1 4242 1240 0 -1 4194304 1 0";
        assert_eq!(stat_session(stat), Some(1240));
        // A name with spaces and parentheses.
        let stat = "77 (a) b (c)) R 1 77 55 0 -1";
        assert_eq!(stat_session(stat), Some(55));
        // Ended, waiting for its parent: nothing to stop any more.
        assert_eq!(stat_session("9 (sleep) Z 1 9 1240 0 -1"), None);
        assert_eq!(stat_session("garbage"), None);
    }

    #[test]
    fn what_the_session_leaves_behind_is_ended() {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("pid");
        // The leader starts something in its session and is gone at once.
        let script = format!("sleep 300 & echo $! > {}", pidfile.display());
        let mut child = spawn_session(
            &["sh".into(), "-c".into(), script],
            &[("PATH".into(), USER_PATH.into())],
            Path::new("/"),
            None,
            None,
        )
        .unwrap();
        let sid = child.id();
        assert!(child.wait().unwrap().success());
        let left: libc::pid_t = std::fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(
            session_members(sid),
            [left],
            "still there without the leader"
        );
        let before = std::time::Instant::now();
        end_leftovers(sid);
        assert!(session_members(sid).is_empty());
        assert!(before.elapsed() < KILL_GRACE, "SIGTERM was enough");
        // Nothing to do is not an error.
        end_leftovers(sid);
    }

    #[test]
    fn spawn_without_identity_runs_in_new_session() {
        let child = spawn_session(
            &["sh".into(), "-c".into(), "test \"$FOO\" = bar".into()],
            &[
                ("FOO".into(), "bar".into()),
                ("PATH".into(), USER_PATH.into()),
            ],
            Path::new("/nonexistent"),
            None,
            None,
        )
        .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        assert!(spawn_session(&[], &[], Path::new("/"), None, None).is_err());
    }
}
