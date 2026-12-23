// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The surfaces a shell process shows and how the host provides them.
//!
//! Controllers never own their windows. A host gives them an
//! [`orbit_kit::App`] per surface: the Wayland host maps each surface to
//! a layer surface, the headless host used for previews and tests keeps
//! plain apps and composes them like a compositor would.

use orbit_kit::geom::Size;
use orbit_kit::App;

/// The surfaces of the panel process and of the notification daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SurfaceId {
    Panel,
    StartMenu,
    Confirm,
    Notifications,
    Osd,
    /// The window switcher (Alt+Tab).
    Switcher,
}

/// Where a surface sits on its output.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Anchor {
    /// Along the whole bottom edge; `exclusive` pixels are kept free for it.
    BottomEdge { exclusive: f32 },
    /// The same at the top.
    TopEdge { exclusive: f32 },
    /// Centred horizontally, its bottom `gap` pixels above the screen edge.
    BottomCenter { gap: f32 },
    /// Centred horizontally, its top `gap` pixels below the screen edge.
    TopCenter { gap: f32 },
    /// Top right corner with a margin.
    TopRight { margin: f32 },
    /// Centred on the screen.
    Center,
}

/// How a surface takes the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keyboard {
    None,
    /// When clicked (the panel's search field).
    OnDemand,
    /// While shown (start menu, dialogs).
    Exclusive,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SurfaceSpec {
    pub size: Size,
    pub anchor: Anchor,
    pub keyboard: Keyboard,
    /// Above normal windows and the panel (menus, dialogs, OSD) rather
    /// than in the panel layer.
    pub overlay: bool,
}

/// What a controller needs from its host.
pub trait Surfaces {
    /// Logical size of the output the shell runs on.
    fn screen(&self) -> Size;
    /// The app of a shown surface.
    fn app(&mut self, id: SurfaceId) -> Option<&mut App>;
    /// Show a surface (or resize it when shown) and return its app; a new
    /// app is empty and gets its widgets from the caller.
    fn show(&mut self, id: SurfaceId, spec: SurfaceSpec) -> Option<&mut App>;
    /// Hide and drop a surface.
    fn hide(&mut self, id: SurfaceId);
    fn is_shown(&self, id: SurfaceId) -> bool;
}
