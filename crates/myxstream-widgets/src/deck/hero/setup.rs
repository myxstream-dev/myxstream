//! Setup copy, veils, cards and shared paint helpers.

use super::{
    ButtonState, Color, Element, FaceImage, Frame, Length, OmText, Path, Point, Rectangle, Role,
    SemanticWidget, Semantics, SetupStepState, Size, Skin, Space, TextRole, container,
    tessellate_rounded_rect,
};
use iced::widget::{column, row};

/// The chooser's model label, including its transition opacity, kept in the
/// widget layer so screens never apply look directly.
#[must_use]
pub fn hero_name<'a, Message: 'a>(
    name: &'a str,
    opacity: f32,
    skin: &'a Skin,
) -> Element<'a, Message> {
    OmText::new(name, skin)
        .role(TextRole::Title)
        .bold()
        .opacity(opacity)
        .object_name("controlSetupDeckName")
        .into()
}

/// A skin-coloured veil for cross-fading whole setup regions.
///
/// Keeping the alpha treatment here preserves the screen/style seam while
/// allowing the screen-owned transition clock to supply the visible amount.
#[must_use]
pub fn setup_veil<'a, Message: Clone + 'a>(
    visible: f32,
    width: Length,
    height: Length,
    skin: &'a Skin,
    block: Message,
) -> Element<'a, Message> {
    let setup = skin.style().setup(skin);
    iced::widget::mouse_area(
        container(Space::new())
            .width(width)
            .height(height)
            .style(move |_| setup.veil_container(visible)),
    )
    .on_press(block)
    .into()
}

/// A skin-coloured veil that takes no input, for fading a region that
/// stays live while it fades (the container tray's motion). `visible` is how much of the region shows through:
/// 1 draws nothing, 0 hides it in the ground colour.
#[must_use]
pub fn fade_veil<'a, Message: 'a>(
    visible: f32,
    width: Length,
    height: Length,
    skin: &'a Skin,
) -> Element<'a, Message> {
    let setup = skin.style().setup(skin);
    container(Space::new())
        .width(width)
        .height(height)
        .style(move |_| setup.veil_container(visible))
        .into()
}

/// A non-interactive veil matching the selected choice card beneath it.
///
/// It remains mounted at zero opacity so a nested scroll view keeps its
/// widget-tree identity throughout late-content fades.
#[must_use]
pub fn setup_card_veil<'a, Message: 'a>(
    visible: f32,
    width: Length,
    height: Length,
    skin: &'a Skin,
) -> Element<'a, Message> {
    let fill = skin
        .style()
        .button(
            skin,
            ButtonState {
                selected: true,
                card: true,
                block: true,
                ..ButtonState::default()
            },
        )
        .fill
        .rest;
    container(Space::new())
        .width(width)
        .height(height)
        .style(move |_| iced::widget::container::Style {
            background: Some(iced::Background::Color(Color {
                a: fill.a * (1.0 - visible.clamp(0.0, 1.0)),
                ..fill
            })),
            ..iced::widget::container::Style::default()
        })
        .into()
}

/// The chooser caption and dots with one transition-owned alpha.
#[must_use]
pub fn setup_caption<'a, Message: 'a>(
    name: &'a str,
    instruction: &'a str,
    dots: String,
    opacity: f32,
    skin: &'a Skin,
) -> Element<'a, Message> {
    column![
        hero_name(name, opacity, skin),
        setup_soft(instruction, skin).opacity(opacity),
        setup_soft(dots, skin).opacity(opacity),
    ]
    .spacing(skin.metrics().space(8.0))
    .align_x(iced::Alignment::Center)
    .into()
}

/// Places setup-transition content at a screen-owned stage rectangle.
#[must_use]
pub fn setup_positioned<'a, Message: 'a>(
    content: Element<'a, Message>,
    rect: Rectangle,
) -> Element<'a, Message> {
    container(content)
        .padding(
            iced::Padding::default()
                .top(rect.y.max(f32::default()))
                .left(rect.x.max(f32::default())),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// Accent eyebrow used by the right-hand set-up column.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SetupTone {
    #[default]
    Neutral,
    Success,
    Error,
}

#[must_use]
pub fn setup_eyebrow<'a>(
    text: impl Into<std::borrow::Cow<'a, str>>,
    tone: SetupTone,
    skin: &'a Skin,
) -> OmText<'a> {
    let color = match tone {
        SetupTone::Neutral => skin.roles().text_secondary,
        SetupTone::Success => skin.roles().green,
        SetupTone::Error => skin.roles().red,
    };
    OmText::new(text, skin)
        .role(TextRole::BodySmall)
        .weight(iced::font::Weight::Semibold)
        .tracking(skin.typography().section_tracking_em)
        .color(color)
}

/// Whether the Ready column's fixed-width primary action and an outline
/// action labelled `label` fit side by side, 8 px apart, in `width`: the
/// outline action's intrinsic width is its caption at the button's size plus
/// its horizontal padding.
#[must_use]
pub fn setup_actions_fit(primary_width: f32, label: &str, width: f32, skin: &Skin) -> bool {
    let style = skin.style().button(
        skin,
        ButtonState {
            variant: crate::om::ButtonVariant::Outline,
            enabled: true,
            ..ButtonState::default()
        },
    );
    #[expect(
        clippy::cast_precision_loss,
        reason = "button caption sizes are small integral pixel tokens"
    )]
    let caption = super::super::nodes::text_width(label, style.caption_pixels as f32);
    let intrinsic = caption + style.padding.left + style.padding.right;
    primary_width + skin.metrics().space(8.0) + intrinsic <= width
}

/// Soft, wrapping explanatory copy used by the design board.
#[must_use]
pub fn setup_soft<'a>(text: impl Into<std::borrow::Cow<'a, str>>, skin: &'a Skin) -> OmText<'a> {
    OmText::new(text, skin)
        .role(TextRole::BodySmall)
        .color(skin.roles().text_secondary)
}

/// A set-up card's reason a choice cannot go ahead, in the destructive
/// colour (an incompatible backup on Configure).
#[must_use]
pub fn setup_card_error<'a>(
    text: impl Into<std::borrow::Cow<'a, str>>,
    skin: &'a Skin,
) -> OmText<'a> {
    OmText::new(text, skin)
        .role(TextRole::BodySmall)
        .color(skin.roles().red)
}

/// Wrapping body copy with the set-up column's skinned secondary tone.
#[must_use]
pub fn setup_body<'a>(text: impl Into<std::borrow::Cow<'a, str>>, skin: &'a Skin) -> OmText<'a> {
    OmText::new(text, skin)
        .role(TextRole::Body)
        .color(skin.roles().text_secondary)
}

/// One progress row with the board's done/current/pending/error tones.
#[must_use]
pub fn setup_step<'a, Message: 'a>(
    text: impl Into<std::borrow::Cow<'a, str>>,
    state: SetupStepState,
    skin: &'a Skin,
) -> Element<'a, Message> {
    let setup = skin.style().setup(skin);
    let (mark, mark_color, label_color) = match state {
        SetupStepState::Done => ("✓", skin.roles().green, skin.roles().text_secondary),
        SetupStepState::Current => ("•", skin.roles().accent, skin.roles().text_heading),
        SetupStepState::Pending => (
            "·",
            skin.roles().text_secondary,
            skin.roles().text_secondary,
        ),
        SetupStepState::Error => ("✕", skin.roles().red, skin.roles().red),
    };
    row![
        OmText::new(mark, skin)
            .role(TextRole::Body)
            .color(mark_color)
            .width(Length::Fixed(setup.step_mark_width))
            .align(crate::text::Align::Center),
        OmText::new(text, skin)
            .role(TextRole::Body)
            .color(label_color)
            .weight(if state == SetupStepState::Current {
                iced::font::Weight::Bold
            } else {
                iced::font::Weight::Normal
            }),
    ]
    .spacing(skin.metrics().space(8.0))
    .align_y(iced::Alignment::Center)
    .height(Length::Fixed(setup.step_height))
    .into()
}

/// Red message frame used by the failed progress state.
#[must_use]
pub fn setup_error_box<'a, Message: 'a>(
    content: impl Into<Element<'a, Message>>,
    skin: &'a Skin,
) -> Element<'a, Message> {
    let setup = skin.style().setup(skin);
    let mut semantics = Semantics::new("SetupError", Role::Group);
    semantics.object_name = Some("controlSetupErrorBox".to_owned());
    SemanticWidget::new(
        semantics,
        container(content)
            .padding(setup.error_padding)
            .width(Length::Fill)
            .style(move |_| setup.error_container()),
    )
    .into()
}

pub(super) fn fade(color: Color, opacity: f32) -> Color {
    Color {
        a: color.a * opacity.clamp(0.0, 1.0),
        ..color
    }
}

pub(super) fn rounded_path(bounds: Rectangle, radius: f32, tessellated: bool) -> Path {
    if !tessellated {
        return Path::rounded_rectangle(
            bounds.position(),
            bounds.size(),
            iced::border::Radius::from(radius),
        );
    }
    let points = tessellate_rounded_rect(bounds, radius);
    Path::new(|builder| {
        let mut points = points.iter();
        if let Some(first) = points.next() {
            builder.move_to(*first);
        }
        for point in points {
            builder.line_to(*point);
        }
        builder.close();
    })
}

pub(super) fn draw_face_bands(
    frame: &mut Frame<iced::Renderer>,
    face: &FaceImage,
    target: Rectangle,
    opacity: f32,
) {
    let source_height = super::super::key::u32_f32(face.height());
    for band in face.bands() {
        let y =
            target.y + super::super::key::u32_f32(band.first_row) / source_height * target.height;
        let height = super::super::key::u32_f32(band.height) / source_height * target.height;
        frame.draw_image(
            Rectangle::new(Point::new(target.x, y), Size::new(target.width, height)),
            // clone: the canvas image owns a reference-counted upload band.
            iced::advanced::image::Image::new(band.handle.clone()).opacity(opacity),
        );
    }
}

pub(super) fn mix(a: f32, b: f32, fraction: f32) -> f32 {
    a + (b - a) * fraction
}

/// The left edges of a strip's zones after the first, rounded as the live
/// strip rounds its zone boxes (`StripGeometry::new`, `round_ties_up`).
pub(crate) fn zone_divider_xs(strip: Rectangle, zones: usize) -> Vec<f32> {
    let Ok(count) = u16::try_from(zones) else {
        return Vec::new();
    };
    if count < 2 {
        return Vec::new();
    }
    let zone_width = strip.width / f32::from(count);
    (1..count)
        .map(|index| {
            strip.x + crate::audio::support::round_ties_up_f32(f32::from(index) * zone_width)
        })
        .collect()
}

/// The landing morph's outline colour: the
/// set-up hero's edge, the slot frame, at `t = 0`,
/// `target` at `t = 1`.
pub(crate) fn landing_edge(hero_edge: Color, target: Color, t: f32) -> Color {
    mix_color(hero_edge, target, t.clamp(0.0, 1.0))
}

pub(super) fn mix_color(from: Color, to: Color, fraction: f32) -> Color {
    let mut mixed = from;
    mixed.r = mix(from.r, to.r, fraction);
    mixed.g = mix(from.g, to.g, fraction);
    mixed.b = mix(from.b, to.b, fraction);
    mixed.a = mix(from.a, to.a, fraction);
    mixed
}
