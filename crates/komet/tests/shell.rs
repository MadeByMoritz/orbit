// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The shell integration with real shells on a pseudo terminal. Shells
//! that are not installed are skipped.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use komet::config::PromptStyle;
use komet::shellint::{command_with, install};
use orbit_term::{Color, Config, Session, Size};
use rustix::event::{poll, PollFd, PollFlags};

fn pump(s: &mut Session, timeout: Duration, done: impl Fn(&Session) -> bool) -> bool {
    let end = Instant::now() + timeout;
    while Instant::now() < end && !s.is_closed() {
        if done(s) {
            return true;
        }
        let ready = {
            let fd = s.pty_fd();
            let mut fds = [PollFd::new(&fd, PollFlags::IN)];
            let ts = rustix::event::Timespec {
                tv_sec: 0,
                tv_nsec: 30_000_000,
            };
            poll(&mut fds, Some(&ts)).unwrap() > 0
        };
        if ready {
            s.on_readable().unwrap();
        }
    }
    done(s)
}

fn id(option: &str) -> String {
    let out = std::process::Command::new("id")
        .arg(option)
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn user() -> String {
    id("-un")
}

/// The CI runs the tests as root, where shells end their prompt with `#`.
fn sign() -> char {
    if id("-u") == "0" {
        '#'
    } else {
        '$'
    }
}

fn find(shell: &str) -> Option<PathBuf> {
    ["/bin", "/usr/bin", "/usr/local/bin"]
        .iter()
        .map(|d| Path::new(d).join(shell))
        .find(|p| p.exists())
}

struct Run {
    session: Session,
    _home: tempfile::TempDir,
}

fn start(shell: &Path) -> Run {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("komet-shell");
    install(&dir).unwrap();
    let mut cmd = command_with(PromptStyle::PinkStar, shell, &dir, None);
    cmd.cwd = Some(home.path().to_owned());
    cmd.env.push(("HOME".into(), home.path().into()));
    cmd.env
        .push(("XDG_CONFIG_HOME".into(), home.path().join("config").into()));
    cmd.env
        .push(("XDG_DATA_HOME".into(), home.path().join("data").into()));
    let session = Session::spawn(Config::default(), &cmd, Size::new(80, 12)).unwrap();
    Run {
        session,
        _home: home,
    }
}

fn screen(s: &Session) -> String {
    s.terminal().screen_text()
}

/// The last line that is not empty.
fn last_line(s: &Session) -> String {
    screen(s)
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .to_owned()
}

fn type_line(run: &mut Run, text: &str) {
    run.session.write(text.as_bytes()).unwrap();
    run.session.write(b"\r").unwrap();
}

fn check(shell_name: &str) {
    let Some(shell) = find(shell_name) else {
        eprintln!("{shell_name} is not installed, skipped");
        return;
    };
    let user = user();
    let wait = Duration::from_secs(20);

    let mut run = start(&shell);
    let home_prompt = format!("{user}:~{}", sign());
    assert!(
        pump(&mut run.session, wait, |s| last_line(s)
            .starts_with(&home_prompt)),
        "{shell_name}: no prompt {home_prompt:?} in\n{}",
        screen(&run.session)
    );
    assert!(
        !screen(&run.session).contains('@'),
        "{shell_name}: no host name in the prompt"
    );
    // The user name is pink.
    let row = run.session.terminal().cursor().unwrap().row;
    let cell = *run.session.terminal().view_row(row).cell(0);
    assert_eq!(cell.fg, Color::rgb(0xff, 0x3d, 0x81), "{shell_name}");

    type_line(&mut run, "cd /tmp");
    let tmp_prompt = format!("{user}:/tmp{}", sign());
    assert!(
        pump(&mut run.session, wait, |s| last_line(s)
            .starts_with(&tmp_prompt)),
        "{shell_name}: no prompt {tmp_prompt:?} in\n{}",
        screen(&run.session)
    );
    assert!(
        pump(&mut run.session, wait, |s| s.terminal().working_directory()
            == Some("/tmp")),
        "{shell_name}: working directory reported as {:?}",
        run.session.terminal().working_directory()
    );

    // A failed command colours the prompt sign red.
    type_line(&mut run, "false");
    let sign_col = tmp_prompt.chars().count() - 1;
    let red = |s: &Session| {
        s.terminal().cursor().is_some_and(|c| {
            c.col == sign_col + 2
                && s.terminal().view_row(c.row).cell(sign_col).fg == Color::indexed(1)
        })
    };
    assert!(
        pump(&mut run.session, wait, red),
        "{shell_name}: sign not red in\n{}",
        screen(&run.session)
    );
    type_line(&mut run, "true");
    let calm = |s: &Session| {
        s.terminal().cursor().is_some_and(|c| {
            c.col == sign_col + 2
                && last_line(s).starts_with(&tmp_prompt)
                && s.terminal().view_row(c.row).cell(sign_col).fg != Color::indexed(1)
        })
    };
    assert!(
        pump(&mut run.session, wait, calm),
        "{shell_name}: sign stays red"
    );

    type_line(&mut run, "echo farben=$LS_COLORS | cut -c1-23");
    assert!(
        pump(&mut run.session, wait, |s| screen(s)
            .contains("farben=rs=0:fi=97:di=1")),
        "{shell_name}: LS_COLORS missing in\n{}",
        screen(&run.session)
    );
}

#[test]
fn bash_prompt() {
    check("bash");
}

#[test]
fn zsh_prompt() {
    check("zsh");
}

#[test]
fn fish_prompt() {
    check("fish");
}

#[test]
fn bash_keeps_the_users_start_files() {
    let Some(shell) = find("bash") else {
        return;
    };
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join(".profile"),
        "export AUS_PROFILE=ja\n. ~/.bashrc\n",
    )
    .unwrap();
    std::fs::write(
        home.path().join(".bashrc"),
        "alias hallo='echo aus-bashrc'\nPS1='alt> '\n",
    )
    .unwrap();
    let dir = home.path().join("komet-shell");
    install(&dir).unwrap();
    let mut cmd = command_with(PromptStyle::PinkStar, &shell, &dir, None);
    cmd.cwd = Some(home.path().to_owned());
    cmd.env.push(("HOME".into(), home.path().into()));
    let mut s = Session::spawn(Config::default(), &cmd, Size::new(80, 12)).unwrap();
    let wait = Duration::from_secs(20);
    let prompt = format!("{}:~{}", user(), sign());
    assert!(
        pump(&mut s, wait, |s| last_line(s).starts_with(&prompt)),
        "{}",
        screen(&s)
    );
    s.write(b"hallo; echo $AUS_PROFILE\r").unwrap();
    assert!(
        pump(&mut s, wait, |s| screen(s).contains("aus-bashrc")
            && screen(s).contains("\nja")),
        "{}",
        screen(&s)
    );
    let bashrc = std::fs::read_to_string(home.path().join(".bashrc")).unwrap();
    assert_eq!(
        bashrc, "alias hallo='echo aus-bashrc'\nPS1='alt> '\n",
        "the file is untouched"
    );
}
