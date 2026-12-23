//! The window placement seam.
//!
//! The compositor's tiled/floating memory, "Open full" and the corner
//! rounding go through [`WindowPlacement`]; its one implementation lives in
//! the desktop placement module. The application drives the timing:
//! restore 250 ms after the window first maps, remember 350 ms after the
//! last resize and on quit, confirm an "Open full" after 180 ms and fall
//! back to iced's own resize, then maximize. Every call is blocking compositor I/O, run on `spawn_blocking`,
//! and every failure is a `debug` log inside the implementation.

use std::fmt;
use std::time::Duration;

use myxstream_store::app_settings::WindowMode;

/// Restore the remembered mode this long after start.
pub const RESTORE_DELAY: Duration = Duration::from_millis(250);
/// Remember the mode this long after the last resize.
pub const REMEMBER_DEBOUNCE: Duration = Duration::from_millis(350);
/// Confirm an "Open full" request after this long.
pub const CONFIRM_DELAY: Duration = Duration::from_millis(180);

/// The requested "Open full" size.
pub const OPEN_FULL_REQUEST: FullSize = FullSize {
    width: 1400,
    height: 900,
};

/// The first size that can show the complete wide desk without an
/// intermediate layout.
pub const WIDE_MINIMUM: FullSize = FullSize {
    width: 1280,
    height: 760,
};

/// An "Open full" target, clamped to the wide desk's bounds.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct FullSize {
    pub width: u32,
    pub height: u32,
}

impl FullSize {
    /// `max(1280, min(4096, width))` × `max(760, min(2160, height))`.
    #[must_use]
    pub fn clamped(width: u32, height: u32) -> Self {
        Self {
            width: width.clamp(1280, 4096),
            height: height.clamp(760, 2160),
        }
    }

    /// The compositor request's own bounds check: 320..4096 × 240..2160.
    #[must_use]
    pub const fn acceptable(self) -> bool {
        self.width >= 320 && self.width <= 4096 && self.height >= 240 && self.height <= 2160
    }
}

/// Outcome of one companion placement.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompanionPlacement {
    /// The desktop has no placement seam.
    Unsupported,
    /// The owned window or work area is not ready, or a dispatch failed.
    Retry,
    /// The placement was evaluated and any required resize was accepted.
    Applied,
}

/// The compositor-side window operations.
pub trait WindowPlacement: Send + Sync + fmt::Debug {
    /// Names of the compositor's connected outputs, in compositor order.
    /// An empty list means that output discovery is unavailable.
    fn monitors(&self) -> Vec<String> {
        Vec::new()
    }

    /// Makes this process's one unambiguous window fully opaque. A desktop's
    /// global `default-opacity` rule may otherwise multiply the opaque iced
    /// surface after rendering. False when unavailable or refused.
    fn force_opaque(&self) -> bool {
        false
    }

    /// Restores `saved` on the one unambiguous window this process owns;
    /// true when it is already in that mode or the compositor accepted the
    /// change.
    fn restore_mode(&self, saved: WindowMode) -> bool;

    /// The mode of the one unambiguous window this process owns, to persist;
    /// `None` when unknown.
    fn remember_mode(&self) -> Option<WindowMode>;

    /// Floats the window if tiled and resizes it to `size`; false when the compositor is
    /// unavailable, the window is not unambiguously ours, or it refused.
    fn open_full(&self, size: FullSize) -> bool;

    /// Floats, sizes and centres the recovery window. Other desktops decline
    /// the request so the application can issue a plain toolkit resize.
    fn restore_window(&self, _size: FullSize) -> bool {
        false
    }

    /// Effective corner radius for this window, in logical pixels.
    fn rounding(&self) -> u32;

    /// Enables placement hints before spawning the companion and clears
    /// them after its last window closes. The window-relative editor pane
    /// lets the desktop open the companion at its docked position.
    fn companion_map_rule(&self, _enabled: bool, _editor: Option<iced::Rectangle<i32>>) {}

    /// Identifies the launched helper for an installed map rule.
    fn companion_process(&self, _pid: u32) {}

    /// Whether the desktop owns companion sizing. Otherwise GTK requests it.
    fn supports_companion_resize(&self) -> bool {
        false
    }

    /// Docks the owned settings companion against the window-relative editor pane.
    /// A new height requests a resize to the column width before placement.
    fn dock_companion(
        &self,
        _pid: u32,
        _editor: Option<iced::Rectangle<i32>>,
        _height: Option<u32>,
    ) -> CompanionPlacement {
        CompanionPlacement::Unsupported
    }
}

/// No compositor integration: every request is declined and corners are
/// square. Used when the desktop offers none and by headless tests.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoPlacement;

impl WindowPlacement for NoPlacement {
    fn restore_mode(&self, _saved: WindowMode) -> bool {
        false
    }

    fn remember_mode(&self) -> Option<WindowMode> {
        None
    }

    fn open_full(&self, _size: FullSize) -> bool {
        false
    }

    fn rounding(&self) -> u32 {
        0
    }
}

#[cfg(test)]
mod tests;
