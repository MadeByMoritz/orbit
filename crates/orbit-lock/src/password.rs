// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! A password field that keeps its content only in a [`Secret`].
//!
//! The kit's `TextField` is no place for passwords: its edit buffer keeps
//! undo snapshots, and every keystroke emits the whole text as a `String`
//! in `TextChanged`, copies that can never be wiped. This field appends
//! typed bytes to a `Secret` (which grows without leaving stale copies and
//! is wiped on drop), has no undo, no selection, no clipboard and no input
//! method, and hands its content over with [`PasswordField::take`].
//!
//! Hidden, it draws dots and never passes the text to the text renderer.
//! Revealed, it shapes one character at a time, so the shaping cache of the
//! kit learns at most which characters occur, not the password.

use std::time::Instant;

use orbit_auth::secret::MAX_SECRET_LEN;
use orbit_auth::Secret;
use orbit_i18n::tr;
use orbit_kit::anim::Anim;
use orbit_kit::event::{KeyEvent, Keysym, MouseButton};
use orbit_kit::geom::{IRect, Point, Rect, Size};
use orbit_kit::painter::{Fill, Painter};
use orbit_kit::speech::Speech;
use orbit_kit::widget::{CursorShape, FocusReason, PaintCx, Response, Widget, WidgetEvent};
use orbit_kit::{ActionKind, Cx};

/// PAM never accepts more (`PAM_MAX_RESP_SIZE`).
const MAX_BYTES: usize = if MAX_SECRET_LEN < 512 {
    MAX_SECRET_LEN
} else {
    512
};
const CAPS_LOCK: Keysym = Keysym(0xffe5);
/// Size of the eye button at the right end of the field.
const EYE: f32 = 24.0;
const DOT: f32 = 8.0;
const DOT_STEP: f32 = 12.0;
/// Height of the field: taller than ordinary fields, it is the focus of
/// the login card.
pub const HEIGHT: f32 = 36.0;

/// What a key does to the field; separate from the widget for tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyAction {
    Submit,
    Backspace,
    Clear,
    Text,
    /// Swallowed without effect (copy, paste, select all).
    Swallow,
    Ignore,
}

fn classify(k: &KeyEvent) -> KeyAction {
    if !k.pressed {
        return KeyAction::Ignore;
    }
    if k.keysym.is_enter() {
        return KeyAction::Submit;
    }
    if k.keysym == Keysym::BACKSPACE {
        return if k.mods.ctrl {
            KeyAction::Clear
        } else {
            KeyAction::Backspace
        };
    }
    if k.mods.ctrl {
        return match k.keysym.letter() {
            Some('u') => KeyAction::Clear,
            Some('a' | 'c' | 'v' | 'x' | 'z' | 'y') => KeyAction::Swallow,
            _ => KeyAction::Ignore,
        };
    }
    if k.mods.alt || k.mods.logo {
        return KeyAction::Ignore;
    }
    match &k.text {
        Some(t) if t.chars().any(|c| !c.is_control()) => KeyAction::Text,
        _ => KeyAction::Ignore,
    }
}

/// Caps Lock as far as a key tells: a letter whose case disagrees with
/// Shift. The kit does not report the lock modifiers, so this is the only
/// way to know, and it is only known after the first letter.
fn caps_from_key(k: &KeyEvent) -> Option<bool> {
    let c = char::from_u32(k.keysym.0)?;
    if !c.is_alphabetic() || c.is_lowercase() == c.is_uppercase() {
        return None;
    }
    Some(c.is_uppercase() != k.mods.shift)
}

/// See the module documentation.
pub struct PasswordField {
    secret: Secret,
    read_only: bool,
    chars: usize,
    reveal: bool,
    /// The prompt wants visible text (user names, codes).
    echo: bool,
    caps: Option<bool>,
    placeholder: String,
    hover: Anim,
    eye_hover: bool,
}

impl Default for PasswordField {
    fn default() -> Self {
        Self::new()
    }
}

impl PasswordField {
    pub fn new() -> Self {
        Self {
            secret: Secret::new(),
            read_only: false,
            chars: 0,
            reveal: false,
            echo: false,
            caps: None,
            placeholder: String::new(),
            hover: Anim::new(0.0),
            eye_hover: false,
        }
    }

    /// Present existing secret data without exposing it through TextField,
    /// clipboard, or the accessibility value. The eye controls visibility.
    pub fn read_only(secret: Secret) -> Self {
        let chars = secret.expose_str().unwrap_or_default().chars().count();
        Self {
            secret,
            chars,
            read_only: true,
            ..Self::new()
        }
    }

    pub fn placeholder(mut self, text: &str) -> Self {
        self.placeholder = text.to_owned();
        self
    }

    pub fn set_placeholder(&mut self, cx: &mut Cx<'_>, text: &str) {
        if self.placeholder != text {
            self.placeholder = text.to_owned();
            cx.request_paint();
        }
    }

    /// Show what is typed because the prompt asks for it (not a password).
    pub fn set_echo(&mut self, cx: &mut Cx<'_>, echo: bool) {
        if self.echo != echo {
            self.echo = echo;
            cx.request_paint();
        }
    }

    pub fn is_empty(&self) -> bool {
        self.secret.is_empty()
    }

    /// Number of characters typed.
    pub fn len(&self) -> usize {
        self.chars
    }

    /// Caps Lock, once a letter told.
    pub fn caps_lock(&self) -> Option<bool> {
        self.caps
    }

    pub fn revealed(&self) -> bool {
        self.reveal || self.echo
    }

    /// Toggle the eye.
    pub fn set_reveal(&mut self, cx: &mut Cx<'_>, reveal: bool) {
        if self.reveal != reveal {
            self.reveal = reveal;
            cx.request_paint();
        }
    }

    /// Hand the content over and leave the field empty. The returned
    /// secret owns the only copy.
    pub fn take(&mut self, cx: &mut Cx<'_>) -> Secret {
        self.chars = 0;
        self.reveal = false;
        cx.request_paint();
        std::mem::take(&mut self.secret)
    }

    /// Wipe the content.
    pub fn clear(&mut self, cx: &mut Cx<'_>) {
        self.secret.clear();
        self.chars = 0;
        self.reveal = false;
        cx.request_paint();
    }

    fn push_text(&mut self, text: &str) {
        for c in text.chars().filter(|c| !c.is_control()) {
            let mut buf = [0u8; 4];
            let bytes = c.encode_utf8(&mut buf).as_bytes();
            if self.secret.len() + bytes.len() > MAX_BYTES {
                break;
            }
            for &b in bytes.iter() {
                self.secret.push(b);
            }
            self.chars += 1;
            buf.fill(0);
        }
    }

    fn set_caps(&mut self, cx: &mut Cx<'_>, caps: Option<bool>) {
        if caps.is_some() && caps != self.caps {
            self.caps = caps;
            if let Some(on) = caps {
                cx.emit(ActionKind::Toggled(on));
            }
        }
    }

    fn eye_rect(r: Rect) -> Rect {
        Rect::new(r.right() - EYE - 6.0, r.y + (r.h - EYE) / 2.0, EYE, EYE)
    }

    fn text_box(r: Rect) -> Rect {
        Rect::new(r.x + 12.0, r.y, r.w - 24.0 - EYE - 6.0, r.h)
    }

    fn key(&mut self, cx: &mut Cx<'_>, k: &KeyEvent) -> Response {
        if k.pressed && k.keysym == CAPS_LOCK {
            let toggled = self.caps.map(|c| !c);
            self.set_caps(cx, toggled);
            return Response::Handled;
        }
        match classify(k) {
            KeyAction::Submit => {
                cx.emit(ActionKind::Clicked);
                Response::Handled
            }
            KeyAction::Backspace => {
                if self.chars > 0 {
                    self.secret.pop_char();
                    self.chars -= 1;
                    cx.request_paint();
                }
                Response::Handled
            }
            KeyAction::Clear => {
                self.clear(cx);
                Response::Handled
            }
            KeyAction::Text => {
                let caps = caps_from_key(k);
                self.set_caps(cx, caps);
                if let Some(t) = &k.text {
                    self.push_text(t);
                }
                cx.emit(ActionKind::ValueChanged(self.chars as f64));
                cx.request_paint();
                Response::Handled
            }
            KeyAction::Swallow => Response::Handled,
            KeyAction::Ignore => Response::Ignored,
        }
    }

    fn paint_dots(&self, p: &mut Painter<'_>, b: Rect, color: orbit_kit::theme::Rgba) {
        let fit = ((b.w - DOT) / DOT_STEP).floor().max(0.0) as usize + 1;
        let shown = self.chars.min(fit);
        let y = (b.y + (b.h - DOT) / 2.0).round();
        for i in 0..shown {
            let x = b.x + i as f32 * DOT_STEP;
            p.round_rect(Rect::new(x, y, DOT, DOT), DOT / 2.0, Fill::Solid(color));
        }
    }

    fn paint_plain(&self, p: &mut Painter<'_>, b: Rect, color: orbit_kit::theme::Rgba) -> f32 {
        let font = p.theme().fonts.ui;
        let Some(text) = self.secret.expose_str() else {
            return b.x;
        };
        let widths: Vec<f32> = text
            .chars()
            .map(|c| {
                let mut buf = [0u8; 4];
                p.measure(c.encode_utf8(&mut buf), font)
            })
            .collect();
        let total: f32 = widths.iter().sum();
        // Long input scrolls so the end stays visible.
        let mut x = b.x - (total - b.w + 2.0).max(0.0);
        let top = p.line_top(b, font);
        for (c, w) in text.chars().zip(widths) {
            if x + w > b.x {
                let mut buf = [0u8; 4];
                p.text_at(x, top, b, c.encode_utf8(&mut buf), font, color);
            }
            x += w;
        }
        x
    }

    fn paint_eye(&self, p: &mut Painter<'_>, r: Rect, cx: &PaintCx) {
        let e = Self::eye_rect(r);
        if self.eye_hover && !cx.disabled {
            let hover = p.theme().palette.hover;
            p.round_rect(e, 4.0, Fill::Solid(hover));
        }
        let name = if self.reveal {
            "view-conceal"
        } else {
            "view-reveal"
        };
        let opacity = if cx.disabled { 0.4 } else { 0.85 };
        p.icon(e.inflate(-4.0), name, opacity);
    }
}

impl Widget for PasswordField {
    fn speech(&self) -> Option<Speech> {
        let mut speech = Speech::new(
            &self.placeholder,
            tr("Passwortfeld"),
            "*".repeat(self.chars),
        );
        speech.edited = true;
        Some(speech)
    }

    fn measure(&mut self, _cx: &mut Cx<'_>, avail: Size) -> Size {
        let w = if avail.w.is_finite() { avail.w } else { 280.0 };
        Size::new(w, HEIGHT)
    }

    fn paint(&mut self, p: &mut Painter<'_>, cx: &PaintCx) {
        let theme = p.theme();
        let pal = &theme.palette;
        let radius = theme.metrics.radius;
        let r = cx.rect;
        let face = if cx.disabled {
            pal.field.mix(pal.window, 0.5)
        } else {
            pal.field
        };
        p.sunken(r, radius, face);
        let hover = self.hover.value(cx.now);
        if hover > 0.0 && !cx.focused {
            let ring = pal.outline_hover;
            let a = (hover.clamp(0.0, 1.0) * f32::from(ring.a)) as u8;
            p.outline(r, radius, ring.with_alpha(a));
        }
        let b = Self::text_box(r);
        let color = if cx.disabled {
            pal.text_disabled
        } else {
            pal.text
        };
        let end = if self.chars == 0 {
            if !self.placeholder.is_empty() {
                let font = theme.fonts.ui;
                let top = p.line_top(b, font);
                p.text_at(b.x, top, b, &self.placeholder, font, pal.text_disabled);
            }
            b.x
        } else if self.revealed() {
            self.paint_plain(p, b, color)
        } else {
            self.paint_dots(p, b, color);
            let shown = self
                .chars
                .min(((b.w - DOT) / DOT_STEP).floor().max(0.0) as usize + 1);
            b.x + shown as f32 * DOT_STEP - (DOT_STEP - DOT) + 2.0
        };
        if cx.focused && !cx.disabled {
            let lh = theme.fonts.ui.line_height();
            let x = end.min(b.right()).round();
            let d = p.dev(Rect::new(x, (r.y + (r.h - lh) / 2.0).round(), 1.0, lh));
            let w = p.px(1.0).max(1);
            p.fill_dev(IRect::new(d.x, d.y, w, d.h), pal.pink);
        }
        if !self.echo {
            self.paint_eye(p, r, cx);
        }
        if cx.focused {
            p.focus_ring(r, radius);
        }
    }

    fn event(&mut self, cx: &mut Cx<'_>, event: WidgetEvent) -> Response {
        match event {
            WidgetEvent::PointerEnter | WidgetEvent::PointerLeave => {
                let to = if matches!(event, WidgetEvent::PointerEnter) {
                    1.0
                } else {
                    self.eye_hover = false;
                    0.0
                };
                let duration = cx.theme().fast();
                if self.hover.set(to, cx.now(), duration) {
                    cx.animate();
                }
                cx.request_paint();
                Response::Handled
            }
            WidgetEvent::PointerMove(pos) => {
                let over = !self.echo && Self::eye_rect(cx.rect()).contains(pos);
                if over != self.eye_hover {
                    self.eye_hover = over;
                    cx.request_paint();
                }
                Response::Handled
            }
            WidgetEvent::Press {
                pos,
                button: MouseButton::Left,
                ..
            } => {
                if !self.echo && Self::eye_rect(cx.rect()).contains(pos) {
                    let reveal = !self.reveal;
                    self.set_reveal(cx, reveal);
                }
                let id = cx.id();
                cx.focus(id, FocusReason::Pointer);
                Response::Handled
            }
            WidgetEvent::Press { .. } => Response::Handled,
            WidgetEvent::Key(_) if self.read_only => Response::Ignored,
            WidgetEvent::Key(k) => self.key(cx, &k),
            WidgetEvent::FocusOut => {
                self.reveal = false;
                cx.request_paint();
                Response::Handled
            }
            WidgetEvent::FocusIn(_) => {
                cx.request_paint();
                Response::Handled
            }
            _ => Response::Ignored,
        }
    }

    fn focusable(&self) -> bool {
        true
    }

    fn animate(&mut self, cx: &mut Cx<'_>, now: Instant) -> bool {
        cx.request_paint();
        self.hover.running(now)
    }

    fn cursor(&self, pos: Point) -> CursorShape {
        let _ = pos;
        CursorShape::Text
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use orbit_kit::event::{Event, Modifiers};
    use orbit_kit::theme::Theme;
    use orbit_kit::{App, WidgetId};

    fn app() -> (App, WidgetId) {
        let mut app = App::new(Theme::default(), Size::new(320.0, 60.0), 1.0).unwrap();
        let id = app.add(PasswordField::new().placeholder("Passwort"));
        app.set_root(id);
        app.set_focus(Some(id));
        app.render();
        (app, id)
    }

    fn typed(s: &str) -> Vec<Event> {
        s.chars().map(|c| Event::Key(KeyEvent::typed(c))).collect()
    }

    fn feed(app: &mut App, events: Vec<Event>) {
        for e in events {
            app.handle(e, Instant::now());
        }
    }

    fn take(app: &mut App, id: WidgetId) -> Secret {
        app.with_widget::<PasswordField, _>(id, |f, cx| f.take(cx))
            .unwrap()
    }

    #[test]
    fn typing_goes_into_the_secret_only() {
        let (mut app, id) = app();
        feed(&mut app, typed("gehe1m ä"));
        let actions = app.take_actions();
        assert!(
            actions.iter().all(|a| !matches!(
                &a.kind,
                ActionKind::TextChanged(_) | ActionKind::Submitted(_)
            )),
            "no copies of the text leave the field"
        );
        assert_eq!(app.widget::<PasswordField>(id).unwrap().len(), 8);
        let s = take(&mut app, id);
        assert_eq!(s.expose_str(), Some("gehe1m ä"));
        assert!(app.widget::<PasswordField>(id).unwrap().is_empty());
    }

    #[test]
    fn backspace_and_clear() {
        let (mut app, id) = app();
        feed(&mut app, typed("abä"));
        feed(
            &mut app,
            vec![Event::Key(KeyEvent::press(
                Keysym::BACKSPACE,
                Modifiers::NONE,
            ))],
        );
        assert_eq!(take(&mut app, id).expose_str(), Some("ab"));
        feed(&mut app, typed("xyz"));
        feed(
            &mut app,
            vec![Event::Key(KeyEvent::press(
                Keysym::BACKSPACE,
                Modifiers::CTRL,
            ))],
        );
        assert!(app.widget::<PasswordField>(id).unwrap().is_empty());
    }

    #[test]
    fn enter_submits_without_the_text() {
        let (mut app, id) = app();
        feed(&mut app, typed("pw"));
        app.take_actions();
        feed(
            &mut app,
            vec![Event::Key(KeyEvent::press(Keysym::RETURN, Modifiers::NONE))],
        );
        let actions = app.take_actions();
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].source, id);
        assert_eq!(actions[0].kind, ActionKind::Clicked);
    }

    #[test]
    fn no_clipboard() {
        let (mut app, id) = app();
        feed(&mut app, typed("pw"));
        app.set_clipboard_contents(Some("eingefügt".into()));
        for l in ['a', 'c', 'x', 'v'] {
            let mut k = KeyEvent::typed(l);
            k.mods = Modifiers::CTRL;
            feed(&mut app, vec![Event::Key(k)]);
        }
        assert_eq!(app.take_clipboard(), None);
        assert_eq!(take(&mut app, id).expose_str(), Some("pw"));
    }

    #[test]
    fn caps_lock_from_letters() {
        let (mut app, id) = app();
        feed(&mut app, typed("A"));
        assert_eq!(
            app.widget::<PasswordField>(id).unwrap().caps_lock(),
            Some(true)
        );
        assert!(app
            .take_actions()
            .iter()
            .any(|a| a.kind == ActionKind::Toggled(true)));
        let mut shifted = KeyEvent::typed('B');
        shifted.mods = Modifiers::SHIFT;
        feed(&mut app, vec![Event::Key(shifted)]);
        assert_eq!(
            app.widget::<PasswordField>(id).unwrap().caps_lock(),
            Some(false)
        );
        feed(
            &mut app,
            vec![Event::Key(KeyEvent::press(CAPS_LOCK, Modifiers::NONE))],
        );
        assert_eq!(
            app.widget::<PasswordField>(id).unwrap().caps_lock(),
            Some(true)
        );
        feed(&mut app, typed("1"));
        assert_eq!(
            app.widget::<PasswordField>(id).unwrap().caps_lock(),
            Some(true)
        );
    }

    #[test]
    fn length_is_capped() {
        let (mut app, id) = app();
        let long: String = std::iter::repeat_n('x', MAX_BYTES + 20).collect();
        feed(&mut app, typed(&long));
        assert_eq!(take(&mut app, id).len(), MAX_BYTES);
    }

    #[test]
    fn paints_hidden_and_revealed() {
        let (mut app, id) = app();
        feed(&mut app, typed("abc"));
        assert!(!app.render().is_empty());
        app.with_widget::<PasswordField, _>(id, |f, cx| f.set_reveal(cx, true));
        assert!(app.widget::<PasswordField>(id).unwrap().revealed());
        app.render();
        drop(take(&mut app, id));
        assert!(!app.widget::<PasswordField>(id).unwrap().revealed());
        assert!(!app.render().is_empty());
    }

    #[test]
    fn keys_classify() {
        let mut k = KeyEvent::typed('a');
        k.pressed = false;
        assert_eq!(classify(&k), KeyAction::Ignore);
        assert_eq!(
            classify(&KeyEvent::press(Keysym::ESCAPE, Modifiers::NONE)),
            KeyAction::Ignore
        );
        assert_eq!(
            classify(&KeyEvent::press(Keysym::TAB, Modifiers::NONE)),
            KeyAction::Ignore
        );
        let mut u = KeyEvent::typed('u');
        u.mods = Modifiers::CTRL;
        assert_eq!(classify(&u), KeyAction::Clear);
    }
}
