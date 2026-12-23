// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Inactivity: locking and blanking after the times of `[idle]` in
//! `desktop.toml`, the lock program, screen power and logind.
//!
//! There is no periodic timer. One timer waits for the next deadline (lock
//! or screen off) computed from the last input; when it fires, the deadline
//! is recomputed from the newest input and the timer either acts or waits
//! for the rest. After the last deadline no timer is left, input re-arms
//! it. Idle inhibitors (video players, presentations) hold the deadlines
//! back while one of their surfaces is shown.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use orbit_ipc::Event;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource;
use smithay::wayland::idle_inhibit::IdleInhibitHandler;
use smithay::wayland::idle_notify::{IdleNotifierHandler, IdleNotifierState};
use tracing::{info, warn};

use crate::lock::Phase;
use crate::state::Comp;

/// What a deadline does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleAction {
    Lock,
    ScreenOff,
    Suspend,
}

/// The idle times in effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeouts {
    pub lock: Option<Duration>,
    pub screen_off: Option<Duration>,
    pub suspend: Option<Duration>,
}

impl Timeouts {
    /// From `[idle]` minutes (0 = never) and the length of one minute.
    pub fn from_minutes(lock: u32, screen_off: u32, suspend: u32, minute: Duration) -> Self {
        let d = |m: u32| (m > 0).then(|| minute * m);
        Self {
            lock: d(lock),
            screen_off: d(screen_off),
            suspend: d(suspend),
        }
    }
}

/// What has already happened since the last input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Done {
    pub locked: bool,
    pub screen_off: bool,
    pub suspended: bool,
}

/// The next thing to do: either act now or wait until an instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    Act(IdleAction),
    Wait(Instant),
    Nothing,
}

/// Decide what the idle timer does at `now`.
pub fn next(now: Instant, last_input: Instant, timeouts: Timeouts, done: Done) -> Next {
    let mut pending: Vec<(Instant, IdleAction)> = Vec::new();
    if let (Some(t), false) = (timeouts.lock, done.locked) {
        pending.push((last_input + t, IdleAction::Lock));
    }
    if let (Some(t), false) = (timeouts.screen_off, done.screen_off) {
        pending.push((last_input + t, IdleAction::ScreenOff));
    }
    if let (Some(t), false) = (timeouts.suspend, done.suspended) {
        pending.push((last_input + t, IdleAction::Suspend));
    }
    // Lock before blanking before sleeping when they are due at once.
    pending.sort_by_key(|(at, action)| (*at, *action as u8));
    match pending.first() {
        Some((at, action)) if *at <= now => Next::Act(*action),
        Some((at, _)) => Next::Wait(*at),
        None => Next::Nothing,
    }
}

/// Find a program in `PATH` the way `execvp` would.
pub fn find_program(program: &str, path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let executable = |p: &Path| {
        p.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if program.contains('/') {
        let p = PathBuf::from(program);
        return executable(&p).then_some(p);
    }
    std::env::split_paths(path?)
        .map(|dir| dir.join(program))
        .find(|p| executable(p))
}

/// Idle bookkeeping of the compositor.
pub struct Idle {
    pub last_input: Instant,
    pub done: Done,
    /// Length of one idle "minute"; shorter only in tests.
    pub minute: Duration,
    timer: Option<smithay::reexports::calloop::RegistrationToken>,
    /// Surfaces with an idle inhibitor.
    inhibitors: Vec<WlSurface>,
    /// Screens are off (idle or `screen-off`).
    pub screen_off: bool,
    /// A logind sleep delay is held until the screen is locked.
    pub sleep_pending: bool,
}

impl Idle {
    pub fn new(minute: Duration) -> Self {
        Self {
            last_input: Instant::now(),
            done: Done::default(),
            minute,
            timer: None,
            inhibitors: Vec::new(),
            screen_off: false,
            sleep_pending: false,
        }
    }
}

impl Comp {
    fn idle_timeouts(&self) -> Timeouts {
        let idle = &self.settings.desktop.idle;
        let on_battery = self.logind.as_ref().is_some_and(|l| l.on_battery());
        let suspend = if on_battery {
            idle.suspend_on_battery_after_minutes
        } else {
            idle.suspend_plugged_in_after_minutes
        };
        Timeouts::from_minutes(
            idle.lock_after_minutes,
            idle.screen_off_after_minutes,
            // The login screen has no settings of its own for this.
            if self.greeter { 0 } else { suspend },
            self.idle.minute,
        )
    }

    /// A visible surface holds an idle inhibitor, or a program that shows
    /// the screen elsewhere asked to keep it on.
    pub fn idle_inhibited(&self) -> bool {
        self.ipc.keeps_awake()
            || self.idle.inhibitors.iter().any(|s| {
                s.is_alive()
                    && self
                        .space
                        .outputs()
                        .any(|o| self.surface_visible_on(s, &o.name()))
            })
    }

    /// Input happened: restart the idle times and wake the screens.
    pub fn activity(&mut self) {
        self.idle.last_input = Instant::now();
        self.idle.done = Done::default();
        if self.idle.screen_off {
            self.set_screen_power(true);
        }
        let seat = self.seat.clone();
        self.idle_notifier_state.notify_activity(&seat);
        if self.idle.timer.is_none() {
            self.arm_idle_timer();
        }
    }

    /// (Re)start the idle timer for the next deadline.
    pub fn arm_idle_timer(&mut self) {
        if let Some(token) = self.idle.timer.take() {
            self.lh.remove(token);
        }
        let Next::Wait(at) = next(
            Instant::now(),
            self.idle.last_input,
            self.idle_timeouts(),
            self.idle.done,
        ) else {
            // Due now (settings were shortened) or nothing to wait for.
            self.idle_tick();
            return;
        };
        let inserted = self
            .lh
            .insert_source(Timer::from_deadline(at), |_, _, comp| {
                comp.idle.timer = None;
                comp.idle_tick();
                TimeoutAction::Drop
            });
        match inserted {
            Ok(token) => self.idle.timer = Some(token),
            Err(e) => warn!("idle timer: {e}"),
        }
    }

    fn idle_tick(&mut self) {
        loop {
            let now = Instant::now();
            if self.idle_inhibited() {
                // Count the inhibited time as activity.
                self.idle.last_input = now;
            }
            match next(
                now,
                self.idle.last_input,
                self.idle_timeouts(),
                self.idle.done,
            ) {
                Next::Act(IdleAction::Lock) => {
                    self.idle.done.locked = true;
                    if !self.lock.is_locked() {
                        info!("idle: locking");
                        self.start_lock_program();
                    }
                }
                Next::Act(IdleAction::ScreenOff) => {
                    self.idle.done.screen_off = true;
                    info!("idle: screens off");
                    self.set_screen_power(false);
                }
                Next::Act(IdleAction::Suspend) => {
                    self.idle.done.suspended = true;
                    info!("idle: suspending");
                    if let Some(logind) = &self.logind {
                        logind.suspend();
                    }
                }
                Next::Wait(_) => {
                    if self.idle.timer.is_none() {
                        self.arm_idle_timer();
                    }
                    return;
                }
                Next::Nothing => return,
            }
        }
    }

    /// Turn all screens on or off.
    pub fn set_screen_power(&mut self, on: bool) {
        if self.idle.screen_off == !on {
            return;
        }
        self.idle.screen_off = !on;
        crate::backend::set_screen_power(self, on);
        self.ipc_broadcast(Event::ScreenPower { on });
        if on {
            crate::backend::queue_redraw_all(self);
        }
    }

    /// Start the lock program from `[lock] command`. Fails loudly when it
    /// is missing; the session is never shown as locked without it.
    pub fn start_lock_program(&mut self) {
        if self.greeter {
            return;
        }
        match self.lock.phase {
            Phase::Unlocked => {}
            // Locked without a lock program: bring it back, but leave the
            // one started a moment ago the time to come up.
            Phase::Abandoned => {
                let now = Instant::now();
                if !self.lock.restart.due(now) {
                    return;
                }
                self.lock.restart.started(now);
                info!("starting the lock program again");
            }
            Phase::Locking | Phase::Locked => return,
        }
        let command = self.config.lock.command.clone();
        let Some(program) = command.first() else {
            self.lock_failed("no lock program configured ([lock] command is empty)".into());
            return;
        };
        if find_program(program, std::env::var_os("PATH").as_deref()).is_none() {
            self.lock_failed(format!(
                "lock program '{program}' is not installed; the session is NOT locked"
            ));
            return;
        }
        if let Err(e) = self.spawn(&command) {
            self.lock_failed(format!("cannot start '{program}': {e}"));
        }
    }

    fn lock_failed(&mut self, reason: String) {
        warn!("{reason}");
        self.ipc_broadcast(Event::LockFailed { reason });
        // A sleep that waits for the lock must not be held up any longer.
        self.release_sleep_delay();
    }

    /// Hooks of the lock module.
    pub fn on_locked(&mut self) {
        self.idle.done.locked = true;
        self.release_sleep_delay();
    }

    pub fn on_unlocked(&mut self) {
        self.activity();
    }

    /// Settings in `[idle]` changed.
    pub fn idle_settings_changed(&mut self) {
        self.arm_idle_timer();
    }

    pub fn release_sleep_delay(&mut self) {
        if self.idle.sleep_pending {
            self.idle.sleep_pending = false;
            crate::logind::release_sleep_delay(self);
        }
    }
}

impl Comp {
    /// Whether `surface` (or the window or layer it belongs to) is shown on
    /// `output` right now.
    fn surface_visible_on(&self, surface: &WlSurface, output: &str) -> bool {
        let mut root = surface.clone();
        while let Some(parent) = smithay::wayland::compositor::get_parent(&root) {
            root = parent;
        }
        if let Some(id) = self.window_for_surface(&root) {
            return self
                .visible_placements(output)
                .iter()
                .any(|(w, _)| *w == id);
        }
        self.output_by_name(output).is_some_and(|o| {
            smithay::desktop::layer_map_for_output(&o)
                .layer_for_surface(&root, smithay::desktop::WindowSurfaceType::ALL)
                .is_some()
        })
    }
}

impl IdleNotifierHandler for Comp {
    fn idle_notifier_state(&mut self) -> &mut IdleNotifierState<Self> {
        &mut self.idle_notifier_state
    }
}

impl IdleInhibitHandler for Comp {
    fn inhibit(&mut self, surface: WlSurface) {
        self.idle.inhibitors.retain(|s| s.is_alive());
        self.idle.inhibitors.push(surface);
        let inhibited = self.idle_inhibited();
        self.idle_notifier_state.set_is_inhibited(inhibited);
    }

    fn uninhibit(&mut self, surface: WlSurface) {
        self.idle
            .inhibitors
            .retain(|s| s.is_alive() && *s != surface);
        let inhibited = self.idle_inhibited();
        self.idle_notifier_state.set_is_inhibited(inhibited);
        // The inhibited time counts as activity, without waking the screen.
        self.idle.last_input = Instant::now();
        self.arm_idle_timer();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Duration = Duration::from_secs(60);

    #[test]
    fn waits_for_the_first_deadline_then_acts_in_order() {
        let t0 = Instant::now();
        let both = Timeouts::from_minutes(5, 10, 0, MIN);
        assert_eq!(
            next(t0, t0, both, Done::default()),
            Next::Wait(t0 + MIN * 5)
        );
        let later = t0 + MIN * 11;
        assert_eq!(
            next(later, t0, both, Done::default()),
            Next::Act(IdleAction::Lock)
        );
        let locked = Done {
            locked: true,
            ..Done::default()
        };
        assert_eq!(
            next(later, t0, both, locked),
            Next::Act(IdleAction::ScreenOff)
        );
        let all = Done {
            locked: true,
            screen_off: true,
            suspended: false,
        };
        assert_eq!(next(later, t0, both, all), Next::Nothing);
    }

    #[test]
    fn sleep_comes_last_and_once() {
        let t0 = Instant::now();
        let all = Timeouts::from_minutes(5, 5, 5, MIN);
        let mut done = Done::default();
        let late = t0 + MIN * 6;
        assert_eq!(next(late, t0, all, done), Next::Act(IdleAction::Lock));
        done.locked = true;
        assert_eq!(next(late, t0, all, done), Next::Act(IdleAction::ScreenOff));
        done.screen_off = true;
        assert_eq!(next(late, t0, all, done), Next::Act(IdleAction::Suspend));
        done.suspended = true;
        assert_eq!(next(late, t0, all, done), Next::Nothing);
    }

    #[test]
    fn zero_means_never() {
        let t0 = Instant::now();
        let none = Timeouts::from_minutes(0, 0, 0, MIN);
        assert_eq!(
            next(t0 + MIN * 1000, t0, none, Done::default()),
            Next::Nothing
        );
        let off_only = Timeouts::from_minutes(0, 3, 0, MIN);
        assert_eq!(
            next(t0, t0, off_only, Done::default()),
            Next::Wait(t0 + MIN * 3)
        );
    }

    #[test]
    fn same_deadline_locks_first() {
        let t0 = Instant::now();
        let same = Timeouts::from_minutes(4, 4, 0, MIN);
        assert_eq!(
            next(t0 + MIN * 4, t0, same, Done::default()),
            Next::Act(IdleAction::Lock)
        );
    }

    #[test]
    fn programs_are_found_in_path() {
        let path = std::ffi::OsString::from("/nonexistent:/bin:/usr/bin");
        assert!(find_program("sh", Some(&path)).is_some());
        assert!(find_program("orbit-no-such-program", Some(&path)).is_none());
        assert!(find_program("/bin/sh", None).is_some());
        assert!(find_program("/etc/hostname", None).is_none());
        assert!(find_program("sh", None).is_none());
    }
}
