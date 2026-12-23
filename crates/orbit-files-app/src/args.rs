// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Command line: places to open and options for measurements.

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::time::Duration;

use crate::location::{self, Location};
use crate::text;

/// A place to open and the entries to select in it.
#[derive(Debug, Clone, PartialEq)]
pub struct Start {
    pub location: Location,
    pub select: Vec<OsString>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Options {
    pub starts: Vec<Start>,
    pub stats: bool,
    pub dbus: bool,
    pub quit_after: Option<Duration>,
    pub help: bool,
    /// Show made-up drives instead of asking UDisks2, for screenshots
    /// and tests on machines without removable media.
    pub mock_drives: bool,
}

/// A start for `input`: folders open, files open their folder with the
/// file selected. Missing paths are an error, so a typo does not silently
/// show the home folder.
fn start_for(input: &OsStr, cwd: &Path, home: &Path, select: bool) -> Result<Start, String> {
    let shown = input.to_string_lossy();
    let location = match input.to_str() {
        Some(text) => location::parse(text, cwd, home).ok_or_else(|| text::cli_not_local(text))?,
        // A name that is not UTF-8 (an old archive, a stick written
        // elsewhere) is no address and no option, only a path.
        None => Location::Dir(cwd.join(input)),
    };
    let input: &str = &shown;
    let Location::Dir(path) = &location else {
        return Ok(Start {
            location,
            select: Vec::new(),
        });
    };
    let meta = std::fs::metadata(path).map_err(|_| text::cli_missing(input))?;
    if meta.is_dir() && !select {
        return Ok(Start {
            location,
            select: Vec::new(),
        });
    }
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Ok(Start {
            location,
            select: Vec::new(),
        });
    };
    Ok(Start {
        location: Location::Dir(parent.to_path_buf()),
        select: vec![name.to_os_string()],
    })
}

pub fn parse(
    args: impl IntoIterator<Item = impl Into<OsString>>,
    cwd: &Path,
    home: &Path,
) -> Result<Options, String> {
    let mut o = Options::default();
    let mut args = args.into_iter().map(Into::into);
    let mut only_paths = false;
    while let Some(a) = args.next() {
        let a: OsString = a;
        // Options are plain words; what is no text can only be a path.
        match a.to_str().unwrap_or("") {
            _ if only_paths => o.starts.push(start_for(&a, cwd, home, false)?),
            "--" => only_paths = true,
            "-h" | "--help" => o.help = true,
            "--stats" => o.stats = true,
            "--dbus" => o.dbus = true,
            "--mock-drives" => o.mock_drives = true,
            "--select" => {
                let v = args.next().ok_or(text::cli_select_needs_file())?;
                o.starts.push(start_for(&v, cwd, home, true)?);
            }
            "--quit-after" => {
                let v = args.next().ok_or(text::cli_quit_needs_ms())?;
                let v = v.to_string_lossy();
                let ms = v.parse().map_err(|_| text::cli_bad_duration(&v))?;
                o.quit_after = Some(Duration::from_millis(ms));
            }
            s if s.starts_with('-') && s.len() > 1 => {
                return Err(text::cli_unknown_option(s));
            }
            _ => o.starts.push(start_for(&a, cwd, home, false)?),
        }
    }
    Ok(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn opens_folders_and_selects_files() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let d = dir.path();
        std::fs::create_dir(d.join("Bilder")).unwrap_or_else(|e| panic!("{e}"));
        std::fs::write(d.join("a.txt"), b"").unwrap_or_else(|e| panic!("{e}"));
        let o =
            parse(args(&["Bilder", "a.txt", "trash:///"]), d, d).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(o.starts.len(), 3);
        assert_eq!(o.starts[0].location, Location::Dir(d.join("Bilder")));
        assert!(o.starts[0].select.is_empty());
        assert_eq!(o.starts[1].location, Location::Dir(d.to_path_buf()));
        assert_eq!(o.starts[1].select, [OsString::from("a.txt")]);
        assert_eq!(o.starts[2].location, Location::Trash);
        let o = parse(args(&["--select", "Bilder"]), d, d).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(o.starts[0].select, [OsString::from("Bilder")]);
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_utf8_is_a_path() {
        use std::os::unix::ffi::OsStringExt;
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let d = dir.path();
        // "Grüße" as Latin-1: a folder and a file in it.
        let folder = OsString::from_vec(b"Gr\xfc\xdfe".to_vec());
        let file = OsString::from_vec(b"Gr\xfc\xdfe/K\xf6ln.txt".to_vec());
        std::fs::create_dir(d.join(&folder)).unwrap_or_else(|e| panic!("{e}"));
        std::fs::write(d.join(&file), b"").unwrap_or_else(|e| panic!("{e}"));
        let o = parse([folder.clone(), file], d, d).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(o.starts[0].location, Location::Dir(d.join(&folder)));
        assert!(o.starts[0].select.is_empty());
        assert_eq!(o.starts[1].location, Location::Dir(d.join(&folder)));
        assert_eq!(
            o.starts[1].select,
            [OsString::from_vec(b"K\xf6ln.txt".to_vec())]
        );
        // One that does not exist is an error like any other.
        let missing = OsString::from_vec(b"\xff\xfe".to_vec());
        assert!(parse([missing], d, d).is_err());
    }

    #[test]
    fn reads_options_and_rejects_nonsense() {
        let d = Path::new("/");
        let o = parse(args(&["--stats", "--quit-after", "1500"]), d, d)
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(o.stats && o.starts.is_empty() && !o.mock_drives);
        assert!(parse(args(&["--mock-drives"]), d, d).is_ok_and(|o| o.mock_drives));
        assert_eq!(o.quit_after, Some(Duration::from_millis(1500)));
        assert!(parse(args(&["-h"]), d, d).is_ok_and(|o| o.help));
        assert!(parse(args(&["--laut"]), d, d).is_err());
        assert!(parse(args(&["--quit-after", "bald"]), d, d).is_err());
        assert!(parse(args(&["/gibt/es/nicht"]), d, d).is_err());
        assert!(parse(args(&["sftp://host/x"]), d, d).is_err());
    }
}
