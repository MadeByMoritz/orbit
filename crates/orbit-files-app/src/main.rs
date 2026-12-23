// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! `orbit-files [path|uri]...`: the file manager of PinkStarOS.

use std::process::ExitCode;

use orbit_files_app::ui::files::Files;
use orbit_files_app::{args, text};
use orbit_kit::wayland;
use orbit_settings::{language, Store};
use orbit_xdg::BaseDirs;
use tracing_subscriber::EnvFilter;

fn main() -> ExitCode {
    orbit_cli::version!();
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_env("ORBIT_LOG").unwrap_or_else(|_| EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .init();
    orbit_i18n::add_catalog(orbit_files_app::CATALOG_EN);
    language::apply(&Store::from_base(&BaseDirs::from_process()));
    let cwd = std::env::current_dir().unwrap_or_else(|_| "/".into());
    let home = std::env::var_os("HOME").map_or_else(|| cwd.clone(), Into::into);
    let opts = match args::parse(std::env::args_os().skip(1), &cwd, &home) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("orbit-files: {e}");
            eprintln!("{}", text::cli_usage());
            return ExitCode::from(2);
        }
    };
    if opts.help {
        orbit_cli::say(text::cli_usage().trim_end());
        return ExitCode::SUCCESS;
    }
    let files = Files::new(opts);
    let result = wayland::run(|rt| {
        orbit_look::follow(rt, |t| t)?;
        files.borrow_mut().install(rt)
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("orbit-files: {e}");
            ExitCode::FAILURE
        }
    }
}
