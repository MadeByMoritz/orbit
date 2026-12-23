// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! What the chooser for emoji and special characters knows: the table of
//! signs with their names, the search in it, and what was used last.

pub mod search;
pub mod state;
pub mod table;

pub const CATALOG_EN: &str = include_str!("../i18n/en.toml");
