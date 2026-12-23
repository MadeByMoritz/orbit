// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Window management: connecting the layout model to Wayland and X11
//! windows, focus, outputs and actions.

use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

use orbit_ipc::{Action, DesktopInfo, Event, OutputInfo, StateData, WindowInfo};
use smithay::desktop::{layer_map_for_output, Window, WindowSurfaceType};
use smithay::output::Output;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::SERIAL_COUNTER;
use smithay::wayland::shell::wlr_layer::{KeyboardInteractivity, Layer};
use tracing::{info, warn};

use crate::anim::{self, Animation, WindowAnim};

/// How long a logout waits for windows to close.
pub const LOGOUT_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// How long a configure may wait for the client to catch up.
const CONFIGURE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(150);
use crate::decoration::{client_rect, frame_size_for_client, Decoration};
use crate::focus::KeyboardFocus;
use crate::layout::{Mode, Rect, Workspace};
use crate::state::{Comp, WinId, WinInfo};
use crate::window::{Configure, WindowExt};

/// Where a dialog of `size` opens: centred over its parent's frame, moved
/// as little as needed to lie inside the work area.
fn dialog_rect(parent: Rect, size: (i32, i32), work: Rect) -> Rect {
    parent.centered_on(size.0, size.1).clamp_into(work)
}

impl Comp {
    /// The window a dialog belongs to.
    pub fn parent_of(&self, id: WinId) -> Option<WinId> {
        use smithay::desktop::WindowSurface;
        let window = &self.windows.get(&id)?.window;
        match window.underlying_surface() {
            WindowSurface::Wayland(t) => match t.parent() {
                Some(parent) => self.window_for_surface(&parent),
                None => self.window_with_x11_id(crate::compat::x11_parent(t.wl_surface())?),
            },
            WindowSurface::X11(x) => self.window_with_x11_id(x.is_transient_for()?),
        }
    }

    fn window_with_x11_id(&self, id: u32) -> Option<WinId> {
        self.windows.iter().find_map(|(other, info)| {
            (info.window.x11_surface()?.window_id() == id).then_some(*other)
        })
    }

    /// A dialog learned which window it belongs to.
    pub fn keep_over_parent(&mut self, dialog: &WlSurface) {
        let Some(parent) = self
            .window_for_surface(dialog)
            .and_then(|id| self.parent_of(id))
        else {
            return;
        };
        self.raise_dialogs(parent);
        if let Some(output) = self.windows.get(&parent).map(|i| i.output.clone()) {
            self.relayout(&output);
        }
    }

    /// Keeps the dialogs of a window above it, in their own order. A program
    /// may ignore all input until its dialog is answered, so a dialog that
    /// slipped behind the window makes it look dead.
    pub fn raise_dialogs(&mut self, id: WinId) {
        let Some(stacking) = self.desktop_of(id).map(|(_, d)| d.stacking()) else {
            return;
        };
        let dialogs: Vec<WinId> = stacking
            .into_iter()
            .filter(|w| {
                // Clients name the parents, so the chain may be a circle.
                std::iter::successors(self.parent_of(*w), |p| self.parent_of(*p))
                    .take(16)
                    .any(|p| p == id)
            })
            .filter(|w| *w != id)
            .collect();
        if let Some((_, d)) = self.desktop_of(id) {
            for dialog in dialogs {
                d.raise(dialog);
            }
        }
    }

    pub fn window_for_surface(&self, surface: &WlSurface) -> Option<WinId> {
        self.windows
            .iter()
            .find_map(|(id, info)| (info.window.surface().as_ref() == Some(surface)).then_some(*id))
    }

    pub(crate) fn workspace(&mut self, output: &str) -> &mut Workspace<WinId> {
        let count = self.desktop_count();
        self.workspaces
            .entry(output.to_owned())
            .or_insert_with(|| Workspace::new(count))
    }

    /// Desktops per output, from the settings.
    fn desktop_count(&self) -> usize {
        self.settings.desktop.desktops.count as usize
    }

    /// Follow a changed number of desktops.
    pub(crate) fn desktop_count_changed(&mut self) {
        let (count, gap) = (self.desktop_count(), self.gap());
        for output in self.outputs() {
            let name = output.name();
            let work = self.work_area(&output).unwrap_or_default();
            let ws = self.workspace(&name);
            let before = ws.active_index();
            if !ws.set_count(count, work, gap) {
                continue;
            }
            let now = ws.active_index();
            self.relayout(&name);
            if now != before {
                self.refocus(&name);
                self.ipc_broadcast(Event::Desktop {
                    output: name,
                    desktop: now as u8 + 1,
                });
            }
        }
    }

    /// Windows shown on an output with their mode, bottom first.
    pub fn visible_placements(&self, output: &str) -> Vec<(WinId, Mode)> {
        self.placements_of(output, None)
            .into_iter()
            .map(|(id, _, mode)| (id, mode))
            .collect()
    }

    /// Placements of a desktop (the active one for `None`), bottom first.
    pub fn placements_of(&self, output: &str, desktop: Option<usize>) -> Vec<(WinId, Rect, Mode)> {
        let Some(ws) = self.workspaces.get(output) else {
            return Vec::new();
        };
        let Some(o) = self.output_by_name(output) else {
            return Vec::new();
        };
        let (Some(work), Some(out)) = (self.work_area(&o), self.output_rect(&o)) else {
            return Vec::new();
        };
        let Some(d) = ws.desktop(desktop.unwrap_or(ws.active_index())) else {
            return Vec::new();
        };
        d.arrange(work, out, self.gap())
            .into_iter()
            .map(|p| (p.window, p.rect, p.mode))
            .collect()
    }

    /// Apply the layout of an output: configure sizes and states, map the
    /// visible windows into the space and update decorations.
    /// The smallest frame a window works with.
    pub fn least_frame(&self, id: WinId) -> (i32, i32) {
        let Some(info) = self.windows.get(&id) else {
            return (0, 0);
        };
        let least = info.window.size_limits().0;
        if least.w <= 0 && least.h <= 0 {
            (0, 0)
        } else if info.window.wants_ssd() {
            frame_size_for_client(least.w.max(0), least.h.max(0))
        } else {
            (least.w.max(0), least.h.max(0))
        }
    }

    fn minimums(&self, output_name: &str) -> crate::layout::Minimums<WinId> {
        self.windows
            .iter()
            .filter(|(_, i)| i.output == output_name)
            .map(|(id, _)| (*id, self.least_frame(*id)))
            .collect()
    }

    pub fn relayout(&mut self, output_name: &str) {
        let _scope = crate::perf::Scope::new(crate::perf::Part::Layout);
        self.relayout_inner(output_name);
    }

    fn relayout_inner(&mut self, output_name: &str) {
        let Some(output) = self.output_by_name(output_name) else {
            return;
        };
        let (Some(work), Some(out)) = (self.work_area(&output), self.output_rect(&output)) else {
            return;
        };
        let gap = self.gap();
        let scale = output.current_scale().fractional_scale();
        let least = self.minimums(output_name);
        self.workspace(output_name)
            .active_mut()
            .tree_mut()
            .set_minimums(least);
        let placements = self.workspace(output_name).active().arrange(work, out, gap);
        let focused = self.focused;
        let animate = self.animations_enabled() && self.drag.is_none();

        let hidden: Vec<WinId> = self
            .windows
            .iter()
            .filter(|(id, info)| {
                info.output == output_name && !placements.iter().any(|p| p.window == **id)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in hidden {
            if let Some(info) = self.windows.get_mut(&id) {
                info.frame = None;
                info.anim = None;
                self.space.unmap_elem(&info.window);
            }
        }

        for p in placements {
            let Some(info) = self.windows.get_mut(&p.window) else {
                continue;
            };
            let ssd = info.window.wants_ssd() && p.mode != Mode::Fullscreen;
            let client = if ssd { client_rect(p.rect) } else { p.rect };
            let let_client_choose = info.float_from_client && p.mode == Mode::Floating;
            let active = focused == Some(p.window);
            if let Some((old, _, _)) = info.frame {
                if old != p.rect {
                    info.anchor_right = old.right() == p.rect.right() && old.x != p.rect.x;
                    info.anchor_bottom = old.bottom() == p.rect.bottom() && old.y != p.rect.y;
                }
            }
            // Hold back a new size while the client has not drawn the last
            // one; a short time limit keeps a stuck client from blocking.
            let wanted = (client.w, client.h);
            let committed = info.window.geometry().size;
            let behind = info.last_sent.is_some_and(|(size, at)| {
                size != (committed.w, committed.h) && at.elapsed() < CONFIGURE_TIMEOUT
            });
            let new_size = info.last_sent.is_none_or(|(size, _)| size != wanted);
            if info.mapped && !info.window.is_x11() && !let_client_choose && new_size && behind {
                info.deferred = true;
            } else {
                info.window.configure(
                    client,
                    !let_client_choose,
                    (work.w, work.h),
                    Configure {
                        activated: active,
                        fullscreen: p.mode == Mode::Fullscreen,
                        maximized: p.mode == Mode::Maximized,
                        tiled: matches!(p.mode, Mode::Tiled | Mode::Maximized),
                    },
                );
                info.deferred = false;
                if !let_client_choose && new_size {
                    info.last_sent = Some((wanted, std::time::Instant::now()));
                }
            }
            // Animate moves of windows that were already on screen; while
            // the pointer drags, geometry follows it directly.
            if let Some((old, _, _)) = info.frame {
                if animate && old != p.rect && info.mapped && !let_client_choose {
                    let shown = match info.anim {
                        Some(a) if !a.finished() => a.apply(old).0,
                        _ => old,
                    };
                    info.anim = Some(WindowAnim::Move {
                        from: shown,
                        anim: Animation::new(anim::LAYOUT_MS),
                    });
                }
            }
            info.frame = Some((p.rect, client, p.mode));
            let committed = info.window.geometry().size;
            info.shown_size = Some((committed.w, committed.h));
            let (shown_frame, shown_client) = info.display(p.rect, p.mode);
            if ssd {
                let look = crate::deco::theme::Look::of(&self.settings.desktop);
                let icon_px =
                    (f64::from(crate::deco::theme::metrics::ICON_SIZE) * scale).round() as u32;
                let icon = self.icons.get(&info.app_id, icon_px);
                info.decoration.update(
                    &mut self.text,
                    shown_frame,
                    scale,
                    crate::decoration::Caption {
                        title: &info.title,
                        icon,
                        active,
                        maximized: p.mode == Mode::Maximized,
                        look,
                    },
                );
            }
            let client = shown_client;
            self.space
                .map_element(info.window.clone(), (client.x, client.y), false);
        }
        self.notify_changes(output_name);
        crate::backend::queue_redraw(self, &output);
    }

    /// Send `window-changed` for every window of an output whose public
    /// state differs from what subscribers saw last.
    fn notify_changes(&mut self, output: &str) {
        let ids: Vec<WinId> = self
            .windows
            .iter()
            .filter(|(_, i)| i.output == output)
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            let Some(info) = self.window_info(id) else {
                continue;
            };
            if self.last_info.get(&id) != Some(&info) {
                self.last_info.insert(id, info.clone());
                self.ipc_broadcast(Event::WindowChanged { window: id, info });
            }
        }
    }

    pub fn relayout_all(&mut self) {
        for output in self.outputs() {
            self.relayout(&output.name());
        }
    }

    /// Manage a new window (xdg toplevel or X11 window).
    pub fn add_window(&mut self, window: Window) {
        let _scope = crate::perf::Scope::new(crate::perf::Part::Layout);
        self.add_window_inner(window);
    }

    fn add_window_inner(&mut self, window: Window) {
        let id = self.next_window_id;
        self.next_window_id += 1;
        let (title, app_id) = window.title_and_app();
        let output = self.current_output();
        let output_name = output.as_ref().map(|o| o.name()).unwrap_or_default();
        let tiling = output
            .as_ref()
            .and_then(|o| self.workspaces.get(&o.name()))
            .is_some_and(|ws| ws.active().is_tiling());
        // In the free layout every window floats; while tiling only dialogs
        // do. Floating windows open at the size they ask for.
        let floating = !tiling || window.is_transient();
        info!(id, app_id = %app_id, x11 = window.is_x11(), "new window");
        self.windows.insert(
            id,
            WinInfo {
                window,
                output: output_name.clone(),
                title,
                app_id,
                float_from_client: floating,
                mapped: false,
                frame: None,
                decoration: Decoration::default(),
                anim: None,
                anchor_right: false,
                anchor_bottom: false,
                last_sent: None,
                deferred: false,
                opacity: None,
                shown_size: None,
                urgent: false,
                home: None,
            },
        );
        if let Some(output) = output {
            let work = self.work_area(&output).unwrap_or_default();
            let gap = self.gap();
            let ws = self.workspace(&output_name);
            let float_rect =
                floating.then(|| ws.active().cascade((work.w * 2 / 3, work.h * 2 / 3), work));
            ws.active_mut().add(id, float_rect, work, gap);
        }
        self.focus_window(Some(id));
        self.announce_window(id);
        if let Some(info) = self.window_info(id) {
            self.last_info.insert(id, info.clone());
            self.ipc_broadcast(Event::WindowOpened { window: id, info });
        }
    }

    /// Ask every window to close and quit once all are gone, or after
    /// [`LOGOUT_GRACE`] for programs that ask the user first or hang.
    pub fn begin_logout(&mut self) {
        if self.logging_out {
            return;
        }
        self.logging_out = true;
        info!(windows = self.windows.len(), "logging out");
        let ids: Vec<WinId> = self.windows.keys().copied().collect();
        for id in ids {
            self.close_window(id);
        }
        if self.windows.is_empty() {
            self.signal.stop();
            return;
        }
        let timer = smithay::reexports::calloop::timer::Timer::from_duration(LOGOUT_GRACE);
        let inserted = self.lh.insert_source(timer, |_, _, comp| {
            info!(
                left = comp.windows.len(),
                "logout: closing the remaining windows by force"
            );
            comp.signal.stop();
            smithay::reexports::calloop::timer::TimeoutAction::Drop
        });
        if inserted.is_err() {
            self.signal.stop();
        }
    }

    pub fn remove_window(&mut self, id: WinId) {
        let Some(info) = self.windows.remove(&id) else {
            return;
        };
        self.window_gone(id);
        if self.logging_out && self.windows.is_empty() {
            info!("logout: all windows closed");
            self.signal.stop();
        }
        self.space.unmap_elem(&info.window);
        if let Some(ws) = self.workspaces.get_mut(&info.output) {
            ws.remove(id);
        }
        self.last_info.remove(&id);
        if self.drag.as_ref().is_some_and(|d| d.window() == id) {
            self.drag = None;
        }
        info!(id, "window closed");
        self.ipc_broadcast(Event::WindowClosed { window: id });
        if self.focused == Some(id) {
            self.focused = None;
            self.refocus(&info.output);
        }
        self.relayout(&info.output);
    }

    /// A window that has only one size would leave most of its tile empty,
    /// so it floats. The limits arrive with its first commit, when it is in
    /// the tiling already.
    fn float_fixed_size(&mut self, id: WinId) {
        let Some(info) = self.windows.get(&id) else {
            return;
        };
        if info.float_from_client || !info.window.is_fixed_size() {
            return;
        }
        let output = info.output.clone();
        let Some(work) = self
            .output_by_name(&output)
            .and_then(|o| self.work_area(&o))
        else {
            return;
        };
        let gap = self.gap();
        let Some((_, desktop)) = self.desktop_of(id) else {
            return;
        };
        if desktop.is_floating(id) || !desktop.toggle_floating(id, work, gap) {
            return;
        }
        if let Some(info) = self.windows.get_mut(&id) {
            info.float_from_client = true;
        }
        self.relayout(&output);
    }

    /// Called on every commit of a window's main surface.
    pub fn window_committed(&mut self, id: WinId) {
        let animate_enabled = self.animations_enabled();
        let Some(info) = self.windows.get_mut(&id) else {
            return;
        };
        if !info.window.initial_configure_sent() {
            info.window.send_initial_configure();
            if self.is_sharing_notice(id) {
                // The client keeps its surface and never learns that nobody
                // sees it; the panel shows and ends the sharing.
                info!(id, "sharing notice of a program kept out of sight");
                self.remove_window(id);
            } else {
                self.float_fixed_size(id);
            }
            return;
        }
        let has_buffer = info.window.surface().is_some_and(|s| {
            smithay::backend::renderer::utils::with_renderer_surface_state(&s, |st| {
                st.buffer().is_some()
            })
            .unwrap_or(false)
        });
        let first_map = !info.mapped && has_buffer;
        let animate = animate_enabled;
        if first_map {
            info.mapped = true;
            if animate {
                info.anim = Some(WindowAnim::Open(Animation::new(anim::OPEN_CLOSE_MS)));
            }
            if self.focused == Some(id) {
                self.apply_keyboard_focus();
            }
        }
        let Some(info) = self.windows.get_mut(&id) else {
            return;
        };
        if info.float_from_client {
            let geo = info.window.geometry();
            if geo.size.w > 0 && geo.size.h > 0 {
                info.float_from_client = false;
                let (w, h) = if info.window.wants_ssd() {
                    frame_size_for_client(geo.size.w, geo.size.h)
                } else {
                    (geo.size.w, geo.size.h)
                };
                let output = info.output.clone();
                // Dialogs open centred over the window they belong to.
                let over = self
                    .parent_of(id)
                    .and_then(|p| self.windows.get(&p))
                    .filter(|p| p.output == output)
                    .and_then(|p| p.frame)
                    .map(|(frame, _, _)| frame);
                if let Some(o) = self.output_by_name(&output) {
                    let work = self.work_area(&o).unwrap_or_default();
                    if let Some(ws) = self.workspaces.get_mut(&output) {
                        if let Some(index) = ws.find(id) {
                            if let Some(d) = ws.desktop_mut(index) {
                                // Drop the placeholder before looking for a
                                // free spot, so it does not block itself.
                                d.set_floating_rect(
                                    id,
                                    Rect::new(i32::MIN / 2, i32::MIN / 2, 0, 0),
                                );
                                let rect = match over {
                                    Some(parent) => dialog_rect(parent, (w, h), work),
                                    None => d.cascade((w, h), work),
                                };
                                d.set_floating_rect(id, rect);
                            }
                        }
                    }
                    if let Some(info) = self.windows.get_mut(&id) {
                        info.frame = None;
                    }
                    self.relayout(&output);
                }
            }
        }
        // A new buffer size, or a configure that waited for this commit:
        // update frame and send what was held back.
        let Some(info) = self.windows.get(&id) else {
            return;
        };
        let size = info.window.geometry().size;
        let resized = info.shown_size != Some((size.w, size.h));
        if info.deferred || resized || first_map {
            let output = info.output.clone();
            self.relayout(&output);
        }
    }

    pub fn refresh_title(&mut self, id: WinId) {
        let Some(info) = self.windows.get_mut(&id) else {
            return;
        };
        let (title, app_id) = info.window.title_and_app();
        if title != info.title || app_id != info.app_id {
            info.title = title;
            info.app_id = app_id;
            let output = info.output.clone();
            self.window_renamed(id);
            self.relayout(&output);
        }
    }

    pub fn redraw_window(&mut self, id: WinId) {
        let visible = self
            .windows
            .get(&id)
            .filter(|i| i.frame.is_some())
            .map(|i| i.output.clone());
        if let Some(output) = visible.and_then(|n| self.output_by_name(&n)) {
            crate::backend::queue_redraw(self, &output);
        }
    }

    pub fn redraw_pointer_outputs(&mut self) {
        let pos = self.pointer_location();
        let outputs: Vec<Output> = self.space.output_under(pos).cloned().collect();
        for output in outputs {
            crate::backend::queue_redraw(self, &output);
        }
    }

    /// Start the slide between two desktops of an output.
    pub fn start_desktop_animation(&mut self, output: &str, from: usize) {
        if !self.animations_enabled() {
            return;
        }
        let to = self
            .workspaces
            .get(output)
            .map(|ws| ws.active_index())
            .unwrap_or(from);
        if to != from {
            self.slides.insert(
                output.to_owned(),
                anim::DesktopSlide {
                    from,
                    to,
                    anim: Animation::new(anim::LAYOUT_MS),
                },
            );
        }
    }

    /// Whether an output still has running animations; finished ones are
    /// dropped on the way.
    pub fn animating(&mut self, output: &str) -> bool {
        let mut any = false;
        for (id, info) in self.windows.iter_mut().filter(|(_, i)| i.output == output) {
            match info.anim {
                Some(a) if a.finished() => {
                    tracing::debug!(
                        id,
                        "window animation done, next frame shows it at full opacity"
                    );
                    info.anim = None;
                }
                Some(_) => any = true,
                None => {}
            }
        }
        if self.slides.get(output).is_some_and(|s| s.anim.finished()) {
            self.slides.remove(output);
        }
        any |= self.slides.contains_key(output);
        any |= self.background.is_fading(output);
        self.closing.retain(|c| !c.anim.finished());
        any |= self.closing.iter().any(|c| c.output == output);
        any |= self.flash_light().is_some();
        any
    }

    /// The layer surface that demands the keyboard, if any.
    fn exclusive_layer(&self) -> Option<WlSurface> {
        for output in self.space.outputs() {
            let map = layer_map_for_output(output);
            for layer_kind in [Layer::Overlay, Layer::Top] {
                for layer in map.layers_on(layer_kind) {
                    if layer.cached_state().keyboard_interactivity
                        == KeyboardInteractivity::Exclusive
                    {
                        return Some(layer.wl_surface().clone());
                    }
                }
            }
        }
        None
    }

    /// A menu-like layer surface (keyboard on demand, no exclusive zone,
    /// above the windows) gets the keyboard once when it appears, so it can
    /// be used right away and notices when the user clicks elsewhere.
    pub fn offer_layer_focus(&mut self, surface: &WlSurface, output: &smithay::output::Output) {
        use smithay::wayland::shell::wlr_layer::ExclusiveZone;
        struct Offered;
        let menu_like = {
            let map = layer_map_for_output(output);
            map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
                .is_some_and(|l| {
                    let state = l.cached_state();
                    matches!(l.layer(), Layer::Top | Layer::Overlay)
                        && state.keyboard_interactivity == KeyboardInteractivity::OnDemand
                        && !matches!(state.exclusive_zone, ExclusiveZone::Exclusive(_))
                })
        };
        if !menu_like {
            return;
        }
        let first = smithay::wayland::compositor::with_states(surface, |states| {
            states.data_map.insert_if_missing(|| Offered)
        });
        if first {
            self.layer_focus = Some(surface.clone());
        }
    }

    /// Take the keyboard away from a shell menu after a click elsewhere.
    pub fn release_layer_focus(&mut self, keep: Option<&WlSurface>) {
        if self.layer_focus.is_some() && self.layer_focus.as_ref() != keep {
            self.layer_focus = None;
            self.apply_keyboard_focus();
        }
    }

    pub fn apply_keyboard_focus(&mut self) {
        use smithay::utils::IsAlive;
        if self.lock.is_locked() {
            let target = self.lock_focus();
            if let Some(keyboard) = self.seat.get_keyboard() {
                if keyboard.current_focus() != target {
                    keyboard.set_focus(self, target, SERIAL_COUNTER.next_serial());
                }
            }
            return;
        }
        if self.layer_focus.as_ref().is_some_and(|s| !s.alive()) {
            self.layer_focus = None;
        }
        let target = self
            .exclusive_layer()
            .or_else(|| self.layer_focus.clone())
            .map(KeyboardFocus::from)
            .or_else(|| {
                self.focused
                    .and_then(|id| self.windows.get(&id))
                    .filter(|i| i.mapped)
                    .and_then(|i| KeyboardFocus::of_window(&i.window))
            });
        if let Some(keyboard) = self.seat.get_keyboard() {
            if keyboard.current_focus() != target {
                keyboard.set_focus(self, target, SERIAL_COUNTER.next_serial());
            }
        }
    }

    pub fn update_layer_focus(&mut self) {
        self.apply_keyboard_focus();
    }

    /// Give a layer surface the keyboard after a click (on-demand focus).
    pub fn focus_layer_surface(&mut self, surface: &WlSurface) {
        if self.lock.is_locked() {
            return;
        }
        let wants = self.space.outputs().any(|o| {
            layer_map_for_output(o)
                .layer_for_surface(surface, WindowSurfaceType::ALL)
                .is_some_and(|l| l.can_receive_keyboard_focus())
        });
        if wants {
            self.layer_focus = Some(surface.clone());
            self.apply_keyboard_focus();
        }
    }

    /// Focus a window (or nothing) and update activation and decorations.
    pub fn focus_window(&mut self, id: Option<WinId>) {
        let previous = self.focused;
        let mut outputs: Vec<String> = Vec::new();
        if let Some(prev) = previous.and_then(|p| self.windows.get(&p)) {
            outputs.push(prev.output.clone());
        }
        if let Some(id) = id {
            let Some(output) = self.windows.get(&id).map(|i| i.output.clone()) else {
                return;
            };
            if let Some(ws) = self.workspaces.get_mut(&output) {
                if let Some(index) = ws.find(id) {
                    if let Some(d) = ws.desktop_mut(index) {
                        d.set_focus(id);
                    }
                }
            }
            self.raise_dialogs(id);
            self.active_output = Some(output.clone());
            outputs.push(output);
        }
        if let Some(info) = id.and_then(|id| self.windows.get_mut(&id)) {
            info.urgent = false;
        }
        self.focused = id;
        self.apply_keyboard_focus();
        self.layout_follows(previous, id);
        outputs.dedup();
        for o in outputs {
            self.relayout(&o);
        }
        if previous != id {
            self.ipc_broadcast(Event::Focus { window: id });
        }
    }

    /// Focus whatever the active desktop of `output` considers focused.
    pub fn refocus(&mut self, output: &str) {
        let next = self
            .workspaces
            .get(output)
            .and_then(|ws| ws.active().focus());
        self.focus_window(next);
    }

    fn window_context(&self, id: WinId) -> Option<(String, Rect, Rect)> {
        let output_name = self.windows.get(&id)?.output.clone();
        let output = self.output_by_name(&output_name)?;
        Some((
            output_name,
            self.work_area(&output)?,
            self.output_rect(&output)?,
        ))
    }

    fn active_context(&self) -> Option<(String, Rect, Rect)> {
        let output = self.current_output()?;
        Some((
            output.name(),
            self.work_area(&output)?,
            self.output_rect(&output)?,
        ))
    }

    /// The desktop holding a window, with the output name.
    fn desktop_of(&mut self, id: WinId) -> Option<(String, &mut crate::layout::Desktop<WinId>)> {
        let output = self.windows.get(&id)?.output.clone();
        let ws = self.workspaces.get_mut(&output)?;
        let index = ws.find(id)?;
        ws.desktop_mut(index).map(|d| (output, d))
    }

    pub fn set_maximized(&mut self, id: WinId, on: bool) {
        if let Some((output, d)) = self.desktop_of(id) {
            d.set_maximized(id, on);
            self.relayout(&output);
        }
    }

    pub fn toggle_maximized(&mut self, id: WinId) {
        if let Some((output, d)) = self.desktop_of(id) {
            d.toggle_maximized(id);
            self.relayout(&output);
        }
    }

    pub fn set_fullscreen(&mut self, id: WinId, on: bool) {
        if let Some((output, d)) = self.desktop_of(id) {
            d.set_fullscreen(id, on);
            self.relayout(&output);
        }
    }

    pub fn minimize(&mut self, id: WinId) {
        let Some((output, d)) = self.desktop_of(id) else {
            return;
        };
        d.minimize(id);
        if self.focused == Some(id) {
            self.refocus(&output);
        }
        self.relayout(&output);
    }

    pub fn close_window(&mut self, id: WinId) {
        if let Some(info) = self.windows.get(&id) {
            info.window.close();
        }
    }

    pub fn toggle_floating(&mut self, id: WinId) {
        let gap = self.gap();
        let Some((_, work, _)) = self.window_context(id) else {
            return;
        };
        if let Some((output, d)) = self.desktop_of(id) {
            d.toggle_floating(id, work, gap);
            self.relayout(&output);
        }
    }

    pub fn set_keep_above(&mut self, id: WinId, on: bool) {
        if let Some((output, d)) = self.desktop_of(id) {
            d.set_keep_above(id, on);
            self.relayout(&output);
        }
    }

    /// A client gives its floating window the size `(w, h)` without frame.
    pub fn resize_floating(&mut self, id: WinId, (w, h): (i32, i32)) {
        let Some(info) = self.windows.get(&id) else {
            return;
        };
        let (w, h) = if info.window.wants_ssd() {
            frame_size_for_client(w, h)
        } else {
            (w, h)
        };
        // Before the first picture the window has only a placeholder.
        if !info.mapped {
            return;
        }
        let Some((_, work, output)) = self.window_context(id) else {
            return;
        };
        let gap = self.gap();
        if let Some((_, d)) = self.desktop_of(id) {
            let fixed = d.is_maximized(id) || d.is_fullscreen(id) || !d.is_floating(id);
            if let Some(rect) = d.rect_of(id, work, output, gap).filter(|_| !fixed) {
                d.set_floating_rect(id, Rect::new(rect.x, rect.y, w, h));
            }
        }
    }

    pub fn toggle_keep_above(&mut self, id: WinId) {
        if let Some((output, d)) = self.desktop_of(id) {
            let on = !d.is_keep_above(id);
            d.set_keep_above(id, on);
            self.relayout(&output);
        }
    }

    /// Bring a window to view: switch to its desktop, restore it if it is
    /// minimised and focus it.
    pub fn activate(&mut self, id: WinId) {
        let gap = self.gap();
        let Some((output, work, _)) = self.window_context(id) else {
            return;
        };
        let Some(ws) = self.workspaces.get_mut(&output) else {
            return;
        };
        let Some(index) = ws.find(id) else {
            return;
        };
        let switched = ws.switch_to(index);
        if let Some(d) = ws.desktop_mut(index) {
            if d.is_minimized(id) {
                d.unminimize(id, work, gap);
            }
        }
        self.focus_window(Some(id));
        self.relayout(&output);
        if switched {
            self.ipc_broadcast(Event::Desktop {
                output,
                desktop: index as u8 + 1,
            });
        }
    }

    pub fn move_to_desktop(&mut self, id: WinId, desktop: u8) {
        let gap = self.gap();
        let Some((output, work, _)) = self.window_context(id) else {
            return;
        };
        if self
            .workspace(&output)
            .move_to(id, usize::from(desktop) - 1, work, gap)
        {
            if self.focused == Some(id) {
                self.refocus(&output);
            }
            self.relayout(&output);
        }
    }

    pub fn toggle_tiling(&mut self) {
        let gap = self.gap();
        let Some((output, work, _)) = self.active_context() else {
            return;
        };
        // Dialogs and windows of one size have no use for a tile.
        let loose: Vec<WinId> = self
            .windows
            .iter()
            .filter(|(_, i)| i.window.is_transient() || i.window.is_fixed_size())
            .map(|(id, _)| *id)
            .collect();
        let ws = self.workspace(&output);
        let desktop = ws.active_index() as u8 + 1;
        ws.active_mut().toggle_tiling(work, gap);
        let tiling = ws.active().is_tiling();
        if tiling {
            let focus = ws.active().focus();
            let d = ws.active_mut();
            for id in loose {
                if d.contains(id) && !d.is_floating(id) && !d.is_minimized(id) {
                    d.toggle_floating(id, work, gap);
                }
            }
            if let Some(focus) = focus {
                d.set_focus(focus);
            }
        }
        self.refocus(&output);
        self.relayout(&output);
        self.ipc_broadcast(Event::Tiling {
            output,
            desktop,
            tiling,
        });
    }

    /// Name of the output next to the current one in `dir`.
    fn output_in(&self, dir: orbit_ipc::Direction) -> Option<String> {
        let current = self.current_output()?;
        let from = self.output_rect(&current)?;
        let rects: Vec<(usize, Rect)> = self
            .space
            .outputs()
            .enumerate()
            .filter_map(|(i, o)| self.output_rect(o).map(|r| (i, r)))
            .collect();
        let index = crate::layout::neighbor(from, dir, &rects)?;
        self.space.outputs().nth(index).map(|o| o.name())
    }

    /// Move a window to the active desktop of another output.
    pub fn move_to_output(&mut self, id: WinId, target: &str) {
        let gap = self.gap();
        let Some(from) = self.windows.get(&id).map(|i| i.output.clone()) else {
            return;
        };
        let Some(out) = self.output_by_name(target) else {
            return;
        };
        let Some(work) = self.work_area(&out) else {
            return;
        };
        if from == target {
            return;
        }
        let floating = self
            .workspaces
            .get(&from)
            .and_then(|ws| ws.find(id).and_then(|i| ws.desktop(i)))
            .is_some_and(|d| d.is_floating(id));
        if let Some(ws) = self.workspaces.get_mut(&from) {
            ws.remove(id);
        }
        let ws = self.workspace(target);
        let desktop = ws.active_mut();
        let rect = (floating || !desktop.is_tiling())
            .then(|| desktop.cascade((work.w * 2 / 3, work.h * 2 / 3), work));
        desktop.add(id, rect, work, gap);
        if let Some(info) = self.windows.get_mut(&id) {
            info.output = target.to_owned();
            info.frame = None;
            // Placed by the user: it stays here when an old output returns.
            info.home = None;
        }
        self.active_output = Some(target.to_owned());
        self.relayout(&from);
        self.focus_window(Some(id));
    }

    /// Opacity a window's content is drawn with.
    pub fn opacity_of(&self, id: WinId) -> f32 {
        let Some(info) = self.windows.get(&id) else {
            return 1.0;
        };
        if !self.config.terminal.app_ids.contains(&info.app_id) {
            return 1.0;
        }
        info.opacity.unwrap_or(self.config.terminal.opacity)
    }

    /// Step the opacity of a terminal window and keep the new value as the
    /// default for new terminals in compositor.toml.
    fn change_opacity(&mut self, id: WinId, up: bool) {
        let Some(app_id) = self.windows.get(&id).map(|i| i.app_id.clone()) else {
            return;
        };
        if !self.config.terminal.app_ids.contains(&app_id) {
            return;
        }
        let (min, max) = crate::config::OPACITY_RANGE;
        let step = if up {
            crate::config::OPACITY_STEP
        } else {
            -crate::config::OPACITY_STEP
        };
        let value = ((self.opacity_of(id) + step) * 20.0).round() / 20.0;
        let value = value.clamp(min, max);
        if let Some(info) = self.windows.get_mut(&id) {
            info.opacity = Some(value);
        }
        self.config.terminal.opacity = value;
        if let Some(path) = self.config_path.clone() {
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let new = crate::config::set_terminal_opacity(&text, value);
            let tmp = path.with_extension("toml.tmp");
            let written = std::fs::write(&tmp, new).and_then(|()| std::fs::rename(&tmp, &path));
            if let Err(e) = written {
                warn!("cannot store terminal opacity: {e}");
            }
        }
        self.redraw_window(id);
        let output = self.windows.get(&id).map(|i| i.output.clone());
        if let Some(output) = output {
            self.notify_changes(&output);
        }
    }

    /// Run an action for one window. Returns `false` for actions that do not
    /// target a single window.
    fn run_window_action(&mut self, id: WinId, action: &Action) -> Result<bool, String> {
        if !self.windows.contains_key(&id) {
            return Err(format!("no window {id}"));
        }
        match action {
            Action::Close => self.close_window(id),
            Action::Fullscreen => {
                let on = !self
                    .desktop_of(id)
                    .is_some_and(|(_, d)| d.is_fullscreen(id));
                self.set_fullscreen(id, on);
            }
            Action::Maximize => self.toggle_maximized(id),
            Action::Minimize => self.minimize(id),
            Action::Unminimize | Action::Activate => self.activate(id),
            Action::ToggleFloating => self.toggle_floating(id),
            Action::KeepAbove => self.toggle_keep_above(id),
            Action::MoveToDesktop(n) => self.move_to_desktop(id, *n),
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Run an action from a key binding or IPC.
    pub fn run_action(&mut self, action: &Action) -> Result<(), String> {
        let _scope = crate::perf::Scope::new(crate::perf::Part::Layout);
        self.run_action_inner(action)
    }

    fn run_action_inner(&mut self, action: &Action) -> Result<(), String> {
        if self.greeter && !matches!(action, Action::Vt(_) | Action::ScreenOff) {
            return Err("desktop actions are unavailable during login".into());
        }
        self.check_lock_client();
        let allowed_while_locked = matches!(
            action,
            Action::Vt(_)
                | Action::Lock
                | Action::Logout
                | Action::ScreenOff
                | Action::Zoom(_)
                | Action::Flash
                | Action::Layout(_)
                | Action::StopSharing
                | Action::Emit(_)
                | Action::ReloadConfig
                | Action::Output(..)
                | Action::Quit
        );
        if self.lock.is_locked() && !allowed_while_locked {
            return Err(format!("the session is locked, '{action}' is not allowed"));
        }
        let gap = self.gap();
        if let Action::Window(id, inner) = action {
            if self.run_window_action(*id, inner)? {
                return Ok(());
            }
            self.activate(*id);
            return self.run_action_inner(inner);
        }
        if let (Some(id), false) = (
            self.focused,
            matches!(action, Action::Unminimize | Action::Activate),
        ) {
            if self.run_window_action(id, action)? {
                return Ok(());
            }
        }
        match action {
            Action::Spawn(args) => self.spawn(args),
            Action::Terminal => {
                let path = std::env::var_os("PATH");
                let cmd = self.config.terminal.resolved_command(|program| {
                    crate::config::program_installed(program, path.as_deref())
                });
                self.spawn(&cmd)
            }
            Action::SwitchWindow(forward) => {
                self.switch_window(*forward);
                Ok(())
            }
            Action::Unminimize => {
                if let Some((output, work, _)) = self.active_context() {
                    let restored = self
                        .workspace(&output)
                        .active_mut()
                        .unminimize_last(work, gap);
                    if let Some(id) = restored {
                        self.focus_window(Some(id));
                    }
                    self.relayout(&output);
                }
                Ok(())
            }
            Action::Focus(dir) => {
                if let Some((output, work, out)) = self.active_context() {
                    let next = self
                        .workspace(&output)
                        .active_mut()
                        .focus_dir(*dir, work, out, gap);
                    if next.is_some() {
                        self.focus_window(next);
                    }
                }
                Ok(())
            }
            Action::Move(dir) => {
                if let Some((output, work, _)) = self.focused.and_then(|id| self.window_context(id))
                {
                    self.workspace(&output)
                        .active_mut()
                        .move_dir(*dir, work, gap);
                    self.relayout(&output);
                }
                Ok(())
            }
            Action::Swap(dir) => {
                if let Some((output, work, _)) = self.focused.and_then(|id| self.window_context(id))
                {
                    self.workspace(&output)
                        .active_mut()
                        .swap_dir(*dir, work, gap);
                    self.relayout(&output);
                }
                Ok(())
            }
            Action::Resize(dir) => {
                if let Some((output, work, _)) = self.focused.and_then(|id| self.window_context(id))
                {
                    self.workspace(&output).active_mut().resize_dir(*dir, work);
                    self.relayout(&output);
                }
                Ok(())
            }
            Action::DesktopStep(forward) => {
                if let Some((output, ..)) = self.active_context() {
                    let here = self.workspace(&output).active_index() as u8 + 1;
                    let there = if *forward { here + 1 } else { here - 1 };
                    if (1..=9).contains(&there) {
                        return self.run_action(&Action::Desktop(there));
                    }
                }
                Ok(())
            }
            Action::Desktop(n) => {
                if let Some((output, ..)) = self.active_context() {
                    let from = self.workspace(&output).active_index();
                    if self.workspace(&output).switch_to(usize::from(*n) - 1) {
                        self.start_desktop_animation(&output, from);
                        self.refocus(&output);
                        self.relayout(&output);
                        self.ipc_broadcast(Event::Desktop {
                            output,
                            desktop: *n,
                        });
                    }
                }
                Ok(())
            }
            Action::ToggleTiling => {
                self.toggle_tiling();
                Ok(())
            }
            Action::Opacity(up) => {
                if let Some(id) = self.focused {
                    self.change_opacity(id, *up);
                }
                Ok(())
            }
            Action::FocusOutput(dir) => {
                if let Some(target) = self.output_in(*dir) {
                    self.active_output = Some(target.clone());
                    self.refocus(&target);
                }
                Ok(())
            }
            Action::MoveToOutput(dir) => {
                if let (Some(id), Some(target)) = (self.focused, self.output_in(*dir)) {
                    self.move_to_output(id, &target);
                }
                Ok(())
            }
            Action::Vt(n) => crate::backend::change_vt(self, i32::from(*n)),
            Action::Lock => {
                self.start_lock_program();
                Ok(())
            }
            Action::Logout => {
                self.begin_logout();
                Ok(())
            }
            Action::Layout(step) => self.switch_layout(*step),
            Action::Flash => {
                self.flash();
                Ok(())
            }
            Action::Zoom(step) => {
                self.step_zoom(*step);
                Ok(())
            }
            Action::ScreenOff => {
                self.set_screen_power(false);
                Ok(())
            }
            Action::StopSharing => {
                self.stop_sharing();
                Ok(())
            }
            Action::Screenshot => self.screenshot_screen(),
            Action::ScreenshotWindow => self.screenshot_window(),
            Action::ScreenshotArea => self.screenshot_area(),
            Action::SelectArea => self.select_area(),
            Action::Emit(name) => {
                self.ipc_broadcast(Event::Custom { name: name.clone() });
                Ok(())
            }
            Action::BackgroundNext => self.background_next(),
            Action::BackgroundSet(path) => self.background_set(path),
            Action::ReloadConfig => {
                self.reload_config();
                Ok(())
            }
            Action::Output(name, op) => self.run_output_action(name, op),
            Action::Quit => {
                info!("quit requested");
                self.signal.stop();
                Ok(())
            }
            // Window actions without a window to act on do nothing.
            Action::Close
            | Action::Fullscreen
            | Action::Maximize
            | Action::Minimize
            | Action::Activate
            | Action::ToggleFloating
            | Action::KeepAbove
            | Action::MoveToDesktop(_)
            | Action::Window(..) => Ok(()),
        }
    }

    /// A program with the environment of this desktop.
    pub(crate) fn command(&self, args: &[String]) -> Result<Command, String> {
        let Some((program, rest)) = args.split_first() else {
            return Err("empty command".into());
        };
        let mut command = Command::new(program);
        if !self.greeter {
            let proxy = &self.settings.desktop.proxy;
            if proxy.concerns(&orbit_xdg::Env::from_process()) {
                for (name, value) in proxy.variables() {
                    if value.is_empty() {
                        command.env_remove(name);
                    } else {
                        command.env(name, value);
                    }
                }
            }
        }
        command
            .args(rest)
            .env("WAYLAND_DISPLAY", &self.socket_name)
            .env("XDG_SESSION_TYPE", "wayland")
            .env("XDG_CURRENT_DESKTOP", "PinkStarOS")
            .env_remove("DISPLAY")
            .env("XCURSOR_THEME", self.cursor.theme_name())
            .env("XCURSOR_SIZE", self.config.cursor.size.to_string())
            .stdin(Stdio::null())
            // A separate process group keeps signals aimed at the compositor
            // away from the programs it started.
            .process_group(0);
        if let Some(display) = self.x_display {
            command.env("DISPLAY", format!(":{display}"));
        }
        if let Some(path) = crate::ipc::socket_path_string() {
            command.env(orbit_ipc::SOCKET_ENV, path);
        }
        Ok(command)
    }

    pub fn spawn(&mut self, args: &[String]) -> Result<(), String> {
        let mut command = self.command(args)?;
        let program = args.first().cloned().unwrap_or_default();
        // A ping remains queued even when the child exits before run().
        let exited = if self.greeter {
            let (ping, source) =
                smithay::reexports::calloop::ping::make_ping().map_err(|e| e.to_string())?;
            self.lh
                .insert_source(source, |_, _, comp| comp.signal.stop())
                .map_err(|e| e.to_string())?;
            Some(ping)
        } else {
            None
        };
        match command.spawn() {
            Ok(mut child) => {
                info!(program = %program, pid = child.id(), "started");
                // The daemon supervises the compositor. Notify it even when
                // only the login UI exits, so it can restart or fall back.
                std::thread::spawn(move || {
                    let _ = child.wait();
                    if let Some(ping) = exited {
                        ping.ping();
                    }
                });
                Ok(())
            }
            Err(e) => {
                warn!(program = %program, "cannot start: {e}");
                Err(format!("cannot start {program}: {e}"))
            }
        }
    }

    /// Put an output into the global space, at the place and scale it
    /// already carries, and give it its workspace (see `outputs`).
    pub(crate) fn map_output(&mut self, output: &Output) {
        let name = output.name();
        let scale = output.current_scale().fractional_scale();
        let (x, y) = output.current_location().into();
        self.space.map_output(output, (x, y));
        // One that was away may still have the number of desktops of then.
        let (count, gap) = (self.desktop_count(), self.gap());
        let work = self.work_area(output).unwrap_or_default();
        self.workspace(&name).set_count(count, work, gap);
        if self.active_output.is_none() {
            self.active_output = Some(name.clone());
            // Start with the pointer in the middle of the first output.
            if let Some(geo) = self.space.output_geometry(output) {
                self.pointer_pos = (geo.loc + geo.size.downscale(2).to_point()).to_f64();
            }
        }
        // Windows that opened while no output existed land here.
        let orphans: Vec<WinId> = self
            .windows
            .iter()
            .filter(|(_, i)| i.output.is_empty())
            .map(|(id, _)| *id)
            .collect();
        let work = self.work_area(output).unwrap_or_default();
        let gap = self.gap();
        for id in orphans {
            if let Some(info) = self.windows.get_mut(&id) {
                info.output = name.clone();
            }
            self.workspace(&name).active_mut().add(id, None, work, gap);
        }
        // Windows that had to leave this output come back to their desktop.
        let returning: Vec<(WinId, usize, Option<Rect>, String)> = self
            .windows
            .iter()
            .filter_map(|(id, i)| match &i.home {
                Some((home, desktop, floating)) if *home == name => {
                    Some((*id, *desktop, *floating, i.output.clone()))
                }
                _ => None,
            })
            .collect();
        let mut left: Vec<String> = Vec::new();
        for (id, desktop, floating, from) in returning {
            if let Some(ws) = self.workspaces.get_mut(&from) {
                ws.remove(id);
            }
            self.workspace(&name)
                .nearest_mut(desktop)
                .add(id, floating, work, gap);
            if let Some(info) = self.windows.get_mut(&id) {
                info.output = name.clone();
                info.home = None;
                info.frame = None;
            }
            if !left.contains(&from) {
                left.push(from);
            }
        }
        for from in left {
            self.relayout(&from);
        }
        info!(output = %name, scale, x, y, "output added");
        self.prepare_background(output);
        self.ipc_broadcast(Event::OutputAdded {
            output: name.clone(),
        });
        self.relayout(&name);
        if self.focused.is_none() {
            self.refocus(&name);
        }
    }

    /// Take an output out of the space; its windows move to the first
    /// remaining output.
    pub(crate) fn unmap_output(&mut self, output: &Output) {
        let name = output.name();
        // Menus and bars there have nowhere to go; their programs open them
        // again elsewhere.
        for layer in layer_map_for_output(output).layers() {
            layer.layer_surface().send_close();
        }
        self.space.unmap_output(output);
        self.background.forget(&name);
        let target = self.space.outputs().next().cloned();
        if let Some(target) = target {
            let target_name = target.name();
            let work = self.work_area(&target).unwrap_or_default();
            let gap = self.gap();
            let moved = self
                .workspaces
                .get_mut(&name)
                .map(|ws| ws.drain())
                .unwrap_or_default();
            for (index, id, floating) in moved {
                if let Some(info) = self.windows.get_mut(&id) {
                    info.output = target_name.clone();
                    // Keep the first home when outputs go one after another.
                    if info.home.is_none() {
                        info.home = Some((name.clone(), index, floating));
                    }
                }
                self.workspace(&target_name).nearest_mut(index).add(
                    id,
                    floating.map(|r| r.clamp_into(work)),
                    work,
                    gap,
                );
            }
            if self.active_output.as_deref() == Some(name.as_str()) {
                self.active_output = Some(target_name.clone());
            }
            self.relayout(&target_name);
            self.refocus(&target_name);
        }
        info!(output = %name, "output removed");
        self.ipc_broadcast(Event::OutputRemoved { output: name });
    }

    /// Re-read `compositor.toml` and apply everything that can change live.
    pub fn reload_config(&mut self) {
        let Some(path) = self.config_path.clone() else {
            return;
        };
        let mut warnings = Vec::new();
        if self.migrate_config {
            match crate::migrate::migrate_file(&path, &self.settings.store) {
                Ok(notes) => notes.iter().for_each(|n| info!("config: {n}")),
                Err(e) => warnings.push(e),
            }
            // A migration may have written input.toml or desktop.toml; the
            // watcher reports that too, reading them here keeps it in order.
            self.settings.input = self.settings.store.load().value;
            self.settings.desktop = self.settings.store.load().value;
        }
        let (config, more) = crate::config::load(&path, false);
        warnings.extend(more);
        for w in &warnings {
            warn!("config: {w}");
        }
        self.desktop_count_changed();
        let input_changed = config.legacy.input != self.config.legacy.input;
        let cursor_changed = config.cursor != self.config.cursor;
        self.config = config;
        if input_changed {
            self.apply_keyboard_settings();
            crate::backend::apply_input_config(self);
        }
        if cursor_changed {
            self.cursor = crate::cursor::CursorManager::new(&self.config.cursor);
            self.refresh_xsettings();
        }
        if let Err(e) = self.apply_output_config() {
            let w = format!("[[output]] not applied: {e}");
            warn!("config: {w}");
            warnings.push(w);
        }
        self.update_x11_scale();
        self.relayout_all();
        info!(warnings = warnings.len(), "configuration reloaded");
        self.ipc_broadcast(Event::ConfigReloaded { warnings });
    }

    pub fn ipc_broadcast(&mut self, event: Event) {
        self.ipc.broadcast(&event);
    }

    /// The process behind a window, 0 if it cannot be told.
    fn pid_of(&self, window: &smithay::desktop::Window) -> u32 {
        use smithay::reexports::wayland_server::Resource;
        match window.underlying_surface() {
            smithay::desktop::WindowSurface::X11(x) => x.pid().unwrap_or_default(),
            smithay::desktop::WindowSurface::Wayland(t) => t
                .wl_surface()
                .client()
                .and_then(|c| c.get_credentials(&self.dh).ok())
                .and_then(|c| u32::try_from(c.pid).ok())
                .unwrap_or_default(),
        }
    }

    /// Public state of one window.
    pub fn window_info(&self, id: WinId) -> Option<WindowInfo> {
        let info = self.windows.get(&id)?;
        let ws = self.workspaces.get(&info.output);
        let index = ws.and_then(|w| w.find(id));
        let desktop = index.and_then(|i| ws.and_then(|w| w.desktop(i)));
        let (rect, mode) = info
            .frame
            .map(|(f, _, m)| (f, Some(m)))
            .unwrap_or((Rect::default(), None));
        Some(WindowInfo {
            id,
            title: info.title.clone(),
            app_id: info.app_id.clone(),
            output: info.output.clone(),
            desktop: index.map(|i| i as u8 + 1).unwrap_or(0),
            x: rect.x,
            y: rect.y,
            width: rect.w,
            height: rect.h,
            floating: desktop.is_some_and(|d| d.is_floating(id)),
            fullscreen: mode == Some(Mode::Fullscreen),
            maximized: mode == Some(Mode::Maximized),
            minimized: desktop.is_some_and(|d| d.is_minimized(id)),
            focused: self.focused == Some(id),
            keep_above: desktop.is_some_and(|d| d.is_keep_above(id)),
            opacity: self.opacity_of(id),
            urgent: info.window.urgent() || info.urgent,
            server_decorations: info.window.wants_ssd(),
            xwayland: info.window.is_x11(),
            pid: self.pid_of(&info.window),
        })
    }

    /// Snapshot for `orbitctl state`.
    pub fn state_data(&self) -> StateData {
        let mut outputs = Vec::new();
        for output in self.space.outputs() {
            let name = output.name();
            let geo = self.space.output_geometry(output).unwrap_or_default();
            let ws = self.workspaces.get(&name);
            outputs.push(OutputInfo {
                name: name.clone(),
                x: geo.loc.x,
                y: geo.loc.y,
                width: geo.size.w,
                height: geo.size.h,
                scale: output.current_scale().fractional_scale(),
                refresh_mhz: output.current_mode().map(|m| m.refresh).unwrap_or(0),
                active_desktop: ws.map(|w| w.active_index() as u8 + 1).unwrap_or(1),
                powered: !self.idle.screen_off,
                desktops: ws
                    .map(|w| {
                        w.desktops()
                            .enumerate()
                            .map(|(i, d)| DesktopInfo {
                                index: i as u8 + 1,
                                windows: d.windows(),
                                tiling: d.is_tiling(),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            });
        }
        let mut ids: Vec<WinId> = self.windows.keys().copied().collect();
        ids.sort_unstable();
        StateData {
            outputs,
            windows: ids
                .into_iter()
                .filter_map(|id| self.window_info(id))
                .collect(),
            focused: self.focused,
            locked: self.lock.is_locked(),
            wayland_display: self.socket_name.clone(),
            xwayland_display: self.x_display,
            sharing: self.sharing(),
            keyboard_layout: self.layout_told(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialogs_open_over_their_parent() {
        let work = Rect::new(0, 32, 1920, 1048);
        let parent = Rect::new(400, 200, 800, 600);
        assert_eq!(
            dialog_rect(parent, (300, 200), work),
            Rect::new(650, 400, 300, 200)
        );
        // A parent at the edge: the dialog stays on screen.
        let parent = Rect::new(1700, 900, 400, 300);
        assert_eq!(
            dialog_rect(parent, (600, 400), work),
            Rect::new(1320, 680, 600, 400)
        );
    }
}
