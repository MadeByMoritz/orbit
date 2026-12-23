// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Actions that key bindings and IPC clients can trigger.

use std::fmt;
use std::str::FromStr;

/// A direction for focus, move, swap and resize.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    pub const ALL: [Direction; 4] = [
        Direction::Left,
        Direction::Right,
        Direction::Up,
        Direction::Down,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Direction::Left => "left",
            Direction::Right => "right",
            Direction::Up => "up",
            Direction::Down => "down",
        }
    }
}

impl FromStr for Direction {
    type Err = ParseActionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "left" => Ok(Direction::Left),
            "right" => Ok(Direction::Right),
            "up" => Ok(Direction::Up),
            "down" => Ok(Direction::Down),
            other => Err(ParseActionError(format!(
                "unknown direction '{other}' (left, right, up, down)"
            ))),
        }
    }
}

/// A change to one screen, see [`Action::Output`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum OutputOp {
    /// Resolution in device pixels and, optionally, the refresh rate in
    /// millihertz; without a rate the compositor picks the best one.
    Mode {
        width: i32,
        height: i32,
        refresh_mhz: Option<i32>,
    },
    /// Scale in thousandths (1250 is 1.25), so the action stays hashable.
    Scale(u32),
    /// Top left corner in the global logical space.
    Position(i32, i32),
    Enable,
    Disable,
    /// Show the same picture as another screen, or stop doing so.
    Mirror(Option<String>),
    /// How far the screen is turned clockwise: 0, 90, 180 or 270 degrees.
    Rotate(u16),
    /// Makes it the main screen, which has the panel.
    Primary,
    /// High dynamic range, on screens that show it.
    Hdr(bool),
    /// Brightness of white with HDR, in candela per square metre.
    White(u32),
    /// The colour profile: the path of an ICC file, `edid` for what the
    /// screen says itself, or none.
    Profile(Option<String>),
}

/// Parse `WIDTHxHEIGHT` or `WIDTHxHEIGHT@HZ` (the rate may have decimals).
pub fn parse_mode(text: &str) -> Option<(i32, i32, Option<i32>)> {
    let (size, rate) = match text.split_once('@') {
        Some((size, rate)) => (size, Some(rate)),
        None => (text, None),
    };
    let (w, h) = size.split_once(['x', 'X'])?;
    let w: i32 = w.trim().parse().ok().filter(|w| (1..=65_535).contains(w))?;
    let h: i32 = h.trim().parse().ok().filter(|h| (1..=65_535).contains(h))?;
    let rate = match rate {
        None => None,
        Some(rate) => {
            let hz: f64 = rate.trim().trim_end_matches("Hz").trim().parse().ok()?;
            if !hz.is_finite() || !(1.0..=1000.0).contains(&hz) {
                return None;
            }
            Some((hz * 1000.0).round() as i32)
        }
    };
    Some((w, h, rate))
}

/// Write a mode like [`parse_mode`] reads it: `1920x1080@60`,
/// `2560x1440@59.951`.
pub fn format_mode(width: i32, height: i32, refresh_mhz: Option<i32>) -> String {
    match refresh_mhz {
        None => format!("{width}x{height}"),
        Some(mhz) => format!("{width}x{height}@{}", format_thousandths(i64::from(mhz))),
    }
}

/// `1250` as `1.25`, `60000` as `60`.
fn format_thousandths(value: i64) -> String {
    let text = format!("{}.{:03}", value / 1000, value % 1000);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

impl fmt::Display for OutputOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OutputOp::Mode {
                width,
                height,
                refresh_mhz,
            } => write!(f, "mode {}", format_mode(*width, *height, *refresh_mhz)),
            OutputOp::Scale(s) => write!(f, "scale {}", format_thousandths(i64::from(*s))),
            OutputOp::Position(x, y) => write!(f, "position {x} {y}"),
            OutputOp::Enable => f.write_str("enable"),
            OutputOp::Disable => f.write_str("disable"),
            OutputOp::Mirror(Some(source)) => write!(f, "mirror {}", quote_word(source)),
            OutputOp::Mirror(None) => f.write_str("mirror off"),
            OutputOp::Rotate(degrees) => write!(f, "rotate {degrees}"),
            OutputOp::Primary => f.write_str("primary"),
            OutputOp::Hdr(on) => f.write_str(if *on { "hdr on" } else { "hdr off" }),
            OutputOp::White(n) => write!(f, "white {n}"),
            OutputOp::Profile(Some(p)) => write!(f, "profile {}", quote_word(p)),
            OutputOp::Profile(None) => f.write_str("profile none"),
        }
    }
}

fn parse_output_op(words: &[String]) -> Result<OutputOp, ParseActionError> {
    let err = |text: &str| Err(ParseActionError(text.to_owned()));
    match words {
        [verb, mode] if verb == "mode" => match parse_mode(mode) {
            Some((width, height, refresh_mhz)) => Ok(OutputOp::Mode {
                width,
                height,
                refresh_mhz,
            }),
            None => err("output mode wants WIDTHxHEIGHT or WIDTHxHEIGHT@HZ, e.g. 1920x1080@60"),
        },
        [verb, scale] if verb == "scale" => match scale.parse::<f64>() {
            Ok(s) if s.is_finite() && (0.5..=4.0).contains(&s) => {
                Ok(OutputOp::Scale((s * 1000.0).round() as u32))
            }
            _ => err("output scale wants a number from 0.5 to 4, e.g. 1.25"),
        },
        [verb, x, y] if verb == "position" => match (x.parse(), y.parse()) {
            (Ok(x), Ok(y)) => Ok(OutputOp::Position(x, y)),
            _ => err("output position wants two whole numbers: x y"),
        },
        [verb, degrees] if verb == "rotate" => match degrees.parse() {
            Ok(d @ (0 | 90 | 180 | 270)) => Ok(OutputOp::Rotate(d)),
            _ => err("output rotate wants 0, 90, 180 or 270"),
        },
        [verb, on] if verb == "hdr" => match on.as_str() {
            "on" => Ok(OutputOp::Hdr(true)),
            "off" => Ok(OutputOp::Hdr(false)),
            _ => err("output hdr wants on or off"),
        },
        [verb, light] if verb == "white" => match light.parse() {
            Ok(n @ 80..=500) => Ok(OutputOp::White(n)),
            _ => err("output white wants a number from 80 to 500"),
        },
        [verb, profile] if verb == "profile" && !profile.is_empty() => Ok(OutputOp::Profile(
            (profile != "none").then(|| profile.clone()),
        )),
        [verb] if verb == "primary" => Ok(OutputOp::Primary),
        [verb] if verb == "enable" => Ok(OutputOp::Enable),
        [verb] if verb == "disable" => Ok(OutputOp::Disable),
        [verb, source] if verb == "mirror" && !source.is_empty() => {
            Ok(OutputOp::Mirror((source != "off").then(|| source.clone())))
        }
        _ => err(
            "output wants: <name> mode <WxH[@Hz]> | scale <s> | position <x> <y> | enable | \
             disable | mirror <name|off> | rotate <0|90|180|270> | primary | hdr <on|off> | \
             white <80..500> | profile <file|edid|none>",
        ),
    }
}

/// Something the compositor can do.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Action {
    /// Start a program; arguments are split like a shell would split them
    /// (whitespace, single and double quotes), without any shell expansion.
    Spawn(Vec<String>),
    /// Start the configured terminal.
    Terminal,
    Close,
    Fullscreen,
    ToggleFloating,
    Maximize,
    Minimize,
    /// Bring back the most recently minimised window of the current desktop.
    Unminimize,
    Focus(Direction),
    Move(Direction),
    Swap(Direction),
    /// Move the split next to the focused window in a direction.
    Resize(Direction),
    /// Show desktop 1..=9 on the focused output.
    Desktop(u8),
    /// The next (`true`) or previous desktop, without going around.
    DesktopStep(bool),
    /// Send the focused window to desktop 1..=9.
    MoveToDesktop(u8),
    /// Switch the current desktop between the free layout and tiling.
    ToggleTiling,
    /// Keep the focused window above other floating windows (toggle).
    KeepAbove,
    /// Show the focused window: switch to its desktop and restore it.
    Activate,
    /// The window switcher: go to the window used before this one (`true`)
    /// or the other way round, and on through the windows while the
    /// modifier of the shortcut stays down. Letting go shows the window
    /// that is chosen then.
    SwitchWindow(bool),
    /// Run an action on a specific window instead of the focused one.
    Window(u64, Box<Action>),
    /// Terminal windows only: more opaque (`true`) or more transparent.
    Opacity(bool),
    /// Make the neighbouring output the active one.
    FocusOutput(Direction),
    /// Send the focused window to the neighbouring output.
    MoveToOutput(Direction),
    /// Switch to virtual terminal 1..=12.
    Vt(u8),
    /// Screenshot of the screen under the pointer into the screenshot
    /// directory and onto the clipboard.
    Screenshot,
    /// Screenshot of the active window with its frame.
    ScreenshotWindow,
    /// Choose an area with the mouse, then take its screenshot.
    ScreenshotArea,
    /// Choose an area with the mouse and tell it (`Event::AreaChosen`)
    /// without a picture, for programs that record it.
    SelectArea,
    /// Send a custom event to IPC subscribers.
    Emit(String),
    ReloadConfig,
    /// Show the next picture of the background rotation (switches the
    /// rotation on if a fixed picture was set).
    BackgroundNext,
    /// Set a fixed background picture; it stays until the rotation is
    /// switched on again.
    BackgroundSet(String),
    /// Start the configured lock program (ext-session-lock client).
    Lock,
    /// End the session: ask every window to close, then leave once they
    /// are gone (at most a few seconds later).
    Logout,
    /// Turn all screens off until the next input.
    ScreenOff,
    /// The magnifier: closer (`true`), back, or off.
    Zoom(Option<bool>),
    /// Another keyboard layout.
    Layout(LayoutStep),
    /// Lights the screens up for a moment, for who cannot hear a sound.
    Flash,
    /// End all screen sharing.
    StopSharing,
    /// Change one screen (by name) and remember it in `compositor.toml`.
    Output(String, OutputOp),
    Quit,
}

/// Which keyboard layout to take.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LayoutStep {
    Next,
    Previous,
    /// By its place in the settings, counted from 1.
    To(u8),
}

/// Error for an action string that cannot be parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseActionError(pub String);

impl fmt::Display for ParseActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ParseActionError {}

/// Split a command line into words, honouring single and double quotes and
/// backslash escapes outside single quotes.
pub fn split_words(input: &str) -> Result<Vec<String>, ParseActionError> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    let mut chars = input.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(ch) => current.push(ch),
                        None => return Err(ParseActionError("unterminated single quote".into())),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(ch) => current.push(ch),
                            None => return Err(ParseActionError("dangling backslash".into())),
                        },
                        Some(ch) => current.push(ch),
                        None => return Err(ParseActionError("unterminated double quote".into())),
                    }
                }
            }
            '\\' => {
                in_word = true;
                match chars.next() {
                    Some(ch) => current.push(ch),
                    None => return Err(ParseActionError("dangling backslash".into())),
                }
            }
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut current));
                    in_word = false;
                }
            }
            c => {
                in_word = true;
                current.push(c);
            }
        }
    }
    if in_word {
        words.push(current);
    }
    Ok(words)
}

/// Quote a word so that [`split_words`] returns it unchanged.
pub fn quote_word(word: &str) -> String {
    if !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_alphanumeric() || "-_./:=+,@%".contains(c))
    {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

fn parse_index(word: Option<&str>, max: u8, what: &str) -> Result<u8, ParseActionError> {
    let word = word.ok_or_else(|| ParseActionError(format!("{what} needs a number")))?;
    match word.parse::<u8>() {
        Ok(n) if (1..=max).contains(&n) => Ok(n),
        _ => Err(ParseActionError(format!(
            "{what} must be a number from 1 to {max}, got '{word}'"
        ))),
    }
}

impl FromStr for Action {
    type Err = ParseActionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        let (verb, rest) = match s.split_once(char::is_whitespace) {
            Some((verb, rest)) => (verb, rest.trim()),
            None => (s, ""),
        };
        let arg = (!rest.is_empty()).then_some(rest);
        let no_arg = |action: Action| {
            if arg.is_some() {
                Err(ParseActionError(format!("'{verb}' takes no argument")))
            } else {
                Ok(action)
            }
        };
        match verb {
            "spawn" => {
                let words = split_words(rest)?;
                if words.is_empty() {
                    return Err(ParseActionError("spawn needs a command".into()));
                }
                Ok(Action::Spawn(words))
            }
            "terminal" => no_arg(Action::Terminal),
            "close" => no_arg(Action::Close),
            "fullscreen" => no_arg(Action::Fullscreen),
            "toggle-floating" => no_arg(Action::ToggleFloating),
            "maximize" => no_arg(Action::Maximize),
            "minimize" => no_arg(Action::Minimize),
            "unminimize" => no_arg(Action::Unminimize),
            "focus" => Ok(Action::Focus(rest.parse()?)),
            "move" => Ok(Action::Move(rest.parse()?)),
            "swap" => Ok(Action::Swap(rest.parse()?)),
            "resize" => Ok(Action::Resize(rest.parse()?)),
            "desktop" => match arg {
                Some("next") => Ok(Action::DesktopStep(true)),
                Some("previous") => Ok(Action::DesktopStep(false)),
                arg => Ok(Action::Desktop(parse_index(arg, 9, "desktop")?)),
            },
            "move-to-desktop" => Ok(Action::MoveToDesktop(parse_index(
                arg,
                9,
                "move-to-desktop",
            )?)),
            "vt" => Ok(Action::Vt(parse_index(arg, 12, "vt")?)),
            "screenshot" => no_arg(Action::Screenshot),
            "screenshot-window" => no_arg(Action::ScreenshotWindow),
            "screenshot-area" => no_arg(Action::ScreenshotArea),
            "select-area" => no_arg(Action::SelectArea),
            "toggle-tiling" => no_arg(Action::ToggleTiling),
            "opacity" => match rest {
                "up" => Ok(Action::Opacity(true)),
                "down" => Ok(Action::Opacity(false)),
                other => Err(ParseActionError(format!(
                    "opacity wants up or down, got '{other}'"
                ))),
            },
            "focus-output" => Ok(Action::FocusOutput(rest.parse()?)),
            "move-to-output" => Ok(Action::MoveToOutput(rest.parse()?)),
            "keep-above" => no_arg(Action::KeepAbove),
            "activate" => no_arg(Action::Activate),
            "switch-window" => match rest {
                "next" | "" => Ok(Action::SwitchWindow(true)),
                "previous" => Ok(Action::SwitchWindow(false)),
                other => Err(ParseActionError(format!(
                    "switch-window wants next or previous, got '{other}'"
                ))),
            },
            "window" => {
                let (id, inner) = rest
                    .split_once(char::is_whitespace)
                    .ok_or_else(|| ParseActionError("window needs an id and an action".into()))?;
                let id: u64 = id
                    .parse()
                    .map_err(|_| ParseActionError(format!("bad window id '{id}'")))?;
                let inner: Action = inner.parse()?;
                if matches!(inner, Action::Window(..)) {
                    return Err(ParseActionError("window actions cannot be nested".into()));
                }
                Ok(Action::Window(id, Box::new(inner)))
            }
            "emit" => {
                let name = rest;
                if name.is_empty()
                    || !name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                {
                    return Err(ParseActionError(
                        "emit needs a name made of letters, digits, '-' and '_'".into(),
                    ));
                }
                Ok(Action::Emit(name.to_owned()))
            }
            "reload-config" => no_arg(Action::ReloadConfig),
            "background-next" => no_arg(Action::BackgroundNext),
            "background-set" => match split_words(rest)?.as_slice() {
                [path] if !path.is_empty() => Ok(Action::BackgroundSet(path.clone())),
                _ => Err(ParseActionError(
                    "background-set needs one path (quote it if it contains spaces)".into(),
                )),
            },
            "lock" => no_arg(Action::Lock),
            "logout" => no_arg(Action::Logout),
            "screen-off" => no_arg(Action::ScreenOff),
            "stop-sharing" => no_arg(Action::StopSharing),
            "flash" => no_arg(Action::Flash),
            "layout" => Ok(Action::Layout(match rest {
                "next" => LayoutStep::Next,
                "previous" => LayoutStep::Previous,
                _ => LayoutStep::To(parse_index(arg, 4, "layout")?),
            })),
            "zoom" => match rest {
                "in" => Ok(Action::Zoom(Some(true))),
                "out" => Ok(Action::Zoom(Some(false))),
                "off" => Ok(Action::Zoom(None)),
                _ => Err(ParseActionError("zoom wants in, out or off".into())),
            },
            "output" => match split_words(rest)?.split_first() {
                Some((name, op)) if !name.is_empty() => {
                    Ok(Action::Output(name.clone(), parse_output_op(op)?))
                }
                _ => Err(ParseActionError("output needs the name of a screen".into())),
            },
            "quit" => no_arg(Action::Quit),
            "" => Err(ParseActionError("empty action".into())),
            other => Err(ParseActionError(format!("unknown action '{other}'"))),
        }
    }
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Action::Spawn(words) => {
                let quoted: Vec<String> = words.iter().map(|w| quote_word(w)).collect();
                write!(f, "spawn {}", quoted.join(" "))
            }
            Action::Terminal => f.write_str("terminal"),
            Action::Close => f.write_str("close"),
            Action::Fullscreen => f.write_str("fullscreen"),
            Action::ToggleFloating => f.write_str("toggle-floating"),
            Action::Maximize => f.write_str("maximize"),
            Action::Minimize => f.write_str("minimize"),
            Action::Unminimize => f.write_str("unminimize"),
            Action::Focus(d) => write!(f, "focus {}", d.name()),
            Action::Move(d) => write!(f, "move {}", d.name()),
            Action::Swap(d) => write!(f, "swap {}", d.name()),
            Action::Resize(d) => write!(f, "resize {}", d.name()),
            Action::Desktop(n) => write!(f, "desktop {n}"),
            Action::DesktopStep(true) => f.write_str("desktop next"),
            Action::DesktopStep(false) => f.write_str("desktop previous"),
            Action::MoveToDesktop(n) => write!(f, "move-to-desktop {n}"),
            Action::Vt(n) => write!(f, "vt {n}"),
            Action::Screenshot => f.write_str("screenshot"),
            Action::ScreenshotWindow => f.write_str("screenshot-window"),
            Action::ScreenshotArea => f.write_str("screenshot-area"),
            Action::SelectArea => f.write_str("select-area"),
            Action::ToggleTiling => f.write_str("toggle-tiling"),
            Action::Opacity(up) => f.write_str(if *up { "opacity up" } else { "opacity down" }),
            Action::FocusOutput(d) => write!(f, "focus-output {}", d.name()),
            Action::MoveToOutput(d) => write!(f, "move-to-output {}", d.name()),
            Action::KeepAbove => f.write_str("keep-above"),
            Action::Activate => f.write_str("activate"),
            Action::SwitchWindow(true) => f.write_str("switch-window next"),
            Action::SwitchWindow(false) => f.write_str("switch-window previous"),
            Action::Window(id, inner) => write!(f, "window {id} {inner}"),
            Action::Emit(name) => write!(f, "emit {name}"),
            Action::ReloadConfig => f.write_str("reload-config"),
            Action::BackgroundNext => f.write_str("background-next"),
            Action::BackgroundSet(path) => write!(f, "background-set {}", quote_word(path)),
            Action::Lock => f.write_str("lock"),
            Action::Logout => f.write_str("logout"),
            Action::ScreenOff => f.write_str("screen-off"),
            Action::StopSharing => f.write_str("stop-sharing"),
            Action::Flash => f.write_str("flash"),
            Action::Layout(LayoutStep::Next) => f.write_str("layout next"),
            Action::Layout(LayoutStep::Previous) => f.write_str("layout previous"),
            Action::Layout(LayoutStep::To(n)) => write!(f, "layout {n}"),
            Action::Zoom(step) => f.write_str(match step {
                Some(true) => "zoom in",
                Some(false) => "zoom out",
                None => "zoom off",
            }),
            Action::Output(name, op) => write!(f, "output {} {op}", quote_word(name)),
            Action::Quit => f.write_str("quit"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Option<Action> {
        s.parse().ok()
    }

    #[test]
    fn parses_simple_actions() {
        assert_eq!(parse("close"), Some(Action::Close));
        assert_eq!(parse("  fullscreen "), Some(Action::Fullscreen));
        assert_eq!(parse("focus left"), Some(Action::Focus(Direction::Left)));
        assert_eq!(parse("move   down"), Some(Action::Move(Direction::Down)));
        assert_eq!(parse("desktop 9"), Some(Action::Desktop(9)));
        assert_eq!(parse("desktop next"), Some(Action::DesktopStep(true)));
        assert_eq!(Action::DesktopStep(false).to_string(), "desktop previous");
        assert_eq!(parse("move-to-desktop 1"), Some(Action::MoveToDesktop(1)));
        assert_eq!(parse("vt 12"), Some(Action::Vt(12)));
        assert_eq!(
            parse("emit launcher"),
            Some(Action::Emit("launcher".into()))
        );
    }

    #[test]
    fn rejects_bad_actions() {
        for bad in [
            "",
            "dance",
            "desktop 0",
            "desktop 10",
            "desktop x",
            "vt 13",
            "focus sideways",
            "close now",
            "spawn",
            "emit",
            "emit a b",
            "spawn 'oops",
            "window",
            "window x close",
            "window 3",
            "window 3 window 4 close",
            "background-next now",
            "background-set",
            "background-set a b",
            "lock now",
        ] {
            assert!(bad.parse::<Action>().is_err(), "accepted '{bad}'");
        }
    }

    #[test]
    fn spawn_splits_like_a_shell() {
        assert_eq!(
            parse(r#"spawn foot -e sh -c "echo 'hi there'; read x""#),
            Some(Action::Spawn(vec![
                "foot".into(),
                "-e".into(),
                "sh".into(),
                "-c".into(),
                "echo 'hi there'; read x".into()
            ]))
        );
        assert_eq!(
            split_words(r"a\ b '' c").ok(),
            Some(vec!["a b".to_owned(), String::new(), "c".to_owned()])
        );
    }

    #[test]
    fn display_round_trips() {
        let actions = [
            Action::Spawn(vec!["foot".into(), "--title".into(), "it's here".into()]),
            Action::Terminal,
            Action::Focus(Direction::Up),
            Action::Swap(Direction::Right),
            Action::Resize(Direction::Left),
            Action::Desktop(4),
            Action::MoveToDesktop(7),
            Action::Vt(1),
            Action::Emit("lock".into()),
            Action::Screenshot,
            Action::ScreenshotWindow,
            Action::ScreenshotArea,
            Action::SelectArea,
            Action::Lock,
            Action::Logout,
            Action::ScreenOff,
            Action::StopSharing,
            Action::Zoom(Some(true)),
            Action::Zoom(Some(false)),
            Action::Zoom(None),
            Action::Flash,
            Action::Layout(LayoutStep::Next),
            Action::Layout(LayoutStep::Previous),
            Action::Layout(LayoutStep::To(2)),
            Action::ReloadConfig,
            Action::Quit,
            Action::Unminimize,
            Action::ToggleTiling,
            Action::Opacity(true),
            Action::Opacity(false),
            Action::FocusOutput(Direction::Left),
            Action::MoveToOutput(Direction::Right),
            Action::KeepAbove,
            Action::Activate,
            Action::SwitchWindow(true),
            Action::SwitchWindow(false),
            Action::Window(42, Box::new(Action::Close)),
            Action::BackgroundNext,
            Action::BackgroundSet("/home/u/My Pictures/it's.jpg".into()),
            Action::BackgroundSet("/a/b.png".into()),
            Action::Output("DP-1".into(), OutputOp::Hdr(true)),
            Action::Output("DP-1".into(), OutputOp::White(250)),
            Action::Output("DP-1".into(), OutputOp::Profile(None)),
            Action::Output(
                "DP-1".into(),
                OutputOp::Profile(Some("/home/u/my screen.icc".into())),
            ),
            Action::Output(
                "DP-1".into(),
                OutputOp::Mode {
                    width: 2560,
                    height: 1440,
                    refresh_mhz: Some(59_951),
                },
            ),
            Action::Output(
                "DP-1".into(),
                OutputOp::Mode {
                    width: 1920,
                    height: 1080,
                    refresh_mhz: None,
                },
            ),
            Action::Output("eDP-1".into(), OutputOp::Scale(1250)),
            Action::Output("eDP-1".into(), OutputOp::Position(-1920, 40)),
            Action::Output("HDMI-A-1".into(), OutputOp::Enable),
            Action::Output("HDMI-A-1".into(), OutputOp::Disable),
            Action::Output("HDMI-A-1".into(), OutputOp::Mirror(Some("eDP-1".into()))),
            Action::Output("HDMI-A-1".into(), OutputOp::Mirror(None)),
        ];
        for action in actions {
            let text = action.to_string();
            assert_eq!(text.parse::<Action>().ok(), Some(action), "{text}");
        }
    }

    #[test]
    fn output_actions() {
        assert_eq!(
            parse("output eDP-1 mode 1920x1080@60"),
            Some(Action::Output(
                "eDP-1".into(),
                OutputOp::Mode {
                    width: 1920,
                    height: 1080,
                    refresh_mhz: Some(60_000),
                }
            ))
        );
        assert_eq!(
            parse("output eDP-1 scale 1.5"),
            Some(Action::Output("eDP-1".into(), OutputOp::Scale(1500)))
        );
        assert_eq!(
            Action::Output("A".into(), OutputOp::Scale(1250)).to_string(),
            "output A scale 1.25"
        );
        for bad in [
            "output",
            "output eDP-1",
            "output eDP-1 mode",
            "output eDP-1 mode 0x0",
            "output eDP-1 mode 1920x1080@fast",
            "output eDP-1 scale 9",
            "output eDP-1 scale big",
            "output eDP-1 position 1",
            "output eDP-1 position a b",
            "output eDP-1 enable now",
            "output eDP-1 mirror",
            "output eDP-1 rotate 45",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn modes_as_text() {
        assert_eq!(parse_mode("1920x1080"), Some((1920, 1080, None)));
        assert_eq!(parse_mode("1920x1080@60"), Some((1920, 1080, Some(60_000))));
        assert_eq!(
            parse_mode("2560x1440@59.951"),
            Some((2560, 1440, Some(59_951)))
        );
        assert_eq!(
            parse_mode("3840X2160@60Hz"),
            Some((3840, 2160, Some(60_000)))
        );
        for bad in [
            "",
            "1920",
            "1920x",
            "x1080",
            "1920x1080@",
            "1920x1080@0",
            "-1x5",
        ] {
            assert_eq!(parse_mode(bad), None, "{bad}");
        }
        assert_eq!(format_mode(1920, 1080, Some(60_000)), "1920x1080@60");
        assert_eq!(format_mode(2560, 1440, Some(59_951)), "2560x1440@59.951");
        assert_eq!(format_mode(800, 600, Some(75_030)), "800x600@75.03");
        assert_eq!(format_mode(800, 600, None), "800x600");
    }
}
