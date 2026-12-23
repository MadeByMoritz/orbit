// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Shared harness of the end-to-end tests: a headless compositor in its own
//! directory and a small Wayland client.
#![allow(dead_code)]

pub mod lock_client;

use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use orbit_ipc::client::Client as Ipc;
use orbit_ipc::Request;
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool,
    wl_surface,
};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols::xdg::shell::client::{
    xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base,
};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};

pub const SIZE: (i32, i32) = (800, 600);

pub struct Compositor {
    pub child: Child,
    pub dir: PathBuf,
}

impl Drop for Compositor {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub fn start(name: &str) -> Compositor {
    start_with(name, &[], &[])
}

/// Start with extra command line arguments and extra files, given relative
/// to the test directory (settings live in `config/pinkstaros/`).
pub fn start_with(name: &str, args: &[&str], files: &[(&str, &str)]) -> Compositor {
    launch(name, args, files, true)
}

/// Start with the graphics card and a virtual screen that shows HDR.
/// `None` on machines without a usable graphics card.
pub fn start_hdr(name: &str, files: &[(&str, &str)]) -> Option<Compositor> {
    let comp = launch(name, &[], files, false);
    let log = std::fs::read_to_string(comp.dir.join("log")).unwrap_or_default();
    if !log.contains("GLES renderer") {
        eprintln!("no graphics card, test skipped");
        return None;
    }
    Some(comp)
}

fn launch(name: &str, args: &[&str], files: &[(&str, &str)], software: bool) -> Compositor {
    let dir = std::env::temp_dir().join(format!("orbit-it-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    // A plain gradient keeps the pixels independent of installed pictures.
    std::fs::create_dir_all(dir.join("config/pinkstaros")).unwrap_or_default();
    std::fs::write(dir.join("compositor.toml"), "version = 1\n").unwrap_or_default();
    std::fs::write(
        dir.join("config/pinkstaros/background.toml"),
        "version = 1\n[background]\nmode = \"gradient\"\n",
    )
    .unwrap_or_default();
    for (path, text) in files {
        let path = dir.join(path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap_or_default();
        }
        let text = text.replace("{dir}", &dir.to_string_lossy());
        std::fs::write(path, text).unwrap_or_default();
    }
    let log = std::fs::File::create(dir.join("log")).map_or_else(|_| Stdio::null(), Stdio::from);
    let mut command = Command::new(env!("CARGO_BIN_EXE_orbit-comp"));
    if !software {
        command.env("ORBIT_HEADLESS_HDR", "1");
    }
    let child = command
        .arg("--headless")
        .args(software.then_some("--software"))
        .args(["--size", "800x600", "--config"])
        .arg(dir.join("compositor.toml"))
        .args(args)
        .env("XDG_RUNTIME_DIR", &dir)
        .env("ORBIT_SOCKET", dir.join("comp.sock"))
        .env("HOME", &dir)
        .env("LC_ALL", "de_DE.UTF-8")
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("XCURSOR_THEME")
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()
        .unwrap_or_else(|e| panic!("cannot start compositor: {e}"));
    let comp = Compositor { child, dir };
    let deadline = Instant::now() + Duration::from_secs(10);
    while !comp.dir.join("comp.sock").exists() || !comp.dir.join("wayland-1").exists() {
        assert!(Instant::now() < deadline, "compositor did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    comp
}

pub fn ipc(comp: &Compositor, request: &Request) -> orbit_ipc::Response {
    let mut c = Ipc::connect(&comp.dir.join("comp.sock")).unwrap_or_else(|e| panic!("ipc: {e}"));
    c.request(request).unwrap_or_else(|e| panic!("ipc: {e}"))
}

/// RGBA of the screen pixel at `(x, y)`.
pub fn pixel(comp: &Compositor, x: u32, y: u32) -> [u8; 4] {
    let path = comp.dir.join("shot.png");
    let response = ipc(
        comp,
        &Request::Screenshot {
            path: path.to_string_lossy().into_owned(),
            output: None,
            presented: true,
        },
    );
    assert!(response.ok, "{:?}", response.error);
    read_pixel(&path, x, y)
}

pub fn read_pixel(path: &Path, x: u32, y: u32) -> [u8; 4] {
    let file = std::fs::File::open(path).unwrap_or_else(|e| panic!("{e}"));
    let mut reader = png::Decoder::new(std::io::BufReader::new(file))
        .read_info()
        .unwrap_or_else(|e| panic!("{e}"));
    let mut buf = vec![0; reader.output_buffer_size().unwrap_or(0)];
    let info = reader
        .next_frame(&mut buf)
        .unwrap_or_else(|e| panic!("{e}"));
    let i = ((y * info.width + x) * 4) as usize;
    [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
}

/// Minimal xdg-shell client drawing one solid colour.
#[derive(Default)]
pub struct App {
    pub close_requested: bool,
    pub compositor: Option<wl_compositor::WlCompositor>,
    pub shm: Option<wl_shm::WlShm>,
    pub wm: Option<xdg_wm_base::XdgWmBase>,
    pub layer_shell: Option<zwlr_layer_shell_v1::ZwlrLayerShellV1>,
    pub seat: Option<wl_seat::WlSeat>,
    pub configured: bool,
    /// Last `repeat_info` (rate, delay) of the keyboard.
    pub repeat: Option<(i32, i32)>,
    /// Text of every keymap the keyboard received.
    pub keymaps: Vec<String>,
    /// Keyboard focus is on this client's surface.
    pub keyboard_focus: bool,
    /// The surface of this client that has the keyboard.
    pub entered: Option<wl_surface::WlSurface>,
    /// Keys received as (key, pressed).
    pub keys: Vec<(u32, bool)>,
    /// Pointer focus is on this client's surface.
    pub pointer_focus: bool,
    /// Everything scrolled so far, in pixels.
    pub scrolled: f64,
    /// Every global as (name, interface).
    pub globals: Vec<(u32, String)>,
    /// Mime types of the current clipboard offer.
    pub clipboard: Option<(
        wayland_client::protocol::wl_data_offer::WlDataOffer,
        Vec<String>,
    )>,
    /// Offers being announced, with their mime types.
    pub offers: Vec<(
        wayland_client::protocol::wl_data_offer::WlDataOffer,
        Vec<String>,
    )>,
}

impl Dispatch<wl_seat::WlSeat, ()> for App {
    fn event(
        _: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: wayland_client::WEnum::Value(caps),
        } = event
        {
            if caps.contains(wl_seat::Capability::Keyboard) {
                seat.get_keyboard(qh, ());
            }
            if caps.contains(wl_seat::Capability::Pointer) {
                seat.get_pointer(qh, ());
            }
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::RepeatInfo { rate, delay } => app.repeat = Some((rate, delay)),
            wl_keyboard::Event::Keymap { fd, size, .. } => {
                let mut text = vec![0u8; size as usize];
                let file = std::fs::File::from(fd);
                let _ = std::os::unix::fs::FileExt::read_exact_at(&file, &mut text, 0);
                app.keymaps
                    .push(String::from_utf8_lossy(&text).into_owned());
            }
            wl_keyboard::Event::Enter { surface, .. } => {
                app.keyboard_focus = true;
                app.entered = Some(surface);
            }
            wl_keyboard::Event::Leave { .. } => {
                app.keyboard_focus = false;
                app.entered = None;
            }
            wl_keyboard::Event::Key { key, state, .. } => app.keys.push((
                key,
                matches!(
                    state,
                    wayland_client::WEnum::Value(wl_keyboard::KeyState::Pressed)
                ),
            )),
            _ => {}
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter { .. } => app.pointer_focus = true,
            wl_pointer::Event::Leave { .. } => app.pointer_focus = false,
            wl_pointer::Event::Axis { value, .. } => app.scrolled += value,
            _ => {}
        }
    }
}

delegate_noop!(App: ignore wl_surface::WlSurface);

impl Dispatch<wl_registry::WlRegistry, ()> for App {
    fn event(
        app: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name, interface, ..
        } = event
        {
            app.globals.push((name, interface.clone()));
            match interface.as_str() {
                "wl_compositor" => app.compositor = Some(registry.bind(name, 4, qh, ())),
                "wl_shm" => app.shm = Some(registry.bind(name, 1, qh, ())),
                "xdg_wm_base" => app.wm = Some(registry.bind(name, 1, qh, ())),
                "zwlr_layer_shell_v1" => app.layer_shell = Some(registry.bind(name, 4, qh, ())),
                "wl_seat" => app.seat = Some(registry.bind(name, 5, qh, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for App {
    fn event(
        _: &mut Self,
        wm: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for App {
    fn event(
        app: &mut Self,
        s: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            s.ack_configure(serial);
            app.configured = true;
        }
    }
}

impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, ()> for App {
    fn event(
        app: &mut Self,
        s: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_layer_surface_v1::Event::Configure { serial, .. } = event {
            s.ack_configure(serial);
            app.configured = true;
        }
    }
}

delegate_noop!(App: ignore zwlr_layer_shell_v1::ZwlrLayerShellV1);
delegate_noop!(App: ignore xdg_positioner::XdgPositioner);
delegate_noop!(App: ignore xdg_popup::XdgPopup);
delegate_noop!(App: ignore wl_compositor::WlCompositor);
delegate_noop!(App: ignore wl_shm::WlShm);
delegate_noop!(App: ignore wl_shm_pool::WlShmPool);
delegate_noop!(App: ignore wl_buffer::WlBuffer);
impl Dispatch<xdg_toplevel::XdgToplevel, ()> for App {
    fn event(
        app: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Close = event {
            app.close_requested = true;
        }
    }
}

pub struct Window {
    pub registry: wl_registry::WlRegistry,
    pub conn: Connection,
    pub queue: EventQueue<App>,
    pub app: App,
    pub surface: wl_surface::WlSurface,
    pub xdg: xdg_surface::XdgSurface,
    pub toplevel: xdg_toplevel::XdgToplevel,
}

pub fn open_window(comp: &Compositor, app_id: &str) -> Window {
    let stream = UnixStream::connect(comp.dir.join("wayland-1")).unwrap_or_else(|e| panic!("{e}"));
    let conn = Connection::from_socket(stream).unwrap_or_else(|e| panic!("{e}"));
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let registry = conn.display().get_registry(&qh, ());
    let mut app = App::default();
    queue.roundtrip(&mut app).unwrap_or_else(|e| panic!("{e}"));
    let (Some(compositor), Some(wm)) = (app.compositor.clone(), app.wm.clone()) else {
        panic!("globals missing");
    };
    let surface = compositor.create_surface(&qh, ());
    let xdg = wm.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg.get_toplevel(&qh, ());
    toplevel.set_app_id(app_id.into());
    toplevel.set_title(app_id.into());
    surface.commit();
    while !app.configured {
        queue
            .blocking_dispatch(&mut app)
            .unwrap_or_else(|e| panic!("{e}"));
    }

    Window {
        registry,
        conn,
        queue,
        app,
        surface,
        xdg,
        toplevel,
    }
}

impl Window {
    fn wait_configured(&mut self) {
        while !self.app.configured {
            self.queue
                .blocking_dispatch(&mut self.app)
                .unwrap_or_else(|e| panic!("{e}"));
        }
    }

    /// Another window of the same program, with a size that is fixed. It
    /// stays without content.
    pub fn open_second(&mut self, app_id: &str, title: &str, size: (i32, i32)) {
        let qh = self.queue.handle();
        let (Some(compositor), Some(wm)) = (self.app.compositor.clone(), self.app.wm.clone())
        else {
            panic!("globals missing");
        };
        let surface = compositor.create_surface(&qh, ());
        let xdg = wm.get_xdg_surface(&surface, &qh, ());
        let toplevel = xdg.get_toplevel(&qh, ());
        toplevel.set_app_id(app_id.into());
        toplevel.set_title(title.into());
        toplevel.set_min_size(size.0, size.1);
        toplevel.set_max_size(size.0, size.1);
        surface.commit();
        self.app.configured = false;
        self.wait_configured();
    }

    /// Put a panel in the top left corner with a popup over it, both the
    /// size of the window, and draw into the popup from now on.
    pub fn open_panel_popup(&mut self) -> xdg_popup::XdgPopup {
        let qh = self.queue.handle();
        let (Some(compositor), Some(wm), Some(shell)) = (
            self.app.compositor.clone(),
            self.app.wm.clone(),
            self.app.layer_shell.clone(),
        ) else {
            panic!("globals missing");
        };
        let panel = compositor.create_surface(&qh, ());
        let layer = shell.get_layer_surface(
            &panel,
            None,
            zwlr_layer_shell_v1::Layer::Top,
            "test-panel".into(),
            &qh,
            (),
        );
        layer.set_size(400, 300);
        layer.set_anchor(zwlr_layer_surface_v1::Anchor::Top | zwlr_layer_surface_v1::Anchor::Left);
        panel.commit();
        self.app.configured = false;
        self.wait_configured();
        self.surface = panel;
        self.draw([90, 90, 90, 255]);

        let positioner = wm.create_positioner(&qh, ());
        positioner.set_size(400, 300);
        positioner.set_anchor_rect(0, 0, 400, 300);
        let surface = compositor.create_surface(&qh, ());
        let xdg = wm.get_xdg_surface(&surface, &qh, ());
        let popup = xdg.get_popup(None, &positioner, &qh, ());
        layer.get_popup(&popup);
        surface.commit();
        self.app.configured = false;
        self.wait_configured();
        self.surface = surface;
        self.xdg = xdg;
        popup
    }

    /// Put a layer over the windows that demands the keyboard, as the
    /// choosers of the shell do (clipboard, emoji), in the top left corner
    /// and the size of the window. Drawing stays with the window.
    pub fn open_chooser(
        &mut self,
    ) -> (
        wl_surface::WlSurface,
        zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
    ) {
        let qh = self.queue.handle();
        let (Some(compositor), Some(shell)) =
            (self.app.compositor.clone(), self.app.layer_shell.clone())
        else {
            panic!("globals missing");
        };
        let surface = compositor.create_surface(&qh, ());
        let layer = shell.get_layer_surface(
            &surface,
            None,
            zwlr_layer_shell_v1::Layer::Overlay,
            "test-chooser".into(),
            &qh,
            (),
        );
        layer.set_size(400, 300);
        layer.set_anchor(zwlr_layer_surface_v1::Anchor::Top | zwlr_layer_surface_v1::Anchor::Left);
        layer.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive);
        surface.commit();
        self.app.configured = false;
        self.wait_configured();
        let window = std::mem::replace(&mut self.surface, surface.clone());
        self.draw([40, 40, 90, 255]);
        self.surface = window;
        (surface, layer)
    }

    /// Attach a 400×300 buffer of one colour (ARGB8888 in memory order BGRA).
    pub fn draw(&mut self, bgra: [u8; 4]) {
        let (w, h) = (400, 300);
        let fd = rustix::fs::memfd_create("orbit-test", rustix::fs::MemfdFlags::CLOEXEC)
            .unwrap_or_else(|e| panic!("{e}"));
        let mut file = std::fs::File::from(fd);
        let data: Vec<u8> = std::iter::repeat_n(bgra, (w * h) as usize)
            .flatten()
            .collect();
        file.write_all(&data).unwrap_or_else(|e| panic!("{e}"));
        let qh = self.queue.handle();
        let Some(shm) = self.app.shm.clone() else {
            panic!("no shm");
        };
        let pool = shm.create_pool(file.as_fd(), w * h * 4, &qh, ());
        let buffer = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, &qh, ());
        self.surface.attach(Some(&buffer), 0, 0);
        self.surface.damage_buffer(0, 0, w, h);
        self.surface.commit();
        let _ = self.conn.flush();
        let _ = self.queue.roundtrip(&mut self.app);
    }
}

pub fn close_to(a: [u8; 4], b: [u8; 3], tolerance: u8) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= tolerance)
}

pub fn key(comp: &Compositor, combo: &str) {
    let r = ipc(
        comp,
        &Request::InjectKey {
            combo: combo.into(),
        },
    );
    assert!(r.ok, "{combo}: {:?}", r.error);
    std::thread::sleep(Duration::from_millis(60));
}

pub fn action(comp: &Compositor, text: &str) {
    let r = ipc(
        comp,
        &Request::Action {
            action: text.into(),
        },
    );
    assert!(r.ok, "{text}: {:?}", r.error);
    std::thread::sleep(Duration::from_millis(60));
}

pub fn state(comp: &Compositor) -> orbit_ipc::StateData {
    let r = ipc(comp, &Request::State);
    serde_json::from_value(r.data.unwrap_or_default()).unwrap_or_else(|e| panic!("{e}"))
}

pub fn focused(comp: &Compositor) -> orbit_ipc::WindowInfo {
    let s = state(comp);
    s.windows
        .into_iter()
        .find(|w| w.focused)
        .unwrap_or_else(|| panic!("nothing focused"))
}

pub fn tiling(comp: &Compositor) -> bool {
    let s = state(comp);
    s.outputs[0].desktops[usize::from(s.outputs[0].active_desktop) - 1].tiling
}

impl Window {
    /// Process events that arrived until now.
    pub fn sync(&mut self) {
        let _ = self.queue.roundtrip(&mut self.app);
    }

    /// Dispatch events until `done` holds or the time is up.
    pub fn wait_for(&mut self, what: &str, done: impl Fn(&App) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done(&self.app) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
            self.sync();
        }
    }
}

/// Subscribe to IPC events; they arrive on the returned channel.
pub fn subscribe(comp: &Compositor) -> std::sync::mpsc::Receiver<orbit_ipc::Event> {
    let socket = comp.dir.join("comp.sock");
    let (tx, rx) = std::sync::mpsc::channel();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let Ok(mut c) = Ipc::connect(&socket) else {
            return;
        };
        if c.request(&Request::Subscribe).is_err() {
            return;
        }
        let _ = ready_tx.send(());
        while let Ok(event) = c.next_event() {
            if tx.send(event).is_err() {
                return;
            }
        }
    });
    let _ = ready_rx.recv_timeout(Duration::from_secs(5));
    rx
}

/// Wait for an event matching `want`.
pub fn expect_event(
    rx: &std::sync::mpsc::Receiver<orbit_ipc::Event>,
    what: &str,
    want: impl Fn(&orbit_ipc::Event) -> bool,
) -> orbit_ipc::Event {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(e) if want(&e) => return e,
            Ok(_) => {}
            Err(_) => panic!("no event: {what}"),
        }
    }
}

/// Poll the presented frame until the pixel matches.
pub fn wait_pixel(comp: &Compositor, x: u32, y: u32, rgb: [u8; 3], what: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let p = pixel(comp, x, y);
        if close_to(p, rgb, 6) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{what}: pixel is {p:?}, want {rgb:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

delegate_noop!(App: ignore wayland_protocols::wp::idle_inhibit::zv1::client::zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1);
delegate_noop!(App: ignore wayland_protocols::wp::idle_inhibit::zv1::client::zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1);

impl Dispatch<wayland_client::protocol::wl_data_device::WlDataDevice, ()> for App {
    fn event(
        app: &mut Self,
        _: &wayland_client::protocol::wl_data_device::WlDataDevice,
        event: wayland_client::protocol::wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wayland_client::protocol::wl_data_device::Event as E;
        match event {
            E::DataOffer { id } => app.offers.push((id, Vec::new())),
            E::Selection { id } => {
                app.clipboard =
                    id.and_then(|offer| app.offers.iter().find(|(o, _)| *o == offer).cloned());
            }
            _ => {}
        }
    }

    wayland_client::event_created_child!(App, wayland_client::protocol::wl_data_device::WlDataDevice, [
        wayland_client::protocol::wl_data_device::EVT_DATA_OFFER_OPCODE => (wayland_client::protocol::wl_data_offer::WlDataOffer, ()),
    ]);
}

impl Dispatch<wayland_client::protocol::wl_data_offer::WlDataOffer, ()> for App {
    fn event(
        app: &mut Self,
        offer: &wayland_client::protocol::wl_data_offer::WlDataOffer,
        event: wayland_client::protocol::wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wayland_client::protocol::wl_data_offer::Event::Offer { mime_type } = event {
            if let Some((_, types)) = app.offers.iter_mut().find(|(o, _)| o == offer) {
                types.push(mime_type);
            }
        }
    }
}

delegate_noop!(App: ignore wayland_client::protocol::wl_data_device_manager::WlDataDeviceManager);

impl Window {
    /// Ask for the clipboard through a data device of the window's seat.
    pub fn watch_clipboard(&mut self) {
        let qh = self.queue.handle();
        let Some((name, _)) = self
            .app
            .globals
            .iter()
            .find(|(_, i)| i == "wl_data_device_manager")
            .cloned()
        else {
            panic!("no data device manager");
        };
        let manager: wayland_client::protocol::wl_data_device_manager::WlDataDeviceManager =
            self.registry.bind(name, 3, &qh, ());
        let Some(seat) = self.app.seat.clone() else {
            panic!("no seat");
        };
        manager.get_data_device(&seat, &qh, ());
        self.sync();
    }

    /// Read the clipboard in `mime`.
    pub fn read_clipboard(&mut self, mime: &str) -> Vec<u8> {
        let Some((offer, _)) = self.app.clipboard.clone() else {
            panic!("no clipboard offer");
        };
        let (read, write) = rustix::pipe::pipe().unwrap_or_else(|e| panic!("{e}"));
        offer.receive(mime.into(), write.as_fd());
        drop(write);
        let _ = self.conn.flush();
        self.sync();
        let mut data = Vec::new();
        let mut file = std::fs::File::from(read);
        std::io::Read::read_to_end(&mut file, &mut data).unwrap_or_else(|e| panic!("{e}"));
        data
    }
}
