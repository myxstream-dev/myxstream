//! Audio Desk number formatting, role lookup, labels and pointer events.

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::widget::{Operation, Tree, Widget};
use iced::advanced::{Clipboard, Shell, mouse, overlay};
use iced::alignment;
use iced::widget::text::{LineHeight, Shaping, Wrapping};
use iced::widget::{container, text};
use iced::{Border, Color, Element, Event, Font, Length, Pixels, Rectangle, Size, Vector};

use myxstream_core::skin::Typography;

use crate::om::control::{Decoration, paint_decoration};
use crate::semantics::{FontInfo, Role, SemanticColor, SemanticWidget, Semantics};
use crate::text::resolve_font;
use crate::theme::Roles;

/// Rounds to the nearest integer, with ties towards positive infinity.
#[must_use]
pub fn round_ties_up(value: f64) -> f64 {
    // Bit equality: an exact negative half is the only case that differs.
    if value.fract().to_bits() == (-0.5_f64).to_bits() {
        value.ceil()
    } else {
        value.round()
    }
}

/// [`round_ties_up`] for `f32` geometry.
#[must_use]
pub fn round_ties_up_f32(value: f32) -> f32 {
    if value.fract().to_bits() == (-0.5_f32).to_bits() {
        value.ceil()
    } else {
        value.round()
    }
}

/// Formats one decimal place. Exact ties round away from zero and
/// negative zero prints as `0.0`.
#[must_use]
pub fn format_one_decimal(value: f64) -> String {
    if !value.is_finite() {
        return format!("{value}");
    }
    let magnitude = value.abs();
    let quarters = magnitude * 4.0;
    // Exact bit tests: a tie is an exact binary value, never a tolerance.
    let tie = quarters.fract().to_bits() == 0.0_f64.to_bits()
        && (magnitude * 10.0).fract().to_bits() == 0.5_f64.to_bits();
    let rounded = if tie {
        (magnitude * 10.0).ceil() / 10.0
    } else {
        // `{:.1}` is correctly rounded off a tie.
        let text = format!("{magnitude:.1}");
        return if value.is_sign_negative() && value != 0.0 {
            format!("-{text}")
        } else {
            text
        };
    };
    if value.is_sign_negative() && value != 0.0 {
        format!("-{rounded:.1}")
    } else {
        format!("{rounded:.1}")
    }
}

/// Formats graph labels with the shortest round-trip decimal.
/// Both signs of zero print as `0`.
#[must_use]
pub fn format_graph_number(value: f64) -> String {
    if value == 0.0 {
        return "0".to_owned();
    }
    format!("{value}")
}

/// `OmTheme.role(name)` over the design roles a channel or swatch may name;
/// an unknown role is `None` and the caller falls back.
#[must_use]
pub fn role_color(roles: &Roles, name: &str) -> Option<Color> {
    Some(match name {
        "bg" => roles.bg,
        "bgDeep" => roles.bg_deep,
        "bgDeeper" => roles.bg_deeper,
        "accent" => roles.accent,
        "red" => roles.red,
        "yellow" => roles.yellow,
        "green" => roles.green,
        "cyan" => roles.cyan,
        "blue" => roles.blue,
        "magenta" => roles.magenta,
        "orange" => roles.orange,
        "textHeading" => roles.text_heading,
        "textBody" => roles.text_body,
        "textSecondary" => roles.text_secondary,
        "textDisabled" => roles.text_disabled,
        "borderStrong" => roles.border_strong,
        _ => return None,
    })
}

/// A count as an `f32` coordinate multiplier, saturating far above any
/// list this GUI shows (16 channels, 64 routes, 200 icon tiles).
#[must_use]
pub fn count_f32(count: usize) -> f32 {
    u16::try_from(count).map_or(f32::from(u16::MAX), f32::from)
}

/// A geometry value computed in `f64` back to iced's
/// `f32` layout space.
#[expect(
    clippy::cast_possible_truncation,
    reason = "layout coordinates are small; f32 is iced's coordinate type"
)]
#[must_use]
pub fn to_f32(value: f64) -> f32 {
    value as f32
}

/// Fills `bounds` with `color`, optionally with an inside border.
pub fn fill_rect<R: renderer::Renderer>(
    renderer: &mut R,
    bounds: Rectangle,
    color: Color,
    border: Option<(f32, Color)>,
) {
    let border = border.map_or_else(Border::default, |(width, color)| Border {
        color,
        width,
        ..Border::default()
    });
    renderer.fill_quad(
        Quad {
            bounds,
            border,
            ..Quad::default()
        },
        color,
    );
}

/// Paints a style function's [`Decoration`] over `bounds` (its outset
/// grows it), at rest and fully opaque: the audio widgets' one draw path for
/// what [`AudioStyle`](super::style::AudioStyle) returns.
pub(crate) fn paint(renderer: &mut iced::Renderer, bounds: Rectangle, decoration: &Decoration) {
    let fill = decoration.fill.map(|paint| paint.color(false));
    paint_decoration(renderer, bounds, decoration, fill, 1.0);
}

/// The fill a [`Decoration`] paints at rest (transparent when it has none),
/// for the semantic node's `color`.
#[must_use]
pub(crate) fn decoration_fill(decoration: &Decoration) -> Color {
    decoration
        .fill
        .map_or(Color::TRANSPARENT, |paint| paint.color(false))
}

/// [`rectangle_semantics`] for a box drawn from `decoration`: its fill and
/// its top-left radius, so a dump follows the skin.
#[must_use]
pub(crate) fn decorated_semantics(object_name: Option<&str>, decoration: &Decoration) -> Semantics {
    let mut semantics = rectangle_semantics(object_name, decoration_fill(decoration));
    semantics.state.radius = Some(f64::from(decoration.radius.top_left));
    semantics
}

/// Content with a style function's [`Decoration`] painted under it,
/// through [`paint_decoration`] (fill, border, radii, shadow and edges): the
/// frame and badge sites that compose a container. Layout, events,
/// semantics, the mouse cursor and overlays (popups, menus, tooltips) are
/// the content's, forwarded as iced's `container` forwards them.
pub(crate) struct Decorated<'a, Message> {
    content: Element<'a, Message>,
    decoration: Decoration,
}

impl<'a, Message> Decorated<'a, Message> {
    pub(crate) fn new(content: impl Into<Element<'a, Message>>, decoration: Decoration) -> Self {
        Self {
            content: content.into(),
            decoration,
        }
    }
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for Decorated<'_, Message> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        match tree.children.first_mut() {
            Some(child) => self.content.as_widget_mut().layout(child, renderer, limits),
            None => layout::Node::new(Size::ZERO),
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if let Some(child) = tree.children.first_mut() {
            self.content.as_widget_mut().update(
                child, event, layout, cursor, renderer, clipboard, shell, viewport,
            );
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        paint(renderer, layout.bounds(), &self.decoration);
        if let Some(child) = tree.children.first() {
            self.content
                .as_widget()
                .draw(child, renderer, theme, style, layout, cursor, viewport);
        }
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        if let Some(child) = tree.children.first_mut() {
            self.content
                .as_widget_mut()
                .operate(child, layout, renderer, operation);
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        tree.children
            .first()
            .map_or(mouse::Interaction::None, |child| {
                self.content
                    .as_widget()
                    .mouse_interaction(child, layout, cursor, viewport, renderer)
            })
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        let child = tree.children.first_mut()?;
        self.content
            .as_widget_mut()
            .overlay(child, layout, renderer, viewport, translation)
    }
}

impl<'a, Message: 'a> From<Decorated<'a, Message>> for Element<'a, Message> {
    fn from(decorated: Decorated<'a, Message>) -> Self {
        Element::new(decorated)
    }
}

/// A `QQuickRectangle` node for the semantic tree, with its fill colour and
/// float `radius`.
#[must_use]
pub fn rectangle_semantics(object_name: Option<&str>, color: Color) -> Semantics {
    let mut semantics = Semantics::new("QQuickRectangle", Role::Generic);
    semantics.object_name = object_name.map(str::to_owned);
    semantics.state.color = Some(SemanticColor::from_iced(color));
    semantics.state.radius = Some(0.0);
    semantics
}

/// A plain `QQuickItem` node.
#[must_use]
pub fn item_semantics(object_name: Option<&str>) -> Semantics {
    let mut semantics = Semantics::new("QQuickItem", Role::Group);
    semantics.object_name = object_name.map(str::to_owned);
    semantics
}

/// The skin's product family (resolved: the fallback when the renderer
/// lacks it), regular or bold, for text drawn at a
/// pixel size the design-system roles do not name.
#[must_use]
pub fn product_font(typography: &Typography, bold: bool) -> Font {
    resolve_font(
        typography,
        if bold {
            iced::font::Weight::Bold
        } else {
            iced::font::Weight::Normal
        },
    )
}

/// How a [`Label`] lays its text out in its box.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LabelAlign {
    #[default]
    Left,
    Center,
    Right,
}

/// An `OmText` the 02a [`crate::text::OmText`] cannot express yet: a fixed
/// box with `horizontalAlignment`, `wrapMode: Text.WordWrap` with a
/// `maximumLineCount`, or a pixel size outside the role scale.
///
/// It reports the same `OmText` semantic node (`text`, `color`, `font`), so
/// the layout dump pairs up. Once
/// `OmText` gains alignment, wrapping and an explicit pixel size, these call
/// sites can switch to it.
#[derive(Debug)]
pub struct Label<'a> {
    content: String,
    /// The skin's resolved product font (normal weight) and the family the
    /// semantics report (the requested one).
    font: Font,
    family: &'static str,
    pixels: f32,
    leading: f32,
    color: Color,
    bold: bool,
    align: LabelAlign,
    wrap: bool,
    max_lines: Option<u16>,
    width: Length,
    object_name: Option<&'a str>,
}

impl<'a> Label<'a> {
    /// `content` at `pixels` in `color`, in the skin's product family with
    /// its default leading.
    #[must_use]
    pub fn new(
        content: impl Into<String>,
        pixels: u32,
        color: Color,
        typography: &Typography,
    ) -> Self {
        Self {
            content: content.into(),
            font: resolve_font(typography, iced::font::Weight::Normal),
            family: typography.family,
            pixels: f32::from(u16::try_from(pixels).unwrap_or(u16::MAX)),
            leading: typography.leading,
            color,
            bold: false,
            align: LabelAlign::Left,
            wrap: false,
            max_lines: None,
            width: Length::Shrink,
            object_name: None,
        }
    }

    #[must_use]
    pub fn bold(mut self) -> Self {
        self.bold = true;
        self
    }

    #[must_use]
    pub fn leading(mut self, leading: f32) -> Self {
        self.leading = leading;
        self
    }

    #[must_use]
    pub fn align(mut self, align: LabelAlign) -> Self {
        self.align = align;
        self
    }

    /// `wrapMode: Text.WordWrap`, optionally capped at `maximumLineCount`.
    #[must_use]
    pub fn wrap(mut self, max_lines: Option<u16>) -> Self {
        self.wrap = true;
        self.max_lines = max_lines;
        self
    }

    #[must_use]
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    #[must_use]
    pub fn object_name(mut self, object_name: &'a str) -> Self {
        self.object_name = Some(object_name);
        self
    }

    /// The fixed line box, `leading × pixel size`.
    #[must_use]
    pub fn line_height(&self) -> f32 {
        self.leading * self.pixels
    }

    pub fn into_element<Message: 'a>(self) -> Element<'a, Message> {
        let line = self.line_height();
        let mut semantics = Semantics::new("OmText", Role::Text);
        semantics.object_name = self.object_name.map(str::to_owned);
        // clone: the semantic node keeps a copy; the text widget owns the original.
        semantics.state.text = Some(self.content.clone());
        // clone: the accessible name is a second owned copy of the text.
        semantics.name = Some(self.content.clone());
        semantics.state.color = Some(SemanticColor::from_iced(self.color));
        let pixel_size = to_i32_pixels(self.pixels);
        semantics.state.font = Some(FontInfo::pixel_sized(
            self.family,
            pixel_size,
            if self.bold { 700 } else { 400 },
        ));
        let align = match self.align {
            LabelAlign::Left => iced::alignment::Horizontal::Left,
            LabelAlign::Center => iced::alignment::Horizontal::Center,
            LabelAlign::Right => iced::alignment::Horizontal::Right,
        };
        let body = text(self.content)
            .size(Pixels(self.pixels))
            .line_height(LineHeight::Absolute(Pixels(line)))
            .font(if self.bold {
                Font {
                    weight: iced::font::Weight::Bold,
                    ..self.font
                }
            } else {
                self.font
            })
            .color(self.color)
            .shaping(Shaping::Advanced)
            .wrapping(if self.wrap {
                Wrapping::Word
            } else {
                Wrapping::None
            })
            .align_x(align)
            .align_y(alignment::Vertical::Top)
            .width(self.width);
        let content: Element<'a, Message> = match self.max_lines {
            Some(lines) => container(body)
                .max_height(line * f32::from(lines))
                .clip(true)
                .into(),
            None => body.into(),
        };
        SemanticWidget::new(semantics, content).into()
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "pixel sizes are small positive integers"
)]
fn to_i32_pixels(pixels: f32) -> i32 {
    pixels.round() as i32
}

/// A rectangle's local x/y fraction for a pointer position: `x / width`.
#[must_use]
pub fn fraction_in(bounds: Rectangle, x: f32, y: f32) -> (f64, f64) {
    let width = f64::from(bounds.width.max(f32::EPSILON));
    let height = f64::from(bounds.height.max(f32::EPSILON));
    (
        f64::from(x - bounds.x) / width,
        f64::from(y - bounds.y) / height,
    )
}

#[cfg(test)]
mod tests;
