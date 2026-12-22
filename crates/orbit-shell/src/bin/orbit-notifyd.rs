// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! `orbit-notifyd`: the notification server with its popups in the top
//! right corner, the on-screen display, and the link the panel's bell uses.

use std::cell::RefCell;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::ExitCode;
use std::rc::Rc;
use std::time::{Duration, Instant};

use orbit_kit::wayland::{self, Repeat, Runtime, SourceId, Window};
use orbit_settings::{language, DesktopSettings, Notifications, Store};
use orbit_shell::bridge::{self, LineBuffer};
use orbit_shell::chime::{Chime, Sound};
use orbit_shell::live::{self, IpcMessage, LiveServer};
use orbit_shell::model::clock::LocalTime;
use orbit_shell::notifyd::Notifyd;
use orbit_shell::surface::SurfaceId;
use orbit_shell::ui::common::shine_through;
use orbit_shell::wayland::{Host, Windows};
use orbit_system::notifications::{Notification, NotificationEvent, ServerConfig, Urgency};
use orbit_system::{Config, Event, System};
use orbit_xdg::{AppIndex, BaseDirs, Env};

/// How long the panel's own volume changes keep the OSD quiet.
const QUIET: Duration = Duration::from_millis(800);

struct State {
    d: Notifyd,
    windows: Windows,
    clients: Vec<UnixStream>,
    timer: Option<(Instant, SourceId)>,
    store: Store,
    settings: DesktopSettings,
    /// Whether the quiet hours were on when last looked at.
    quiet: bool,
    chime: Chime,
    volume_timer: Option<SourceId>,
}

type Shared = Rc<RefCell<State>>;

fn with(rt: &mut Runtime, st: &Shared, f: impl FnOnce(&mut Notifyd, &mut Host<'_>)) {
    let (fresh, deadline) = {
        let mut guard = st.borrow_mut();
        let state = &mut *guard;
        let deadline = {
            let mut host = Host {
                rt: &mut *rt,
                windows: &mut state.windows,
            };
            f(&mut state.d, &mut host);
            state.d.tick(&mut host, Instant::now())
        };
        (state.windows.take_fresh(), deadline)
    };
    for (id, w) in fresh {
        hook(rt, st, id, w);
    }
    arm(rt, st, deadline);
}

fn hook(rt: &mut Runtime, st: &Shared, id: SurfaceId, w: Window) {
    if id == SurfaceId::Notifications {
        let s = Rc::clone(st);
        rt.on_action(w, move |rt, a| {
            with(rt, &s, |d, h| d.action(h, a, Instant::now()))
        });
    }
    let s = Rc::clone(st);
    rt.on_close(w, move |_| s.borrow_mut().windows.closed(w));
}

fn arm(rt: &mut Runtime, st: &Shared, deadline: Option<Instant>) {
    let current = st.borrow().timer.map(|(d, _)| d);
    if current == deadline {
        return;
    }
    if let Some((_, old)) = st.borrow_mut().timer.take() {
        rt.remove_source(old);
    }
    let Some(deadline) = deadline else {
        return;
    };
    let s = Rc::clone(st);
    let after = deadline.saturating_duration_since(Instant::now());
    match rt.add_timer(after, move |rt| {
        s.borrow_mut().timer = None;
        with(rt, &s, |_, _| {});
        Repeat::Stop
    }) {
        Ok(id) => st.borrow_mut().timer = Some((deadline, id)),
        Err(e) => tracing::warn!(error = %e, "no timer"),
    }
}

/// Send the current summary to every panel; broken links are dropped.
fn broadcast(st: &Shared) {
    let mut guard = st.borrow_mut();
    let state = &mut *guard;
    let Some(line) = bridge::encode(&bridge::Message::Summary(state.d.summary())) else {
        return;
    };
    state
        .clients
        .retain_mut(|c| c.write_all(line.as_bytes()).is_ok());
}

fn request(rt: &mut Runtime, st: &Shared, r: bridge::Request, stream: &UnixStream) {
    match r {
        bridge::Request::Subscribe => {
            if let Ok(c) = stream.try_clone() {
                st.borrow_mut().clients.push(c);
            }
            broadcast(st);
        }
        bridge::Request::Clear => st.borrow_mut().d.server_mut().clear_history(),
        bridge::Request::DoNotDisturb { on } => {
            let mut guard = st.borrow_mut();
            guard.d.server_mut().set_do_not_disturb(on);
            if let Err(e) = guard
                .store
                .update::<DesktopSettings>(|s| s.notifications.do_not_disturb = on)
            {
                tracing::warn!(error = %e, "do not disturb not saved");
            }
        }
        bridge::Request::Dismiss { id } => st.borrow_mut().d.server_mut().dismiss(id),
        bridge::Request::Invoke { id, key } => st.borrow_mut().d.server_mut().invoke(id, &key),
        bridge::Request::QuietOsd => {
            st.borrow_mut().d.osd_mut().quiet(Instant::now() + QUIET);
        }
    }
    let _ = rt;
}

fn serve(rt: &mut Runtime, st: &Shared) -> Result<(), wayland::Error> {
    let Some(path) = live::bridge_socket() else {
        tracing::warn!("no runtime directory, the panel's bell stays empty");
        return Ok(());
    };
    // A socket file nobody listens on is left over from a crash.
    if path.exists() && UnixStream::connect(&path).is_err() {
        let _ = std::fs::remove_file(&path);
    }
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!(error = %e, "bridge socket busy");
            return Ok(());
        }
    };
    listener
        .set_nonblocking(true)
        .map_err(|e| wayland::Error::EventLoop(e.to_string()))?;
    let s = Rc::clone(st);
    rt.add_fd(listener, move |rt, l| {
        while let Ok((stream, _)) = l.accept() {
            if stream.set_nonblocking(true).is_err() {
                continue;
            }
            let s2 = Rc::clone(&s);
            let mut buf = LineBuffer::default();
            let added = rt.add_fd(stream, move |rt, stream| {
                let mut chunk = [0u8; 4096];
                loop {
                    match stream.read(&mut chunk) {
                        Ok(0) => return,
                        Ok(n) => {
                            let Some(lines) = buf.push(&chunk[..n]) else {
                                return;
                            };
                            for line in lines {
                                if let Some(r) = bridge::decode::<bridge::Request>(&line) {
                                    request(rt, &s2, r, stream);
                                }
                            }
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => return,
                        Err(_) => return,
                    }
                }
            });
            if let Err(e) = added {
                tracing::warn!(error = %e, "bridge client dropped");
            }
        }
    })?;
    Ok(())
}

/// Snapshot changes only. A service appearing or reconnecting is not a
/// device connection, and switching outputs is not a volume adjustment.
#[derive(Default)]
struct CueState {
    output: Option<(String, f64, bool)>,
    battery: Option<bool>,
    connected: Option<std::collections::BTreeSet<String>>,
}

impl CueState {
    fn volume(&mut self, next: Option<(String, f64, bool)>) -> Option<bool> {
        let old = std::mem::replace(&mut self.output, next);
        if self.output == old {
            return None;
        }
        Some(
            matches!((old,&self.output),(Some((name,level,muted)),Some((out,v,false))) if name==*out && *v>0.0 && (muted || (level-v).abs()>0.004)),
        )
    }

    fn bluetooth(&mut self, next: Option<std::collections::BTreeSet<String>>) -> Option<bool> {
        let old = std::mem::replace(&mut self.connected, next)?;
        let new = self.connected.as_ref()?;
        if !new.is_subset(&old) {
            Some(true)
        } else if old != *new {
            Some(false)
        } else {
            None
        }
    }

    fn power(&mut self, next: Option<bool>) -> Option<bool> {
        let old = std::mem::replace(&mut self.battery, next)?;
        let now = next?;
        (old != now).then_some(!now)
    }
}

fn device_cue(st: &Shared, system: &System, pick: impl FnOnce(&orbit_settings::Sounds) -> u32) {
    let state = st.borrow();
    let sounds = &state.settings.sounds;
    if !system.notifications().state().do_not_disturb {
        state.chime.play(Sound::Cue(pick(sounds)), sounds.volume);
    }
}

fn observe(rt: &mut Runtime, st: &Shared, system: &System, cues: &mut CueState, event: &Event) {
    match event {
        Event::Audio(audio) => {
            let next = audio.output().map(|o| (o.name.clone(), o.volume, o.muted));
            let Some(play) = cues.volume(next) else {
                return;
            };
            if let Some(old) = st.borrow_mut().volume_timer.take() {
                rt.remove_source(old);
            }
            if play {
                let s = Rc::clone(st);
                st.borrow_mut().volume_timer = rt
                    .add_timer(Duration::from_millis(95), move |_| {
                        let mut state = s.borrow_mut();
                        state.volume_timer = None;
                        let sounds = &state.settings.sounds;
                        state.chime.play(Sound::Cue(sounds.level), sounds.volume);
                        Repeat::Stop
                    })
                    .ok();
            }
        }
        Event::Power(orbit_system::power::PowerEvent::Changed(p)) => {
            if let Some(plugged) =
                cues.power((p.upower.is_available() && p.battery.is_some()).then_some(p.on_battery))
            {
                device_cue(st, system, |s| if plugged { s.ac_in } else { s.ac_out });
            }
        }
        Event::Bluetooth(orbit_system::bluetooth::BluetoothEvent::Changed(b)) => {
            let next = b.available.is_available().then(|| {
                b.devices
                    .iter()
                    .filter(|d| d.connected)
                    .map(|d| d.address.clone())
                    .collect()
            });
            if let Some(added) = cues.bluetooth(next) {
                device_cue(st, system, |s| if added { s.bt_in } else { s.bt_out });
            }
        }
        _ => {}
    }
}

fn watch_usb(rt: &mut Runtime, st: &Shared, system: &Rc<System>) {
    let socket = udev::MonitorBuilder::new()
        .and_then(|b| b.match_subsystem_devtype("usb", "usb_device"))
        .and_then(|b| b.listen());
    let socket = match socket {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error=%e,"USB sounds unavailable");
            return;
        }
    };
    let st = Rc::clone(st);
    let system = Rc::clone(system);
    if let Err(e) = rt.add_fd(socket, move |_, socket| {
        for event in socket.iter() {
            match event.event_type() {
                udev::EventType::Add => device_cue(&st, &system, |s| s.usb_in),
                udev::EventType::Remove => device_cue(&st, &system, |s| s.usb_out),
                _ => {}
            }
        }
    }) {
        tracing::warn!(error=%e,"USB event source unavailable");
    }
}

fn setup(rt: &mut Runtime) -> Result<(), wayland::Error> {
    let base = BaseDirs::from_process();
    let store = Store::from_base(&base);
    let settings: DesktopSettings = store.load().value;
    language::apply(&store);
    let quiet = quiet_now(&settings.notifications);
    let config = Config {
        power: true,
        network: false,
        bluetooth: true,
        time: false,
        tray: None,
        notifications: Some(ServerConfig {
            do_not_disturb: settings.notifications.do_not_disturb || quiet,
            default_timeout: Duration::from_secs(u64::from(
                settings.notifications.timeout_seconds.max(1),
            )),
            ..ServerConfig::default()
        }),
        ..Config::default()
    };
    // Popups and the OSD come and go; the service stays.
    rt.stay_without_windows();
    let (system, events) =
        System::start(config).map_err(|e| wayland::Error::EventLoop(e.to_string()))?;
    let system = Rc::new(system);
    let animations = settings.appearance.animations;
    orbit_look::follow(rt, shine_through)?;
    let mut d = Notifyd::new(Box::new(LiveServer(Rc::clone(&system))), &base, animations);
    d.set_panel_height(settings.panel.height);
    let st: Shared = Rc::new(RefCell::new(State {
        d,
        windows: Windows::default(),
        clients: Vec::new(),
        timer: None,
        store,
        settings: settings.clone(),
        quiet,
        chime: Chime::new(),
        volume_timer: None,
    }));
    system
        .notifications()
        .set_muted(muted_keys(&base, &settings.notifications));
    let s = Rc::clone(&st);
    let sys = Rc::clone(&system);
    rt.add_timer(MINUTE, move |_| {
        look_at_the_clock(&s, &sys);
        Repeat::After(MINUTE)
    })?;
    // Prime the OSD with the current levels; only changes show.
    watch_usb(rt, &st, &system);
    let mut cues = CueState::default();
    let (audio, light) = (system.audio().state(), system.backlight().state());
    cues.output = audio.output().map(|o| (o.name.clone(), o.volume, o.muted));
    let sys_cues = Rc::clone(&system);
    with(rt, &st, |d, h| {
        let now = Instant::now();
        d.system_event(h, &Event::Audio(audio), now);
        d.system_event(h, &Event::Backlight(light), now);
    });
    let s = Rc::clone(&st);
    rt.add_fd(events, move |rt, events| {
        let list = events.drain();
        for event in &list {
            observe(rt, &s, &sys_cues, &mut cues, event);
        }
        let mut changed = false;
        let mut news = Vec::new();
        with(rt, &s, |d, h| {
            let now = Instant::now();
            for e in list {
                match e {
                    Event::Notifications(n) => {
                        changed |= matches!(n, NotificationEvent::Changed(_));
                        if let NotificationEvent::Arrived {
                            notification,
                            popup: true,
                        } = &n
                        {
                            news.push(notification.clone());
                        }
                        d.notification_event(h, n, now);
                    }
                    other => d.system_event(h, &other, now),
                }
            }
        });
        if changed {
            broadcast(&s);
        }
        for n in &news {
            announce(&s.borrow(), n);
            let body =
                orbit_shell::model::markup::plain(&orbit_shell::model::markup::parse(&n.body));
            rt.say([n.app_name.as_str(), &n.summary, &body].join(", "));
        }
    })?;
    let s = Rc::clone(&st);
    let sys = Rc::clone(&system);
    let ipc = rt.channel(move |rt, m: IpcMessage| {
        if matches!(m, IpcMessage::Event(orbit_ipc::Event::Bell)) {
            let state = s.borrow();
            if state.settings.sounds.bell {
                state.chime.play(Sound::Bell, state.settings.sounds.volume);
            }
        } else if matches!(
            m,
            IpcMessage::Event(orbit_ipc::Event::ScreenshotSaved { .. })
        ) {
            // Asked for by the user, so it is heard during do not disturb too.
            let state = s.borrow();
            let sounds = &state.settings.sounds;
            state
                .chime
                .play(Sound::Cue(sounds.screenshot), sounds.volume);
        } else if let IpcMessage::Event(orbit_ipc::Event::Custom { name }) = m {
            // The media keys arrive as compositor events. Changing the
            // level is all that is needed: the OSD follows the system.
            if !media_key(&sys, &name) {
                with(rt, &s, |d, h| d.compositor_event(h, &name, Instant::now()));
            }
        }
    })?;
    live::follow_compositor(move |m| ipc.send(m));
    // The popups are short-lived: the next one speaks the new language.
    let store = Store::from_base(&base);
    match store.watch() {
        Ok(watcher) => {
            let s = Rc::clone(&st);
            let sys = Rc::clone(&system);
            rt.add_fd(watcher, move |_, w| {
                if !w.dispatch().is_empty() {
                    language::apply(&store);
                    let next: DesktopSettings = store.load().value;
                    follow(&s, &sys, &base, next);
                }
            })?;
        }
        Err(e) => tracing::warn!(error = %e, "settings are not watched"),
    }
    serve(rt, &st)?;
    greet(&st.borrow());
    let _ = SurfaceId::Osd;
    Ok(())
}

/// The sound after signing in. Once per session: this service may start
/// again, signing in does not repeat.
fn greet(state: &State) {
    let Some(dir) = orbit_shell::bridge::socket_path().and_then(|p| Some(p.parent()?.to_owned()))
    else {
        return;
    };
    let fresh = std::fs::create_dir_all(&dir).is_ok()
        && std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join("greeted"))
            .is_ok();
    if fresh {
        let sounds = &state.settings.sounds;
        state.chime.play(Sound::Cue(sounds.login), sounds.volume);
    }
}

const MINUTE: Duration = Duration::from_secs(60);

/// Whether the quiet hours are on.
fn quiet_now(n: &Notifications) -> bool {
    LocalTime::now()
        .and_then(|t| n.quiet(t.hour * 60 + t.minute))
        .is_some_and(|(quiet, _)| quiet)
}

/// Switches do not disturb when the quiet hours begin or end. In between
/// the user may switch it as they like. A timer that counts the time until
/// then would stand still while the machine sleeps.
fn look_at_the_clock(st: &Shared, system: &System) {
    let mut state = st.borrow_mut();
    let quiet = quiet_now(&state.settings.notifications);
    if quiet != state.quiet {
        state.quiet = quiet;
        let on = quiet || state.settings.notifications.do_not_disturb;
        system.notifications().set_do_not_disturb(on);
    }
}

/// The names muted programs give themselves: that of their desktop file or
/// the one people see.
fn muted_keys(base: &BaseDirs, n: &Notifications) -> Vec<String> {
    let mut keys = n.muted.clone();
    if !keys.is_empty() {
        let index = AppIndex::load(base, &Env::from_process());
        for entry in index.all() {
            let id = entry.id.as_deref().unwrap_or_default();
            if n.is_muted(id.strip_suffix(".desktop").unwrap_or(id)) {
                keys.push(entry.name.clone());
            }
        }
    }
    keys
}

/// Applies changed settings.
fn follow(st: &Shared, system: &System, base: &BaseDirs, next: DesktopSettings) {
    let mut state = st.borrow_mut();
    let old = std::mem::replace(&mut state.settings, next);
    let (old, new) = (&old.notifications, &state.settings.notifications);
    let server = system.notifications();
    if old.timeout_seconds != new.timeout_seconds {
        server.set_default_timeout(Duration::from_secs(u64::from(new.timeout_seconds)));
    }
    if old.muted != new.muted {
        server.set_muted(muted_keys(base, new));
    }
    let hours = |n: &Notifications| (n.quiet_hours, n.quiet_from.clone(), n.quiet_until.clone());
    if hours(old) != hours(new) {
        let quiet = quiet_now(new);
        server.set_do_not_disturb(quiet || new.do_not_disturb);
        state.quiet = quiet;
    } else if old.do_not_disturb != new.do_not_disturb {
        // Also within the quiet hours the user has the last word.
        server.set_do_not_disturb(new.do_not_disturb);
    }
    let animations = state.settings.appearance.animations;
    state.d.set_animations(animations);
    let height = state.settings.panel.height;
    state.d.set_panel_height(height);
}

/// Makes a notification heard, and seen by who cannot hear it.
fn announce(state: &State, n: &Notification) {
    if state.settings.accessibility.flash {
        flash();
    }
    let sounds = &state.settings.sounds;
    if !sounds.notifications || n.suppress_sound {
        return;
    }
    let sound = match &n.sound_file {
        Some(file) => Sound::File(orbit_xdg::uri::uri_to_path(file).unwrap_or_else(|| file.into())),
        None if n.urgency == Urgency::Critical => Sound::Critical,
        None => Sound::Message,
    };
    state.chime.play(sound, sounds.volume);
}

/// Lights the screens up.
fn flash() {
    let request = orbit_ipc::Request::Action {
        action: "flash".into(),
    };
    let sent = orbit_ipc::socket_path()
        .ok_or_else(|| std::io::ErrorKind::NotFound.into())
        .and_then(|path| orbit_ipc::client::Client::connect(&path))
        .and_then(|mut c| c.request(&request));
    if let Err(e) = sent {
        tracing::debug!(error = %e, "the screens do not light up");
    }
}

/// Step of one press of a volume or brightness key.
const LEVEL_STEP: f64 = 0.05;

/// Apply a media key event; `false` when `name` is something else.
fn media_key(system: &System, name: &str) -> bool {
    let audio = system.audio();
    let state = audio.state();
    match name {
        "volume-up" | "volume-down" => {
            if let Some(out) = state.output() {
                let step = if name == "volume-up" {
                    LEVEL_STEP
                } else {
                    -LEVEL_STEP
                };
                if out.muted && step > 0.0 {
                    audio.set_output_mute(false);
                }
                audio.set_output_volume((out.volume + step).clamp(0.0, 1.0));
            }
        }
        "volume-mute" => {
            if let Some(out) = state.output() {
                audio.set_output_mute(!out.muted);
            }
        }
        "mic-mute" => {
            if let Some(input) = state.input() {
                audio.set_input_mute(!input.muted);
            }
        }
        "brightness-up" | "brightness-down" => {
            let light = system.backlight();
            if let Some(now) = light.state().primary().map(|d| d.fraction()) {
                let step = if name == "brightness-up" {
                    LEVEL_STEP
                } else {
                    -LEVEL_STEP
                };
                // Never go fully dark: the screen would be unusable.
                light.set_fraction((now + step).clamp(LEVEL_STEP, 1.0));
            }
        }
        _ => return false,
    }
    true
}

fn main() -> ExitCode {
    orbit_cli::standard!();
    live::init_logging();
    orbit_i18n::add_catalog(orbit_shell::CATALOG_EN);
    match wayland::run(setup) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!(error = %e, "notifyd ended");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn volume_ignores_startup_mute_and_device_switches() {
        let mut c = CueState::default();
        let out = |name: &str, v, m| Some((name.to_owned(), v, m));
        assert_eq!(c.volume(out("speaker", 0.5, false)), Some(false));
        assert_eq!(c.volume(out("speaker", 0.6, false)), Some(true));
        assert_eq!(c.volume(out("speaker", 0.6, false)), None);
        assert_eq!(c.volume(out("speaker", 0.6, true)), Some(false));
        assert_eq!(c.volume(out("speaker", 0.7, true)), Some(false));
        assert_eq!(c.volume(out("speaker", 0.7, false)), Some(true));
        assert_eq!(c.volume(out("headset", 0.2, false)), Some(false));
        assert_eq!(c.volume(out("headset", 0.0, false)), Some(false));
    }
    #[test]
    fn devices_are_silent_on_first_snapshot_and_service_restart() {
        let mut c = CueState::default();
        let connected = || Some(["headphones".to_owned()].into_iter().collect());
        assert_eq!(c.bluetooth(connected()), None);
        assert_eq!(c.bluetooth(Some(Default::default())), Some(false));
        assert_eq!(c.bluetooth(connected()), Some(true));
        assert_eq!(c.bluetooth(None), None);
        assert_eq!(c.bluetooth(connected()), None);
        assert_eq!(c.power(Some(false)), None);
        assert_eq!(c.power(Some(true)), Some(false));
        assert_eq!(c.power(Some(false)), Some(true));
        assert_eq!(c.power(Some(false)), None);
    }
}
