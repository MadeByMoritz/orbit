// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The controller of `orbit-notifyd`: shows the popups of the
//! notification server from `orbit-system` as a stack of cards in the
//! top right corner and the on-screen display for volume, brightness,
//! keyboard layout and Caps Lock at the bottom centre.

use orbit_i18n::tr;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use orbit_kit::geom::Size;
use orbit_kit::widgets::{Button, ButtonKind};
use orbit_kit::{Action, ActionKind, App, WidgetId};
use orbit_system::notifications::{
    Image, Notification, NotificationEvent, NotificationState, Urgency,
};

use crate::bridge::{HistoryItem, Summary};
use crate::icons::IconResolver;
use crate::model::clock::relative_time;
use crate::model::markup;
use crate::model::osd::{Osd, OsdKind};
use crate::model::stack::Stack;
use crate::surface::{Anchor, Keyboard, SurfaceId, SurfaceSpec, Surfaces};
use crate::ui::common::{IconRef, PANEL_HEIGHT};
use crate::ui::notify::{
    CardView, NotificationCard, OsdView, StackRoot, CARD_GAP, CARD_WIDTH, OSD_SIZE, STACK_MARGIN,
};

/// What the daemon asks of the notification server.
pub trait Server {
    fn invoke(&mut self, id: u32, key: &str);
    fn dismiss(&mut self, id: u32);
    fn hide_popup(&mut self, id: u32);
    fn set_do_not_disturb(&mut self, on: bool);
    fn clear_history(&mut self);
}

/// Records requests instead of sending them, for tests and previews.
#[derive(Debug, Default)]
pub struct ServerLog {
    pub calls: Vec<String>,
}

impl Server for ServerLog {
    fn invoke(&mut self, id: u32, key: &str) {
        self.calls.push(format!("invoke {id} {key}"));
    }
    fn dismiss(&mut self, id: u32) {
        self.calls.push(format!("dismiss {id}"));
    }
    fn hide_popup(&mut self, id: u32) {
        self.calls.push(format!("hide {id}"));
    }
    fn set_do_not_disturb(&mut self, on: bool) {
        self.calls.push(format!("dnd {on}"));
    }
    fn clear_history(&mut self) {
        self.calls.push("clear".into());
    }
}

struct CardIds {
    id: u32,
    widget: WidgetId,
    buttons: Vec<(WidgetId, String)>,
}

pub struct Notifyd {
    server: Box<dyn Server>,
    stack: Stack,
    osd: Osd,
    zoom: f32,
    animations: bool,
    icons: IconResolver,
    state: NotificationState,
    root: Option<WidgetId>,
    cards: Vec<CardIds>,
    osd_view: Option<WidgetId>,
    /// Stack surface height last requested.
    height: f32,
}

fn unix(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

/// Raster image of the `image-data` hint.
fn image_data(img: &orbit_system::notifications::ImageData) -> Option<IconRef> {
    let (w, h) = (
        u32::try_from(img.width).ok()?,
        u32::try_from(img.height).ok()?,
    );
    let channels = usize::try_from(img.channels).ok()?;
    let stride = usize::try_from(img.rowstride).ok()?;
    if img.bits_per_sample != 8 || !(channels == 3 || channels == 4) {
        return None;
    }
    // The sender only claims a size. Room is made for what really came:
    // 100000 x 100000 pixels with three bytes of data asked for 40 GB and
    // ended the service.
    let row = (w as usize).checked_mul(channels)?;
    let needed = (h as usize)
        .checked_sub(1)?
        .checked_mul(stride)?
        .checked_add(row)?;
    if w == 0 || stride < row || needed > img.data.len() {
        return None;
    }
    let mut rgba = Vec::with_capacity(w as usize * h as usize * 4);
    for y in 0..h as usize {
        let row = img
            .data
            .get(y * stride..y * stride + w as usize * channels)?;
        for px in row.chunks_exact(channels) {
            let a = if channels == 4 { px[3] } else { 255 };
            let pm = |v: u8| ((u16::from(v) * u16::from(a) + 127) / 255) as u8;
            rgba.extend_from_slice(&[pm(px[0]), pm(px[1]), pm(px[2]), a]);
        }
    }
    let size = orbit_kit::tiny_skia::IntSize::from_wh(w, h)?;
    let pm = orbit_kit::tiny_skia::Pixmap::from_vec(rgba, size)?;
    Some(IconRef::Raster(std::sync::Arc::new(pm)))
}

impl Notifyd {
    pub fn new(server: Box<dyn Server>, base: &orbit_xdg::BaseDirs, animations: bool) -> Self {
        Self {
            server,
            stack: Stack::new(animations),
            osd: Osd::default(),
            zoom: 1.0,
            animations,
            icons: IconResolver::new(base),
            state: NotificationState::default(),
            root: None,
            cards: Vec::new(),
            osd_view: None,
            height: 0.0,
        }
    }

    pub fn set_panel_height(&mut self, height: u32) {
        let zoom = height as f32 / 36.0;
        if self.zoom != zoom {
            self.zoom = zoom;
            self.height = 0.0;
        }
    }

    pub fn set_animations(&mut self, on: bool) {
        self.animations = on;
        self.stack.set_animate(on);
    }

    pub fn state(&self) -> &NotificationState {
        &self.state
    }

    /// What the panel's bell shows.
    pub fn summary(&self) -> Summary {
        Summary {
            serving: self.state.serving.is_available(),
            do_not_disturb: self.state.do_not_disturb,
            history: self
                .state
                .history
                .iter()
                .map(|n| HistoryItem {
                    id: n.id,
                    app: n.app_name.clone(),
                    icon: n.app_icon.clone(),
                    summary: n.summary.clone(),
                    body: n.body.clone(),
                    received: unix(n.received),
                    critical: n.urgency == Urgency::Critical,
                })
                .collect(),
        }
    }

    pub fn server_mut(&mut self) -> &mut dyn Server {
        self.server.as_mut()
    }

    fn card_view(&mut self, n: &Notification, now: i64) -> CardView {
        let app_icon = if n.app_icon.is_empty() {
            n.desktop_entry.as_deref().map_or_else(
                || IconRef::named("dialog-information"),
                |d| self.icons.resolve(Some(d)),
            )
        } else {
            self.icons.resolve(Some(&n.app_icon))
        };
        let image = match &n.image {
            Some(Image::Data(d)) => image_data(d),
            Some(Image::Path(p)) => {
                let path = orbit_xdg::uri::uri_to_path(p).unwrap_or_else(|| p.into());
                crate::icons::from_file(&path)
            }
            Some(Image::Name(name)) => Some(self.icons.resolve(Some(name))),
            None => None,
        };
        CardView {
            id: n.id,
            app: if n.app_name.is_empty() {
                tr("Benachrichtigung").into()
            } else {
                n.app_name.clone()
            },
            app_icon,
            image,
            summary: n.summary.clone(),
            body: markup::parse(&n.body),
            time: relative_time(unix(n.received), now),
            critical: n.urgency == Urgency::Critical,
        }
    }

    pub fn notification_event(
        &mut self,
        s: &mut dyn Surfaces,
        event: NotificationEvent,
        now: Instant,
    ) -> bool {
        match event {
            NotificationEvent::Changed(state) => {
                let changed = self.stack.sync(&state, now);
                self.state = state;
                if changed {
                    self.rebuild(s, now);
                }
                true
            }
            _ => false,
        }
    }

    fn stack_spec(&self, height: f32) -> SurfaceSpec {
        SurfaceSpec {
            size: Size::new(
                ((CARD_WIDTH + 2.0 * STACK_MARGIN) * self.zoom).ceil(),
                (height * self.zoom).ceil().max(1.0),
            ),
            anchor: Anchor::TopRight { margin: 0.0 },
            keyboard: Keyboard::None,
            overlay: true,
        }
    }

    /// Bring the card widgets in line with the stack model.
    fn rebuild(&mut self, s: &mut dyn Surfaces, now: Instant) {
        if self.stack.is_empty() {
            s.hide(SurfaceId::Notifications);
            self.root = None;
            self.cards.clear();
            self.height = 0.0;
            return;
        }
        let unix_now = unix(SystemTime::now());
        let views: Vec<(CardView, Vec<(String, String)>)> = self
            .stack
            .cards()
            .to_vec()
            .iter()
            .map(|c| {
                let actions = c
                    .notification
                    .actions
                    .iter()
                    .filter(|a| a.key != "default" && !a.label.is_empty())
                    .map(|a| (a.key.clone(), a.label.clone()))
                    .collect();
                (self.card_view(&c.notification, unix_now), actions)
            })
            .collect();
        let screen = s.screen();
        let max_h = (screen.h - 8.0) / self.zoom;
        if !s.is_shown(SurfaceId::Notifications) {
            self.root = None;
            self.cards.clear();
        }
        let spec = self.stack_spec(if self.height > 0.0 {
            self.height
        } else {
            160.0
        });
        let Some(app) = s.show(SurfaceId::Notifications, spec) else {
            return;
        };
        app.set_content_zoom(self.zoom);
        let root = match self.root {
            Some(r) if app.contains(r) => r,
            _ => {
                let r = app.add(StackRoot::new());
                app.set_root(r);
                self.root = Some(r);
                r
            }
        };
        // Remove cards that left, update the rest, add new ones in order.
        let wanted: Vec<u32> = views.iter().map(|(v, _)| v.id).collect();
        self.cards.retain(|c| {
            let keep = wanted.contains(&c.id);
            if !keep {
                app.remove(c.widget);
            }
            keep
        });
        let mut ordered = Vec::new();
        for (view, actions) in views {
            let id = view.id;
            match self.cards.iter().position(|c| c.id == id) {
                Some(i) => {
                    let c = self.cards.remove(i);
                    app.with_widget::<NotificationCard, _>(c.widget, |w, cx| w.set_view(cx, view));
                    ordered.push(c);
                }
                None => {
                    let widget = app.add_child(root, NotificationCard::new(view));
                    let mut buttons = Vec::new();
                    for (key, label) in actions {
                        let b = app.add_child(widget, Button::new(&label).kind(ButtonKind::Normal));
                        buttons.push((b, key));
                    }
                    ordered.push(CardIds {
                        id,
                        widget,
                        buttons,
                    });
                }
            }
        }
        // Children must follow the stack order for the placement.
        let kids: Vec<WidgetId> = ordered.iter().map(|c| c.widget).collect();
        for k in &kids {
            app.append(root, *k);
        }
        self.cards = ordered;
        let heights = self.heights(app);
        let total: f32 = heights.iter().sum::<f32>()
            + CARD_GAP * heights.len().saturating_sub(1) as f32
            + 2.0 * STACK_MARGIN;
        self.height = total.min(max_h);
        let spec = self.stack_spec(self.height);
        if let Some(app) = s.show(SurfaceId::Notifications, spec) {
            self.place(app, now);
        }
    }

    fn heights(&self, app: &mut App) -> Vec<f32> {
        app.render();
        self.cards
            .iter()
            .map(|c| app.rect(c.widget).map_or(80.0, |r| r.h))
            .collect()
    }

    fn place(&mut self, app: &mut App, now: Instant) {
        let heights = self.heights(app);
        let pos = self.stack.positions(&heights, CARD_GAP, now);
        let placement: Vec<(f32, f32)> = self
            .stack
            .cards()
            .iter()
            .zip(pos)
            .map(|(c, y)| (y, c.visibility(now, self.animations).1))
            .collect();
        if let Some(root) = self.root {
            app.with_widget::<StackRoot, _>(root, |w, cx| w.set_placement(cx, placement));
        }
    }

    /// Advance animations and the OSD; returns the next deadline.
    pub fn tick(&mut self, s: &mut dyn Surfaces, now: Instant) -> Option<Instant> {
        let before = self.stack.cards().len();
        self.stack.tick(now);
        if self.height == 0.0 || self.stack.cards().len() != before || self.stack.is_empty() {
            self.rebuild(s, now);
        } else if let Some(app) = s.app(SurfaceId::Notifications) {
            self.place(app, now);
        }
        let osd = self.tick_osd(s, now);
        [self.stack.next_deadline(now), osd]
            .into_iter()
            .flatten()
            .min()
    }

    // --- actions ------------------------------------------------------

    pub fn process(&mut self, s: &mut dyn Surfaces, now: Instant) {
        let Some(app) = s.app(SurfaceId::Notifications) else {
            return;
        };
        let actions = app.take_actions();
        for a in actions {
            self.action(s, a, now);
        }
    }

    pub fn action(&mut self, s: &mut dyn Surfaces, a: Action, now: Instant) {
        if let Some(c) = self.cards.iter().find(|c| c.widget == a.source) {
            let id = c.id;
            match a.kind {
                ActionKind::Selected(h) => {
                    if self.stack.hover(id, h.is_some(), now) {
                        self.tick(s, now);
                    }
                }
                ActionKind::Clicked => {
                    let has_default = self
                        .state
                        .popups
                        .iter()
                        .chain(&self.state.history)
                        .find(|n| n.id == id)
                        .is_some_and(|n| n.actions.iter().any(|x| x.key == "default"));
                    if has_default {
                        self.server.invoke(id, "default");
                    } else {
                        self.server.hide_popup(id);
                    }
                }
                ActionKind::Menu(_) => self.server.dismiss(id),
                _ => {}
            }
            return;
        }
        for c in &self.cards {
            if let Some((_, key)) = c.buttons.iter().find(|(b, _)| *b == a.source) {
                if a.kind == ActionKind::Clicked {
                    let (id, key) = (c.id, key.clone());
                    self.server.invoke(id, &key);
                }
                return;
            }
        }
    }

    // --- on-screen display ----------------------------------------------

    pub fn osd(&self) -> &Osd {
        &self.osd
    }

    pub fn osd_mut(&mut self) -> &mut Osd {
        &mut self.osd
    }

    /// Volume, mute and brightness changes from the system snapshots.
    pub fn system_event(
        &mut self,
        s: &mut dyn Surfaces,
        event: &orbit_system::Event,
        now: Instant,
    ) {
        use orbit_system::Event as E;
        let shown = match event {
            E::Audio(a) => {
                let out = a.output().map(|o| (o.volume, o.muted));
                let mic = a.input().map(|i| i.muted);
                let mut shown = false;
                if let Some((v, m)) = out {
                    shown |= self.osd.volume(v, m, now);
                }
                if let Some(m) = mic {
                    shown |= self.osd.microphone(m, now);
                }
                shown
            }
            E::Backlight(b) => b
                .primary()
                .is_some_and(|d| self.osd.brightness(d.fraction(), now)),
            _ => false,
        };
        if shown {
            self.tick_osd(s, now);
        }
    }

    /// Events of the compositor for the OSD: `caps-lock-on`,
    /// `caps-lock-off` and `keyboard-layout:<name>`.
    pub fn compositor_event(&mut self, s: &mut dyn Surfaces, name: &str, now: Instant) {
        let kind = match name {
            "caps-lock-on" => OsdKind::CapsLock(true),
            "caps-lock-off" => OsdKind::CapsLock(false),
            n => match n.strip_prefix("keyboard-layout:") {
                Some(l) => OsdKind::Layout(l.to_owned()),
                None => return,
            },
        };
        self.osd.show(kind, now);
        self.tick_osd(s, now);
    }

    pub fn show_osd(&mut self, s: &mut dyn Surfaces, kind: OsdKind, now: Instant) {
        self.osd.show(kind, now);
        self.tick_osd(s, now);
    }

    fn tick_osd(&mut self, s: &mut dyn Surfaces, now: Instant) -> Option<Instant> {
        let next = self.osd.tick(now, self.animations);
        let shown = self.osd.current().cloned();
        let opacity = self.osd.opacity(now, self.animations);
        match (shown, opacity) {
            (Some(kind), Some(a)) => {
                let spec = SurfaceSpec {
                    size: Size::new(
                        ((OSD_SIZE.w + 16.0) * self.zoom).ceil(),
                        ((OSD_SIZE.h + 16.0) * self.zoom).ceil(),
                    ),
                    anchor: Anchor::BottomCenter {
                        gap: PANEL_HEIGHT + 64.0,
                    },
                    keyboard: Keyboard::None,
                    overlay: true,
                };
                let app = s.show(SurfaceId::Osd, spec)?;
                app.set_content_zoom(self.zoom);
                let view = match self.osd_view {
                    Some(v) if app.contains(v) => v,
                    _ => {
                        let v = app.add(OsdView::new());
                        app.set_root(v);
                        self.osd_view = Some(v);
                        v
                    }
                };
                app.with_widget::<OsdView, _>(view, |w, cx| {
                    w.set(cx, &kind.icon(), &kind.text(), kind.level(), a);
                });
                next
            }
            _ => {
                if s.is_shown(SurfaceId::Osd) {
                    s.hide(SurfaceId::Osd);
                }
                self.osd_view = None;
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn picture(width: i32, height: i32, rowstride: i32, data: &[u8]) -> Option<IconRef> {
        image_data(&orbit_system::notifications::ImageData {
            width,
            height,
            rowstride,
            has_alpha: true,
            bits_per_sample: 8,
            channels: 4,
            data: data.into(),
        })
    }

    #[test]
    fn a_picture_is_only_as_large_as_its_data() {
        // Two pixels in one row, and the same with padding after the row.
        assert!(picture(2, 1, 8, &[255; 8]).is_some());
        assert!(picture(1, 2, 8, &[255; 12]).is_some());
        // Claimed sizes the data does not cover: no picture, and no room
        // made for one. The first asked for 40 GB.
        assert!(picture(100_000, 100_000, 400_000, &[1, 2, 3]).is_none());
        assert!(picture(i32::MAX, i32::MAX, i32::MAX, &[0; 16]).is_none());
        assert!(picture(2, 2, 8, &[255; 15]).is_none());
        assert!(picture(2, 1, 4, &[255; 8]).is_none());
        assert!(picture(0, 0, 0, &[]).is_none());
        assert!(picture(-1, -1, -4, &[]).is_none());
    }

    #[test]
    fn cards_and_osd_follow_panel_zoom_on_unscaled_output() {
        let mut d = Notifyd::new(
            Box::<ServerLog>::default(),
            &orbit_xdg::BaseDirs::from_process(),
            false,
        );
        let mut h = crate::headless::Headless::new(Size::new(1920.0, 1080.0), 1.0, false);
        let width = d.stack_spec(120.0).size.w;
        for height in [48, 36, 54] {
            d.set_panel_height(height);
            let z = height as f32 / 36.0;
            let size = d.stack_spec(120.0).size;
            assert_eq!(size.w, (width * z).ceil());
            assert_eq!(size.h, (120.0 * z).ceil());
            d.show_osd(
                &mut h,
                OsdKind::Volume {
                    level: 0.6,
                    muted: false,
                },
                Instant::now(),
            );
            h.render_all();
            assert_eq!(h.app(SurfaceId::Osd).map(|a| a.scale()), Some(z));
        }
    }
}
