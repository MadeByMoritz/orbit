// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! System state and the commands that change it.
//!
//! Pages read the [`Snapshot`] and call the command methods. With a real
//! system a command starts an action of `orbit-system` and the new state
//! arrives later as an event; in demo mode the command changes the snapshot
//! itself and returns the category to redraw at once. Anything that blocks
//! (decoding pictures, AccountsService, PAM) is a [`Job`] for the
//! worker thread.

pub mod about;
pub mod accounts;
pub mod admin;
pub mod apps;
pub mod clock;
pub mod compositor;
pub mod demo;
pub mod dns;
pub mod finger;
pub mod hostname;
pub mod locale;
pub mod logind;
pub mod nm;
pub mod password;
mod pick;
pub mod print;
pub mod privacy;
pub mod security;
pub mod share;
pub mod storage;
pub mod thumbs;
pub mod tone;
pub mod updates;
pub mod zenit;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use image::RgbaImage;
use orbit_i18n::{mark, tr};
use orbit_ipc::client::Client;
use orbit_ipc::{Action, HeadInfo, OutputOp, Request};
use orbit_settings::background::{self, Catalog};
use orbit_settings::{language, Store};
use orbit_system::audio::{AudioState, Direction};
use orbit_system::bluetooth::{BluetoothEvent, BluetoothState};
use orbit_system::network::{Enterprise, NetworkEvent, NetworkState};
use orbit_system::power::{PowerEvent, PowerProfile, PowerState};
use orbit_system::time::{self, TimeState, TimeZone};
use orbit_system::{ActionId, Config, Event, EventReceiver, System};
use orbit_xdg::{autostart, BaseDirs, UserDir, UserDirs};

use crate::catalog::Category;
use crate::files::{Files, TextFile};
use crate::model::defaults::Kind;
use crate::model::display::{self, Output};
use crate::model::password::Outcome;
use crate::model::shortcuts::Edit;
use crate::model::startup::Startup;
use crate::model::xkb::{self, Layout};
use crate::ui::pages::wifi_login::Pick;
use about::About;
use accounts::User;
use apps::Apps;
use locale::LocaleState;

/// Longest edge a picture keeps for cropping; more only costs memory.
const CROP_SOURCE_MAX: u32 = 1024;

/// How many pictures of the user's picture folder the user page offers.
pub const PICTURE_LIMIT: usize = 8;

/// Everything the pages show about the system.
pub struct Snapshot {
    pub power: PowerState,
    pub network: NetworkState,
    pub bluetooth: BluetoothState,
    pub audio: AudioState,
    pub time: TimeState,
    pub outputs: Vec<Output>,
    pub user: User,
    /// Everyone who can sign in, the current user included.
    pub users: Vec<User>,
    /// The system locale; unavailable until the worker asked for it.
    pub locale: LocaleState,
    /// Whether [`Snapshot::locale`] was asked for yet.
    pub locale_loaded: bool,
    /// Lid and power button handling of logind; `None` until asked.
    pub handling: Option<logind::Handling>,
    pub about: About,
}

fn not_saved(e: std::io::Error) -> String {
    tr!("Nicht gespeichert: {fehler}", fehler = e)
}

/// The words of a typed command line, with `~` for the home folder.
pub fn command_words(line: &str) -> Result<Vec<String>, String> {
    let words = orbit_ipc::split_words(line)
        .ok()
        .filter(|w| !w.is_empty())
        .ok_or_else(|| tr("Diesen Befehl kann ich nicht lesen.").to_owned())?;
    let home = std::env::var("HOME").unwrap_or_default();
    Ok(words
        .into_iter()
        .map(|w| match w.strip_prefix("~/") {
            Some(rest) => format!("{home}/{rest}"),
            None => w,
        })
        .collect())
}

enum Mode {
    Demo,
    Real {
        /// `None` when the background thread could not start; the pages
        /// then show every service as unavailable.
        system: Option<Box<System>>,
        /// Labels of running actions, for the error message.
        pending: HashMap<ActionId, &'static str>,
    },
}

/// What an event changed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Update {
    pub category: Option<Category>,
    pub message: Option<String>,
}

pub struct Backend {
    pub files: Files,
    pub snap: Snapshot,
    mode: Mode,
    background_dirs: Vec<PathBuf>,
    cache_dir: Option<PathBuf>,
    pictures_dir: Option<PathBuf>,
    apps: Option<Apps>,
    layouts: Option<Rc<[Layout]>>,
    zones: Option<Rc<[TimeZone]>>,
    backgrounds: Option<Rc<Catalog>>,
    /// Fixed local time for screenshots.
    frozen_clock: Option<(i64, i32)>,
    /// Programs of the demo session.
    startup: Vec<Startup>,
}

/// Human name of a connector such as `eDP-1`.
pub fn describe_connector(name: &str) -> String {
    let kind = name.split('-').next().unwrap_or(name);
    match kind {
        "eDP" | "LVDS" | "DSI" => tr("Eingebauter Bildschirm").into(),
        "HDMI" => tr!("HDMI-Bildschirm ({name})", name = name),
        "DP" => tr!("DisplayPort-Bildschirm ({name})", name = name),
        "DVI" | "VGA" => tr!("Bildschirm ({name})", name = name),
        _ => name.to_owned(),
    }
}

/// What to call a screen: its model if it tells one, otherwise its
/// connector.
fn describe(head: &HeadInfo) -> String {
    let built_in = ["eDP", "LVDS", "DSI"]
        .iter()
        .any(|kind| head.name.starts_with(kind));
    // Without a name in the EDID the model is just a product code.
    if built_in || head.model.is_empty() || head.model.starts_with("0x") {
        describe_connector(&head.name)
    } else {
        head.model.clone()
    }
}

/// `config` is the text of `compositor.toml`.
fn outputs_from_ipc(config: &str) -> Vec<Output> {
    let Some(path) = orbit_ipc::socket_path() else {
        return Vec::new();
    };
    Client::connect(&path)
        .and_then(|mut c| c.request(&Request::Outputs))
        .ok()
        .and_then(|r| r.data)
        .and_then(|d| serde_json::from_value::<Vec<HeadInfo>>(d).ok())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|head| {
            let mode = head.mode.as_ref()?;
            Some(Output {
                description: describe(&head),
                x: head.x,
                y: head.y,
                width: mode.width,
                height: mode.height,
                scale: if head.mirror.is_some() {
                    compositor::output_scale(config, &head.name, &head.edid).unwrap_or(1.0)
                } else {
                    head.scale
                },
                refresh_mhz: mode.refresh_mhz,
                enabled: head.enabled,
                modes: head
                    .modes
                    .iter()
                    .map(|m| display::Mode {
                        width: m.width,
                        height: m.height,
                        refresh_mhz: m.refresh_mhz,
                    })
                    .collect(),
                name: head.name,
                edid: head.edid,
                mirror: head.mirror,
                rotation: head.rotation,
                primary: head.primary,
                colours: display::Colours {
                    hdr_capable: head.hdr_capable,
                    hdr: head.hdr,
                    white: head.white,
                    profile: head.profile,
                },
            })
        })
        .collect()
}

impl Backend {
    /// The real system of this user. The receiver delivers the events of
    /// `orbit-system`; it is `None` when the background thread failed.
    pub fn real() -> (Backend, Option<EventReceiver>) {
        let base = BaseDirs::from_process();
        let config = Config {
            backlight: false,
            notifications: None,
            tray: None,
            ..Config::default()
        };
        let (system, events) = match System::start(config) {
            Ok((s, e)) => (Some(Box::new(s)), Some(e)),
            Err(e) => {
                tracing::warn!("system services unavailable: {e}");
                (None, None)
            }
        };
        let files = Files::disk(Store::from_base(&base));
        let snap = Snapshot {
            power: system
                .as_ref()
                .map(|s| s.power().state())
                .unwrap_or_default(),
            network: system
                .as_ref()
                .map(|s| s.network().state())
                .unwrap_or_default(),
            bluetooth: system
                .as_ref()
                .map(|s| s.bluetooth().state())
                .unwrap_or_default(),
            audio: system
                .as_ref()
                .map(|s| s.audio().state())
                .unwrap_or_default(),
            time: system
                .as_ref()
                .map(|s| s.time().state())
                .unwrap_or_default(),
            outputs: outputs_from_ipc(&files.text(TextFile::Compositor)),
            user: accounts::from_passwd(),
            users: Vec::new(),
            locale: LocaleState::default(),
            locale_loaded: false,
            handling: None,
            about: about::load(),
        };
        let backend = Backend {
            files,
            snap,
            mode: Mode::Real {
                system,
                pending: HashMap::new(),
            },
            background_dirs: background::default_dirs(&base),
            cache_dir: Some(base.cache_home.join("pinkstaros").join("settings")),
            pictures_dir: UserDirs::load(&base)
                .get(UserDir::Pictures)
                .map(Path::to_path_buf),
            apps: None,
            layouts: None,
            zones: None,
            backgrounds: None,
            frozen_clock: None,
            startup: Vec::new(),
        };
        (backend, events)
    }

    /// A made-up system; every change stays in memory. Background pictures
    /// come from `background_dirs`.
    pub fn demo(background_dirs: Vec<PathBuf>) -> Backend {
        Backend {
            files: Files::memory(),
            snap: demo::snapshot(),
            mode: Mode::Demo,
            background_dirs,
            cache_dir: None,
            pictures_dir: None,
            apps: Some(demo::apps()),
            layouts: None,
            zones: None,
            backgrounds: None,
            frozen_clock: None,
            startup: demo::startup(),
        }
    }

    /// Whether the system can load `locale`; the demo system has them all.
    pub fn has_locale(&self, locale: &str) -> bool {
        self.is_demo() || locale::generated(locale)
    }

    /// Forgets texts cached in the old language.
    pub fn language_changed(&mut self) {
        self.layouts = None;
    }

    pub fn is_demo(&self) -> bool {
        matches!(self.mode, Mode::Demo)
    }

    /// Whether `orbit-system` runs; without it the system pages only
    /// show what the files say.
    pub fn has_system(&self) -> bool {
        match &self.mode {
            Mode::Demo => true,
            Mode::Real { system, .. } => system.is_some(),
        }
    }

    /// Stops the clock at `local` seconds with the given UTC offset, so
    /// screenshots do not change from run to run.
    pub fn freeze_clock(&mut self, local: i64, offset: i32) {
        self.frozen_clock = Some((local, offset));
    }

    /// Local time in seconds since the epoch.
    pub fn local_now(&self) -> i64 {
        self.frozen_clock.map_or_else(clock::local_now, |(t, _)| t)
    }

    /// Current offset of the local zone in seconds.
    pub fn utc_offset(&self) -> i32 {
        self.frozen_clock.map_or_else(
            || clock::utc_offset(clock::unix_now()).unwrap_or(0),
            |(_, o)| o,
        )
    }

    pub fn cache_dir(&self) -> Option<&Path> {
        self.cache_dir.as_deref()
    }

    pub fn apps(&mut self) -> &mut Apps {
        let files = &self.files;
        self.apps.get_or_insert_with(|| Apps::load(files))
    }

    /// Make `id` the default for `kind`.
    pub fn set_default_app(&mut self, kind: Kind, id: &str) -> Result<(), String> {
        let files = &self.files;
        self.apps
            .get_or_insert_with(|| Apps::load(files))
            .set(kind, id, files)
    }

    /// Open files of type `mime` with `id`.
    pub fn set_type_app(&mut self, mime: &str, id: &str) -> Result<(), String> {
        let files = &self.files;
        self.apps
            .get_or_insert_with(|| Apps::load(files))
            .set_type(mime, id, files)
    }

    pub fn layouts(&mut self) -> Rc<[Layout]> {
        self.layouts
            .get_or_insert_with(|| {
                let list = xkb::load(Path::new(xkb::RULES_LIST));
                if list.is_empty() {
                    xkb::fallback().into()
                } else {
                    list.into()
                }
            })
            .clone()
    }

    pub fn zones(&mut self) -> Rc<[TimeZone]> {
        self.zones
            .get_or_insert_with(|| {
                let mut list = time::timezones();
                list.sort_by(|a, b| a.name.cmp(&b.name));
                list.into()
            })
            .clone()
    }

    pub fn backgrounds(&mut self) -> Rc<Catalog> {
        let dirs = &self.background_dirs;
        self.backgrounds
            .get_or_insert_with(|| Rc::new(Catalog::scan(dirs)))
            .clone()
    }

    /// Up to [`PICTURE_LIMIT`] pictures of the user's picture folder, the
    /// newest first, as candidates for the user picture.
    pub fn pictures(&self) -> Vec<PathBuf> {
        let Some(dir) = &self.pictures_dir else {
            return Vec::new();
        };
        let Ok(read) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut found: Vec<(std::time::SystemTime, PathBuf)> = read
            .flatten()
            .filter_map(|e| {
                let path = e.path();
                let ext = path.extension()?.to_str()?.to_ascii_lowercase();
                if !matches!(ext.as_str(), "png" | "jpg" | "jpeg") {
                    return None;
                }
                let meta = e.metadata().ok()?;
                meta.is_file()
                    .then(|| (meta.modified().unwrap_or(std::time::UNIX_EPOCH), path))
            })
            .collect();
        found.sort_by_key(|f| std::cmp::Reverse(f.0));
        found
            .into_iter()
            .take(PICTURE_LIMIT)
            .map(|(_, p)| p)
            .collect()
    }

    /// Starts an action, or in demo mode changes the snapshot instead.
    fn act(
        &mut self,
        category: Category,
        label: &'static str,
        start: impl FnOnce(&System) -> ActionId,
        demo: impl FnOnce(&mut Snapshot),
    ) -> Option<Category> {
        match &mut self.mode {
            Mode::Demo => {
                demo(&mut self.snap);
                Some(category)
            }
            Mode::Real { system, pending } => {
                if let Some(system) = system {
                    pending.insert(start(system), label);
                }
                None
            }
        }
    }

    pub fn set_profile(&mut self, profile: PowerProfile) -> Option<Category> {
        let p = profile.clone();
        self.act(
            Category::Power,
            mark("Energieprofil"),
            |s| s.power().set_profile(p),
            |snap| snap.power.active_profile = Some(profile),
        )
    }

    pub fn set_wifi(&mut self, on: bool) -> Option<Category> {
        self.act(
            Category::Network,
            mark("WLAN"),
            |s| s.network().set_wireless_enabled(on),
            |snap| demo::set_wifi(snap, on),
        )
    }

    pub fn set_airplane(&mut self, on: bool) -> Option<Category> {
        self.act(
            Category::Network,
            mark("Flugmodus"),
            |s| s.network().set_airplane_mode(on),
            |snap| {
                demo::set_wifi(snap, !on);
                snap.network.wwan_enabled = !on;
            },
        )
    }

    pub fn scan(&mut self, device: &str) -> Option<Category> {
        self.act(
            Category::Network,
            mark("Netzwerksuche"),
            |s| s.network().request_scan(device),
            |_| {},
        )
    }

    pub fn connect_wifi(
        &mut self,
        device: &str,
        access_point: &str,
        password: Option<String>,
    ) -> Option<Category> {
        self.act(
            Category::Network,
            mark("Verbinden"),
            |s| s.network().connect_wifi(device, access_point, password),
            |snap| demo::connect(snap, access_point),
        )
    }

    pub fn connect_enterprise(
        &mut self,
        device: &str,
        access_point: &str,
        login: Enterprise,
    ) -> Option<Category> {
        self.act(
            Category::Network,
            mark("Verbinden"),
            |s| s.network().connect_enterprise(device, access_point, login),
            |snap| demo::connect(snap, access_point),
        )
    }

    pub fn disconnect(&mut self, device: &str) -> Option<Category> {
        self.act(
            Category::Network,
            mark("Trennen"),
            |s| s.network().disconnect_device(device),
            |snap| demo::disconnect(snap, device),
        )
    }

    pub fn forget(&mut self, connection: &str) -> Option<Category> {
        self.act(
            Category::Network,
            mark("Netzwerk vergessen"),
            |s| s.network().delete_connection(connection),
            |snap| demo::forget(snap, connection),
        )
    }

    /// Brings the VPN profile `connection` up or down.
    pub fn set_vpn(&mut self, connection: &str, on: bool) -> Option<Category> {
        let active = self
            .snap
            .network
            .active_connections
            .iter()
            .find(|a| a.connection == connection)
            .map(|a| a.path.clone());
        self.act(
            Category::Network,
            mark("VPN"),
            |s| match (on, &active) {
                (false, Some(path)) => s.network().deactivate(path),
                _ => s.network().activate(connection, None),
            },
            |snap| demo::set_vpn(snap, connection, on),
        )
    }

    pub fn bt_power(&mut self, adapter: &str, on: bool) -> Option<Category> {
        self.act(
            Category::Bluetooth,
            mark("Bluetooth"),
            |s| s.bluetooth().set_powered(adapter, on),
            |snap| {
                for a in &mut snap.bluetooth.adapters {
                    a.powered = on;
                    a.discovering &= on;
                }
                for d in &mut snap.bluetooth.devices {
                    d.connected &= on;
                }
            },
        )
    }

    pub fn bt_discover(&mut self, adapter: &str, on: bool) -> Option<Category> {
        self.act(
            Category::Bluetooth,
            mark("Gerätesuche"),
            |s| {
                if on {
                    s.bluetooth().start_discovery(adapter)
                } else {
                    s.bluetooth().stop_discovery(adapter)
                }
            },
            |snap| {
                for a in &mut snap.bluetooth.adapters {
                    a.discovering = on;
                }
            },
        )
    }

    pub fn bt_pair(&mut self, device: &str) -> Option<Category> {
        self.act(
            Category::Bluetooth,
            mark("Koppeln"),
            |s| s.bluetooth().pair(device),
            |snap| demo::bt_device(snap, device, |d| d.paired = true),
        )
    }

    pub fn bt_connect(&mut self, device: &str, on: bool) -> Option<Category> {
        self.act(
            Category::Bluetooth,
            if on {
                mark("Verbinden")
            } else {
                mark("Trennen")
            },
            |s| {
                if on {
                    s.bluetooth().connect(device)
                } else {
                    s.bluetooth().disconnect(device)
                }
            },
            |snap| demo::bt_device(snap, device, |d| d.connected = on),
        )
    }

    pub fn bt_remove(&mut self, device: &str) -> Option<Category> {
        self.act(
            Category::Bluetooth,
            mark("Entfernen"),
            |s| s.bluetooth().remove(device),
            |snap| snap.bluetooth.devices.retain(|d| d.path != device),
        )
    }

    pub fn set_volume(&mut self, dir: Direction, index: u32, volume: f64) -> Option<Category> {
        self.act(
            Category::Sound,
            mark("Lautstärke"),
            |s| s.audio().set_volume(dir, index, volume),
            |snap| demo::device(snap, dir, index, |d| d.volume = volume),
        )
    }

    pub fn set_mute(&mut self, dir: Direction, index: u32, mute: bool) -> Option<Category> {
        self.act(
            Category::Sound,
            mark("Stummschalten"),
            |s| s.audio().set_mute(dir, index, mute),
            |snap| demo::device(snap, dir, index, |d| d.muted = mute),
        )
    }

    pub fn set_balance(&mut self, dir: Direction, index: u32, balance: f64) -> Option<Category> {
        self.act(
            Category::Sound,
            mark("Balance"),
            |s| s.audio().set_balance(dir, index, balance),
            |_| {},
        )
    }

    pub fn set_port(&mut self, dir: Direction, index: u32, port: &str) -> Option<Category> {
        self.act(
            Category::Sound,
            mark("Anschluss"),
            |s| s.audio().set_port(dir, index, port),
            |snap| demo::device(snap, dir, index, |d| d.active_port = Some(port.to_owned())),
        )
    }

    pub fn set_card_profile(&mut self, card: u32, profile: &str) -> Option<Category> {
        self.act(
            Category::Sound,
            mark("Betriebsart"),
            |s| s.audio().set_profile(card, profile),
            |_| {},
        )
    }

    pub fn set_default_device(&mut self, dir: Direction, name: &str) -> Option<Category> {
        self.act(
            Category::Sound,
            mark("Gerätewahl"),
            |s| s.audio().set_default(dir, name),
            |snap| demo::set_default(&mut snap.audio, dir, name),
        )
    }

    pub fn set_stream_volume(&mut self, index: u32, volume: f64) -> Option<Category> {
        self.act(
            Category::Sound,
            mark("Lautstärke"),
            |s| {
                s.audio()
                    .set_stream_volume(Direction::Output, index, volume)
            },
            |snap| demo::stream(snap, index, |s| s.volume = volume),
        )
    }

    pub fn set_stream_mute(&mut self, index: u32, mute: bool) -> Option<Category> {
        self.act(
            Category::Sound,
            mark("Stummschalten"),
            |s| s.audio().set_stream_mute(Direction::Output, index, mute),
            |snap| demo::stream(snap, index, |s| s.muted = mute),
        )
    }

    pub fn set_timezone(&mut self, zone: &str) -> Option<Category> {
        self.act(
            Category::DateTime,
            mark("Zeitzone"),
            |s| s.time().set_timezone(zone),
            |snap| snap.time.timezone = zone.to_owned(),
        )
    }

    /// Sets the clock to the local time `local`, in seconds.
    pub fn set_clock(&mut self, local: i64) -> Option<Category> {
        // The offset at that time; a second look settles it around the
        // hours when summer time begins or ends.
        let first = local - i64::from(clock::utc_offset(local).unwrap_or(0));
        let utc = local - i64::from(clock::utc_offset(first).unwrap_or(0));
        let at =
            std::time::UNIX_EPOCH + std::time::Duration::from_secs(u64::try_from(utc).unwrap_or(0));
        self.act(
            Category::DateTime,
            mark("Uhrzeit"),
            |s| s.time().set_time(at),
            |_| {},
        )
    }

    pub fn set_ntp(&mut self, on: bool) -> Option<Category> {
        self.act(
            Category::DateTime,
            mark("Automatische Zeit"),
            |s| s.time().set_ntp(on),
            |snap| {
                snap.time.ntp = on;
                snap.time.ntp_synchronized = on;
            },
        )
    }

    /// Takes in an event of `orbit-system`.
    pub fn on_event(&mut self, event: Event) -> Update {
        let category = match event {
            Event::Power(PowerEvent::Changed(s)) => {
                self.snap.power = s;
                Category::Power
            }
            Event::Network(NetworkEvent::Changed(s)) => {
                self.snap.network = s;
                Category::Network
            }
            Event::Bluetooth(BluetoothEvent::Changed(s)) => {
                self.snap.bluetooth = s;
                Category::Bluetooth
            }
            Event::Audio(s) => {
                self.snap.audio = s;
                Category::Sound
            }
            Event::Time(s) => {
                if s.timezone != self.snap.time.timezone {
                    clock::reload_zone();
                }
                self.snap.time = s;
                Category::DateTime
            }
            Event::ActionFinished { id, result } => {
                let label = match &mut self.mode {
                    Mode::Real { pending, .. } => pending.remove(&id),
                    Mode::Demo => None,
                };
                return Update {
                    category: None,
                    message: result.err().map(|e| {
                        format!("{}: {}", tr(label.unwrap_or(mark("Aktion"))), problem(&e))
                    }),
                };
            }
            _ => return Update::default(),
        };
        Update {
            category: Some(category),
            message: None,
        }
    }

    /// Reads the outputs again from the compositor.
    pub fn refresh_outputs(&mut self) {
        if !self.is_demo() {
            let outputs = outputs_from_ipc(&self.files.text(TextFile::Compositor));
            if !outputs.is_empty() {
                self.snap.outputs = outputs;
            }
        }
    }

    /// Changes one thing of a screen at once.
    /// Starts a program through the desktop, so that it outlives this one.
    pub fn start(&self, words: Vec<String>) -> Result<(), String> {
        if self.is_demo() {
            return Ok(());
        }
        let action = Action::Spawn(words).to_string();
        let answer = orbit_ipc::socket_path()
            .and_then(|path| Client::connect(&path).ok())
            .and_then(|mut c| c.request(&Request::Action { action }).ok());
        match answer {
            Some(a) if a.ok => Ok(()),
            Some(a) => Err(a.error.unwrap_or_default()),
            None => Err(tr("Der Desktop antwortet nicht.").to_owned()),
        }
    }

    pub fn output_op(&mut self, name: &str, op: OutputOp) -> Result<(), String> {
        if self.is_demo() {
            if let Some(o) = self.snap.outputs.iter_mut().find(|o| o.name == name) {
                match op {
                    OutputOp::Hdr(on) => o.colours.hdr = on,
                    OutputOp::White(white) => o.colours.white = white,
                    OutputOp::Profile(profile) => o.colours.profile = profile,
                    _ => {}
                }
            }
            return Ok(());
        }
        let action = Action::Output(name.to_owned(), op).to_string();
        let answer = orbit_ipc::socket_path()
            .and_then(|path| Client::connect(&path).ok())
            .and_then(|mut c| c.request(&Request::Action { action }).ok());
        match answer {
            Some(a) if a.ok => Ok(()),
            Some(a) => {
                tracing::warn!("{}", a.error.unwrap_or_default());
                Err(tr("Der Bildschirm lässt sich so nicht einstellen.").to_owned())
            }
            None => Err(tr("Der Desktop antwortet nicht.").to_owned()),
        }
    }

    /// Writes the setup of `outputs` to `compositor.toml`; the
    /// compositor reloads the file by itself.
    pub fn save_outputs(&mut self, outputs: &[Output]) -> Result<(), String> {
        let text = self.files.text(TextFile::Compositor);
        self.files.write_text(
            TextFile::Compositor,
            &compositor::write_outputs(&text, outputs),
        )?;
        self.snap.outputs = outputs.to_vec();
        Ok(())
    }

    /// The pointer size from `compositor.toml`.
    pub fn cursor_size(&self) -> u32 {
        compositor::cursor_size(&self.files.text(TextFile::Compositor))
    }

    pub fn set_cursor_size(&mut self, size: u32) -> Result<(), String> {
        let text = self.files.text(TextFile::Compositor);
        self.files.write_text(
            TextFile::Compositor,
            &compositor::set_cursor_size(&text, size),
        )
    }

    /// The `[keys]` table of `compositor.toml`.
    pub fn key_bindings(&self) -> Vec<(String, String)> {
        compositor::keys(&self.files.text(TextFile::Compositor))
    }

    pub fn edit_keys(&mut self, edits: &[Edit]) -> Result<(), String> {
        let text = self.files.text(TextFile::Compositor);
        self.files.write_text(
            TextFile::Compositor,
            &compositor::apply_key_edits(&text, edits),
        )
    }

    /// Who is signed in after switching on.
    pub fn autologin(&self) -> Option<String> {
        if self.is_demo() {
            return None;
        }
        accounts::autologin()
    }

    /// Programs that start with the session.
    pub fn startup(&self) -> Vec<Startup> {
        if self.is_demo() {
            return self.startup.clone();
        }
        let env = language::environment(&Store::from_base(&BaseDirs::from_process()));
        let locale = orbit_xdg::Locale::from_env(&env);
        let mut list: Vec<Startup> =
            autostart::list(&BaseDirs::from_process(), &env, locale.as_ref())
                .into_iter()
                .map(|a| Startup {
                    file: a.file,
                    name: a.entry.name,
                    icon: a.entry.icon,
                    command: a.entry.exec.unwrap_or_default(),
                    enabled: a.enabled,
                    own: a.own,
                })
                .collect();
        list.sort_by_key(|s| s.name.to_lowercase());
        list
    }

    pub fn set_startup(&mut self, file: &str, on: bool) -> Result<(), String> {
        if self.is_demo() {
            for s in self.startup.iter_mut().filter(|s| s.file == file) {
                s.enabled = on;
            }
            return Ok(());
        }
        autostart::set_enabled(&BaseDirs::from_process(), file, on).map_err(not_saved)
    }

    /// Adds the installed program `id`; returns the name of its entry.
    pub fn add_startup_program(&mut self, id: &str) -> Result<String, String> {
        if self.is_demo() {
            let apps = &self.apps().list;
            let app = apps.iter().find(|a| a.id == id).cloned();
            let app = app.ok_or_else(|| tr!("{id} ist nicht installiert", id = id))?;
            self.startup.retain(|s| s.file != id);
            self.startup.push(Startup {
                file: id.to_owned(),
                name: app.name,
                icon: app.icon,
                command: String::new(),
                enabled: true,
                own: true,
            });
            return Ok(id.to_owned());
        }
        let path = self
            .apps()
            .path(id)
            .ok_or_else(|| tr!("{id} ist nicht installiert", id = id))?;
        autostart::add_program(&BaseDirs::from_process(), &path).map_err(not_saved)
    }

    /// Adds a command line; returns the name of its entry.
    pub fn add_startup_command(&mut self, line: &str) -> Result<String, String> {
        let words = command_words(line)?;
        let name = words
            .first()
            .and_then(|w| w.rsplit('/').next())
            .unwrap_or_default()
            .to_owned();
        if self.is_demo() {
            let file = format!("{name}.desktop");
            self.startup.retain(|s| s.file != file);
            self.startup.push(Startup {
                file: file.clone(),
                name,
                icon: None,
                command: line.to_owned(),
                enabled: true,
                own: true,
            });
            return Ok(file);
        }
        autostart::add_command(&BaseDirs::from_process(), &name, &words).map_err(not_saved)
    }

    pub fn remove_startup(&mut self, file: &str) -> Result<(), String> {
        if self.is_demo() {
            self.startup.retain(|s| s.file != file);
            return Ok(());
        }
        autostart::remove(&BaseDirs::from_process(), file).map_err(not_saved)
    }

    /// The action that starts the program `id` from a shortcut.
    pub fn launch_action(&mut self, id: &str) -> Result<String, String> {
        self.apps()
            .command(id)
            .map(|words| Action::Spawn(words).to_string())
            .ok_or_else(|| tr!("{id} ist nicht installiert", id = id))
    }

    /// A job as it runs here: system jobs succeed without effect in demo
    /// mode.
    pub fn runner(&self) -> Runner {
        Runner {
            demo: self.is_demo(),
            cache: self.cache_dir.clone(),
            later: None,
        }
    }
}

/// What went wrong, in the language of the user where the service leaves no
/// doubt.
fn problem(e: &orbit_system::Error) -> String {
    use orbit_system::Error as E;
    match e {
        E::Unavailable => tr("Der zuständige Dienst läuft nicht.").into(),
        E::Denied(_) => tr("Dafür fehlt die Berechtigung.").into(),
        E::WrongPassword => tr("Das Passwort stimmt nicht.").into(),
        E::LoginRefused => tr("Anmeldung oder Zertifikat abgelehnt.").into(),
        E::Certificate(reason) => tr!(
            "Das Zertifikat des Netzes passt nicht ({grund}).",
            grund = reason
        ),
        E::Cancelled => tr("Abgebrochen.").into(),
        E::InvalidArgument(_) | E::Failed(_) => e.to_string(),
    }
}

/// Blocking work for the worker thread.
#[derive(Debug, Clone)]
pub enum Job {
    Zenit(zenit::Operation),
    /// Look for updates, fetch the lists or upgrade.
    Updates(updates::Operation),
    /// Background previews, one result per picture.
    Thumbnails(Vec<PathBuf>),
    LoadDns,
    /// Change the name servers; waits whether they answer.
    SetDns(orbit_netd::dns::Dns),
    /// Let the user pick a certificate or key.
    PickFile(Pick),
    /// Square previews of the user picture candidates.
    Squares(Vec<PathBuf>),
    /// A picture to crop.
    CropSource(PathBuf),
    /// Full name and picture from AccountsService.
    LoadUser(User),
    /// The accounts that can sign in.
    LoadUsers,
    LoadLocale,
    LoadCharge,
    LoadHandling,
    /// Lid and power button, as keys and values of logind.
    SetHandling(Vec<(&'static str, &'static str)>),
    Account(accounts::Change),
    Hostname(String),
    Net(nm::Order),
    Print(print::Order),
    Privacy(privacy::Order),
    Finger(finger::Order),
    Security(security::Order),
    Share(share::Order),
    Storage(storage::Order),
    /// A tone from one loudspeaker.
    Tone(tone::Speaker),
    PreviewCue(u32, u32),
    /// Tell how loud the microphone is while the flag is set.
    Listen(Arc<AtomicBool>),
    /// New assignments for the system locale.
    SetLocale(Vec<String>),
    Password {
        login: String,
        current: String,
        new: String,
    },
    RealName {
        login: String,
        name: String,
    },
    /// A cropped user picture as PNG.
    Picture {
        login: String,
        png: Vec<u8>,
    },
}

/// What a job produced.
#[derive(Debug, Clone)]
pub enum Done {
    Zenit(Box<Result<zenit::Report, String>>),
    Updates(Box<Result<updates::Report, String>>),
    Thumbnail(PathBuf, Result<RgbaImage, String>),
    Square(PathBuf, Result<RgbaImage, String>),
    CropSource(PathBuf, Result<RgbaImage, String>),
    Dns(dns::DnsState),
    DnsSet(Result<(), String>),
    /// The picked file, `None` if the dialog was closed.
    Picked(Pick, Result<Option<PathBuf>, String>),
    User(User),
    Users(Vec<User>),
    Locale(LocaleState),
    Charge(Vec<orbit_system::power::ChargeHistory>),
    Handling(logind::Handling),
    HandlingSet(Result<(), String>),
    Account(Result<(), String>),
    /// The new name of the machine.
    Hostname(Result<String, String>),
    Net(Result<nm::Answer, String>),
    Print(Result<print::Answer, String>),
    Privacy(Result<privacy::Privacy, String>),
    Finger(finger::Answer),
    /// How it went, and how things are now.
    Security(Result<(), String>, security::Security),
    /// How it went, and what is shared now.
    Share(Result<(), String>, share::Sharing),
    Storage(storage::Answer),
    Tone(Result<(), String>),
    /// Loudness of the microphone from 0 to 1.
    Level(f32),
    /// The assignments in effect after a change, or why it failed.
    LocaleSet(Result<Vec<String>, String>),
    Password(Outcome),
    RealName(Result<(), String>),
    Picture(Result<(), String>),
}

/// The context a job needs, sendable to the worker.
#[derive(Debug, Clone)]
pub struct Runner {
    demo: bool,
    cache: Option<PathBuf>,
    /// Takes results that come after their job has ended.
    later: Option<Later>,
}

/// Where a thread of its own hands in results.
#[derive(Clone)]
pub struct Later(pub Arc<dyn Fn(Done) + Send + Sync>);

impl std::fmt::Debug for Later {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Later")
    }
}

fn crop_source(path: &Path) -> Result<RgbaImage, String> {
    let img = image::ImageReader::open(path)
        .and_then(|r| r.with_guessed_format())
        .map_err(|e| e.to_string())?
        .decode()
        .map_err(|e| e.to_string())?;
    let img = if img.width().max(img.height()) > CROP_SOURCE_MAX {
        img.resize(
            CROP_SOURCE_MAX,
            CROP_SOURCE_MAX,
            image::imageops::FilterType::Triangle,
        )
    } else {
        img
    };
    Ok(img.into_rgba8())
}

impl Runner {
    pub fn later(mut self, later: Later) -> Self {
        self.later = Some(later);
        self
    }

    pub fn run(&self, job: Job, emit: &mut dyn FnMut(Done)) {
        match job {
            Job::Thumbnails(paths) => {
                for p in paths {
                    let thumb = thumbs::background(&p, self.cache.as_deref());
                    emit(Done::Thumbnail(p, thumb));
                }
            }
            Job::LoadDns if self.demo => emit(Done::Dns(demo::dns())),
            Job::LoadDns => emit(Done::Dns(dns::load())),
            Job::SetDns(_) if self.demo => emit(Done::DnsSet(Ok(()))),
            Job::SetDns(dns) => emit(Done::DnsSet(dns::set(&dns))),
            Job::PickFile(Pick::SearchFolder) => emit(Done::Picked(
                Pick::SearchFolder,
                pick::folder(tr("Ordner auswählen")),
            )),
            Job::PickFile(pick) => {
                let (title, filter, patterns): (_, _, &[&str]) = match pick {
                    Pick::Certificate => (
                        tr("CA-Zertifikat auswählen"),
                        tr("Zertifikate"),
                        &["*.cer", "*.crt", "*.der", "*.pem"],
                    ),
                    Pick::Key => (
                        tr("Eigenes Zertifikat auswählen"),
                        tr("Zertifikate mit Schlüssel"),
                        &["*.p12", "*.pfx"],
                    ),
                    Pick::Profile => (
                        tr("Farbprofil auswählen"),
                        tr("Farbprofile"),
                        &["*.icc", "*.icm"],
                    ),
                    Pick::SearchFolder => return,
                };
                emit(Done::Picked(pick, pick::file(title, filter, patterns)));
            }
            Job::Squares(paths) => {
                for p in paths {
                    let thumb = thumbs::avatar(&p);
                    emit(Done::Square(p, thumb));
                }
            }
            Job::CropSource(p) => {
                let img = crop_source(&p);
                emit(Done::CropSource(p, img));
            }
            Job::LoadUser(user) if self.demo => emit(Done::User(user)),
            Job::LoadUser(user) => emit(Done::User(accounts::complete(user))),
            Job::LoadCharge if self.demo => {
                let now = clock::unix_now() as u32;
                emit(Done::Charge(vec![orbit_system::power::ChargeHistory {
                    name: "BAT0".into(),
                    samples: vec![
                        (now - 21600, 92.0),
                        (now - 16200, 86.0),
                        (now - 10800, 79.0),
                        (now - 5400, 72.0),
                        (now, 64.0),
                    ],
                }]));
            }
            Job::LoadCharge => emit(Done::Charge(orbit_system::power::charge_history(
                &orbit_system::Bus::System,
            ))),
            Job::LoadHandling if self.demo => emit(Done::Handling(demo::handling())),
            Job::LoadHandling => emit(Done::Handling(logind::load())),
            Job::SetHandling(_) if self.demo => emit(Done::HandlingSet(Ok(()))),
            Job::SetHandling(pairs) => {
                let pairs: Vec<String> = pairs.iter().map(|(k, v)| format!("{k}={v}")).collect();
                let args = std::iter::once("logind").chain(pairs.iter().map(String::as_str));
                emit(Done::HandlingSet(admin::run(&args.collect::<Vec<_>>())));
                emit(Done::Handling(logind::load()));
            }
            Job::Account(_) if self.demo => emit(Done::Account(Ok(()))),
            Job::Account(change) => {
                let result = accounts::change(&change);
                let changed = result.is_ok();
                emit(Done::Account(result));
                if changed {
                    emit(Done::Users(accounts::list()));
                }
            }
            Job::Net(_) if self.demo => emit(Done::Net(Ok(nm::Answer::Nothing))),
            Job::Net(order) => emit(Done::Net(nm::run(order))),
            Job::Print(_) if self.demo => {
                emit(Done::Print(Ok(print::Answer::State(demo::printing()))));
            }
            Job::Print(order) => print::run(order, &mut |a| emit(Done::Print(a))),
            Job::Privacy(_) if self.demo => emit(Done::Privacy(Ok(demo::privacy()))),
            Job::Privacy(order) => emit(Done::Privacy(privacy::run(order))),
            Job::Finger(order) if self.demo => emit(Done::Finger(demo::finger(order))),
            Job::Finger(order) => {
                if let Some(later) = self.later.clone() {
                    finger::run(order, move |a| (later.0)(Done::Finger(a)));
                }
            }
            Job::Security(_) if self.demo => emit(Done::Security(Ok(()), demo::security())),
            Job::Security(order) => {
                let later = self.later.clone();
                let later = later.map(|l| move |state| (l.0)(Done::Security(Ok(()), state)));
                let (result, state) = security::run(order, later);
                emit(Done::Security(result, state));
            }
            Job::Share(_) if self.demo => emit(Done::Share(Ok(()), demo::sharing())),
            Job::Share(order) => {
                let (result, state) = share::run(order, &accounts::from_passwd().login);
                emit(Done::Share(result, state));
            }
            Job::Storage(order) if self.demo => emit(Done::Storage(demo::storage(&order))),
            Job::Storage(order) => {
                if let Some(later) = self.later.clone() {
                    storage::run(order, move |a| (later.0)(Done::Storage(a)));
                }
            }
            Job::PreviewCue(id, volume) => {
                let result = if let Some(dir) = self.cache.as_ref().filter(|_| !self.demo) {
                    tone::preview(id, volume, dir)
                } else {
                    Ok(())
                };
                emit(Done::Tone(result));
            }
            Job::Tone(speaker) => {
                let result = match &self.cache {
                    Some(dir) => tone::play(speaker, dir),
                    None => Ok(()),
                };
                emit(Done::Tone(result));
            }
            Job::Listen(on) => {
                if let Some(later) = self.later.clone().filter(|_| !self.demo) {
                    if let Err(e) = tone::listen(on, move |level| (later.0)(Done::Level(level))) {
                        tracing::warn!("microphone: {e}");
                    }
                }
            }
            Job::Zenit(op) => emit(Done::Zenit(Box::new(zenit::run(op, self.demo)))),
            Job::Updates(op) => emit(Done::Updates(Box::new(updates::run(op, self.demo)))),
            Job::Hostname(name) => {
                let result = if self.demo {
                    Ok(())
                } else {
                    hostname::set(&name)
                };
                emit(Done::Hostname(
                    result.map(|()| hostname::network_name(&name)),
                ));
            }
            Job::LoadLocale if self.demo => emit(Done::Locale(demo::locale())),
            Job::LoadLocale => emit(Done::Locale(locale::load())),
            Job::SetLocale(entries) if self.demo => emit(Done::LocaleSet(Ok(entries))),
            Job::SetLocale(entries) => emit(Done::LocaleSet(locale::set(entries))),
            Job::LoadUsers if self.demo => emit(Done::Users(demo::users())),
            Job::LoadUsers => emit(Done::Users(accounts::list())),
            Job::Password { current, .. } if self.demo => {
                emit(Done::Password(password::change_demo(&current)));
            }
            Job::Password {
                login,
                current,
                new,
            } => emit(Done::Password(password::change(&login, &current, &new))),
            Job::RealName { .. } if self.demo => emit(Done::RealName(Ok(()))),
            Job::RealName { login, name } => {
                emit(Done::RealName(accounts::set_real_name(&login, &name)));
            }
            Job::Picture { .. } if self.demo => emit(Done::Picture(Ok(()))),
            Job::Picture { login, png } => {
                let result = match &self.cache {
                    Some(dir) => accounts::set_picture(&login, &png, dir),
                    None => Err(tr("Für das Bild fehlt der Zwischenspeicher.").into()),
                };
                emit(Done::Picture(result));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connectors_get_german_names() {
        assert_eq!(describe_connector("eDP-1"), "Eingebauter Bildschirm");
        assert_eq!(describe_connector("HDMI-A-1"), "HDMI-Bildschirm (HDMI-A-1)");
        assert_eq!(describe_connector("DP-2"), "DisplayPort-Bildschirm (DP-2)");
        assert_eq!(describe_connector("headless-1"), "headless-1");
    }

    #[test]
    fn demo_commands_change_the_snapshot_at_once() {
        let mut b = Backend::demo(Vec::new());
        assert_eq!(b.set_wifi(false), Some(Category::Network));
        assert!(!b.snap.network.wireless_enabled);
        assert_eq!(
            b.set_profile(PowerProfile::Performance),
            Some(Category::Power)
        );
        assert_eq!(b.snap.power.active_profile, Some(PowerProfile::Performance));
        assert_eq!(b.set_ntp(false), Some(Category::DateTime));
        assert!(!b.snap.time.ntp);
    }

    #[test]
    fn demo_jobs_succeed_without_touching_the_system() {
        let b = Backend::demo(Vec::new());
        let mut out = Vec::new();
        b.runner().run(
            Job::Password {
                login: "kim".into(),
                current: "demo".into(),
                new: "b".into(),
            },
            &mut |d| out.push(d),
        );
        assert!(matches!(out.as_slice(), [Done::Password(Outcome::Changed)]));
    }

    #[test]
    fn outputs_and_keys_round_trip_through_compositor_toml() {
        use crate::model::shortcuts::Combo;
        let mut b = Backend::demo(Vec::new());
        let mut outputs = b.snap.outputs.clone();
        outputs[0].scale = 1.5;
        b.save_outputs(&outputs).unwrap_or_else(|e| panic!("{e}"));
        assert!(b.files.text(TextFile::Compositor).contains("scale = 1.5"));
        assert_eq!(b.snap.outputs[0].scale, 1.5);
        let combo = Combo::parse("Super+Shift+X").unwrap_or_else(|e| panic!("{e}"));
        let edits = crate::model::shortcuts::assign(&b.key_bindings(), "terminal", &combo);
        b.edit_keys(&edits).unwrap_or_else(|e| panic!("{e}"));
        assert!(b
            .key_bindings()
            .iter()
            .any(|(k, v)| v == "terminal" && Combo::parse(k).ok() == Some(combo.clone())));
    }
}
