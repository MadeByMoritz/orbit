// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The window switcher with keys that go down and up one by one, as on a
//! keyboard: Alt is held, Tab is tapped, and the switcher ends when Alt is
//! let go, whichever of the two keys goes up first.

mod common;

use common::*;
use orbit_ipc::client::Client;
use orbit_ipc::{Event, Request};

/// Key codes of the kernel.
const ALT: u32 = 56;
const TAB: u32 = 15;

fn key(keys: &mut Client, code: u32, pressed: bool) {
    let answer = keys
        .request(&Request::Key { code, pressed })
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(answer.ok, "{:?}", answer.error);
}

#[test]
fn the_switcher_ends_when_alt_is_let_go_whichever_key_goes_up_first() {
    let comp = start("switcher");
    let mut first = open_window(&comp, "first");
    first.draw([10, 10, 10, 255]);
    first.wait_for("focus on the first", |a| a.keyboard_focus);
    let mut second = open_window(&comp, "second");
    second.draw([90, 10, 10, 255]);
    second.wait_for("focus on the second", |a| a.keyboard_focus);
    let events = subscribe(&comp);
    // One connection for all keys: what it holds is let go when it ends.
    let mut keys = Client::connect(&comp.dir.join("comp.sock")).unwrap_or_else(|e| panic!("{e}"));

    for alt_first in [true, false, true] {
        let before = focused(&comp).id;
        key(&mut keys, ALT, true);
        key(&mut keys, TAB, true);
        let Event::Switcher { windows, chosen } = expect_event(
            &events,
            "the switcher opens",
            |e| matches!(e, Event::Switcher { windows, .. } if !windows.is_empty()),
        ) else {
            unreachable!()
        };
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0], before, "the window in use comes first");
        let chosen = chosen.unwrap_or_else(|| panic!("nothing chosen"));
        assert_ne!(chosen, before, "it stands on the window used before");
        // Nothing is shown differently while it is open.
        assert_eq!(focused(&comp).id, before);
        if alt_first {
            key(&mut keys, ALT, false);
        } else {
            key(&mut keys, TAB, false);
            // Tab is up, Alt still held: the switcher stays.
            std::thread::sleep(std::time::Duration::from_millis(100));
            assert!(
                events.try_recv().is_err(),
                "the switcher ended with Alt held"
            );
            key(&mut keys, ALT, false);
        }
        expect_event(
            &events,
            "the switcher closes",
            |e| matches!(e, Event::Switcher { windows, .. } if windows.is_empty()),
        );
        if alt_first {
            key(&mut keys, TAB, false);
        }
        assert_eq!(focused(&comp).id, chosen, "alt first: {alt_first}");
        // Whatever else is told about the change of windows is not ours.
        while events.try_recv().is_ok() {}
    }
}
