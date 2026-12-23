// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Printing, C0/C1 controls, ESC and CSI sequences.

use std::time::Instant;

use super::{CursorShape, DcsKind, Modes, Pen, SavedCursor, State};
use crate::cell::{Cell, Color, ColorKind, Flags, Underline};
use crate::charset::{Charset, CharsetState};
use crate::event::Event;
use crate::grid::Grid;
use crate::keys::KITTY_ALL_FLAGS;
use crate::mouse::{MouseEncoding, MouseMode};
use crate::parser::{Params, Perform};
use crate::unicode::{
    certain_boundary, char_width, cluster_width, continues_cluster, MAX_CLUSTER_BYTES,
};

/// Which cells an erase operation spares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Erase {
    /// Everything (scrolling, mode switches).
    All,
    /// ED, EL, ECH: spare ISO protected cells (SPA).
    Normal,
    /// DECSED, DECSEL: also spare DECSCA protected cells.
    Selective,
}

/// Deepest kitty keyboard flag stack per screen.
const MAX_KITTY_STACK: usize = 16;
/// Largest repeat count accepted by REP; more is pointless on any screen.
const MAX_REPEAT: usize = 65_535;

impl State {
    // ---- helpers ----

    pub(crate) fn blank(&self) -> Cell {
        Cell::blank_with_bg(self.cursor.pen.template.bg)
    }

    #[inline]
    pub(crate) fn dmg(&mut self, row: usize, left: usize, right: usize) {
        let v = row + self.display_offset;
        if v < self.size.rows {
            self.damage.mark(v, left, right);
        }
    }

    pub(crate) fn dmg_rows(&mut self, top: usize, bottom: usize) {
        // Every row of the screen changes when the whole screen scrolls; a
        // full redraw says the same thing for less bookkeeping.
        if self.display_offset > 0 || (top == 0 && bottom + 1 >= self.size.rows) {
            self.damage.full();
            return;
        }
        self.damage.mark_rows(top, bottom.min(self.size.rows - 1));
    }

    /// Drops the selection when screen rows `top..=bottom` change under it.
    fn touch_rows(&mut self, top: usize, bottom: usize) {
        if let Some(sel) = &self.selection {
            let a = self.grid().abs_of_screen(top);
            let b = self.grid().abs_of_screen(bottom);
            if sel.max_line() >= a && sel.min_line() <= b {
                self.selection = None;
                self.damage.full();
            }
        }
    }

    fn cols(&self) -> usize {
        self.size.cols
    }

    fn rows(&self) -> usize {
        self.size.rows
    }

    /// Right edge for printing and wrapping: the right margin when the
    /// cursor is inside the margins, otherwise the last column.
    fn right_edge(&self) -> usize {
        if self.cursor.col <= self.right {
            self.right
        } else {
            self.cols() - 1
        }
    }

    fn left_edge(&self) -> usize {
        if self.cursor.col >= self.left {
            self.left
        } else {
            0
        }
    }

    fn full_width_margins(&self) -> bool {
        self.left == 0 && self.right == self.cols() - 1
    }

    // ---- printing ----

    fn wrap_line(&mut self) {
        let right_is_edge = self.right_edge() == self.cols() - 1;
        let row = self.cursor.row;
        if right_is_edge {
            self.grid_mut().row_mut(row).set_wrapped(true);
        }
        self.linefeed();
        self.cursor.col = self.left_edge();
        self.cursor.pending_wrap = false;
    }

    /// Clears the other half of wide characters cut by writing `col0..=col1`.
    fn fix_wide_edges(&mut self, row: usize, col0: usize, col1: usize) {
        let r = self.grid_mut().row_mut(row);
        // Cells beyond the stored length are blank, so only stored cells
        // can be halves of a wide character.
        if col0 > 0 && r.cell(col0).flags.contains(Flags::WIDE_SPACER) {
            if let Some(c) = r.cells.get_mut(col0 - 1) {
                *c = Cell::blank_with_bg(c.bg);
            }
        }
        if r.cell(col1).flags.contains(Flags::WIDE) {
            if let Some(c) = r.cells.get_mut(col1 + 1) {
                *c = Cell::blank_with_bg(c.bg);
            }
        }
    }

    fn pen_extra_index(&mut self, row: usize) -> u16 {
        if self.cursor.pen.extra.is_empty() {
            return 0;
        }
        let extra = self.cursor.pen.extra.clone();
        self.grid_mut().row_mut(row).add_extra(extra)
    }

    fn print_run(&mut self, bytes: &[u8]) {
        let mut rest = bytes;
        while !rest.is_empty() {
            if self.cursor.pending_wrap {
                self.wrap_line();
            }
            let right = self.right_edge();
            let col = self.cursor.col.min(right);
            let row = self.cursor.row;
            let n = (right + 1 - col).min(rest.len());
            self.touch_rows(row, row);
            self.fix_wide_edges(row, col, col + n - 1);
            let idx = self.pen_extra_index(row);
            let mut tmpl = self.cursor.pen.template;
            tmpl.extra = idx;
            let cols = self.cols();
            let r = self.grid_mut().row_mut(row);
            if r.cells.len() == col {
                // Appending to the end of the stored cells: the common case
                // of text flowing onto a fresh line.
                r.cells.extend(rest[..n].iter().map(|&b| Cell {
                    ch: b as char,
                    ..tmpl
                }));
            } else {
                r.ensure(col + n);
                for (cell, &b) in r.cells[col..col + n].iter_mut().zip(rest) {
                    *cell = Cell {
                        ch: b as char,
                        ..tmpl
                    };
                }
            }
            if col + n == cols {
                r.set_wrapped(false);
            }
            self.dmg(row, col, col + n - 1);
            rest = &rest[n..];
            if col + n > right {
                self.cursor.col = right;
                if self.modes.autowrap {
                    self.cursor.pending_wrap = true;
                } else if let Some(&last) = rest.last() {
                    // Without autowrap the rest overwrites the last column.
                    let r = self.grid_mut().row_mut(row);
                    r.ensure(right + 1);
                    r.cells[right] = Cell {
                        ch: last as char,
                        ..tmpl
                    };
                    rest = &[];
                }
            } else {
                self.cursor.col = col + n;
            }
        }
    }

    /// Writes as much of `s` as possible straight into the current row:
    /// stops at anything that needs the general path (a wrap, a cluster to
    /// join, zero-width characters, halves of wide characters). Returns
    /// the number of bytes written. Only called when charsets, insert
    /// mode, selection and pen side data cannot interfere.
    fn print_run_fast(&mut self, s: &str) -> usize {
        if self.cursor.pending_wrap {
            return 0;
        }
        let row = self.cursor.row;
        let start_col = self.cursor.col;
        let right = self.right_edge();
        let cols = self.cols();
        let tmpl = self.cursor.pen.template;
        let r = self.grid_mut().row_mut(row);
        let mut col = start_col;
        let mut used = 0;
        let mut last = None;
        // The character before the cursor decides about cluster joining.
        let mut prev = if col == 0 {
            ' '
        } else {
            let mut p = col - 1;
            if r.cell(p).flags.contains(Flags::WIDE_SPACER) && p > 0 {
                p -= 1;
            }
            let pc = r.cell(p);
            if pc.extra != 0 {
                // A cell with a cluster may continue (ZWJ sequences): a
                // Hangul jamo never counts as a certain boundary, so the
                // general path decides.
                '\u{1100}'
            } else {
                pc.ch
            }
        };
        if r.cell(col).flags.contains(Flags::WIDE_SPACER) {
            return 0;
        }
        for (i, c) in s.char_indices() {
            let w = if c.is_ascii() { 1 } else { char_width(c) };
            if w == 0 || col + w - 1 > right {
                break;
            }
            if !c.is_ascii() && !(prev == ' ' || certain_boundary(prev, c)) {
                break;
            }
            if r.cell(col + w - 1).flags.contains(Flags::WIDE) {
                break;
            }
            let mut cell = tmpl;
            cell.ch = c;
            if w == 2 {
                cell.flags.set(Flags::WIDE, true);
            }
            if r.cells.len() == col {
                r.cells.push(cell);
            } else {
                r.ensure(col + 1);
                r.cells[col] = cell;
            }
            if w == 2 {
                let spacer = Cell {
                    flags: Flags::WIDE_SPACER,
                    ch: ' ',
                    extra: 0,
                    ..cell
                };
                if r.cells.len() == col + 1 {
                    r.cells.push(spacer);
                } else {
                    r.cells[col + 1] = spacer;
                }
            }
            col += w;
            prev = c;
            last = Some(c);
            used = i + c.len_utf8();
            if col > right {
                break;
            }
        }
        if used == 0 {
            return 0;
        }
        if col >= cols {
            r.set_wrapped(false);
        }
        self.dmg(row, start_col, col - 1);
        if col > right {
            self.cursor.col = right;
            self.cursor.pending_wrap = self.modes.autowrap;
        } else {
            self.cursor.col = col;
        }
        self.last_char = last;
        used
    }

    /// Attaches `c` to the cluster before the cursor if it belongs there.
    fn join_cluster(&mut self, c: char, w: usize) -> bool {
        let row = self.cursor.row;
        let mut col = if self.cursor.pending_wrap {
            self.cursor.col
        } else if self.cursor.col > 0 {
            self.cursor.col - 1
        } else {
            return false;
        };
        let g = self.grid();
        let r = g.row(row);
        if r.cell(col).flags.contains(Flags::WIDE_SPACER) && col > 0 {
            col -= 1;
        }
        let cell = *r.cell(col);
        if cell.flags.contains(Flags::LEAD_SPACER) {
            return false;
        }
        let rest_ref = r
            .extra(&cell)
            .and_then(|e| e.cluster.as_deref())
            .unwrap_or("");
        if w > 0 {
            if rest_ref.is_empty() && (cell.ch == ' ' || certain_boundary(cell.ch, c)) {
                return false;
            }
            let mut buf = [0u8; MAX_CLUSTER_BYTES + 8];
            let base_len = cell.ch.encode_utf8(&mut buf).len();
            let total = base_len + rest_ref.len();
            if total > buf.len() {
                return false;
            }
            buf[base_len..total].copy_from_slice(rest_ref.as_bytes());
            let cluster = std::str::from_utf8(&buf[..total]).unwrap_or_default();
            if !continues_cluster(cluster, c) {
                return false;
            }
        }
        let rest = rest_ref.to_string();
        if rest.len() + c.len_utf8() > MAX_CLUSTER_BYTES {
            // Swallow the code point: the cluster is already absurdly long.
            return true;
        }
        let mut new_rest = rest;
        new_rest.push(c);
        let old_w = if cell.flags.contains(Flags::WIDE) {
            2
        } else {
            1
        };
        let new_w = cluster_width(cell.ch, &new_rest);
        let mut extra = g.row(row).extra(&cell).cloned().unwrap_or_default();
        extra.cluster = Some(new_rest.into_boxed_str());
        let cols = self.cols();
        let right = self.right_edge();
        let r = self.grid_mut().row_mut(row);
        r.ensure(col + 1);
        let idx = r.add_extra(extra);
        r.cells[col].extra = idx;
        let mut widened = false;
        if new_w == 2 && old_w == 1 && col < right && col + 1 < cols {
            r.ensure(col + 2);
            r.cells[col].flags.set(Flags::WIDE, true);
            let bg = r.cells[col].bg;
            r.cells[col + 1] = Cell {
                flags: Flags::WIDE_SPACER,
                ..Cell::blank_with_bg(bg)
            };
            widened = true;
        }
        self.dmg(row, col, col + 1);
        if widened && !self.cursor.pending_wrap {
            if col + 2 > right {
                self.cursor.col = right;
                self.cursor.pending_wrap = self.modes.autowrap;
            } else {
                self.cursor.col = col + 2;
            }
        }
        true
    }

    fn put_char(&mut self, c: char, w: usize) {
        if self.cursor.pending_wrap {
            self.wrap_line();
        }
        let mut right = self.right_edge();
        let cols = self.cols();
        if w == 2 && self.cursor.col >= right {
            if self.modes.autowrap {
                if right == cols - 1 {
                    let bg = self.cursor.pen.template.bg;
                    let row = self.cursor.row;
                    let col = self.cursor.col;
                    self.fix_wide_edges(row, col, col);
                    let r = self.grid_mut().row_mut(row);
                    r.ensure(col + 1);
                    r.cells[col] = Cell {
                        flags: Flags::LEAD_SPACER,
                        ..Cell::blank_with_bg(bg)
                    };
                    self.dmg(row, col, col);
                }
                self.wrap_line();
                right = self.right_edge();
            } else if right > self.left_edge() {
                self.cursor.col = right - 1;
            } else {
                return;
            }
        }
        if w == 2 && self.cursor.col >= right {
            // A one column wide margin area cannot hold a wide character.
            return;
        }
        if self.modes.insert {
            self.insert_blanks(w);
        }
        let row = self.cursor.row;
        let col = self.cursor.col;
        self.touch_rows(row, row);
        self.fix_wide_edges(row, col, col + w - 1);
        let idx = self.pen_extra_index(row);
        let mut cell = self.cursor.pen.template;
        cell.ch = c;
        cell.extra = idx;
        if w == 2 {
            cell.flags.set(Flags::WIDE, true);
        }
        let r = self.grid_mut().row_mut(row);
        r.ensure(col + w);
        r.cells[col] = cell;
        if w == 2 {
            r.cells[col + 1] = Cell {
                flags: Flags::WIDE_SPACER,
                ch: ' ',
                extra: 0,
                ..cell
            };
        }
        if col + w == cols {
            r.set_wrapped(false);
        }
        self.dmg(row, col, col + w - 1);
        if col + w > right {
            self.cursor.col = right;
            self.cursor.pending_wrap = self.modes.autowrap;
        } else {
            self.cursor.col = col + w;
        }
    }

    // ---- cursor movement ----

    pub(crate) fn goto(&mut self, row: usize, col: usize) {
        let (r0, r1, c0, c1) = if self.modes.origin {
            (self.top, self.bottom, self.left, self.right)
        } else {
            (0, self.rows() - 1, 0, self.cols() - 1)
        };
        self.cursor.row = (r0 + row).clamp(r0, r1);
        self.cursor.col = (c0 + col).clamp(c0, c1);
        self.cursor.pending_wrap = false;
    }

    fn goto_row(&mut self, row: usize) {
        let col = if self.modes.origin {
            self.cursor.col.saturating_sub(self.left)
        } else {
            self.cursor.col
        };
        self.goto(row, col);
    }

    fn goto_col(&mut self, col: usize) {
        let row = if self.modes.origin {
            self.cursor.row.saturating_sub(self.top)
        } else {
            self.cursor.row
        };
        self.goto(row, col);
    }

    fn move_up(&mut self, n: usize) {
        let lim = if self.cursor.row >= self.top {
            self.top
        } else {
            0
        };
        self.cursor.row = self.cursor.row.saturating_sub(n).max(lim);
        self.cursor.pending_wrap = false;
    }

    fn move_down(&mut self, n: usize) {
        let lim = if self.cursor.row <= self.bottom {
            self.bottom
        } else {
            self.rows() - 1
        };
        self.cursor.row = self.cursor.row.saturating_add(n).min(lim);
        self.cursor.pending_wrap = false;
    }

    fn move_right(&mut self, n: usize) {
        let lim = if self.cursor.col <= self.right {
            self.right
        } else {
            self.cols() - 1
        };
        self.cursor.col = self.cursor.col.saturating_add(n).min(lim);
        self.cursor.pending_wrap = false;
    }

    fn move_left(&mut self, n: usize) {
        let lim = if self.cursor.col >= self.left {
            self.left
        } else {
            0
        };
        self.cursor.col = self.cursor.col.saturating_sub(n).max(lim);
        self.cursor.pending_wrap = false;
    }

    pub(crate) fn linefeed(&mut self) {
        let in_lr = self.cursor.col >= self.left && self.cursor.col <= self.right;
        if self.cursor.row == self.bottom && in_lr {
            self.scroll_up(self.top, self.bottom, 1);
        } else if self.cursor.row < self.rows() - 1 && self.cursor.row != self.bottom {
            self.cursor.row += 1;
        }
        self.cursor.pending_wrap = false;
    }

    fn reverse_index(&mut self) {
        let in_lr = self.cursor.col >= self.left && self.cursor.col <= self.right;
        if self.cursor.row == self.top && in_lr {
            self.scroll_down(self.top, self.bottom, 1);
        } else if self.cursor.row > 0 {
            self.cursor.row -= 1;
        }
        self.cursor.pending_wrap = false;
    }

    fn carriage_return(&mut self) {
        self.cursor.col = self.left_edge();
        self.cursor.pending_wrap = false;
    }

    fn backspace(&mut self) {
        if self.cursor.pending_wrap {
            self.cursor.pending_wrap = false;
            return self.move_left(1);
        }
        if self.cursor.col == self.left_edge() && self.modes.reverse_wrap && self.modes.autowrap {
            if self.cursor.row > self.top {
                self.cursor.row -= 1;
                self.cursor.col = self.right_edge();
            }
            return;
        }
        self.move_left(1);
    }

    fn tab_forward(&mut self, n: usize) {
        let right = self.right_edge();
        for _ in 0..n {
            let mut c = self.cursor.col + 1;
            while c < right && !self.tabs.get(c).copied().unwrap_or(false) {
                c += 1;
            }
            self.cursor.col = c.min(right);
        }
        self.cursor.pending_wrap = false;
    }

    fn tab_backward(&mut self, n: usize) {
        let left = self.left_edge();
        for _ in 0..n {
            let mut c = self.cursor.col.saturating_sub(1);
            while c > left && !self.tabs.get(c).copied().unwrap_or(false) {
                c -= 1;
            }
            self.cursor.col = c.max(left);
        }
        self.cursor.pending_wrap = false;
    }

    // ---- scrolling ----

    pub(crate) fn scroll_up(&mut self, top: usize, bottom: usize, n: usize) {
        if top > bottom || bottom >= self.rows() {
            return;
        }
        let blank = self.blank();
        if self.full_width_margins() {
            let to_history = !self.alt_active && top == 0;
            if !to_history {
                self.touch_rows(top, bottom);
            }
            let pushed = if to_history && self.main.rows() > 0 {
                n.min(bottom - top + 1)
            } else {
                0
            };
            let evicted = self.grid_mut().scroll_up(top, bottom, n, blank, to_history);
            if pushed > 0 && self.display_offset > 0 {
                let max = self.grid().history_len();
                self.display_offset = (self.display_offset + pushed).min(max);
            }
            self.after_evict(evicted);
        } else {
            self.touch_rows(top, bottom);
            let n = n.min(bottom - top + 1);
            for r in top..=bottom {
                if r + n <= bottom {
                    self.copy_cells(r + n, r);
                } else {
                    self.erase_cells(r, self.left, self.right, Erase::All);
                }
            }
        }
        self.dmg_rows(top, bottom);
    }

    pub(crate) fn scroll_down(&mut self, top: usize, bottom: usize, n: usize) {
        if top > bottom || bottom >= self.rows() {
            return;
        }
        self.touch_rows(top, bottom);
        let blank = self.blank();
        if self.full_width_margins() {
            self.grid_mut().scroll_down(top, bottom, n, blank);
        } else {
            let n = n.min(bottom - top + 1);
            for r in (top..=bottom).rev() {
                if r >= top + n {
                    self.copy_cells(r - n, r);
                } else {
                    self.erase_cells(r, self.left, self.right, Erase::All);
                }
            }
        }
        self.dmg_rows(top, bottom);
    }

    /// Copies the cells between the left and right margin from one screen
    /// row to another.
    fn copy_cells(&mut self, from: usize, to: usize) {
        let (l, r) = (self.left, self.right);
        let g = self.grid_mut();
        if let Some((src, dst)) = g.rows_pair_mut(from, to) {
            dst.ensure(r + 1);
            for c in l..=r {
                let cell = *src.cell(c);
                let extra = src.extra(&cell).cloned();
                let mut nc = cell;
                nc.extra = extra.map_or(0, |e| dst.add_extra(e));
                dst.cells[c] = nc;
            }
            dst.set_wrapped(false);
        }
    }

    // ---- erasing and editing ----

    pub(crate) fn erase_cells(&mut self, row: usize, c0: usize, c1: usize, mode: Erase) {
        let c1 = c1.min(self.cols() - 1);
        if c0 > c1 {
            return;
        }
        self.touch_rows(row, row);
        self.fix_wide_edges(row, c0, c1);
        let blank = self.blank();
        let cols = self.cols();
        let protection_used = self.protection_used;
        let r = self.grid_mut().row_mut(row);
        let keep = match mode {
            Erase::All => Flags::empty(),
            Erase::Normal => Flags::ISO_PROTECTED,
            Erase::Selective => Flags::PROTECTED | Flags::ISO_PROTECTED,
        };
        let len = r.cells.len();
        let protected_in_range = protection_used
            && r.cells
                .get(c0..(c1 + 1).min(len))
                .is_some_and(|s| s.iter().any(|c| c.flags.intersects(keep)));
        if c1 == cols - 1 {
            r.set_wrapped(false);
        }
        if blank == Cell::BLANK && !protected_in_range {
            // Default blanks need no storage: cells beyond the stored length
            // read as blank, so erasing to the end just drops cells.
            if c1 == cols - 1 {
                r.cells.truncate(c0);
                if c0 == 0 {
                    r.extras.clear();
                    r.flags = 0;
                }
            } else if c0 < len {
                let end = (c1 + 1).min(len);
                r.cells[c0..end].fill(blank);
            }
        } else {
            r.ensure(c1 + 1);
            for cell in &mut r.cells[c0..=c1] {
                if !cell.flags.intersects(keep) {
                    *cell = blank;
                }
            }
        }
        self.dmg(row, c0, c1);
    }

    fn erase_display(&mut self, which: u16, mode: Erase) {
        let (row, col) = (self.cursor.row, self.cursor.col);
        let last = self.cols() - 1;
        match which {
            0 => {
                self.erase_cells(row, col, last, mode);
                for r in row + 1..self.rows() {
                    self.erase_cells(r, 0, last, mode);
                }
            }
            1 => {
                for r in 0..row {
                    self.erase_cells(r, 0, last, mode);
                }
                self.erase_cells(row, 0, col, mode);
            }
            2 => {
                for r in 0..self.rows() {
                    self.erase_cells(r, 0, last, mode);
                }
            }
            3 if !self.alt_active => {
                let removed = self.main.clear_history();
                if removed > 0 {
                    self.display_offset = 0;
                    if let Some(s) = &self.selection {
                        if s.min_line() < self.main.dropped() {
                            self.selection = None;
                        }
                    }
                    self.damage.full();
                }
            }
            _ => {}
        }
        self.cursor.pending_wrap = false;
    }

    fn erase_line(&mut self, which: u16, mode: Erase) {
        let (row, col) = (self.cursor.row, self.cursor.col);
        let last = self.cols() - 1;
        match which {
            0 => self.erase_cells(row, col, last, mode),
            1 => self.erase_cells(row, 0, col, mode),
            2 => self.erase_cells(row, 0, last, mode),
            _ => {}
        }
        self.cursor.pending_wrap = false;
    }

    /// Inserts `n` blanks at the cursor, shifting the rest of the line (up
    /// to the right margin) to the right.
    fn insert_blanks(&mut self, n: usize) {
        let (row, col) = (self.cursor.row, self.cursor.col);
        if col < self.left || col > self.right {
            return;
        }
        let right = self.right;
        let n = n.min(right + 1 - col);
        self.touch_rows(row, row);
        self.fix_wide_edges(row, col, col);
        if right + 1 < self.cols() {
            self.fix_wide_edges(row, right, right);
        }
        let blank = self.blank();
        let r = self.grid_mut().row_mut(row);
        r.ensure(right + 1);
        r.cells[col..=right].rotate_right(n);
        for c in &mut r.cells[col..col + n] {
            *c = blank;
        }
        // A wide character pushed against the margin loses its spacer.
        if r.cells[right].flags.contains(Flags::WIDE) {
            r.cells[right] = blank;
        }
        self.dmg(row, col, right);
        self.cursor.pending_wrap = false;
    }

    fn delete_chars(&mut self, n: usize) {
        let (row, col) = (self.cursor.row, self.cursor.col);
        if col < self.left || col > self.right {
            return;
        }
        let right = self.right;
        let n = n.min(right + 1 - col);
        self.touch_rows(row, row);
        self.fix_wide_edges(row, col, (col + n - 1).min(right));
        if right + 1 < self.cols() {
            self.fix_wide_edges(row, right, right);
        }
        let blank = self.blank();
        let r = self.grid_mut().row_mut(row);
        r.ensure(right + 1);
        r.cells[col..=right].rotate_left(n);
        for c in &mut r.cells[right + 1 - n..=right] {
            *c = blank;
        }
        if r.cells[col].flags.contains(Flags::WIDE_SPACER) {
            r.cells[col] = blank;
        }
        r.set_wrapped(false);
        self.dmg(row, col, right);
        self.cursor.pending_wrap = false;
    }

    fn insert_lines(&mut self, n: usize) {
        let row = self.cursor.row;
        if row < self.top
            || row > self.bottom
            || self.cursor.col < self.left
            || self.cursor.col > self.right
        {
            return;
        }
        self.scroll_down(row, self.bottom, n);
        self.cursor.col = self.left;
        self.cursor.pending_wrap = false;
    }

    fn delete_lines(&mut self, n: usize) {
        let row = self.cursor.row;
        if row < self.top
            || row > self.bottom
            || self.cursor.col < self.left
            || self.cursor.col > self.right
        {
            return;
        }
        // Deleted lines never go to the scrollback.
        let blank = self.blank();
        self.touch_rows(row, self.bottom);
        if self.full_width_margins() {
            let bottom = self.bottom;
            self.grid_mut().scroll_up(row, bottom, n, blank, false);
            self.dmg_rows(row, bottom);
        } else {
            self.scroll_up(row, self.bottom, n);
        }
        self.cursor.col = self.left;
        self.cursor.pending_wrap = false;
    }

    /// DECIC/DECDC: insert or delete columns inside the scroll region.
    fn shift_columns(&mut self, n: usize, insert: bool) {
        let col = self.cursor.col;
        if col < self.left
            || col > self.right
            || self.cursor.row < self.top
            || self.cursor.row > self.bottom
        {
            return;
        }
        let saved = self.cursor.col;
        let row0 = self.cursor.row;
        for r in self.top..=self.bottom {
            self.cursor.row = r;
            self.cursor.col = saved;
            if insert {
                self.insert_blanks(n);
            } else {
                self.delete_chars(n);
            }
        }
        self.cursor.row = row0;
        self.cursor.col = saved;
    }

    /// SL/SR: scroll the region between the margins left or right.
    fn scroll_columns(&mut self, n: usize, right: bool) {
        let saved = (self.cursor.row, self.cursor.col, self.cursor.pending_wrap);
        for r in self.top..=self.bottom {
            self.cursor.row = r;
            self.cursor.col = self.left;
            if right {
                self.insert_blanks(n);
            } else {
                self.delete_chars(n);
            }
        }
        (self.cursor.row, self.cursor.col, self.cursor.pending_wrap) = saved;
    }

    fn repeat_last(&mut self, last: Option<char>, n: usize) {
        if let Some(c) = last {
            let w = char_width(c);
            if w == 0 {
                return;
            }
            for _ in 0..n.min(MAX_REPEAT).min(self.cols() * self.rows()) {
                self.put_char(c, w);
            }
        }
    }

    fn alignment_test(&mut self) {
        self.top = 0;
        self.bottom = self.rows() - 1;
        self.left = 0;
        self.right = self.cols() - 1;
        self.touch_rows(0, self.rows() - 1);
        let cols = self.cols();
        for r in 0..self.rows() {
            let row = self.grid_mut().row_mut(r);
            row.reset(
                cols,
                Cell {
                    ch: 'E',
                    ..Cell::BLANK
                },
            );
        }
        self.goto(0, 0);
        self.damage.full();
    }

    // ---- saved cursor and screens ----

    pub(crate) fn save_cursor(&mut self) {
        let saved = SavedCursor {
            cursor: self.cursor.clone(),
            origin: self.modes.origin,
            autowrap: self.modes.autowrap,
        };
        if self.alt_active {
            self.saved_alt = Some(saved);
        } else {
            self.saved_main = Some(saved);
        }
    }

    pub(crate) fn restore_cursor(&mut self) {
        let saved = if self.alt_active {
            self.saved_alt.clone()
        } else {
            self.saved_main.clone()
        };
        match saved {
            Some(s) => {
                self.cursor = s.cursor;
                self.modes.origin = s.origin;
                self.modes.autowrap = s.autowrap;
            }
            None => {
                self.cursor.row = 0;
                self.cursor.col = 0;
                self.cursor.pen = Pen::default();
                self.cursor.charsets = CharsetState::default();
                self.modes.origin = false;
            }
        }
        self.cursor.row = self.cursor.row.min(self.rows() - 1);
        self.cursor.col = self.cursor.col.min(self.cols() - 1);
        self.cursor.pending_wrap = self.cursor.pending_wrap && self.cursor.col == self.cols() - 1;
    }

    fn clear_alt(&mut self) {
        let blank = self.blank();
        let (cols, rows) = (self.cols(), self.rows());
        for r in 0..rows {
            self.alt.row_mut(r).reset(cols, blank);
        }
    }

    fn enter_alt(&mut self, save: bool, clear: bool) {
        if self.alt_active {
            if clear {
                self.clear_alt();
                self.damage.full();
            }
            return;
        }
        if save {
            self.save_cursor();
        }
        self.alt_active = true;
        if clear {
            self.clear_alt();
        }
        self.selection = None;
        self.display_offset = 0;
        self.damage.full();
    }

    fn leave_alt(&mut self, restore: bool, clear: bool) {
        if !self.alt_active {
            if restore {
                self.restore_cursor();
            }
            return;
        }
        if clear {
            self.clear_alt();
        }
        self.alt_active = false;
        if restore {
            self.restore_cursor();
        }
        self.selection = None;
        self.display_offset = 0;
        self.damage.full();
    }

    // ---- resets ----

    pub(crate) fn soft_reset(&mut self) {
        let keep_mouse = (self.modes.mouse, self.modes.mouse_encoding);
        let keep_paste = self.modes.bracketed_paste;
        let keep_focus = self.modes.focus_events;
        self.modes = Modes {
            mouse: keep_mouse.0,
            mouse_encoding: keep_mouse.1,
            bracketed_paste: keep_paste,
            focus_events: keep_focus,
            ..Modes::new(&self.cfg)
        };
        self.top = 0;
        self.bottom = self.rows() - 1;
        self.left = 0;
        self.right = self.cols() - 1;
        self.cursor.pen = Pen::default();
        self.cursor.charsets = CharsetState::default();
        self.cursor.pending_wrap = false;
        self.saved_main = None;
        self.saved_alt = None;
        self.link = None;
    }

    pub(crate) fn full_reset(&mut self) {
        let (cols, rows) = (self.cols(), self.rows());
        self.main = Grid::new(
            cols,
            rows,
            self.cfg.scrollback_lines,
            self.cfg.scrollback_bytes,
        );
        self.alt = Grid::new(cols, rows, 0, 0);
        self.alt_active = false;
        self.cursor = super::Cursor::default();
        self.saved_main = None;
        self.saved_alt = None;
        self.top = 0;
        self.bottom = rows - 1;
        self.left = 0;
        self.right = cols - 1;
        self.modes = Modes::new(&self.cfg);
        self.tabs = super::default_tabs(cols);
        self.palette.reset_all();
        self.title_stack.clear();
        self.display_offset = 0;
        self.selection = None;
        self.cursor_shape = self.cfg.cursor_shape;
        self.modify_other_keys = 0;
        self.kitty_main.clear();
        self.kitty_alt.clear();
        self.last_char = None;
        self.sync_since = None;
        self.link = None;
        self.damage.full();
    }

    // ---- modes ----

    fn set_private_mode(&mut self, mode: u16, on: bool) {
        match mode {
            1 => self.modes.app_cursor = on,
            3 => {
                // DECCOLM: the window keeps its size; like xterm without
                // allowColumnMode only the side effects happen.
                self.top = 0;
                self.bottom = self.rows() - 1;
                self.left = 0;
                self.right = self.cols() - 1;
                self.erase_display(2, Erase::All);
                self.goto(0, 0);
            }
            5 => {
                if self.modes.reverse_video != on {
                    self.modes.reverse_video = on;
                    self.damage.full();
                }
            }
            6 => {
                self.modes.origin = on;
                self.goto(0, 0);
            }
            7 => self.modes.autowrap = on,
            9 => self.modes.mouse = if on { MouseMode::X10 } else { MouseMode::Off },
            12 => self.modes.cursor_blink = on,
            25 => {
                if self.modes.show_cursor != on {
                    self.modes.show_cursor = on;
                }
            }
            45 => self.modes.reverse_wrap = on,
            47 => {
                if on {
                    self.enter_alt(false, false)
                } else {
                    self.leave_alt(false, false)
                }
            }
            66 => self.modes.app_keypad = on,
            67 => self.modes.backspace_sends_bs = on,
            69 => {
                self.modes.lr_margins = on;
                if !on {
                    self.left = 0;
                    self.right = self.cols() - 1;
                }
            }
            1000 => {
                self.modes.mouse = if on {
                    MouseMode::Normal
                } else {
                    MouseMode::Off
                }
            }
            1002 => {
                self.modes.mouse = if on {
                    MouseMode::ButtonMotion
                } else {
                    MouseMode::Off
                }
            }
            1003 => {
                self.modes.mouse = if on {
                    MouseMode::AnyMotion
                } else {
                    MouseMode::Off
                }
            }
            1004 => self.modes.focus_events = on,
            1005 => self.set_mouse_encoding(MouseEncoding::Utf8, on),
            1006 => self.set_mouse_encoding(MouseEncoding::Sgr, on),
            1007 => self.modes.alternate_scroll = on,
            1015 => self.set_mouse_encoding(MouseEncoding::Urxvt, on),
            1016 => self.set_mouse_encoding(MouseEncoding::SgrPixels, on),
            1036 | 1039 => self.modes.alt_sends_escape = on,
            1047 => {
                if on {
                    self.enter_alt(false, false)
                } else {
                    self.leave_alt(false, true)
                }
            }
            1048 => {
                if on {
                    self.save_cursor()
                } else {
                    self.restore_cursor()
                }
            }
            1049 => {
                if on {
                    self.enter_alt(true, true)
                } else {
                    self.leave_alt(true, false)
                }
            }
            2004 => self.modes.bracketed_paste = on,
            2026 => {
                if on {
                    self.sync_since = Some(Instant::now());
                } else {
                    self.sync_since = None;
                }
            }
            _ => tracing::trace!("unhandled private mode {mode} {on}"),
        }
        if mode != 2026 {
            self.last_mouse_cell = None;
        }
    }

    fn set_mouse_encoding(&mut self, enc: MouseEncoding, on: bool) {
        if on {
            self.modes.mouse_encoding = enc;
        } else if self.modes.mouse_encoding == enc {
            self.modes.mouse_encoding = MouseEncoding::Default;
        }
    }

    fn private_mode_state(&self, mode: u16) -> u8 {
        let b = |v: bool| if v { 1 } else { 2 };
        let m = &self.modes;
        match mode {
            1 => b(m.app_cursor),
            3 => 2,
            5 => b(m.reverse_video),
            6 => b(m.origin),
            7 => b(m.autowrap),
            9 => b(m.mouse == MouseMode::X10),
            12 => b(m.cursor_blink),
            25 => b(m.show_cursor),
            45 => b(m.reverse_wrap),
            47 | 1047 | 1049 => b(self.alt_active),
            66 => b(m.app_keypad),
            67 => b(m.backspace_sends_bs),
            69 => b(m.lr_margins),
            1000 => b(m.mouse == MouseMode::Normal),
            1002 => b(m.mouse == MouseMode::ButtonMotion),
            1003 => b(m.mouse == MouseMode::AnyMotion),
            1004 => b(m.focus_events),
            1005 => b(m.mouse_encoding == MouseEncoding::Utf8),
            1006 => b(m.mouse_encoding == MouseEncoding::Sgr),
            1007 => b(m.alternate_scroll),
            1015 => b(m.mouse_encoding == MouseEncoding::Urxvt),
            1016 => b(m.mouse_encoding == MouseEncoding::SgrPixels),
            1036 | 1039 => b(m.alt_sends_escape),
            1048 => 2,
            2004 => b(m.bracketed_paste),
            2026 => b(self.sync_since.is_some()),
            2027 => 3,
            _ => 0,
        }
    }

    fn set_ansi_mode(&mut self, mode: u16, on: bool) {
        match mode {
            4 => self.modes.insert = on,
            20 => self.modes.newline = on,
            _ => tracing::trace!("unhandled ANSI mode {mode} {on}"),
        }
    }

    // ---- SGR ----

    fn sgr(&mut self, params: &Params) {
        if params.is_empty() {
            self.cursor.pen.template = Cell {
                flags: self.protected_bit(),
                ..Cell::BLANK
            };
            self.cursor.pen.extra.underline_color = Color::DEFAULT;
            return;
        }
        // On the stack: SGR is the most frequent sequence of all.
        let mut buf: [&[u16]; crate::parser::MAX_PARAMS] = [&[]; crate::parser::MAX_PARAMS];
        let mut count = 0;
        if params.has_subparams() {
            for g in params.groups() {
                buf[count] = g;
                count += 1;
            }
        } else {
            // The usual semicolon form: one group per value.
            for v in params.values() {
                buf[count] = std::slice::from_ref(v);
                count += 1;
            }
        }
        let groups = &buf[..count];
        let mut i = 0;
        while i < groups.len() {
            let g = groups[i];
            let pen = &mut self.cursor.pen;
            let f = &mut pen.template.flags;
            match g[0] {
                0 => {
                    let prot = f.and(Flags::PROTECTED | Flags::ISO_PROTECTED);
                    pen.template = Cell {
                        flags: prot,
                        ..Cell::BLANK
                    };
                    pen.extra.underline_color = Color::DEFAULT;
                }
                1 => f.set(Flags::BOLD, true),
                2 => f.set(Flags::DIM, true),
                3 => f.set(Flags::ITALIC, true),
                4 => f.set_underline(match g.get(1) {
                    None => Underline::Single,
                    Some(0) => Underline::None,
                    Some(1) => Underline::Single,
                    Some(2) => Underline::Double,
                    Some(3) => Underline::Curly,
                    Some(4) => Underline::Dotted,
                    Some(5) => Underline::Dashed,
                    Some(_) => Underline::Single,
                }),
                5 | 6 => f.set(Flags::BLINK, true),
                7 => f.set(Flags::INVERSE, true),
                8 => f.set(Flags::HIDDEN, true),
                9 => f.set(Flags::STRIKE, true),
                21 => f.set_underline(Underline::Double),
                22 => f.set(Flags::BOLD | Flags::DIM, false),
                23 => f.set(Flags::ITALIC, false),
                24 => f.set_underline(Underline::None),
                25 => f.set(Flags::BLINK, false),
                27 => f.set(Flags::INVERSE, false),
                28 => f.set(Flags::HIDDEN, false),
                29 => f.set(Flags::STRIKE, false),
                53 => f.set(Flags::OVERLINE, true),
                55 => f.set(Flags::OVERLINE, false),
                v @ 30..=37 => pen.template.fg = Color::indexed((v - 30) as u8),
                39 => pen.template.fg = Color::DEFAULT,
                v @ 40..=47 => pen.template.bg = Color::indexed((v - 40) as u8),
                49 => pen.template.bg = Color::DEFAULT,
                v @ 90..=97 => pen.template.fg = Color::indexed((v - 90 + 8) as u8),
                v @ 100..=107 => pen.template.bg = Color::indexed((v - 100 + 8) as u8),
                59 => pen.extra.underline_color = Color::DEFAULT,
                which @ (38 | 48 | 58) => {
                    let (color, used) = parse_ext_color(g, &groups[i + 1..]);
                    i += used;
                    if let Some(c) = color {
                        match which {
                            38 => pen.template.fg = c,
                            48 => pen.template.bg = c,
                            _ => pen.extra.underline_color = c,
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    fn protected_bit(&self) -> Flags {
        self.cursor
            .pen
            .template
            .flags
            .and(Flags::PROTECTED | Flags::ISO_PROTECTED)
    }

    fn sgr_report(&self) -> String {
        let p = &self.cursor.pen;
        let f = p.template.flags;
        let mut parts = vec!["0".to_string()];
        for (flag, code) in [
            (Flags::BOLD, "1"),
            (Flags::DIM, "2"),
            (Flags::ITALIC, "3"),
            (Flags::BLINK, "5"),
            (Flags::INVERSE, "7"),
            (Flags::HIDDEN, "8"),
            (Flags::STRIKE, "9"),
            (Flags::OVERLINE, "53"),
        ] {
            if f.contains(flag) {
                parts.push(code.into());
            }
        }
        match f.underline() {
            Underline::None => {}
            Underline::Single => parts.push("4".into()),
            Underline::Double => parts.push("4:2".into()),
            Underline::Curly => parts.push("4:3".into()),
            Underline::Dotted => parts.push("4:4".into()),
            Underline::Dashed => parts.push("4:5".into()),
        }
        let col = |c: Color, base: u16| match c.kind() {
            ColorKind::Default => None,
            ColorKind::Indexed(i) if i < 8 && base != 58 => {
                Some(format!("{}", base - 8 + u16::from(i)))
            }
            ColorKind::Indexed(i) if i < 16 && base != 58 => {
                Some(format!("{}", base + 52 + u16::from(i) - 8))
            }
            ColorKind::Indexed(i) => Some(format!("{base}:5:{i}")),
            ColorKind::Rgb(r, g, b) => Some(format!("{base}:2::{r}:{g}:{b}")),
        };
        if let Some(s) = col(p.template.fg, 38) {
            parts.push(s);
        }
        if let Some(s) = col(p.template.bg, 48) {
            parts.push(s);
        }
        if let Some(s) = col(p.extra.underline_color, 58) {
            parts.push(s);
        }
        parts.join(";")
    }

    // ---- replies ----

    fn reply(&mut self, s: &str) {
        self.write_output(s.as_bytes());
    }

    fn device_status(&mut self, params: &Params, private: bool) {
        match (params.arg(0, 0), private) {
            (5, false) => self.reply("\x1b[0n"),
            (6, p) => {
                let (r, c) = if self.modes.origin {
                    (
                        self.cursor.row.saturating_sub(self.top),
                        self.cursor.col.saturating_sub(self.left),
                    )
                } else {
                    (self.cursor.row, self.cursor.col)
                };
                let q = if p { "?" } else { "" };
                self.reply(&format!("\x1b[{q}{};{}R", r + 1, c + 1));
            }
            (15, true) => self.reply("\x1b[?13n"),
            (25, true) => self.reply("\x1b[?21n"),
            (26, true) => self.reply("\x1b[?27;1;0;0n"),
            (996, true) => self.reply("\x1b[?997;1n"),
            _ => {}
        }
    }

    fn window_ops(&mut self, params: &Params) {
        let s = self.size;
        match params.arg(0, 0) {
            14 => {
                let (h, w) = (
                    s.cell_height as usize * s.rows,
                    s.cell_width as usize * s.cols,
                );
                self.reply(&format!("\x1b[4;{h};{w}t"));
            }
            16 => self.reply(&format!("\x1b[6;{};{}t", s.cell_height, s.cell_width)),
            18 => self.reply(&format!("\x1b[8;{};{}t", s.rows, s.cols)),
            22 => {
                if self.title_stack.len() >= 16 {
                    self.title_stack.remove(0);
                }
                self.title_stack.push(self.title.clone());
            }
            23 => {
                if let Some(t) = self.title_stack.pop() {
                    self.set_title(t);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn set_title(&mut self, t: String) {
        if t != self.title {
            self.title = t.clone();
            self.events.push(Event::Title(t));
        }
    }

    fn cursor_style(&mut self, n: u16) {
        let (shape, blink) = match n {
            0 => (self.cfg.cursor_shape, self.cfg.cursor_blink),
            1 => (CursorShape::Block, true),
            2 => (CursorShape::Block, false),
            3 => (CursorShape::Underline, true),
            4 => (CursorShape::Underline, false),
            5 => (CursorShape::Bar, true),
            6 => (CursorShape::Bar, false),
            _ => return,
        };
        self.cursor_shape = shape;
        self.cursor_shape_set = n != 0;
        self.modes.cursor_blink = blink;
        self.dmg(self.cursor.row, 0, self.cols() - 1);
    }

    fn cursor_style_code(&self) -> u8 {
        let base = match self.cursor_shape {
            CursorShape::Block => 1,
            CursorShape::Underline => 3,
            CursorShape::Bar => 5,
        };
        if self.modes.cursor_blink {
            base
        } else {
            base + 1
        }
    }

    fn kitty_keyboard(&mut self, params: &Params, marker: u8) {
        match marker {
            b'?' => {
                let f = self.kitty_flags();
                self.reply(&format!("\x1b[?{f}u"));
            }
            b'>' => {
                let f = (params.arg_raw(0).unwrap_or(0) as u8) & KITTY_ALL_FLAGS;
                let st = self.kitty_stack_mut();
                if st.len() >= MAX_KITTY_STACK {
                    st.remove(0);
                }
                st.push(f);
            }
            b'<' => {
                let n = params.arg(0, 1) as usize;
                let st = self.kitty_stack_mut();
                let keep = st.len().saturating_sub(n);
                st.truncate(keep);
            }
            b'=' => {
                let f = (params.arg_raw(0).unwrap_or(0) as u8) & KITTY_ALL_FLAGS;
                let mode = params.arg(1, 1);
                let st = self.kitty_stack_mut();
                if st.is_empty() {
                    st.push(0);
                }
                if let Some(top) = st.last_mut() {
                    *top = match mode {
                        2 => *top | f,
                        3 => *top & !f,
                        _ => f,
                    };
                }
            }
            _ => {}
        }
    }

    fn set_margins_tb(&mut self, params: &Params) {
        let top = params.arg(0, 1) as usize;
        let bottom = params.arg(1, self.rows() as u16) as usize;
        let bottom = bottom.min(self.rows());
        if top < bottom {
            self.top = top - 1;
            self.bottom = bottom - 1;
            self.goto(0, 0);
        }
    }

    fn set_margins_lr(&mut self, params: &Params) {
        let left = params.arg(0, 1) as usize;
        let right = (params.arg(1, self.cols() as u16) as usize).min(self.cols());
        if left < right {
            self.left = left - 1;
            self.right = right - 1;
            self.goto(0, 0);
        }
    }
}

/// Parses the colour after SGR 38/48/58, in both the colon form (one group)
/// and the semicolon form (following groups). Returns the colour and how
/// many following groups were consumed.
fn parse_ext_color(g: &[u16], rest: &[&[u16]]) -> (Option<Color>, usize) {
    if g.len() > 1 {
        let c = match g[1] {
            5 => g.get(2).map(|&i| Color::indexed(i.min(255) as u8)),
            2 => {
                // 38:2:cs:r:g:b (with colour space) or 38:2:r:g:b.
                let v = if g.len() >= 6 { &g[3..6] } else { &g[2..] };
                (v.len() >= 3).then(|| {
                    Color::rgb(
                        v[0].min(255) as u8,
                        v[1].min(255) as u8,
                        v[2].min(255) as u8,
                    )
                })
            }
            _ => None,
        };
        return (c, 0);
    }
    let arg = |i: usize| rest.get(i).map(|g| g[0]);
    match arg(0) {
        Some(5) => (
            arg(1).map(|i| Color::indexed(i.min(255) as u8)),
            2.min(rest.len()),
        ),
        Some(2) => match (arg(1), arg(2), arg(3)) {
            (Some(r), Some(g), Some(b)) => (
                Some(Color::rgb(
                    r.min(255) as u8,
                    g.min(255) as u8,
                    b.min(255) as u8,
                )),
                4,
            ),
            _ => (None, rest.len()),
        },
        _ => (None, 0),
    }
}

impl Perform for State {
    fn print(&mut self, c: char) {
        let c = if c.is_ascii() {
            self.cursor.charsets.map(c)
        } else {
            c
        };
        let w = if c.is_ascii() { 1 } else { char_width(c) };
        if !c.is_ascii() && self.join_cluster(c, w) {
            return;
        }
        if w == 0 {
            return;
        }
        self.last_char = Some(c);
        self.put_char(c, w);
    }

    fn print_str(&mut self, s: &str) {
        let simple = self.cursor.charsets.is_identity()
            && !self.modes.insert
            && self.selection.is_none()
            && self.cursor.pen.extra.is_empty();
        let b = s.as_bytes();
        let mut pos = 0;
        while pos < b.len() {
            if simple {
                let used = self.print_run_fast(&s[pos..]);
                pos += used;
                if pos >= b.len() {
                    break;
                }
                if used > 0 && !self.cursor.pending_wrap {
                    continue;
                }
            }
            if b[pos] < 0x80 {
                let start = pos;
                pos += 1;
                if !simple {
                    while pos < b.len() && b[pos] < 0x80 {
                        pos += 1;
                    }
                }
                self.print_ascii(&b[start..pos]);
                continue;
            }
            let Some(c) = s[pos..].chars().next() else {
                break;
            };
            pos += c.len_utf8();
            self.print(c);
        }
    }

    fn print_ascii(&mut self, bytes: &[u8]) {
        if !self.cursor.charsets.is_identity() || self.modes.insert {
            for &b in bytes {
                self.print(b as char);
            }
            return;
        }
        if let Some(&b) = bytes.last() {
            self.last_char = Some(b as char);
        }
        self.print_run(bytes);
    }

    fn execute(&mut self, b: u8) {
        self.last_char = None;
        match b {
            0x07 => self.events.push(Event::Bell),
            0x08 => self.backspace(),
            0x09 => self.tab_forward(1),
            0x0a..=0x0c => {
                self.linefeed();
                if self.modes.newline {
                    self.carriage_return();
                }
            }
            0x0d => self.carriage_return(),
            0x0e => self.cursor.charsets.gl = 1,
            0x0f => self.cursor.charsets.gl = 0,
            0x84 => self.linefeed(),
            0x85 => {
                self.linefeed();
                self.carriage_return();
            }
            0x88 => {
                if let Some(t) = self.tabs.get_mut(self.cursor.col) {
                    *t = true;
                }
            }
            0x8d => self.reverse_index(),
            0x8e => self.cursor.charsets.single = Some(2),
            0x8f => self.cursor.charsets.single = Some(3),
            _ => {}
        }
    }

    fn csi_dispatch(&mut self, params: &Params, inter: &[u8], ignore: bool, action: u8) {
        if ignore {
            return;
        }
        let n = |i: usize| params.arg(i, 1) as usize;
        // REP only repeats a character printed right before it.
        let last = self.last_char.take();
        match (inter, action) {
            ([], b'@') => self.insert_blanks(n(0)),
            ([b' '], b'@') => self.scroll_columns(n(0), false),
            ([b' '], b'A') => self.scroll_columns(n(0), true),
            ([], b'A') => self.move_up(n(0)),
            ([], b'B') | ([], b'e') => self.move_down(n(0)),
            ([], b'C') | ([], b'a') => self.move_right(n(0)),
            ([], b'D') => self.move_left(n(0)),
            ([], b'E') => {
                self.move_down(n(0));
                self.carriage_return();
            }
            ([], b'F') => {
                self.move_up(n(0));
                self.carriage_return();
            }
            ([], b'G') | ([], b'`') => self.goto_col(n(0) - 1),
            ([], b'H') | ([], b'f') => self.goto(n(0) - 1, n(1) - 1),
            ([], b'I') => self.tab_forward(n(0)),
            ([], b'J') => self.erase_display(params.arg(0, 0), Erase::Normal),
            ([b'?'], b'J') => self.erase_display(params.arg(0, 0), Erase::Selective),
            ([], b'K') => self.erase_line(params.arg(0, 0), Erase::Normal),
            ([b'?'], b'K') => self.erase_line(params.arg(0, 0), Erase::Selective),
            ([], b'L') => self.insert_lines(n(0)),
            ([], b'M') => self.delete_lines(n(0)),
            ([], b'P') => self.delete_chars(n(0)),
            ([], b'S') => self.scroll_up(self.top, self.bottom, n(0)),
            ([], b'T') if params.len() <= 1 => self.scroll_down(self.top, self.bottom, n(0)),
            ([], b'X') => {
                let c = self.cursor.col;
                self.erase_cells(self.cursor.row, c, c + n(0) - 1, Erase::Normal);
                self.cursor.pending_wrap = false;
            }
            ([], b'Z') => self.tab_backward(n(0)),
            ([], b'b') => self.repeat_last(last, n(0)),
            ([], b'c') if params.arg(0, 0) == 0 => self.reply("\x1b[?62;22;52c"),
            ([b'>'], b'c') if params.arg(0, 0) == 0 => self.reply("\x1b[>1;10;0c"),
            ([b'='], b'c') if params.arg(0, 0) == 0 => self.reply("\x1bP!|00000000\x1b\\"),
            ([], b'd') => self.goto_row(n(0) - 1),
            ([], b'g') => match params.arg(0, 0) {
                0 => {
                    if let Some(t) = self.tabs.get_mut(self.cursor.col) {
                        *t = false;
                    }
                }
                3 => self.tabs.iter_mut().for_each(|t| *t = false),
                _ => {}
            },
            ([], b'h') | ([], b'l') => {
                for g in params.groups() {
                    self.set_ansi_mode(g[0], action == b'h');
                }
            }
            ([b'?'], b'h') | ([b'?'], b'l') => {
                for g in params.groups() {
                    self.set_private_mode(g[0], action == b'h');
                }
            }
            ([], b'm') => self.sgr(params),
            ([b'>'], b'm') => {
                if params.arg_raw(0) == Some(4) {
                    self.modify_other_keys = params.arg_raw(1).unwrap_or(0).min(2) as u8;
                } else if params.is_empty() {
                    self.modify_other_keys = 0;
                }
            }
            ([b'>'], b'n') => {
                if params.arg_raw(0) == Some(4) {
                    self.modify_other_keys = 0;
                }
            }
            ([], b'n') => self.device_status(params, false),
            ([b'?'], b'n') => self.device_status(params, true),
            ([b'!'], b'p') => self.soft_reset(),
            ([b'$'], b'p') => {
                let m = params.arg(0, 0);
                let state = match m {
                    4 => {
                        if self.modes.insert {
                            1
                        } else {
                            2
                        }
                    }
                    20 => {
                        if self.modes.newline {
                            1
                        } else {
                            2
                        }
                    }
                    _ => 0,
                };
                self.reply(&format!("\x1b[{m};{state}$y"));
            }
            ([b'?', b'$'], b'p') => {
                let m = params.arg(0, 0);
                let state = self.private_mode_state(m);
                self.reply(&format!("\x1b[?{m};{state}$y"));
            }
            ([b'>'], b'q') => self.reply(concat!(
                "\x1bP>|orbit-term(",
                env!("CARGO_PKG_VERSION"),
                ")\x1b\\"
            )),
            ([b' '], b'q') => self.cursor_style(params.arg(0, 0)),
            ([b'"'], b'q') => {
                let prot = params.arg(0, 0) == 1;
                self.protection_used |= prot;
                self.cursor.pen.template.flags.set(Flags::PROTECTED, prot);
            }
            ([], b'r') => self.set_margins_tb(params),
            ([], b's') => {
                if self.modes.lr_margins {
                    self.set_margins_lr(params);
                } else {
                    self.save_cursor();
                }
            }
            ([], b't') => self.window_ops(params),
            ([], b'u') => self.restore_cursor(),
            ([], b'x') => {
                // DECREQTPARM: no parity, 8 bits, 38400 baud, clock 1.
                let sol = if params.arg(0, 0) == 1 { 3 } else { 2 };
                self.reply(&format!("\x1b[{sol};1;1;128;128;1;0x"));
            }
            ([m @ (b'?' | b'>' | b'<' | b'=')], b'u') => self.kitty_keyboard(params, *m),
            ([b'\''], b'}') => self.shift_columns(n(0), true),
            ([b'\''], b'~') => self.shift_columns(n(0), false),
            _ => tracing::trace!(
                "unhandled CSI {} {}",
                String::from_utf8_lossy(inter),
                action as char
            ),
        }
    }

    fn esc_dispatch(&mut self, inter: &[u8], ignore: bool, b: u8) {
        self.last_char = None;
        if ignore {
            return;
        }
        match (inter, b) {
            ([], b'6') => {
                // DECBI: move left, or shift the region right at the margin.
                if self.cursor.col == self.left {
                    self.scroll_columns(1, true);
                } else {
                    self.move_left(1);
                }
            }
            ([], b'9') => {
                // DECFI: move right, or shift the region left at the margin.
                if self.cursor.col == self.right {
                    self.scroll_columns(1, false);
                } else {
                    self.move_right(1);
                }
            }
            ([], b'V') => {
                self.protection_used = true;
                self.cursor
                    .pen
                    .template
                    .flags
                    .set(Flags::ISO_PROTECTED, true);
            }
            ([], b'W') => self
                .cursor
                .pen
                .template
                .flags
                .set(Flags::ISO_PROTECTED, false),
            ([], b'7') => self.save_cursor(),
            ([], b'8') => self.restore_cursor(),
            ([], b'D') => self.linefeed(),
            ([], b'E') => {
                self.linefeed();
                self.carriage_return();
            }
            ([], b'H') => {
                if let Some(t) = self.tabs.get_mut(self.cursor.col) {
                    *t = true;
                }
            }
            ([], b'M') => self.reverse_index(),
            ([], b'c') => self.full_reset(),
            ([], b'=') => self.modes.app_keypad = true,
            ([], b'>') => self.modes.app_keypad = false,
            ([], b'N') => self.cursor.charsets.single = Some(2),
            ([], b'O') => self.cursor.charsets.single = Some(3),
            ([], b'n') => self.cursor.charsets.gl = 2,
            ([], b'o') => self.cursor.charsets.gl = 3,
            ([b'#'], b'8') => self.alignment_test(),
            ([slot @ (b'(' | b')' | b'*' | b'+')], f) => {
                if let Some(cs) = Charset::from_final(f) {
                    self.cursor.charsets.slots[(slot - b'(') as usize] = cs;
                }
            }
            _ => tracing::trace!(
                "unhandled ESC {} {}",
                String::from_utf8_lossy(inter),
                b as char
            ),
        }
    }

    fn osc_dispatch(&mut self, data: &[u8], bell: bool) {
        self.osc(data, bell);
    }

    fn dcs_hook(&mut self, _params: &Params, inter: &[u8], ignore: bool, action: u8) {
        self.dcs_buf.clear();
        self.dcs = match (inter, action, ignore) {
            ([b'$'], b'q', false) => DcsKind::RequestStatus,
            ([b'+'], b'q', false) => DcsKind::GetTermcap,
            _ => DcsKind::None,
        };
    }

    fn dcs_put(&mut self, byte: u8) {
        if self.dcs != DcsKind::None && self.dcs_buf.len() < 4096 {
            self.dcs_buf.push(byte);
        }
    }

    fn dcs_unhook(&mut self) {
        let buf = std::mem::take(&mut self.dcs_buf);
        match self.dcs {
            DcsKind::RequestStatus => self.request_status(&buf),
            DcsKind::GetTermcap => self.get_termcap(&buf),
            DcsKind::None => {}
        }
        self.dcs = DcsKind::None;
    }
}

impl State {
    fn request_status(&mut self, q: &[u8]) {
        let body = match q {
            b"m" => Some(format!("{}m", self.sgr_report())),
            b"r" => Some(format!("{};{}r", self.top + 1, self.bottom + 1)),
            b"s" => Some(format!("{};{}s", self.left + 1, self.right + 1)),
            b" q" => Some(format!("{} q", self.cursor_style_code())),
            b"\"q" => Some(format!(
                "{}\"q",
                u8::from(self.cursor.pen.template.flags.contains(Flags::PROTECTED))
            )),
            b"\"p" => Some("62;1\"p".to_string()),
            _ => None,
        };
        match body {
            Some(b) => self.reply(&format!("\x1bP1$r{b}\x1b\\")),
            None => self.reply("\x1bP0$r\x1b\\"),
        }
    }

    fn get_termcap(&mut self, q: &[u8]) {
        for name_hex in q.split(|&b| b == b';') {
            // The answer names the capability that was asked for. Nothing
            // but hex digits may go back: the answer arrives at the program
            // in the terminal like typed text, and a request with a line
            // break and a command in it was handed to the shell that way.
            if name_hex.is_empty() || !name_hex.iter().all(u8::is_ascii_hexdigit) {
                self.reply("\x1bP0+r\x1b\\");
                continue;
            }
            let name = hex_decode(name_hex);
            let value = match name.as_deref() {
                Some("TN") | Some("name") => Some("xterm-256color"),
                Some("Co") | Some("colors") => Some("256"),
                Some("RGB") => Some("8/8/8"),
                _ => None,
            };
            let hex_name = String::from_utf8_lossy(name_hex).into_owned();
            match value {
                Some(v) => self.reply(&format!(
                    "\x1bP1+r{hex_name}={}\x1b\\",
                    hex_encode(v.as_bytes())
                )),
                None => self.reply(&format!("\x1bP0+r{hex_name}\x1b\\")),
            }
        }
    }
}

fn hex_decode(h: &[u8]) -> Option<String> {
    if !h.len().is_multiple_of(2) || h.len() > 256 {
        return None;
    }
    let bytes: Option<Vec<u8>> = h
        .chunks(2)
        .map(|p| {
            std::str::from_utf8(p)
                .ok()
                .and_then(|s| u8::from_str_radix(s, 16).ok())
        })
        .collect();
    String::from_utf8(bytes?).ok()
}

fn hex_encode(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}
