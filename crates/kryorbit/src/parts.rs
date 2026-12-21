// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Small widgets the window and the dialog share.
use orbit_kit::{
    app::Cx,
    geom::{Rect, Size},
    painter::Painter,
    widget::{PaintCx, Widget},
};
use orbit_shell::{
    icons::IconResolver,
    ui::common::{centered, draw_icon, IconRef},
};
use orbit_xdg::BaseDirs;

/// The icon of a program, wherever its package put it.
pub struct Picture {
    icon: IconRef,
    size: f32,
}
impl Picture {
    pub fn new(name: &str, size: f32) -> Self {
        let icon = IconResolver::new(&BaseDirs::from_process()).resolve(Some(name));
        Self { icon, size }
    }
}
impl Widget for Picture {
    fn measure(&mut self, _cx: &mut Cx<'_>, _avail: Size) -> Size {
        Size::new(self.size, self.size)
    }
    fn paint(&mut self, p: &mut Painter<'_>, cx: &PaintCx) {
        draw_icon(p, centered(cx.rect, self.size), &self.icon, 1.);
    }
}

const GAP: f32 = 12.;
/// Children side by side. The one at `grows` gets the room the others leave
/// and may wrap its text there, which a plain row does not allow for.
pub struct Line {
    grows: usize,
}
impl Line {
    pub fn new(grows: usize) -> Self {
        Self { grows }
    }
    fn sizes(&self, cx: &mut Cx<'_>, width: f32) -> Vec<Size> {
        let free = Size::new(f32::INFINITY, f32::INFINITY);
        let children = cx.children();
        let mut sizes: Vec<_> = children.iter().map(|&c| cx.measure(c, free)).collect();
        let gaps = GAP * sizes.len().saturating_sub(1) as f32;
        let others = sizes.iter().enumerate().filter(|(i, _)| *i != self.grows);
        let rest = width - gaps - others.map(|(_, s)| s.w).sum::<f32>();
        if let (Some(&c), Some(s)) = (children.get(self.grows), sizes.get_mut(self.grows)) {
            if width.is_finite() {
                let room = Size::new(rest.max(0.), f32::INFINITY);
                *s = Size::new(room.w, cx.measure(c, room).h);
            }
        }
        sizes
    }
}
impl Widget for Line {
    fn measure(&mut self, cx: &mut Cx<'_>, avail: Size) -> Size {
        let sizes = self.sizes(cx, avail.w);
        let gaps = GAP * sizes.len().saturating_sub(1) as f32;
        Size::new(
            sizes.iter().map(|s| s.w).sum::<f32>() + gaps,
            sizes.iter().map(|s| s.h).fold(0., f32::max),
        )
    }
    fn layout(&mut self, cx: &mut Cx<'_>, r: Rect) {
        let mut x = r.x;
        for (c, s) in cx.children().into_iter().zip(self.sizes(cx, r.w)) {
            let y = r.y + ((r.h - s.h) / 2.).round();
            cx.place(c, Rect::new(x, y, s.w, s.h));
            x += s.w + GAP;
        }
    }
    fn paint(&mut self, _p: &mut Painter<'_>, _cx: &PaintCx) {}
}
