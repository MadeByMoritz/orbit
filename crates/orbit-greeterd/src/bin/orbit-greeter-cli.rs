// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Text front end for the greeter protocol: an example for front end
//! authors and a test tool for `orbit-greeterd --test-mode`.
//!
//! ```text
//! orbit-greeter-cli [--socket PATH] users
//! orbit-greeter-cli [--socket PATH] sessions
//! orbit-greeter-cli [--socket PATH] login [USER] [--session ID] [--check-only]
//! orbit-greeter-cli [--socket PATH] power-off | reboot
//! ```
//!
//! Answers are read from the terminal with echo switched off for hidden
//! prompts; without a terminal they are read line by line from stdin.

use std::io::{self, BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use orbit_auth::protocol::{GreeterClient, Reply, Request, DEFAULT_SOCKET, SOCKET_ENV};
use orbit_auth::Secret;

/// Switches terminal echo off until dropped.
struct NoEcho {
    saved: Option<libc::termios>,
}

impl NoEcho {
    fn new() -> Self {
        let fd = libc::STDIN_FILENO;
        // SAFETY: tcgetattr writes into the zeroed struct; tcsetattr reads a
        // copy of it. Both act on stdin, which we only touch when it is a
        // terminal.
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(fd, &mut t) != 0 {
                return Self { saved: None };
            }
            let saved = t;
            t.c_lflag &= !libc::ECHO;
            t.c_lflag |= libc::ECHONL;
            if libc::tcsetattr(fd, libc::TCSANOW, &t) != 0 {
                return Self { saved: None };
            }
            Self { saved: Some(saved) }
        }
    }
}

impl Drop for NoEcho {
    fn drop(&mut self) {
        if let Some(t) = &self.saved {
            // SAFETY: restores the settings read in `new`.
            unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, t) };
        }
    }
}

/// Reads one answer byte by byte into a wiped buffer.
fn read_answer(echo: bool) -> io::Result<Option<Secret>> {
    let _guard = (!echo && io::stdin().is_terminal()).then(NoEcho::new);
    let stdin = io::stdin();
    let mut lock = stdin.lock();
    let mut secret = Secret::new();
    loop {
        let buf = lock.fill_buf()?;
        if buf.is_empty() {
            return Ok((!secret.is_empty()).then_some(secret));
        }
        let mut used = 0;
        let mut done = false;
        for &b in buf {
            used += 1;
            if b == b'\n' {
                done = true;
                break;
            }
            secret.push(b);
        }
        lock.consume(used);
        if done {
            return Ok(Some(secret));
        }
    }
}

struct Opts {
    socket: PathBuf,
    command: String,
    user: Option<String>,
    session: Option<String>,
    check_only: bool,
}

fn parse() -> Result<Opts, String> {
    let mut o = Opts {
        socket: std::env::var_os(SOCKET_ENV)
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_SOCKET)),
        command: String::new(),
        user: None,
        session: None,
        check_only: false,
    };
    let mut it = orbit_cli::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--socket" => o.socket = it.next().ok_or("--socket wants a path")?.into(),
            "--session" => o.session = Some(it.next().ok_or("--session wants an ID")?),
            "--check-only" => o.check_only = true,
            _ if o.command.is_empty() => o.command = a,
            _ if o.command == "login" && o.user.is_none() => o.user = Some(a),
            _ => return Err(format!("unexpected argument {a}")),
        }
    }
    if o.command.is_empty() {
        return Err("usage: orbit-greeter-cli [--socket PATH] users|sessions|login [USER] [--session ID] [--check-only]|power-off|reboot".into());
    }
    Ok(o)
}

fn login(client: &mut GreeterClient, o: &Opts) -> Result<bool, String> {
    let err = |e: orbit_auth::protocol::ProtocolError| e.to_string();
    client
        .send(&Request::Begin {
            user: o.user.clone(),
        })
        .map_err(err)?;
    loop {
        match client.recv().map_err(err)? {
            Reply::Prompt { echo, text } => {
                print!("{text}");
                if !text.ends_with(' ') && !text.is_empty() {
                    print!(" ");
                }
                io::stdout().flush().map_err(|e| e.to_string())?;
                match read_answer(echo).map_err(|e| e.to_string())? {
                    Some(response) => client.send(&Request::Answer { response }).map_err(err)?,
                    None => {
                        client.send(&Request::Cancel).map_err(err)?;
                        println!();
                    }
                }
            }
            Reply::Info { text } => println!("{text}"),
            Reply::Error { text } => println!("error: {text}"),
            Reply::PasswordExpired => println!("Your password has expired and must be changed."),
            Reply::AuthSucceeded { user } => {
                println!("authenticated as {user}");
                if o.check_only {
                    client.send(&Request::Cancel).map_err(err)?;
                    return Ok(true);
                }
                client
                    .send(&Request::StartSession {
                        session: o.session.clone(),
                    })
                    .map_err(err)?;
            }
            Reply::AuthFailed { reason, message } => {
                println!("login failed ({}): {message}", serde_reason(reason));
                return Ok(false);
            }
            Reply::SessionStarting => {
                println!("session starting");
                return Ok(true);
            }
            Reply::Ok => {}
            Reply::Failed { error } => return Err(error),
            other => return Err(format!("unexpected reply {other:?}")),
        }
    }
}

fn serde_reason(r: orbit_auth::FailureReason) -> String {
    serde_json::to_string(&r)
        .unwrap_or_default()
        .trim_matches('"')
        .to_owned()
}

fn run(o: &Opts) -> Result<bool, String> {
    let mut client = GreeterClient::connect(&o.socket, "orbit-greeter-cli")
        .map_err(|e| format!("{}: {e}", o.socket.display()))?;
    if client.test_mode() {
        eprintln!("(daemon runs in test mode with mock accounts)");
    }
    let err = |e: orbit_auth::protocol::ProtocolError| e.to_string();
    match o.command.as_str() {
        "users" => {
            for u in client.users().map_err(err)? {
                println!(
                    "{}\t{}\t{}",
                    u.name,
                    u.display_name,
                    u.icon.unwrap_or_else(|| format!("avatar:{}", u.avatar))
                );
            }
            Ok(true)
        }
        "sessions" => {
            let (list, default) = client.sessions().map_err(err)?;
            for s in list {
                let mark = if default.as_deref() == Some(s.id.as_str()) {
                    "*"
                } else {
                    " "
                };
                println!("{mark} {}\t{}\t{}", s.id, s.name, s.comment);
            }
            Ok(true)
        }
        "login" => login(&mut client, o),
        "power-off" | "reboot" => {
            let req = if o.command == "reboot" {
                Request::Reboot
            } else {
                Request::PowerOff
            };
            client.send(&req).map_err(err)?;
            match client.recv().map_err(err)? {
                Reply::Ok => Ok(true),
                Reply::Failed { error } => Err(error),
                other => Err(format!("unexpected reply {other:?}")),
            }
        }
        other => Err(format!("unknown command {other}")),
    }
}

fn main() -> ExitCode {
    orbit_cli::standard!(
        "[--socket PATH] users | sessions | power-off | reboot",
        "[--socket PATH] login [USER] [--session ID] [--check-only]"
    );
    let o = match parse() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    match run(&o) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(3)
        }
    }
}
