// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! IPC protocol of the PinkStarOS compositor.
//!
//! Messages are JSON objects, one per line, over a Unix stream socket. The
//! same action strings are used in the key bindings of `compositor.toml`, so
//! the parser lives here and is shared by the compositor and `orbitctl`.

mod action;
pub mod client;

pub use action::{
    format_mode, parse_mode, quote_word, split_words, Action, Direction, LayoutStep, OutputOp,
    ParseActionError,
};

use serde::{Deserialize, Serialize};

/// Environment variable that overrides the socket path.
pub const SOCKET_ENV: &str = "ORBIT_SOCKET";

/// Default socket location: `$XDG_RUNTIME_DIR/pinkstaros/comp.sock`.
pub fn socket_path() -> Option<std::path::PathBuf> {
    if let Some(path) = std::env::var_os(SOCKET_ENV).filter(|p| !p.is_empty()) {
        return Some(path.into());
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").filter(|p| !p.is_empty())?;
    Some(
        std::path::Path::new(&runtime)
            .join("pinkstaros")
            .join("comp.sock"),
    )
}

/// A request from a client to the compositor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
pub enum Request {
    /// Snapshot of outputs, desktops and windows.
    State,
    /// Every connected screen with its modes, also the ones that are
    /// switched off or mirror another one: a list of [`HeadInfo`].
    Outputs,
    /// Keep the connection open and receive events.
    Subscribe,
    /// This program shows something on a display elsewhere: keep the screens
    /// on and unlocked while the connection is open. With `desktop` others
    /// see the desktop, so it gets a plain background.
    Present { desktop: bool },
    /// Add a screen of this size while this connection is open. The answer
    /// is its name; its picture is captured like that of any screen.
    VirtualOutput {
        /// What people call it.
        label: String,
        width: u32,
        height: u32,
    },
    /// Run an action, written like in the key bindings.
    Action { action: String },
    /// Write a PNG of an output (the first one if `output` is missing).
    Screenshot {
        path: String,
        #[serde(default)]
        output: Option<String>,
        /// Headless only: the frame last presented instead of a fresh one,
        /// for tests that check that the compositor drew on its own.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        presented: bool,
    },
    /// A key of a keyboard on the screen goes down or up. `code` is that of
    /// the kernel (`KEY_A` is 30). Refused while the session is locked.
    Key { code: u32, pressed: bool },
    /// Type this text into the window that has the keyboard, whatever the
    /// keyboard layout is: the chooser of emoji and characters hands its
    /// choice over this way. At most 64 characters, none of them a control
    /// character. Refused while the session is locked.
    Type { text: String },
    /// Headless tests only: type a key combination like `Super+Left`;
    /// `Super-down` and `Super-up` only press or release.
    InjectKey { combo: String },
    /// Headless tests only: move the pointer to a position and, with a
    /// `button` ("left", "middle", "right"), click there; "left-down" and
    /// "left-up" (likewise for the others) only press or release, for
    /// drags. `scroll` turns the wheel by that many notches (positive is
    /// down).
    InjectPointer {
        x: f64,
        y: f64,
        #[serde(default)]
        button: Option<String>,
        #[serde(default)]
        scroll: i32,
    },
    /// Headless tests only: plug in or unplug the virtual output `name`
    /// (`HEADLESS-1` to `HEADLESS-9`), like a monitor cable.
    InjectHotplug { name: String },
    /// Frame statistics of the recent bursts of frames (animations, drags,
    /// redrawing clients), oldest first; `reset` empties the list.
    Perf {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        reset: bool,
    },
    /// Measuring only: drag a window by (`dx`, `dy`) and back within `ms`
    /// milliseconds, as the mouse would on its title bar, or with `resize`
    /// on its lower right corner.
    BenchDrag {
        window: u64,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        resize: bool,
        dx: i32,
        dy: i32,
        ms: u32,
    },
    /// Reload `compositor.toml`.
    Reload,
    /// Leave the compositor cleanly.
    Quit,
}

/// The answer to a [`Request`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Response {
    pub fn ok(data: Option<serde_json::Value>) -> Self {
        Self {
            ok: true,
            data,
            error: None,
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            data: None,
            error: Some(message.into()),
        }
    }
}

/// Events sent to subscribed clients.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "kebab-case")]
pub enum Event {
    Focus {
        window: Option<u64>,
    },
    Desktop {
        output: String,
        desktop: u8,
    },
    /// A new window; `info` is its full state.
    WindowOpened {
        window: u64,
        info: WindowInfo,
    },
    WindowClosed {
        window: u64,
    },
    /// Any change of title, state, geometry, desktop or focus.
    WindowChanged {
        window: u64,
        info: WindowInfo,
    },
    /// A desktop switched between the free layout and tiling.
    Tiling {
        output: String,
        desktop: u8,
        tiling: bool,
    },
    OutputAdded {
        output: String,
    },
    OutputRemoved {
        output: String,
    },
    ConfigReloaded {
        warnings: Vec<String>,
    },
    /// Emitted by the `emit <name>` action, for shell components.
    Custom {
        name: String,
    },
    /// Screen sharing started or ended; `sharing` is all that goes on now.
    Sharing {
        sharing: Vec<Shared>,
    },
    /// The session is locked: only the lock program's surfaces are shown.
    Locked,
    /// The lock program unlocked the session.
    Unlocked,
    /// The lock program ended without unlocking. The screen stays locked
    /// and black until a new lock program unlocks it.
    LockClientGone,
    /// Locking was asked for but could not start (e.g. the lock program
    /// is not installed). The session is NOT locked.
    LockFailed {
        reason: String,
    },
    /// A program asks for attention with the bell.
    Bell,
    /// The window switcher (Alt+Tab) is open with these windows, the one
    /// used last first, and `chosen` is where it stands; or it closed
    /// (`windows` is empty) and the chosen window, if any, was shown.
    Switcher {
        windows: Vec<u64>,
        #[serde(default)]
        chosen: Option<u64>,
    },
    /// Another keyboard layout is active, counted from 0.
    KeyboardLayout {
        active: u32,
    },
    /// A screenshot was saved (and put on the clipboard).
    ScreenshotSaved {
        path: String,
    },
    /// A screenshot that was asked for did not come about: choosing the
    /// area was left, or the picture could not be taken or saved. Also the
    /// answer to `select-area` when it was left.
    ScreenshotCancelled,
    /// The area chosen after `select-area`: a screen and a rectangle on it
    /// in logical pixels, counted from its top left corner.
    AreaChosen {
        output: String,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    },
    /// Screens went off (idle or `screen-off`) or came back on.
    ScreenPower {
        on: bool,
    },
    /// Mode, scale, position, mirroring or the on/off state of a screen
    /// changed, or one was plugged in or out. [`Request::Outputs`] has
    /// the new state.
    OutputsChanged,
}

/// State snapshot returned by [`Request::State`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StateData {
    pub outputs: Vec<OutputInfo>,
    pub windows: Vec<WindowInfo>,
    pub focused: Option<u64>,
    /// The session is locked.
    #[serde(default)]
    pub locked: bool,
    /// Name of the Wayland socket (`WAYLAND_DISPLAY`).
    #[serde(default)]
    pub wayland_display: String,
    /// X display number of XWayland once it runs (`DISPLAY=:<n>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xwayland_display: Option<u32>,
    /// What programs watch live (screen sharing, recording).
    #[serde(default)]
    pub sharing: Vec<Shared>,
    /// The active keyboard layout, counted from 0.
    #[serde(default)]
    pub keyboard_layout: u32,
}

/// A screen or a window whose picture a program gets all the time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shared {
    Output(String),
    Window(u64),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputInfo {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub scale: f64,
    pub refresh_mhz: i32,
    pub active_desktop: u8,
    pub desktops: Vec<DesktopInfo>,
    /// The screen is on (not blanked by idle or `screen-off`).
    #[serde(default = "powered_default")]
    pub powered: bool,
}

fn powered_default() -> bool {
    true
}

/// One mode of a screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeInfo {
    /// Size in device pixels.
    pub width: i32,
    pub height: i32,
    pub refresh_mhz: i32,
    /// The mode the screen itself prefers.
    #[serde(default)]
    pub preferred: bool,
}

impl ModeInfo {
    /// The mode as `compositor.toml` and the `output` action write it.
    pub fn text(&self) -> String {
        format_mode(self.width, self.height, Some(self.refresh_mhz))
    }
}

/// A connected screen as [`Request::Outputs`] reports it. Unlike
/// [`OutputInfo`] this also lists screens that are switched off or mirror
/// another one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeadInfo {
    /// Connector name, e.g. `eDP-1`.
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Manufacturer, model and serial number from the EDID; empty when the
    /// screen does not tell.
    #[serde(default)]
    pub make: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub serial: String,
    /// `MAKE/MODEL/SERIAL`, the identity `compositor.toml` remembers the
    /// screen by (`edid`); empty without an EDID.
    #[serde(default)]
    pub edid: String,
    /// Size of the panel in millimetres, 0 when unknown.
    #[serde(default)]
    pub physical_width_mm: i32,
    #[serde(default)]
    pub physical_height_mm: i32,
    #[serde(default = "powered_default")]
    pub enabled: bool,
    /// The screen it shows the picture of, if it mirrors one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirror: Option<String>,
    /// Position in the global logical space.
    #[serde(default)]
    pub x: i32,
    #[serde(default)]
    pub y: i32,
    #[serde(default = "scale_default")]
    pub scale: f64,
    /// Degrees the screen is turned clockwise.
    #[serde(default)]
    pub rotation: u16,
    /// The panel is on this one.
    #[serde(default)]
    pub primary: bool,
    /// The screen can show high dynamic range; and it does.
    #[serde(default)]
    pub hdr_capable: bool,
    #[serde(default)]
    pub hdr: bool,
    /// Brightness of white with HDR, in candela per square metre.
    #[serde(default)]
    pub white: u32,
    /// Path of the colour profile, or `edid`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// The mode in use (kept while the screen is off).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<ModeInfo>,
    #[serde(default)]
    pub modes: Vec<ModeInfo>,
}

fn scale_default() -> f64 {
    1.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesktopInfo {
    pub index: u8,
    pub windows: Vec<u64>,
    /// Tiling is on; otherwise windows float freely.
    pub tiling: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub id: u64,
    pub title: String,
    pub app_id: String,
    pub output: String,
    pub desktop: u8,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub floating: bool,
    pub fullscreen: bool,
    pub maximized: bool,
    pub minimized: bool,
    pub focused: bool,
    pub keep_above: bool,
    /// Opacity of the content (terminals), 1.0 for others.
    pub opacity: f32,
    /// The window asked for attention.
    pub urgent: bool,
    pub server_decorations: bool,
    /// X11 window running through XWayland.
    pub xwayland: bool,
    /// Process the window belongs to, 0 if unknown.
    #[serde(default)]
    pub pid: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_round_trip() {
        let requests = [
            Request::State,
            Request::Outputs,
            Request::Subscribe,
            Request::Action {
                action: "desktop 2".into(),
            },
            Request::Screenshot {
                path: "/tmp/x.png".into(),
                output: None,
                presented: false,
            },
            Request::Reload,
            Request::Quit,
        ];
        for request in requests {
            let line = serde_json::to_string(&request).unwrap_or_default();
            assert!(!line.contains('\n'));
            let back: Request = serde_json::from_str(&line).unwrap_or(Request::Quit);
            assert_eq!(back, request);
        }
    }

    #[test]
    fn request_wire_format() {
        let r: Result<Request, _> =
            serde_json::from_str(r#"{"cmd":"action","action":"focus left"}"#);
        assert_eq!(
            r.ok(),
            Some(Request::Action {
                action: "focus left".into()
            })
        );
        let r: Result<Request, _> = serde_json::from_str(r#"{"cmd":"screenshot","path":"a.png"}"#);
        assert!(r.is_ok());
        let r: Result<Request, _> = serde_json::from_str(r#"{"cmd":"bogus"}"#);
        assert!(r.is_err());
    }

    #[test]
    fn event_wire_format() {
        let e = Event::Desktop {
            output: "A".into(),
            desktop: 3,
        };
        assert_eq!(
            serde_json::to_string(&e).ok().as_deref(),
            Some(r#"{"event":"desktop","output":"A","desktop":3}"#)
        );
    }

    #[test]
    fn response_omits_empty_fields() {
        assert_eq!(
            serde_json::to_string(&Response::ok(None)).ok().as_deref(),
            Some(r#"{"ok":true}"#)
        );
    }

    #[test]
    fn heads_read_older_and_sparse_data() {
        // Only the name is required, so older or trimmed senders still parse.
        let head: Result<HeadInfo, _> = serde_json::from_str(r#"{"name":"eDP-1"}"#);
        let head = head.unwrap_or_else(|e| panic!("{e}"));
        assert!(head.enabled);
        assert_eq!(head.scale, 1.0);
        assert!(head.modes.is_empty() && head.mode.is_none() && head.mirror.is_none());
        let mode = ModeInfo {
            width: 1920,
            height: 1080,
            refresh_mhz: 59_940,
            preferred: true,
        };
        assert_eq!(mode.text(), "1920x1080@59.94");
        // The state of older compositors and clients is untouched: an
        // output without the newer fields still parses.
        let old = r#"{"name":"A","x":0,"y":0,"width":1,"height":1,"scale":1.0,
            "refresh_mhz":60000,"active_desktop":1,"desktops":[]}"#;
        assert!(serde_json::from_str::<OutputInfo>(old).is_ok());
    }
}
