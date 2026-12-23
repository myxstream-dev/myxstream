//! Semantic nodes the deck widgets report for items that carry no
//! widget of their own here (layout items, images, texts drawn into a CPU
//! raster), in the captured dump's shape.

use iced::Color;

use crate::semantics::{FontInfo, Role, SemanticColor, Semantics};

/// A plain item of `component_type` (`QQuickItem`, `QQuickColumn`, `QQuickRow`,
/// `QQuickLoader`…).
#[must_use]
pub fn node(component_type: &'static str, object_name: Option<&str>) -> Semantics {
    let mut semantics = Semantics::new(component_type, Role::Group);
    semantics.object_name = object_name.map(str::to_owned);
    semantics
}

/// An `Image` with its `source`.
#[must_use]
pub fn image_node(object_name: Option<&str>, source: &str) -> Semantics {
    let mut semantics = Semantics::new("QQuickImage", Role::Image);
    semantics.object_name = object_name.map(str::to_owned);
    semantics.state.source = Some(source.to_owned());
    semantics
}

/// An `OmText` node for text a widget paints itself (a rotated label, a
/// line inside a warped page face): the `text`, `color` and `font` an
/// `OmText` reports, `family` being the skin's requested product family
/// (`Typography::family`).
#[must_use]
pub fn text_node(
    text: &str,
    color: Color,
    pixels: u32,
    bold: bool,
    object_name: Option<&str>,
    family: &'static str,
) -> Semantics {
    let mut semantics = Semantics::new("OmText", Role::Text);
    semantics.object_name = object_name.map(str::to_owned);
    semantics.name = Some(text.to_owned());
    semantics.state.text = Some(text.to_owned());
    semantics.state.color = Some(SemanticColor::from_iced(color));
    semantics.state.font = Some(FontInfo::pixel_sized(
        family,
        i32::try_from(pixels).unwrap_or(i32::MAX),
        if bold { 700 } else { 400 },
    ));
    semantics
}

/// Approximate a painted line's bounding width using the product font's
/// advance of 0.6 em per grapheme.
#[must_use]
pub fn text_width(text: &str, pixels: f32) -> f32 {
    use unicode_segmentation::UnicodeSegmentation as _;
    let graphemes = u16::try_from(text.graphemes(true).count()).unwrap_or(u16::MAX);
    0.6 * pixels * f32::from(graphemes)
}
