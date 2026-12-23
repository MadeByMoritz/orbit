// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! End-to-end: `orbit-greeterd --test-mode` (mock accounts, no root, no
//! VT) driven by `orbit-greeter-cli` and by the protocol client.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use orbit_auth::protocol::{GreeterClient, Reply, Request};
use orbit_auth::{FailureReason, Secret};

struct Daemon {
    child: Child,
    socket: PathBuf,
    dir: tempfile::TempDir,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The test mode refuses root (mock logins must never guard a real
/// system), and the socket only accepts the daemon's own UID. CI runs the
/// tests as root in a container, so this whole test process first becomes
/// `nobody`; daemon and clients then share that UID. A no-op for ordinary
/// users.
fn drop_root() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // SAFETY: geteuid cannot fail.
        if unsafe { libc::geteuid() } != 0 {
            return;
        }
        let (uid, gid) =
            orbit_auth::users::lookup_user("nobody").map_or((65534, 65534), |p| (p.uid, p.gid));
        // SAFETY: plain credential changes for the whole test process
        // (glibc applies them to all threads); groups first, uid last.
        unsafe {
            assert_eq!(libc::setgroups(0, std::ptr::null()), 0);
            assert_eq!(libc::setgid(gid), 0);
            assert_eq!(libc::setuid(uid), 0);
        }
    });
}

fn start_daemon() -> Daemon {
    drop_root();
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("greeter.sock");
    let sessions = dir.path().join("sessions");
    std::fs::create_dir(&sessions).unwrap();
    let marker = dir.path().join("session-env");
    std::fs::write(
        sessions.join("test.desktop"),
        format!(
            "[Desktop Entry]\nName=Test Session\nExec=sh -c \"env > {}\"\nDesktopNames=TestDesk\n",
            marker.display()
        ),
    )
    .unwrap();
    // A session whose leader ends at once and leaves something running.
    let script = dir.path().join("leftover.sh");
    std::fs::write(
        &script,
        format!(
            "sleep 300 &\necho $! > {}\n",
            dir.path().join("leftover-pid").display()
        ),
    )
    .unwrap();
    std::fs::write(
        sessions.join("leftover.desktop"),
        format!(
            "[Desktop Entry]\nName=Leaves Something\nExec=sh {}\n",
            script.display()
        ),
    )
    .unwrap();
    let config = dir.path().join("greeter.toml");
    std::fs::write(
        &config,
        format!(
            "version = 1\nsession_command = [\"sh\", \"-c\", \"echo default > {}\"]\nsession_dirs = [\"{}\"]\n",
            dir.path().join("default-ran").display(),
            sessions.display()
        ),
    )
    .unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_orbit-greeterd"))
        .args(["--test-mode", "--socket"])
        .arg(&socket)
        .arg("--config")
        .arg(&config)
        .env("ORBIT_LOG", "debug")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !socket.exists() {
        assert!(
            Instant::now() < deadline,
            "daemon did not create its socket"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    Daemon { child, socket, dir }
}

fn cli(socket: &Path, args: &[&str], input: &str) -> (i32, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_orbit-greeter-cli"))
        .arg("--socket")
        .arg(socket)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

fn wait_for(path: &Path) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(s) = std::fs::read_to_string(path) {
            if !s.is_empty() {
                return s;
            }
        }
        assert!(
            Instant::now() < deadline,
            "{} never appeared",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn cli_lists_users_and_sessions() {
    let d = start_daemon();
    let (code, out) = cli(&d.socket, &["users"], "");
    assert_eq!(code, 0);
    assert!(out.contains("alice") && out.contains("bob"), "{out}");
    assert!(out.contains("avatar:"), "{out}");
    let (code, out) = cli(&d.socket, &["sessions"], "");
    assert_eq!(code, 0);
    assert!(out.contains("test\tTest Session"), "{out}");
}

#[test]
fn cli_login_starts_the_chosen_session() {
    let d = start_daemon();
    let (code, out) = cli(
        &d.socket,
        &["login", "alice", "--session", "test"],
        "alice\n",
    );
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Password:"), "{out}");
    assert!(out.contains("authenticated as alice"), "{out}");
    assert!(out.contains("session starting"), "{out}");
    let env = wait_for(&d.dir.path().join("session-env"));
    assert!(env.contains("XDG_SESSION_TYPE=wayland"), "{env}");
    assert!(env.contains("XDG_SESSION_CLASS=user"), "{env}");
    assert!(env.contains("XDG_SEAT=seat0"), "{env}");
    assert!(env.contains("XDG_CURRENT_DESKTOP=TestDesk"), "{env}");
    // From the (mock) PAM session.
    assert!(env.contains("XDG_SESSION_ID=mock-1"), "{env}");
    // The answer never reaches the session environment.
    assert!(!env.lines().any(|l| l.ends_with("=alice")), "{env}");
}

#[test]
fn nothing_of_a_session_outlives_its_leader() {
    let d = start_daemon();
    let (code, out) = cli(
        &d.socket,
        &["login", "alice", "--session", "leftover"],
        "alice\n",
    );
    assert_eq!(code, 0, "{out}");
    let pid = wait_for(&d.dir.path().join("leftover-pid"));
    let stat = PathBuf::from(format!("/proc/{}/stat", pid.trim()));
    // Running, not merely waiting to be collected.
    let alive = || {
        std::fs::read_to_string(&stat).is_ok_and(|s| {
            s.rsplit_once(')')
                .is_some_and(|(_, r)| !r.trim_start().starts_with('Z'))
        })
    };
    let deadline = Instant::now() + Duration::from_secs(4);
    while alive() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let left = alive();
    if left {
        // Do not leave it to the machine that runs the tests.
        let _ = Command::new("kill").arg(pid.trim()).status();
    }
    assert!(!left, "process {} outlived its session", pid.trim());
}

#[test]
fn cli_login_default_session_and_user_prompt() {
    let d = start_daemon();
    let (code, out) = cli(&d.socket, &["login"], "alice\nalice\n");
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("login:"), "{out}");
    assert_eq!(
        wait_for(&d.dir.path().join("default-ran")).trim(),
        "default"
    );
}

#[test]
fn cli_wrong_password_waits_and_fails() {
    let d = start_daemon();
    let start = Instant::now();
    let (code, out) = cli(&d.socket, &["login", "alice"], "nope\n");
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("bad-credentials"), "{out}");
    // The mock serves its failure delay like libpam does.
    assert!(start.elapsed() >= Duration::from_millis(400));
}

#[test]
fn cli_expired_password_flow() {
    let d = start_daemon();
    let (code, out) = cli(
        &d.socket,
        &["login", "bob", "--check-only"],
        "bob\nfresh\nfresh\n",
    );
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("expired"), "{out}");
    assert!(out.contains("New password:"), "{out}");
    assert!(out.contains("authenticated as bob"), "{out}");
}

#[test]
fn cli_power_requests_are_not_executed_in_test_mode() {
    let d = start_daemon();
    assert_eq!(cli(&d.socket, &["reboot"], "").0, 0);
    assert_eq!(cli(&d.socket, &["power-off"], "").0, 0);
}

#[test]
fn protocol_rules_over_the_socket() {
    let d = start_daemon();
    let mut c = GreeterClient::connect(&d.socket, "test").unwrap();
    assert!(c.test_mode());

    // A second front end is turned away while the first is connected.
    let second = GreeterClient::connect(&d.socket, "intruder");
    assert!(second.is_err());

    // Answer without prompt.
    c.send(&Request::Answer {
        response: Secret::from("x"),
    })
    .unwrap();
    assert!(matches!(c.recv().unwrap(), Reply::Failed { .. }));

    // Locked account.
    c.send(&Request::Begin {
        user: Some("carol".into()),
    })
    .unwrap();
    assert!(matches!(
        c.recv().unwrap(),
        Reply::Prompt { echo: false, .. }
    ));
    c.send(&Request::Answer {
        response: Secret::from("carol"),
    })
    .unwrap();
    match c.recv().unwrap() {
        Reply::AuthFailed { reason, .. } => assert_eq!(reason, FailureReason::AccountExpired),
        other => panic!("{other:?}"),
    }

    // Cancel in the middle of a conversation, then start over.
    c.send(&Request::Begin {
        user: Some("alice".into()),
    })
    .unwrap();
    assert!(matches!(c.recv().unwrap(), Reply::Prompt { .. }));
    c.send(&Request::Cancel).unwrap();
    assert_eq!(c.recv().unwrap(), Reply::Ok);
    c.send(&Request::Begin {
        user: Some("alice".into()),
    })
    .unwrap();
    assert!(matches!(c.recv().unwrap(), Reply::Prompt { .. }));
    c.send(&Request::Answer {
        response: Secret::from("alice"),
    })
    .unwrap();
    assert_eq!(
        c.recv().unwrap(),
        Reply::AuthSucceeded {
            user: "alice".into()
        }
    );
    c.send(&Request::StartSession {
        session: Some("nope".into()),
    })
    .unwrap();
    assert!(matches!(c.recv().unwrap(), Reply::Failed { .. }));
    drop(c);

    // A broken line closes only that connection; the daemon keeps serving.
    // The daemon may still be handling the previous disconnect, in which
    // case it turns the new connection away as a second greeter: retry.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        use std::io::{BufRead, BufReader};
        let mut raw = std::os::unix::net::UnixStream::connect(&d.socket).unwrap();
        // Turned away, the daemon may have closed before this is written; its
        // answer is there all the same.
        let _ = raw.write_all(b"{\"v\":1,\"type\":\"hello\",\"client\":\"x\"}\n{garbage\n");
        let mut lines = BufReader::new(raw).lines();
        let first = lines.next().unwrap().unwrap();
        if first.contains("another greeter") {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        assert!(first.contains("\"hello\""), "{first}");
        assert!(lines.next().unwrap().unwrap().contains("\"failed\""));
        break;
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if GreeterClient::connect(&d.socket, "again").is_ok() {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(50));
    }
}
