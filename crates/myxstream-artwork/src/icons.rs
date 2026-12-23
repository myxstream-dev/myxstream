use std::borrow::Cow;

use myxstream_core::skin::Color;

/// Replaces every SVG `currentColor` occurrence with one lowercase RGB colour.
#[must_use]
pub fn tint_current_color(svg: &str, color: Color) -> Cow<'_, str> {
    if !svg.contains("currentColor") {
        return Cow::Borrowed(svg);
    }
    let replacement = format!("#{:02x}{:02x}{:02x}", color.red, color.green, color.blue);
    Cow::Owned(svg.replace("currentColor", &replacement))
}
