// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! What `orbit-record` knows without a screen: its arguments, where a
//! video goes and what it is called, and how picture and sound get from
//! PipeWire through the encoders into the file.

use std::path::{Path, PathBuf};

use orbit_i18n::{language, Language};
use orbit_xdg::{BaseDirs, UserDir, UserDirs};

/// English texts; German is the source language.
pub const CATALOG_EN: &str = include_str!("../i18n/en.toml");

/// Pictures in a second.
pub const RATE: u32 = 30;
/// The largest picture every encoder here takes; larger screens are made
/// smaller for the video.
pub const LARGEST: (u32, u32) = (3840, 2160);

/// What is recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    /// A screen by its connector; without one the screen of the active
    /// window.
    Screen(Option<String>),
    /// A window by its number in the compositor; without one the active
    /// window.
    Window(Option<u64>),
    /// An area of a screen; without one it is chosen with the mouse.
    Area(Option<Area>),
}

/// A rectangle on a screen in logical pixels from its top left corner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Area {
    pub output: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Area {
    /// `NAME:X,Y,WxH`, as `--area` takes it.
    pub fn parse(text: &str) -> Option<Self> {
        let (output, rest) = text.rsplit_once(':')?;
        let (at, size) = rest.rsplit_once(',')?;
        let (x, y) = at.split_once(',')?;
        let (width, height) = size.split_once('x')?;
        let area = Self {
            output: output.to_owned(),
            x: x.parse().ok()?,
            y: y.parse().ok()?,
            width: width.parse().ok()?,
            height: height.parse().ok()?,
        };
        (!area.output.is_empty() && area.x >= 0 && area.y >= 0 && area.width > 0 && area.height > 0)
            .then_some(area)
    }
}

/// What the program is asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Task {
    Record(Recording),
    /// End the recording that runs.
    Stop,
    /// End the recording that runs, or start this one.
    Toggle(Recording),
    /// Tell whether a recording runs.
    Status,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recording {
    pub what: What,
    /// What the computer plays.
    pub sound: bool,
    pub microphone: bool,
    /// The pointer is in the picture.
    pub pointer: bool,
}

impl Default for Recording {
    fn default() -> Self {
        Self {
            what: What::Screen(None),
            sound: false,
            microphone: false,
            pointer: true,
        }
    }
}

/// A wrong command line; the text names the argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadArgs(pub String);

pub const SYNOPSIS: [&str; 3] = [
    "[--screen [<name>] | --window [<id>] | --area [<name>:<x>,<y>,<w>x<h>]] [--sound] [--microphone] [--no-pointer]",
    "--toggle [...]",
    "--stop | --status",
];

impl Task {
    pub fn parse<S: AsRef<str>>(args: &[S]) -> Result<Self, BadArgs> {
        let mut recording = Recording::default();
        let (mut stop, mut toggle, mut status, mut chosen) = (false, false, false, false);
        let mut rest = args.iter().map(AsRef::as_ref).peekable();
        while let Some(arg) = rest.next() {
            // The value of an option, if the next word is one.
            let mut value = || rest.next_if(|next| !next.starts_with("--"));
            let what = match arg {
                "--screen" => What::Screen(value().map(str::to_owned)),
                "--window" => match value() {
                    Some(id) => {
                        What::Window(Some(id.parse().map_err(|_| BadArgs("--window".into()))?))
                    }
                    None => What::Window(None),
                },
                "--area" => match value() {
                    Some(area) => What::Area(Some(
                        Area::parse(area).ok_or_else(|| BadArgs("--area".into()))?,
                    )),
                    None => What::Area(None),
                },
                other => {
                    match other {
                        "--sound" => recording.sound = true,
                        "--microphone" => recording.microphone = true,
                        "--no-pointer" => recording.pointer = false,
                        "--stop" => stop = true,
                        "--toggle" => toggle = true,
                        "--status" => status = true,
                        _ => return Err(BadArgs(other.to_owned())),
                    }
                    continue;
                }
            };
            if std::mem::replace(&mut chosen, true) {
                return Err(BadArgs(arg.to_owned()));
            }
            recording.what = what;
        }
        let asked = chosen || recording != Recording::default();
        match (stop, toggle, status) {
            (false, false, false) => Ok(Task::Record(recording)),
            (false, true, false) => Ok(Task::Toggle(recording)),
            (true, false, false) if !asked => Ok(Task::Stop),
            (false, false, true) if !asked => Ok(Task::Status),
            (true, ..) => Err(BadArgs("--stop".into())),
            _ => Err(BadArgs("--status".into())),
        }
    }
}

/// Folder and file names in the language of the desktop.
fn names() -> (&'static str, &'static str) {
    match language() {
        Language::German => ("Bildschirmaufnahmen", "Bildschirmaufnahme"),
        Language::English => ("Screen recordings", "Screen recording"),
    }
}

/// The folder for recordings: `<XDG_VIDEOS_DIR>/Bildschirmaufnahmen`;
/// without a configured video directory `~/Videos`.
pub fn directory(base: &BaseDirs) -> PathBuf {
    UserDirs::load(base)
        .get(UserDir::Videos)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| base.home.join("Videos"))
        .join(names().0)
}

/// `Bildschirmaufnahme_2026-12-23_17-30-05.mp4`, with `-2`, `-3` ... if
/// taken.
pub fn file_path(dir: &Path, time: (i32, u32, u32, u32, u32, u32), extension: &str) -> PathBuf {
    let (y, mo, d, h, mi, s) = time;
    let stem = format!("{}_{y:04}-{mo:02}-{d:02}_{h:02}-{mi:02}-{s:02}", names().1);
    let mut path = dir.join(format!("{stem}.{extension}"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{stem}-{n}.{extension}"));
        n += 1;
    }
    path
}

/// Pixels to cut from each side of the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Crop {
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
}

/// The cut for `area` in a stream of `stream` pixels that shows a screen
/// of `screen` logical pixels. `None` when nothing of the area is left.
pub fn crop(area: &Area, screen: (i32, i32), stream: (u32, u32)) -> Option<Crop> {
    if screen.0 <= 0 || screen.1 <= 0 {
        return None;
    }
    let fx = f64::from(stream.0) / f64::from(screen.0);
    let fy = f64::from(stream.1) / f64::from(screen.1);
    let left = ((f64::from(area.x) * fx).round() as u32).min(stream.0);
    let top = ((f64::from(area.y) * fy).round() as u32).min(stream.1);
    let right = ((f64::from(area.x + area.width) * fx).round() as u32).min(stream.0);
    let bottom = ((f64::from(area.y + area.height) * fy).round() as u32).min(stream.1);
    (right > left + 1 && bottom > top + 1).then_some(Crop {
        left,
        top,
        right: stream.0 - right,
        bottom: stream.1 - bottom,
    })
}

/// The size of the video for a picture of `size`: even numbers, as the
/// encoders want them, and no larger than [`LARGEST`], in the same shape.
pub fn video_size(size: (u32, u32)) -> (u32, u32) {
    let (w, h) = (size.0.max(2), size.1.max(2));
    let fit = (f64::from(LARGEST.0) / f64::from(w))
        .min(f64::from(LARGEST.1) / f64::from(h))
        .min(1.0);
    let even = |v: u32| (((f64::from(v) * fit).floor() as u32) & !1).max(2);
    (even(w), even(h))
}

/// Bits in a second for a picture of `size`: 8 Mbit/s for 1920x1080, more
/// for larger and less for smaller pictures, within reason.
pub fn bit_rate(size: (u32, u32)) -> u32 {
    (size.0.saturating_mul(size.1).saturating_mul(4)).clamp(1_500_000, 24_000_000)
}

/// The video encoders this program knows, the best first: the graphics
/// card, then the processor.
pub const VIDEO: [&str; 4] = ["vah264lpenc", "vah264enc", "openh264enc", "vp8enc"];
/// The sound encoders for a file with H.264, the most widely played first.
pub const SOUND: [&str; 5] = [
    "fdkaacenc",
    "voaacenc",
    "avenc_aac",
    "lamemp3enc",
    "opusenc",
];

/// File type of a video with this video encoder.
pub fn extension(video: &str) -> &'static str {
    if video == "vp8enc" {
        "webm"
    } else {
        "mp4"
    }
}

/// A recording as the pipeline needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// Node of the picture in PipeWire.
    pub node: u32,
    pub crop: Option<Crop>,
    /// Size of the video.
    pub size: (u32, u32),
    /// One of [`VIDEO`].
    pub video: &'static str,
    /// One of [`SOUND`], when there is sound.
    pub sound_encoder: Option<&'static str>,
    pub sound: bool,
    pub microphone: bool,
    pub file: PathBuf,
}

fn video_encoder(element: &str, size: (u32, u32)) -> String {
    let rate = bit_rate(size);
    // A key frame every two seconds, so a player can jump.
    let keys = RATE * 2;
    match element {
        // Constant quality is what every graphics card offers.
        "vah264lpenc" | "vah264enc" => format!(
            "{element} rate-control=cqp qpi=21 qpp=23 b-frames=0 key-int-max={keys} ! h264parse"
        ),
        "openh264enc" => format!(
            "openh264enc bitrate={rate} rate-control=bitrate complexity=medium gop-size={keys} multi-thread=4 usage-type=screen ! h264parse"
        ),
        _ => format!(
            "vp8enc deadline=1 cpu-used=6 threads=4 end-usage=vbr target-bitrate={rate} keyframe-max-dist={keys}"
        ),
    }
}

fn sound_encoder(element: &str) -> String {
    match element {
        "lamemp3enc" => "lamemp3enc target=bitrate bitrate=192 cbr=true ! mpegaudioparse".into(),
        "opusenc" => "opusenc bitrate=160000".into(),
        aac => format!("{aac} bitrate=160000 ! aacparse"),
    }
}

/// A file name as a property in a pipeline description.
fn quoted(path: &Path) -> String {
    let text = path.to_string_lossy();
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

impl Plan {
    /// The layout of raw pictures the video encoder takes.
    fn raw(&self) -> &'static str {
        if self.video.starts_with("va") {
            "NV12"
        } else {
            "I420"
        }
    }

    /// The pipeline, as `gst-launch-1.0` would take it.
    pub fn describe(&self) -> String {
        let mux = if extension(self.video) == "webm" {
            "webmmux name=mux"
        } else {
            // The index goes to the front when the file is finished, so
            // it plays while it still loads.
            "mp4mux name=mux faststart=true"
        };
        let crop = self.crop.map_or(String::new(), |c| {
            format!(
                "videocrop left={} top={} right={} bottom={} ! ",
                c.left, c.top, c.right, c.bottom
            )
        });
        // PipeWire hands out a picture when the screen changed; a still
        // screen is repeated so the video keeps its time.
        let mut text = format!(
            "{mux} ! filesink location={file} \
             pipewiresrc path={node} do-timestamp=true keepalive-time={repeat} always-copy=true ! \
             queue leaky=downstream max-size-buffers=4 max-size-bytes=0 max-size-time=0 ! \
             {crop}videorate drop-only=true max-rate={RATE} ! \
             videoconvertscale add-borders=true n-threads=4 ! \
             video/x-raw,format={raw},width={w},height={h},pixel-aspect-ratio=1/1 ! \
             {encoder} ! queue ! mux.",
            file = quoted(&self.file),
            node = self.node,
            repeat = 1000 / RATE,
            raw = self.raw(),
            w = self.size.0,
            h = self.size.1,
            encoder = video_encoder(self.video, self.size),
        );
        let Some(encoder) = self.sound_encoder else {
            return text;
        };
        // What the computer plays is the monitor of its output.
        let played = "pulsesrc device=@DEFAULT_MONITOR@ client-name=orbit-record ! audioconvert ! audioresample";
        let spoken = "pulsesrc client-name=orbit-record ! audioconvert ! audioresample";
        let finish = format!(
            "audioconvert ! audioresample ! audio/x-raw,rate=48000,channels=2 ! {} ! queue ! mux.",
            sound_encoder(encoder)
        );
        match (self.sound, self.microphone) {
            // The mixer keeps the time itself and does not wait for a
            // source that is silent. (Left to wait, it never lets the file
            // end once picture and two sounds come together.)
            (true, true) => text.push_str(&format!(
                " audiomixer name=mix force-live=true ignore-inactive-pads=true ! {finish} \
                 {played} ! queue ! mix. {spoken} ! queue ! mix."
            )),
            (true, false) => text.push_str(&format!(" {played} ! {finish}")),
            (false, true) => text.push_str(&format!(" {spoken} ! {finish}")),
            (false, false) => {}
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_catalog_is_complete() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        orbit_i18n::check::assert_complete(&src, CATALOG_EN);
    }

    fn record(what: What) -> Recording {
        Recording {
            what,
            ..Recording::default()
        }
    }

    #[test]
    fn arguments() {
        let none: [&str; 0] = [];
        assert_eq!(Task::parse(&none), Ok(Task::Record(Recording::default())));
        assert_eq!(
            Task::parse(&["--screen", "eDP-1", "--sound"]),
            Ok(Task::Record(Recording {
                what: What::Screen(Some("eDP-1".into())),
                sound: true,
                ..Recording::default()
            }))
        );
        assert_eq!(
            Task::parse(&["--window", "--microphone", "--no-pointer"]),
            Ok(Task::Record(Recording {
                what: What::Window(None),
                microphone: true,
                pointer: false,
                ..Recording::default()
            }))
        );
        assert_eq!(
            Task::parse(&["--window", "17"]),
            Ok(Task::Record(record(What::Window(Some(17)))))
        );
        assert_eq!(
            Task::parse(&["--area"]),
            Ok(Task::Record(record(What::Area(None))))
        );
        assert_eq!(
            Task::parse(&["--toggle", "--area", "DP-2:10,20,300x200"]),
            Ok(Task::Toggle(record(What::Area(Some(Area {
                output: "DP-2".into(),
                x: 10,
                y: 20,
                width: 300,
                height: 200
            })))))
        );
        assert_eq!(Task::parse(&["--stop"]), Ok(Task::Stop));
        assert_eq!(Task::parse(&["--status"]), Ok(Task::Status));
        for bad in [
            &["--window", "x"][..],
            &["--area", "DP-2"],
            &["--area", "DP-2:1,2,0x5"],
            &["--area", ":1,2,3x5"],
            &["--screen", "--window"],
            &["--stop", "--sound"],
            &["--stop", "--toggle"],
            &["--status", "--screen"],
            &["video.mp4"],
        ] {
            assert!(Task::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn an_area_is_cut_in_the_pixels_of_the_stream() {
        let area = Area {
            output: "X".into(),
            x: 100,
            y: 50,
            width: 400,
            height: 300,
        };
        // A screen at scale 2: twice the pixels.
        assert_eq!(
            crop(&area, (1280, 800), (2560, 1600)),
            Some(Crop {
                left: 200,
                top: 100,
                right: 2560 - 1000,
                bottom: 1600 - 700
            })
        );
        // Beyond the screen: what is on it.
        let wide = Area {
            width: 5000,
            ..area.clone()
        };
        assert_eq!(
            crop(&wide, (1280, 800), (1280, 800)).map(|c| c.right),
            Some(0)
        );
        let off = Area {
            x: 2000,
            ..area.clone()
        };
        assert_eq!(crop(&off, (1280, 800), (1280, 800)), None);
        assert_eq!(crop(&area, (0, 0), (1280, 800)), None);
    }

    #[test]
    fn videos_have_even_sizes_and_stay_in_shape() {
        assert_eq!(video_size((1920, 1080)), (1920, 1080));
        assert_eq!(video_size((801, 601)), (800, 600));
        assert_eq!(video_size((1, 1)), (2, 2));
        // 5K becomes what the encoders take, 16:9 as before.
        assert_eq!(video_size((5120, 2880)), (3840, 2160));
        let tall = video_size((2160, 3840));
        assert_eq!(tall, (1214, 2160));
        assert!(bit_rate((1920, 1080)) > 8_000_000 && bit_rate((1920, 1080)) < 8_500_000);
        assert_eq!(bit_rate((320, 200)), 1_500_000);
        assert_eq!(bit_rate((7680, 4320)), 24_000_000);
    }

    #[test]
    fn files_are_dated_and_never_overwritten() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let time = (2026, 12, 23, 17, 5, 9);
        let first = file_path(dir.path(), time, "mp4");
        let name = first
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        assert!(name.ends_with("_2026-12-23_17-05-09.mp4"), "{name}");
        std::fs::write(&first, b"x").unwrap_or_else(|e| panic!("{e}"));
        let second = file_path(dir.path(), time, "mp4");
        assert!(second.to_string_lossy().ends_with("_17-05-09-2.mp4"));
    }

    fn plan() -> Plan {
        Plan {
            node: 42,
            crop: None,
            size: (1280, 800),
            video: "openh264enc",
            sound_encoder: None,
            sound: false,
            microphone: false,
            file: PathBuf::from("/tmp/a \"b\".mp4"),
        }
    }

    #[test]
    fn the_pipeline_follows_the_plan() {
        let silent = plan().describe();
        assert!(silent.starts_with(
            "mp4mux name=mux faststart=true ! filesink location=\"/tmp/a \\\"b\\\".mp4\" "
        ));
        assert!(silent.contains("pipewiresrc path=42 "));
        assert!(silent.contains("format=I420,width=1280,height=800"));
        assert!(silent.contains("openh264enc bitrate=4096000 "));
        assert!(!silent.contains("pulsesrc") && !silent.contains("videocrop"));

        let both = Plan {
            crop: Some(Crop {
                left: 1,
                top: 2,
                right: 3,
                bottom: 4,
            }),
            video: "vah264enc",
            sound_encoder: Some("voaacenc"),
            sound: true,
            microphone: true,
            ..plan()
        }
        .describe();
        assert!(both.contains("videocrop left=1 top=2 right=3 bottom=4 ! videorate"));
        assert!(both.contains("format=NV12"));
        assert!(both.contains("audiomixer name=mix force-live=true ignore-inactive-pads=true ! "));
        assert!(both.contains("device=@DEFAULT_MONITOR@"));
        assert!(both.contains("voaacenc bitrate=160000 ! aacparse ! queue ! mux."));
        assert_eq!(both.matches("pulsesrc").count(), 2);

        let web = Plan {
            video: "vp8enc",
            sound_encoder: Some("opusenc"),
            microphone: true,
            ..plan()
        }
        .describe();
        assert!(web.starts_with("webmmux name=mux ! "));
        assert_eq!(web.matches("pulsesrc").count(), 1);
        assert!(!web.contains("MONITOR"));
        assert_eq!(extension("vp8enc"), "webm");
        assert_eq!(extension("vah264enc"), "mp4");
    }
}
