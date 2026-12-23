// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Keyboard, pointer and touchpad handling, key bindings and VT switching.

use smithay::backend::input::{
    AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, InputBackend, InputEvent,
    InputTime, KeyState, KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent,
    PointerMotionEvent,
};
use smithay::desktop::{layer_map_for_output, WindowSurfaceType};
use smithay::input::keyboard::{keysyms, FilterResult, Keysym};
use smithay::input::pointer::{AxisFrame, ButtonEvent, MotionEvent};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, SERIAL_COUNTER};
use smithay::wayland::shell::wlr_layer::Layer;
use tracing::warn;

use orbit_ipc::Action;

use crate::config::{Mods, Trigger};
use crate::deco::titlebar::Button;
use crate::decoration::{hit_test, FrameHit};
use crate::drag::Edges;
use crate::layout::Mode;
use crate::state::{Comp, DecoPress, WinId};
use crate::window::WindowExt;

/// Linux evdev codes of the mouse buttons.
pub(crate) const BTN_LEFT: u32 = 0x110;
pub(crate) const BTN_RIGHT: u32 = 0x111;
pub(crate) const BTN_MIDDLE: u32 = 0x112;

/// What lies under the pointer.
#[derive(Debug, Clone, PartialEq)]
pub enum Under {
    Surface(WlSurface, Point<f64, Logical>),
    Frame(WinId, FrameHit),
    Nothing,
}

impl Comp {
    /// Two clicks within this time belong together.
    fn double_click(&self) -> std::time::Duration {
        let ms = self.pointer_settings().double_click_ms;
        std::time::Duration::from_millis(u64::from(ms))
    }

    pub fn process_input<B: InputBackend>(&mut self, event: InputEvent<B>) {
        if !matches!(
            event,
            InputEvent::Keyboard { .. }
                | InputEvent::DeviceAdded { .. }
                | InputEvent::DeviceRemoved { .. }
                | InputEvent::Special(_)
        ) {
            self.activity();
        }
        self.check_lock_client();
        self.restart_lock_program();
        match event {
            InputEvent::Keyboard { event } => self.on_key::<B>(event),
            InputEvent::PointerMotion { .. } if self.rim.turning => {}
            InputEvent::PointerMotion { event } => {
                self.pointer_relative(
                    event.delta(),
                    event.delta_unaccel(),
                    Event::<B>::time(&event),
                );
            }
            InputEvent::PointerMotionAbsolute { event } => {
                let Some(output) = self.space.outputs().next().cloned() else {
                    return;
                };
                let Some(geo) = self.space.output_geometry(&output) else {
                    return;
                };
                let pos = event.position_transformed(geo.size) + geo.loc.to_f64();
                self.pointer_moved(pos, Event::<B>::time(&event));
            }
            InputEvent::PointerButton { event } => {
                self.on_button(event.button_code(), event.state(), Event::<B>::time(&event));
            }
            InputEvent::PointerAxis { event } => self.on_axis::<B>(event),
            event @ (InputEvent::TouchDown { .. }
            | InputEvent::TouchMotion { .. }
            | InputEvent::TouchUp { .. }
            | InputEvent::TouchCancel { .. }
            | InputEvent::TouchFrame { .. }) => self.on_touch::<B>(event),
            event @ (InputEvent::TabletToolAxis { .. }
            | InputEvent::TabletToolProximity { .. }
            | InputEvent::TabletToolTip { .. }
            | InputEvent::TabletToolButton { .. }) => self.on_tablet::<B>(event),
            event => self.on_gesture::<B>(event),
        }
    }

    fn on_key<B: InputBackend>(&mut self, event: B::KeyboardKeyEvent) {
        let time = Event::<B>::time(&event);
        self.help_key(event.key_code(), event.state(), time);
    }

    /// Feed one key press or release through bindings and to the client.
    pub fn handle_key(
        &mut self,
        code: smithay::input::keyboard::Keycode,
        state: KeyState,
        time: InputTime,
    ) {
        self.activity();
        self.check_lock_client();
        self.restart_lock_program();
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let serial = SERIAL_COUNTER.next_serial();
        // The keyboard is locked inside the filter, so this is asked before.
        let inhibited = self.shortcuts_inhibited();
        let action = keyboard.input::<Option<Action>, _>(
            self,
            code,
            state,
            serial,
            time,
            |comp, mods, handle| {
                let syms = handle.raw_syms();
                let is_logo = syms
                    .iter()
                    .any(|s| matches!(s.raw(), keysyms::KEY_Super_L | keysyms::KEY_Super_R));
                if state == KeyState::Released {
                    if let Some(pos) = comp.suppressed_keys.iter().position(|k| *k == code) {
                        comp.suppressed_keys.remove(pos);
                        return FilterResult::Intercept(None);
                    }
                    if is_logo && comp.logo_tap && !comp.lock.is_locked() {
                        comp.logo_tap = false;
                        if let Some(action) = comp.config.binding(Mods::default(), Trigger::LogoTap)
                        {
                            return FilterResult::Intercept(Some(action.clone()));
                        }
                    }
                    // The switcher lasts as long as a modifier of its
                    // shortcut is held. The release itself goes to the
                    // program like any other.
                    if comp.switching() && !(mods.alt || mods.logo || mods.ctrl) {
                        comp.switcher_release = true;
                    }
                    return FilterResult::Forward;
                }
                comp.logo_tap = is_logo && !mods.ctrl && !mods.alt && !mods.shift;

                // Ctrl+Alt+F1..F12 produce XF86Switch_VT_n in every xkb layout.
                let modified = handle.modified_sym().raw();
                if (keysyms::KEY_XF86Switch_VT_1..=keysyms::KEY_XF86Switch_VT_12)
                    .contains(&modified)
                {
                    comp.suppressed_keys.push(code);
                    let vt = (modified - keysyms::KEY_XF86Switch_VT_1 + 1) as u8;
                    return FilterResult::Intercept(Some(Action::Vt(vt)));
                }

                // Choosing a screenshot area: Esc cancels, other keys do nothing.
                if comp.screenshots.selection.is_some() {
                    comp.suppressed_keys.push(code);
                    comp.logo_tap = false;
                    if syms.iter().any(|s| s.raw() == keysyms::KEY_Escape) {
                        comp.cancel_selection();
                    }
                    return FilterResult::Intercept(None);
                }

                // Locked: every other key belongs to the lock program.
                if comp.greeter || comp.lock.is_locked() {
                    comp.logo_tap = false;
                    return FilterResult::Forward;
                }

                if inhibited {
                    comp.logo_tap = false;
                    return FilterResult::Forward;
                }

                let m = Mods::from_state(mods);
                let found = syms
                    .iter()
                    .chain(handle.raw_latin_sym_or_raw_current_sym().as_ref())
                    .find_map(|sym: &Keysym| comp.config.binding(m, Trigger::Key(*sym)).cloned());
                // While the switcher is open the keyboard belongs to it:
                // its shortcut goes on, the arrows too, Escape leaves, and
                // nothing is typed into the window that still has the focus.
                if comp.switching() {
                    comp.suppressed_keys.push(code);
                    let has = |key: u32| syms.iter().any(|s| s.raw() == key);
                    let step = match found {
                        Some(Action::SwitchWindow(forward)) => Some(forward),
                        _ if has(keysyms::KEY_Right) || has(keysyms::KEY_Down) => Some(true),
                        _ if has(keysyms::KEY_Left) || has(keysyms::KEY_Up) => Some(false),
                        _ => None,
                    };
                    if has(keysyms::KEY_Escape) {
                        comp.end_switching(false);
                    }
                    return FilterResult::Intercept(step.map(Action::SwitchWindow));
                }
                match found {
                    Some(action) => {
                        comp.suppressed_keys.push(code);
                        FilterResult::Intercept(Some(action))
                    }
                    None => FilterResult::Forward,
                }
            },
        );
        // Options of xkb switch the layout by keys of their own.
        self.tell_layout();
        if std::mem::take(&mut self.switcher_release) {
            self.end_switching(true);
        }
        if let Some(Some(action)) = action {
            if let Err(e) = self.run_action(&action) {
                warn!(action = %action, "action failed: {e}");
            }
        }
    }

    /// Synthetic input is for tests: always possible headless, on real
    /// hardware only when the session was started for development
    /// (`dev/show.sh` sets `ORBIT_DEV_INJECT`).
    fn injection_allowed(&self) -> bool {
        matches!(self.backend, crate::backend::Backend::Headless(_))
            || std::env::var_os("ORBIT_DEV_INJECT").is_some()
    }

    /// Headless tests: type a key combination such as `Super+Ctrl+Left`
    /// through the real keyboard path (xkb state, bindings, clients).
    /// `Super-down` and `Super-up` only press or release.
    pub fn inject_combo(&mut self, combo: &str) -> Result<(), String> {
        use smithay::input::keyboard::xkb;
        if !self.injection_allowed() {
            return Err("inject-key only works headless or in a dev session".into());
        }
        let (layout, variant, options) = crate::settings::xkb_names(self.keyboard_settings());
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_names(
            &context,
            "",
            "",
            &layout,
            &variant,
            options,
            xkb::COMPILE_NO_FLAGS,
        )
        .ok_or("cannot build the keymap")?;
        let code_for = |name: &str| -> Option<smithay::input::keyboard::Keycode> {
            let sym = xkb::keysym_from_name(name, xkb::KEYSYM_NO_FLAGS);
            let mut found = None;
            keymap.key_for_each(|map, code| {
                if found.is_none() && map.key_get_syms_by_level(code, 0, 0).contains(&sym) {
                    found = Some(code);
                }
            });
            found
        };
        let mut codes = Vec::new();
        let (combo, press, release) = match combo.rsplit_once('-') {
            Some((keys, "down")) => (keys, true, false),
            Some((keys, "up")) => (keys, false, true),
            _ => (combo, true, true),
        };
        let parts: Vec<&str> = combo.split('+').map(str::trim).collect();
        for (i, part) in parts.iter().enumerate() {
            let last = i + 1 == parts.len();
            let name = match part.to_ascii_lowercase().as_str() {
                "super" | "mod" | "logo" | "win" => "Super_L".to_owned(),
                "ctrl" | "control" => "Control_L".to_owned(),
                "alt" => "Alt_L".to_owned(),
                "shift" => "Shift_L".to_owned(),
                "enter" => "Return".to_owned(),
                _ if !last => return Err(format!("unknown modifier '{part}'")),
                _ if part.chars().count() == 1 => part.to_lowercase(),
                _ => (*part).to_owned(),
            };
            codes.push(code_for(&name).ok_or_else(|| format!("no key for '{part}'"))?);
        }
        if press {
            for code in &codes {
                self.help_key(*code, KeyState::Pressed, InputTime::now());
            }
        }
        if release {
            for code in codes.iter().rev() {
                self.help_key(*code, KeyState::Released, InputTime::now());
            }
        }
        Ok(())
    }

    /// Headless tests: move the pointer through the real pointer path and
    /// optionally click or turn the wheel there.
    pub fn inject_pointer(
        &mut self,
        x: f64,
        y: f64,
        button: Option<&str>,
        scroll: i32,
    ) -> Result<(), String> {
        if !self.injection_allowed() {
            return Err("inject-pointer only works headless or in a dev session".into());
        }
        // "left" clicks; "left-down" and "left-up" press or release only,
        // for drags.
        let (name, press, release) = match button.map(|b| b.split_once('-').unwrap_or((b, ""))) {
            None => ("", false, false),
            Some((b, "")) => (b, true, true),
            Some((b, "down")) => (b, true, false),
            Some((b, "up")) => (b, false, true),
            Some((_, other)) => return Err(format!("unknown button action '{other}'")),
        };
        let code = match name {
            "" => None,
            "left" => Some(BTN_LEFT),
            "right" => Some(BTN_RIGHT),
            "middle" => Some(BTN_MIDDLE),
            other => return Err(format!("unknown button '{other}'")),
        };
        self.pointer_moved(Point::from((x, y)), InputTime::now());
        if let Some(code) = code {
            if press {
                self.on_button(code, ButtonState::Pressed, InputTime::now());
            }
            if release {
                self.on_button(code, ButtonState::Released, InputTime::now());
            }
        }
        if scroll != 0 {
            let Some(pointer) = self.seat.get_pointer() else {
                return Ok(());
            };
            self.logo_tap = false;
            let notches = f64::from(scroll);
            let frame = AxisFrame::new(InputTime::now())
                .source(AxisSource::Wheel)
                .value(Axis::Vertical, notches * 15.0)
                .v120(Axis::Vertical, scroll * 120);
            pointer.axis(self, frame);
            pointer.frame(self);
        }
        Ok(())
    }

    /// After the screens changed: a pointer that is on none of them any
    /// more goes to the nearest one.
    pub(crate) fn keep_pointer_on_outputs(&mut self) {
        let pos = self.pointer_location();
        if self.clamp_to_outputs(pos) != pos {
            self.pointer_moved(pos, InputTime::now());
        }
    }

    fn clamp_to_outputs(&self, pos: Point<f64, Logical>) -> Point<f64, Logical> {
        let rects: Vec<_> = self
            .space
            .outputs()
            .filter_map(|o| self.space.output_geometry(o))
            .collect();
        if rects.is_empty() || rects.iter().any(|r| r.to_f64().contains(pos)) {
            return pos;
        }
        // Clamp into the nearest output so the pointer never gets lost
        // between outputs of different heights.
        rects
            .iter()
            .map(|r| {
                let r = r.to_f64();
                let x = pos.x.clamp(r.loc.x, r.loc.x + r.size.w - 1.0);
                let y = pos.y.clamp(r.loc.y, r.loc.y + r.size.h - 1.0);
                Point::from((x, y))
            })
            .min_by(|a: &Point<f64, Logical>, b| {
                let da = (a.x - pos.x).powi(2) + (a.y - pos.y).powi(2);
                let db = (b.x - pos.x).powi(2) + (b.y - pos.y).powi(2);
                da.total_cmp(&db)
            })
            .unwrap_or(pos)
    }

    /// Relative motion (mice, touchpads): honours pointer locks and
    /// confinements of the focused surface and reports the raw motion to
    /// clients that asked for it (games).
    pub(crate) fn pointer_relative(
        &mut self,
        delta: Point<f64, Logical>,
        unaccel: Point<f64, Logical>,
        time: InputTime,
    ) {
        use smithay::wayland::pointer_constraints::{with_pointer_constraint, PointerConstraint};
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let old = self.pointer_location();
        let focus = match self.under(old) {
            Under::Surface(s, loc)
                if self.screenshots.selection.is_none() && self.drag.is_none() =>
            {
                Some((s, loc))
            }
            _ => None,
        };
        let mut target = old + delta;
        if let Some((surface, origin)) = &focus {
            let (locked, confined_ok) = with_pointer_constraint(surface, &pointer, |c| match c {
                Some(c) if c.is_active() => match &*c {
                    PointerConstraint::Locked(_) => (true, true),
                    PointerConstraint::Confined(confined) => {
                        let inside = smithay::desktop::utils::under_from_surface_tree(
                            surface,
                            target - *origin,
                            (0, 0),
                            WindowSurfaceType::ALL,
                        )
                        .is_some_and(|(s, _)| s == *surface)
                            && confined
                                .region()
                                .is_none_or(|r| r.contains((target - *origin).to_i32_round()));
                        (false, inside)
                    }
                },
                _ => (false, true),
            });
            if locked || !confined_ok {
                target = old;
            }
        }
        pointer.relative_motion(
            self,
            focus.clone(),
            &smithay::input::pointer::RelativeMotionEvent {
                delta,
                delta_unaccel: unaccel,
                time,
            },
        );
        if target == old {
            pointer.frame(self);
            return;
        }
        self.pointer_moved(target, time);
    }

    /// Activate a constraint of the surface under the pointer.
    pub fn activate_pointer_constraint(&mut self) {
        use smithay::wayland::pointer_constraints::with_pointer_constraint;
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let pos = self.pointer_location();
        if let Under::Surface(surface, origin) = self.under(pos) {
            with_pointer_constraint(&surface, &pointer, |c| {
                if let Some(c) = c {
                    let inside = c
                        .region()
                        .is_none_or(|r| r.contains((pos - origin).to_i32_round()));
                    if !c.is_active() && inside {
                        c.activate();
                    }
                }
            });
        }
    }

    /// Tell the clients when something else came to lie under a resting
    /// pointer: a popup or window closed, opened or moved, or the desktop
    /// changed. Without it the next click would go to nobody. While a
    /// button is held the pointer stays with what it was pressed on.
    pub fn refresh_pointer_focus(&mut self) {
        if self.buttons_down > 0 || self.drag.is_some() || self.screenshots.selection.is_some() {
            return;
        }
        if self.under(self.pointer_pos) != self.pointer_under {
            self.pointer_moved(self.pointer_pos, InputTime::now());
        }
    }

    pub(crate) fn pointer_moved(&mut self, pos: Point<f64, Logical>, time: InputTime) {
        let old = self.pointer_location();
        let pos = self.clamp_to_outputs(pos);
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        self.pointer_pos = pos;
        let under = self.under(pos);
        self.pointer_under = under.clone();
        let focus = if self.screenshots.selection.is_some() {
            self.selection_motion(pos.x, pos.y);
            None
        } else if self.drag.is_some() {
            // The window under the pointer does not get motion during a drag.
            self.drag_motion(pos);
            None
        } else {
            self.update_deco_hover(&under);
            self.update_edge_cursor(&under, pos);
            match &under {
                Under::Surface(s, loc) => Some((s.clone(), *loc)),
                _ => None,
            }
        };
        pointer.motion(
            self,
            focus,
            &MotionEvent {
                location: pos,
                serial: SERIAL_COUNTER.next_serial(),
                time,
            },
        );
        pointer.frame(self);
        self.activate_pointer_constraint();
        self.corner_motion(pos);
        // Redraw where the cursor was and where it is now.
        for p in [old, pos] {
            let outputs: Vec<_> = self.space.output_under(p).cloned().collect();
            for o in outputs {
                crate::backend::queue_redraw(self, &o);
            }
        }
    }

    /// Find the topmost thing at a global position.
    pub fn under(&self, pos: Point<f64, Logical>) -> Under {
        let Some(output) = self.space.output_under(pos).next().cloned() else {
            return Under::Nothing;
        };
        let Some(out_geo) = self.space.output_geometry(&output) else {
            return Under::Nothing;
        };
        let name = output.name();
        if self.lock.is_locked() {
            // Only the lock surface of this output can be reached.
            let Some(lock) = self.lock.surface(&name) else {
                return Under::Nothing;
            };
            let rel = pos - out_geo.loc.to_f64();
            return smithay::desktop::utils::under_from_surface_tree(
                lock.wl_surface(),
                rel,
                (0, 0),
                WindowSurfaceType::ALL,
            )
            .map(|(s, loc)| Under::Surface(s, (loc + out_geo.loc).to_f64()))
            .unwrap_or(Under::Nothing);
        }
        let fullscreen = self
            .workspaces
            .get(&name)
            .and_then(|ws| ws.active().fullscreen_window())
            .is_some();
        let layer_hit = |layers: &[Layer]| -> Option<Under> {
            let map = layer_map_for_output(&output);
            for kind in layers {
                for layer in map.layers_on(*kind).rev() {
                    let Some(geo) = map.layer_geometry(layer) else {
                        continue;
                    };
                    let rel = pos - out_geo.loc.to_f64() - geo.loc.to_f64();
                    if let Some((s, loc)) = layer.surface_under(rel, WindowSurfaceType::ALL) {
                        let global = (loc + geo.loc + out_geo.loc).to_f64();
                        return Some(Under::Surface(s, global));
                    }
                }
            }
            None
        };
        let upper: &[Layer] = if fullscreen {
            &[Layer::Overlay]
        } else {
            &[Layer::Overlay, Layer::Top]
        };
        if let Some(hit) = layer_hit(upper) {
            return hit;
        }
        for w in self.x11_overrides.iter().rev() {
            let Some(loc) = self.space.element_location(w) else {
                continue;
            };
            let origin = loc - w.geometry().loc;
            if let Some((s, l)) = w.surface_under(pos - origin.to_f64(), WindowSurfaceType::ALL) {
                return Under::Surface(s, (l + origin).to_f64());
            }
        }
        for (id, mode) in self.visible_placements(&name).into_iter().rev() {
            let Some(info) = self.windows.get(&id).filter(|i| i.mapped) else {
                continue;
            };
            let Some((rect, _, _)) = info.frame else {
                continue;
            };
            let (frame, client) = info.display(rect, mode);
            let geo = info.window.geometry();
            let origin = Point::<i32, Logical>::from((client.x, client.y)) - geo.loc;
            if let Some((s, loc)) = info
                .window
                .surface_under(pos - origin.to_f64(), WindowSurfaceType::ALL)
            {
                return Under::Surface(s, (loc + origin).to_f64());
            }
            if mode != Mode::Fullscreen && info.window.wants_ssd() {
                if let Some(hit) = hit_test(frame, client, pos.x, pos.y) {
                    return Under::Frame(id, hit);
                }
            }
            if frame.contains(pos.x, pos.y) {
                // Inside the frame but outside the client's input region.
                return Under::Nothing;
            }
            // Floating windows can be grabbed a little outside their frame.
            if mode == Mode::Floating && frame.inset(-crate::drag::EDGE_GRIP).contains(pos.x, pos.y)
            {
                return Under::Frame(id, FrameHit::Border);
            }
        }
        layer_hit(&[Layer::Bottom, Layer::Background]).unwrap_or(Under::Nothing)
    }

    fn update_edge_cursor(&mut self, under: &Under, pos: Point<f64, Logical>) {
        let icon = match under {
            Under::Frame(id, FrameHit::Border | FrameHit::Titlebar) => self
                .windows
                .get(id)
                .and_then(|i| i.frame.map(|(r, _, m)| i.display(r, m).0))
                .map(|f| Edges::at(f, pos.x, pos.y))
                .filter(Edges::any)
                .map(|e| e.cursor()),
            _ => None,
        };
        match (icon, &under) {
            (Some(icon), _) => self.set_cursor_icon(Some(icon)),
            (None, Under::Frame(..) | Under::Nothing) => self.set_cursor_icon(None),
            (None, Under::Surface(..)) => {}
        }
    }

    fn set_deco_state(&mut self, id: WinId, hovered: Option<Button>, pressed: Option<Button>) {
        let Some(info) = self.windows.get_mut(&id) else {
            return;
        };
        if info.decoration.hovered != hovered || info.decoration.pressed != pressed {
            info.decoration.hovered = hovered;
            info.decoration.pressed = pressed;
            let output = info.output.clone();
            self.relayout(&output);
        }
    }

    fn update_deco_hover(&mut self, under: &Under) {
        let hovered = match under {
            Under::Frame(id, FrameHit::Button(b)) => Some((*id, *b)),
            _ => None,
        };
        let ids: Vec<WinId> = self
            .windows
            .iter()
            .filter(|(_, i)| i.decoration.hovered.is_some() || i.decoration.pressed.is_some())
            .map(|(id, _)| *id)
            .chain(hovered.map(|(id, _)| id))
            .collect();
        for id in ids {
            let h = hovered.filter(|(hid, _)| *hid == id).map(|(_, b)| b);
            let p = self
                .deco_press
                .filter(|p| p.window == id && Some(p.button) == h)
                .map(|p| p.button);
            self.set_deco_state(id, h, p);
        }
    }

    /// The surface at the bottom of the tree under a press.
    fn root_of(under: &Under) -> Option<WlSurface> {
        let Under::Surface(surface, _) = under else {
            return None;
        };
        let mut root = surface.clone();
        while let Some(parent) = smithay::wayland::compositor::get_parent(&root) {
            root = parent;
        }
        Some(root)
    }

    fn window_of(&self, under: &Under) -> Option<WinId> {
        match under {
            Under::Frame(id, _) => Some(*id),
            Under::Surface(..) => self.window_for_surface(&Self::root_of(under)?),
            Under::Nothing => None,
        }
    }

    /// A press anywhere but on the shell menu that holds the keyboard gives
    /// the keyboard back, which closes the menu.
    fn release_menu_focus(&mut self, under: &Under) {
        let root = Self::root_of(under).map(|root| {
            self.popups
                .find_popup(&root)
                .and_then(|p| smithay::desktop::find_popup_root_surface(&p).ok())
                .unwrap_or(root)
        });
        self.release_layer_focus(root.as_ref());
    }

    /// Gives the keyboard to the window or shell surface under a press.
    fn focus_under(&mut self, under: &Under) {
        match self.window_of(under) {
            Some(id) if self.focused == Some(id) => {}
            Some(id) => self.focus_window(Some(id)),
            None => {
                if let Some(root) = Self::root_of(under) {
                    self.focus_layer_surface(&root);
                }
            }
        }
    }

    /// What a press on a client does besides reaching the client.
    pub(crate) fn press_focus(&mut self, under: &Under) {
        if !self.lock.is_locked() {
            self.release_menu_focus(under);
            self.focus_under(under);
        }
    }

    pub(crate) fn on_button(&mut self, button: u32, state: ButtonState, time: InputTime) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let pos = self.pointer_location();
        let serial = SERIAL_COUNTER.next_serial();
        match state {
            ButtonState::Pressed => {
                self.buttons_down += 1;
                // Super + click is no tap of Super.
                self.logo_tap = false;
            }
            ButtonState::Released => self.buttons_down = self.buttons_down.saturating_sub(1),
        }
        if self.screenshots.selection.is_some() {
            match (button, state) {
                (BTN_LEFT, ButtonState::Pressed) => self.selection_press(pos.x, pos.y),
                (BTN_LEFT, ButtonState::Released) => self.selection_release(),
                (BTN_RIGHT, ButtonState::Pressed) => self.cancel_selection(),
                _ => {}
            }
            return;
        }
        let under = self.under(pos);
        let locked = self.lock.is_locked();
        match state {
            ButtonState::Pressed if locked => {}
            ButtonState::Released if locked => {}
            ButtonState::Pressed => {
                let logo = self
                    .seat
                    .get_keyboard()
                    .is_some_and(|k| k.modifier_state().logo);
                let window_under = self.window_of(&under);
                self.release_menu_focus(&under);
                // Super + left drag moves, Super + right drag resizes.
                if let (true, Some(id)) = (logo, window_under) {
                    if button == BTN_LEFT || button == BTN_RIGHT {
                        self.focus_window(Some(id));
                        if button == BTN_LEFT {
                            self.start_move(id, pos, true);
                        } else if let Some((frame, _, _)) =
                            self.windows.get(&id).and_then(|i| i.frame)
                        {
                            self.start_resize(id, Edges::nearest_corner(frame, pos.x, pos.y), pos);
                        }
                        return;
                    }
                }
                match &under {
                    Under::Frame(id, hit) => {
                        let id = *id;
                        self.focus_window(Some(id));
                        if button != BTN_LEFT {
                            return;
                        }
                        let frame = self
                            .windows
                            .get(&id)
                            .and_then(|i| i.frame)
                            .map(|(f, _, _)| f);
                        let edges = frame
                            .map(|f| Edges::at(f, pos.x, pos.y))
                            .unwrap_or_default();
                        match hit {
                            FrameHit::Button(b) => {
                                self.deco_press = Some(DecoPress {
                                    window: id,
                                    button: *b,
                                });
                                self.set_deco_state(id, Some(*b), Some(*b));
                            }
                            FrameHit::Border => self.start_resize(id, edges, pos),
                            FrameHit::Titlebar if edges.top => self.start_resize(id, edges, pos),
                            FrameHit::Titlebar => {
                                let now = std::time::Instant::now();
                                let double_click = self.double_click();
                                let double = self.last_title_click.is_some_and(|(w, t)| {
                                    w == id && now.duration_since(t) < double_click
                                });
                                if double {
                                    self.last_title_click = None;
                                    self.toggle_maximized(id);
                                } else {
                                    self.last_title_click = Some((id, now));
                                    self.start_move(id, pos, false);
                                }
                            }
                        }
                        return;
                    }
                    Under::Surface(..) => self.focus_under(&under),
                    Under::Nothing => {}
                }
            }
            ButtonState::Released => {
                if self.drag.is_some() {
                    self.drag_finish();
                    return;
                }
                if let Some(press) = self.deco_press.take() {
                    if button == BTN_LEFT {
                        let released_on = match under {
                            Under::Frame(id, FrameHit::Button(b)) if id == press.window => Some(b),
                            _ => None,
                        };
                        self.set_deco_state(press.window, released_on, None);
                        if released_on == Some(press.button) {
                            self.deco_button_clicked(press.window, press.button);
                        }
                        return;
                    }
                    self.deco_press = Some(press);
                }
            }
        }
        pointer.button(
            self,
            &ButtonEvent {
                button,
                state,
                serial,
                time,
            },
        );
        pointer.frame(self);
    }

    fn deco_button_clicked(&mut self, id: WinId, button: Button) {
        match button {
            Button::Close => self.close_window(id),
            Button::Minimize => self.minimize(id),
            Button::Maximize => self.toggle_maximized(id),
        }
    }

    fn on_axis<B: InputBackend>(&mut self, event: B::PointerAxisEvent) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        // Natural scrolling is a libinput option of the device (see
        // backend::udev), so the values arrive already turned around.
        let source = event.source();
        let input = &self.settings.input;
        let factor = match source {
            AxisSource::Finger | AxisSource::Continuous => input.touchpad.scroll_speed,
            _ => self.pointer_settings().wheel_speed,
        };
        let mut frame = AxisFrame::new(Event::<B>::time(&event)).source(source);
        for axis in [Axis::Horizontal, Axis::Vertical] {
            let v120 = event.amount_v120(axis).map(|v| v * factor);
            let amount = event
                .amount(axis)
                .map(|a| a * factor)
                .or_else(|| v120.map(|v| v * 15.0 / 120.0))
                .unwrap_or(0.0);
            if amount != 0.0 {
                // Super + wheel is no tap of Super.
                self.logo_tap = false;
                frame = frame
                    .relative_direction(axis, event.relative_direction(axis))
                    .value(axis, amount);
                if let Some(v) = v120 {
                    frame = frame.v120(axis, v as i32);
                }
            } else if source == AxisSource::Finger {
                frame = frame.stop(axis);
            }
        }
        pointer.axis(self, frame);
        pointer.frame(self);
    }
}
