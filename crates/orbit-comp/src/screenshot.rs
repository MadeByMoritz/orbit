// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Screenshots: the screen (`Print`), the active window with its frame
//! (`Mod+Print`) and an area chosen with the mouse (`Shift+Print`).
//!
//! Pixels are read back on the compositor thread (one offscreen render,
//! a few milliseconds); encoding the PNG and writing the file happen in a
//! worker thread, so the desktop never stutters. A finished picture lands
//! in "Bilder/Bildschirmfotos" (the XDG pictures directory), goes to the
//! clipboard as `image/png` and is announced over IPC for the notification.
//!
//! The area selection is a mode of the compositor: the output darkens, the
//! pointer becomes a crosshair, dragging draws a rectangle with its size,
//! releasing takes the picture and Esc or the right button cancels.

use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};

use orbit_i18n::{language, Language};
use orbit_ipc::Event;
use orbit_xdg::{BaseDirs, UserDir, UserDirs};
use smithay::input::pointer::CursorIcon;
use smithay::reexports::calloop::channel::{self, Channel, Event as ChannelEvent};
use smithay::wayland::selection::data_device::set_data_device_selection;
use tracing::{info, warn};

use crate::layout::Rect;
use crate::state::Comp;

/// Folder below the pictures directory and the start of the file names,
/// in the language of the desktop.
fn names() -> (&'static str, &'static str) {
    match language() {
        Language::German => ("Bildschirmfotos", "Bildschirmfoto"),
        Language::English => ("Screenshots", "Screenshot"),
    }
}

/// Data the compositor offers on the clipboard.
#[derive(Debug, Clone)]
pub enum ClipboardData {
    /// A PNG picture (`image/png`).
    Png(Arc<Vec<u8>>),
    /// The selection of an X11 program, read through XWayland on request.
    X11,
}

/// The screenshot folder: `<XDG_PICTURES_DIR>/Bildschirmfotos`; without a
/// configured pictures directory `~/Bilder` (or an existing `~/Pictures`).
pub fn directory(base: &BaseDirs) -> PathBuf {
    let pictures = UserDirs::load(base)
        .get(UserDir::Pictures)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| {
            // Nothing configured: the folder there is, else the one of the
            // language.
            let (german, english) = (base.home.join("Bilder"), base.home.join("Pictures"));
            match (german.is_dir(), english.is_dir(), language()) {
                (true, false, _) => german,
                (false, true, _) => english,
                (_, _, Language::German) => german,
                (_, _, Language::English) => english,
            }
        });
    pictures.join(names().0)
}

/// Local date and time as (year, month, day, hour, minute, second).
pub fn local_now() -> (i32, u32, u32, u32, u32, u32) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as libc::time_t)
        .unwrap_or(0);
    // SAFETY: `tm` is plain old data that localtime_r fills completely; both
    // pointers are valid for the call. localtime_r is the thread-safe form.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut tm).is_null() {
            return (1970, 1, 1, 0, 0, 0);
        }
        tm
    };
    (
        tm.tm_year + 1900,
        (tm.tm_mon + 1) as u32,
        tm.tm_mday as u32,
        tm.tm_hour as u32,
        tm.tm_min as u32,
        tm.tm_sec as u32,
    )
}

/// `Bildschirmfoto_2026-12-15_12-30-05.png`, with `-2`, `-3` ... if taken.
pub fn file_path(dir: &Path, time: (i32, u32, u32, u32, u32, u32)) -> PathBuf {
    let (y, mo, d, h, mi, s) = time;
    let name = names().1;
    let stem = format!("{name}_{y:04}-{mo:02}-{d:02}_{h:02}-{mi:02}-{s:02}");
    let mut path = dir.join(format!("{stem}.png"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{stem}-{n}.png"));
        n += 1;
    }
    path
}

/// Cut `rect` (physical pixels) out of RGBA pixels of `width` x `height`.
pub fn crop(pixels: &[u8], width: u32, height: u32, rect: Rect) -> Option<(u32, u32, Vec<u8>)> {
    let x0 = rect.x.clamp(0, width as i32) as usize;
    let y0 = rect.y.clamp(0, height as i32) as usize;
    let x1 = (rect.x + rect.w).clamp(0, width as i32) as usize;
    let y1 = (rect.y + rect.h).clamp(0, height as i32) as usize;
    if x1 <= x0 || y1 <= y0 || pixels.len() < (width * height * 4) as usize {
        return None;
    }
    let stride = width as usize * 4;
    let mut out = Vec::with_capacity((x1 - x0) * (y1 - y0) * 4);
    for y in y0..y1 {
        out.extend_from_slice(&pixels[y * stride + x0 * 4..y * stride + x1 * 4]);
    }
    Some(((x1 - x0) as u32, (y1 - y0) as u32, out))
}

/// The rectangle between two corners in logical coordinates, at least one
/// pixel in each direction.
pub fn span(a: (f64, f64), b: (f64, f64)) -> Rect {
    let x0 = a.0.min(b.0).floor() as i32;
    let y0 = a.1.min(b.1).floor() as i32;
    let x1 = (a.0.max(b.0).ceil() as i32).max(x0 + 1);
    let y1 = (a.1.max(b.1).ceil() as i32).max(y0 + 1);
    Rect::new(x0, y0, x1 - x0, y1 - y0)
}

/// A running area selection.
#[derive(Debug, Clone, PartialEq)]
pub struct Selection {
    pub output: String,
    /// Where the left button went down, global logical.
    pub anchor: Option<(f64, f64)>,
    pub pointer: (f64, f64),
    /// A picture of the area is taken; otherwise the area is only told.
    pub picture: bool,
}

impl Selection {
    pub fn rect(&self) -> Option<Rect> {
        self.anchor.map(|a| span(a, self.pointer))
    }
}

struct Job {
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    path: PathBuf,
}

struct Done {
    path: PathBuf,
    result: Result<Arc<Vec<u8>>, String>,
}

/// Screenshot state of the compositor.
#[derive(Default)]
pub struct Screenshots {
    jobs: Option<mpsc::Sender<Job>>,
    pub selection: Option<Selection>,
    /// Dimming and frame of the selection, per output.
    pub overlay: Vec<smithay::backend::renderer::element::solid::SolidColorBuffer>,
    /// The size label of the selection and the text it shows.
    pub label: Option<(
        String,
        smithay::backend::renderer::element::memory::MemoryRenderBuffer,
    )>,
}

fn worker(jobs: mpsc::Receiver<Job>, done: channel::Sender<Done>) {
    while let Ok(job) = jobs.recv() {
        let result =
            crate::render::encode_png(job.width, job.height, &job.pixels).and_then(|png| {
                if let Some(dir) = job.path.parent() {
                    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                }
                std::fs::write(&job.path, &png)
                    .map_err(|e| format!("{}: {e}", job.path.display()))?;
                Ok(Arc::new(png))
            });
        if done
            .send(Done {
                path: job.path,
                result,
            })
            .is_err()
        {
            return;
        }
    }
}

impl Comp {
    fn screenshot_jobs(&mut self) -> Option<mpsc::Sender<Job>> {
        if let Some(tx) = &self.screenshots.jobs {
            return Some(tx.clone());
        }
        let (done_tx, done_rx): (channel::Sender<Done>, Channel<Done>) = channel::channel();
        let (job_tx, job_rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("screenshot".into())
            .spawn(move || worker(job_rx, done_tx));
        if let Err(e) = spawned {
            warn!("cannot start the screenshot thread: {e}");
            return None;
        }
        let inserted = self.lh.insert_source(done_rx, |event, _, comp| {
            if let ChannelEvent::Msg(done) = event {
                comp.screenshot_done(done);
            }
        });
        if let Err(e) = inserted {
            warn!("cannot receive screenshots: {e}");
            return None;
        }
        self.screenshots.jobs = Some(job_tx.clone());
        Some(job_tx)
    }

    fn save_pixels(&mut self, width: u32, height: u32, pixels: Vec<u8>) -> Result<(), String> {
        let base = BaseDirs::from_process();
        orbit_settings::language::apply(&orbit_settings::Store::from_base(&base));
        let dir = directory(&base);
        let path = file_path(&dir, local_now());
        let tx = self
            .screenshot_jobs()
            .ok_or("screenshots are not available")?;
        tx.send(Job {
            pixels,
            width,
            height,
            path,
        })
        .map_err(|_| {
            self.screenshots.jobs = None;
            "the screenshot thread ended".to_owned()
        })
    }

    fn screenshot_done(&mut self, done: Done) {
        match done.result {
            Ok(png) => {
                let path = done.path.to_string_lossy().into_owned();
                info!(%path, "screenshot saved");
                set_data_device_selection(
                    &self.dh,
                    &self.seat,
                    vec!["image/png".into()],
                    ClipboardData::Png(png),
                );
                self.ipc_broadcast(Event::ScreenshotSaved { path });
            }
            Err(e) => {
                warn!("screenshot not saved: {e}");
                self.ipc_broadcast(Event::ScreenshotCancelled);
            }
        }
    }

    /// `Print`: the output under the pointer (or the active one).
    pub fn screenshot_screen(&mut self) -> Result<(), String> {
        let output = self
            .space
            .output_under(self.pointer_location())
            .next()
            .cloned()
            .or_else(|| self.current_output())
            .ok_or("no output")?;
        let (w, h, pixels) = crate::backend::capture(self, &output)?;
        self.save_pixels(w, h, pixels)
    }

    /// `Mod+Print`: the focused window with its frame.
    pub fn screenshot_window(&mut self) -> Result<(), String> {
        let id = self.focused.ok_or("no active window")?;
        let (w, h, pixels) = crate::backend::capture_window(self, id)?;
        self.save_pixels(w, h, pixels)
    }

    /// `Shift+Print`: start choosing an area.
    pub fn screenshot_area(&mut self) -> Result<(), String> {
        self.choose_area(true)
    }

    /// `select-area`: the same choice, but the area is told, not taken.
    pub fn select_area(&mut self) -> Result<(), String> {
        self.choose_area(false)
    }

    fn choose_area(&mut self, picture: bool) -> Result<(), String> {
        let pos = self.pointer_location();
        let output = self
            .space
            .output_under(pos)
            .next()
            .cloned()
            .or_else(|| self.current_output())
            .ok_or("no output")?;
        self.drag = None;
        self.screenshots.selection = Some(Selection {
            output: output.name(),
            anchor: None,
            pointer: (pos.x, pos.y),
            picture,
        });
        self.set_cursor_icon(Some(CursorIcon::Crosshair));
        crate::backend::queue_redraw(self, &output);
        Ok(())
    }

    /// Leave the area selection without a picture.
    pub fn cancel_selection(&mut self) {
        if self.end_selection() {
            self.ipc_broadcast(Event::ScreenshotCancelled);
        }
    }

    /// Takes the overlay of the area selection away; whether there was one.
    fn end_selection(&mut self) -> bool {
        let Some(sel) = self.screenshots.selection.take() else {
            return false;
        };
        self.set_cursor_icon(None);
        if let Some(o) = self.output_by_name(&sel.output) {
            crate::backend::queue_redraw(self, &o);
        }
        true
    }

    /// The pointer moved during a selection; it stays on its output.
    pub fn selection_motion(&mut self, x: f64, y: f64) {
        let Some(sel) = self.screenshots.selection.as_mut() else {
            return;
        };
        sel.pointer = (x, y);
        let name = sel.output.clone();
        if let Some(o) = self.output_by_name(&name) {
            crate::backend::queue_redraw(self, &o);
        }
    }

    pub fn selection_press(&mut self, x: f64, y: f64) {
        if let Some(sel) = self.screenshots.selection.as_mut() {
            sel.anchor = Some((x, y));
            sel.pointer = (x, y);
        }
    }

    /// Button released: take the picture of the chosen area.
    pub fn selection_release(&mut self) {
        let Some(sel) = self.screenshots.selection.clone() else {
            return;
        };
        let Some(rect) = sel.rect() else {
            return;
        };
        // A click without dragging chooses nothing: it used to save a
        // picture of one pixel. The selection goes on until an area is
        // dragged or it is left with Escape or the right button.
        if sel.anchor == Some(sel.pointer) {
            if let Some(sel) = self.screenshots.selection.as_mut() {
                sel.anchor = None;
            }
            return;
        }
        self.end_selection();
        if !sel.picture {
            // On its screen, as far as it lies on it.
            let told = self
                .output_by_name(&sel.output)
                .and_then(|o| self.output_rect(&o))
                .and_then(|geo| {
                    let x0 = rect.x.max(geo.x);
                    let y0 = rect.y.max(geo.y);
                    let x1 = (rect.x + rect.w).min(geo.x + geo.w);
                    let y1 = (rect.y + rect.h).min(geo.y + geo.h);
                    (x1 > x0 && y1 > y0).then(|| Event::AreaChosen {
                        output: sel.output.clone(),
                        x: x0 - geo.x,
                        y: y0 - geo.y,
                        width: x1 - x0,
                        height: y1 - y0,
                    })
                });
            self.ipc_broadcast(told.unwrap_or(Event::ScreenshotCancelled));
            return;
        }
        if let Err(e) = self.capture_area(&sel.output, rect) {
            warn!("screenshot failed: {e}");
            self.ipc_broadcast(Event::ScreenshotCancelled);
        }
    }

    fn capture_area(&mut self, output: &str, rect: Rect) -> Result<(), String> {
        let output = self.output_by_name(output).ok_or("output is gone")?;
        let geo = self.output_rect(&output).ok_or("output is gone")?;
        let scale = output.current_scale().fractional_scale();
        let (w, h, pixels) = crate::backend::capture(self, &output)?;
        let physical = Rect::new(
            ((rect.x - geo.x) as f64 * scale).round() as i32,
            ((rect.y - geo.y) as f64 * scale).round() as i32,
            (rect.w as f64 * scale).round() as i32,
            (rect.h as f64 * scale).round() as i32,
        );
        let (cw, ch, cut) = crop(&pixels, w, h, physical).ok_or("empty area")?;
        self.save_pixels(cw, ch, cut)
    }

    /// Hand clipboard data of the compositor to a client.
    pub fn send_clipboard(&self, mime_type: &str, fd: OwnedFd, data: &ClipboardData) {
        let ClipboardData::Png(bytes) = data else {
            return;
        };
        if mime_type != "image/png" {
            return;
        }
        let bytes = bytes.clone();
        // A slow reader must not hold up the compositor.
        let spawned = std::thread::Builder::new()
            .name("clipboard".into())
            .spawn(move || {
                let mut file = std::fs::File::from(fd);
                if let Err(e) = std::io::Write::write_all(&mut file, &bytes) {
                    tracing::debug!("clipboard transfer ended early: {e}");
                }
            });
        if let Err(e) = spawned {
            warn!("cannot send the clipboard: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_are_dated_and_unique() {
        let dir = std::env::temp_dir().join(format!("orbit-shot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap_or_default();
        let t = (2026, 12, 5, 9, 3, 7);
        let first = file_path(&dir, t);
        assert_eq!(
            first.file_name().and_then(|n| n.to_str()),
            Some("Bildschirmfoto_2026-12-05_09-03-07.png")
        );
        std::fs::write(&first, b"x").unwrap_or_default();
        let second = file_path(&dir, t);
        assert!(second.to_string_lossy().ends_with("09-03-07-2.png"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn directory_follows_user_dirs() {
        let home = std::env::temp_dir().join(format!("orbit-shot-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".config")).unwrap_or_default();
        let env = orbit_xdg::basedir::Env::from_pairs([("HOME", home.as_os_str())]);
        let base = BaseDirs::from_env(&env);
        assert_eq!(directory(&base), home.join("Bilder/Bildschirmfotos"));
        std::fs::write(
            home.join(".config/user-dirs.dirs"),
            "XDG_PICTURES_DIR=\"$HOME/Fotos\"\n",
        )
        .unwrap_or_default();
        assert_eq!(directory(&base), home.join("Fotos/Bildschirmfotos"));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn crop_cuts_and_clamps() {
        // 3 x 2 pixels, each pixel's red channel is its index.
        let pixels: Vec<u8> = (0..6u8).flat_map(|i| [i, 0, 0, 255]).collect();
        let (w, h, out) = crop(&pixels, 3, 2, Rect::new(1, 0, 2, 2)).unwrap_or_default();
        assert_eq!((w, h), (2, 2));
        let reds: Vec<u8> = out.chunks(4).map(|p| p[0]).collect();
        assert_eq!(reds, vec![1, 2, 4, 5]);
        let (w, h, _) = crop(&pixels, 3, 2, Rect::new(2, 1, 10, 10)).unwrap_or_default();
        assert_eq!((w, h), (1, 1));
        assert!(crop(&pixels, 3, 2, Rect::new(5, 5, 2, 2)).is_none());
    }

    #[test]
    fn span_normalises_corners() {
        assert_eq!(span((10.5, 20.0), (4.0, 2.2)), Rect::new(4, 2, 7, 18));
        assert_eq!(span((3.0, 3.0), (3.0, 3.0)), Rect::new(3, 3, 1, 1));
    }
}
