// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Smithay protocol handlers.

use smithay::backend::renderer::utils::on_commit_buffer_handler;
use smithay::delegate_dispatch2;
use smithay::desktop::{
    find_popup_root_surface, get_popup_toplevel_coords, layer_map_for_output, LayerSurface,
    PopupKind, WindowSurfaceType,
};
use smithay::input::pointer::CursorImageStatus;
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::output::Output;
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecoMode;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::protocol::{wl_buffer, wl_output, wl_seat, wl_surface::WlSurface};
use smithay::reexports::wayland_server::{Client, Resource};
use smithay::utils::Serial;
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    get_parent, is_sync_subsurface, with_states, CompositorClientState, CompositorHandler,
    CompositorState,
};
use smithay::wayland::fractional_scale::FractionalScaleHandler;
use smithay::wayland::output::OutputHandler;
use smithay::wayland::selection::data_device::{
    set_data_device_focus, DataDeviceHandler, DataDeviceState, WaylandDndGrabHandler,
};
use smithay::wayland::selection::primary_selection::{
    set_primary_focus, PrimarySelectionHandler, PrimarySelectionState,
};
use smithay::wayland::selection::SelectionHandler;
use smithay::wayland::shell::wlr_layer::{
    Layer, LayerSurface as WlrLayerSurface, LayerSurfaceData, WlrLayerShellHandler,
    WlrLayerShellState,
};
use smithay::wayland::shell::xdg::decoration::XdgDecorationHandler;
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
};
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::input::dnd::{DnDGrab, DndGrabHandler, GrabType, Source};
use smithay::input::pointer::Focus;
use smithay::input::tablet::TabletSeatHandler;
use tracing::{debug, warn};

use crate::focus::KeyboardFocus;
use crate::state::{ClientState, Comp};

impl CompositorHandler for Comp {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        // Every client is inserted with `ClientState`; the fallback only
        // guards against a future code path forgetting that.
        static FALLBACK: std::sync::OnceLock<CompositorClientState> = std::sync::OnceLock::new();
        if let Some(d) = client.get_data::<smithay::xwayland::XWaylandClientData>() {
            return &d.compositor_state;
        }
        client
            .get_data::<ClientState>()
            .map(|d| &d.compositor_state)
            .unwrap_or_else(|| FALLBACK.get_or_init(CompositorClientState::default))
    }

    fn commit(&mut self, surface: &WlSurface) {
        let _scope = crate::perf::Scope::new(crate::perf::Part::Commit);
        self.commit_inner(surface);
    }
}

impl Comp {
    fn commit_inner(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        // Upload the new content now: the buffer is read exactly once, with
        // its damage, and the render pass only composites.
        if !is_sync_subsurface(surface) {
            crate::backend::early_import(self, surface);
        }
        if self.lock_surface_committed(surface) {
            return;
        }

        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        if !is_sync_subsurface(surface) {
            if let Some(id) = self.window_for_surface(&root) {
                if let Some(info) = self.windows.get(&id) {
                    info.window.on_commit();
                }
                if &root == surface {
                    self.window_committed(id);
                }
                self.redraw_window(id);
            }
        }

        self.popups.commit(surface);
        if let Some(PopupKind::Xdg(popup)) = self.popups.find_popup(surface) {
            if !popup.is_initial_configure_sent() {
                if let Err(e) = popup.send_configure() {
                    warn!("initial popup configure failed: {e:?}");
                }
            }
        }
        // Content of a popup, or of a surface inside one.
        if let Some(popup) = self.popups.find_popup(&root) {
            self.redraw_popup(&popup);
        }

        self.layer_committed(surface);

        // Menus and tooltips of X11 apps are not managed windows.
        if self
            .x11_overrides
            .iter()
            .any(|w| crate::window::WindowExt::surface(w).as_ref() == Some(&root))
        {
            crate::backend::queue_redraw_all(self);
        }

        if matches!(&self.cursor_status, CursorImageStatus::Surface(s) if *s == root)
            || self.dnd_icon.as_ref() == Some(&root)
        {
            self.redraw_pointer_outputs();
        }
    }
}

impl Comp {
    /// Draw again where a popup of a window or of a shell surface is.
    fn redraw_popup(&mut self, popup: &PopupKind) {
        let Ok(root) = find_popup_root_surface(popup) else {
            return;
        };
        if let Some(id) = self.window_for_surface(&root) {
            self.redraw_window(id);
            return;
        }
        let output = self
            .space
            .outputs()
            .find(|o| {
                layer_map_for_output(o)
                    .layer_for_surface(&root, WindowSurfaceType::TOPLEVEL)
                    .is_some()
            })
            .cloned();
        if let Some(output) = output {
            crate::backend::queue_redraw(self, &output);
        }
    }

    fn layer_committed(&mut self, surface: &WlSurface) {
        let Some(output) = self
            .space
            .outputs()
            .find(|o| {
                layer_map_for_output(o)
                    .layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
                    .is_some()
            })
            .cloned()
        else {
            return;
        };
        let initial_sent = with_states(surface, |states| {
            states
                .data_map
                .get::<LayerSurfaceData>()
                .and_then(|d| d.lock().ok().map(|d| d.initial_configure_sent))
                .unwrap_or(true)
        });
        let changed = {
            let mut map = layer_map_for_output(&output);
            let changed = map.arrange();
            if !initial_sent {
                if let Some(layer) = map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL) {
                    layer.layer_surface().send_configure();
                }
            }
            changed
        };
        if changed {
            self.relayout(&output.name());
        }
        self.offer_layer_focus(surface, &output);
        self.update_layer_focus();
        crate::backend::queue_redraw(self, &output);
    }
}

impl BufferHandler for Comp {
    fn buffer_destroyed(&mut self, _buffer: &wl_buffer::WlBuffer) {}
}

impl ShmHandler for Comp {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl XdgShellHandler for Comp {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        self.add_window(smithay::desktop::Window::new_wayland_window(surface));
    }

    /// Dialogs of another process (the file chooser of the portal) name
    /// their parent through xdg-foreign, often only once they are open.
    fn parent_changed(&mut self, surface: ToplevelSurface) {
        self.keep_over_parent(surface.wl_surface());
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self.window_for_surface(surface.wl_surface()) {
            crate::backend::snapshot_closing(self, id);
            self.remove_window(id);
        }
    }

    fn popup_destroyed(&mut self, _surface: PopupSurface) {
        // Its parent may have nothing to draw; the place has to clear.
        crate::backend::queue_redraw_all(self);
        // A list that belongs to a menu gives the keyboard back to it. The
        // grab allows that once the list is really gone.
        self.lh.insert_idle(|comp| {
            let menu = comp.seat.get_pointer().and_then(|p| {
                p.with_grab(|_, grab| grab.downcast_ref::<crate::menu::MenuGrab>()?.menu())
                    .flatten()
            });
            if let (Some(menu), Some(keyboard)) = (menu, comp.seat.get_keyboard()) {
                let serial = smithay::utils::SERIAL_COUNTER.next_serial();
                keyboard.set_focus(comp, Some(menu), serial);
            }
        });
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        self.unconstrain_popup(&surface);
        if let Err(e) = self.popups.track_popup(PopupKind::Xdg(surface)) {
            warn!("cannot track popup: {e}");
        }
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_geometry();
            state.positioner = positioner;
        });
        self.unconstrain_popup(&surface);
        surface.send_repositioned(token);
    }

    /// A menu takes the input: keys go to it, and a click outside the
    /// client's surfaces dismisses the whole chain of popups.
    fn grab(&mut self, surface: PopupSurface, seat: wl_seat::WlSeat, serial: Serial) {
        use smithay::desktop::{PopupKeyboardGrab, PopupUngrabStrategy};
        let Some(seat) = Seat::<Comp>::from_resource(&seat) else {
            return;
        };
        let kind = PopupKind::Xdg(surface);
        let Ok(root) = find_popup_root_surface(&kind) else {
            return;
        };
        let Ok(mut grab) = self.popups.grab_popup(root.into(), kind, &seat, serial) else {
            return;
        };
        if let Some(keyboard) = seat.get_keyboard() {
            if keyboard.is_grabbed()
                && !(keyboard.has_grab(serial)
                    || keyboard.has_grab(grab.previous_serial().unwrap_or(serial)))
            {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            keyboard.set_focus(self, grab.current_grab(), serial);
            keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
        }
        if let Some(pointer) = seat.get_pointer() {
            if pointer.is_grabbed()
                && !(pointer.has_grab(serial)
                    || pointer.has_grab(grab.previous_serial().unwrap_or_else(|| grab.serial())))
            {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            pointer.set_grab(
                self,
                crate::menu::MenuGrab::new(grab, serial),
                serial,
                Focus::Keep,
            );
        }
    }

    /// A client that draws its own title bar asks to be moved.
    fn move_request(&mut self, surface: ToplevelSurface, _seat: wl_seat::WlSeat, _serial: Serial) {
        if !self.pointer_button_down() {
            return;
        }
        if let Some(id) = self.window_for_surface(surface.wl_surface()) {
            let pos = self.pointer_location();
            self.start_move(id, pos, true);
        }
    }

    /// A client that draws its own frame asks to be resized at an edge.
    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        _seat: wl_seat::WlSeat,
        _serial: Serial,
        edges: xdg_toplevel::ResizeEdge,
    ) {
        use xdg_toplevel::ResizeEdge as E;
        if !self.pointer_button_down() {
            return;
        }
        let Some(id) = self.window_for_surface(surface.wl_surface()) else {
            return;
        };
        let edges = crate::drag::Edges {
            left: matches!(edges, E::Left | E::TopLeft | E::BottomLeft),
            right: matches!(edges, E::Right | E::TopRight | E::BottomRight),
            top: matches!(edges, E::Top | E::TopLeft | E::TopRight),
            bottom: matches!(edges, E::Bottom | E::BottomLeft | E::BottomRight),
        };
        let pos = self.pointer_location();
        self.start_resize(id, edges, pos);
    }

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self.window_for_surface(surface.wl_surface()) {
            self.set_maximized(id, true);
        } else if surface.is_initial_configure_sent() {
            surface.send_configure();
        }
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self.window_for_surface(surface.wl_surface()) {
            self.set_maximized(id, false);
        }
    }

    fn fullscreen_request(
        &mut self,
        surface: ToplevelSurface,
        _output: Option<wl_output::WlOutput>,
    ) {
        if let Some(id) = self.window_for_surface(surface.wl_surface()) {
            self.set_fullscreen(id, true);
        } else if surface.is_initial_configure_sent() {
            surface.send_configure();
        }
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self.window_for_surface(surface.wl_surface()) {
            self.set_fullscreen(id, false);
        }
    }

    fn minimize_request(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self.window_for_surface(surface.wl_surface()) {
            self.minimize(id);
        }
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self.window_for_surface(surface.wl_surface()) {
            self.refresh_title(id);
        }
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self.window_for_surface(surface.wl_surface()) {
            self.refresh_title(id);
        }
    }
}

impl Comp {
    /// Moves and resizes asked for by clients only start while a button is
    /// held, like the press on a title bar they answer to.
    fn pointer_button_down(&self) -> bool {
        self.buttons_down > 0
    }

    fn unconstrain_popup(&self, popup: &PopupSurface) {
        let Ok(root) = find_popup_root_surface(&PopupKind::Xdg(popup.clone())) else {
            return;
        };
        let Some(id) = self.window_for_surface(&root) else {
            return;
        };
        let Some(info) = self.windows.get(&id) else {
            return;
        };
        let Some((_, client, _)) = info.frame else {
            return;
        };
        let Some(output) = self.output_by_name(&info.output) else {
            return;
        };
        let Some(out) = self.output_rect(&output) else {
            return;
        };
        let geo = info.window.geometry();
        // Target relative to the parent's window geometry origin.
        let mut target = smithay::utils::Rectangle::<i32, smithay::utils::Logical>::new(
            (out.x, out.y).into(),
            (out.w, out.h).into(),
        );
        target.loc -= get_popup_toplevel_coords(&PopupKind::Xdg(popup.clone()));
        target.loc -= (client.x, client.y).into();
        target.loc += geo.loc;
        popup.with_pending_state(|state| {
            state.geometry = state.positioner.get_unconstrained_geometry(target);
        });
    }
}

impl smithay::wayland::xdg_foreign::XdgForeignHandler for Comp {
    fn xdg_foreign_state(&mut self) -> &mut smithay::wayland::xdg_foreign::XdgForeignState {
        &mut self.xdg_foreign_state
    }
}

impl XdgDecorationHandler for Comp {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        // Server side decorations are the default of the desktop.
        toplevel.with_pending_state(|state| state.decoration_mode = Some(DecoMode::ServerSide));
        self.decoration_mode_changed(&toplevel);
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, mode: DecoMode) {
        toplevel.with_pending_state(|state| state.decoration_mode = Some(mode));
        self.decoration_mode_changed(&toplevel);
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|state| state.decoration_mode = Some(DecoMode::ServerSide));
        self.decoration_mode_changed(&toplevel);
    }

    fn decoration_destroyed(&mut self, toplevel: ToplevelSurface) {
        // Without the decoration object the client draws its own frame.
        toplevel.with_pending_state(|state| state.decoration_mode = None);
        self.decoration_mode_changed(&toplevel);
    }
}

impl Comp {
    fn decoration_mode_changed(&mut self, toplevel: &ToplevelSurface) {
        match self.window_for_surface(toplevel.wl_surface()) {
            Some(id) => {
                let output = self.windows.get(&id).map(|i| i.output.clone());
                if let Some(output) = output {
                    self.relayout(&output);
                }
            }
            None => {
                if toplevel.is_initial_configure_sent() {
                    toplevel.send_pending_configure();
                }
            }
        }
    }
}

impl WlrLayerShellHandler for Comp {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        output: Option<wl_output::WlOutput>,
        _layer: Layer,
        namespace: String,
    ) {
        let output = output.as_ref().and_then(Output::from_resource).or_else(|| {
            if namespace == crate::outputs::PANEL {
                self.main_output()
            } else {
                self.current_output()
            }
        });
        let Some(output) = output else {
            debug!("layer surface without any output, closing it");
            surface.send_close();
            return;
        };
        let mut map = layer_map_for_output(&output);
        if let Err(e) = map.map_layer(&LayerSurface::new(surface, namespace)) {
            warn!("cannot map layer surface: {e}");
        }
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        let mut affected = None;
        for output in self.space.outputs() {
            let mut map = layer_map_for_output(output);
            let layer = map
                .layers()
                .find(|l| l.layer_surface() == &surface)
                .cloned();
            if let Some(layer) = layer {
                map.unmap_layer(&layer);
                affected = Some(output.clone());
            }
        }
        // A layer that got the keyboard by a click gives it back with its
        // role: its surface may live on for a moment, and the keyboard
        // would stay with something nobody sees.
        if self.layer_focus.as_ref() == Some(surface.wl_surface()) {
            self.layer_focus = None;
        }
        if let Some(output) = affected {
            self.relayout(&output.name());
            crate::backend::queue_redraw(self, &output);
        }
        self.update_layer_focus();
    }
}

impl SeatHandler for Comp {
    type KeyboardFocus = KeyboardFocus;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Comp> {
        &mut self.seat_state
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&KeyboardFocus>) {
        let client = focused.and_then(|f| self.dh.get_client(f.surface().id()).ok());
        set_data_device_focus(&self.dh, seat, client.clone());
        set_primary_focus(&self.dh, seat, client);
    }

    fn led_state_changed(&mut self, _seat: &Seat<Self>, leds: smithay::input::keyboard::LedState) {
        self.show_leds(leds);
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        self.cursor_status = image;
        self.redraw_pointer_outputs();
    }
}

impl smithay::wayland::pointer_constraints::PointerConstraintsHandler for Comp {
    fn new_constraint(
        &mut self,
        _surface: &WlSurface,
        _pointer: &smithay::input::pointer::PointerHandle<Self>,
    ) {
        // Becomes active once the pointer is over the surface (now or later).
        self.activate_pointer_constraint();
    }

    fn cursor_position_hint(
        &mut self,
        surface: &WlSurface,
        pointer: &smithay::input::pointer::PointerHandle<Self>,
        location: smithay::utils::Point<f64, smithay::utils::Logical>,
    ) {
        // Where a locked pointer should appear once the lock ends.
        let active =
            smithay::wayland::pointer_constraints::with_pointer_constraint(surface, pointer, |c| {
                c.is_some_and(|c| c.is_active())
            });
        if !active {
            return;
        }
        if let crate::input::Under::Surface(s, origin) = self.under(self.pointer_location()) {
            if &s == surface {
                self.pointer_pos = origin + location;
            }
        }
    }
}

impl TabletSeatHandler for Comp {
    type ToolFocus = WlSurface;
}

impl SelectionHandler for Comp {
    type SelectionUserData = crate::screenshot::ClipboardData;

    fn new_selection(
        &mut self,
        ty: smithay::wayland::selection::SelectionTarget,
        source: Option<smithay::wayland::selection::SelectionSource>,
        _seat: Seat<Self>,
    ) {
        // A Wayland client owns the selection now: offer it to X11.
        if let Some(xwm) = self.xwm.as_mut() {
            if let Err(e) = xwm.new_selection(ty, source.map(|s| s.mime_types())) {
                warn!("cannot hand the selection to X11: {e}");
            }
        }
    }

    fn send_selection(
        &mut self,
        ty: smithay::wayland::selection::SelectionTarget,
        mime_type: String,
        fd: std::os::fd::OwnedFd,
        _seat: Seat<Self>,
        user_data: &Self::SelectionUserData,
    ) {
        match user_data {
            crate::screenshot::ClipboardData::X11 => {
                if let Some(xwm) = self.xwm.as_mut() {
                    if let Err(e) = xwm.send_selection(ty, mime_type, fd) {
                        warn!("cannot read the X11 selection: {e}");
                    }
                }
            }
            data => self.send_clipboard(&mime_type, fd, data),
        }
    }
}

impl DataDeviceHandler for Comp {
    fn data_device_state(&mut self) -> &mut DataDeviceState {
        &mut self.data_device_state
    }
}

impl DndGrabHandler for Comp {
    fn dropped(
        &mut self,
        _target: Option<smithay::input::dnd::DndTarget<'_, Self>>,
        _validated: bool,
        _seat: Seat<Self>,
        _location: smithay::utils::Point<f64, smithay::utils::Logical>,
    ) {
        self.dnd_icon = None;
        self.redraw_pointer_outputs();
    }

    fn cancelled(
        &mut self,
        _seat: Seat<Self>,
        _location: smithay::utils::Point<f64, smithay::utils::Logical>,
    ) {
        self.dnd_icon = None;
        self.redraw_pointer_outputs();
    }
}

impl WaylandDndGrabHandler for Comp {
    fn dnd_requested<S: Source>(
        &mut self,
        source: S,
        icon: Option<WlSurface>,
        seat: Seat<Self>,
        serial: Serial,
        type_: GrabType,
    ) {
        let pointer = seat.get_pointer();
        match (type_, pointer.as_ref().and_then(|p| p.grab_start_data())) {
            (GrabType::Pointer, Some(start)) => {
                if let Some(pointer) = pointer {
                    self.dnd_icon = icon;
                    let grab = DnDGrab::new_pointer(&self.dh, start, source, seat);
                    pointer.set_grab(self, grab, serial, Focus::Keep);
                }
            }
            _ => source.cancel(),
        }
    }
}

impl PrimarySelectionHandler for Comp {
    fn primary_selection_state(&mut self) -> &mut PrimarySelectionState {
        &mut self.primary_selection_state
    }
}

impl OutputHandler for Comp {}

impl FractionalScaleHandler for Comp {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        let scale = self
            .window_for_surface(&root)
            .and_then(|id| self.windows.get(&id))
            .and_then(|i| self.output_by_name(&i.output))
            .or_else(|| self.current_output())
            .map(|o| o.current_scale().fractional_scale());
        if let Some(scale) = scale {
            with_states(&surface, |states| {
                smithay::wayland::fractional_scale::with_fractional_scale(states, |fs| {
                    fs.set_preferred_scale(scale)
                });
            });
        }
    }
}

delegate_dispatch2!(Comp);
