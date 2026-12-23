//! The workspace and the responsive presentation.

use iced::Size;

use super::MIN_SIZE;

/// The selected desk. Always Audio at start and never persisted.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum Workspace {
    #[default]
    Audio,
    Control,
}

impl Workspace {
    /// `audio` or `control`, as used by the registry.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Audio => "audio",
            Self::Control => "control",
        }
    }
}

/// The presentation derived from the window size.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Layout {
    /// Both axes meet the measured working minimum.
    Full,
    /// The compact mixer owns every usable size below the working minimum.
    Compact,
    /// w < 340 or h < 360.
    Recovery,
}

impl Layout {
    /// The client and the responsive shell share the working minimum.
    #[must_use]
    pub fn for_size(size: Size) -> Self {
        let width = Self::design_px(size.width);
        let height = Self::design_px(size.height);
        if height < 360.0 {
            Self::Recovery
        } else if width >= MIN_SIZE.width && height >= MIN_SIZE.height {
            Self::Full
        } else if width >= 340.0 {
            Self::Compact
        } else {
            Self::Recovery
        }
    }

    /// A window length as the design boundaries read it. Wayland reports
    /// logical size after converting an integer physical surface through
    /// the output scale, so it rounds back to the nearest logical pixel:
    /// 1280 × 1013 physical at 1.3333334 is the requested 960 × 760, not a
    /// smaller design. Every width rule of the full layout compares this.
    #[must_use]
    pub fn design_px(length: f32) -> f32 {
        length.max(0.0).round()
    }

    /// The layout mode name used in the dump.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Compact => "compact",
            Self::Recovery => "recovery",
        }
    }

    /// The one switch for header, footer, desk
    /// visibility, `?` and Ctrl+O.
    #[must_use]
    pub const fn audio_small(self) -> bool {
        matches!(self, Self::Compact | Self::Recovery)
    }

    /// Whether the presentation is the full desk.
    #[must_use]
    pub const fn full_desk(self) -> bool {
        matches!(self, Self::Full)
    }
}

#[cfg(test)]
mod tests;
