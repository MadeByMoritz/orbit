// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Desktops: tiling tree plus floating layer and window states.

use std::collections::HashMap;

use super::{neighbor, Direction, Rect, Tree, WindowHandle};

/// Number of desktops per output.
pub const DESKTOP_COUNT: usize = 9;

/// Step for moving floating windows with the keyboard, in logical pixels.
const FLOAT_STEP: i32 = 32;
/// Smallest floating window the keyboard resize goes down to.
const MIN_FLOAT: (i32, i32) = (160, 100);
/// Step for changing split ratios with the keyboard.
const RATIO_STEP: f32 = 0.05;

/// How a window is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mode {
    Tiled,
    Floating,
    Maximized,
    Fullscreen,
}

/// Where a visible window goes, in stacking order (bottom first).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement<W> {
    pub window: W,
    pub rect: Rect,
    pub mode: Mode,
}

/// A minimised window and where it came from.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Minimized<W> {
    window: W,
    floating: bool,
}

/// Free layout saved when tiling is switched on, restored when it is
/// switched off again.
#[derive(Debug, Clone)]
struct Saved<W> {
    floating: Vec<(W, Rect)>,
    minimized: Vec<Minimized<W>>,
    maximized: Vec<W>,
}

/// Offset between cascaded windows, in logical pixels.
const CASCADE_STEP: i32 = 32;

/// One desktop of one output.
///
/// A desktop is free by default: windows float, overlap and keep their
/// geometry. Switching tiling on arranges all of them in the tree; switching
/// it off restores exactly the free layout from before.
#[derive(Debug, Clone)]
pub struct Desktop<W> {
    tree: Tree<W>,
    /// Floating windows, bottom first.
    floating: Vec<(W, Rect)>,
    minimized: Vec<Minimized<W>>,
    /// Last floating geometry of windows that are tiled now.
    float_memory: HashMap<W, Rect>,
    fullscreen: Option<W>,
    maximized: Vec<W>,
    /// Focus history, most recent last. The last entry is the focus.
    history: Vec<W>,
    tiling: bool,
    saved: Option<Saved<W>>,
    /// Floating windows that stay above the others.
    above: Vec<W>,
}

impl<W> Default for Desktop<W> {
    fn default() -> Self {
        Self {
            tree: Tree::default(),
            floating: Vec::new(),
            minimized: Vec::new(),
            float_memory: HashMap::new(),
            fullscreen: None,
            maximized: Vec::new(),
            history: Vec::new(),
            tiling: false,
            saved: None,
            above: Vec::new(),
        }
    }
}

impl<W: WindowHandle> Desktop<W> {
    pub fn tree(&self) -> &Tree<W> {
        &self.tree
    }

    pub fn tree_mut(&mut self) -> &mut Tree<W> {
        &mut self.tree
    }

    /// The focused window, if it is visible.
    pub fn focus(&self) -> Option<W> {
        self.history.last().copied()
    }

    pub fn contains(&self, w: W) -> bool {
        self.tree.contains(w) || self.is_floating(w) || self.is_minimized(w)
    }

    pub fn is_floating(&self, w: W) -> bool {
        self.floating.iter().any(|(x, _)| *x == w)
    }

    pub fn is_minimized(&self, w: W) -> bool {
        self.minimized.iter().any(|m| m.window == w)
    }

    pub fn is_fullscreen(&self, w: W) -> bool {
        self.fullscreen == Some(w)
    }

    pub fn is_maximized(&self, w: W) -> bool {
        self.maximized.contains(&w)
    }

    pub fn fullscreen_window(&self) -> Option<W> {
        self.fullscreen
    }

    pub fn is_empty(&self) -> bool {
        self.tree.is_empty() && self.floating.is_empty() && self.minimized.is_empty()
    }

    /// All windows of this desktop, including minimised ones.
    pub fn windows(&self) -> Vec<W> {
        let mut out = self.tree.windows();
        out.extend(self.floating.iter().map(|(w, _)| *w));
        out.extend(self.minimized.iter().map(|m| m.window));
        out
    }

    /// Add a window. With `floating` it goes to the floating layer at that
    /// geometry, otherwise it splits the focused tiled window. It gets focus.
    pub fn add(&mut self, w: W, floating: Option<Rect>, area: Rect, gap: i32) {
        if self.contains(w) {
            return;
        }
        match floating {
            Some(rect) => self.floating.push((w, rect.clamp_into(area))),
            None => {
                let target = self
                    .history
                    .iter()
                    .rev()
                    .copied()
                    .find(|x| self.tree.contains(*x));
                self.tree.insert(w, target, area, gap);
            }
        }
        // A new window ends fullscreen on this desktop, otherwise it would
        // open hidden behind it; a new tile does the same to maximised
        // tiles. Floating windows just open above.
        self.fullscreen = None;
        if floating.is_none() {
            let tree = &self.tree;
            self.maximized.retain(|x| !tree.contains(*x));
        }
        self.set_focus(w);
    }

    /// Remove a window completely. Returns whether it was here.
    pub fn remove(&mut self, w: W) -> bool {
        let present = self.contains(w);
        self.tree.remove(w);
        self.floating.retain(|(x, _)| *x != w);
        self.minimized.retain(|m| m.window != w);
        self.float_memory.remove(&w);
        self.history.retain(|x| *x != w);
        self.above.retain(|x| *x != w);
        if let Some(saved) = self.saved.as_mut() {
            saved.floating.retain(|(x, _)| *x != w);
            saved.minimized.retain(|m| m.window != w);
            saved.maximized.retain(|x| *x != w);
        }
        if self.fullscreen == Some(w) {
            self.fullscreen = None;
        }
        self.maximized.retain(|x| *x != w);
        present
    }

    /// Focus a visible window; floating windows are raised.
    pub fn set_focus(&mut self, w: W) -> bool {
        if !self.contains(w) || self.is_minimized(w) {
            return false;
        }
        self.history.retain(|x| *x != w);
        self.history.push(w);
        self.raise(w);
        true
    }

    /// Every window in the order it was last used, the focused one first:
    /// the focus history backwards, then windows that never had the focus,
    /// then the minimised ones, the one minimised last first. The order
    /// the window switcher goes through.
    pub fn recent(&self) -> Vec<W> {
        let mut out: Vec<W> = self.history.iter().rev().copied().collect();
        let minimized: Vec<W> = self.minimized.iter().rev().map(|m| m.window).collect();
        for w in self.windows() {
            if !out.contains(&w) && !minimized.contains(&w) {
                out.push(w);
            }
        }
        out.extend(minimized);
        out
    }

    /// Floating windows in stacking order, bottom first.
    pub fn stacking(&self) -> Vec<W> {
        self.floating.iter().map(|(w, _)| *w).collect()
    }

    /// Puts a floating window on top without focusing it.
    pub fn raise(&mut self, w: W) {
        if let Some(pos) = self.floating.iter().position(|(x, _)| *x == w) {
            let entry = self.floating.remove(pos);
            self.floating.push(entry);
        }
    }

    /// Visible windows with their geometry, bottom first.
    ///
    /// `work_area` excludes panels (exclusive zones), `output_area` is the
    /// whole output and is used for fullscreen windows.
    pub fn arrange(&self, work_area: Rect, output_area: Rect, gap: i32) -> Vec<Placement<W>> {
        let inner = work_area.inset(gap);
        let mut out: Vec<Placement<W>> = self
            .tree
            .arrange(inner, gap)
            .into_iter()
            .map(|(window, rect)| Placement {
                window,
                rect,
                mode: Mode::Tiled,
            })
            .collect();
        // A maximised tile covers the others.
        out.sort_by_key(|p| self.is_maximized(p.window));
        // Floating windows keep their order, also maximised ones; those
        // kept above go last.
        let floating = self
            .floating
            .iter()
            .filter(|(w, _)| !self.above.contains(w))
            .chain(self.floating.iter().filter(|(w, _)| self.above.contains(w)));
        out.extend(floating.map(|&(window, rect)| Placement {
            window,
            rect,
            mode: Mode::Floating,
        }));
        for p in &mut out {
            if self.is_maximized(p.window) {
                p.rect = inner;
                p.mode = Mode::Maximized;
            }
        }
        let mut lift = |w: W, rect: Rect, mode: Mode| {
            if let Some(pos) = out.iter().position(|p| p.window == w) {
                out.remove(pos);
                out.push(Placement {
                    window: w,
                    rect,
                    mode,
                });
            }
        };
        if let Some(w) = self.fullscreen {
            lift(w, output_area, Mode::Fullscreen);
        }
        out
    }

    /// Geometry of a visible window.
    pub fn rect_of(&self, w: W, work_area: Rect, output_area: Rect, gap: i32) -> Option<Rect> {
        self.arrange(work_area, output_area, gap)
            .into_iter()
            .find(|p| p.window == w)
            .map(|p| p.rect)
    }

    /// Move focus to the neighbour in `dir`. Returns the new focus.
    pub fn focus_dir(
        &mut self,
        dir: Direction,
        work_area: Rect,
        output_area: Rect,
        gap: i32,
    ) -> Option<W> {
        let focus = self.focus()?;
        let placements = self.arrange(work_area, output_area, gap);
        let from = placements.iter().find(|p| p.window == focus)?.rect;
        let candidates: Vec<(W, Rect)> = placements
            .iter()
            .filter(|p| p.window != focus)
            .map(|p| (p.window, p.rect))
            .collect();
        let next = neighbor(from, dir, &candidates)?;
        self.set_focus(next);
        Some(next)
    }

    /// Move the focused window: floating windows by a fixed step, tiled
    /// windows through the tree.
    pub fn move_dir(&mut self, dir: Direction, work_area: Rect, gap: i32) -> bool {
        let Some(focus) = self.focus() else {
            return false;
        };
        if self.fullscreen == Some(focus) || self.is_maximized(focus) {
            return false;
        }
        if let Some(entry) = self.floating.iter_mut().find(|(x, _)| *x == focus) {
            let (dx, dy) = match dir {
                Direction::Left => (-FLOAT_STEP, 0),
                Direction::Right => (FLOAT_STEP, 0),
                Direction::Up => (0, -FLOAT_STEP),
                Direction::Down => (0, FLOAT_STEP),
            };
            let moved = Rect::new(entry.1.x + dx, entry.1.y + dy, entry.1.w, entry.1.h)
                .clamp_into(work_area);
            let changed = moved != entry.1;
            entry.1 = moved;
            return changed;
        }
        self.tree.move_dir(focus, dir, work_area.inset(gap), gap)
    }

    /// Swap the focused tiled window with its tiled neighbour in `dir`.
    pub fn swap_dir(&mut self, dir: Direction, work_area: Rect, gap: i32) -> bool {
        let Some(focus) = self.focus() else {
            return false;
        };
        let rects = self.tree.arrange(work_area.inset(gap), gap);
        let Some(&(_, from)) = rects.iter().find(|(x, _)| *x == focus) else {
            return false;
        };
        match neighbor(from, dir, &rects) {
            Some(other) => self.tree.swap(focus, other),
            None => false,
        }
    }

    /// Change the split next to the focused window.
    /// Resize the focused window: tiles move their split line in `dir`,
    /// floating windows grow to the right/bottom or shrink from there by
    /// 5 % of the work area.
    pub fn resize_dir(&mut self, dir: Direction, work_area: Rect) -> bool {
        let Some(focus) = self.focus() else {
            return false;
        };
        if let Some(entry) = self.floating.iter_mut().find(|(x, _)| *x == focus) {
            let dw = (work_area.w as f32 * RATIO_STEP).round() as i32;
            let dh = (work_area.h as f32 * RATIO_STEP).round() as i32;
            let r = entry.1;
            let least = self.tree.minimum(focus);
            let (w, h) = match dir {
                Direction::Right => (r.w + dw, r.h),
                Direction::Left => (r.w - dw, r.h),
                Direction::Down => (r.w, r.h + dh),
                Direction::Up => (r.w, r.h - dh),
            };
            let resized = Rect::new(
                r.x,
                r.y,
                w.max(MIN_FLOAT.0.max(least.0)).min(work_area.w),
                h.max(MIN_FLOAT.1.max(least.1)).min(work_area.h),
            )
            .clamp_into(work_area);
            let changed = resized != r;
            entry.1 = resized;
            return changed;
        }
        self.tree.resize(focus, dir, RATIO_STEP)
    }

    /// Change the geometry of a floating window, e.g. after a mouse drag.
    pub fn set_floating_rect(&mut self, w: W, rect: Rect) -> bool {
        match self.floating.iter_mut().find(|(x, _)| *x == w) {
            Some(entry) => {
                entry.1 = rect;
                true
            }
            None => false,
        }
    }

    /// Switch a window between tiled and floating. Floating windows get their
    /// last floating geometry back or are centred at two thirds of the area.
    pub fn toggle_floating(&mut self, w: W, work_area: Rect, gap: i32) -> bool {
        if self.fullscreen == Some(w) {
            return false;
        }
        // In the free layout every window floats; there is no tree to join.
        if !self.tiling && self.tree.is_empty() && self.is_floating(w) {
            return false;
        }
        if let Some(pos) = self.floating.iter().position(|(x, _)| *x == w) {
            let (_, rect) = self.floating.remove(pos);
            self.float_memory.insert(w, rect);
            let target = self
                .history
                .iter()
                .rev()
                .copied()
                .find(|x| *x != w && self.tree.contains(*x));
            self.tree.insert(w, target, work_area.inset(gap), gap);
            self.set_focus(w);
            return true;
        }
        if !self.tree.contains(w) {
            return false;
        }
        self.tree.remove(w);
        self.maximized.retain(|x| *x != w);
        let rect = self
            .float_memory
            .remove(&w)
            .unwrap_or_else(|| work_area.centered(work_area.w * 2 / 3, work_area.h * 2 / 3))
            .clamp_into(work_area);
        self.floating.push((w, rect));
        self.set_focus(w);
        true
    }

    pub fn set_fullscreen(&mut self, w: W, on: bool) -> bool {
        if !self.contains(w) || self.is_minimized(w) {
            return false;
        }
        let before = self.fullscreen;
        if on {
            self.fullscreen = Some(w);
            self.set_focus(w);
        } else if self.fullscreen == Some(w) {
            self.fullscreen = None;
        }
        before != self.fullscreen
    }

    pub fn toggle_fullscreen(&mut self, w: W) -> bool {
        let on = self.fullscreen != Some(w);
        self.set_fullscreen(w, on)
    }

    /// Maximise a window over the work area; the tree keeps its slot so it
    /// returns there when restored.
    pub fn set_maximized(&mut self, w: W, on: bool) -> bool {
        if !self.contains(w) || self.is_minimized(w) {
            return false;
        }
        let before = self.is_maximized(w);
        if on {
            self.set_focus(w);
            if !before {
                self.maximized.push(w);
            }
        } else {
            self.maximized.retain(|x| *x != w);
        }
        before != on
    }

    pub fn toggle_maximized(&mut self, w: W) -> bool {
        let on = !self.is_maximized(w);
        self.set_maximized(w, on)
    }

    /// Hide a window until it is restored. Focus moves to the previous one.
    pub fn minimize(&mut self, w: W) -> bool {
        if self.is_minimized(w) || !self.contains(w) {
            return false;
        }
        let floating = self.is_floating(w);
        if floating {
            if let Some(pos) = self.floating.iter().position(|(x, _)| *x == w) {
                let (_, rect) = self.floating.remove(pos);
                self.float_memory.insert(w, rect);
            }
        } else {
            self.tree.remove(w);
        }
        if self.fullscreen == Some(w) {
            self.fullscreen = None;
        }
        self.maximized.retain(|x| *x != w);
        self.history.retain(|x| *x != w);
        self.minimized.push(Minimized {
            window: w,
            floating,
        });
        true
    }

    /// Bring a minimised window back to where it came from.
    pub fn unminimize(&mut self, w: W, work_area: Rect, gap: i32) -> bool {
        let Some(pos) = self.minimized.iter().position(|m| m.window == w) else {
            return false;
        };
        let entry = self.minimized.remove(pos);
        if entry.floating {
            let rect = self
                .float_memory
                .remove(&w)
                .unwrap_or_else(|| work_area.centered(work_area.w * 2 / 3, work_area.h * 2 / 3));
            self.floating.push((w, rect.clamp_into(work_area)));
        } else {
            let target = self
                .history
                .last()
                .copied()
                .filter(|x| self.tree.contains(*x));
            self.tree.insert(w, target, work_area.inset(gap), gap);
        }
        self.set_focus(w);
        true
    }

    pub fn is_tiling(&self) -> bool {
        self.tiling
    }

    pub fn is_keep_above(&self, w: W) -> bool {
        self.above.contains(&w)
    }

    /// Keep a window above the others (only effective while it floats).
    pub fn set_keep_above(&mut self, w: W, on: bool) -> bool {
        if !self.contains(w) || self.is_keep_above(w) == on {
            return false;
        }
        if on {
            self.above.push(w);
        } else {
            self.above.retain(|x| *x != w);
        }
        true
    }

    /// A free spot for a new floating window of `size`: centred for the
    /// first window, then stepped down and right from the topmost one, always
    /// inside `work_area`.
    pub fn cascade(&self, size: (i32, i32), work_area: Rect) -> Rect {
        let base = work_area.centered(size.0, size.1);
        let taken = |r: &Rect| self.floating.iter().any(|(_, f)| f.x == r.x && f.y == r.y);
        let mut rect = base;
        for step in 1..=16 {
            if !taken(&rect) {
                break;
            }
            rect = Rect::new(
                base.x + step * CASCADE_STEP,
                base.y + step * CASCADE_STEP,
                base.w,
                base.h,
            );
            if rect.clamp_into(work_area) != rect {
                // Wrap around to the top left of the area.
                rect = Rect::new(
                    work_area.x + (step % 8) * CASCADE_STEP,
                    work_area.y + (step % 8) * CASCADE_STEP,
                    base.w,
                    base.h,
                );
            }
        }
        rect.clamp_into(work_area)
    }

    /// Switch between the free layout and tiling. Tiling takes every window
    /// of the desktop, including minimised ones; switching back restores
    /// positions, sizes, stacking and minimised state exactly. Windows that
    /// appeared in between are cascaded.
    pub fn toggle_tiling(&mut self, work_area: Rect, gap: i32) {
        if self.tiling {
            self.untile(work_area, gap);
        } else {
            self.tile(work_area, gap);
        }
    }

    fn tile(&mut self, work_area: Rect, gap: i32) {
        let saved = Saved {
            floating: self.floating.clone(),
            minimized: self.minimized.clone(),
            maximized: std::mem::take(&mut self.maximized),
        };
        let inner = work_area.inset(gap);
        let mut order: Vec<W> = self.floating.iter().map(|(w, _)| *w).collect();
        order.extend(self.minimized.iter().map(|m| m.window));
        for (w, rect) in &self.floating {
            self.float_memory.insert(*w, *rect);
        }
        self.floating.clear();
        self.minimized.clear();
        for w in order {
            let target = self.tree.windows().last().copied();
            self.tree.insert(w, target, inner, gap);
        }
        // Keep the focused window focused; others follow the stacking order.
        if let Some(focus) = self.focus() {
            self.history.retain(|x| *x != focus);
            self.history.push(focus);
        } else if let Some(last) = self.tree.windows().last().copied() {
            self.history.push(last);
        }
        self.saved = Some(saved);
        self.tiling = true;
    }

    fn untile(&mut self, work_area: Rect, gap: i32) {
        let saved = self.saved.take().unwrap_or(Saved {
            floating: Vec::new(),
            minimized: Vec::new(),
            maximized: Vec::new(),
        });
        let mut present: Vec<W> = self.tree.windows();
        present.extend(self.floating.iter().map(|(w, _)| *w));
        let currently_minimized: Vec<Minimized<W>> = self.minimized.clone();
        present.extend(currently_minimized.iter().map(|m| m.window));
        let tiled_rects: HashMap<W, Rect> = self
            .tree
            .arrange(work_area.inset(gap), gap)
            .into_iter()
            .collect();

        self.tree = Tree::default();
        self.floating.clear();
        self.minimized.clear();
        for (w, rect) in &saved.floating {
            if present.contains(w) {
                self.floating.push((*w, *rect));
            }
        }
        for m in &saved.minimized {
            if present.contains(&m.window) {
                self.minimized.push(*m);
            }
        }
        // Windows that opened while tiling: cascade them in their tile size,
        // keeping a minimised state they got in between.
        for w in present {
            if self.floating.iter().any(|(x, _)| *x == w)
                || self.minimized.iter().any(|m| m.window == w)
            {
                continue;
            }
            if currently_minimized.iter().any(|m| m.window == w) {
                self.minimized.push(Minimized {
                    window: w,
                    floating: true,
                });
                continue;
            }
            let size = tiled_rects
                .get(&w)
                .map(|r| (r.w, r.h))
                .unwrap_or((work_area.w * 2 / 3, work_area.h * 2 / 3));
            let rect = self.cascade(size, work_area);
            self.floating.push((w, rect));
        }
        for m in &mut self.minimized {
            m.floating = true;
        }
        self.maximized = saved
            .maximized
            .into_iter()
            .filter(|w| self.floating.iter().any(|(x, _)| x == w))
            .collect();
        let visible: Vec<W> = self
            .history
            .iter()
            .copied()
            .filter(|w| !self.is_minimized(*w))
            .collect();
        self.history = visible;
        self.tiling = false;
    }

    /// Put `w` into the tiling tree next to `target` (drag and drop). A
    /// floating `w` becomes tiled; dropping on itself does nothing.
    pub fn move_next_to(&mut self, w: W, target: W, side: Direction) -> bool {
        if w == target || !self.tree.contains(target) || self.is_minimized(w) || !self.contains(w) {
            return false;
        }
        if let Some(pos) = self.floating.iter().position(|(x, _)| *x == w) {
            let (_, rect) = self.floating.remove(pos);
            self.float_memory.insert(w, rect);
        } else {
            self.tree.remove(w);
        }
        self.maximized.retain(|x| *x != w);
        self.tree.insert_beside(w, target, side)
    }

    /// Take `w` out of the tree and let it float at `rect` (dragged out).
    pub fn float_at(&mut self, w: W, rect: Rect) -> bool {
        if !self.tree.contains(w) {
            return self.set_floating_rect(w, rect);
        }
        self.tree.remove(w);
        self.maximized.retain(|x| *x != w);
        self.floating.push((w, rect));
        self.set_focus(w);
        true
    }

    /// Restore the most recently minimised window.
    pub fn unminimize_last(&mut self, work_area: Rect, gap: i32) -> Option<W> {
        let w = self.minimized.last()?.window;
        self.unminimize(w, work_area, gap).then_some(w)
    }
}

/// The desktops of one output, up to [`DESKTOP_COUNT`].
#[derive(Debug, Clone)]
pub struct Workspace<W> {
    desktops: Vec<Desktop<W>>,
    active: usize,
}

impl<W> Default for Workspace<W> {
    fn default() -> Self {
        Self::new(DESKTOP_COUNT)
    }
}

impl<W> Workspace<W> {
    /// With `count` desktops, at least one.
    pub fn new(count: usize) -> Self {
        Self {
            desktops: (0..count.clamp(1, DESKTOP_COUNT))
                .map(|_| Desktop::default())
                .collect(),
            active: 0,
        }
    }

    /// How many desktops there are.
    pub fn count(&self) -> usize {
        self.desktops.len()
    }
}

impl<W: WindowHandle> Workspace<W> {
    /// Index (0-based) of the visible desktop.
    pub fn active_index(&self) -> usize {
        self.active
    }

    pub fn active(&self) -> &Desktop<W> {
        &self.desktops[self.active]
    }

    pub fn active_mut(&mut self) -> &mut Desktop<W> {
        &mut self.desktops[self.active]
    }

    pub fn desktop(&self, index: usize) -> Option<&Desktop<W>> {
        self.desktops.get(index)
    }

    pub fn desktop_mut(&mut self, index: usize) -> Option<&mut Desktop<W>> {
        self.desktops.get_mut(index)
    }

    /// Desktop `index`, or the last one if there are fewer by now. For
    /// windows that come with a number from before: they must land somewhere.
    pub fn nearest_mut(&mut self, index: usize) -> &mut Desktop<W> {
        let index = index.min(self.desktops.len() - 1);
        &mut self.desktops[index]
    }

    pub fn desktops(&self) -> impl Iterator<Item = &Desktop<W>> {
        self.desktops.iter()
    }

    /// Show desktop `index` (0-based). Returns whether it changed.
    pub fn switch_to(&mut self, index: usize) -> bool {
        if index >= self.desktops.len() || index == self.active {
            return false;
        }
        self.active = index;
        true
    }

    /// Index of the desktop holding `w`.
    pub fn find(&self, w: W) -> Option<usize> {
        self.desktops.iter().position(|d| d.contains(w))
    }

    /// Remove `w` from whichever desktop holds it.
    pub fn remove(&mut self, w: W) -> bool {
        self.desktops.iter_mut().any(|d| d.remove(w))
    }

    /// Send `w` to desktop `index` (0-based). Floating windows keep their
    /// geometry, tiled ones are tiled there.
    pub fn move_to(&mut self, w: W, index: usize, work_area: Rect, gap: i32) -> bool {
        let Some(from) = self.find(w) else {
            return false;
        };
        if from == index || index >= self.desktops.len() {
            return false;
        }
        let floating = self.desktops[from]
            .floating
            .iter()
            .find(|(x, _)| *x == w)
            .map(|(_, r)| *r);
        self.desktops[from].remove(w);
        let target = &mut self.desktops[index];
        let floating = match floating {
            None if !target.tiling => {
                Some(target.cascade((work_area.w * 2 / 3, work_area.h * 2 / 3), work_area))
            }
            other => other,
        };
        target.add(w, floating, work_area, gap);
        true
    }

    /// Have `count` desktops from now on. Windows of those that go away
    /// come to the last one left; minimised ones stay minimised. Returns
    /// whether anything changed.
    pub fn set_count(&mut self, count: usize, work_area: Rect, gap: i32) -> bool {
        let count = count.clamp(1, DESKTOP_COUNT);
        if count == self.desktops.len() {
            return false;
        }
        for from in count..self.desktops.len() {
            for w in self.desktops[from].windows() {
                let minimized = self.desktops[from].is_minimized(w);
                self.move_to(w, count - 1, work_area, gap);
                if minimized {
                    self.desktops[count - 1].minimize(w);
                }
            }
        }
        self.desktops.resize_with(count, Desktop::default);
        self.active = self.active.min(count - 1);
        true
    }

    /// Take all windows out, e.g. when the output disappears.
    pub fn drain(&mut self) -> Vec<(usize, W, Option<Rect>)> {
        let mut out = Vec::new();
        for (index, desktop) in self.desktops.iter_mut().enumerate() {
            for w in desktop.windows() {
                let floating = desktop
                    .floating
                    .iter()
                    .find(|(x, _)| *x == w)
                    .map(|(_, r)| *r);
                out.push((index, w, floating));
            }
            *desktop = Desktop::default();
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUT: Rect = Rect::new(0, 0, 1000, 600);
    const GAP: i32 = 4;

    fn desk(n: u32) -> Desktop<u32> {
        let mut d = Desktop::default();
        for w in 1..=n {
            d.add(w, None, OUT, GAP);
        }
        d
    }

    fn placement(d: &Desktop<u32>, w: u32) -> Option<Placement<u32>> {
        d.arrange(OUT, OUT, GAP).into_iter().find(|p| p.window == w)
    }

    #[test]
    fn recent_lists_by_last_use_and_minimised_windows_last() {
        let mut d = desk(4);
        // Added one after another: the last one has the focus.
        assert_eq!(d.recent(), vec![4, 3, 2, 1]);
        d.set_focus(2);
        assert_eq!(d.recent(), vec![2, 4, 3, 1]);
        d.minimize(4);
        d.minimize(2);
        assert_eq!(d.recent(), vec![3, 1, 2, 4]);
        // A window that comes back has the focus.
        d.unminimize(4, OUT, GAP);
        assert_eq!(d.recent(), vec![4, 3, 1, 2]);
    }

    #[test]
    fn fewer_desktops_lose_no_window() {
        let mut ws: Workspace<u32> = Workspace::new(5);
        for (w, index) in [(1, 0), (2, 1), (3, 3), (4, 4)] {
            if let Some(d) = ws.desktop_mut(index) {
                d.add(w, Some(Rect::new(10, 10, 200, 100)), OUT, GAP);
            }
        }
        if let Some(d) = ws.desktop_mut(4) {
            d.minimize(4);
        }
        assert!(ws.switch_to(4));
        assert!(ws.set_count(2, OUT, GAP));
        assert_eq!((ws.count(), ws.active_index()), (2, 1));
        assert_eq!((ws.find(1), ws.find(2)), (Some(0), Some(1)));
        assert_eq!((ws.find(3), ws.find(4)), (Some(1), Some(1)));
        assert!(ws.active().is_minimized(4) && !ws.active().is_minimized(3));
        assert!(!ws.switch_to(2));
        assert!(ws.nearest_mut(8).contains(3) && ws.nearest_mut(0).contains(1));
        assert!(!ws.set_count(2, OUT, GAP));
        // More again: the new ones are empty. Never none at all.
        assert!(ws.set_count(9, OUT, GAP));
        assert!(ws.desktops().skip(2).all(|d| d.windows().is_empty()));
        assert!(ws.set_count(0, OUT, GAP));
        assert_eq!((ws.count(), ws.active_index()), (1, 0));
        assert_eq!(ws.active().windows().len(), 4);
    }

    #[test]
    fn gaps_apply_to_edges_and_between() {
        let d = desk(2);
        let p = d.arrange(OUT, OUT, GAP);
        assert_eq!(p[0].rect, Rect::new(4, 4, 494, 592));
        assert_eq!(p[1].rect, Rect::new(502, 4, 494, 592));
    }

    #[test]
    fn new_window_takes_focus_and_splits_focused() {
        let mut d = desk(2);
        assert_eq!(d.focus(), Some(2));
        d.set_focus(1);
        d.add(3, None, OUT, GAP);
        assert_eq!(d.focus(), Some(3));
        // 1 was focused, so 3 splits 1 (left column) vertically.
        let r1 = placement(&d, 1).map(|p| p.rect);
        let r3 = placement(&d, 3).map(|p| p.rect);
        assert_eq!(r1.map(|r| r.x), r3.map(|r| r.x));
        assert!(r1.zip(r3).is_some_and(|(a, b)| a.bottom() < b.y));
    }

    #[test]
    fn focus_moves_in_all_directions() {
        // 1 | (2 / 3)
        let mut d = desk(3);
        assert_eq!(d.focus_dir(Direction::Up, OUT, OUT, GAP), Some(2));
        assert_eq!(d.focus_dir(Direction::Down, OUT, OUT, GAP), Some(3));
        assert_eq!(d.focus_dir(Direction::Left, OUT, OUT, GAP), Some(1));
        assert_eq!(d.focus_dir(Direction::Left, OUT, OUT, GAP), None);
        assert_eq!(d.focus(), Some(1));
        assert!(d.focus_dir(Direction::Right, OUT, OUT, GAP).is_some());
    }

    #[test]
    fn focus_reaches_floating_windows() {
        let mut d = desk(1);
        d.add(2, Some(Rect::new(700, 100, 200, 200)), OUT, GAP);
        d.set_focus(1);
        // Window 1 covers the whole area, so nothing is strictly to its right.
        assert_eq!(d.focus_dir(Direction::Right, OUT, OUT, GAP), None);
        d.set_focus(2);
        assert_eq!(d.focus_dir(Direction::Left, OUT, OUT, GAP), Some(1));
    }

    #[test]
    fn swap_exchanges_with_neighbor() {
        let mut d = desk(2);
        let before = placement(&d, 1).map(|p| p.rect);
        assert!(d.swap_dir(Direction::Left, OUT, GAP));
        assert_eq!(placement(&d, 2).map(|p| p.rect), before);
        assert!(!d.swap_dir(Direction::Left, OUT, GAP));
    }

    #[test]
    fn move_tiled_and_floating() {
        let mut d = desk(2);
        assert!(d.move_dir(Direction::Left, OUT, GAP));
        assert_eq!(d.tree().windows(), vec![2, 1]);
        d.add(3, Some(Rect::new(100, 100, 200, 100)), OUT, GAP);
        assert!(d.move_dir(Direction::Right, OUT, GAP));
        assert_eq!(
            placement(&d, 3).map(|p| p.rect),
            Some(Rect::new(132, 100, 200, 100))
        );
        // Clamped at the edge.
        for _ in 0..100 {
            d.move_dir(Direction::Up, OUT, GAP);
        }
        assert_eq!(placement(&d, 3).map(|p| p.rect.y), Some(0));
        assert!(!d.move_dir(Direction::Up, OUT, GAP));
    }

    #[test]
    fn resize_changes_ratio() {
        let mut d = desk(2);
        assert!(d.resize_dir(Direction::Right, OUT));
        let r1 = placement(&d, 1).map(|p| p.rect.w).unwrap_or(0);
        let r2 = placement(&d, 2).map(|p| p.rect.w).unwrap_or(0);
        assert!(r1 > r2);
    }

    #[test]
    fn keyboard_resize_of_floating_windows() {
        let mut d = Desktop::default();
        d.add(1, Some(Rect::new(100, 100, 400, 300)), OUT, GAP);
        assert!(d.resize_dir(Direction::Right, OUT));
        assert_eq!(
            placement(&d, 1).map(|p| p.rect),
            Some(Rect::new(100, 100, 450, 300))
        );
        assert!(d.resize_dir(Direction::Up, OUT));
        assert_eq!(
            placement(&d, 1).map(|p| p.rect),
            Some(Rect::new(100, 100, 450, 270))
        );
        for _ in 0..50 {
            d.resize_dir(Direction::Left, OUT);
        }
        assert_eq!(placement(&d, 1).map(|p| p.rect.w), Some(160));
        assert!(!d.resize_dir(Direction::Left, OUT));
    }

    #[test]
    fn floating_toggle_remembers_geometry() {
        let mut d = desk(2);
        assert!(d.toggle_floating(2, OUT, GAP));
        let p = placement(&d, 2);
        assert_eq!(p.map(|p| p.mode), Some(Mode::Floating));
        assert_eq!(p.map(|p| p.rect), Some(OUT.centered(666, 400)));
        // Window 1 now fills the area alone.
        assert_eq!(placement(&d, 1).map(|p| p.rect), Some(OUT.inset(GAP)));
        assert!(d.set_floating_rect(2, Rect::new(10, 10, 300, 200)));
        assert!(d.toggle_floating(2, OUT, GAP));
        assert_eq!(placement(&d, 2).map(|p| p.mode), Some(Mode::Tiled));
        assert!(d.toggle_floating(2, OUT, GAP));
        assert_eq!(
            placement(&d, 2).map(|p| p.rect),
            Some(Rect::new(10, 10, 300, 200))
        );
    }

    #[test]
    fn focusing_raises_floating_windows() {
        let mut d = Desktop::default();
        d.add(1, Some(Rect::new(0, 0, 100, 100)), OUT, GAP);
        d.add(2, Some(Rect::new(50, 50, 100, 100)), OUT, GAP);
        d.set_focus(1);
        let order: Vec<u32> = d.arrange(OUT, OUT, GAP).iter().map(|p| p.window).collect();
        assert_eq!(order, vec![2, 1]);
    }

    #[test]
    fn fullscreen_covers_output_and_is_on_top() {
        let mut d = desk(3);
        let work = Rect::new(0, 0, 1000, 564);
        assert!(d.toggle_fullscreen(1));
        let all = d.arrange(work, OUT, GAP);
        let top = all.last().copied();
        assert_eq!(
            top.map(|p| (p.window, p.rect, p.mode)),
            Some((1, OUT, Mode::Fullscreen))
        );
        assert!(d.toggle_fullscreen(1));
        assert_eq!(placement(&d, 1).map(|p| p.mode), Some(Mode::Tiled));
        // Moving a fullscreen window is refused.
        d.set_fullscreen(1, true);
        assert!(!d.move_dir(Direction::Right, work, GAP));
    }

    #[test]
    fn maximize_restores_tree_slot() {
        let mut d = desk(3);
        let before = placement(&d, 2).map(|p| p.rect);
        assert!(d.toggle_maximized(2));
        assert_eq!(
            placement(&d, 2).map(|p| (p.rect, p.mode)),
            Some((OUT.inset(GAP), Mode::Maximized))
        );
        assert!(d.toggle_maximized(2));
        assert_eq!(placement(&d, 2).map(|p| p.rect), before);
    }

    #[test]
    fn windows_stay_maximized_when_others_open_or_are_focused() {
        let mut d: Desktop<u32> = Desktop::default();
        let small = Rect::new(50, 50, 300, 200);
        d.add(1, Some(small), OUT, GAP);
        d.set_maximized(1, true);
        d.add(2, Some(small), OUT, GAP);
        let full = (OUT.inset(GAP), Mode::Maximized);
        let look = |d: &Desktop<u32>, w| placement(d, w).map(|p| (p.rect, p.mode));
        assert_eq!(look(&d, 1), Some(full));
        assert_eq!(look(&d, 2), Some((small, Mode::Floating)));
        let top = |d: &Desktop<u32>| d.arrange(OUT, OUT, GAP).last().map(|p| p.window);
        assert_eq!(top(&d), Some(2), "the new window is on top");
        d.set_maximized(2, true);
        d.set_focus(1);
        assert_eq!(top(&d), Some(1));
        assert_eq!((look(&d, 1), look(&d, 2)), (Some(full), Some(full)));
        // Tiling and back keeps both.
        d.toggle_tiling(OUT, GAP);
        assert_eq!(placement(&d, 1).map(|p| p.mode), Some(Mode::Tiled));
        d.toggle_tiling(OUT, GAP);
        assert_eq!((look(&d, 1), look(&d, 2)), (Some(full), Some(full)));
    }

    #[test]
    fn new_window_ends_fullscreen() {
        let mut d = desk(1);
        d.set_fullscreen(1, true);
        d.add(2, None, OUT, GAP);
        assert!(!d.is_fullscreen(1));
    }

    #[test]
    fn minimize_and_restore() {
        let mut d = desk(3);
        let before = d.tree().windows();
        assert!(d.minimize(3));
        assert!(placement(&d, 3).is_none());
        assert!(d.is_minimized(3));
        assert_eq!(d.focus(), Some(2));
        assert!(!d.minimize(3));
        assert!(!d.set_focus(3));
        assert_eq!(d.unminimize_last(OUT, GAP), Some(3));
        assert_eq!(d.tree().windows(), before);
        assert_eq!(d.focus(), Some(3));
        assert_eq!(d.unminimize_last(OUT, GAP), None);
    }

    #[test]
    fn minimize_floating_keeps_geometry() {
        let mut d = Desktop::default();
        let r = Rect::new(20, 20, 300, 300);
        d.add(1, Some(r), OUT, GAP);
        d.minimize(1);
        d.unminimize(1, OUT, GAP);
        assert_eq!(
            placement(&d, 1).map(|p| (p.rect, p.mode)),
            Some((r, Mode::Floating))
        );
    }

    #[test]
    fn remove_moves_focus_back() {
        let mut d = desk(3);
        d.set_focus(1);
        d.set_focus(3);
        assert!(d.remove(3));
        assert_eq!(d.focus(), Some(1));
        assert!(!d.remove(3));
        d.remove(1);
        d.remove(2);
        assert!(d.is_empty());
        assert_eq!(d.focus(), None);
    }

    #[test]
    fn tiling_toggle_restores_free_layout() {
        let mut d = Desktop::default();
        let a = Rect::new(10, 10, 300, 200);
        let b = Rect::new(400, 50, 320, 240);
        let c = Rect::new(60, 300, 200, 100);
        d.add(1, Some(a), OUT, GAP);
        d.add(2, Some(b), OUT, GAP);
        d.add(3, Some(c), OUT, GAP);
        d.minimize(3);
        d.set_focus(1);
        let before: Vec<(u32, Rect)> = d
            .arrange(OUT, OUT, GAP)
            .iter()
            .map(|p| (p.window, p.rect))
            .collect();
        assert!(!d.is_tiling());

        d.toggle_tiling(OUT, GAP);
        assert!(d.is_tiling());
        let tiled = d.arrange(OUT, OUT, GAP);
        assert_eq!(tiled.len(), 3, "minimised window is tiled too");
        assert!(tiled.iter().all(|p| p.mode == Mode::Tiled));
        assert_eq!(d.focus(), Some(1));

        d.toggle_tiling(OUT, GAP);
        assert!(!d.is_tiling());
        let after: Vec<(u32, Rect)> = d
            .arrange(OUT, OUT, GAP)
            .iter()
            .map(|p| (p.window, p.rect))
            .collect();
        assert_eq!(after, before);
        assert!(d.is_minimized(3));
        assert!(d.tree().is_empty());
    }

    #[test]
    fn windows_opened_while_tiling_are_cascaded() {
        let mut d = Desktop::default();
        d.add(1, Some(Rect::new(10, 10, 300, 200)), OUT, GAP);
        d.toggle_tiling(OUT, GAP);
        d.add(2, None, OUT, GAP);
        d.add(3, None, OUT, GAP);
        d.remove(1);
        d.toggle_tiling(OUT, GAP);
        let p = d.arrange(OUT, OUT, GAP);
        assert_eq!(p.len(), 2);
        assert!(p.iter().all(|p| p.mode == Mode::Floating));
        assert_ne!(p[0].rect, p[1].rect);
        for p in p {
            assert_eq!(p.rect.clamp_into(OUT), p.rect);
        }
    }

    #[test]
    fn cascade_steps_and_stays_inside() {
        let mut d = Desktop::default();
        let first = d.cascade((400, 300), OUT);
        assert_eq!(first, OUT.centered(400, 300));
        d.add(1, Some(first), OUT, GAP);
        let second = d.cascade((400, 300), OUT);
        assert_eq!((second.x, second.y), (first.x + 32, first.y + 32));
        let big = d.cascade((5000, 5000), OUT);
        assert_eq!(big, OUT);
    }

    #[test]
    fn drag_and_drop_in_tree() {
        let mut d = desk(3);
        // 1 | (2 / 3): drop 1 below 3.
        assert!(d.move_next_to(1, 3, Direction::Down));
        assert_eq!(d.tree().windows(), vec![2, 3, 1]);
        assert!(!d.move_next_to(1, 1, Direction::Left));
        // Dragging out makes it float where it was dropped.
        let r = Rect::new(100, 100, 300, 200);
        assert!(d.float_at(3, r));
        assert_eq!(
            placement(&d, 3).map(|p| (p.rect, p.mode)),
            Some((r, Mode::Floating))
        );
        // And dropping a floating window onto a tile tiles it again.
        assert!(d.move_next_to(3, 2, Direction::Left));
        assert_eq!(placement(&d, 3).map(|p| p.mode), Some(Mode::Tiled));
        assert!(!d.is_floating(3));
    }

    #[test]
    fn keep_above_floats_on_top() {
        let mut d = Desktop::default();
        d.add(1, Some(Rect::new(0, 0, 100, 100)), OUT, GAP);
        d.add(2, Some(Rect::new(10, 10, 100, 100)), OUT, GAP);
        assert!(d.set_keep_above(1, true));
        d.set_focus(2);
        let order: Vec<u32> = d.arrange(OUT, OUT, GAP).iter().map(|p| p.window).collect();
        assert_eq!(order, vec![2, 1]);
        assert!(!d.set_keep_above(1, true));
    }

    #[test]
    fn workspace_switch_and_move() {
        let mut ws: Workspace<u32> = Workspace::default();
        ws.active_mut().add(1, None, OUT, GAP);
        ws.active_mut()
            .add(2, Some(Rect::new(5, 5, 50, 50)), OUT, GAP);
        assert!(!ws.switch_to(0));
        assert!(!ws.switch_to(9));
        assert!(ws.move_to(1, 4, OUT, GAP));
        assert!(ws.move_to(2, 4, OUT, GAP));
        assert_eq!(ws.find(1), Some(4));
        assert!(ws.active().is_empty());
        assert!(ws.switch_to(4));
        assert_eq!(ws.active_index(), 4);
        assert!(ws.active().is_floating(2));
        assert_eq!(
            placement(ws.active(), 2).map(|p| p.rect),
            Some(Rect::new(5, 5, 50, 50))
        );
        assert!(!ws.move_to(1, 4, OUT, GAP));
        assert!(!ws.move_to(99, 1, OUT, GAP));
        assert!(ws.remove(1));
        assert_eq!(ws.find(1), None);
        let drained = ws.drain();
        assert_eq!(drained, vec![(4, 2, Some(Rect::new(5, 5, 50, 50)))]);
        assert!(ws.desktops().all(|d| d.is_empty()));
        assert!(ws.desktop(8).is_some() && ws.desktop(9).is_none());
    }
}
