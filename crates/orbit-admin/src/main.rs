// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! `orbit-admin`: started by the settings through pkexec, which asks for
//! the password of an administrator first.

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};

use orbit_admin::{parse, Order, Root};

/// Longer than any password; what comes after it is no longer one.
const PASSWORD_MAX: u64 = 1024;

fn systemctl(args: &[&str]) -> io::Result<()> {
    let status = Command::new("/usr/bin/systemctl").args(args).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("systemctl {}", args.join(" "))))
    }
}

/// Switches services on or off, now and at every start. People who are
/// signed in through SSH stay so.
fn switch(units: &[&str], on: bool) -> io::Result<()> {
    let verb = if on { "enable" } else { "disable" };
    systemctl(&[&[verb, "--now"], units].concat())
}

/// Gives `user` a password in Samba, which keeps its own. It comes through
/// the standard input, so it never shows up in the list of processes.
fn samba_password(user: &str) -> io::Result<()> {
    let mut password = String::new();
    io::stdin()
        .take(PASSWORD_MAX)
        .read_to_string(&mut password)?;
    let password = password.trim_end_matches('\n');
    if password.is_empty() || password.contains(['\n', '\0']) {
        return Err(io::Error::other("no password"));
    }
    let mut child = Command::new("/usr/bin/smbpasswd")
        .args(["-s", "-a", user])
        .stdin(Stdio::piped())
        .spawn()?;
    if let Some(mut input) = child.stdin.take() {
        write!(input, "{password}\n{password}\n")?;
    }
    if child.wait()?.success() {
        Ok(())
    } else {
        Err(io::Error::other("smbpasswd refused"))
    }
}

/// What has to happen besides the files.
fn follow(order: &Order) -> io::Result<()> {
    match order {
        Order::Autologin(_) => Ok(()),
        // It reads its files again and keeps all sessions.
        Order::Logind(_) => systemctl(&["reload", "systemd-logind.service"]).inspect_err(|_| {
            eprintln!("orbit-admin: logind takes it over at the next start");
        }),
        Order::Ssh(true) => switch(&["ssh.service"], true),
        // The socket would start the service again.
        Order::Ssh(false) => switch(&["ssh.service", "ssh.socket"], false),
        Order::Files(on) => switch(&["smbd.service"], *on),
        Order::FilesPassword(user) => samba_password(user),
        Order::Share(_) | Order::Unshare { .. } => {
            // Samba looks at its files once a minute by itself.
            let told = Command::new("/usr/bin/smbcontrol")
                .args(["smbd", "reload-config"])
                .stderr(Stdio::null())
                .status();
            if !told.is_ok_and(|s| s.success()) {
                eprintln!("orbit-admin: Samba takes it over in a minute");
            }
            Ok(())
        }
    }
}

fn main() -> ExitCode {
    orbit_cli::standard!(
        "autologin off | user NAME",
        "logind KEY=VALUE...",
        "ssh on | off",
        "files on | off | password",
        "share read | write NAME FOLDER",
        "unshare NAME"
    );
    if !rustix::process::geteuid().is_root() {
        eprintln!("orbit-admin: needs the rights of the administrator");
        return ExitCode::from(2);
    }
    let args: Vec<String> = orbit_cli::args().skip(1).collect();
    let passwd = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
    let caller = std::env::var("PKEXEC_UID")
        .ok()
        .and_then(|uid| uid.parse().ok());
    let order = match parse(&args, &passwd, caller) {
        Ok(order) => order,
        Err(e) => {
            eprintln!("orbit-admin: {e}");
            return ExitCode::from(2);
        }
    };
    if let Err(e) = Root(PathBuf::from("/")).store(&order, caller) {
        eprintln!("orbit-admin: {e}");
        return ExitCode::FAILURE;
    }
    match follow(&order) {
        // The files are written, which is what counts here.
        Err(e) if !matches!(order, Order::Logind(_)) => {
            eprintln!("orbit-admin: {e}");
            ExitCode::FAILURE
        }
        _ => ExitCode::SUCCESS,
    }
}
