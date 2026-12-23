// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! What the window switcher (Alt+Tab) shows: the windows it goes through,
//! each with the icon of its program and its title, and the one it stands
//! on marked. The compositor decides and tells; this only shows.

use orbit_kit::geom::{Rect, Size};
use orbit_kit::painter::{Align, Fill, Painter};
use orbit_kit::widget::PaintCx;
use orbit_kit::{Cx, Widget};

use super::common::{draw_icon, popup_surface, IconRef};

/// One window in the switcher.
#[derive(Debug, Clone, PartialEq)]
pub struct SwitchEntry {
    pub icon: IconRef,
    pub title: String,
    pub minimized: bool,
}

const CELL: Size = Size::new(124.0, 108.0);
const ICON: f32 = 48.0;
const PAD: f32 = 14.0;
/// Room for the shadow around the frame.
const MARGIN: f32 = 12.0;
/// The line below the cells with the whole title of the chosen window.
const CAPTION: f32 = 30.0;

/// Cells in a row when `count` windows have `width` to share.
fn columns(count: usize, width: f32) -> usize {
    let fit = ((width - 2.0 * (PAD + MARGIN)) / CELL.w).floor().max(1.0) as usize;
    count.clamp(1, fit)
}

/// The size of the switcher for `count` windows on a screen `width` wide.
pub fn size_for(count: usize, width: f32) -> Size {
    let cols = columns(count, width);
    let rows = count.max(1).div_ceil(cols);
    Size::new(
        cols as f32 * CELL.w + 2.0 * (PAD + MARGIN),
        rows as f32 * CELL.h + CAPTION + 2.0 * (PAD + MARGIN),
    )
}

#[derive(Debug, Default)]
pub struct SwitcherView {
    entries: Vec<SwitchEntry>,
    chosen: Option<usize>,
}

impl SwitcherView {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, cx: &mut Cx<'_>, entries: Vec<SwitchEntry>, chosen: Option<usize>) {
        if self.entries != entries {
            self.entries = entries;
            cx.request_layout();
        }
        self.chosen = chosen;
        cx.request_paint();
    }

    pub fn entries(&self) -> &[SwitchEntry] {
        &self.entries
    }

    pub fn chosen(&self) -> Option<usize> {
        self.chosen
    }
}

impl Widget for SwitcherView {
    fn measure(&mut self, _cx: &mut Cx<'_>, avail: Size) -> Size {
        let width = if avail.w.is_finite() { avail.w } else { 1280.0 };
        size_for(self.entries.len(), width)
    }

    fn paint(&mut self, p: &mut Painter<'_>, cx: &PaintCx) {
        let frame = cx.rect.inflate(-MARGIN);
        popup_surface(p, frame);
        let theme = p.theme().clone();
        let (pal, fonts) = (&theme.palette, &theme.fonts);
        let inner = frame.inflate(-PAD);
        let cols = columns(self.entries.len(), cx.rect.w);
        for (i, entry) in self.entries.iter().enumerate() {
            let cell = Rect::new(
                inner.x + (i % cols) as f32 * CELL.w,
                inner.y + (i / cols) as f32 * CELL.h,
                CELL.w,
                CELL.h,
            );
            let chosen = self.chosen == Some(i);
            if chosen {
                let mark = cell.inflate(-3.0);
                p.round_rect(mark, 8.0, Fill::Solid(pal.pink_dark));
                p.round_rect(
                    mark.inflate(-1.0),
                    7.0,
                    Fill::Vertical(&[(0.0, pal.pink), (1.0, pal.pink_dark)]),
                );
            }
            let icon = Rect::new(cell.x + (cell.w - ICON) / 2.0, cell.y + 14.0, ICON, ICON);
            // A minimised window is there, but not on the screen.
            draw_icon(
                p,
                icon,
                &entry.icon,
                if entry.minimized { 0.45 } else { 1.0 },
            );
            let label = Rect::new(cell.x + 8.0, icon.bottom() + 8.0, cell.w - 16.0, 22.0);
            let colour = if chosen {
                pal.white
            } else {
                pal.white.fade(0.72)
            };
            p.text(label, &entry.title, fonts.small, colour, Align::Center);
        }
        if let Some(entry) = self.chosen.and_then(|i| self.entries.get(i)) {
            let rows = self.entries.len().div_ceil(cols);
            let caption = Rect::new(
                inner.x,
                inner.y + rows as f32 * CELL.h + 4.0,
                inner.w,
                CAPTION - 4.0,
            );
            p.text(
                caption,
                &entry.title,
                fonts.ui_bold,
                pal.white,
                Align::Center,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switcher_is_as_wide_as_its_windows_and_wraps_on_a_narrow_screen() {
        let one = size_for(1, 1920.0);
        let three = size_for(3, 1920.0);
        assert!(three.w > one.w);
        assert_eq!(three.h, one.h);
        // Twenty windows do not fit into one row of a screen 1280 wide.
        let many = size_for(20, 1280.0);
        assert!(many.w <= 1280.0);
        assert!(many.h > one.h);
        // No window is no reason for a size of nothing.
        assert!(size_for(0, 1280.0).w > 0.0);
    }
}
