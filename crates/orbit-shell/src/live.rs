// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The real outside world of the shell processes: the compositor's IPC
//! socket, the system services, the link between panel and notification
//! daemon and starting programs.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use orbit_ipc::client::Client;
use orbit_ipc::{Event, Request, StateData};
use orbit_system::audio::Direction;
use orbit_system::power::PowerProfile;
use orbit_system::{ActionId, System};
use orbit_xdg::{DesktopEntry, Env, LaunchOptions};

use crate::backend::{Backend, NotifyCommand, SystemCommand};
use crate::bridge;
use crate::cast::{CastCommand, CastLink, CastListener};
use crate::find::{Finder, FoundListener, Wanted};
use crate::model::start::Power;
use crate::model::warn::Step;

/// Pause between attempts to reach a socket that is not there yet.
const RETRY: Duration = Duration::from_secs(2);

/// Ask the compositor for its state once.
pub fn compositor_state() -> Option<StateData> {
    let path = orbit_ipc::socket_path()?;
    let mut c = Client::connect(&path).ok()?;
    let r = c.request(&Request::State).ok()?;
    serde_json::from_value(r.data?).ok()
}

/// What the IPC thread reports.
#[derive(Debug, Clone)]
pub enum IpcMessage {
    /// (Re)connected: a fresh state follows the subscription.
    Connected(Option<StateData>),
    Event(Event),
}

/// Follow the compositor's events on a thread of its own, reconnecting
/// when the compositor restarts. `send` returns false when the receiver
/// is gone, which ends the thread.
pub fn follow_compositor(send: impl Fn(IpcMessage) -> bool + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name("orbit-ipc".into())
        .spawn(move || loop {
            if let Some(path) = orbit_ipc::socket_path() {
                if let Ok(mut c) = Client::connect(&path) {
                    let subscribed = c.request(&Request::Subscribe).is_ok_and(|r| r.ok);
                    if subscribed {
                        if !send(IpcMessage::Connected(compositor_state())) {
                            return;
                        }
                        while let Ok(e) = c.next_event() {
                            if !send(IpcMessage::Event(e)) {
                                return;
                            }
                        }
                        tracing::info!("compositor connection lost, retrying");
                    }
                }
            }
            std::thread::sleep(RETRY);
        });
    if let Err(e) = spawned {
        tracing::error!(error = %e, "no IPC thread");
    }
}

/// Writer half of the link to `orbit-notifyd`, set while connected.
#[derive(Clone, Default)]
pub struct BridgeWriter(Arc<Mutex<Option<UnixStream>>>);

impl BridgeWriter {
    pub fn send(&self, r: &bridge::Request) {
        let mut guard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(stream) = guard.as_mut() else {
            return;
        };
        let Some(line) = bridge::encode(r) else {
            return;
        };
        if stream.write_all(line.as_bytes()).is_err() {
            *guard = None;
        }
    }
}

/// Connect to the notification daemon and pass its summaries on.
pub fn follow_notifyd(
    writer: BridgeWriter,
    send: impl Fn(bridge::Summary) -> bool + Send + 'static,
) {
    let spawned = std::thread::Builder::new()
        .name("orbit-bridge".into())
        .spawn(move || loop {
            if let Some(path) = bridge::socket_path() {
                if let Ok(stream) = UnixStream::connect(&path) {
                    if let Ok(w) = stream.try_clone() {
                        *writer.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(w);
                        writer.send(&bridge::Request::Subscribe);
                        for line in BufReader::new(stream).lines() {
                            let Ok(line) = line else { break };
                            if let Some(bridge::Message::Summary(s)) = bridge::decode(&line) {
                                if !send(s) {
                                    return;
                                }
                            }
                        }
                        *writer.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
                        if !send(bridge::Summary::default()) {
                            return;
                        }
                    }
                }
            }
            std::thread::sleep(RETRY);
        });
    if let Err(e) = spawned {
        tracing::error!(error = %e, "no bridge thread");
    }
}

/// The backend of the real panel.
pub struct LiveBackend {
    system: Rc<System>,
    ipc: Option<Client>,
    bridge: BridgeWriter,
    env: Env,
    terminal: Option<Vec<String>>,
    cast: CastLink,
    finder: Finder,
    updates: crate::updates::Watch,
    saver: Option<orbit_system::power::SaverHold>,
}

impl LiveBackend {
    pub fn new(
        system: Rc<System>,
        bridge: BridgeWriter,
        env: Env,
        terminal: Option<Vec<String>>,
    ) -> Self {
        Self {
            system,
            ipc: None,
            bridge,
            env,
            terminal,
            cast: CastLink::default(),
            finder: Finder::default(),
            updates: crate::updates::Watch::start(),
            saver: None,
        }
    }

    /// Where the reports of wireless displays go.
    pub fn cast_listener(&self) -> CastListener {
        self.cast.listener()
    }

    /// Where the answers about updates go.
    pub fn updates_listener(&self) -> crate::updates::UpdatesListener {
        self.updates.listener()
    }

    /// Where what is found goes.
    pub fn found_listener(&self) -> FoundListener {
        self.finder.listener()
    }

    fn request(&mut self, r: &Request) {
        for _ in 0..2 {
            if self.ipc.is_none() {
                self.ipc = orbit_ipc::socket_path().and_then(|p| Client::connect(&p).ok());
            }
            let Some(c) = self.ipc.as_mut() else {
                tracing::warn!("compositor not reachable");
                return;
            };
            match c.request(r) {
                Ok(resp) => {
                    if let Some(e) = resp.error {
                        tracing::warn!(error = %e, "compositor refused");
                    }
                    return;
                }
                Err(_) => self.ipc = None,
            }
        }
    }
}

impl Backend for LiveBackend {
    fn set_env(&mut self, env: Env) {
        self.env = env;
    }

    fn set_terminal(&mut self, terminal: Option<Vec<String>>) {
        self.terminal = terminal.or_else(|| orbit_xdg::launch::default_terminal(&self.env));
    }

    fn compositor(&mut self, action: &str) {
        self.request(&Request::Action {
            action: action.to_owned(),
        });
    }

    fn system(&mut self, command: SystemCommand) -> Option<ActionId> {
        let s = &self.system;
        let audio = s.audio();
        let id = match command {
            SystemCommand::OutputVolume(v) => {
                // Turning the volume up means the user wants to hear it.
                if v > 0.0 && audio.state().output().is_some_and(|o| o.muted) {
                    audio.set_output_mute(false);
                }
                audio.set_output_volume(v)
            }
            SystemCommand::OutputMute(m) => audio.set_output_mute(m),
            SystemCommand::InputVolume(v) => {
                let index = audio.state().input()?.index;
                audio.set_volume(Direction::Input, index, v)
            }
            SystemCommand::InputMute(m) => audio.set_input_mute(m),
            SystemCommand::DefaultOutput(name) => audio.set_default(Direction::Output, &name),
            SystemCommand::Wireless(on) => s.network().set_wireless_enabled(on),
            SystemCommand::Airplane(on) => s.network().set_airplane_mode(on),
            SystemCommand::ConnectWifi {
                device,
                access_point,
                password,
            } => s.network().connect_wifi(&device, &access_point, password),
            SystemCommand::ScanWifi { device } => s.network().request_scan(&device),
            SystemCommand::Bluetooth { adapter, on } => s.bluetooth().set_powered(&adapter, on),
            SystemCommand::BluetoothDevice { device, connect } => {
                if connect {
                    s.bluetooth().connect(&device)
                } else {
                    s.bluetooth().disconnect(&device)
                }
            }
            SystemCommand::BluetoothAgent => s.bluetooth().register_agent(),
            SystemCommand::BluetoothDiscovery { adapter, on } => {
                if on {
                    s.bluetooth().start_discovery(&adapter)
                } else {
                    s.bluetooth().stop_discovery(&adapter)
                }
            }
            SystemCommand::BluetoothPair { device } => s.bluetooth().pair_and_connect(&device),
            SystemCommand::BluetoothReply { id, reply } => {
                s.bluetooth().agent_reply(id, reply);
                return None;
            }
            SystemCommand::HoldSaver(enabled) => {
                self.saver = enabled.then(|| {
                    s.power()
                        .hold_saver(orbit_i18n::tr("Niedriger Akkustand").into())
                });
                return None;
            }
            SystemCommand::PowerProfile(name) => {
                s.power().set_profile(PowerProfile::from_name(&name))
            }
            SystemCommand::Brightness(f) => s.backlight().set_fraction(f),
            SystemCommand::RefreshCapabilities => s.power().refresh_capabilities(),
            SystemCommand::TrayActivate { key, x, y } => s.tray().activate(&key, x, y),
            SystemCommand::TrayScroll { key, delta } => s.tray().scroll(&key, delta, true),
            SystemCommand::TrayMenu { key, id } => s.tray().menu_clicked(&key, id),
        };
        Some(id)
    }

    fn notify(&mut self, command: NotifyCommand) {
        let r = match command {
            NotifyCommand::ClearHistory => bridge::Request::Clear,
            NotifyCommand::DoNotDisturb(on) => bridge::Request::DoNotDisturb { on },
            NotifyCommand::Dismiss(id) => bridge::Request::Dismiss { id },
            NotifyCommand::Invoke(id, key) => bridge::Request::Invoke { id, key },
            NotifyCommand::QuietOsd => bridge::Request::QuietOsd,
        };
        self.bridge.send(&r);
    }

    fn warn(&mut self, step: Step) {
        let messages = self.system.messages();
        match step {
            Step::Show(key, message) => {
                messages.show(&key, message);
            }
            Step::Close(key) => messages.close(&key),
        }
    }

    fn cast(&mut self, command: CastCommand) {
        self.cast.command(command);
    }

    fn find(&mut self, wanted: Option<Wanted>) {
        self.finder.find(wanted);
    }

    fn look_for_updates(&mut self) {
        self.updates.look_now();
    }

    fn open(&mut self, path: &Path) {
        let options = LaunchOptions {
            terminal: self.terminal.clone(),
            activation_token: None,
        };
        let (path, env) = (path.to_path_buf(), self.env.clone());
        // Finding the program reads many files; the panel does not wait.
        let spawned = std::thread::Builder::new()
            .name("orbit-open".into())
            .spawn(move || {
                if let Err(e) = orbit_xdg::launch::open_path(&path, &options, &env) {
                    tracing::warn!(error = %e, "file not opened");
                }
            });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "file not opened");
        }
    }

    fn launch(&mut self, entry: &DesktopEntry, action: Option<&str>, targets: &[String]) {
        let options = LaunchOptions {
            terminal: self.terminal.clone(),
            activation_token: None,
        };
        if let Err(e) = orbit_xdg::launch_entry(entry, action, targets, &options, &self.env) {
            tracing::warn!(error = %e, id = ?entry.id, "launch failed");
        }
    }

    fn spawn(&mut self, argv: &[String]) {
        let Some(cmd) = orbit_xdg::launch::Command::from_argv(argv.to_vec()) else {
            return;
        };
        let mut cmd = cmd;
        cmd.follow(&self.env);
        if let Err(e) = orbit_xdg::spawn_detached(&cmd) {
            tracing::warn!(error = %e, "spawn failed");
        }
    }

    fn power(&mut self, power: Power) {
        match power {
            Power::Lock => {
                self.system.power().lock_session();
            }
            Power::Logout => self.request(&Request::Quit),
            Power::Reboot => {
                self.system.power().reboot();
            }
            Power::Shutdown => {
                self.system.power().power_off();
            }
        }
    }
}

/// The notification server of `orbit-system` for the daemon.
pub struct LiveServer(pub Rc<System>);

impl crate::notifyd::Server for LiveServer {
    fn invoke(&mut self, id: u32, key: &str) {
        self.0.notifications().invoke_action(id, key, None);
    }
    fn dismiss(&mut self, id: u32) {
        self.0.notifications().dismiss(id);
    }
    fn hide_popup(&mut self, id: u32) {
        self.0.notifications().hide_popup(id);
    }
    fn set_do_not_disturb(&mut self, on: bool) {
        self.0.notifications().set_do_not_disturb(on);
    }
    fn clear_history(&mut self) {
        self.0.notifications().clear_history();
    }
}

/// Socket path of the bridge, its directory created.
pub fn bridge_socket() -> Option<PathBuf> {
    let p = bridge::socket_path()?;
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).ok()?;
    }
    Some(p)
}

/// Logging to stderr, `RUST_LOG` filters (default `info`).
pub fn init_logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}
