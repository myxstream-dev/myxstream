//! Vendor-pixel deck layout.

use iced::widget::{container, row, stack};
use iced::{Alignment, Element, Length, Padding, Point, Rectangle, Size};
use myxstream_core::deck_geometry::{
    self, DeckModel, PhysicalGeometry, PhysicalPoint, PhysicalRect,
};

use super::{DeviceFaceColors, StripEvent, XTouchStrip};
use crate::semantics::{Role, SemanticWidget, Semantics};
use crate::text::{Elide, OmText, TextRole};
use crate::theme::Skin;

// `myxstream-render` `presentation::render_info_bar` lays Neo's bar out on a
// 200 × 100 grid: the page name from x 5, "N of M" ending at x 195, both from
// y 8 to 92. The workbench copy keeps those insets.
const NEO_INFO_BAR_INSET_X: f32 = 0.025;
const NEO_INFO_BAR_INSET_Y: f32 = 0.08;

fn neo_info_bar_height(native_size: deck_geometry::PhysicalSize, width: f32) -> f32 {
    width * f32::from(native_size.height) / f32::from(native_size.width.max(1))
}

/// A dial's physical circle after scaling to the requested chassis width.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DialGeometry {
    pub centre: Point,
    pub radius: f32,
}

/// One device front face, in logical pixels with its chassis origin at zero.
#[derive(Clone, Debug, PartialEq)]
pub struct DeviceGeometry {
    pub chassis: Rectangle,
    pub chassis_corner_radius: f32,
    /// The native LCD pixel coordinate space inside the device body.
    pub lcd: Option<Rectangle>,
    pub keys: Vec<Rectangle>,
    /// The Plus touch display or Neo infobar.
    pub display: Option<Rectangle>,
    /// Neo's two auxiliary sensor displays.
    pub sensor_displays: Vec<Rectangle>,
    pub dials: Vec<DialGeometry>,
}

/// Scale `model` from the one canonical registry to `target_width`.
///
/// Returns `None` for a non-finite or non-positive width. Screen-model
/// dimensions are all in native LCD pixels; the Pedal is the
/// documented screen-less schematic exception.
#[must_use]
pub fn device_geometry(model: DeckModel, target_width: f32) -> Option<DeviceGeometry> {
    if !target_width.is_finite() || target_width <= 0.0 {
        return None;
    }
    let physical = deck_geometry::geometry(model);
    let scale = target_width / f32::from(physical.chassis.width);
    let chassis = Rectangle::new(
        Point::ORIGIN,
        Size::new(target_width, f32::from(physical.chassis.height) * scale),
    );
    let lcd = physical.lcd.map(|rect| scaled_rect(rect, scale));
    let keys = key_rects(physical, scale);
    let display = physical
        .display
        .map(|rect| scaled_lcd_rect(physical, rect, scale));
    let sensor_displays = physical
        .sensor_displays
        .iter()
        .take(usize::from(physical.sensor_count))
        .map(|rect| scaled_lcd_rect(physical, *rect, scale))
        .collect();
    let dials = physical
        .dial_centres
        .iter()
        .take(usize::from(physical.dial_count))
        .map(|centre| DialGeometry {
            centre: Point::new(f32::from(centre.x) * scale, f32::from(centre.y) * scale),
            radius: f32::from(physical.dial_radius) * scale,
        })
        .collect();

    Some(DeviceGeometry {
        chassis,
        chassis_corner_radius: f32::from(physical.chassis_corner_radius) * scale,
        lcd,
        keys,
        display,
        sensor_displays,
        dials,
    })
}

/// Neo's local, non-interactive page information display. It deliberately
/// reuses the physical touch-display ground and device ink instead of
/// borrowing desktop surface colours.
#[must_use]
pub fn neo_info_bar<'a>(
    page_name: &'a str,
    page_number: usize,
    page_count: usize,
    native_size: deck_geometry::PhysicalSize,
    width: f32,
    skin: &'a Skin,
    colors: DeviceFaceColors,
) -> Element<'a, StripEvent> {
    neo_info_bar_with(
        page_name.into(),
        page_number,
        page_count,
        native_size,
        width,
        skin,
        colors,
        true,
    )
}

/// [`neo_info_bar`] without its ground (`ground: false`): the page name and
/// count laid over the Infobar slot while its live face has not arrived
/// so the slot below keeps its edge and events.
#[must_use]
#[expect(
    clippy::too_many_arguments,
    reason = "the local bar's copy, geometry, look and ground are each explicit"
)]
pub fn neo_info_bar_with<'a>(
    page_name: std::borrow::Cow<'a, str>,
    page_number: usize,
    page_count: usize,
    native_size: deck_geometry::PhysicalSize,
    width: f32,
    skin: &'a Skin,
    colors: DeviceFaceColors,
    ground: bool,
) -> Element<'a, StripEvent> {
    let height = neo_info_bar_height(native_size, width);
    let background = XTouchStrip::new(
        Vec::new(),
        u32::from(native_size.width),
        u32::from(native_size.height),
        skin,
    )
    .display_width(width)
    .display_only(true)
    .interactive(false)
    .device_colors(colors)
    .object_name("neoInfoBarGround")
    .into_element();
    let inset_x = crate::audio::support::round_ties_up_f32(width * NEO_INFO_BAR_INSET_X);
    let inset_y = height * NEO_INFO_BAR_INSET_Y;
    // The name takes what the count leaves and elides; the count keeps its
    // own width, so it is never pushed past the inset.
    let accessible = format!("{page_name}, page {page_number} of {page_count}");
    let label = OmText::new(page_name, skin)
        .role(TextRole::Body)
        .weight(iced::font::Weight::Semibold)
        .elide(Elide::Right)
        .width(Length::Fill)
        .color(colors.ink)
        .object_name("neoInfoBarPageName");
    let count = OmText::new(format!("{page_number} of {page_count}"), skin)
        .role(TextRole::Body)
        .weight(iced::font::Weight::Semibold)
        .color(colors.ink)
        .object_name("neoInfoBarPageCount");
    let content = container(
        row![label, count]
            .spacing(inset_x)
            .align_y(Alignment::Center)
            .width(Length::Fill),
    )
    .padding(
        Padding::default()
            .top(inset_y)
            .bottom(inset_y)
            .left(inset_x)
            .right(inset_x),
    )
    .width(Length::Fixed(width))
    .height(Length::Fixed(height))
    .center_y(Length::Fill);
    let mut semantics = Semantics::new("NeoInfoBar", Role::Group);
    semantics.object_name = Some("neoInfoBar".to_owned());
    semantics.name = Some(accessible);
    if ground {
        SemanticWidget::new(semantics, stack![background, content]).into()
    } else {
        SemanticWidget::new(semantics, content).into()
    }
}

fn key_rects(physical: &PhysicalGeometry, scale: f32) -> Vec<Rectangle> {
    let mut keys = Vec::with_capacity(physical.key_count());
    let first_column = physical.key_columns().first().copied().unwrap_or_default();
    let first_row = physical.key_rows().first().copied().unwrap_or_default();
    for row in physical.key_rows() {
        for column in physical.key_columns() {
            keys.push(Rectangle::new(
                Point::new(
                    f32::from(physical.key_grid_origin.x + *column - first_column) * scale,
                    f32::from(physical.key_grid_origin.y + *row - first_row) * scale,
                ),
                Size::new(
                    f32::from(physical.key_size.width) * scale,
                    f32::from(physical.key_size.height) * scale,
                ),
            ));
        }
    }
    keys
}

fn scaled_lcd_rect(physical: &PhysicalGeometry, rect: PhysicalRect, scale: f32) -> Rectangle {
    let lcd_origin = physical
        .lcd
        .map_or_else(PhysicalPoint::default, |lcd| lcd.origin);
    scaled_rect(
        PhysicalRect {
            origin: PhysicalPoint {
                x: lcd_origin.x + rect.origin.x,
                y: lcd_origin.y + rect.origin.y,
            },
            size: rect.size,
        },
        scale,
    )
}

fn scaled_rect(rect: PhysicalRect, scale: f32) -> Rectangle {
    Rectangle::new(
        Point::new(
            f32::from(rect.origin.x) * scale,
            f32::from(rect.origin.y) * scale,
        ),
        Size::new(
            f32::from(rect.size.width) * scale,
            f32::from(rect.size.height) * scale,
        ),
    )
}

#[cfg(test)]
mod tests;
