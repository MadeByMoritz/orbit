// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The pages, one per category, and what they share.
//!
//! A page builds its widgets into the content area, remembers the ids it
//! needs and answers the actions of those widgets. Values that change
//! behind its back (system events, finished jobs) arrive through
//! [`Page::refresh`] and [`Page::done`]; pages whose structure stays the same
//! update their widgets in place, the others ask for a rebuild.

mod about;
mod accessibility;
mod appearance;
mod bluetooth;
mod colour;
mod datetime;
mod defaults;
mod display;
mod dns;
mod fingers;
mod keyboard;
mod mouse;
mod net_more;
mod network;
mod notifications;
mod panel;
mod power;
mod printers;
mod privacy;
mod proxy;
mod search;
mod security;
mod sharing;
mod sound;
mod startup;
mod storage;
mod updates;
pub mod users;
pub mod wifi_login;
mod zenit;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use image::RgbaImage;
use orbit_kit::geom::Size;
use orbit_kit::tiny_skia::{IntSize, Pixmap};
use orbit_kit::widgets::{ComboBox, Label, ListView, Slider, Switch, VecModel, VecRow};
use orbit_kit::{Action, App, WidgetId};
use orbit_settings::{DesktopSettings, SettingsFile};

use crate::backend::{Backend, Done, Job};
use crate::catalog::Category;
use crate::ui::form::Builder;

/// What handling something asks of the window.
#[derive(Debug, Default)]
pub struct Effects {
    pub jobs: Vec<Job>,
    /// A short note for the status bar.
    pub message: Option<String>,
    /// `desktop.toml` changed in a way that alters this window's theme.
    pub theme: bool,
    /// Build the page again.
    pub rebuild: bool,
    /// The system state of the page changed at once (demo mode); pass it
    /// on through [`Page::refresh`].
    pub refresh: bool,
}

/// Decoded previews by file, shared by all pages so switching pages does
/// not decode again. `None` marks pictures that are on their way or failed.
#[derive(Debug, Default)]
pub struct Pictures {
    map: HashMap<PathBuf, Option<Arc<Pixmap>>>,
}

impl Pictures {
    pub fn get(&self, path: &Path) -> Option<Arc<Pixmap>> {
        self.map.get(path).cloned().flatten()
    }

    /// The paths not asked for yet; they count as asked for from now on.
    pub fn missing(&mut self, paths: &[PathBuf]) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for p in paths {
            if !self.map.contains_key(p) {
                self.map.insert(p.clone(), None);
                out.push(p.clone());
            }
        }
        out
    }

    pub fn insert(&mut self, path: PathBuf, picture: Option<Arc<Pixmap>>) {
        self.map.insert(path, picture);
    }
}

pub struct Ctx<'a> {
    pub backend: &'a mut Backend,
    pub pictures: &'a mut Pictures,
    pub out: Effects,
}

impl<'a> Ctx<'a> {
    pub fn new(backend: &'a mut Backend, pictures: &'a mut Pictures) -> Self {
        Self {
            backend,
            pictures,
            out: Effects::default(),
        }
    }

    pub fn load<F: SettingsFile + 'static>(&self) -> F {
        self.backend.files.load()
    }

    /// Change and save a settings file; failures end up in the status bar.
    pub fn save<F: SettingsFile + 'static>(&mut self, change: impl FnOnce(&mut F)) -> Option<F> {
        match self.backend.files.update(change) {
            Ok(v) => Some(v),
            Err(e) => {
                self.out.message = Some(orbit_i18n::tr!("Nicht gespeichert: {fehler}", fehler = e));
                None
            }
        }
    }

    /// Like [`Ctx::save`] for `desktop.toml`, whose appearance also styles
    /// this window.
    pub fn save_desktop(&mut self, change: impl FnOnce(&mut DesktopSettings)) {
        if self.save(change).is_some() {
            self.out.theme = true;
        }
    }

    /// Note the outcome of a backend command.
    pub fn changed(&mut self, now: Option<Category>) {
        if now.is_some() {
            self.out.refresh = true;
        }
    }

    pub fn note(&mut self, message: impl Into<String>) {
        self.out.message = Some(message.into());
    }

    pub fn fail(&mut self, result: Result<(), String>) {
        if let Err(e) = result {
            self.out.message = Some(e);
        }
    }
}

pub trait Page {
    fn build(&mut self, b: &mut Builder<'_>, page: WidgetId, cx: &mut Ctx<'_>);

    /// Whether the action belonged to this page.
    fn reveal(&mut self, _app: &mut App, _key: &str) {}
    fn action(&mut self, app: &mut App, cx: &mut Ctx<'_>, action: &Action) -> bool;

    /// The system state behind the page changed.
    fn refresh(&mut self, _app: &mut App, cx: &mut Ctx<'_>) {
        cx.out.rebuild = true;
    }

    /// A job finished while the page was shown.
    fn done(&mut self, _app: &mut App, _cx: &mut Ctx<'_>, _done: &Done) {}

    /// Whether the page shows something that changes by itself (a clock,
    /// a countdown) and wants [`Page::tick`] right now.
    fn ticks(&self) -> bool {
        false
    }

    /// Once a second while the page is shown and [`Page::ticks`] says so.
    fn tick(&mut self, _app: &mut App, _cx: &mut Ctx<'_>) {}

    /// Another page is about to be shown, or the window closes.
    fn leave(&mut self, _cx: &mut Ctx<'_>) {}
}

pub fn create(category: Category) -> Box<dyn Page> {
    match category {
        Category::Appearance => Box::new(appearance::Appearance::default()),
        Category::Panel => Box::new(panel::Panel::default()),
        Category::Keyboard => Box::new(keyboard::Keyboard::default()),
        Category::Display => Box::new(display::Display::default()),
        Category::Users => Box::new(users::Users::default()),
        Category::Sound => Box::new(sound::Sound::default()),
        Category::Network => Box::new(network::Network::default()),
        Category::Bluetooth => Box::new(bluetooth::Bluetooth::default()),
        Category::Mouse => Box::new(mouse::Mouse::default()),
        Category::Accessibility => Box::new(accessibility::Accessibility::default()),
        Category::DateTime => Box::new(datetime::DateTime::default()),
        Category::Power => Box::new(power::Power::default()),
        Category::Notifications => Box::new(notifications::Notifications::default()),
        Category::Privacy => Box::new(privacy::Privacy::default()),
        Category::Storage => Box::new(storage::Storage::default()),
        Category::DefaultApps => Box::new(defaults::DefaultApps::default()),
        Category::Sharing => Box::new(sharing::Sharing::default()),
        Category::Security => Box::new(security::Security::default()),
        Category::Search => Box::new(search::Search::default()),
        Category::Startup => Box::new(startup::Startup::default()),
        Category::Printers => Box::new(printers::Printers::default()),
        Category::Updates => Box::new(updates::Updates::default()),
        Category::Zenit => Box::new(zenit::Zenit::default()),
        Category::About => Box::new(about::About::default()),
    }
}

/// Premultiplied pixels for painting.
pub fn to_pixmap(img: &RgbaImage) -> Option<Arc<Pixmap>> {
    let size = IntSize::from_wh(img.width(), img.height())?;
    let mut data = img.as_raw().clone();
    for px in data.as_chunks_mut::<4>().0 {
        let a = u16::from(px[3]);
        for c in &mut px[..3] {
            *c = ((u16::from(*c) * a + 127) / 255) as u8;
        }
    }
    Pixmap::from_vec(data, size).map(Arc::new)
}

/// Straight alpha pixels for encoding.
pub fn to_image(pixmap: &Pixmap) -> Option<RgbaImage> {
    let data = pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    RgbaImage::from_raw(pixmap.width(), pixmap.height(), data)
}

pub fn set_text(app: &mut App, id: WidgetId, text: &str) {
    app.with_widget::<Label, _>(id, |w, cx| {
        if w.text() != text {
            w.set_text(cx, text);
        }
    });
}

pub fn set_on(app: &mut App, id: WidgetId, on: bool) {
    app.with_widget::<Switch, _>(id, |w, cx| {
        if w.is_on() != on {
            w.set_on(cx, on);
        }
    });
}

pub fn set_value(app: &mut App, id: WidgetId, value: f64) {
    app.with_widget::<Slider, _>(id, |w, cx| {
        if (w.value() - value).abs() > f64::EPSILON {
            w.set_value(cx, value);
        }
    });
}

pub fn set_choice(app: &mut App, id: WidgetId, index: Option<usize>) {
    app.with_widget::<ComboBox, _>(id, |w, cx| {
        if w.selection() != index {
            w.set_selected(cx, index);
        }
    });
}

/// New rows for a list built on a [`VecModel`]; the selection stays.
pub fn set_rows(app: &mut App, id: WidgetId, rows: Vec<VecRow>) {
    app.with_widget::<ListView, _>(id, |w, cx| {
        if let Some(m) = w.model_mut::<VecModel>() {
            if m.rows() == rows.as_slice() {
                return;
            }
            *m.rows_mut() = rows;
        }
        w.refresh(cx);
    });
}

pub fn list_current(app: &App, id: WidgetId) -> Option<usize> {
    app.widget::<ListView>(id).and_then(ListView::current)
}

pub fn select_row(app: &mut App, id: WidgetId, row: Option<usize>) {
    app.with_widget::<ListView, _>(id, |w, cx| {
        if w.current() != row {
            w.select(cx, row);
        }
    });
}

pub fn set_disabled(app: &mut App, id: WidgetId, disabled: bool) {
    if app.props(id).is_some_and(|p| p.disabled != disabled) {
        app.update_props(id, |p| p.disabled = disabled);
    }
}

pub fn set_hidden(app: &mut App, id: WidgetId, hidden: bool) {
    if app.props(id).is_some_and(|p| p.hidden != hidden) {
        app.update_props(id, |p| p.hidden = hidden);
    }
}

/// Fixes the height of a list to `rows` rows (plus a header).
pub fn list_height(app: &mut App, id: WidgetId, rows: usize, header: bool) {
    let row = app.theme().metrics.row_height;
    let h = row * (rows + usize::from(header)) as f32 + 2.0;
    app.update_props(id, |p| {
        p.min.h = h;
        p.max.h = h;
    });
}

/// `text` cut to `max` characters with an ellipsis, for names in the label
/// column.
pub fn ellipsize(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.truncate(out.trim_end().len());
    out.push('…');
    out
}

/// Gives a control a minimum width.
pub fn min_width(app: &mut App, id: WidgetId, w: f32) {
    app.update_props(id, |p| p.min = Size::new(w, p.min.h));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_are_asked_for_once() {
        let mut p = Pictures::default();
        let a = PathBuf::from("/a.jpg");
        assert_eq!(p.missing(&[a.clone(), a.clone()]), vec![a.clone()]);
        assert!(p.missing(std::slice::from_ref(&a)).is_empty());
        assert!(p.get(&a).is_none());
    }

    #[test]
    fn long_names_are_cut() {
        assert_eq!(ellipsize("Musik", 8), "Musik");
        assert_eq!(ellipsize("Musikspieler Pro", 8), "Musiksp…");
        assert_eq!(ellipsize("Ab cdef", 4), "Ab…");
    }

    #[test]
    fn pixels_survive_premultiplying() {
        let mut img = RgbaImage::new(2, 1);
        img.put_pixel(0, 0, image::Rgba([255, 61, 129, 255]));
        img.put_pixel(1, 0, image::Rgba([200, 100, 50, 128]));
        let pm = to_pixmap(&img).unwrap_or_else(|| panic!("pixmap"));
        let back = to_image(&pm).unwrap_or_else(|| panic!("image"));
        assert_eq!(back.get_pixel(0, 0).0, [255, 61, 129, 255]);
        let p = back.get_pixel(1, 0).0;
        assert_eq!(p[3], 128);
        assert!((i32::from(p[0]) - 200).abs() <= 2);
    }
}
