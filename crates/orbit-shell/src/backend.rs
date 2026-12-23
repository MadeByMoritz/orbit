// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Everything the shell asks of the outside world goes through
//! [`Backend`]: compositor actions, system services, the notification
//! daemon, starting programs and the power actions. Tests and previews use
//! the [`Recorder`], which only writes the requests down, so nothing on the
//! machine is ever switched, launched or shut down by them.

use std::path::Path;

use orbit_system::bluetooth::AgentReply;
use orbit_system::ActionId;
use orbit_xdg::DesktopEntry;

use crate::cast::CastCommand;
use crate::find::Wanted;
use crate::model::start::Power;
use crate::model::warn::Step;

/// Requests to the system services.
#[derive(Debug, Clone, PartialEq)]
pub enum SystemCommand {
    OutputVolume(f64),
    OutputMute(bool),
    InputVolume(f64),
    InputMute(bool),
    /// Default output by sink name.
    DefaultOutput(String),
    Wireless(bool),
    Airplane(bool),
    ConnectWifi {
        device: String,
        access_point: String,
        password: Option<String>,
    },
    ScanWifi {
        device: String,
    },
    Bluetooth {
        adapter: String,
        on: bool,
    },
    BluetoothDevice {
        device: String,
        connect: bool,
    },
    /// Become the agent BlueZ asks for codes while pairing.
    BluetoothAgent,
    BluetoothDiscovery {
        adapter: String,
        on: bool,
    },
    BluetoothPair {
        device: String,
    },
    BluetoothReply {
        id: u64,
        reply: AgentReply,
    },
    PowerProfile(String),
    HoldSaver(bool),
    TrayActivate {
        key: String,
        x: i32,
        y: i32,
    },
    TrayScroll {
        key: String,
        delta: i32,
    },
    TrayMenu {
        key: String,
        id: i32,
    },
    Brightness(f64),
    RefreshCapabilities,
}

/// Requests to `orbit-notifyd`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotifyCommand {
    ClearHistory,
    DoNotDisturb(bool),
    Dismiss(u32),
    Invoke(u32, String),
    /// The panel changes the volume itself: no on-screen display for a
    /// moment.
    QuietOsd,
}

pub trait Backend {
    /// The environment for programs started from now on.
    fn set_env(&mut self, _env: orbit_xdg::Env) {}
    /// What programs for the command line run in, `None` for whatever
    /// terminal is there.
    fn set_terminal(&mut self, _terminal: Option<Vec<String>>) {}
    /// An IPC action of the compositor, e.g. `window 7 activate`.
    fn compositor(&mut self, action: &str);
    /// The id comes back in `Event::ActionFinished`, if the request has an
    /// outcome.
    fn system(&mut self, command: SystemCommand) -> Option<ActionId>;
    fn notify(&mut self, command: NotifyCommand);
    /// A message of the desktop itself, or its end.
    fn warn(&mut self, _step: Step) {}
    /// Wireless displays; the answers arrive as `CastEvent`.
    fn cast(&mut self, command: CastCommand);
    /// Look for settings and files; the answers arrive as `Found`. `None`
    /// ends the search.
    fn find(&mut self, _wanted: Option<Wanted>) {}
    /// Ask again whether there are updates; the answer arrives as
    /// [`crate::updates::Pending`].
    fn look_for_updates(&mut self) {}
    /// Open a file with the program for its type.
    fn open(&mut self, path: &Path);
    /// Start a program from its desktop entry, optionally one of its
    /// actions, with files or URIs.
    fn launch(&mut self, entry: &DesktopEntry, action: Option<&str>, targets: &[String]);
    /// Start a command line.
    fn spawn(&mut self, argv: &[String]);
    fn power(&mut self, power: Power);
}

/// A backend that only records what it was asked to do.
#[derive(Debug, Default, Clone)]
pub struct Recorder {
    pub calls: Vec<String>,
}

impl Recorder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn take(&mut self) -> Vec<String> {
        std::mem::take(&mut self.calls)
    }
}

impl Backend for Recorder {
    fn compositor(&mut self, action: &str) {
        self.calls.push(format!("comp: {action}"));
    }

    fn system(&mut self, command: SystemCommand) -> Option<ActionId> {
        self.calls.push(format!("system: {command:?}"));
        None
    }

    fn notify(&mut self, command: NotifyCommand) {
        self.calls.push(format!("notify: {command:?}"));
    }

    fn warn(&mut self, step: Step) {
        self.calls.push(format!("warn: {step:?}"));
    }

    fn cast(&mut self, command: CastCommand) {
        self.calls.push(format!("cast: {command:?}"));
    }

    fn open(&mut self, path: &Path) {
        self.calls.push(format!("open: {}", path.display()));
    }

    fn launch(&mut self, entry: &DesktopEntry, action: Option<&str>, targets: &[String]) {
        let id = entry.id.as_deref().unwrap_or("?");
        let mut s = format!("launch: {id}");
        if let Some(a) = action {
            s.push_str(&format!(" action={a}"));
        }
        for t in targets {
            s.push_str(&format!(" {t}"));
        }
        self.calls.push(s);
    }

    fn spawn(&mut self, argv: &[String]) {
        self.calls.push(format!("spawn: {}", argv.join(" ")));
    }

    fn power(&mut self, power: Power) {
        self.calls.push(format!("power: {power:?}"));
    }
}
