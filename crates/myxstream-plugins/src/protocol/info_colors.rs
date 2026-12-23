//! The six colours in `-info` and `inInfo`, in wire order and formatted as
//! `#RRGGBBAA`. The launcher and provider use the skin's [`ProtocolHints`].

use myxstream_core::skin::{HintColor, ProtocolHints};

/// The `colors` members in wire order, with their values from `hints`.
pub(crate) fn colors(hints: &ProtocolHints) -> [(&'static str, String); 6] {
    [
        (
            "buttonPressedBackgroundColor",
            wire(hints.button_pressed_background),
        ),
        (
            "buttonPressedBorderColor",
            wire(hints.button_pressed_border),
        ),
        ("buttonPressedTextColor", wire(hints.button_pressed_text)),
        ("disabledColor", wire(hints.disabled)),
        ("highlightColor", wire(hints.highlight)),
        ("mouseDownColor", wire(hints.mouse_down)),
    ]
}

/// Encode `#RRGGBBAA` in upper-case hex.
fn wire(hint: HintColor) -> String {
    let HintColor { color, alpha } = hint;
    format!(
        "#{:02X}{:02X}{:02X}{alpha:02X}",
        color.red, color.green, color.blue
    )
}
