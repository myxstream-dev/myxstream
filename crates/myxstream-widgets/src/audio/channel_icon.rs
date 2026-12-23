//! `XChannelIcon` and the Audio Desk icon library.
//!
//! A solid, unrounded square in the channel's colour holding either the
//! channel's letter (letter mode, `icon: "letter"`) or the bundled SVG,
//! centred and drawn in whichever of `bgDeeper` / `textHeading` contrasts
//! more with the fill. An id outside the set draws the set default.
//! Clicking an interactive icon asks for the icon library.

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::svg::{Renderer as _, Svg};
use iced::advanced::text::{self, Renderer as _};
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, mouse};
use iced::alignment;
use iced::widget::text::{LineHeight, Shaping, Wrapping};
use iced::{Color, Element, Event, Length, Pixels, Point, Rectangle, Size};
use myxstream_core::skin::{Color as SkinColor, IconRef, IconSet};

use super::style::{ChannelIconState, ChannelIconStyle};
use super::support::{decorated_semantics, paint, product_font, round_ties_up_f32};
use crate::focus::FocusId;
use crate::icons::IconProvider;
use crate::semantics::{FontInfo, Role, SemanticColor, Semantics};
use crate::theme::{Roles, Skin};

/// One entry of a closed icon set.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IconEntry {
    pub id: &'static str,
    pub label: &'static str,
    /// The channel icon's README default role (IA13); device icons have
    /// none.
    pub role: Option<&'static str>,
}

const fn entry(id: &'static str, label: &'static str, role: Option<&'static str>) -> IconEntry {
    IconEntry { id, label, role }
}

/// The channel icons, in manifest order.
pub const CHANNEL_ICONS: [IconEntry; 12] = [
    entry("music", "Music", Some("green")),
    entry("voice", "Voice", Some("blue")),
    entry("chat", "Chat", Some("magenta")),
    entry("game", "Game", Some("red")),
    entry("system", "System", Some("yellow")),
    entry("browser", "Browser", Some("cyan")),
    entry("media", "Media", Some("orange")),
    entry("call", "Call", Some("blue")),
    entry("stream", "Stream", Some("magenta")),
    entry("sfx", "Sound effects", Some("orange")),
    entry("alerts", "Alerts", Some("yellow")),
    entry("general", "General", Some("fg-muted")),
];

/// The device icons, in manifest order.
pub const DEVICE_ICONS: [IconEntry; 14] = [
    entry("speaker", "Speaker", None),
    entry("speakers-stereo", "Stereo speakers", None),
    entry("headphones", "Headphones", None),
    entry("headset", "Headset", None),
    entry("microphone", "Microphone", None),
    entry("earbuds", "Earbuds", None),
    entry("interface", "Audio interface", None),
    entry("display", "Display audio", None),
    entry("bluetooth", "Bluetooth", None),
    entry("webcam", "Webcam mic", None),
    entry("phone", "Phone", None),
    entry("line", "Line in", None),
    entry("capture", "Capture card", None),
    entry("virtual", "Virtual device", None),
];

/// The default icon of each set.
pub const DEFAULT_CHANNEL_ICON: &str = "general";
pub const DEFAULT_DEVICE_ICON: &str = "speaker";
/// Letter mode's reserved icon value and label.
pub const LETTER_ICON: &str = "letter";
pub const LETTER_LABEL: &str = "Letter";

/// The input header's square: the 22 px title row's layout (`size: 22`).
pub const HEADER_ICON_SIZE: f32 = 22.0;

#[must_use]
pub fn is_letter(id: &str) -> bool {
    id == LETTER_ICON
}

/// Anything but the device set is the channel set.
#[must_use]
pub const fn is_device(set: IconSet) -> bool {
    matches!(set, IconSet::Device)
}

#[must_use]
pub fn icons_for(set: IconSet) -> &'static [IconEntry] {
    if is_device(set) {
        &DEVICE_ICONS
    } else {
        &CHANNEL_ICONS
    }
}

fn entry_of(set: IconSet, id: &str) -> Option<&'static IconEntry> {
    icons_for(set).iter().find(|entry| entry.id == id)
}

/// The id when it belongs to the set, else the set default.
#[must_use]
pub fn valid_icon(set: IconSet, id: &str) -> &'static str {
    match entry_of(set, id) {
        Some(entry) => entry.id,
        None if is_device(set) => DEFAULT_DEVICE_ICON,
        None => DEFAULT_CHANNEL_ICON,
    }
}

/// The label of an icon id in its set.
#[must_use]
pub fn label_for(set: IconSet, id: &str) -> &'static str {
    if is_letter(id) {
        return LETTER_LABEL;
    }
    entry_of(set, valid_icon(set, id)).map_or(LETTER_LABEL, |entry| entry.label)
}

/// The grid index a channel's current icon resolves to (Q11, CS11).
#[must_use]
pub fn grid_index(set: IconSet, id: &str, icons: &[&IconEntry]) -> usize {
    if is_letter(id) {
        return 0;
    }
    let shown = valid_icon(set, id);
    icons
        .iter()
        .position(|entry| entry.id == shown)
        .unwrap_or(0)
}

fn linear(unit: f32) -> f64 {
    let value = f64::from(unit.clamp(0.0, 1.0));
    if value <= 0.040_45 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// WCAG 2 relative luminance.
#[must_use]
pub fn luminance(color: Color) -> f64 {
    0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
}

/// WCAG 2 contrast ratio of two colours.
#[must_use]
pub fn contrast_ratio(first: Color, second: Color) -> f64 {
    let (a, b) = (luminance(first), luminance(second));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// The ink choice: `true` picks `bright` (it
/// contrasts strictly more); a tie keeps `deep`, the README's ink.
#[must_use]
pub fn ink_is_bright(fill: Color, deep: Color, bright: Color) -> bool {
    contrast_ratio(fill, bright) > contrast_ratio(fill, deep)
}

/// What a channel icon shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelIconSpec<'a> {
    /// `Channel` for an input, `Device` for an output.
    pub set: IconSet,
    /// The stored icon value: an id, `"letter"`, or empty.
    pub icon: &'a str,
    /// The fill: a design-role name resolved like `OmTheme.role`.
    pub role: &'a str,
    /// The letter for letter mode.
    pub letter: &'a str,
}

/// The square's fill: `OmTheme.role(role)`, else `textBody`.
#[must_use]
pub fn fill_for(roles: &Roles, role: &str) -> Color {
    super::support::role_color(roles, role).unwrap_or(roles.text_body)
}

/// One channel or output icon.
#[derive(Debug)]
pub struct XChannelIcon<'a> {
    letter_mode: bool,
    letter: &'a str,
    label: &'static str,
    /// The skin's look (square, glyph and letter size rules) when inert
    /// and when interactive, resolved at construction: `interactive` is
    /// set after `new`.
    styles: [ChannelIconStyle; 2],
    ink: Color,
    source: String,
    handle: Option<iced::widget::svg::Handle>,
    size: f32,
    interactive: bool,
    object_name: Option<String>,
    focus: Option<FocusId>,
    /// The letter's resolved bold product font and the family its node
    /// reports.
    letter_font: iced::Font,
    family: &'static str,
}

impl<'a> XChannelIcon<'a> {
    /// A 22 px interactive icon (the matrix header square).
    #[must_use]
    pub fn new(spec: ChannelIconSpec<'a>, skin: &Skin, icons: &dyn IconProvider) -> Self {
        Self::sized(spec, HEADER_ICON_SIZE, skin, icons)
    }

    /// An icon `size` px square (`size: 32` in the picker grid).
    #[must_use]
    pub fn sized(
        spec: ChannelIconSpec<'a>,
        size: f32,
        skin: &Skin,
        icons: &dyn IconProvider,
    ) -> Self {
        let tokens = skin.tokens();
        let roles = skin.roles();
        let fill = fill_for(roles, spec.role);
        let styles = [false, true].map(|interactive| {
            skin.style()
                .channel_icon(skin, ChannelIconState { fill, interactive })
        });
        let bright = ink_is_bright(fill, roles.bg_deeper, roles.text_heading);
        let (ink, tint) = if bright {
            (roles.text_heading, tokens.design.text_heading)
        } else {
            (roles.bg_deeper, tokens.design.background_deeper)
        };
        let letter_mode = is_letter(spec.icon);
        let id = valid_icon(spec.set, spec.icon);
        let set = if is_device(spec.set) {
            IconSet::Device
        } else {
            IconSet::Channel
        };
        // `image://myxicon/<set>/<id>/<rrggbb>`; empty in letter mode.
        let source = if letter_mode {
            String::new()
        } else {
            format!(
                "image://myxicon/{}/{id}/{}",
                if is_device(set) { "device" } else { "channel" },
                hex(tint)
            )
        };
        let handle = (!letter_mode).then(|| {
            icons.svg(&IconRef {
                set,
                id: id.to_owned(),
                tint,
            })
        });
        Self {
            letter_font: product_font(&tokens.typography, true),
            family: tokens.typography.family,
            letter_mode,
            letter: spec.letter,
            label: label_for(set, spec.icon),
            styles,
            ink,
            source,
            handle,
            size,
            interactive: true,
            object_name: None,
            focus: None,
        }
    }

    /// The icon's focus id, so assistive technology can press it.
    /// Only an interactive icon carries it; it is an AT anchor, not a Tab stop (`actions.focus` stays false).
    #[must_use]
    pub fn focus_id(mut self, id: FocusId) -> Self {
        self.focus = Some(id);
        self
    }

    /// `interactive: false` inside the icon library and inspector meta.
    #[must_use]
    pub fn interactive(mut self, interactive: bool) -> Self {
        self.interactive = interactive;
        self
    }

    #[must_use]
    pub fn object_name(mut self, object_name: impl Into<String>) -> Self {
        self.object_name = Some(object_name.into());
        self
    }

    #[must_use]
    pub fn into_element(self) -> Element<'a, IconActivated> {
        Element::new(self)
    }

    /// The look for the current `interactive` state.
    fn look(&self) -> &ChannelIconStyle {
        let [inert, interactive] = &self.styles;
        if self.interactive { interactive } else { inert }
    }

    /// `max(8, round(size * 0.72))`, with the skin's scale and minimum.
    fn glyph_size(&self) -> f32 {
        let look = self.look();
        round_ties_up_f32(self.size * look.glyph_scale).max(look.minimum)
    }

    /// `max(8, round(size * 0.6))`, with the skin's scale and minimum.
    fn letter_pixels(&self) -> f32 {
        let look = self.look();
        round_ties_up_f32(self.size * look.letter_scale).max(look.minimum)
    }

    fn letter_box(&self, bounds: Rectangle) -> Rectangle {
        // OmText's fixed 1.5 line box around a monospace run, centred.
        let pixels = self.letter_pixels();
        let width = 0.6 * pixels * super::support::count_f32(self.letter.chars().count());
        let height = 1.5 * pixels;
        Rectangle {
            x: bounds.center_x() - width / 2.0,
            y: bounds.center_y() - height / 2.0,
            width,
            height,
        }
    }

    fn glyph_box(&self, bounds: Rectangle) -> Rectangle {
        let side = self.glyph_size();
        Rectangle {
            x: bounds.center_x() - side / 2.0,
            y: bounds.center_y() - side / 2.0,
            width: side,
            height: side,
        }
    }
}

fn hex(color: SkinColor) -> String {
    format!("{:02x}{:02x}{:02x}", color.red, color.green, color.blue)
}

/// The icon's one gesture.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IconActivated;

#[derive(Debug, Default)]
struct State {
    pressed: bool,
}

impl Widget<IconActivated, iced::Theme, iced::Renderer> for XChannelIcon<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(self.size), Length::Fixed(self.size))
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::atomic(limits, self.size, self.size)
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, IconActivated>,
        _viewport: &Rectangle,
    ) {
        if !self.interactive {
            return;
        }
        let state = tree.state.downcast_mut::<State>();
        let over = cursor.is_over(layout.bounds());
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) if over => {
                state.pressed = true;
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if state.pressed => {
                state.pressed = false;
                // A release over the icon is a click.
                if over {
                    shell.publish(IconActivated);
                }
                shell.capture_event();
            }
            _ => {}
        }
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        paint(renderer, bounds, &self.look().square);
        if self.letter_mode {
            let pixels = self.letter_pixels();
            renderer.fill_text(
                text::Text {
                    content: self.letter.to_owned(),
                    bounds: bounds.size(),
                    size: Pixels(pixels),
                    line_height: LineHeight::Absolute(Pixels(1.5 * pixels)),
                    font: self.letter_font,
                    align_x: text::Alignment::Center,
                    align_y: alignment::Vertical::Center,
                    shaping: Shaping::Advanced,
                    wrapping: Wrapping::None,
                },
                Point::new(bounds.center_x(), bounds.center_y()),
                self.ink,
                *viewport,
            );
        } else if let Some(handle) = &self.handle {
            // clone: an svg handle is a cheap shared reference to its bytes.
            renderer.draw_svg(Svg::new(handle.clone()), self.glyph_box(bounds), bounds);
        }
    }

    fn operate(
        &mut self,
        _tree: &mut Tree,
        layout: Layout<'_>,
        _renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let bounds = layout.bounds();
        let mut semantics = Semantics::new(
            "XChannelIcon",
            if self.interactive {
                Role::Button
            } else {
                Role::Image
            },
        );
        semantics.object_name.clone_from(&self.object_name);
        semantics.state.label = Some(self.label.to_owned());
        // The accessible name.
        semantics.name = Some(if self.letter_mode {
            format!("{} {}", self.label, self.letter)
        } else {
            self.label.to_owned()
        });
        semantics.actions.press = self.interactive;
        if self.interactive {
            semantics.focus.clone_from(&self.focus);
        }
        // An AT anchor, not a Tab stop.
        semantics.actions.focus = false;
        operation.custom(None, bounds, &mut semantics);
        let letter_box = self.letter_box(bounds);
        let glyph_box = self.glyph_box(bounds);
        let letter_pixels = self.letter_pixels();
        operation.traverse(&mut |operation| {
            let mut square = decorated_semantics(Some("channelIconSquare"), &self.look().square);
            operation.custom(None, bounds, &mut square);
            if self.letter_mode {
                let mut letter = Semantics::new("OmText", Role::Text);
                letter.object_name = Some("channelIconLetter".to_owned());
                letter.state.text = Some(self.letter.to_owned());
                letter.state.color = Some(SemanticColor::from_iced(self.ink));
                letter.state.font = Some(FontInfo::pixel_sized(
                    self.family,
                    pixel_i32(letter_pixels),
                    700,
                ));
                operation.custom(None, letter_box, &mut letter);
            } else {
                let mut glyph = Semantics::new("QQuickImage", Role::Image);
                glyph.object_name = Some("channelIconGlyph".to_owned());
                // clone: the semantic node owns its copy of the provider URL.
                glyph.state.source = Some(self.source.clone());
                operation.custom(None, glyph_box, &mut glyph);
            }
        });
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "pixel sizes are small positive integers"
)]
fn pixel_i32(pixels: f32) -> i32 {
    pixels.round() as i32
}

impl<'a> From<XChannelIcon<'a>> for Element<'a, IconActivated> {
    fn from(icon: XChannelIcon<'a>) -> Self {
        Element::new(icon)
    }
}

#[cfg(test)]
mod tests;
