// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Session lock, idle and screen power, without any input except where the
//! test is about input. Pixels come from the frame last presented, so the
//! test never causes a frame itself.

mod common;

use std::time::Duration;

use common::lock_client::LockClient;
use common::*;
use orbit_ipc::{Event, Request};

const CENTER: (u32, u32) = (SIZE.0 as u32 / 2 + 100, SIZE.1 as u32 / 2 + 60);
const GREEN: [u8; 4] = [0, 200, 0, 255];
const BLUE_BGRA: [u8; 4] = [200, 0, 0, 255];

#[test]
fn locked_screen_shows_only_the_lock_surface() {
    let comp = start("lock");
    let events = subscribe(&comp);
    let mut w = open_window(&comp, "secret");
    w.draw(GREEN);
    wait_pixel(&comp, CENTER.0, CENTER.1, [0, 200, 0], "window before lock");

    let mut lock = LockClient::lock(&comp, BLUE_BGRA);
    lock.wait("locked", |s| s.locked);
    expect_event(&events, "locked", |e| matches!(e, Event::Locked));
    wait_pixel(&comp, CENTER.0, CENTER.1, [0, 0, 200], "lock surface");
    assert!(state(&comp).locked);

    // Keys go to the lock surface, bindings are off.
    lock.wait("keyboard focus on lock", |s| s.keyboard_focus);
    let before = state(&comp).outputs[0].active_desktop;
    let r = ipc(
        &comp,
        &Request::InjectKey {
            combo: "Super+2".into(),
        },
    );
    assert!(r.ok);
    lock.wait("keys at the lock surface", |s| !s.keys.is_empty());
    assert_eq!(state(&comp).outputs[0].active_desktop, before);
    // IPC window actions are refused as well.
    let r = ipc(
        &comp,
        &Request::Action {
            action: "desktop 3".into(),
        },
    );
    assert!(!r.ok);
    // The locked window gets no keys.
    w.sync();
    assert!(w.app.keys.is_empty(), "window got keys while locked");

    // A second lock program is turned away while the first lives.
    let mut second = LockClient::lock(&comp, [0, 0, 200, 255]);
    second.wait("second refused", |s| s.finished);

    lock.unlock();
    expect_event(&events, "unlocked", |e| matches!(e, Event::Unlocked));
    wait_pixel(
        &comp,
        CENTER.0,
        CENTER.1,
        [0, 200, 0],
        "window after unlock",
    );
    assert!(!state(&comp).locked);
}

#[test]
fn crashed_lock_program_keeps_the_screen_locked_and_black() {
    // The compositor starts the lock program again; here that is one that
    // shows nothing, so the screen has to stay black.
    let comp = start_with(
        "lock-crash",
        &[],
        &[(
            "compositor.toml",
            "version = 2\n[lock]\ncommand = [\"true\"]\n",
        )],
    );
    let events = subscribe(&comp);
    let mut w = open_window(&comp, "secret");
    w.draw(GREEN);
    wait_pixel(&comp, CENTER.0, CENTER.1, [0, 200, 0], "window before lock");

    let mut lock = LockClient::lock(&comp, BLUE_BGRA);
    lock.wait("locked", |s| s.locked);
    wait_pixel(&comp, CENTER.0, CENTER.1, [0, 0, 200], "lock surface");
    // The lock program dies: its connection goes away.
    drop(lock);
    expect_event(&events, "lock client gone", |e| {
        matches!(e, Event::LockClientGone)
    });
    wait_pixel(&comp, CENTER.0, CENTER.1, [0, 0, 0], "black after crash");
    assert!(state(&comp).locked);
    key(&comp, "Super+t");
    assert!(!tiling(&comp), "binding ran while locked");
    std::thread::sleep(Duration::from_millis(200));
    assert!(close_to(pixel(&comp, CENTER.0, CENTER.1), [0, 0, 0], 6));

    // A new lock program takes over and unlocks.
    let mut again = LockClient::lock(&comp, [0, 200, 200, 255]);
    again.wait("locked again", |s| s.locked);
    wait_pixel(&comp, CENTER.0, CENTER.1, [200, 200, 0], "new lock surface");
    again.unlock();
    wait_pixel(
        &comp,
        CENTER.0,
        CENTER.1,
        [0, 200, 0],
        "window after unlock",
    );
}

#[test]
fn crashed_lock_program_is_started_again() {
    let comp = start_with(
        "lock-restart",
        &[],
        &[(
            "compositor.toml",
            "version = 2\n[lock]\ncommand = [\"touch\", \"{dir}/lock-started\"]\n",
        )],
    );
    let events = subscribe(&comp);
    let mut lock = LockClient::lock(&comp, BLUE_BGRA);
    lock.wait("locked", |s| s.locked);
    let started = comp.dir.join("lock-started");
    assert!(!started.exists(), "nobody asked for the lock program yet");
    // The lock program dies. Without a new one nobody could ever unlock.
    drop(lock);
    expect_event(&events, "lock client gone", |e| {
        matches!(e, Event::LockClientGone)
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !started.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(started.exists(), "the lock program was not started again");
    assert!(state(&comp).locked, "the crash must not unlock");

    // Input right afterwards does not start one more: the last one gets
    // its time to come up.
    std::fs::remove_file(&started).unwrap_or_else(|e| panic!("{e}"));
    key(&comp, "Shift");
    std::thread::sleep(Duration::from_millis(300));
    assert!(!started.exists(), "a second lock program within the pause");

    // The new lock program takes the lock and gives the session back.
    let mut again = LockClient::lock(&comp, [0, 200, 200, 255]);
    again.wait("locked again", |s| s.locked);
    again.unlock();
    expect_event(&events, "unlocked", |e| matches!(e, Event::Unlocked));
    assert!(!state(&comp).locked);
}

#[test]
fn missing_lock_program_is_reported_not_faked() {
    let comp = start_with(
        "lock-missing",
        &[],
        &[(
            "compositor.toml",
            "version = 2\n[lock]\ncommand = [\"orbit-lock-not-installed\"]\n",
        )],
    );
    let events = subscribe(&comp);
    let mut w = open_window(&comp, "visible");
    w.draw(GREEN);
    wait_pixel(&comp, CENTER.0, CENTER.1, [0, 200, 0], "window");
    key(&comp, "Super+l");
    let e = expect_event(&events, "lock failed", |e| {
        matches!(e, Event::LockFailed { .. })
    });
    let Event::LockFailed { reason } = e else {
        unreachable!()
    };
    assert!(reason.contains("orbit-lock-not-installed"), "{reason}");
    assert!(!state(&comp).locked);
    // Nothing pretends to be locked: the desktop is still there.
    std::thread::sleep(Duration::from_millis(200));
    assert!(close_to(pixel(&comp, CENTER.0, CENTER.1), [0, 200, 0], 6));
}

#[test]
fn idle_runs_the_lock_program_and_blanks_the_screen() {
    let comp = start_with(
        "idle",
        &["--idle-minute-ms", "150"],
        &[
            (
                "compositor.toml",
                "version = 2\n[lock]\ncommand = [\"touch\", \"{dir}/lock-started\"]\n",
            ),
            (
                "config/pinkstaros/desktop.toml",
                "version = 1\n[idle]\nlock_after_minutes = 2\nscreen_off_after_minutes = 4\n",
            ),
        ],
    );
    let events = subscribe(&comp);
    expect_event(&events, "screen off", |e| {
        matches!(e, Event::ScreenPower { on: false })
    });
    assert!(!state(&comp).outputs[0].powered);
    // Locking came first: the lock program was started.
    assert!(
        comp.dir.join("lock-started").exists(),
        "lock program not started"
    );
    key(&comp, "Shift");
    expect_event(&events, "screen on", |e| {
        matches!(e, Event::ScreenPower { on: true })
    });
    assert!(state(&comp).outputs[0].powered);
}

#[test]
fn idle_inhibitor_keeps_the_screen_on() {
    use wayland_protocols::wp::idle_inhibit::zv1::client::zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1;
    let comp = start_with(
        "idle-inhibit",
        &["--idle-minute-ms", "100"],
        &[(
            "config/pinkstaros/desktop.toml",
            "version = 1\n[idle]\nlock_after_minutes = 0\nscreen_off_after_minutes = 3\n",
        )],
    );
    let mut w = open_window(&comp, "video");
    w.draw(GREEN);
    let qh = w.queue.handle();
    let global = w
        .app
        .globals
        .iter()
        .find(|(_, i)| i == "zwp_idle_inhibit_manager_v1")
        .map(|(n, _)| *n)
        .unwrap_or_else(|| panic!("no idle inhibit global"));
    let manager: ZwpIdleInhibitManagerV1 = w.registry.bind(global, 1, &qh, ());
    let _inhibitor = manager.create_inhibitor(&w.surface, &qh, ());
    w.sync();
    std::thread::sleep(Duration::from_millis(800));
    assert!(
        state(&comp).outputs[0].powered,
        "screen went off despite inhibitor"
    );
}

/// On the real device (not part of the normal run):
/// `ORBIT_DEVICE_WAYLAND=$XDG_RUNTIME_DIR/wayland-1 ORBIT_DEVICE_IPC=...
/// cargo test --test lock -- --ignored device` locks the running
/// compositor, takes real screenshots over IPC while locked, after a
/// simulated crash of the lock program and after unlocking.
#[test]
#[ignore]
fn device_lock_crash_and_unlock() {
    use orbit_ipc::client::Client as Ipc;
    let (Some(socket), Some(ipc_path), Some(out)) = (
        std::env::var_os("ORBIT_DEVICE_WAYLAND"),
        std::env::var_os("ORBIT_DEVICE_IPC"),
        std::env::var_os("ORBIT_DEVICE_SHOTS"),
    ) else {
        panic!("set ORBIT_DEVICE_WAYLAND, ORBIT_DEVICE_IPC and ORBIT_DEVICE_SHOTS");
    };
    let out = std::path::PathBuf::from(out);
    let shot = |name: &str| {
        let path = out.join(name);
        let mut c = Ipc::connect(std::path::Path::new(&ipc_path)).unwrap_or_else(|e| panic!("{e}"));
        let r = c
            .request(&Request::Screenshot {
                path: path.to_string_lossy().into_owned(),
                output: None,
                presented: false,
            })
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(r.ok, "{:?}", r.error);
    };
    let socket = std::path::PathBuf::from(socket);
    let mut lock = LockClient::lock_socket(&socket, BLUE_BGRA);
    lock.wait("locked", |s| s.locked);
    std::thread::sleep(Duration::from_millis(300));
    shot("1-locked.png");
    drop(lock);
    std::thread::sleep(Duration::from_millis(500));
    shot("2-crashed.png");
    let mut again = LockClient::lock_socket(&socket, [0, 200, 200, 255]);
    again.wait("locked again", |s| s.locked);
    std::thread::sleep(Duration::from_millis(300));
    shot("3-relocked.png");
    again.unlock();
    std::thread::sleep(Duration::from_millis(500));
    shot("4-unlocked.png");
}
