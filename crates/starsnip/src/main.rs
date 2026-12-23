// SPDX-License-Identifier: LicenseRef-MOL-1.0
mod ui;

use orbit_i18n::tr;
use std::process::ExitCode;

fn main() -> ExitCode {
    orbit_cli::standard!("[--area | --window | --screen] [--delay <s>]");
    orbit_i18n::add_catalog(starsnip::CATALOG_EN);
    let base = orbit_xdg::BaseDirs::from_process();
    orbit_settings::language::apply(&orbit_settings::Store::from_base(&base));
    let given: Vec<String> = orbit_cli::args().skip(1).collect();
    let args = match starsnip::Args::parse(&given) {
        Ok(args) => args,
        Err(starsnip::BadArgs(arg)) => {
            eprintln!("starsnip: {}: {arg}", tr("unbekanntes Argument"));
            return ExitCode::from(2);
        }
    };
    if orbit_kit::wayland::run(|rt| {
        orbit_look::follow(rt, |t| t)?;
        ui::install(rt, args)
    })
    .is_err()
    {
        eprintln!("{}", tr("Starsnip konnte nicht gestartet werden"));
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
