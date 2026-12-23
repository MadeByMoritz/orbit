// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Central compositor state.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use crate::deco::text::TextRenderer;
use smithay::desktop::{PopupManager, Space, Window};
use smithay::input::keyboard::{Keycode, XkbConfig};
use smithay::input::pointer::CursorImageStatus;
use smithay::input::{Seat, SeatState};
use smithay::output::Output;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, LoopHandle, LoopSignal, Mode, PostAction};
use smithay::reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use smithay::reexports::wayland_server::{Display, DisplayHandle};
use smithay::utils::{Clock, Logical, Monotonic, Point};
use smithay::wayland::compositor::{CompositorClientState, CompositorState};
use smithay::wayland::cursor_shape::CursorShapeManagerState;
use smithay::wayland::fractional_scale::FractionalScaleManagerState;
use smithay::wayland::output::OutputManagerState;
use smithay::wayland::presentation::PresentationState;
use smithay::wayland::selection::data_device::DataDeviceState;
use smithay::wayland::selection::primary_selection::PrimarySelectionState;
use smithay::wayland::shell::wlr_layer::WlrLayerShellState;
use smithay::wayland::shell::xdg::decoration::XdgDecorationState;
use smithay::wayland::shell::xdg::XdgShellState;
use smithay::wayland::shm::ShmState;
use smithay::wayland::socket::ListeningSocketSource;
use smithay::wayland::viewporter::ViewporterState;
use tracing::{info, warn};

use crate::backend::Backend;
use crate::background::Background;
use crate::config::Config;
use crate::cursor::CursorManager;
use crate::decoration::Decoration;
use crate::ipc::IpcServer;
use crate::layout::{Mode as LayoutMode, Rect, Workspace};

/// Identifier of a toplevel window, stable for its lifetime and used in IPC.
pub type WinId = u64;

/// Per window bookkeeping.
pub struct WinInfo {
    pub window: Window,
    /// Output whose workspace holds the window.
    pub output: String,
    pub title: String,
    pub app_id: String,
    /// The window opened floating and waits for its first buffer to learn
    /// the size it wants.
    pub float_from_client: bool,
    /// The client has attached its first buffer. Keyboard focus waits for
    /// this, because some clients crash on `enter` before their first
    /// configure was handled.
    pub mapped: bool,
    /// Last placement: outer frame, client area and mode, in global
    /// logical coordinates. `None` while hidden.
    pub frame: Option<(Rect, Rect, LayoutMode)>,
    pub decoration: Decoration,
    pub anim: Option<crate::anim::WindowAnim>,
    /// Which edges stay put while the size changes, so the frame grows from
    /// the opposite side (resizing from the left or top).
    pub anchor_right: bool,
    pub anchor_bottom: bool,
    /// Last size sent to the client and when.
    pub last_sent: Option<((i32, i32), std::time::Instant)>,
    /// A configure is held back until the client caught up.
    pub deferred: bool,
    /// Opacity of the client content (terminals only), 0.4..=1.0.
    pub opacity: Option<f32>,
    /// Committed size the frame was last laid out for.
    pub shown_size: Option<(i32, i32)>,
    /// A Wayland window asked for attention (xdg-activation without the
    /// right to take the focus); cleared when it gets the focus.
    pub urgent: bool,
    /// Where the window lived before its output was unplugged: output,
    /// desktop index and floating rectangle. It goes back there when the
    /// output returns, unless the user moved it to another output meanwhile.
    pub home: Option<(String, usize, Option<Rect>)>,
}

impl WinInfo {
    /// Frame and client area as they are shown: sized after the buffer the
    /// client committed last, so frame and content always match, and
    /// anchored at the edges that did not move.
    pub fn display(&self, rect: Rect, mode: LayoutMode) -> (Rect, Rect) {
        use crate::window::WindowExt;
        let ssd = self.window.wants_ssd() && mode != LayoutMode::Fullscreen;
        let geo = self.window.geometry().size;
        let laid_out = if ssd {
            crate::decoration::client_rect(rect)
        } else {
            rect
        };
        if !self.mapped || geo.w <= 0 || geo.h <= 0 || (geo.w, geo.h) == (laid_out.w, laid_out.h) {
            return (rect, laid_out);
        }
        let (fw, fh) = if ssd {
            crate::decoration::frame_size_for_client(geo.w, geo.h)
        } else {
            (geo.w, geo.h)
        };
        let x = if self.anchor_right {
            rect.right() - fw
        } else {
            rect.x
        };
        let y = if self.anchor_bottom {
            rect.bottom() - fh
        } else {
            rect.y
        };
        let frame = Rect::new(x, y, fw, fh);
        let client = if ssd {
            crate::decoration::client_rect(frame)
        } else {
            frame
        };
        (frame, client)
    }
}

/// A mouse button pressed on a decoration button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecoPress {
    pub window: WinId,
    pub button: crate::deco::titlebar::Button,
}

/// Data attached to every Wayland client.
#[derive(Default)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
    /// Wakes the compositor when the client goes away, so that a lock
    /// program that died is noticed at once (see `lock`).
    pub gone: Option<smithay::reexports::calloop::ping::Ping>,
    /// Connected through a security context, as Flatpak does it.
    pub sandboxed: bool,
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {
        if let Some(ping) = &self.gone {
            ping.ping();
        }
    }
}

/// What the compositor reads before it starts.
pub struct Setup {
    pub greeter: bool,
    /// Length of one idle minute (shorter in tests).
    pub idle_minute: std::time::Duration,
    pub config: Config,
    /// `compositor.toml` (or the file given with `--config`).
    pub config_path: Option<PathBuf>,
    pub settings: crate::settings::Settings,
}

pub struct Comp {
    pub greeter: bool,
    pub dh: DisplayHandle,
    pub lh: LoopHandle<'static, Comp>,
    pub signal: LoopSignal,
    pub socket_name: String,
    pub start: Instant,
    pub clock: Clock<Monotonic>,
    pub backend: Backend,

    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    pub xdg_decoration_state: XdgDecorationState,
    pub compat: crate::compat::Compat,
    /// The tip of a pen holds the left mouse button.
    pub pen_clicks: bool,
    /// The finger that acts as the pointer.
    pub touch_pointer: Option<smithay::backend::input::TouchSlot>,
    pub xdg_foreign_state: smithay::wayland::xdg_foreign::XdgForeignState,
    pub layer_shell_state: WlrLayerShellState,
    pub shm_state: ShmState,
    pub seat_state: SeatState<Comp>,
    pub data_device_state: DataDeviceState,
    pub primary_selection_state: PrimarySelectionState,
    pub output_manager_state: OutputManagerState,
    pub viewporter_state: ViewporterState,
    pub fractional_scale_state: FractionalScaleManagerState,
    pub presentation_state: PresentationState,
    pub cursor_shape_state: CursorShapeManagerState,
    pub session_lock_state: smithay::wayland::session_lock::SessionLockManagerState,
    pub idle_notifier_state: smithay::wayland::idle_notify::IdleNotifierState<Comp>,
    pub idle_inhibit_state: smithay::wayland::idle_inhibit::IdleInhibitManagerState,
    pub pointer_constraints_state: smithay::wayland::pointer_constraints::PointerConstraintsState,
    pub relative_pointer_state: smithay::wayland::relative_pointer::RelativePointerManagerState,
    pub text_input_state: smithay::wayland::text_input::TextInputManagerState,
    pub input_method_state: smithay::wayland::input_method::InputMethodManagerState,
    pub activation_state: smithay::wayland::xdg_activation::XdgActivationState,
    pub lock: crate::lock::Lock,
    pub screenshots: crate::screenshot::Screenshots,
    pub capture: crate::capture::CaptureState,
    pub virtuals: Vec<crate::virt::Virtual>,
    pub swipe: Option<crate::swipe::Swipe>,
    /// The corner of the screen the pointer was pushed into and is still near.
    pub corner: Option<Point<f64, Logical>>,
    pub rim: crate::rim::Rim,
    pub night: crate::night::NightLight,
    pub helpers: crate::access::Helpers,
    pub typing: crate::typing::Typing,
    /// The look other programs were told last.
    /// Colour objects of clients, and what each screen gets.
    pub colours: crate::colour::protocol::Colours,
    pub colours_of: HashMap<String, crate::colour::screen::Screen>,
    pub told_look: Option<crate::toolkits::Look>,
    /// The proxy other programs were told.
    pub told_proxy: orbit_settings::Proxy,
    pub toplevel_handles:
        HashMap<WinId, smithay::wayland::foreign_toplevel_list::ForeignToplevelHandle>,
    pub idle: crate::idle::Idle,
    pub logind: Option<crate::logind::Logind>,
    /// Black behind lock surfaces, per output.
    pub lock_backdrops:
        HashMap<String, smithay::backend::renderer::element::solid::SolidColorBuffer>,
    /// The dmabuf global, when the renderer can import GPU buffers.
    pub dmabuf: Option<crate::dmabuf::DmabufGlobal>,
    pub xwayland_shell_state: smithay::wayland::xwayland_shell::XWaylandShellState,
    pub xwm: Option<smithay::xwayland::X11Wm>,
    /// X display number once XWayland runs (for `DISPLAY`).
    pub x_display: Option<u32>,
    pub xwayland_client: Option<smithay::reexports::wayland_server::Client>,
    /// How many pixels of an X11 program make one of the desktop.
    pub x11_scale: f64,
    /// XSETTINGS manager on the XWayland screen.
    pub xsettings: Option<crate::xsettings::XSettings>,
    /// Unmanaged X11 windows (menus, tooltips) in stacking order.
    pub x11_overrides: Vec<Window>,

    pub seat: Seat<Comp>,
    pub space: Space<Window>,
    pub popups: PopupManager,
    /// Layer surface that holds the keyboard on demand (a shell menu), until
    /// a click goes elsewhere.
    pub layer_focus: Option<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface>,

    /// Every connected screen, also the ones that are off or mirror
    /// another one (see `outputs`).
    pub heads: Vec<crate::outputs::Head>,

    pub windows: HashMap<WinId, WinInfo>,
    pub next_window_id: WinId,
    /// Workspaces by output name. They survive unplugging an output so that
    /// windows return when it comes back.
    pub workspaces: HashMap<String, Workspace<WinId>>,
    /// Output that receives new windows and desktop switches.
    pub active_output: Option<String>,
    pub focused: Option<WinId>,

    pub config: Config,
    pub config_path: Option<PathBuf>,
    /// `config_path` is the user's own file, which may be migrated in place.
    pub migrate_config: bool,
    pub settings: crate::settings::Settings,
    pub text: TextRenderer,
    pub icons: crate::icons::IconCache,
    /// Dark layer between the background and tiled windows, per output.
    pub scrims: HashMap<String, smithay::backend::renderer::element::solid::SolidColorBuffer>,
    pub background: Background,
    pub cursor: CursorManager,
    pub cursor_status: CursorImageStatus,
    pub ipc: IpcServer,

    /// Pointer position, mirrored here because handlers run while Smithay
    /// holds the pointer lock and must not ask the pointer for it.
    pub pointer_pos: Point<f64, Logical>,
    /// What the clients were last told lies under the pointer.
    pub pointer_under: crate::input::Under,
    pub deco_press: Option<DecoPress>,
    /// Running mouse move or resize.
    pub drag: Option<crate::drag::Drag>,
    /// Where a dragged tile would land, per output.
    pub drop_preview: Option<(String, Rect)>,
    pub preview_buffer: smithay::backend::renderer::element::solid::SolidColorBuffer,
    /// Last left click on a title bar, for double clicks.
    pub last_title_click: Option<(WinId, std::time::Instant)>,
    /// Window info as last sent to IPC subscribers.
    pub last_info: HashMap<WinId, orbit_ipc::WindowInfo>,
    pub slides: HashMap<String, crate::anim::DesktopSlide>,
    pub closing: Vec<crate::anim::Closing>,
    pub frame_stats: crate::perf::FrameStats,
    pub animation_tails: HashMap<String, crate::backend::AnimationTail>,
    /// Keys whose press was used by a binding; their release is swallowed.
    pub suppressed_keys: Vec<Keycode>,
    /// Super was pressed and nothing else happened since.
    pub logo_tap: bool,
    /// The window switcher while its shortcut is held.
    pub switcher: Option<crate::switcher::Switcher>,
    /// The modifiers of the switcher were let go: show its window once the
    /// key has gone its way.
    pub switcher_release: bool,
    /// Set once the first frame reached the screen (for start-up timing).
    pub first_frame_logged: bool,
    /// `logout` was asked for; the compositor ends once the windows are gone.
    pub logging_out: bool,
    /// Pointer buttons held right now.
    pub buttons_down: u32,
    /// Picture a client attached to a running drag and drop; it follows
    /// the pointer.
    pub dnd_icon: Option<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface>,
}

impl Comp {
    pub fn new(
        display: Display<Comp>,
        lh: LoopHandle<'static, Comp>,
        signal: LoopSignal,
        backend: Backend,
        setup: Setup,
        start: Instant,
    ) -> Result<Comp, String> {
        let Setup {
            greeter,
            idle_minute,
            config,
            config_path,
            settings,
        } = setup;
        let dh = display.handle();
        let clock = Clock::<Monotonic>::new();

        let socket = ListeningSocketSource::new_auto()
            .map_err(|e| format!("cannot create Wayland socket: {e}"))?;
        let socket_name = socket.socket_name().to_string_lossy().into_owned();
        let (gone, gone_source) = smithay::reexports::calloop::ping::make_ping()
            .map_err(|e| format!("cannot watch clients: {e}"))?;
        lh.insert_source(gone_source, |_, _, comp| comp.check_lock_client())
            .map_err(|e| format!("cannot watch clients: {e}"))?;
        lh.insert_source(socket, move |stream, _, comp| {
            let data = ClientState {
                gone: Some(gone.clone()),
                ..ClientState::default()
            };
            if let Err(e) = comp.dh.insert_client(stream, Arc::new(data)) {
                warn!("cannot add Wayland client: {e}");
            }
        })
        .map_err(|e| format!("cannot listen on Wayland socket: {e}"))?;
        lh.insert_source(
            Generic::new(display, Interest::READ, Mode::Level),
            |_, display, comp| {
                // SAFETY: the display is owned by this event source and never
                // dropped while it is being dispatched.
                let result = unsafe { display.get_mut().dispatch_clients(comp) };
                if let Err(e) = result {
                    warn!("dispatching clients failed: {e}");
                }
                Ok(PostAction::Continue)
            },
        )
        .map_err(|e| format!("cannot watch the Wayland display: {e}"))?;
        info!(socket = %socket_name, "listening for Wayland clients");

        let compositor_state = CompositorState::new::<Comp>(&dh);
        let xdg_shell_state = XdgShellState::new::<Comp>(&dh);
        let xdg_decoration_state = XdgDecorationState::new::<Comp>(&dh);
        let xdg_foreign_state = smithay::wayland::xdg_foreign::XdgForeignState::new::<Comp>(&dh);
        let layer_shell_state = WlrLayerShellState::new::<Comp>(&dh);
        let shm_state = ShmState::new::<Comp>(&dh, Vec::new());
        let data_device_state = DataDeviceState::new::<Comp>(&dh);
        let primary_selection_state = PrimarySelectionState::new::<Comp>(&dh);
        let compat = crate::compat::Compat::new(&dh, &primary_selection_state);
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Comp>(&dh);
        let viewporter_state = ViewporterState::new::<Comp>(&dh);
        let fractional_scale_state = FractionalScaleManagerState::new::<Comp>(&dh);
        let presentation_state = PresentationState::new::<Comp>(&dh, clock.id() as u32);
        let cursor_shape_state = CursorShapeManagerState::new::<Comp>(&dh);
        let session_lock_state =
            smithay::wayland::session_lock::SessionLockManagerState::new::<Comp, _>(&dh, |_| true);
        let idle_notifier_state =
            smithay::wayland::idle_notify::IdleNotifierState::new(&dh, lh.clone());
        let capture = crate::capture::CaptureState::new(&dh);
        let text_input_state =
            smithay::wayland::text_input::TextInputManagerState::new::<Comp>(&dh);
        let input_method_state =
            smithay::wayland::input_method::InputMethodManagerState::new::<Comp, _>(&dh, |_| true);
        let activation_state =
            smithay::wayland::xdg_activation::XdgActivationState::new::<Comp>(&dh);
        let pointer_constraints_state =
            smithay::wayland::pointer_constraints::PointerConstraintsState::new::<Comp>(&dh);
        let relative_pointer_state =
            smithay::wayland::relative_pointer::RelativePointerManagerState::new::<Comp>(&dh);
        let idle_inhibit_state =
            smithay::wayland::idle_inhibit::IdleInhibitManagerState::new::<Comp>(&dh);
        let xwayland_shell_state =
            smithay::wayland::xwayland_shell::XWaylandShellState::new::<Comp>(&dh);

        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(&dh, backend.seat_name());
        let keyboard = config
            .legacy
            .input
            .as_ref()
            .map(|i| &i.keyboard)
            .unwrap_or(&settings.input.keyboard);
        let (layout, variant, options) = crate::settings::xkb_names(keyboard);
        let xkb = XkbConfig {
            rules: "",
            model: &keyboard.model,
            layout: &layout,
            variant: &variant,
            options,
        };
        let (delay, rate) = (keyboard.repeat_delay as i32, keyboard.repeat_rate as i32);
        if seat.add_keyboard(xkb, delay, rate).is_err() {
            warn!(
                %layout,
                "keyboard layout not accepted by xkb, falling back to the default layout"
            );
            seat.add_keyboard(XkbConfig::default(), delay, rate)
                .map_err(|e| format!("cannot set up a keyboard: {e:?}"))?;
        }
        seat.add_pointer();

        let ipc = IpcServer::new(&lh, greeter);
        let cursor = CursorManager::new(&config.cursor);
        // A headless run (tests, screenshots) is no login of the rotation.
        let background = Background::new(&lh, !matches!(backend, Backend::Headless(_)));

        let mut comp = Comp {
            greeter,
            dh,
            lh,
            signal,
            socket_name,
            start,
            clock,
            backend,
            compositor_state,
            xdg_shell_state,
            xdg_decoration_state,
            compat,
            pen_clicks: false,
            touch_pointer: None,
            xdg_foreign_state,
            layer_shell_state,
            shm_state,
            seat_state,
            data_device_state,
            primary_selection_state,
            output_manager_state,
            viewporter_state,
            fractional_scale_state,
            presentation_state,
            cursor_shape_state,
            session_lock_state,
            idle_notifier_state,
            idle_inhibit_state,
            pointer_constraints_state,
            relative_pointer_state,
            text_input_state,
            input_method_state,
            activation_state,
            lock: crate::lock::Lock::default(),
            screenshots: Default::default(),
            capture,
            virtuals: Vec::new(),
            swipe: None,
            corner: None,
            rim: crate::rim::Rim::default(),
            night: crate::night::NightLight::default(),
            helpers: crate::access::Helpers::default(),
            typing: crate::typing::Typing::default(),
            colours: crate::colour::protocol::Colours::default(),
            colours_of: HashMap::new(),
            told_look: None,
            told_proxy: Default::default(),
            toplevel_handles: HashMap::new(),
            idle: crate::idle::Idle::new(idle_minute),
            logind: None,
            lock_backdrops: HashMap::new(),
            dmabuf: None,
            xwayland_shell_state,
            xwm: None,
            x_display: None,
            xwayland_client: None,
            x11_scale: 1.0,
            xsettings: None,
            x11_overrides: Vec::new(),
            seat,
            space: Space::default(),
            popups: PopupManager::default(),
            layer_focus: None,
            heads: Vec::new(),
            windows: HashMap::new(),
            next_window_id: 1,
            workspaces: HashMap::new(),
            active_output: None,
            focused: None,
            config,
            config_path,
            migrate_config: false,
            settings,
            text: TextRenderer::new(),
            icons: crate::icons::IconCache::default(),
            scrims: HashMap::new(),
            background,
            cursor,
            cursor_status: CursorImageStatus::default_named(),
            ipc,
            pointer_pos: Point::from((0.0, 0.0)),
            pointer_under: crate::input::Under::Nothing,
            deco_press: None,
            drag: None,
            drop_preview: None,
            preview_buffer: Default::default(),
            last_title_click: None,
            last_info: HashMap::new(),
            slides: HashMap::new(),
            closing: Vec::new(),
            frame_stats: Default::default(),
            animation_tails: HashMap::new(),
            suppressed_keys: Vec::new(),
            logo_tap: false,
            switcher: None,
            switcher_release: false,
            first_frame_logged: false,
            logging_out: false,
            buttons_down: 0,
            dnd_icon: None,
        };
        if !comp.keyboard_settings().remap.is_empty() {
            comp.apply_keyboard_settings();
        }
        Ok(comp)
    }

    pub fn pointer_location(&self) -> Point<f64, Logical> {
        self.pointer_pos
    }

    pub fn outputs(&self) -> Vec<Output> {
        self.space.outputs().cloned().collect()
    }

    pub fn output_by_name(&self, name: &str) -> Option<Output> {
        self.space.outputs().find(|o| o.name() == name).cloned()
    }

    /// Output geometry in global logical coordinates.
    pub fn output_rect(&self, output: &Output) -> Option<Rect> {
        self.space
            .output_geometry(output)
            .map(|g| Rect::new(g.loc.x, g.loc.y, g.size.w, g.size.h))
    }

    /// Area of an output not covered by exclusive layer surfaces.
    pub fn work_area(&self, output: &Output) -> Option<Rect> {
        let geo = self.space.output_geometry(output)?;
        let zone = smithay::desktop::layer_map_for_output(output).non_exclusive_zone();
        Some(Rect::new(
            geo.loc.x + zone.loc.x,
            geo.loc.y + zone.loc.y,
            zone.size.w,
            zone.size.h,
        ))
    }

    /// The output that receives new windows: the active one if it still
    /// exists, otherwise the one under the pointer, otherwise any.
    pub fn current_output(&self) -> Option<Output> {
        self.active_output
            .as_deref()
            .and_then(|n| self.output_by_name(n))
            .or_else(|| {
                let pos = self.pointer_location();
                self.space.output_under(pos).next().cloned()
            })
            .or_else(|| self.space.outputs().next().cloned())
    }

    pub fn gap(&self) -> i32 {
        self.config.layout.gaps
    }
}
