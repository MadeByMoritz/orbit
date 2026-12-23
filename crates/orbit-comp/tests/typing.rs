// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Text typed on request (`orbitctl type`, the chooser for emoji), and who
//! has the keyboard after a chooser on a layer is gone.

mod common;

use common::*;
use orbit_ipc::Request;

const INPUT_DE: &str =
    "version = 1\n[keyboard]\nlayouts = [\"de\"]\nrepeat_delay = 600\nrepeat_rate = 25\n";

fn typed(comp: &Compositor, text: &str) -> orbit_ipc::Response {
    ipc(
        comp,
        &Request::Type {
            text: text.to_owned(),
        },
    )
}

#[test]
fn text_is_typed_with_a_layout_of_its_own_and_the_layout_of_the_user_returns() {
    let comp = start_with("type", &[], &[("config/pinkstaros/input.toml", INPUT_DE)]);
    let mut w = open_window(&comp, "typed");
    w.draw([10, 10, 10, 255]);
    w.wait_for("keyboard focus", |a| {
        a.keyboard_focus && !a.keymaps.is_empty()
    });
    let before = w.app.keymaps.len();
    assert!(w.app.keymaps[before - 1].contains("German"));

    let answer = typed(&comp, "a\u{1F600}");
    assert!(answer.ok, "{:?}", answer.error);
    w.wait_for("both layouts and the keys", |a| {
        a.keymaps.len() >= before + 2 && a.keys.len() >= 4
    });
    // The layout for typing has the emoji on a key, the one after it is
    // the layout of the user again.
    let typing = &w.app.keymaps[before];
    assert!(typing.contains("U0001F600"), "{typing}");
    assert!(!typing.contains("German"));
    assert!(w.app.keymaps[before + 1].contains("German"));
    // One key for each character, pressed and released in their order.
    assert_eq!(w.app.keys, [(1, true), (1, false), (2, true), (2, false)]);

    // What is no text to type is refused, and nothing reaches the window.
    for odd in ["", "a\nb", "\u{1b}[2J", &"x".repeat(65)] {
        let answer = typed(&comp, odd);
        assert!(!answer.ok, "{odd:?}");
    }
    w.sync();
    assert_eq!(w.app.keys.len(), 4);
    assert_eq!(w.app.keymaps.len(), before + 2);
}

#[test]
fn the_window_has_the_keyboard_again_after_a_clicked_chooser() {
    let comp = start("chooser");
    let mut w = open_window(&comp, "below");
    w.draw([10, 10, 10, 255]);
    let window = w.surface.clone();
    w.wait_for("keyboard on the window", |a| {
        a.entered.as_ref() == Some(&window)
    });
    let (surface, layer) = w.open_chooser();
    w.wait_for("keyboard on the chooser", |a| {
        a.entered.as_ref() == Some(&surface)
    });
    // A click on it, as on an entry of the clipboard or on an emoji.
    let click = ipc(
        &comp,
        &Request::InjectPointer {
            x: 100.0,
            y: 100.0,
            button: Some("left".into()),
            scroll: 0,
        },
    );
    assert!(click.ok, "{:?}", click.error);
    w.sync();
    // The chooser ends its role; its surface lives on for a moment. The
    // keyboard must not stay with what nobody sees.
    layer.destroy();
    w.wait_for("keyboard on the window again", |a| {
        a.entered.as_ref() == Some(&window)
    });
    let before = w.app.keys.len();
    let answer = typed(&comp, "x");
    assert!(answer.ok, "{:?}", answer.error);
    w.wait_for("the typed key", |a| a.keys.len() >= before + 2);
    drop(surface);
}
