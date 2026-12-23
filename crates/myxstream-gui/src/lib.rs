//! The myXstream GUI: one iced application hosting the
//! Audio Desk and the Control Desk, shared by the binary and the headless
//! tests.
//!
//! - [`app`]: the iced program and root model, which owns the
//!   root models ([`models`]: focus, overlays, shortcuts, toasts, drag), the
//!   platform seams ([`platform`]), the screen slot and
//!   editor-host interfaces ([`screens`]) and the daemon mirrors.
//! - [`links`], [`model`] and the shell projections in [`vm`]:
//!   the two daemon links, the typed mirrors they feed, and pure
//!   projections.
//! - The `instrument` feature and the headless test harness.

pub mod app;
pub mod inspector;
pub mod links;
pub mod model;
pub mod models;
pub mod platform;
pub mod screens;
pub mod vdeck;
pub mod vm;

#[cfg(feature = "instrument")]
pub mod instrument;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

#[cfg(test)]
mod gallery;
