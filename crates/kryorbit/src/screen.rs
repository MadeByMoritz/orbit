// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Follows the screen lock of the compositor.
use orbit_ipc::{client::Client, Event, Request, StateData};
use std::time::Duration;

fn connect() -> Option<(Client, bool)> {
    let path = orbit_ipc::socket_path()?;
    let mut c = Client::connect(&path).ok()?;
    if !c.request(&Request::Subscribe).ok()?.ok {
        return None;
    }
    // After subscribing, so no change falls in between.
    let reply = Client::connect(&path).ok()?.request(&Request::State).ok()?;
    let state: StateData = serde_json::from_value(reply.data?).ok()?;
    Some((c, state.locked))
}
/// Calls `locked` whenever the screen locks, or when that can no longer be
/// told. Ends when it returns `false`.
pub fn follow(locked: impl Fn() -> bool + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name("kryorbit-screen".into())
        .spawn(move || loop {
            if let Some((mut c, now)) = connect() {
                if now && !locked() {
                    return;
                }
                loop {
                    let event = c.next_event();
                    let lost = event.is_err();
                    let lock = matches!(event, Ok(Event::Locked | Event::LockClientGone));
                    if (lock || lost) && !locked() {
                        return;
                    }
                    if lost {
                        break;
                    }
                }
            }
            std::thread::sleep(Duration::from_secs(2));
        });
    if let Err(e) = spawned {
        tracing::error!("screen lock not followed: {e}");
    }
}
