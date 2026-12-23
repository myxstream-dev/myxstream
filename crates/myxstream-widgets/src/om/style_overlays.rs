//! [`OverlayStyle`]: the style functions of Om overlays: dialogue, toast and
//! scroll view. The dialogue's scrim is the core
//! [`CoreStyle::scrim`](super::style_core::CoreStyle::scrim) through
//! [`OmScrim`](super::scrim::OmScrim); the overlay host draws no chrome of
//! its own (its blocker is transparent), so it has no style function.
//!
//! The product skin's values are in `om/<skin>_overlays.rs`, the test
//! skin's in `om/test_skin_overlays.rs`. See [`crate::style`] for the rules.

use iced::border::Radius;
use iced::{Color, Shadow};

use super::toast::ToastStatus;
use crate::style::{HoverPaint, Stroke};
use crate::theme::Skin;

/// `OmDialog`'s frame. Its geometry (the
/// 16 px window margin, the 40/44 px header/footer and 80 px natural
/// minimums) is layout, not the skin's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DialogStyle {
    /// The frame's fill, painted under the regions.
    pub frame_fill: Color,
    /// The frame's edge, painted over the regions (the border is drawn
    /// above its children).
    pub edge: Stroke,
    pub radius: Radius,
    /// A shadow under the frame.
    pub shadow: Option<Shadow>,
}

/// `OmToast`'s look. The widget keeps its 360 px width so the text wraps
/// the same way across skins.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ToastStyle {
    /// The inset of the glyph, text and ✕ from the frame.
    pub padding: f32,
    /// The gap left and right of the text column.
    pub text_gap: f32,
    /// The gap between the title and the detail.
    pub line_gap: f32,
    pub fill: Color,
    /// The frame's edge in the status tone.
    pub edge: Stroke,
    pub radius: Radius,
    /// The status glyph's pixel size, column width and ink. The glyph
    /// itself (`✕`/`✓`/`·`) is the widget's: it is reported text.
    pub glyph_pixels: u32,
    pub glyph_width: f32,
    pub glyph_ink: Color,
    pub title_ink: Color,
    pub detail_ink: Color,
    /// The ✕ at rest and under the pointer.
    pub close_ink: HoverPaint,
}

/// `OmScrollView`'s bars.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollBarStyle {
    /// The thumb's thickness and the padding around it; the bar's extent
    /// (`thumb_width + 2 × padding`) is also its hover zone, at least the
    /// product skin's 10 px.
    pub thumb_width: f32,
    pub padding: f32,
    pub radius: Radius,
    /// The thumb at rest and while dragged.
    pub thumb: Color,
    pub thumb_dragged: Color,
    /// The rail's fill; `None` draws no rail.
    pub rail: Option<Color>,
    /// The bar's opacity while active (hovered, dragged, scrolling or
    /// persistent).
    pub active_opacity: f32,
}

/// The style functions of Om overlays.
pub trait OverlayStyle {
    /// `OmDialog`'s frame; `accent` is the dialogue's `accent` property.
    fn dialog(&self, skin: &Skin, accent: bool) -> DialogStyle;

    /// `OmToast` in `status`.
    fn toast(&self, skin: &Skin, status: ToastStatus) -> ToastStyle;

    /// The ink of text or a mark on a solid status `ground`: a toast's
    /// severity or a drag badge's state.
    /// One rule serves both.
    fn ink_on_status(&self, skin: &Skin, ground: Color) -> Color;

    /// `OmScrollView`'s scroll bars.
    fn scroll_bar(&self, skin: &Skin) -> ScrollBarStyle;
}
