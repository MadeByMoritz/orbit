// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Shell of the PinkStarOS desktop: the panel with start menu, the
//! notification popups and the on-screen display.
//!
//! Everything is split in three layers: [`model`] holds the pure logic
//! (window list, status icons, start menu, search, calendar, notification
//! stack, OSD), [`ui`] the widgets that draw it with `orbit-kit`, and
//! the controllers that connect both to the compositor and the system
//! services.

pub mod backend;
pub mod bridge;
pub mod cast;
pub mod chime;
pub mod find;
pub mod headless;
pub mod hiding;
pub mod icons;
pub mod live;
pub mod model;
pub mod notifyd;
pub mod panel;
pub mod setup;
pub mod surface;
pub mod ui;
pub mod updates;
pub mod user;
pub mod wayland;

/// English texts; German is the source language.
pub const CATALOG_EN: &str = include_str!("../i18n/en.toml");

#[cfg(test)]
mod catalog_tests {
    #[test]
    fn english_catalog_is_complete() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        orbit_i18n::check::assert_complete(&src, super::CATALOG_EN);
    }
}
