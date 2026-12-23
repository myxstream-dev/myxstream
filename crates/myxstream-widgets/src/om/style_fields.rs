//! [`FieldStyle`]: the style functions of Om fields: text input, text area
//! and number field.
//!
//! The product skin's values are in `om/<skin>_fields.rs`, the test skin's
//! in `om/test_skin_fields.rs`. See [`crate::style`] for the rules.
//!
//! The widgets keep their behaviour and content: the glyphs `▲`/`▼` are the
//! steppers' accessible names and reported text, so a style returns their
//! size and ink, never the character (semantics are
//! skin-independent). Every colour a style returns is unfaded; the widget
//! applies the disabled `opacity` itself, as an item's opacity multiplies
//! through its subtree.

use iced::Color;
use iced::border::Radius;

use super::style_core::{ControlScale, DividerStyle};
use crate::style::{Decoration, HoverPaint, RingStyle, Stroke};
use crate::theme::Skin;

/// A field's semantic state: everything its look follows.
#[expect(
    clippy::struct_excessive_bools,
    reason = "one field per boolean state the field's look reads"
)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FieldState {
    /// `actionEnabled`.
    pub enabled: bool,
    /// The app's focus: the focus fill and the accent edge follow it alone,
    /// pointer or keyboard (text entry).
    pub focused: bool,
    /// Focused and the ring policy shows focus (`focused && ring_visible`).
    pub shows_ring: bool,
    pub invalid: bool,
}

/// `OmTextInput`'s look.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextFieldStyle {
    /// The box height; the field's minimum hit target is the product
    /// skin's 31 px, and a skin may not go below it.
    pub height: f32,
    /// The text's left and right inset inside the box.
    pub inset: f32,
    /// The box fill at rest and under the pointer.
    pub fill: HoverPaint,
    /// The box edge (inside the box); `None` draws none (quiet).
    pub edge: Option<Stroke>,
    /// The quiet variant's bottom rule, drawn inside the box's last row.
    pub underline: Option<Stroke>,
    pub radius: Radius,
    /// The text's pixel size and leading.
    pub text_pixels: u32,
    pub leading: f32,
    pub value_ink: Color,
    pub placeholder_ink: Color,
    pub selection: Color,
    /// The item opacity (the disabled fade).
    pub opacity: f32,
    /// The focus ring, when the ring shows.
    pub ring: Option<RingStyle>,
}

/// `XTextAreaField`'s look. The text area never fades: a disabled area is
/// read-only (`readOnly: !enabledAction`, no `opacity`).
#[derive(Clone, Debug, PartialEq)]
pub struct TextAreaStyle {
    /// The editor box: fill, edge and corners.
    pub frame: Decoration,
    /// The text's inset inside the box (`anchors.margins`).
    pub padding: f32,
    /// The editor's minimum height inside the padding.
    pub min_height: f32,
    pub text_pixels: u32,
    pub value_ink: Color,
    pub placeholder_ink: Color,
    pub selection: Color,
    /// The gap between the box and the counter line.
    pub counter_gap: f32,
    /// The counter's ink within the limit and past it.
    pub counter_ink: Color,
    pub counter_over_ink: Color,
}

/// `OmNumberField`'s look.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NumberFieldStyle {
    /// The box height per scale; the minimum hit target of each scale is
    /// the product skin's height.
    pub height: f32,
    pub text_pixels: u32,
    pub leading: f32,
    /// The text's default inset left and right of the reading (the owner's
    /// `text_padding` overrides it).
    pub text_padding: f32,
    pub fill: Color,
    /// The box edge (inside the box).
    pub edge: Stroke,
    pub radius: Radius,
    pub value_ink: Color,
    pub selection: Color,
    /// The stepper column's width and its inset from the box edge.
    pub stepper_width: f32,
    pub stepper_inset: f32,
    /// The `▲`/`▼` pixel size and ink at rest and under the pointer.
    pub stepper_glyph_pixels: u32,
    pub stepper_ink: HoverPaint,
    /// Each stepper's fill at rest and under the pointer.
    pub stepper_fill: HoverPaint,
    /// The upper and the lower stepper's corners: a rounded box needs its
    /// steppers' outer corners rounded too, or their fill pokes out of it.
    pub stepper_radius: (Radius, Radius),
    /// The rules left of the steppers and between them.
    pub divider: DividerStyle,
    /// The item opacity (the disabled fade).
    pub opacity: f32,
    pub ring: Option<RingStyle>,
}

/// The style functions of Om fields.
pub trait FieldStyle {
    /// `OmTextInput`; `quiet` is the search-row variant.
    fn text_field(
        &self,
        skin: &Skin,
        state: FieldState,
        quiet: bool,
        scale: ControlScale,
    ) -> TextFieldStyle;

    /// `XTextAreaField`.
    fn text_area(&self, skin: &Skin, state: FieldState) -> TextAreaStyle;

    /// `OmNumberField` at `scale` (`Shell`, or `App` for `app: true`).
    fn number_field(&self, skin: &Skin, state: FieldState, scale: ControlScale)
    -> NumberFieldStyle;
}
