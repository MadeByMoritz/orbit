// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Starsnip, the screenshot tool of the PinkStarOS desktop, without its
//! windows.
//!
//! The compositor takes the pictures; Starsnip asks it through the same
//! actions the Print key is bound to and shows what came out. This crate
//! holds what can be tested without a display: the arguments, the delays,
//! reading the picture and filing a copy of it.

use orbit_kit::tiny_skia::{ColorU8, Pixmap};
use orbit_settings::{language, Store};
use orbit_xdg::{launch_entry, AppIndex, BaseDirs, LaunchOptions, MimeApps, MimeDb};
use std::path::{Path, PathBuf};

/// English texts; German is the source language.
pub const CATALOG_EN: &str = include_str!("../i18n/en.toml");

/// Seconds to wait before the picture, as offered in the window.
pub const DELAYS: [u64; 4] = [0, 3, 5, 10];

/// The longest delay the command line takes.
pub const MAX_DELAY: u64 = 60;

/// Pictures wider or higher than this are not shown (several 8K screens
/// side by side stay below it).
const MAX_SIDE: u32 = 32_768;

/// What is taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// An area chosen with the mouse.
    Area,
    /// The active window with its frame.
    Window,
    /// The screen under the pointer.
    Screen,
}

impl Mode {
    /// The action of the compositor, written like in the key bindings.
    pub fn action(self) -> &'static str {
        match self {
            Mode::Area => "screenshot-area",
            Mode::Window => "screenshot-window",
            Mode::Screen => "screenshot",
        }
    }
}

/// Sound of a video as offered in the window: what the computer plays,
/// and the microphone.
pub const SOUNDS: [(bool, bool); 4] = [(false, false), (true, false), (false, true), (true, true)];

/// The program that records videos; it finishes the file and tells where
/// it is when it is stopped.
pub const RECORDER: &str = "orbit-record";

/// The arguments with which the recorder takes `mode` with sound number
/// `sound` of [`SOUNDS`]. The area is chosen there, the window is the
/// active one, the screen the one it is on.
pub fn recorder_args(mode: Mode, sound: usize) -> Vec<&'static str> {
    let mut args = vec![match mode {
        Mode::Area => "--area",
        Mode::Window => "--window",
        Mode::Screen => "--screen",
    }];
    let (played, spoken) = SOUNDS.get(sound).copied().unwrap_or_default();
    if played {
        args.push("--sound");
    }
    if spoken {
        args.push("--microphone");
    }
    args
}

/// Whether a video is being recorded right now.
pub fn recording() -> bool {
    std::process::Command::new(RECORDER)
        .arg("--status")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Ends the recording that runs; whether there was one.
pub fn stop_recording() -> bool {
    std::process::Command::new(RECORDER)
        .arg("--stop")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Starts the recorder, which lives on after Starsnip.
pub fn start_recording(mode: Mode, sound: usize) -> std::io::Result<()> {
    std::process::Command::new(RECORDER)
        .args(recorder_args(mode, sound))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(drop)
}

/// What the command line asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Args {
    /// Take this right away instead of showing the window first.
    pub mode: Option<Mode>,
    /// Seconds to wait before the picture.
    pub delay: u64,
}

/// A wrong command line; the text names the argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadArgs(pub String);

impl Args {
    pub fn parse<S: AsRef<str>>(args: &[S]) -> Result<Self, BadArgs> {
        let mut out = Self::default();
        let mut rest = args.iter().map(AsRef::as_ref);
        while let Some(arg) = rest.next() {
            let mode = match arg {
                "--area" => Mode::Area,
                "--window" => Mode::Window,
                "--screen" => Mode::Screen,
                "--delay" => {
                    let seconds = rest.next().and_then(|s| s.parse::<u64>().ok());
                    out.delay = seconds
                        .filter(|s| *s <= MAX_DELAY)
                        .ok_or_else(|| BadArgs("--delay".into()))?;
                    continue;
                }
                other => return Err(BadArgs(other.to_owned())),
            };
            if out.mode.replace(mode).is_some() {
                return Err(BadArgs(arg.to_owned()));
            }
        }
        Ok(out)
    }
}

/// Reads a PNG the compositor wrote into a premultiplied pixmap.
pub fn decode(path: &Path) -> Option<Pixmap> {
    let file = std::fs::File::open(path).ok()?;
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width, info.height);
    if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE {
        return None;
    }
    let mut pixmap = Pixmap::new(w, h)?;
    let channels = info.color_type.samples();
    for (out, s) in pixmap
        .pixels_mut()
        .iter_mut()
        .zip(buf.chunks_exact(channels))
    {
        let (r, g, b, a) = match *s {
            [v] => (v, v, v, 255),
            [v, a] => (v, v, v, a),
            [r, g, b] => (r, g, b, 255),
            [r, g, b, a, ..] => (r, g, b, a),
            [] => return None,
        };
        *out = ColorU8::from_rgba(r, g, b, a).premultiply();
    }
    Some(pixmap)
}

/// Puts a copy of `file` into `dir` under its own name, or with a number
/// behind it when that name is taken. Nothing is ever overwritten.
pub fn save_copy(file: &Path, dir: &Path) -> std::io::Result<PathBuf> {
    let name = file
        .file_name()
        .ok_or_else(|| std::io::Error::other("no file name"))?;
    let stem = file.file_stem().unwrap_or(name).to_string_lossy();
    let ext = file
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let mut target = dir.join(name);
    let mut n = 1;
    loop {
        // `create_new` refuses a name that exists, also one that appeared
        // since the last look.
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(mut out) => {
                let copied = std::fs::File::open(file).and_then(|mut source| {
                    std::io::copy(&mut source, &mut out)?;
                    out.sync_all()
                });
                return match copied {
                    Ok(()) => Ok(target),
                    Err(e) => {
                        let _ = std::fs::remove_file(&target);
                        Err(e)
                    }
                };
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && n < 1000 => {
                n += 1;
                target = dir.join(format!("{stem} ({n}){ext}"));
            }
            Err(e) => return Err(e),
        }
    }
}

/// Starts the default application for a file of type `mime` with `path`.
/// Reads the application database, so call it off the event loop.
pub fn open_with_default(path: &Path, mime: &str) -> Result<(), String> {
    let base = BaseDirs::from_process();
    let env = language::environment(&Store::from_base(&base));
    let apps = AppIndex::load(&base, &env);
    let assoc = MimeApps::load(&base, &env);
    let db = MimeDb::load(&base);
    let entry = assoc
        .default_app(mime, &db, &apps)
        .ok_or_else(|| format!("no application for {mime}"))?;
    launch_entry(
        entry,
        None,
        &[path.to_string_lossy().into_owned()],
        &LaunchOptions::default(),
        &env,
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn english_catalog_is_complete() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        orbit_i18n::check::assert_complete(&src, CATALOG_EN);
    }

    #[test]
    fn arguments() {
        let none: [&str; 0] = [];
        assert_eq!(Args::parse(&none), Ok(Args::default()));
        assert_eq!(
            Args::parse(&["--area"]),
            Ok(Args {
                mode: Some(Mode::Area),
                delay: 0
            })
        );
        assert_eq!(
            Args::parse(&["--delay", "5", "--window"]),
            Ok(Args {
                mode: Some(Mode::Window),
                delay: 5
            })
        );
        assert_eq!(
            Args::parse(&["--delay", "3"]),
            Ok(Args {
                mode: None,
                delay: 3
            })
        );
        for bad in [
            &["--delay"][..],
            &["--delay", "x"],
            &["--delay", "61"],
            &["--delay", "-1"],
            &["--screen", "--area"],
            &["bild.png"],
        ] {
            assert!(Args::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_recorder_is_told_what_and_with_which_sound() {
        assert_eq!(recorder_args(Mode::Screen, 0), ["--screen"]);
        assert_eq!(recorder_args(Mode::Area, 1), ["--area", "--sound"]);
        assert_eq!(recorder_args(Mode::Window, 2), ["--window", "--microphone"]);
        assert_eq!(
            recorder_args(Mode::Screen, 3),
            ["--screen", "--sound", "--microphone"]
        );
        // A choice there is not means no sound.
        assert_eq!(recorder_args(Mode::Screen, 9), ["--screen"]);
    }

    #[test]
    fn modes_name_the_actions_of_the_compositor() {
        for mode in [Mode::Area, Mode::Window, Mode::Screen] {
            let action: Result<orbit_ipc::Action, _> = mode.action().parse();
            assert!(action.is_ok(), "{}", mode.action());
        }
    }

    fn write_png(path: &Path, w: u32, h: u32, rgba: &[u8]) {
        let file = std::fs::File::create(path).unwrap();
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), w, h);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(rgba).unwrap();
    }

    #[test]
    fn pictures_are_read_premultiplied() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.png");
        write_png(&file, 2, 1, &[255, 0, 0, 255, 0, 200, 0, 128]);
        let pixmap = decode(&file).unwrap();
        assert_eq!((pixmap.width(), pixmap.height()), (2, 1));
        let px = pixmap.pixels();
        assert_eq!((px[0].red(), px[0].alpha()), (255, 255));
        assert_eq!((px[1].green(), px[1].alpha()), (100, 128));
        assert!(decode(&dir.path().join("missing.png")).is_none());
        std::fs::write(&file, b"no picture").unwrap();
        assert!(decode(&file).is_none());
    }

    #[test]
    fn copies_never_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("shot.png");
        std::fs::write(&source, b"one").unwrap();
        let target = dir.path().join("target");
        std::fs::create_dir(&target).unwrap();
        assert_eq!(
            save_copy(&source, &target).unwrap(),
            target.join("shot.png")
        );
        std::fs::write(&source, b"two").unwrap();
        assert_eq!(
            save_copy(&source, &target).unwrap(),
            target.join("shot (2).png")
        );
        assert_eq!(
            save_copy(&source, &target).unwrap(),
            target.join("shot (3).png")
        );
        assert_eq!(std::fs::read(target.join("shot.png")).unwrap(), b"one");
        assert_eq!(std::fs::read(target.join("shot (2).png")).unwrap(), b"two");
        assert!(save_copy(&source, &dir.path().join("nowhere")).is_err());
    }
}
