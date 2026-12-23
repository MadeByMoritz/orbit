// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! `orbit-emoji`: the chooser for emoji and special characters, on
//! Super+Period. It lies over the desktop like the list of the clipboard;
//! what is chosen is typed into the window that had the keyboard.

mod ui;

use std::cell::RefCell;
use std::fs::File;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::Duration;

use orbit_emoji::state::{self, State};
use orbit_ipc::client::Client;
use orbit_ipc::Request;
use orbit_kit::geom::Size;
use orbit_kit::wayland::{
    self, Edges, KeyboardMode, Layer, Repeat, Runtime, WindowDesc, WindowKind,
};
use orbit_kit::ActionKind;
use orbit_settings::{language, Store as Settings};
use orbit_shell::live;
use orbit_shell::ui::common::shine_through;
use orbit_xdg::BaseDirs;
use ui::{Picker, Wish};

/// The window under the chooser has the keyboard again by then.
const BACK: Duration = Duration::from_millis(120);
/// What was copied is with the keeper of the clipboard by then.
const KEPT: Duration = Duration::from_millis(600);
/// Characters the compositor types at once.
const AT_ONCE: usize = 64;

/// Types `text` into the window in front.
fn type_text(text: &str) -> Result<(), String> {
    let path = orbit_ipc::socket_path().ok_or("no compositor")?;
    let mut client = Client::connect(&path).map_err(|e| e.to_string())?;
    let chars: Vec<char> = text.chars().collect();
    for part in chars.chunks(AT_ONCE) {
        let answer = client
            .request(&Request::Type {
                text: part.iter().collect(),
            })
            .map_err(|e| e.to_string())?;
        if let Some(error) = answer.error {
            return Err(error);
        }
    }
    Ok(())
}

/// Call `then` once after `after`.
fn later(rt: &mut Runtime, after: Duration, then: impl FnOnce(&mut Runtime) + 'static) {
    let mut then = Some(then);
    let timer = rt.add_timer(after, move |rt| {
        if let Some(then) = then.take() {
            then(rt);
        }
        Repeat::Stop
    });
    if let Err(e) = timer {
        tracing::warn!("no timer: {e}");
        rt.quit();
    }
}

fn setup(rt: &mut Runtime) -> Result<(), wayland::Error> {
    orbit_look::follow(rt, shine_through)?;
    language::apply(&Settings::from_env());
    let path = state::path(&BaseDirs::from_process());
    let state = Rc::new(RefCell::new(State::load(&path)));
    let all = Edges {
        top: true,
        bottom: true,
        left: true,
        right: true,
    };
    let mut desc = WindowDesc::layer("orbit-emoji", Size::new(0.0, 0.0), Layer::Overlay, all);
    if let WindowKind::Layer(l) = &mut desc.kind {
        l.exclusive_zone = -1;
        l.keyboard = KeyboardMode::Exclusive;
    }
    let mut picker = None;
    let first = state.borrow().clone();
    let window = rt.open_window(desc, |ui| {
        let id = ui.add(Picker::new(&first));
        ui.set_root(id);
        ui.set_focus(Some(id));
        picker = Some(id);
    })?;
    let Some(picker) = picker else {
        return Err(wayland::Error::EventLoop("no chooser".into()));
    };
    rt.on_action(window, move |rt, action| {
        let ActionKind::Menu(command) = &action.kind else {
            return;
        };
        let Some(wish) = Wish::of(command) else {
            return;
        };
        let taken = rt
            .ui(window)
            .and_then(|ui| ui.with_widget::<Picker, _>(picker, |p, _| p.taken()));
        let Some(taken) = taken else {
            return rt.quit();
        };
        {
            let mut state = state.borrow_mut();
            state.tone = taken.tone;
            if wish != Wish::Leave {
                state.took(taken.signs.iter().copied());
            }
            if let Err(e) = state.save(&path) {
                tracing::warn!("{}: {e}", path.display());
            }
        }
        match wish {
            Wish::Leave => rt.quit(),
            Wish::Take => {
                rt.close_window(window);
                later(rt, BACK, move |rt| {
                    if let Err(e) = type_text(&taken.text) {
                        tracing::warn!("not typed: {e}");
                    }
                    rt.quit();
                });
            }
            // The clipboard was filled by the chooser; its keeper fetches
            // the text while this program still lives.
            Wish::Copy => later(rt, BACK, move |rt| {
                rt.close_window(window);
                later(rt, KEPT, |rt| rt.quit());
            }),
        }
    });
    rt.stay_without_windows();
    Ok(())
}

/// The chooser is open once: a second start while it shows does nothing.
fn alone() -> Option<File> {
    let dir = BaseDirs::from_process().runtime_dir?;
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("orbit-emoji.lock"))
        .ok()?;
    file.try_lock().ok()?;
    Some(file)
}

fn main() -> ExitCode {
    orbit_cli::standard!();
    live::init_logging();
    orbit_i18n::add_catalog(orbit_emoji::CATALOG_EN);
    let Some(_lock) = alone() else {
        return ExitCode::SUCCESS;
    };
    match wayland::run(setup) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("ended: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_text_is_translated() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        orbit_i18n::check::assert_complete(&src, orbit_emoji::CATALOG_EN);
    }
}
