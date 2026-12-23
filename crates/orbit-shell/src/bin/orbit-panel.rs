// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! `orbit-panel`: the panel at the bottom of the screen with the start
//! menu, status popups, logout and run dialogs, all in one process.

use std::cell::RefCell;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::Instant;

use orbit_kit::wayland::{self, Margins, Repeat, Runtime, SourceId, Window};
use orbit_settings::{language, DesktopSettings, Proxy, Store};
use orbit_shell::hiding::Hiding;
use orbit_shell::live::{self, BridgeWriter, IpcMessage, LiveBackend};
use orbit_shell::model::start::StartModel;
use orbit_shell::panel::Panel;
use orbit_shell::setup::{panel_settings, Startup};
use orbit_shell::surface::{SurfaceId, Surfaces};
use orbit_shell::ui::common::shine_through;
use orbit_shell::wayland::{Host, Windows};
use orbit_system::{Config, System};
use orbit_xdg::{AppIndex, BaseDirs};

struct State {
    panel: Panel,
    windows: Windows,
    index: AppIndex,
    clock: Option<(Instant, SourceId)>,
    hiding: Hiding,
    hide_timer: Option<SourceId>,
}

type Shared = Rc<RefCell<State>>;

/// Run `f` on the panel with a host for this callback, then hook up new
/// surfaces, keep the program list fresh and arm the clock.
fn with(rt: &mut Runtime, st: &Shared, f: impl FnOnce(&mut Panel, &mut Host<'_>)) {
    let (fresh, deadline) = {
        let mut guard = st.borrow_mut();
        let state = &mut *guard;
        let was_open = state.windows.window(SurfaceId::StartMenu).is_some();
        {
            let mut host = Host {
                rt: &mut *rt,
                windows: &mut state.windows,
            };
            f(&mut state.panel, &mut host);
            let now_open = host.is_shown(SurfaceId::StartMenu);
            if now_open && !was_open && state.index.reload_if_stale() {
                let visible = StartModel::entries_of(&state.index);
                let all = state.index.all().to_vec();
                state.panel.set_entries(&mut host, visible, all);
            }
        }
        (state.windows.take_fresh(), state.panel.next_deadline())
    };
    for (id, w) in fresh {
        hook(rt, st, id, w);
    }
    arm_clock(rt, st, deadline);
    let hides = st.borrow().panel.settings().auto_hide;
    if hides {
        // A menu may have opened by a key.
        hide_or_show(rt, st);
    }
}

fn hook(rt: &mut Runtime, st: &Shared, id: SurfaceId, w: Window) {
    let s = Rc::clone(st);
    rt.on_action(w, move |rt, a| with(rt, &s, |p, h| p.action(h, id, a)));
    let s = Rc::clone(st);
    rt.on_close(w, move |rt| {
        s.borrow_mut().windows.closed(w);
        if id == SurfaceId::Panel {
            reopen(rt, &s);
        }
    });
    if id == SurfaceId::Panel {
        st.borrow_mut().hiding.renewed(Instant::now());
        let s = Rc::clone(st);
        rt.on_hover(w, move |rt, inside| {
            s.borrow_mut().hiding.hover(inside, Instant::now());
            hide_or_show(rt, &s);
        });
        hide_or_show(rt, st);
    }
    if id == SurfaceId::StartMenu {
        // The compositor takes the keyboard from the menu when the user
        // clicks elsewhere. Wait for the rest of that input batch first: a
        // click on the orb closes the menu itself, and focus that moved to
        // another surface of ours (the search field, a dialog) keeps it.
        let s = Rc::clone(st);
        rt.on_focus(w, move |rt, focused| {
            if focused {
                return;
            }
            let s = Rc::clone(&s);
            let armed = rt.add_timer(std::time::Duration::ZERO, move |rt| {
                if rt.keyboard_focus().is_none() {
                    with(rt, &s, |p, h| p.dismiss_all(h));
                }
                Repeat::Stop
            });
            if let Err(e) = armed {
                tracing::warn!(error = %e, "start menu does not follow the focus");
            }
        });
    }
}

/// Moves the bar that hides, and sees to it that it goes on moving.
fn hide_or_show(rt: &mut Runtime, st: &Shared) {
    if let Some(old) = st.borrow_mut().hide_timer.take() {
        rt.remove_source(old);
    }
    let (place, again, window, top) = {
        let mut guard = st.borrow_mut();
        let state = &mut *guard;
        let host = Host {
            rt: &mut *rt,
            windows: &mut state.windows,
        };
        let settings = state.panel.settings();
        let (animate, top) = (settings.animations, settings.top);
        let busy = state.panel.busy(&host);
        state.hiding.set(settings.auto_hide, Instant::now());
        let (place, again) = state.hiding.step(Instant::now(), busy, animate);
        (place, again, state.windows.window(SurfaceId::Panel), top)
    };
    if let (Some(place), Some(window)) = (place, window) {
        let mut margin = Margins::default();
        if top {
            margin.top = place.margin;
        } else {
            margin.bottom = place.margin;
        }
        rt.place_layer(window, place.exclusive, margin);
    }
    let Some(again) = again else {
        return;
    };
    let s = Rc::clone(st);
    let armed = rt.add_timer(again, move |rt| {
        // This source ends by itself.
        s.borrow_mut().hide_timer = None;
        hide_or_show(rt, &s);
        Repeat::Stop
    });
    match armed {
        Ok(id) => st.borrow_mut().hide_timer = Some(id),
        Err(e) => tracing::warn!(error = %e, "the bar stays where it is"),
    }
}

/// How long the compositor gets to sort its screens.
const SETTLE: std::time::Duration = std::time::Duration::from_millis(250);

/// The screen with the bar is gone, or another one is the main screen now:
/// the bar comes back where it belongs.
fn reopen(rt: &mut Runtime, st: &Shared) {
    let s = Rc::clone(st);
    let armed = rt.add_timer(SETTLE, move |rt| {
        with(rt, &s, |p, h| {
            if h.is_shown(SurfaceId::Panel) {
                return;
            }
            p.dismiss_all(h);
            p.show(h);
        });
        if s.borrow().windows.window(SurfaceId::Panel).is_some() {
            Repeat::Stop
        } else {
            // No screen at all right now.
            Repeat::After(SETTLE)
        }
    });
    if let Err(e) = armed {
        tracing::error!(error = %e, "the bar does not come back");
    }
}

fn arm_clock(rt: &mut Runtime, st: &Shared, deadline: Option<Instant>) {
    let Some(deadline) = deadline else {
        return;
    };
    if st.borrow().clock.is_some_and(|(d, _)| d == deadline) {
        return;
    }
    if let Some((_, old)) = st.borrow_mut().clock.take() {
        rt.remove_source(old);
    }
    let s = Rc::clone(st);
    let after = deadline.saturating_duration_since(Instant::now());
    match rt.add_timer(after, move |rt| {
        s.borrow_mut().clock = None;
        with(rt, &s, |p, h| p.tick(h, Instant::now()));
        Repeat::Stop
    }) {
        Ok(id) => st.borrow_mut().clock = Some((deadline, id)),
        Err(e) => tracing::warn!(error = %e, "no clock timer"),
    }
}

fn setup(rt: &mut Runtime, start: Startup) -> Result<(), wayland::Error> {
    let config = Config {
        notifications: None,
        ..Config::default()
    };
    let (system, events) =
        System::start(config).map_err(|e| wayland::Error::EventLoop(e.to_string()))?;
    let system = Rc::new(system);
    orbit_look::follow(rt, shine_through)?;
    rt.stay_without_windows();
    let bridge = BridgeWriter::default();
    let terminal = orbit_xdg::launch::default_terminal(&start.env);
    let backend = LiveBackend::new(
        Rc::clone(&system),
        bridge.clone(),
        start.env.clone(),
        terminal,
    );
    let cast = backend.cast_listener();
    let found = backend.found_listener();
    let updates = backend.updates_listener();
    let mut panel = start.panel(Box::new(backend), &start.base);
    panel.set_user_source(Box::new(orbit_shell::user::current_user));
    let store = Store::from_base(&start.base);
    let st: Shared = Rc::new(RefCell::new(State {
        panel,
        windows: Windows::default(),
        index: start.index,
        clock: None,
        hiding: Hiding::default(),
        hide_timer: None,
    }));
    let sys = Rc::clone(&system);
    with(rt, &st, |p, h| {
        p.show(h);
        p.set_system(
            h,
            {
                let mut power = sys.power().state();
                local_charge(&mut power);
                power
            },
            sys.network().state(),
            sys.audio().state(),
            sys.bluetooth().state(),
            sys.backlight().state(),
            sys.tray().state(),
        );
        if let Some(state) = live::compositor_state() {
            p.set_compositor_state(h, state);
        }
    });
    let s = Rc::clone(&st);
    rt.add_fd(events, move |rt, events| {
        let list = events.drain();
        with(rt, &s, |p, h| {
            for mut e in list {
                if let orbit_system::Event::Power(orbit_system::power::PowerEvent::Changed(p)) =
                    &mut e
                {
                    local_charge(p);
                }
                p.system_event(h, e);
            }
        });
    })?;
    let s = Rc::clone(&st);
    let ipc = rt.channel(move |rt, m: IpcMessage| {
        with(rt, &s, |p, h| match m {
            IpcMessage::Connected(Some(state)) => p.set_compositor_state(h, state),
            IpcMessage::Connected(None) => {}
            IpcMessage::Event(e) => p.compositor_event(h, &e),
        });
    })?;
    live::follow_compositor(move |m| ipc.send(m));
    let s = Rc::clone(&st);
    let notes =
        rt.channel(move |rt, summary| with(rt, &s, |p, h| p.set_notifications(h, summary)))?;
    let s = Rc::clone(&st);
    let casts = rt.channel(move |rt, e| with(rt, &s, |p, h| p.cast_event(h, e)))?;
    cast.set(move |e| casts.send(e));
    let s = Rc::clone(&st);
    let finds = rt.channel(move |rt, f| with(rt, &s, |p, h| p.found(h, f)))?;
    found.set(move |f| finds.send(f));
    let s = Rc::clone(&st);
    let pending = rt.channel(move |rt, u| with(rt, &s, |p, h| p.set_updates(h, u)))?;
    updates.set(move |u| pending.send(u));
    live::follow_notifyd(bridge, move |summary| notes.send(summary));
    match store.watch() {
        Ok(watcher) => {
            let s = Rc::clone(&st);
            let mut proxy = store.load::<DesktopSettings>().value.proxy;
            rt.add_fd(watcher, move |rt, w| {
                if !w.dispatch().is_empty() {
                    let settings = panel_settings(&store);
                    with(rt, &s, |p, h| p.set_settings(h, settings));
                    hide_or_show(rt, &s);
                    let now = store.load::<DesktopSettings>().value.proxy;
                    let new_proxy = (now != proxy).then(|| now.clone());
                    proxy = now;
                    follow_environment(rt, &s, &store, new_proxy);
                }
            })?;
        }
        Err(e) => tracing::warn!(error = %e, "settings are not watched"),
    }
    Ok(())
}

/// Change language and proxy with the settings: the panel, the names of the
/// programs, and what programs started from now on are told.
fn follow_environment(rt: &mut Runtime, st: &Shared, store: &Store, proxy: Option<Proxy>) {
    if !language::apply(store) && proxy.is_none() {
        return;
    }
    let env = language::environment(store);
    let wanted = env.get_str(language::VARIABLE).unwrap_or_default();
    let mut told = vec![(language::VARIABLE.to_owned(), wanted.to_owned())];
    for (name, value) in proxy.iter().flat_map(Proxy::variables) {
        told.push((name.to_owned(), value));
    }
    // Services started over D-Bus take it from there. The bus may take its
    // time, the panel has none.
    let sent = std::thread::Builder::new()
        .name("orbit-environment".into())
        .spawn(move || {
            if let Some(bus) = orbit_session::bus::Bus::connect() {
                bus.export(&told);
            }
        });
    if let Err(e) = sent {
        tracing::warn!(error = %e, "services keep their environment");
    }
    let (visible, all) = {
        let mut state = st.borrow_mut();
        state.index = AppIndex::load(&BaseDirs::from_process(), &env);
        (
            StartModel::entries_of(&state.index),
            state.index.all().to_vec(),
        )
    };
    with(rt, st, |p, h| p.language_changed(h, visible, all, env));
}

fn main() -> ExitCode {
    orbit_cli::standard!();
    live::init_logging();
    orbit_i18n::add_catalog(orbit_shell::CATALOG_EN);
    let start = Startup::load();
    match wayland::run(|rt| setup(rt, start)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!(error = %e, "panel ended");
            ExitCode::FAILURE
        }
    }
}

fn local_charge(power: &mut orbit_system::power::PowerState) {
    if !power.upower.is_available() && power.battery.is_none() {
        if let Some(b) = system_battery(std::path::Path::new("/sys/class/power_supply")) {
            power.on_battery = matches!(
                b.state,
                orbit_system::power::BatteryState::Discharging
                    | orbit_system::power::BatteryState::Unknown
            );
            power.battery = Some(b);
        }
    }
}

fn system_battery(dir: &std::path::Path) -> Option<orbit_system::power::Battery> {
    use orbit_system::power::{Battery, BatteryState};
    std::fs::read_dir(dir).ok()?.flatten().find_map(|e| {
        let read = |k: &str| {
            std::fs::read_to_string(e.path().join(k))
                .unwrap_or_default()
                .trim()
                .to_owned()
        };
        if read("type") != "Battery" || read("scope") == "Device" || read("present") == "0" {
            return None;
        }
        let percentage = read("capacity").parse::<u8>().ok()?;
        if percentage > 100 {
            return None;
        }
        let state = match read("status").as_str() {
            "Charging" => BatteryState::Charging,
            "Discharging" => BatteryState::Discharging,
            "Full" => BatteryState::Full,
            "Not charging" => BatteryState::PendingCharge,
            _ => BatteryState::Unknown,
        };
        Some(Battery {
            percentage: f64::from(percentage),
            state,
            ..Default::default()
        })
    })
}

#[test]
#[allow(clippy::unwrap_used)]
fn charge_before_upower() {
    let dir = tempfile::tempdir().unwrap();
    let b = dir.path().join("BAT1");
    std::fs::create_dir(&b).unwrap();
    for (k, v) in [
        ("type", "Battery"),
        ("scope", "Device"),
        ("capacity", "76\n"),
        ("status", "Charging"),
    ] {
        std::fs::write(b.join(k), v).unwrap();
    }
    assert!(system_battery(dir.path()).is_none());
    std::fs::write(b.join("scope"), "System").unwrap();
    let found = system_battery(dir.path()).unwrap();
    assert_eq!(found.percentage, 76.);
    assert_eq!(found.state, orbit_system::power::BatteryState::Charging);
}
