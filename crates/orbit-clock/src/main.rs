// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! `orbit-clock-rescue`: run by the system after the start and whenever a
//! connection comes up. See the library for what it does and why.

use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use orbit_clock::{decide, probe, system, Finding, Server};
use tracing_subscriber::EnvFilter;

const SYNOPSIS: &str = "[--dry-run] [--server ADDRESS#NAME]...";
/// How long a server may take to answer.
const PATIENCE: Duration = Duration::from_secs(8);
/// A connection that has just come up may need a moment before it carries
/// anything: pauses before the second and third round.
const PAUSES: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(15)];

fn main() -> ExitCode {
    orbit_cli::standard!(SYNOPSIS);
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_env("ORBIT_LOG").unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .without_time()
        .init();
    let (mut dry, mut given) = (false, Vec::new());
    let mut args = orbit_cli::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--dry-run" => dry = true,
            "--server" => match args.next().as_deref().and_then(Server::parse) {
                Some(server) => given.push(server),
                None => return usage(),
            },
            _ => return usage(),
        }
    }
    match run(dry, given) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn usage() -> ExitCode {
    eprintln!("{}", orbit_cli::usage("orbit-clock-rescue", &[SYNOPSIS]));
    ExitCode::from(2)
}

fn run(dry: bool, given: Vec<Server>) -> Result<(), String> {
    if !dry && system::synchronised() {
        tracing::debug!("the time service has set the clock");
        return Ok(());
    }
    let servers = if given.is_empty() {
        system::strict_servers().map_err(|e| format!("systemd-resolved did not answer: {e}"))?
    } else {
        given
    };
    if servers.is_empty() {
        tracing::debug!("name resolution does not depend on the clock here");
        return Ok(());
    }
    let authorities = probe::authorities(Path::new(probe::AUTHORITIES))
        .map_err(|e| format!("{}: {e}", probe::AUTHORITIES))?;

    let mut findings = Vec::new();
    for round in 0..=PAUSES.len() {
        if let Some(pause) = round.checked_sub(1).and_then(|i| PAUSES.get(i)) {
            std::thread::sleep(*pause);
        }
        for server in &servers {
            match probe::ask(server, &authorities, PATIENCE) {
                Ok(Finding::Valid) => {
                    tracing::info!(
                        server = %server.name,
                        "the certificate of the name server is valid with the clock as it is"
                    );
                    return Ok(());
                }
                Ok(finding) => findings.push(finding),
                Err(e) => tracing::debug!(server = %server.name, "no finding: {e}"),
            }
        }
        if !findings.is_empty() {
            break;
        }
    }
    // The time service may have got there first.
    if !dry && system::synchronised() {
        return Ok(());
    }
    let now = system::now();
    let Some(to) = decide(now, &findings) else {
        tracing::info!("no name server could be asked; nothing was changed");
        return Ok(());
    };
    if dry {
        println!("{now} -> {to}");
        return Ok(());
    }
    system::set(to).map_err(|e| format!("the clock could not be set: {e}"))?;
    tracing::warn!(
        was = now,
        now = to,
        "the clock was behind the certificates of all name servers and has been moved to the \
         beginning of the newest one; the time service sets it exactly from here"
    );
    system::start_over();
    Ok(())
}
