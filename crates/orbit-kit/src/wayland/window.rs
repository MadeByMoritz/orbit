// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Windows of the loop: creation, configures, popup surfaces and frames.

use smithay_client_toolkit::reexports::protocols::xdg::foreign::zv2::client::zxdg_imported_v2::ZxdgImportedV2;
use std::time::Instant;

use smithay_client_toolkit::compositor::{Region, SurfaceData};
use smithay_client_toolkit::output::OutputInfo as SctkOutput;
use smithay_client_toolkit::reexports::client::protocol::wl_output::{Transform, WlOutput};
use smithay_client_toolkit::reexports::client::protocol::wl_seat::WlSeat;
use smithay_client_toolkit::reexports::client::protocol::wl_surface::WlSurface;
use smithay_client_toolkit::reexports::client::{Proxy, QueueHandle};
use smithay_client_toolkit::reexports::protocols::xdg::shell::client::xdg_positioner::{
    Anchor as XdgAnchor, ConstraintAdjustment, Gravity,
};
use smithay_client_toolkit::reexports::protocols::xdg::shell::client::xdg_surface;
use smithay_client_toolkit::session_lock::SessionLockSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer as WlrLayer, LayerSurface,
};
use smithay_client_toolkit::shell::xdg::popup::Popup;
use smithay_client_toolkit::shell::xdg::window::{Window as XdgWindow, WindowDecorations};
use smithay_client_toolkit::shell::xdg::{XdgPositioner, XdgSurface};
use smithay_client_toolkit::shell::WaylandSurface;

use super::blink::Blink;
use super::handlers::Ignore;
use super::popup::{self, Edge, Edges, Spec};
use super::surface::Canvas;
use super::{
    Error, Globals, KeyboardMode, Layer, LayerDesc, Runtime, Window, WindowDesc, WindowKind,
    WindowStats,
};
use crate::app::PopupInfo;
use crate::event::Event;
use crate::geom::{Point, Rect, Size};
use crate::widget::{Action, WidgetId};
use crate::App;

/// Callbacks run at most this many rounds per loop iteration; an action
/// handler that keeps producing actions waits for the next iteration.
const MAX_ROUNDS: usize = 3;

pub(super) type ActionFn = Box<dyn FnMut(&mut Runtime, Action)>;
pub(super) type CloseFn = Box<dyn FnMut(&mut Runtime)>;
pub(super) type StateFn = Box<dyn FnMut(&mut Runtime, super::WindowState)>;
pub(super) type FocusFn = Box<dyn FnMut(&mut Runtime, bool)>;

pub(super) struct WinSlot {
    pub generation: u32,
    pub entry: Option<Box<WinEntry>>,
}

/// The shell object that gives the main surface its role.
pub(super) enum Role {
    Toplevel(XdgWindow),
    Layer(LayerSurface),
    Lock(SessionLockSurface),
}

/// A native popup of a window.
pub(super) struct PopupEntry {
    pub id: WidgetId,
    pub parent: Option<WidgetId>,
    /// Dropped before the popup, which destroys the surface.
    pub canvas: Canvas,
    pub popup: Popup,
    pub spec: Spec,
    /// Content rectangle in window coordinates.
    pub rect: Rect,
    pub margin: f32,
    pub configured: bool,
    /// The popup took an explicit grab, so popups opened from it may too.
    pub grabbed: bool,
}

pub(super) struct WinEntry {
    pub app: App,
    pub title: String,
    /// Topmost last; destroyed topmost first in `Drop`.
    pub popups: Vec<PopupEntry>,
    /// Dropped before the role, which destroys the surface.
    pub canvas: Canvas,
    pub role: Role,
    pub layer: Option<LayerDesc>,
    /// Size the application asked for, used where the compositor leaves
    /// the choice to the client.
    pub desired: Size,
    pub configured: bool,
    /// Maximized, fullscreen or tiled: the compositor decides the size.
    pub constrained: bool,
    /// Buffer scale when the compositor cannot scale fractionally.
    pub int_scale: i32,
    /// Scaling goes through wp_viewport and wp_fractional_scale.
    pub fractional: bool,
    pub active: bool,
    pub wants_active: bool,
    pub output: Option<WlOutput>,
    pub blink: Blink,
    pub blink_deadline: Option<Instant>,
    pub on_action: Option<ActionFn>,
    pub on_close: Option<CloseFn>,
    pub on_state: Option<StateFn>,
    /// State last handed to `on_state`.
    pub reported: Option<super::WindowState>,
    pub suspended: bool,
    pub fullscreen: bool,
    pub maximized: bool,
    pub on_focus: Option<FocusFn>,
    pub on_hover: Option<FocusFn>,
    pub stats: WindowStats,
    /// Logical size the opaque region was set for.
    guard: Option<super::ShortcutGuard>,
    pub opaque: Option<(i32, i32)>,
    /// The window of another process this one is a dialog of.
    pub foreign_parent: Option<ZxdgImportedV2>,
}

impl Drop for WinEntry {
    fn drop(&mut self) {
        if let Some(guard) = self.guard.take() {
            guard.destroy();
        }
        // A popup must go before the popups it is the parent of.
        while self.popups.pop().is_some() {}
        if let Some(parent) = self.foreign_parent.take() {
            parent.destroy();
        }
    }
}

impl WinEntry {
    pub(super) fn is_lock(&self) -> bool {
        matches!(self.role, Role::Lock(_))
    }

    pub(super) fn state(&self) -> super::WindowState {
        super::WindowState {
            size: self.app.size(),
            active: self.active,
            suspended: self.suspended,
            fullscreen: self.fullscreen,
            maximized: self.maximized,
        }
    }

    pub(super) fn is_toplevel(&self) -> bool {
        matches!(self.role, Role::Toplevel(_))
    }

    /// The main surface, as the role object holds it.
    pub(super) fn surface(&self) -> &WlSurface {
        match &self.role {
            Role::Toplevel(t) => t.wl_surface(),
            Role::Layer(l) => l.wl_surface(),
            Role::Lock(s) => s.wl_surface(),
        }
    }

    pub(super) fn request_size(&mut self, size: Size, now: Instant) {
        self.desired = size;
        match &self.role {
            Role::Toplevel(_) => {
                if self.configured && !self.constrained {
                    self.app.handle(
                        Event::Resize {
                            w: size.w,
                            h: size.h,
                        },
                        now,
                    );
                }
            }
            Role::Layer(l) => {
                if let Some(desc) = &self.layer {
                    let (w, h) = layer_request(desc, size);
                    l.set_size(w, h);
                    l.commit();
                }
            }
            Role::Lock(_) => {}
        }
    }

    pub(super) fn set_foreign_parent(&mut self, parent: ZxdgImportedV2) {
        if let Role::Toplevel(t) = &self.role {
            parent.set_parent_of(t.wl_surface());
        }
        if let Some(old) = self.foreign_parent.replace(parent) {
            old.destroy();
        }
    }

    pub(super) fn set_title(&mut self, title: &str) {
        let title = sendable_title(title);
        title.clone_into(&mut self.title);
        if let Role::Toplevel(t) = &self.role {
            t.set_title(title);
        }
    }

    /// The popup with `id`, or the window itself for `None`, as the parent
    /// of a positioner: its window geometry in window coordinates.
    fn parent_geometry(&self, infos: &[PopupInfo], parent: Option<WidgetId>) -> Option<Rect> {
        match parent {
            None => {
                let s = self.app.surface_size();
                Some(Rect::new(0.0, 0.0, s.w, s.h))
            }
            Some(id) => infos.iter().find(|i| i.id == id).map(|i| i.rect),
        }
    }

    /// Bring the popup surfaces in line with the kit's open popups.
    fn sync_popups(
        &mut self,
        g: &Globals,
        qh: &QueueHandle<Runtime>,
        serial: Option<(WlSeat, u32)>,
    ) {
        if self.is_lock() || !self.configured || !self.app.native_popups() {
            return;
        }
        let infos = self.app.surface_popups();
        let mut keep = 0;
        while let (Some(p), Some(info)) = (self.popups.get(keep), infos.get(keep)) {
            let resized = popup_size(info) != p.spec.size;
            // Without reposition (xdg_popup version 3) a resized popup is
            // created anew.
            if p.id != info.id
                || p.parent != info.parent
                || (resized && p.popup.xdg_popup().version() < 3)
            {
                break;
            }
            keep += 1;
        }
        while self.popups.len() > keep {
            self.popups.pop();
        }
        for i in 0..keep {
            let info = infos[i];
            let parent = self.parent_geometry(&infos, info.parent);
            let p = &mut self.popups[i];
            p.rect = info.rect;
            p.margin = info.margin;
            if popup_size(&info) == p.spec.size {
                continue;
            }
            let Some(parent) = parent else {
                continue;
            };
            let spec = popup::spec(info.placement, info.rect, parent);
            if let Some(pos) = positioner(g, &spec) {
                p.popup.reposition(&pos, i as u32);
                let m = info.margin.round() as i32;
                p.popup
                    .xdg_surface()
                    .set_window_geometry(m, m, spec.size.0, spec.size.1);
                set_input_region(g, &p.canvas.surface, &info, spec.size);
                p.spec = spec;
                // The new size goes out with the configure that answers
                // the reposition.
                p.configured = false;
            }
        }
        for info in &infos[keep..] {
            let created = self
                .parent_geometry(&infos, info.parent)
                .and_then(|parent| self.create_popup(g, qh, info, parent, serial.clone()));
            match created {
                Some(p) => self.popups.push(p),
                None => {
                    self.app.dismiss_popup(info.id);
                    break;
                }
            }
        }
    }

    fn create_popup(
        &self,
        g: &Globals,
        qh: &QueueHandle<Runtime>,
        info: &PopupInfo,
        parent: Rect,
        serial: Option<(WlSeat, u32)>,
    ) -> Option<PopupEntry> {
        let (parent_xdg, parent_grabbed): (Option<xdg_surface::XdgSurface>, bool) =
            match info.parent {
                Some(id) => {
                    let p = self.popups.iter().find(|p| p.id == id)?;
                    (Some(p.popup.xdg_surface().clone()), p.grabbed)
                }
                None => match &self.role {
                    Role::Toplevel(t) => (Some(t.xdg_surface().clone()), true),
                    Role::Layer(_) => (None, true),
                    Role::Lock(_) => return None,
                },
            };
        let spec = popup::spec(info.placement, info.rect, parent);
        let pos = positioner(g, &spec)?;
        let surface = g.compositor.create_surface(qh);
        let viewport = if self.fractional {
            g.viewporter
                .as_ref()
                .map(|v| v.get_viewport(&surface, qh, Ignore))
        } else {
            None
        };
        let popup =
            Popup::from_surface(parent_xdg.as_ref(), &pos, qh, surface.clone(), &g.xdg).ok()?;
        if info.parent.is_none() {
            if let Role::Layer(l) = &self.role {
                l.get_popup(popup.xdg_popup());
            }
        }
        let m = info.margin.round() as i32;
        popup
            .xdg_surface()
            .set_window_geometry(m, m, spec.size.0, spec.size.1);
        set_input_region(g, &surface, info, spec.size);
        // A grab makes the compositor close the menu on clicks elsewhere;
        // it needs the serial of the click or key that opened it.
        let mut grabbed = false;
        if !info.passive && parent_grabbed {
            if let Some((seat, serial)) = serial {
                popup.xdg_popup().grab(&seat, serial);
                grabbed = true;
            }
        }
        surface.commit();
        Some(PopupEntry {
            id: info.id,
            parent: info.parent,
            canvas: Canvas::new(surface, viewport, None),
            popup,
            spec,
            rect: info.rect,
            margin: info.margin,
            configured: false,
            grabbed,
        })
    }
}

/// Logical size of a popup's window geometry.
fn popup_size(info: &PopupInfo) -> (i32, i32) {
    (
        (info.rect.w.round() as i32).max(1),
        (info.rect.h.round() as i32).max(1),
    )
}

fn positioner(g: &Globals, spec: &Spec) -> Option<XdgPositioner> {
    let p = XdgPositioner::new(&g.xdg).ok()?;
    p.set_size(spec.size.0, spec.size.1);
    let (x, y, w, h) = spec.anchor_rect;
    p.set_anchor_rect(x, y, w, h);
    p.set_anchor(match spec.anchor {
        Edge::None => XdgAnchor::None,
        Edge::TopLeft => XdgAnchor::TopLeft,
        Edge::BottomLeft => XdgAnchor::BottomLeft,
        Edge::TopRight => XdgAnchor::TopRight,
        Edge::BottomRight => XdgAnchor::BottomRight,
    });
    p.set_gravity(match spec.gravity {
        Edge::None => Gravity::None,
        Edge::TopLeft => Gravity::TopLeft,
        Edge::BottomLeft => Gravity::BottomLeft,
        Edge::TopRight => Gravity::TopRight,
        Edge::BottomRight => Gravity::BottomRight,
    });
    p.set_offset(spec.offset.0, spec.offset.1);
    let mut adjust = ConstraintAdjustment::empty();
    if spec.adjust.flip_x {
        adjust |= ConstraintAdjustment::FlipX;
    }
    if spec.adjust.flip_y {
        adjust |= ConstraintAdjustment::FlipY;
    }
    if spec.adjust.slide_x {
        adjust |= ConstraintAdjustment::SlideX;
    }
    if spec.adjust.slide_y {
        adjust |= ConstraintAdjustment::SlideY;
    }
    p.set_constraint_adjustment(adjust);
    Some(p)
}

/// Popups take input on their content only, so a click on the shadow
/// counts as a click outside; tooltips take none at all.
fn set_input_region(g: &Globals, surface: &WlSurface, info: &PopupInfo, size: (i32, i32)) {
    let Ok(region) = Region::new(&g.compositor) else {
        return;
    };
    if !info.passive {
        let m = info.margin.round() as i32;
        region.add(m, m, size.0, size.1);
    }
    surface.set_input_region(Some(region.wl_region()));
}

/// Size request of a layer surface: 0 along the axes it stretches on.
fn layer_request(desc: &LayerDesc, size: Size) -> (u32, u32) {
    let a = desc.anchor;
    let w = if a.left && a.right {
        0
    } else {
        size.w.round().max(1.0) as u32
    };
    let h = if a.top && a.bottom {
        0
    } else {
        size.h.round().max(1.0) as u32
    };
    (w, h)
}

fn wlr_anchor(e: Edges) -> Anchor {
    let mut a = Anchor::empty();
    if e.top {
        a |= Anchor::TOP;
    }
    if e.bottom {
        a |= Anchor::BOTTOM;
    }
    if e.left {
        a |= Anchor::LEFT;
    }
    if e.right {
        a |= Anchor::RIGHT;
    }
    a
}

/// Logical size of an output: what xdg-output reports, otherwise the
/// current mode divided by the scale, turned for rotated outputs.
pub(super) fn logical_size(info: &SctkOutput) -> Size {
    if let Some((w, h)) = info.logical_size {
        return Size::new(w as f32, h as f32);
    }
    let Some(mode) = info.modes.iter().find(|m| m.current) else {
        return Size::ZERO;
    };
    let scale = info.scale_factor.max(1) as f32;
    let (w, h) = (
        mode.dimensions.0 as f32 / scale,
        mode.dimensions.1 as f32 / scale,
    );
    match info.transform {
        Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270 => {
            Size::new(h, w)
        }
        _ => Size::new(w, h),
    }
}

impl Runtime {
    pub(super) fn handle_at(&self, index: usize) -> Option<Window> {
        let slot = self.windows.get(index)?;
        slot.entry.as_ref()?;
        Some(Window {
            index: index as u32,
            generation: slot.generation,
        })
    }

    pub(super) fn entry(&self, w: Window) -> Option<&WinEntry> {
        self.windows
            .get(w.index as usize)
            .filter(|s| s.generation == w.generation)
            .and_then(|s| s.entry.as_deref())
    }

    pub(super) fn entry_mut(&mut self, w: Window) -> Option<&mut WinEntry> {
        self.windows
            .get_mut(w.index as usize)
            .filter(|s| s.generation == w.generation)
            .and_then(|s| s.entry.as_deref_mut())
    }

    fn output_by_id(&self, id: u32) -> Option<WlOutput> {
        self.g
            .outputs
            .outputs()
            .find(|o| self.g.outputs.info(o).is_some_and(|i| i.id == id))
    }

    /// Integer scale to start with before the compositor says where the
    /// window is: the largest of all outputs.
    fn initial_int_scale(&self) -> i32 {
        self.g
            .outputs
            .outputs()
            .filter_map(|o| self.g.outputs.info(&o).map(|i| i.scale_factor))
            .max()
            .unwrap_or(1)
            .max(1)
    }

    pub(super) fn create_window(
        &mut self,
        desc: WindowDesc,
        build: impl FnOnce(&mut App),
    ) -> Result<Window, Error> {
        // Everything that can fail goes first, before any object exists.
        let output = match &desc.kind {
            WindowKind::Toplevel => None,
            WindowKind::Layer(l) => {
                if self.g.layer_shell.is_none() {
                    return Err(Error::Unsupported("wlr-layer-shell"));
                }
                match l.output {
                    Some(id) => Some(self.output_by_id(id).ok_or(Error::UnknownOutput(id))?),
                    None => None,
                }
            }
            WindowKind::Lock { output } => {
                let o = self
                    .output_by_id(*output)
                    .ok_or(Error::UnknownOutput(*output))?;
                if self.lock.is_none() {
                    let lock = self
                        .g
                        .session_lock
                        .lock(&self.qh)
                        .map_err(|_| Error::Unsupported("ext-session-lock"))?;
                    self.lock = Some(lock);
                }
                Some(o)
            }
        };
        let fractional = self.g.viewporter.is_some() && self.g.fractional.is_some();
        let int_scale = if fractional {
            1
        } else {
            self.initial_int_scale()
        };
        let mut app =
            App::new(self.theme.clone(), desc.size, int_scale as f32).ok_or(Error::Frame)?;
        let lock = matches!(desc.kind, WindowKind::Lock { .. });
        app.set_native_popups(!lock);
        app.set_native_dnd(self.g.data_manager.is_some() && !lock);
        self.data.seed(&mut app);
        build(&mut app);
        app.repaint_all();

        let surface = self.g.compositor.create_surface(&self.qh);
        let (viewport, fraction) = match (&self.g.viewporter, &self.g.fractional) {
            (Some(v), Some(f)) => (
                Some(v.get_viewport(&surface, &self.qh, Ignore)),
                Some(f.get_fractional_scale(&surface, &self.qh, super::handlers::ScaleData)),
            ),
            _ => (None, None),
        };
        let canvas = Canvas::new(surface.clone(), viewport, fraction);
        let mut wants_active = false;
        let mut layer = None;
        let role = match desc.kind {
            WindowKind::Toplevel => {
                let t = self.g.xdg.create_window(
                    surface.clone(),
                    WindowDecorations::RequestServer,
                    &self.qh,
                );
                t.set_title(sendable_title(&desc.title));
                t.set_app_id(desc.app_id.clone());
                if let Some(min) = desc.min_size {
                    t.set_min_size(Some((min.w.round() as u32, min.h.round() as u32)));
                }
                t.commit();
                Role::Toplevel(t)
            }
            WindowKind::Layer(l) => {
                let shell = self
                    .g
                    .layer_shell
                    .as_ref()
                    .ok_or(Error::Unsupported("wlr-layer-shell"))?;
                let wlr = match l.layer {
                    Layer::Background => WlrLayer::Background,
                    Layer::Bottom => WlrLayer::Bottom,
                    Layer::Top => WlrLayer::Top,
                    Layer::Overlay => WlrLayer::Overlay,
                };
                let s = shell.create_layer_surface(
                    &self.qh,
                    surface.clone(),
                    wlr,
                    Some(l.namespace.clone()),
                    output.as_ref(),
                );
                s.set_anchor(wlr_anchor(l.anchor));
                let (w, h) = layer_request(&l, desc.size);
                s.set_size(w, h);
                s.set_exclusive_zone(l.exclusive_zone);
                s.set_margin(l.margin.top, l.margin.right, l.margin.bottom, l.margin.left);
                s.set_keyboard_interactivity(match l.keyboard {
                    KeyboardMode::None => KeyboardInteractivity::None,
                    KeyboardMode::Exclusive => KeyboardInteractivity::Exclusive,
                    KeyboardMode::OnDemand => KeyboardInteractivity::OnDemand,
                });
                // Without keyboard focus a bar would look inactive for
                // good; it counts as active instead.
                wants_active = l.keyboard == KeyboardMode::None;
                s.commit();
                layer = Some(l);
                Role::Layer(s)
            }
            WindowKind::Lock { .. } => {
                let (Some(lock), Some(o)) = (&self.lock, &output) else {
                    return Err(Error::Unsupported("ext-session-lock"));
                };
                Role::Lock(lock.create_lock_surface(surface.clone(), o, &self.qh))
            }
        };
        let now = Instant::now();
        let entry = WinEntry {
            app,
            title: desc.title.clone(),
            popups: Vec::new(),
            canvas,
            role,
            layer,
            desired: desc.size,
            configured: false,
            constrained: false,
            int_scale,
            fractional,
            active: false,
            wants_active,
            output,
            blink: Blink::new(now),
            blink_deadline: None,
            on_action: None,
            on_close: None,
            on_state: None,
            reported: None,
            suspended: false,
            fullscreen: false,
            maximized: false,
            on_focus: None,
            on_hover: None,
            stats: WindowStats::default(),
            guard: None,
            opaque: None,
            foreign_parent: None,
        };
        let is_toplevel = entry.is_toplevel();
        let w = self.insert_window(entry);
        if is_toplevel {
            if let (Some(token), Some(a)) = (self.token.take(), &self.g.activation) {
                a.activate::<Runtime>(&surface, token);
            }
        }
        self.refresh_outputs();
        Ok(w)
    }

    fn insert_window(&mut self, entry: WinEntry) -> Window {
        let entry = Some(Box::new(entry));
        if let Some(index) = self.windows.iter().position(|s| s.entry.is_none()) {
            let slot = &mut self.windows[index];
            slot.entry = entry;
            return Window {
                index: index as u32,
                generation: slot.generation,
            };
        }
        self.windows.push(WinSlot {
            generation: 0,
            entry,
        });
        Window {
            index: (self.windows.len() - 1) as u32,
            generation: 0,
        }
    }

    pub(super) fn remove_window(&mut self, w: Window) {
        let Some(slot) = self
            .windows
            .get_mut(w.index as usize)
            .filter(|s| s.generation == w.generation && s.entry.is_some())
        else {
            return;
        };
        let entry = slot.entry.take();
        slot.generation = slot.generation.wrapping_add(1);
        if let Some(seat) = &mut self.seat {
            seat.forget(w);
        }
        self.data.forget(w);
        self.held.retain(|(h, _)| *h != w);
        drop(entry);
    }

    /// Find the window and popup a surface belongs to.
    pub(super) fn locate(&self, surface: &WlSurface) -> Option<(Window, Option<WidgetId>)> {
        self.windows.iter().enumerate().find_map(|(i, s)| {
            let e = s.entry.as_ref()?;
            let w = Window {
                index: i as u32,
                generation: s.generation,
            };
            if e.surface() == surface {
                return Some((w, None));
            }
            e.popups
                .iter()
                .find(|p| &p.canvas.surface == surface)
                .map(|p| (w, Some(p.id)))
        })
    }

    /// Surface coordinates of a window or one of its popups in window
    /// coordinates.
    pub(super) fn to_window(&self, w: Window, popup: Option<WidgetId>, pos: (f64, f64)) -> Point {
        let (x, y) = (pos.0 as f32, pos.1 as f32);
        let origin = popup
            .and_then(|id| {
                let e = self.entry(w)?;
                let p = e.popups.iter().find(|p| p.id == id)?;
                Some((p.rect.x - p.margin, p.rect.y - p.margin))
            })
            .unwrap_or((0.0, 0.0));
        Point::new(origin.0 + x, origin.1 + y)
    }

    pub(super) fn configure_toplevel(
        &mut self,
        surface: &WlSurface,
        size: (Option<u32>, Option<u32>),
        activated: bool,
        constrained: bool,
        flags: (bool, bool, bool),
    ) {
        let Some((w, None)) = self.locate(surface) else {
            return;
        };
        let now = Instant::now();
        let Some(e) = self.entry_mut(w) else {
            return;
        };
        let s = Size::new(
            size.0.map_or(e.desired.w, |v| v as f32),
            size.1.map_or(e.desired.h, |v| v as f32),
        );
        e.constrained = constrained;
        (e.suspended, e.fullscreen, e.maximized) = flags;
        e.wants_active = activated;
        e.configured = true;
        e.app.handle(Event::Resize { w: s.w, h: s.h }, now);
        self.refresh_outputs();
    }

    pub(super) fn configure_layer(&mut self, surface: &WlSurface, size: (u32, u32)) {
        let Some((w, None)) = self.locate(surface) else {
            return;
        };
        let now = Instant::now();
        let Some(e) = self.entry_mut(w) else {
            return;
        };
        let pick = |v: u32, fallback: f32| if v == 0 { fallback } else { v as f32 };
        let s = Size::new(pick(size.0, e.desired.w), pick(size.1, e.desired.h));
        e.configured = true;
        e.app.handle(Event::Resize { w: s.w, h: s.h }, now);
        self.refresh_outputs();
    }

    pub(super) fn configure_lock(&mut self, surface: &WlSurface, size: (u32, u32)) {
        let Some((w, None)) = self.locate(surface) else {
            return;
        };
        let now = Instant::now();
        let Some(e) = self.entry_mut(w) else {
            return;
        };
        e.configured = true;
        e.app.handle(
            Event::Resize {
                w: size.0.max(1) as f32,
                h: size.1.max(1) as f32,
            },
            now,
        );
    }

    /// Popups may be as large as the output a window is on; popups of
    /// layer surfaces also have to stay on it by themselves.
    pub(super) fn refresh_outputs(&mut self) {
        let infos: Vec<(WlOutput, SctkOutput)> = self
            .g
            .outputs
            .outputs()
            .filter_map(|o| self.g.outputs.info(&o).map(|i| (o, i)))
            .collect();
        for e in self
            .windows
            .iter_mut()
            .filter_map(|s| s.entry.as_deref_mut())
        {
            let on = e
                .output
                .as_ref()
                .and_then(|o| infos.iter().find(|(x, _)| x == o))
                .or_else(|| {
                    let entered = e
                        .canvas
                        .surface
                        .data::<SurfaceData<()>>()
                        .and_then(|d| d.outputs().next());
                    entered.and_then(|o| infos.iter().find(|(x, _)| *x == o))
                })
                .or(infos.first());
            let Some((_, info)) = on else {
                continue;
            };
            let size = logical_size(info);
            if size.w <= 0.0 || size.h <= 0.0 {
                continue;
            }
            let z = e.app.content_zoom();
            let size = Size::new(size.w / z, size.h / z);
            e.app.set_popup_limit(size);
            if let Some(desc) = &e.layer {
                let bounds = popup::layer_bounds(size, e.app.size(), desc.anchor, desc.margin);
                e.app.set_popup_bounds(Some(bounds));
            }
        }
    }

    /// Redeem a caller's xdg-activation token for an existing window.
    pub fn activate_with_token(&self, w: Window, token: String) {
        if let (Some(a), Some(e)) = (&self.g.activation, self.entry(w)) {
            a.activate::<Runtime>(e.surface(), token);
        }
    }

    /// Ask for the window to be brought forward, which needs an activation
    /// token from the compositor.
    pub(super) fn request_activation(&mut self, w: Window) {
        let Some(activation) = &self.g.activation else {
            return;
        };
        let Some(e) = self.entry(w) else {
            return;
        };
        let seat_and_serial = self
            .seat
            .as_ref()
            .and_then(|s| s.serial.map(|n| (s.seat.clone(), n)));
        activation.request_token(
            &self.qh,
            smithay_client_toolkit::activation::RequestData {
                app_id: None,
                seat_and_serial,
                surface: Some(e.surface().clone()),
                udata: (),
            },
        );
    }

    /// Everything that follows a batch of events: callbacks, popups,
    /// frames, the cursor and the input method.
    pub(super) fn after_dispatch(&mut self) {
        let now = Instant::now();
        self.release_held(now);
        for _ in 0..MAX_ROUNDS {
            let mut ran = false;
            for i in 0..self.windows.len() {
                if let Some(w) = self.handle_at(i) {
                    ran |= self.update_window(w, now);
                }
            }
            if !ran {
                break;
            }
        }
        self.animation_tick = false;
        let serial = self
            .seat
            .as_ref()
            .and_then(|s| s.serial.map(|n| (s.seat.clone(), n)));
        for i in 0..self.windows.len() {
            if let Some(w) = self.handle_at(i) {
                self.present(w, now, serial.clone());
            }
        }
        self.update_cursor();
        self.sync_text_input();
        // A full socket buffer flushes on the next iteration.
        self.conn.flush().ok();
    }

    /// Focus, timers and callbacks of one window; returns whether
    /// application code ran, which may have changed any window.
    fn update_window(&mut self, w: Window, now: Instant) -> bool {
        let Some(e) = self.entry_mut(w) else {
            return false;
        };
        let active = e.configured && e.wants_active;
        let mut opened = String::new();
        if active != e.active {
            if active && e.app.theme().speak {
                let title = match e.role {
                    Role::Toplevel(_) => e.title.as_str(),
                    _ => "",
                };
                opened = crate::speech::join([title, &*e.app.labels_aloud()]);
            }
            e.active = active;
            e.blink.reset(now);
            e.app.handle(Event::WindowFocus(active), now);
        }
        if e.app.animating() || e.app.next_deadline().is_some_and(|t| t <= now) {
            e.app.tick(now);
        }
        let state = e.state();
        let state_changed = e.configured && e.reported != Some(state);
        if state_changed {
            e.reported = Some(state);
        }
        let actions = e.app.take_actions();
        let on_state = if state_changed {
            e.on_state.take()
        } else {
            None
        };
        let copied = e.app.take_copied();
        let primary = e.app.take_primary();
        let drag = e.app.take_drag_start();
        let mut ran = false;
        if !actions.is_empty() {
            if let Some(mut f) = e.on_action.take() {
                for a in actions {
                    f(self, a);
                }
                if let Some(e) = self.entry_mut(w) {
                    e.on_action.get_or_insert(f);
                }
                ran = true;
            }
        }
        // After the actions, because they change what there is to read.
        let words = self.entry_mut(w).and_then(|e| e.app.take_words());
        self.say(crate::speech::join([&*opened, &*words.unwrap_or_default()]));
        if let Some(copied) = copied {
            self.offer_clipboard(copied);
        }
        if let Some(text) = primary {
            self.offer_primary(text);
        }
        if let Some(payload) = drag {
            self.start_drag(w, payload);
            ran = true;
        }
        if let Some(mut f) = on_state {
            f(self, state);
            if let Some(e) = self.entry_mut(w) {
                e.on_state.get_or_insert(f);
            }
            ran = true;
        }
        if let Some(e) = self.entry_mut(w) {
            let running = e.active && e.app.wants_text_input();
            let (visible, next) = e.blink.state(now, running);
            e.app.set_caret_visible(visible);
            e.blink_deadline = next;
        }
        ran
    }

    /// Show what changed: new popup surfaces, then frames of the window
    /// and its popups as far as the compositor is ready for them.
    fn present(&mut self, w: Window, now: Instant, serial: Option<(WlSeat, u32)>) {
        let started = self.started;
        let Runtime {
            pool,
            qh,
            format,
            windows,
            g,
            fatal,
            animation_tick,
            ..
        } = self;
        let Some(e) = windows
            .get_mut(w.index as usize)
            .filter(|s| s.generation == w.generation)
            .and_then(|s| s.entry.as_deref_mut())
        else {
            return;
        };
        if !e.configured {
            return;
        }
        if e.active && e.app.capturing_shortcut() {
            if e.guard.is_none() {
                if let (Some(manager), Some(seat)) = (&g.shortcuts, &self.seat) {
                    e.guard =
                        Some(manager.inhibit_shortcuts(&e.canvas.surface, &seat.seat, qh, Ignore));
                }
            }
        } else if let Some(guard) = e.guard.take() {
            guard.destroy();
        }
        e.sync_popups(g, qh, serial);
        let count = |stats: &mut WindowStats, bytes: usize| {
            stats
                .first_commit
                .get_or_insert(now.saturating_duration_since(started));
            stats.frames += 1;
            stats.damage_bytes += bytes as u64;
            stats.last_damage_bytes = bytes as u64;
        };
        let scale = if e.fractional { 1 } else { e.int_scale };
        if e.app.needs_frame() {
            let (fw, fh) = (e.app.frame().width(), e.app.frame().height());
            if e.canvas.ready(pool, fw, fh) {
                let damage = e.app.render();
                if !damage.is_empty() {
                    let size = e.app.surface_size();
                    let logical = (size.w.round() as i32, size.h.round() as i32);
                    e.canvas.scale_to(logical, scale);
                    if e.opaque != Some(logical) && e.app.theme().palette.window.a == u8::MAX {
                        if let Ok(region) = Region::new(&g.compositor) {
                            region.add(0, 0, logical.0, logical.1);
                            e.canvas.surface.set_opaque_region(Some(region.wl_region()));
                            e.opaque = Some(logical);
                        }
                    }
                    match e.canvas.present(pool, *format, qh, e.app.frame(), &damage) {
                        Ok(Some(bytes)) => {
                            e.canvas.surface.commit();
                            count(&mut e.stats, bytes);
                        }
                        // The damage is gone from the kit; the next frame
                        // has to paint everything.
                        Ok(None) => e.app.repaint_all(),
                        Err(err) => {
                            fatal.get_or_insert(err);
                            return;
                        }
                    }
                }
            }
        }
        if e.app.animating() && !e.canvas.frame_pending {
            *animation_tick = true;
        }
        if !e.canvas.mapped {
            return;
        }
        for p in &mut e.popups {
            if !p.configured || !e.app.popup_needs_frame(p.id) {
                continue;
            }
            let Some((fw, fh)) = e.app.popup_frame(p.id).map(|f| (f.width(), f.height())) else {
                continue;
            };
            if !p.canvas.ready(pool, fw, fh) {
                continue;
            }
            let damage = e.app.render_popup(p.id);
            let Some(frame) = e.app.popup_frame(p.id) else {
                continue;
            };
            if damage.is_empty() {
                continue;
            }
            let r = p.rect.inflate(p.margin);
            p.canvas
                .scale_to((r.w.round() as i32, r.h.round() as i32), scale);
            match p.canvas.present(pool, *format, qh, frame, &damage) {
                Ok(Some(bytes)) => {
                    p.canvas.surface.commit();
                    count(&mut e.stats, bytes);
                }
                Ok(None) => {}
                Err(err) => {
                    fatal.get_or_insert(err);
                    return;
                }
            }
        }
    }
}

/// The longest title sent to the compositor, in bytes.
const TITLE_BYTES: usize = 1024;

/// `title`, cut to what a Wayland message can carry. A message holds at
/// most 4096 bytes; a longer title made the compositor end the connection
/// and with it the program. A terminal takes its title from what runs in
/// it, so one escape sequence was enough to close the window.
fn sendable_title(title: &str) -> &str {
    if title.len() <= TITLE_BYTES {
        return title;
    }
    let mut end = TITLE_BYTES;
    while !title.is_char_boundary(end) {
        end -= 1;
    }
    &title[..end]
}

#[cfg(test)]
mod title_tests {
    use super::*;

    #[test]
    fn a_title_fits_into_one_message() {
        assert_eq!(sendable_title("Komet"), "Komet");
        let long = "T".repeat(100_000);
        assert_eq!(sendable_title(&long).len(), TITLE_BYTES);
        // Never in the middle of a character.
        let umlauts = "ä".repeat(3_000);
        let cut = sendable_title(&umlauts);
        assert!(cut.len() <= TITLE_BYTES && cut.len() + 2 > TITLE_BYTES);
        assert!(cut.chars().all(|c| c == 'ä'));
        let odd = format!("x{}", "日".repeat(2_000));
        assert!(sendable_title(&odd).len() <= TITLE_BYTES);
    }
}
