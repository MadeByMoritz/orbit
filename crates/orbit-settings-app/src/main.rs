// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! `orbit-settings [KATEGORIE]`: the system settings of PinkStarOS.

use std::process::ExitCode;

use orbit_kit::wayland;
use orbit_settings::{background, language, Store};
use orbit_settings_app::args;
use orbit_settings_app::backend::Backend;
use orbit_settings_app::catalog;
use orbit_settings_app::ui::window;
use orbit_xdg::BaseDirs;
use tracing_subscriber::EnvFilter;

/// The moment the demo clock stands at: 14:32:05 on 17 June 2026, summer
/// time in Berlin.
const DEMO_CLOCK: (i64, i32) = (1_781_706_725, 7200);

/// Hits printed for `--search`.
const SEARCH_HITS: usize = 4;

fn main() -> ExitCode {
    orbit_cli::version!();
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_env("ORBIT_LOG").unwrap_or_else(|_| EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .init();
    orbit_i18n::add_catalog(orbit_settings_app::CATALOG_EN);
    language::apply(&Store::from_env());
    let options = match args::parse(orbit_cli::args().skip(1)) {
        Ok(o) => o,
        Err(e) if e == args::usage() => {
            orbit_cli::say(e);
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("orbit-settings: {e}");
            return ExitCode::from(2);
        }
    };
    if let Some(text) = &options.search {
        if let Some(language) = options.language {
            orbit_i18n::set_language(language);
        }
        for hit in catalog::best(text, SEARCH_HITS) {
            orbit_cli::say(catalog::line(hit));
        }
        return ExitCode::SUCCESS;
    }
    let (backend, events) = if options.demo {
        let dirs = background::default_dirs(&BaseDirs::from_process());
        let mut backend = Backend::demo(dirs);
        backend.freeze_clock(DEMO_CLOCK.0, DEMO_CLOCK.1);
        (backend, None)
    } else {
        Backend::real()
    };
    match wayland::run(|rt| window::open(rt, &options, backend, events)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("orbit-settings: {e}");
            ExitCode::FAILURE
        }
    }
}
