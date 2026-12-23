// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Screenshots of the window and the screen: file, clipboard and IPC event.

mod common;

use common::*;
use orbit_ipc::Event;

fn png_size(data: &[u8]) -> (u32, u32) {
    let reader = png::Decoder::new(std::io::Cursor::new(data))
        .read_info()
        .unwrap_or_else(|e| panic!("{e}"));
    (reader.info().width, reader.info().height)
}

#[test]
fn window_screenshot_goes_to_file_and_clipboard() {
    let comp = start("shot-window");
    let events = subscribe(&comp);
    let mut w = open_window(&comp, "shot");
    w.draw([0, 0, 200, 255]);
    w.watch_clipboard();
    w.wait_for("focus", |a| a.keyboard_focus);
    let info = focused(&comp);
    key(&comp, "Super+Print");
    let Event::ScreenshotSaved { path } = expect_event(&events, "saved", |e| {
        matches!(e, Event::ScreenshotSaved { .. })
    }) else {
        unreachable!()
    };
    assert!(
        path.contains("Bilder/Bildschirmfotos/Bildschirmfoto_"),
        "{path}"
    );
    let file = std::fs::read(&path).unwrap_or_else(|e| panic!("{e}"));
    // The frame with its decoration, at scale 1.
    assert_eq!(png_size(&file), (info.width as u32, info.height as u32));
    w.wait_for("clipboard offer", |a| {
        a.clipboard
            .as_ref()
            .is_some_and(|(_, t)| t.iter().any(|m| m == "image/png"))
    });
    let clip = w.read_clipboard("image/png");
    assert_eq!(clip, file, "clipboard holds the same PNG");
}

#[test]
fn screen_screenshot_has_the_output_size() {
    let comp = start("shot-screen");
    let events = subscribe(&comp);
    action(&comp, "screenshot");
    let Event::ScreenshotSaved { path } = expect_event(&events, "saved", |e| {
        matches!(e, Event::ScreenshotSaved { .. })
    }) else {
        unreachable!()
    };
    let file = std::fs::read(&path).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(png_size(&file), (SIZE.0 as u32, SIZE.1 as u32));
}

fn pointer(comp: &Compositor, x: f64, y: f64, button: Option<&str>) {
    let r = ipc(
        comp,
        &orbit_ipc::Request::InjectPointer {
            x,
            y,
            button: button.map(str::to_owned),
            scroll: 0,
        },
    );
    assert!(r.ok, "{:?}", r.error);
}

#[test]
fn area_selection_darkens_shows_and_saves_the_area() {
    let comp = start("shot-area");
    let events = subscribe(&comp);
    let before = pixel(&comp, 20, 20);
    key(&comp, "Shift+Print");
    pointer(&comp, 100.0, 100.0, Some("left-down"));
    pointer(&comp, 300.0, 250.0, None);
    // Outside the area the screen is darker, inside it is unchanged.
    std::thread::sleep(std::time::Duration::from_millis(150));
    let outside = pixel(&comp, 20, 20);
    let inside = pixel(&comp, 200, 170);
    assert!(
        outside[0] + 3 < before[0].max(4),
        "{outside:?} vs {before:?}"
    );
    assert!(
        close_to(inside, [before[0], before[1], before[2]], 30),
        "{inside:?}"
    );
    pointer(&comp, 300.0, 250.0, Some("left-up"));
    let Event::ScreenshotSaved { path } = expect_event(&events, "saved", |e| {
        matches!(e, Event::ScreenshotSaved { .. })
    }) else {
        unreachable!()
    };
    let file = std::fs::read(&path).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(png_size(&file), (200, 150));
    // The overlay is gone again.
    std::thread::sleep(std::time::Duration::from_millis(150));
    assert!(close_to(
        pixel(&comp, 20, 20),
        [before[0], before[1], before[2]],
        2
    ));
}

#[test]
fn a_click_without_dragging_takes_no_picture() {
    let comp = start("shot-click");
    let events = subscribe(&comp);
    let shots = comp.dir.join("Bilder/Bildschirmfotos");
    let count = || std::fs::read_dir(&shots).map(|d| d.count()).unwrap_or(0);
    key(&comp, "Shift+Print");
    pointer(&comp, 100.0, 100.0, Some("left-down"));
    pointer(&comp, 100.0, 100.0, Some("left-up"));
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(count(), 0, "a click saved a picture");
    // The selection is still running: now an area is dragged.
    pointer(&comp, 100.0, 100.0, Some("left-down"));
    pointer(&comp, 300.0, 250.0, None);
    pointer(&comp, 300.0, 250.0, Some("left-up"));
    let Event::ScreenshotSaved { path } = expect_event(&events, "saved", |e| {
        matches!(e, Event::ScreenshotSaved { .. })
    }) else {
        unreachable!()
    };
    let file = std::fs::read(&path).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(png_size(&file), (200, 150));
    assert_eq!(count(), 1);
}

#[test]
fn an_area_is_told_without_a_picture_to_those_who_record_it() {
    let comp = start("area-told");
    let events = subscribe(&comp);
    let shots = comp.dir.join("Bilder/Bildschirmfotos");
    action(&comp, "select-area");
    pointer(&comp, 100.0, 100.0, Some("left-down"));
    pointer(&comp, 300.0, 250.0, None);
    pointer(&comp, 300.0, 250.0, Some("left-up"));
    let chosen = expect_event(&events, "area", |e| matches!(e, Event::AreaChosen { .. }));
    assert_eq!(
        chosen,
        Event::AreaChosen {
            output: state(&comp).outputs[0].name.clone(),
            x: 100,
            y: 100,
            width: 200,
            height: 150,
        }
    );
    assert!(!shots.exists(), "choosing an area took a picture");
    // Left with Escape, it is said like a picture that was not taken.
    action(&comp, "select-area");
    key(&comp, "Escape");
    expect_event(&events, "left", |e| matches!(e, Event::ScreenshotCancelled));
}

#[test]
fn escape_cancels_the_area_selection() {
    let comp = start("shot-cancel");
    let before = pixel(&comp, 20, 20);
    key(&comp, "Shift+Print");
    std::thread::sleep(std::time::Duration::from_millis(150));
    assert_ne!(pixel(&comp, 20, 20), before, "no overlay");
    key(&comp, "Escape");
    std::thread::sleep(std::time::Duration::from_millis(150));
    assert_eq!(pixel(&comp, 20, 20), before);
    // Keys and clicks work normally again.
    key(&comp, "Super+2");
    assert_eq!(state(&comp).outputs[0].active_desktop, 2);
    let shots = comp.dir.join("Bilder/Bildschirmfotos");
    assert!(!shots.exists() || std::fs::read_dir(&shots).map(|d| d.count()).unwrap_or(0) == 0);
}

#[test]
fn leaving_the_area_selection_is_reported() {
    let comp = start("shot-leave");
    let events = subscribe(&comp);
    key(&comp, "Shift+Print");
    pointer(&comp, 100.0, 100.0, Some("left-down"));
    pointer(&comp, 300.0, 250.0, None);
    key(&comp, "Escape");
    expect_event(&events, "cancelled", |e| {
        matches!(e, Event::ScreenshotCancelled)
    });
    // The right button leaves it as well.
    key(&comp, "Shift+Print");
    pointer(&comp, 100.0, 100.0, Some("right"));
    expect_event(&events, "cancelled again", |e| {
        matches!(e, Event::ScreenshotCancelled)
    });
}
