// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! `kryorbit`: the keyring of PinkStarOS. Without arguments the window for
//! the user, with `--service` the Secret Service of the session.
mod access;
mod crypto;
mod daemon;
mod grant;
mod identity;
mod known;
mod launch;
mod migrate;
mod parts;
mod prompt;
mod provider;
mod qr;
mod screen;
mod sealed;
mod service;
mod session;
mod source;
#[cfg(test)]
mod testkit;
mod ui;
mod vault;
mod work;
use orbit_i18n::tr;
use std::process::ExitCode;
use tracing_subscriber::EnvFilter;

type Outcome = std::result::Result<(), Box<dyn std::error::Error>>;

fn main() -> ExitCode {
    orbit_cli::standard!("", "--service", "--status",);
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_env("ORBIT_LOG").unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("{e}");
            ExitCode::FAILURE
        }
    }
}
fn run() -> Outcome {
    // SAFETY: this changes dumpability of this process only, without pointers.
    if unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    for catalog in [
        include_str!("../i18n/en.toml"),
        orbit_lock::CATALOG_EN,
        orbit_shell::CATALOG_EN,
    ] {
        orbit_i18n::add_catalog(catalog);
    }
    let settings = orbit_settings::Store::from_env();
    orbit_settings::language::apply(&settings);
    let args: Vec<String> = orbit_cli::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        [] => ui::run(),
        ["--service"] => daemon::run(),
        ["--prompt"] => prompt::run().map_err(|e| format!("dialog: {e:?}").into()),
        ["--status"] => Ok(daemon::status(&mut std::io::stdout().lock())?),
        // Launch permissions from before 1.1.8.
        ["--start", id] => start(id, None),
        ["--approved", id, path] => start(id, Some(path)),
        _ => Err(tr("Unbekannter Startbefehl.").into()),
    }
}
fn start(id: &str, path: Option<&str>) -> Outcome {
    grant::start(&vault::Store::default_dir(), id, path)
        .map_err(|_| tr("Start verweigert. Freigabe und Programm in Kryorbit prüfen.").into())
}
