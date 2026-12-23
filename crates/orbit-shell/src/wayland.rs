// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The surfaces of a shell process as layer surfaces of the compositor,
//! through the Wayland backend of the kit.

use std::collections::HashMap;

use orbit_kit::geom::Size;
use orbit_kit::wayland::{
    Edges, KeyboardMode, Layer, Margins, Runtime, Window, WindowDesc, WindowKind,
};
use orbit_kit::App;

use crate::surface::{Anchor, Keyboard, SurfaceId, SurfaceSpec, Surfaces};
use crate::ui::common::BAR_HEIGHT;

/// Surfaces of one process: which window shows which surface.
#[derive(Debug, Default)]
pub struct Windows {
    map: HashMap<SurfaceId, Window>,
    /// Opened since the owner last looked; it hooks up their callbacks.
    fresh: Vec<(SurfaceId, Window)>,
}

impl Windows {
    pub fn take_fresh(&mut self) -> Vec<(SurfaceId, Window)> {
        std::mem::take(&mut self.fresh)
    }

    /// The window closed on the compositor's side.
    pub fn closed(&mut self, w: Window) {
        self.map.retain(|_, x| *x != w);
    }

    pub fn window(&self, id: SurfaceId) -> Option<Window> {
        self.map.get(&id).copied()
    }
}

/// [`Surfaces`] over the kit runtime for the length of one callback.
pub struct Host<'a> {
    pub rt: &'a mut Runtime,
    pub windows: &'a mut Windows,
}

fn namespace(id: SurfaceId) -> &'static str {
    match id {
        SurfaceId::Panel => "orbit-panel",
        SurfaceId::StartMenu => "orbit-startmenu",
        SurfaceId::Confirm => "orbit-dialog",
        SurfaceId::Notifications => "orbit-notifications",
        SurfaceId::Osd => "orbit-osd",
        SurfaceId::Switcher => "orbit-switcher",
    }
}

/// The layer surface description of a surface.
pub fn describe(id: SurfaceId, spec: &SurfaceSpec) -> WindowDesc {
    let none = Edges::default();
    let (anchor, margin, exclusive, size) = match spec.anchor {
        Anchor::BottomEdge { exclusive } => (
            Edges {
                bottom: true,
                left: true,
                right: true,
                top: false,
            },
            Margins::default(),
            exclusive as i32,
            Size::new(0.0, spec.size.h),
        ),
        Anchor::TopEdge { exclusive } => (
            Edges {
                top: true,
                left: true,
                right: true,
                bottom: false,
            },
            Margins::default(),
            exclusive as i32,
            Size::new(0.0, spec.size.h),
        ),
        // Bottom margins count from the panel's exclusive zone, which the
        // compositor keeps free for every surface that does not ignore it.
        Anchor::BottomCenter { gap } => (
            Edges {
                bottom: true,
                ..none
            },
            Margins {
                bottom: (gap - BAR_HEIGHT).max(0.0) as i32,
                ..Margins::default()
            },
            0,
            spec.size,
        ),
        Anchor::TopCenter { gap } => (
            Edges { top: true, ..none },
            Margins {
                top: (gap - BAR_HEIGHT).max(0.0) as i32,
                ..Margins::default()
            },
            0,
            spec.size,
        ),
        Anchor::TopRight { margin } => (
            Edges {
                top: true,
                right: true,
                ..none
            },
            Margins {
                top: margin as i32,
                right: margin as i32,
                ..Margins::default()
            },
            0,
            spec.size,
        ),
        Anchor::Center => (none, Margins::default(), 0, spec.size),
    };
    let layer = if spec.overlay {
        Layer::Overlay
    } else {
        Layer::Top
    };
    let mut desc = WindowDesc::layer(namespace(id), size, layer, anchor);
    if let WindowKind::Layer(l) = &mut desc.kind {
        l.exclusive_zone = exclusive;
        l.margin = margin;
        l.keyboard = match spec.keyboard {
            Keyboard::None => KeyboardMode::None,
            Keyboard::OnDemand => KeyboardMode::OnDemand,
            Keyboard::Exclusive => KeyboardMode::Exclusive,
        };
    }
    desc
}

impl Surfaces for Host<'_> {
    fn screen(&self) -> Size {
        self.rt
            .outputs()
            .first()
            .map_or(Size::new(1280.0, 800.0), |o| o.size)
    }

    fn app(&mut self, id: SurfaceId) -> Option<&mut App> {
        let w = self.windows.map.get(&id).copied()?;
        self.rt.ui(w)
    }

    fn show(&mut self, id: SurfaceId, spec: SurfaceSpec) -> Option<&mut App> {
        if let Some(w) = self.windows.map.get(&id).copied() {
            let want = match spec.anchor {
                Anchor::BottomEdge { .. } | Anchor::TopEdge { .. } => None,
                _ => Some(spec.size),
            };
            if let Some(size) = want {
                if self.rt.ui(w).is_some_and(|a| a.surface_size() != size) {
                    self.rt.resize(w, size);
                }
            }
            return self.rt.ui(w);
        }
        let desc = describe(id, &spec);
        match self.rt.open_window(desc, |_| {}) {
            Ok(w) => {
                self.windows.map.insert(id, w);
                self.windows.fresh.push((id, w));
                self.rt.ui(w)
            }
            Err(e) => {
                tracing::warn!(error = %e, surface = ?id, "surface not opened");
                None
            }
        }
    }

    fn hide(&mut self, id: SurfaceId) {
        if let Some(w) = self.windows.map.remove(&id) {
            self.rt.close_window(w);
        }
    }

    fn is_shown(&self, id: SurfaceId) -> bool {
        self.windows.map.contains_key(&id)
    }
}
