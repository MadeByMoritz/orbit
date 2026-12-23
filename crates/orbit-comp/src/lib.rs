// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! `orbit-comp`: the Wayland compositor of the PinkStarOS desktop.
//!
//! The crate is a library plus a thin binary so that the window layout and
//! other backend independent parts can be tested and reused on their own.

pub mod access;
pub mod activation;
pub mod anim;
pub mod app;
pub mod backend;
pub mod background;
pub mod capture;
pub mod colour;
pub mod compat;
pub mod config;
pub mod corners;
pub mod cursor;
pub mod deco;
pub mod decoration;
pub mod dmabuf;
pub mod drag;
pub mod focus;
pub mod handlers;
pub mod icons;
pub mod idle;
pub mod ime;
pub mod input;
pub mod ipc;
pub mod layout;
pub mod lock;
pub mod logind;
pub mod menu;
pub mod migrate;
pub mod night;
pub mod outputs;
pub mod perf;
pub mod render;
pub mod rim;
mod rotation;
pub mod screenshot;
pub mod settings;
pub mod state;
pub mod swipe;
pub mod switcher;
pub mod tablet;
pub mod toolkits;
pub mod touch;
pub mod typing;
pub mod virt;
pub mod watch;
pub mod window;
pub mod wm;
pub mod xsettings;
pub mod xwayland;
