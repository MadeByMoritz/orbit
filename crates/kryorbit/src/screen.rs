// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Each unlocked session gets its own, irrevocable lifetime.
use orbit_ipc::{client::Client, Event, Request, StateData};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
pub type Lease = Arc<AtomicBool>;
pub fn active(lease: &Option<Lease>) -> bool {
    lease.as_ref().is_some_and(|s| s.load(Ordering::Acquire))
}
fn connect() -> Option<(Client, bool)> {
    let path = orbit_ipc::socket_path()?;
    let mut c = Client::connect(&path).ok()?;
    if !c.request(&Request::Subscribe).ok()?.ok {
        return None;
    }
    let reply = Client::connect(&path).ok()?.request(&Request::State).ok()?;
    let state: StateData = serde_json::from_value(reply.data?).ok()?;
    Some((c, !state.locked))
}
pub fn follow(send: impl Fn(Option<Lease>) -> bool + Send + 'static) {
    let _ = std::thread::Builder::new()
        .name("kryorbit-screen".into())
        .spawn(move || loop {
            if let Some((mut c, unlocked)) = connect() {
                let mut lease = Arc::new(AtomicBool::new(unlocked));
                if !send(unlocked.then(|| lease.clone())) {
                    return;
                }
                loop {
                    match c.next_event() {
                        Ok(Event::Unlocked) => {
                            lease.store(false, Ordering::Release);
                            lease = Arc::new(AtomicBool::new(true));
                            if !send(Some(lease.clone())) {
                                return;
                            }
                        }
                        Ok(Event::Locked | Event::LockClientGone) => {
                            lease.store(false, Ordering::Release);
                            if !send(None) {
                                return;
                            }
                        }
                        Ok(_) => {}
                        Err(_) => {
                            lease.store(false, Ordering::Release);
                            if !send(None) {
                                return;
                            }
                            break;
                        }
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_secs(2));
        });
}
