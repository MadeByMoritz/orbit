// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Asset build tool for the PinkStarOS desktop.
//!
//! Turns the hand-written sources below `assets/` into installable files
//! below `dist/`. Run `xtask-assets help` for the list of commands.

mod compose;
mod cursors;
mod emoji;
mod error;
mod icons;
mod raster;
mod sheet;
mod svg;
mod theme;
mod themes;
mod towns;
mod xcursor;

use std::path::PathBuf;

pub use error::{Context, Error, Result};

const USAGE: &str = "\
usage: xtask-assets <command> [--preview] [--root PATH]

commands:
  cursors   build the Xcursor theme into dist/cursors/
  icons     build the icon theme and avatars into dist/icons/
  theme     build both and merge them into dist/theme/
  themes    build the GTK 3, GTK 4 and Kvantum themes into dist/themes/
  towns     pack the towns and their time zones for orbit-timezone
  emoji     pack the emoji and their names for orbit-emoji
  help      show this text

--preview also writes contact sheets as PNG next to the output
--from names the list of GeoNames for `towns` (cities15000.txt), and for
  `emoji` the directory with emoji-test.txt and the annotations of CLDR
--root names the repository; otherwise it is the one around the current directory";

/// A file that tells this repository from any other directory.
const MARKER: &str = "crates/xtask-assets/Cargo.toml";

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let command = args.next();
    let mut preview = false;
    let mut root = None;
    let mut from = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--preview" => preview = true,
            "--root" => {
                let path = args
                    .next()
                    .ok_or_else(|| Error::new("--root wants a path"))?;
                root = Some(PathBuf::from(path));
            }
            "--from" => {
                let path = args
                    .next()
                    .ok_or_else(|| Error::new("--from wants a path"))?;
                from = Some(PathBuf::from(path));
            }
            other => return Err(Error::new(format!("unknown option `{other}`\n\n{USAGE}"))),
        }
    }
    if matches!(command.as_deref(), Some("help" | "--help" | "-h")) {
        println!("{USAGE}");
        return Ok(());
    }
    let root = repo_root(root)?;
    match command.as_deref() {
        Some("cursors") => cursors::build(&root, preview).map(drop),
        Some("icons") => icons::build(&root, preview).map(drop),
        Some("theme") => theme::build(&root, preview),
        Some("themes") => themes::build(&root).map(drop),
        Some("towns") => {
            let from = from.ok_or_else(|| Error::new("towns wants --from cities15000.txt"))?;
            towns::build(&root, &from)
        }
        Some("emoji") => {
            let from = from.ok_or_else(|| Error::new("emoji wants --from DIRECTORY"))?;
            emoji::build(&root, &from)
        }
        Some(other) => Err(Error::new(format!("unknown command `{other}`\n\n{USAGE}"))),
        None => Err(Error::new(USAGE)),
    }
}

/// The repository: `--root`, or the current directory or one above it. Never
/// the place this program was built in, which may be another copy.
fn repo_root(given: Option<PathBuf>) -> Result<PathBuf> {
    let start = match given {
        Some(p) => p,
        None => std::env::current_dir().context(|| "cannot tell the current directory".into())?,
    };
    let start = start
        .canonicalize()
        .context(|| format!("cannot resolve {}", start.display()))?;
    start
        .ancestors()
        .find(|d| d.join(MARKER).is_file())
        .map(PathBuf::from)
        .ok_or_else(|| {
            Error::new(format!(
                "{} is not inside the repository (no {MARKER}); use --root PATH",
                start.display()
            ))
        })
}
