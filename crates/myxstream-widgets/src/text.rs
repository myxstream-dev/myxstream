//! `OmText` and `OmSectionLabel`: the product's text metrics.
//!
//! iced 0.14 has no elide and no letter-spacing, so this widget measures with
//! the renderer's paragraph API and applies these rules:
//!
//! - a fixed line box of `leading × pixel size`;
//! - `ElideRight`/`ElideMiddle` as `QTextEngine::elidedText` computes them
//!   (verified against recorded vectors, see tests);
//! - letter spacing added after **every** glyph, the last included, which is
//!   how `OmSectionLabel` is sized (dump widths, see tests);
//! - all of it per extended grapheme cluster.
//!
//! `font` resolves the product font and generic fallbacks.
//! `tests` covers font metrics, text layout and semantics.

mod font;

#[cfg(test)]
pub(crate) use font::product_font_available;
pub(crate) use font::shaper_family;
pub use font::{resolve_family, resolve_font};

use std::borrow::Cow;
use std::cell::Cell;
use std::f32::consts::FRAC_PI_2;
use std::rc::Rc;
use std::time::Duration;

use iced::advanced::graphics::geometry::Renderer as _;
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Renderer as _};
use iced::advanced::text::{self, Paragraph as _, Renderer as _};
use iced::advanced::widget::{Tree, Widget, tree};
use iced::alignment::{self, Vertical};
use iced::font::Weight;
use iced::widget::canvas;
use iced::widget::text::{LineHeight, Shaping, Wrapping};
use iced::{Color, Element, Font, Length, Pixels, Point, Rectangle, Size, Vector};
use myxstream_core::skin::Tokens;
use unicode_segmentation::UnicodeSegmentation as _;

use crate::focus::FocusId;
use crate::om::control::{Decoration, Target, paint_decoration};
use crate::semantics::{FontInfo, Role, SemanticColor, SemanticValue, SemanticWidget, Semantics};
use crate::style::{RingStyle, RingTarget};
use crate::theme::Skin;

const ELLIPSIS: char = '…';

type RendererParagraph = <iced::Renderer as text::Renderer>::Paragraph;

#[cfg(feature = "test-support")]
thread_local! {
    static SHAPED_TEXT_MEASUREMENTS: Cell<usize> = const { Cell::new(0) };
}

/// The elide modes used by the product.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Elide {
    #[default]
    None,
    Right,
    Middle,
}

/// The wrap modes used by the product.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Wrap {
    #[default]
    None,
    /// `Text.WordWrap`: break between words only.
    Word,
    /// Break between words, falling back to glyphs when one word cannot fit.
    WordOrGlyph,
    /// `Text.WrapAnywhere` (`OmKeyValueList` values).
    Anywhere,
}

/// The horizontal alignment inside a box wider than the text.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}

/// The direction in which an [`OmText`] line reads.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TextOrientation {
    #[default]
    Horizontal,
    /// Rotate the line 90 degrees clockwise so it reads down a narrow rail.
    Clockwise,
}

/// The type roles: the skin's live type scale
/// (`Typography`) and the larger roles of the metrics bridge (`Metrics`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TextRole {
    Caption,
    BodySmall,
    #[default]
    Body,
    Subtitle,
    Title,
    Heading,
    Section,
    Hero,
    Display,
    DisplayLarge,
}

impl TextRole {
    const ALL: [Self; 10] = [
        Self::Caption,
        Self::BodySmall,
        Self::Body,
        Self::Subtitle,
        Self::Title,
        Self::Heading,
        Self::Section,
        Self::Hero,
        Self::Display,
        Self::DisplayLarge,
    ];

    /// The role's pixel size. `Caption…Heading` come from the skin's
    /// typography; `Section`, `Hero`, `Display` and `DisplayLarge` exist
    /// only in the metrics bridge. Both sources may contain live skin
    /// values.
    #[must_use]
    pub const fn pixels(self, tokens: &Tokens) -> u32 {
        let typography = &tokens.typography;
        let metrics = &tokens.metrics;
        match self {
            Self::Caption => typography.caption,
            Self::BodySmall => typography.body_small,
            Self::Body => typography.body,
            Self::Subtitle => typography.subtitle,
            Self::Title => typography.title,
            Self::Heading => typography.heading,
            Self::Section => metrics.section,
            Self::Hero => metrics.hero,
            Self::Display => metrics.display,
            Self::DisplayLarge => metrics.display_large,
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::Caption => 0,
            Self::BodySmall => 1,
            Self::Body => 2,
            Self::Subtitle => 3,
            Self::Title => 4,
            Self::Heading => 5,
            Self::Section => 6,
            Self::Hero => 7,
            Self::Display => 8,
            Self::DisplayLarge => 9,
        }
    }
}

/// Every role's pixel size under one skin, so a text can change its role
/// without holding the skin.
#[derive(Clone, Copy, Debug)]
struct RoleSizes([u32; 10]);

impl RoleSizes {
    fn of(tokens: &Tokens) -> Self {
        Self(TextRole::ALL.map(|role| role.pixels(tokens)))
    }

    fn get(self, role: TextRole) -> u32 {
        self.0.get(role.index()).copied().unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug)]
enum TextWidth {
    Length(Length),
    ShrinkInRow,
}

/// Shares a line's layout result with the full text in its tooltip.
#[derive(Clone, Debug, Default)]
pub struct TextElision(Rc<Cell<bool>>);

#[derive(Debug)]
enum ElisionLink {
    Report(TextElision),
    ShowWhenElided(TextElision),
}

/// Every line of text in the product.
#[derive(Debug)]
pub struct OmText<'a> {
    content: Cow<'a, str>,
    /// The resolved product font (its weight is set at layout) and the
    /// family the semantics report: the requested one, even when the
    /// renderer falls back.
    font: Font,
    family: &'static str,
    sizes: RoleSizes,
    pixels: u32,
    color: Color,
    leading: f32,
    tracking_em: f32,
    weight: Weight,
    uppercase: bool,
    elide: Elide,
    width: TextWidth,
    object_name: Option<String>,
    accessible_name: Option<String>,
    accessible_description: Option<String>,
    focus: Option<(FocusId, bool, Option<RingStyle>)>,
    elision: Option<ElisionLink>,
    component_type: &'static str,
    label: bool,
    wrap: Wrap,
    align: Align,
    orientation: TextOrientation,
    inherit_ink: bool,
    opacity: f32,
    semantic_opacity: Option<f32>,
    /// Byte offset of the underlined mnemonic character and the styled
    /// `text` the semantics report for it.
    mnemonic: Option<(usize, String)>,
    marquee: Option<Marquee>,
}

/// The selected/hovered tray-caption presentation.
#[derive(Clone, Copy, Debug)]
struct Marquee {
    elapsed: Option<Duration>,
    reduced: bool,
    background: Color,
    semantic_overflow: f32,
}

impl<'a> OmText<'a> {
    /// Body size (`fsBody`), body colour, leading 1.5.
    #[must_use]
    pub fn new(content: impl Into<Cow<'a, str>>, skin: &Skin) -> Self {
        let tokens = skin.tokens();
        let sizes = RoleSizes::of(tokens);
        Self {
            content: content.into(),
            font: skin.font(Weight::Normal),
            family: tokens.typography.family,
            sizes,
            pixels: sizes.get(TextRole::Body),
            color: skin.roles().text_body,
            leading: tokens.typography.leading,
            tracking_em: 0.0,
            weight: Weight::Normal,
            uppercase: false,
            elide: Elide::None,
            width: TextWidth::Length(Length::Shrink),
            object_name: None,
            accessible_name: None,
            accessible_description: None,
            focus: None,
            elision: None,
            component_type: "OmText",
            label: false,
            wrap: Wrap::None,
            align: Align::Left,
            orientation: TextOrientation::Horizontal,
            inherit_ink: false,
            opacity: 1.0,
            semantic_opacity: None,
            mnemonic: None,
            marquee: None,
        }
    }

    /// A literal `font.pixelSize` the component sets outside the type scale
    /// (`OmCheckbox`'s 14 px ✓, `OmNumberField`'s 9 px arrows, …).
    #[must_use]
    pub fn pixels(mut self, pixels: u32) -> Self {
        self.pixels = pixels;
        self
    }

    /// `wrapMode`; the line box stays `leading × pixel size` per line.
    #[must_use]
    pub fn wrap(mut self, wrap: Wrap) -> Self {
        self.wrap = wrap;
        self
    }

    /// `horizontalAlignment` inside a fixed-width box (single-line text).
    #[must_use]
    pub fn align(mut self, align: Align) -> Self {
        self.align = align;
        self
    }

    /// Rotates this text line without changing its text or accessibility
    /// semantics. The clockwise form lays out against the available height,
    /// so a narrow rail does not elide the line to its rail width.
    #[must_use]
    pub fn orientation(mut self, orientation: TextOrientation) -> Self {
        self.orientation = orientation;
        self
    }

    /// Draws with the ink its interactive parent supplies through the
    /// renderer style (a hover-dependent colour the view cannot know); the
    /// dump still reports the colour given to [`OmText::color`].
    #[must_use]
    pub fn inherit_ink(mut self) -> Self {
        self.inherit_ink = true;
        self
    }

    /// The opacity of an ancestor (it multiplies through the subtree).
    /// Only the paint changes: the semantics report each item's own opacity.
    #[must_use]
    pub fn opacity(mut self, opacity: f32) -> Self {
        self.opacity = opacity;
        self
    }

    /// Applies screen-owned transition alpha through the widget seam.
    ///
    /// This names the narrow case where a presentation supplies animation
    /// progress without taking ownership of text styling.
    #[must_use]
    pub fn transition_opacity(self, opacity: f32) -> Self {
        self.opacity(opacity)
    }

    /// Applies a screen-owned transition alpha and reports it on this item.
    ///
    /// Ordinary [`OmText::opacity`] calls model an ancestor's paint opacity,
    /// which does not change the text item's own semantic `opacity`.
    #[must_use]
    pub fn semantic_transition_opacity(mut self, opacity: f32) -> Self {
        self.opacity = opacity;
        self.semantic_opacity = Some(opacity);
        self
    }

    /// Underlines the first character matching `letter` and reports the
    /// styled text a mnemonic caption carries.
    #[must_use]
    pub fn mnemonic(mut self, letter: &str) -> Self {
        let (styled, offset) = mnemonic_label(&self.content, letter);
        self.mnemonic = offset.map(|offset| (offset, styled));
        self
    }

    /// The pixel size of a type role, under the skin given at construction.
    #[must_use]
    pub fn role(mut self, role: TextRole) -> Self {
        self.pixels = self.sizes.get(role);
        self
    }

    /// The distance from the top of this text's first line box to its
    /// baseline. Two texts of different sizes in one row share a baseline
    /// when the one with the smaller value is moved down by the difference.
    #[must_use]
    pub fn baseline(&self) -> f32 {
        baseline_offset(self.pixel_size(), self.leading)
    }

    fn pixel_size(&self) -> f32 {
        f32::from(u16::try_from(self.pixels).unwrap_or(u16::MAX))
    }

    /// Component overrides: 1.3 for buttons, tabs, badges, inputs; 1 for
    /// the number field.
    #[must_use]
    pub fn leading(mut self, leading: f32) -> Self {
        self.leading = leading;
        self
    }

    /// Letter spacing in em, added after every glyph.
    #[must_use]
    pub fn tracking(mut self, em: f32) -> Self {
        self.tracking_em = em;
        self
    }

    #[must_use]
    pub fn weight(mut self, weight: Weight) -> Self {
        self.weight = weight;
        self
    }

    /// `font.bold: true` (`QFont::Bold`, 700).
    #[must_use]
    pub fn bold(self) -> Self {
        self.weight(Weight::Bold)
    }

    #[must_use]
    pub fn elide(mut self, elide: Elide) -> Self {
        self.elide = elide;
        self
    }

    #[must_use]
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = TextWidth::Length(width.into());
        self
    }

    /// Reserve space for fixed row siblings before laying out this text,
    /// then use only the width of the shaped line within its allocation.
    #[must_use]
    pub fn shrink_in_row(mut self) -> Self {
        self.width = TextWidth::ShrinkInRow;
        self
    }

    /// A colour taken from [`Roles`]; never a literal.
    #[must_use]
    pub fn color(mut self, color: Color) -> Self {
        self.color = color;
        self
    }

    #[must_use]
    pub fn object_name(mut self, object_name: impl Into<String>) -> Self {
        self.object_name = Some(object_name.into());
        self
    }

    /// Clips a one-line caption to its column, fades its trailing edge, and
    /// when `elapsed` is present runs the 2 s rests and 30 px/s trip.
    /// Reduced motion always remains at the start.
    #[must_use]
    pub fn marquee(
        mut self,
        elapsed: Option<Duration>,
        reduced: bool,
        background: Color,
        semantic_overflow: f32,
    ) -> Self {
        self.marquee = Some(Marquee {
            elapsed,
            reduced,
            background,
            semantic_overflow,
        });
        self
    }

    /// Overrides the text node's accessible name without changing the
    /// rendered or dumped text.
    #[must_use]
    pub fn accessible_name(mut self, name: impl Into<String>) -> Self {
        self.accessible_name = Some(name.into());
        self
    }

    /// Supplies the full spoken value when the visible single line may elide.
    #[must_use]
    pub fn accessible_description(mut self, description: impl Into<String>) -> Self {
        self.accessible_description = Some(description.into());
        self
    }

    /// Makes the text a focus stop with the skin's ordinary control ring.
    #[must_use]
    pub fn focus(mut self, id: FocusId, focused: bool, show_ring: bool, skin: &Skin) -> Self {
        let ring = show_ring.then(|| skin.style().focus_ring(skin, RingTarget::Control));
        self.focus = Some((id, focused, ring));
        self
    }

    /// Reports whether layout elided this line.
    #[must_use]
    pub fn report_elision(mut self, result: TextElision) -> Self {
        self.elision = Some(ElisionLink::Report(result));
        self
    }

    /// Displays this text only when the linked line was elided.
    #[must_use]
    pub fn when_elided(mut self, result: TextElision) -> Self {
        self.elision = Some(ElisionLink::ShowWhenElided(result));
        self
    }

    fn into_element<Message: 'a>(self) -> Element<'a, Message> {
        let pixels = self.pixel_size();
        let weight = weight_number(self.weight);
        let mut semantics = Semantics::new(self.component_type, Role::Text);
        semantics.object_name = self.object_name;
        // Capitalisation and elision change the rendering, never `text`; a
        // mnemonic caption reports its StyledText markup.
        semantics.state.text = Some(match &self.mnemonic {
            Some((_, styled)) => styled.to_owned(),
            None => self.content.to_string(),
        });
        if self.label {
            semantics.state.label = Some(self.content.to_string());
        }
        semantics.state.color = Some(SemanticColor::from_iced(self.color));
        if let Some(opacity) = self.semantic_opacity {
            semantics.state.opacity = f64::from(opacity);
        }
        semantics.state.font = Some(FontInfo::pixel_sized(
            self.family,
            i32::try_from(self.pixels).unwrap_or(i32::MAX),
            weight,
        ));
        semantics.name = Some(
            self.accessible_name
                .unwrap_or_else(|| self.content.to_string()),
        );
        semantics.description = self.accessible_description;
        let ring = self.focus.and_then(|(id, focused, ring)| {
            semantics.focus = Some(id);
            semantics.actions.focus = true;
            semantics.state.active_focus = focused;
            ring
        });
        if let Some(marquee) = self.marquee {
            semantics.state.clip = true;
            let offset = if marquee.reduced {
                0.0
            } else {
                marquee.elapsed.map_or(0.0, |elapsed| {
                    f64::from(marquee_offset(elapsed, marquee.semantic_overflow))
                })
            };
            semantics.state.value = Some(SemanticValue::Number(offset));
        }
        let underline = self.mnemonic.as_ref().map(|(offset, _)| *offset);
        let rendered = if self.uppercase {
            Cow::Owned(self.content.to_uppercase())
        } else {
            self.content
        };
        let widget = TextWidget {
            content: rendered,
            font: Font {
                weight: self.weight,
                ..self.font
            },
            pixels,
            leading: self.leading,
            tracking: self.tracking_em * pixels,
            weight: self.weight,
            elide: self.elide,
            wrap: self.wrap,
            align: self.align,
            orientation: self.orientation,
            width: self.width,
            color: self.color,
            inherit_ink: self.inherit_ink,
            opacity: self.opacity,
            underline,
            marquee: self.marquee,
            elision: self.elision,
            ring,
        };
        SemanticWidget::new(semantics, Element::new(widget)).into()
    }
}

impl<'a, Message: 'a> From<OmText<'a>> for Element<'a, Message> {
    fn from(text: OmText<'a>) -> Self {
        text.into_element()
    }
}

/// An uppercase tracked section label.
///
/// 11 px body-small (`OmTheme.sectionLabel`), secondary colour,
/// `Font.AllUppercase`, 0.12 em tracking, and the demi-bold weight.
/// Its `text` and `label` report the caller's
/// string.
#[derive(Debug)]
pub struct OmSectionLabel<'a>(OmText<'a>);

impl<'a> OmSectionLabel<'a> {
    #[must_use]
    pub fn new(content: impl Into<Cow<'a, str>>, skin: &Skin) -> Self {
        let mut text = OmText::new(content, skin)
            .role(TextRole::BodySmall)
            .tracking(skin.typography().section_tracking_em)
            .weight(Weight::Semibold)
            .color(skin.roles().text_secondary);
        text.uppercase = true;
        text.label = true;
        text.component_type = "OmSectionLabel";
        Self(text)
    }

    /// The caption variant (10 px) the design system also allows.
    #[must_use]
    pub fn caption(self) -> Self {
        Self(self.0.role(TextRole::Caption))
    }

    /// The width `content` takes as one section label line: its uppercase
    /// clusters shaped in the label's face and size, each followed by the
    /// label's tracking, exactly as the label lays it out. A column of
    /// labels is as wide as its widest line.
    #[must_use]
    pub fn line_width(content: &str, skin: &Skin) -> f32 {
        let label = OmSectionLabel::new(content, skin).0;
        let pixels = label.pixel_size();
        Measure {
            pixels,
            leading: label.leading,
            tracking: label.tracking_em * pixels,
            font: Font {
                weight: label.weight,
                ..label.font
            },
        }
        .cluster_advances(&content.to_uppercase())
        .1
        .iter()
        .sum()
    }

    /// The distance from the top of the label's line box to its baseline
    /// ([`OmText::baseline`]).
    #[must_use]
    pub fn baseline(&self) -> f32 {
        self.0.baseline()
    }

    #[must_use]
    pub fn elide(self, elide: Elide) -> Self {
        Self(self.0.elide(elide))
    }

    #[must_use]
    pub fn width(self, width: impl Into<Length>) -> Self {
        Self(self.0.width(width))
    }

    #[must_use]
    pub fn object_name(self, object_name: impl Into<String>) -> Self {
        Self(self.0.object_name(object_name))
    }
}

impl<'a, Message: 'a> From<OmSectionLabel<'a>> for Element<'a, Message> {
    fn from(label: OmSectionLabel<'a>) -> Self {
        label.0.into()
    }
}

/// The inputs a layout depends on; a rebuilt view with the same inputs
/// reuses the shaped paragraphs.
#[derive(Debug)]
struct LayoutKey {
    content: String,
    font: Font,
    pixels: f32,
    leading: f32,
    tracking: f32,
    weight: Weight,
    elide: Elide,
    wrap: Wrap,
    align: Align,
    underline: Option<usize>,
    max_width: f32,
}

#[derive(Debug, Default)]
struct TextState {
    key: Option<LayoutKey>,
    rendered: String,
    /// One paragraph for untracked text; one per glyph, with its x, otherwise.
    runs: Vec<(RendererParagraph, f32)>,
    width: f32,
    height: f32,
    /// The underlined mnemonic cluster's x range, when it is still rendered.
    underline: Option<(f32, f32)>,
}

#[derive(Debug)]
struct TextWidget<'a> {
    content: Cow<'a, str>,
    /// The resolved family at this text's weight.
    font: Font,
    pixels: f32,
    leading: f32,
    tracking: f32,
    weight: Weight,
    elide: Elide,
    wrap: Wrap,
    align: Align,
    orientation: TextOrientation,
    width: TextWidth,
    color: Color,
    inherit_ink: bool,
    opacity: f32,
    underline: Option<usize>,
    marquee: Option<Marquee>,
    elision: Option<ElisionLink>,
    ring: Option<RingStyle>,
}

fn marquee_offset(elapsed: Duration, overflow: f32) -> f32 {
    if overflow <= f32::EPSILON {
        return 0.0;
    }
    let outbound = overflow / 30.0;
    let cycle = 3.0 + outbound;
    let at = elapsed.as_secs_f32();
    if at >= cycle {
        return 0.0;
    }
    if at <= 1.0 {
        0.0
    } else if at <= 1.0 + outbound {
        (at - 1.0) * 30.0
    } else {
        overflow
    }
}

/// Length of one marquee pass: the start rest, outbound movement and end
/// rest. The next frame jumps to offset zero and the caller can stop ticking.
#[must_use]
pub fn marquee_cycle_duration(overflow: f32) -> Duration {
    if overflow <= f32::EPSILON {
        Duration::ZERO
    } else {
        Duration::from_secs_f32(3.0 + overflow / 30.0)
    }
}

impl TextWidget<'_> {
    fn visible(&self) -> bool {
        match &self.elision {
            Some(ElisionLink::ShowWhenElided(result)) => result.0.get(),
            _ => true,
        }
    }

    fn line_height(&self) -> f32 {
        self.leading * self.pixels
    }

    fn matches(&self, key: &LayoutKey, max_width: f32) -> bool {
        // Exact bit equality: this is a cache key, not a tolerance check.
        key.content == *self.content
            && key.font == self.font
            && key.pixels.to_bits() == self.pixels.to_bits()
            && key.leading.to_bits() == self.leading.to_bits()
            && key.tracking.to_bits() == self.tracking.to_bits()
            && key.weight == self.weight
            && key.elide == self.elide
            && key.wrap == self.wrap
            && key.align == self.align
            && key.underline == self.underline
            && key.max_width.to_bits() == max_width.to_bits()
    }

    fn shape(&self, state: &mut TextState, max_width: f32) {
        self.shape_if_needed(state, max_width);
        if let Some(ElisionLink::Report(result)) = &self.elision {
            result.0.set(state.rendered != self.content);
        }
    }

    fn shape_if_needed(&self, state: &mut TextState, max_width: f32) {
        if state
            .key
            .as_ref()
            .is_some_and(|key| self.matches(key, max_width))
        {
            return;
        }
        let metrics = Measure {
            pixels: self.pixels,
            leading: self.leading,
            tracking: self.tracking,
            font: self.font,
        };
        let wrapping = match self.wrap {
            Wrap::None => None,
            Wrap::Word => Some(Wrapping::Word),
            Wrap::WordOrGlyph => Some(Wrapping::WordOrGlyph),
            Wrap::Anywhere => Some(Wrapping::Glyph),
        };
        state.runs.clear();
        state.underline = None;
        state.height = self.line_height();
        if let Some(wrapping) = wrapping.filter(|_| max_width.is_finite()) {
            // The fixed line box applies to every wrapped line.
            let paragraph = metrics.wrapped(&self.content, max_width, wrapping, self.align);
            let bounds = paragraph.min_bounds();
            state.width = bounds.width;
            state.height = bounds.height.max(self.line_height());
            state.runs.push((paragraph, 0.0));
            state.rendered = self.content.to_string();
        } else {
            let rendered = metrics.elide(&self.content, self.elide, max_width);
            if self.tracking == 0.0 {
                let paragraph = metrics.paragraph(&rendered);
                state.width = paragraph.min_width();
                state.runs.push((paragraph, 0.0));
            } else {
                // Per-cluster placement: exact for the monospace product family,
                // and never splits a combining mark or emoji sequence.
                let (clusters, advances) = metrics.cluster_advances(&rendered);
                let mut x = 0.0;
                for (cluster, advance) in clusters.into_iter().zip(advances) {
                    state.runs.push((metrics.paragraph(cluster), x));
                    x += advance;
                }
                state.width = x;
            }
            state.underline = self
                .underline
                .and_then(|offset| underline_range(metrics, &self.content, &rendered, offset));
            state.rendered = rendered;
        }
        state.key = Some(LayoutKey {
            content: self.content.to_string(),
            font: self.font,
            pixels: self.pixels,
            leading: self.leading,
            tracking: self.tracking,
            weight: self.weight,
            elide: self.elide,
            wrap: self.wrap,
            align: self.align,
            underline: self.underline,
            max_width,
        });
    }
}

/// The x range of the cluster at byte `offset` of `content`, if `rendered`
/// (possibly right-elided) still draws it.
fn underline_range(
    metrics: Measure,
    content: &str,
    rendered: &str,
    offset: usize,
) -> Option<(f32, f32)> {
    let (clusters, advances) = metrics.cluster_advances(content);
    let mut start = 0;
    let mut x = 0.0;
    for (cluster, advance) in clusters.iter().zip(&advances) {
        let end = start + cluster.len();
        if offset < end {
            // The cluster survives an elision only if the rendered text
            // still begins with everything up to and including it.
            let kept = content
                .get(..end)
                .is_some_and(|prefix| rendered.starts_with(prefix));
            return kept.then_some((x, x + advance - metrics.tracking));
        }
        start = end;
        x += advance;
    }
    None
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for TextWidget<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<TextState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(TextState::default())
    }

    fn size(&self) -> Size<Length> {
        if !self.visible() {
            return Size::new(Length::Shrink, Length::Shrink);
        }
        let height = if self.wrap == Wrap::None {
            Length::Fixed(self.line_height())
        } else {
            Length::Shrink
        };
        let width = match self.width {
            TextWidth::Length(width) => width,
            TextWidth::ShrinkInRow => Length::Fill,
        };
        match self.orientation {
            TextOrientation::Horizontal => Size::new(width, height),
            TextOrientation::Clockwise => Size::new(height, width),
        }
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        _renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        if !self.visible() {
            return layout::Node::new(Size::ZERO);
        }
        if matches!(self.width, TextWidth::ShrinkInRow)
            && matches!(self.orientation, TextOrientation::Horizontal)
        {
            let state = tree.state.downcast_mut::<TextState>();
            self.shape(state, limits.max().width);
            return layout::Node::new(Size::new(state.width.min(limits.max().width), state.height));
        }
        let requested = Widget::<Message, iced::Theme, iced::Renderer>::size(self);
        layout::sized(limits, requested.width, requested.height, |limits| {
            let available = match self.orientation {
                TextOrientation::Horizontal => limits.max().width,
                TextOrientation::Clockwise => limits.max().height,
            };
            let max_width = match self.width {
                TextWidth::Length(Length::Fixed(width)) => width.min(available),
                _ => available,
            };
            let state = tree.state.downcast_mut::<TextState>();
            self.shape(state, max_width);
            match self.orientation {
                TextOrientation::Horizontal => Size::new(state.width, state.height),
                TextOrientation::Clockwise => Size::new(state.height, state.width),
            }
        })
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one widget draw keeps horizontal, rotated and marquee clipping paths together"
    )]
    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: iced::mouse::Cursor,
        viewport: &Rectangle,
    ) {
        if !self.visible() {
            return;
        }
        let state = tree.state.downcast_ref::<TextState>();
        let bounds = layout.bounds();
        if let Some(ring) = &self.ring {
            paint_decoration(
                renderer,
                bounds,
                &Decoration::ring_styled(Target::Whole, ring),
                None,
                self.opacity,
            );
        }
        let ink = if self.inherit_ink {
            style.text_color
        } else {
            self.color
        };
        let ink = Color {
            a: ink.a * self.opacity,
            ..ink
        };
        // A paragraph reports its widest shaped line, so alignment must move
        // wrapped and unwrapped paragraphs alike inside the fixed box.
        let slack = (bounds.width - state.width).max(0.0);
        let shift = match self.align {
            Align::Center => (slack / 2.0).round(),
            Align::Right => slack,
            Align::Left => 0.0,
        };
        if self.orientation == TextOrientation::Clockwise {
            let mut frame = canvas::Frame::new(renderer, bounds.size());
            frame.translate(Vector::new(bounds.width, shift));
            frame.rotate(FRAC_PI_2);
            frame.fill_text(canvas::Text {
                // clone: the canvas text owns its content beyond this borrowed draw call.
                content: state.rendered.clone(),
                position: Point::ORIGIN,
                max_width: state.width,
                color: ink,
                size: Pixels(self.pixels),
                line_height: LineHeight::Absolute(Pixels(self.line_height())),
                font: self.font,
                align_x: text::Alignment::Left,
                align_y: Vertical::Top,
                shaping: Shaping::Advanced,
            });
            let geometry = frame.into_geometry();
            renderer.with_translation(Vector::new(bounds.x, bounds.y), |renderer| {
                renderer.draw_geometry(geometry);
            });
        } else if let Some(marquee) = self.marquee {
            let overflow = (state.width - bounds.width).max(0.0);
            let offset = if marquee.reduced {
                0.0
            } else {
                marquee
                    .elapsed
                    .map_or(0.0, |elapsed| marquee_offset(elapsed, overflow))
            };
            let Some(clip) = bounds.intersection(viewport) else {
                return;
            };
            renderer.with_layer(clip, |renderer| {
                for (paragraph, x) in &state.runs {
                    renderer.fill_paragraph(
                        paragraph,
                        Point::new(bounds.x + shift + x - offset, bounds.y),
                        ink,
                        clip,
                    );
                }
            });
            if overflow > f32::EPSILON {
                let fade = 12.0_f32.min(bounds.width);
                for (alpha_step, offset_step) in [
                    (1.0, 0.0),
                    (2.0, 1.0),
                    (3.0, 2.0),
                    (4.0, 3.0),
                    (5.0, 4.0),
                    (6.0, 5.0),
                ] {
                    let width = fade / 6.0;
                    let alpha = marquee.background.a * alpha_step / 6.0;
                    renderer::Renderer::fill_quad(
                        renderer,
                        renderer::Quad {
                            bounds: Rectangle {
                                x: bounds.x + bounds.width - fade + offset_step * width,
                                y: bounds.y,
                                width,
                                height: bounds.height,
                            },
                            ..renderer::Quad::default()
                        },
                        Color {
                            a: alpha,
                            ..marquee.background
                        },
                    );
                }
            }
        } else {
            for (paragraph, x) in &state.runs {
                renderer.fill_paragraph(
                    paragraph,
                    Point::new(bounds.x + shift + x, bounds.y),
                    ink,
                    *viewport,
                );
            }
        }
        if self.orientation == TextOrientation::Horizontal
            && let Some((start, end)) = state.underline
        {
            // The mnemonic underline sits just under the baseline.
            let baseline = baseline_offset(self.pixels, self.leading);
            let thickness = (self.pixels / 12.0).round().max(1.0);
            renderer::Renderer::fill_quad(
                renderer,
                renderer::Quad {
                    bounds: Rectangle {
                        x: bounds.x + shift + start,
                        y: bounds.y + baseline + thickness,
                        width: (end - start).max(0.0),
                        height: thickness,
                    },
                    ..renderer::Quad::default()
                },
                ink,
            );
        }
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        _renderer: &iced::Renderer,
        operation: &mut dyn iced::advanced::widget::Operation,
    ) {
        if self.visible() {
            let state = tree.state.downcast_ref::<TextState>();
            operation.text(None, layout.bounds(), &state.rendered);
        }
    }
}

/// The distance from the top of a line box to its baseline: the product
/// font's ascent and descent, 1.02 em and 0.30 em, centred in the line box
/// of `leading` × `pixels`, as a line is laid out.
fn baseline_offset(pixels: f32, leading: f32) -> f32 {
    (leading * pixels - 1.32 * pixels) / 2.0 + 1.02 * pixels
}

/// Font metrics for one size, weight and tracking.
#[derive(Clone, Copy, Debug)]
struct Measure {
    pixels: f32,
    leading: f32,
    tracking: f32,
    font: Font,
}

/// Shape `content` exactly as an untracked [`OmText`] line and return its
/// logical-pixel advance. Callers that allocate adjacent text segments use
/// this instead of estimating fallback-font glyph widths.
#[must_use]
pub fn shaped_text_width(content: &str, font: Font, pixels: f32) -> f32 {
    #[cfg(feature = "test-support")]
    SHAPED_TEXT_MEASUREMENTS.with(|count| count.set(count.get() + 1));
    Measure {
        pixels,
        leading: 1.0,
        tracking: 0.0,
        font,
    }
    .cluster_advances(content)
    .1
    .iter()
    .sum()
}

/// Reset the shaped-text measurement count for cache regressions.
#[cfg(feature = "test-support")]
pub fn reset_shaped_text_measurement_count() {
    SHAPED_TEXT_MEASUREMENTS.with(|count| count.set(0));
}

/// Number of shaped-text measurements since the last reset.
#[cfg(feature = "test-support")]
#[must_use]
pub fn shaped_text_measurement_count() -> usize {
    SHAPED_TEXT_MEASUREMENTS.with(Cell::get)
}

impl Measure {
    fn paragraph(self, content: &str) -> RendererParagraph {
        RendererParagraph::with_text(text::Text {
            content,
            bounds: Size::INFINITE,
            size: Pixels(self.pixels),
            line_height: LineHeight::Absolute(Pixels(self.leading * self.pixels)),
            font: self.font,
            align_x: text::Alignment::Left,
            align_y: alignment::Vertical::Top,
            shaping: Shaping::Advanced,
            wrapping: Wrapping::None,
        })
    }

    /// One paragraph wrapped to `width` (`Text.WordWrap`/`WrapAnywhere`).
    fn wrapped(
        self,
        content: &str,
        width: f32,
        wrapping: Wrapping,
        align: Align,
    ) -> RendererParagraph {
        RendererParagraph::with_text(text::Text {
            content,
            bounds: Size::new(width, f32::INFINITY),
            size: Pixels(self.pixels),
            line_height: LineHeight::Absolute(Pixels(self.leading * self.pixels)),
            font: self.font,
            align_x: match align {
                Align::Left => text::Alignment::Left,
                Align::Center => text::Alignment::Center,
                Align::Right => text::Alignment::Right,
            },
            align_y: alignment::Vertical::Top,
            shaping: Shaping::Advanced,
            wrapping,
        })
    }

    /// The content's extended grapheme clusters and their advances, each
    /// including the letter spacing added after it. Positions come from one
    /// shaped paragraph, so spaces, combining marks and emoji sequences
    /// measure in context.
    fn cluster_advances(self, content: &str) -> (Vec<&str>, Vec<f32>) {
        let clusters = clusters(content);
        let paragraph = self.paragraph(content);
        // iced indexes positions using the non-extended grapheme mode.
        // Every extended boundary is also present in that mode.
        let legacy_starts = content
            .grapheme_indices(false)
            .map(|(offset, _)| offset)
            .collect::<Vec<_>>();
        let position = |end: usize| {
            let index = legacy_starts.partition_point(|start| *start < end);
            paragraph
                .grapheme_position(0, index)
                .map_or(0.0, |point| point.x)
        };
        let mut offset = 0;
        let mut previous = 0.0;
        let advances = clusters
            .iter()
            .map(|cluster| {
                offset += cluster.len();
                let x = position(offset);
                let advance = x - previous + self.tracking;
                previous = x;
                advance
            })
            .collect();
        (clusters, advances)
    }

    /// `QTextEngine::elidedText` with this font's measurements.
    fn elide(self, content: &str, mode: Elide, max_width: f32) -> String {
        if mode == Elide::None || !max_width.is_finite() {
            return content.to_owned();
        }
        let (clusters, widths) = self.cluster_advances(content);
        let (_, ellipsis) = self.cluster_advances(ELLIPSIS.encode_utf8(&mut [0; 4]));
        elide_clusters(
            content,
            &clusters,
            &widths,
            ellipsis.iter().sum(),
            mode,
            max_width,
        )
    }
}

/// The mnemonic caption: the label with its first case-insensitive match
/// of `letter` wrapped in `<u>…</u>` and `&`, `<`, `>` escaped, plus the
/// byte offset of that character. Without a match (or a letter) the label
/// is returned unchanged and unescaped.
#[must_use]
pub fn mnemonic_label(label: &str, letter: &str) -> (String, Option<usize>) {
    let needle = letter.to_lowercase();
    if needle.is_empty() {
        return (label.to_owned(), None);
    }
    let found = label.char_indices().find(|(offset, _)| {
        label
            .get(*offset..)
            .is_some_and(|rest| rest.to_lowercase().starts_with(&needle))
    });
    let Some((offset, character)) = found else {
        return (label.to_owned(), None);
    };
    let escape = |part: &str| {
        part.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let (before, rest) = label.split_at(offset);
    let after = rest.get(character.len_utf8()..).unwrap_or_default();
    let styled = format!(
        "{}<u>{}</u>{}",
        escape(before),
        escape(character.encode_utf8(&mut [0; 4])),
        escape(after)
    );
    (styled, Some(offset))
}

/// Extended grapheme clusters (UAX #29).
fn clusters(content: &str) -> Vec<&str> {
    content.graphemes(true).collect()
}

/// `QTextEngine::elidedText`'s algorithm for `ElideRight` and `ElideMiddle`, over
/// any width source: `widths[i]` is the advance of `clusters[i]` and
/// `ellipsis` the advance of `…`. Clusters are never split.
fn elide_clusters(
    content: &str,
    clusters: &[&str],
    widths: &[f32],
    ellipsis: f32,
    mode: Elide,
    max_width: f32,
) -> String {
    // The text is returned unchanged when it fits or is at most one UTF-16
    // code unit long.
    if mode == Elide::None
        || widths.iter().sum::<f32>() <= max_width
        || content.encode_utf16().nth(1).is_none()
    {
        return content.to_owned();
    }
    let available = max_width - ellipsis;
    if available < 0.0 {
        return String::new();
    }
    let width = |index: usize| widths.get(index).copied().unwrap_or(0.0);
    let take = |range: std::ops::Range<usize>| clusters.get(range).unwrap_or_default().concat();
    let length = clusters.len();
    match mode {
        Elide::Right => {
            let (mut current, mut next) = (0.0, 0);
            let position = loop {
                let position = next;
                next += 1;
                current += width(position);
                if !(next < length && current < available) {
                    break position;
                }
            };
            format!("{}{ELLIPSIS}", take(0..position))
        }
        Elide::Middle => {
            let (mut left, mut right) = (0.0, 0.0);
            let (mut next_left, mut next_right) = (0, length);
            let (left_position, right_position) = loop {
                let positions = (next_left, next_right);
                next_left += 1;
                next_right = next_right.saturating_sub(1);
                left += width(positions.0);
                right += width(next_right);
                if !(next_left < length && next_right > 0 && left + right < available) {
                    break positions;
                }
            };
            format!(
                "{}{ELLIPSIS}{}",
                take(0..left_position),
                take(right_position..length)
            )
        }
        Elide::None => content.to_owned(),
    }
}

/// `QFont::Weight` values as `int(font.weight())` reports them.
const fn weight_number(weight: Weight) -> i32 {
    match weight {
        Weight::Thin => 100,
        Weight::ExtraLight => 200,
        Weight::Light => 300,
        Weight::Normal => 400,
        Weight::Medium => 500,
        Weight::Semibold => 600,
        Weight::Bold => 700,
        Weight::ExtraBold => 800,
        Weight::Black => 900,
    }
}

#[cfg(test)]
mod tests;
