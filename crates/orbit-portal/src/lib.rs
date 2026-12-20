// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! xdg-desktop-portal backend of the PinkStarOS desktop (D-Bus part).
//!
//! [`Service`] serves `org.freedesktop.impl.portal.desktop.pinkstaros` with
//! the interfaces `FileChooser`, `Settings`, `Screenshot`, `ScreenCast`,
//! `Access` and `Account` at `/org/freedesktop/portal/desktop`. Every dialog goes
//! through the [`DialogFrontend`] trait; without a frontend, or when the
//! frontend drops a request, the application receives response code 2
//! ("other") at once. While a dialog is open its `Request` object exists at
//! the handle path, and `Close` there ends the dialog.
//!
//! The future dialog process uses [`channel_frontend`]: requests arrive in
//! a queue with an eventfd for calloop.

mod file_chooser;
mod frontend;
mod oneshot;
mod screencast;
mod screenshot;
mod secret;
mod service;
pub mod settings;
mod values;

pub use file_chooser::file_uri;
pub use frontend::{
    channel_frontend, ChannelFrontend, Choice, DialogFrontend, DialogRequest, DialogResponse,
    FileDialog, FileFilter, FileSelection, FilterRule, FrontendEvent, FrontendEvents, ParentWindow,
    Reply, RequestId, RequestInfo, ShareTarget, UserInfo,
};
pub use screencast::{CastInfo, RunningCast, ScreenCastSource};
pub use screenshot::{CompositorScreenshot, ScreenshotSource};
pub use service::{Bus, Service, ServiceConfig, BUS_NAME, PATH};
