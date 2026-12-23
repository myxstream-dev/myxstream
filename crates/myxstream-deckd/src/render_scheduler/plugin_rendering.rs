//! Plugin rendering responsibilities.

use myxstream_actions::presentation::LegacyFaceField;
use myxstream_core::values::FaceBackground;
use myxstream_deck_model::codec::deck_state::State;
use myxstream_render::SlotBackground;

use super::composition_rendering::{provider_default_title, uses_provider_default_image};

use super::{
    BTreeMap, BarItem, BarKind, BuiltinLayout, ClockCadence, ComposedSlot, DeckError, Duration,
    ExternalText, JsonBudget, JsonLimits, KeyPalette, Layout, LayoutColor, LayoutContent,
    LayoutFill, LayoutItem, LayoutRect, NumberPolicy, Path, PixmapItem, PixmapResolver,
    PluginFeedback, PluginPresentation, Raster, RenderFailure, Renderer, Rgba, Settings,
    SlotImageResolver, TextAlignment, TextItem, TextOverflow, Timestamp, Trigger,
    TriggerDescriptions, UnsafeIntegerPolicy, parse_preserving_charged, wall_redraw_delay_at,
};

pub(super) fn plugin_triggers(values: &BTreeMap<Trigger, String>) -> TriggerDescriptions {
    let value = |trigger| {
        values
            .get(&trigger)
            .filter(|value| !value.is_empty())
            .and_then(|value| ExternalText::new(value).ok())
    };
    TriggerDescriptions {
        rotate: value(Trigger::Rotate),
        push: value(Trigger::Push),
        touch: value(Trigger::Touch),
        long_touch: value(Trigger::LongTouch),
    }
}

#[derive(Debug)]
pub(super) struct PluginPixmaps<'a> {
    pub(super) images: &'a dyn SlotImageResolver,
    pub(super) package_root: &'a Path,
    pub(super) pictures: &'a BTreeMap<String, std::sync::Arc<crate::device_runtime::PluginPicture>>,
    pub(super) icon: Option<&'a Raster>,
}

impl PixmapResolver for PluginPixmaps<'_> {
    fn resolve(&self, value: &str, size: (u32, u32)) -> Option<Raster> {
        if value == OVERRIDE_ICON {
            return self.icon.map(Raster::to_owned);
        }
        if let Some(key) = value.strip_prefix(crate::device_runtime::RUNTIME_PIXMAP_PREFIX) {
            return self
                .pictures
                .get(key)
                .map(|picture| picture.raster().clone()); // clone: layout composition owns its raster.
        }
        self.images
            .resolve_plugin(value, self.package_root, size)
            // clone: PixmapResolver must return an owned raster from the shared cache value.
            .map(|raster| raster.as_ref().clone())
    }
}

const OVERRIDE_ICON: &str = "\0icon-override";

#[derive(Clone, Copy)]
pub(super) struct PluginStrip<'a> {
    pub(super) feedback: &'a PluginFeedback,
    pub(super) state: &'a State,
    pub(super) background: FaceBackground,
    pub(super) presentation: Option<&'a PluginPresentation>,
}

/// One plugin layout face; with `wall` it yields its canvas to that strip
/// crop.
pub(super) fn compose_plugin_feedback(
    renderer: &Renderer,
    palette: &KeyPalette,
    images: &dyn SlotImageResolver,
    size: (u32, u32),
    strip: PluginStrip<'_>,
    wall: Option<&Raster>,
) -> Result<Raster, DeckError> {
    let (width, height) = size;
    let PluginStrip {
        feedback,
        state,
        background,
        presentation,
    } = strip;
    let mut layout = plugin_layout(feedback)?;
    apply_feedback_values(&mut layout, &feedback.values);
    let icon = apply_appearance(
        &mut layout,
        &feedback.values,
        state,
        presentation,
        images,
        size,
    );
    if wall.is_none()
        && background == FaceBackground::default()
        && let Some(value) = presentation.and_then(|plugin| plugin.encoder_background.as_deref())
    {
        layout.items.insert(
            0,
            LayoutItem {
                key: String::new(),
                rect: LayoutRect::new(0, 0, 200, 100),
                z_order: 0,
                enabled: true,
                opacity: 1.0,
                background: None,
                content: LayoutContent::Pixmap(PixmapItem {
                    value: value.to_owned(),
                }),
            },
        );
    }
    let pixmaps = PluginPixmaps {
        images,
        package_root: &feedback.package_root,
        pictures: &feedback.pictures,
        icon: icon.as_deref(),
    };
    let background = LegacyFaceField::Face.background(background, false);
    let (_, background) = SlotBackground::resolve(background, palette, palette.foreground_bright);
    let ground = match (wall, background) {
        (None, SlotBackground::Plate(colour)) => Some(colour),
        (None, SlotBackground::Transparent(_)) => Some(palette.background_deep),
        _ => None,
    };
    let ground = ground
        .map(|colour| {
            Raster::filled(
                width,
                height,
                Rgba::new(colour.red, colour.green, colour.blue, 255),
            )
        })
        .transpose()
        .map_err(|_| DeckError::Render(RenderFailure::PluginLayoutComposition))?;
    match wall.or(ground.as_ref()) {
        Some(wall) => renderer.render_layout_over(width, height, &layout, &pixmaps, wall),
        None => renderer.render_layout(width, height, &layout, &pixmaps, palette, false),
    }
    .map_err(|_| DeckError::Render(RenderFailure::PluginLayoutComposition))
}

fn apply_appearance(
    layout: &mut Layout,
    feedback: &Settings,
    state: &State,
    presentation: Option<&PluginPresentation>,
    images: &dyn SlotImageResolver,
    size: (u32, u32),
) -> Option<std::sync::Arc<Raster>> {
    let plugin = presentation?;
    let manifest = plugin.shown_default();
    let authored_title = if state.text.as_str().is_empty() {
        state.title.as_str()
    } else {
        state.text.as_str()
    };
    let mut icon = None;
    for item in &mut layout.items {
        let has_live_value = feedback
            .get(&item.key)
            .is_some_and(|fields| fields.get("value").is_some());
        match (&*item.key, &mut item.content) {
            ("title", LayoutContent::Text(text)) => {
                if !state.show_title {
                    item.enabled = false;
                } else if plugin.user_title_enabled && !authored_title.is_empty() {
                    authored_title.clone_into(&mut text.value);
                } else if !has_live_value
                    && text.value.is_empty()
                    && let Some(title) = provider_default_title(state, plugin)
                {
                    title.clone_into(&mut text.value);
                }
            }
            ("icon", LayoutContent::Pixmap(pixmap)) => {
                if !state.show_image {
                    item.enabled = false;
                    continue;
                }
                let default_image = manifest.and_then(|manifest| manifest.image.as_deref());
                let authored = state.image.as_str();
                if !uses_provider_default_image(state, authored) {
                    icon = item
                        .rect
                        .target_size(size.0, size.1)
                        .and_then(|size| images.resolve_sized(authored, size));
                }
                if icon.is_some() {
                    OVERRIDE_ICON.clone_into(&mut pixmap.value);
                } else if !has_live_value
                    && pixmap.value.is_empty()
                    && let Some(default) = default_image
                {
                    if default.starts_with("asset:") {
                        icon = item
                            .rect
                            .target_size(size.0, size.1)
                            .and_then(|size| images.resolve_sized(default, size));
                        OVERRIDE_ICON.clone_into(&mut pixmap.value);
                    } else {
                        default.clone_into(&mut pixmap.value);
                    }
                }
            }
            _ => {}
        }
    }
    icon
}

pub(super) fn plugin_layout(feedback: &PluginFeedback) -> Result<Layout, DeckError> {
    if let Some(layout) = builtin_layout(&feedback.reference) {
        let mut layout = layout.layout();
        for item in &mut layout.items {
            match &mut item.content {
                LayoutContent::Text(text) => text.value.clear(),
                LayoutContent::Pixmap(pixmap) => pixmap.value.clear(),
                LayoutContent::Bar(bar) => bar.value = 0.0,
            }
        }
        return Ok(layout);
    }
    let document = feedback
        .document
        .as_deref()
        .ok_or(DeckError::Render(RenderFailure::PluginLayout))?;
    let limits = JsonLimits {
        numbers: NumberPolicy {
            unsafe_integers: UnsafeIntegerPolicy::Preserve,
        },
        ..JsonLimits::IPC
    };
    let document = parse_preserving_charged(
        document.as_bytes(),
        limits,
        &mut JsonBudget::new(usize::MAX),
    )
    .map_err(|_| DeckError::Render(RenderFailure::PluginLayout))?;
    let id = document
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or(DeckError::Render(RenderFailure::PluginLayout))?;
    let rows = document
        .get("items")
        .and_then(serde_json::Value::as_array)
        .ok_or(DeckError::Render(RenderFailure::PluginLayout))?;
    let items = rows
        .iter()
        .map(custom_layout_item)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Layout {
        id: id.to_owned(),
        items,
    })
}

pub(super) fn builtin_layout(reference: &str) -> Option<BuiltinLayout> {
    match reference {
        "$X1" => Some(BuiltinLayout::X1),
        "$A0" => Some(BuiltinLayout::A0),
        "$A1" => Some(BuiltinLayout::A1),
        "$B1" => Some(BuiltinLayout::B1),
        "$B2" => Some(BuiltinLayout::B2),
        "$C1" => Some(BuiltinLayout::C1),
        _ => None,
    }
}

pub(super) fn custom_layout_item(value: &serde_json::Value) -> Result<LayoutItem, DeckError> {
    let object = value
        .as_object()
        .ok_or(DeckError::Render(RenderFailure::PluginLayout))?;
    let key = json_string(object, "key").ok_or(DeckError::Render(RenderFailure::PluginLayout))?;
    let kind = json_string(object, "type").ok_or(DeckError::Render(RenderFailure::PluginLayout))?;
    let rectangle = object
        .get("rect")
        .and_then(serde_json::Value::as_array)
        .ok_or(DeckError::Render(RenderFailure::PluginLayout))?;
    let [x, y, width, height] = rectangle.as_slice() else {
        return Err(DeckError::Render(RenderFailure::PluginLayout));
    };
    let coordinate = |value: &serde_json::Value| {
        value
            .as_u64()
            .and_then(|value| u16::try_from(value).ok())
            .ok_or(DeckError::Render(RenderFailure::PluginLayout))
    };
    let content = match kind {
        "text" => LayoutContent::Text(TextItem {
            value: scalar_text(object.get("value")),
            size: nested_u16(object, "font", "size", 16).clamp(6, 64),
            weight: nested_u16(object, "font", "weight", 400).clamp(100, 1_000),
            alignment: text_alignment(object.get("alignment")),
            overflow: text_overflow(object.get("text-overflow")),
            color: layout_color(object.get("color"), LayoutColor::new(255, 255, 255, 255)),
        }),
        "pixmap" => LayoutContent::Pixmap(PixmapItem {
            value: scalar_text(object.get("value")),
        }),
        "bar" | "gbar" => LayoutContent::Bar(BarItem {
            kind: if kind == "gbar" {
                BarKind::GradientBar
            } else {
                BarKind::Bar
            },
            value: scalar_number(object.get("value")).unwrap_or(0.0),
            minimum: nested_number(object, "range", "min").unwrap_or(0.0),
            maximum: nested_number(object, "range", "max").unwrap_or(100.0),
            subtype: json_u16(object, "subtype", 4).min(4) as u8,
            border_width: json_u16(object, "border_w", 2).min(20),
            bar_height: json_u16(object, "bar_h", 10).clamp(1, 100),
            track: layout_fill(object.get("bar_bg_c"), LayoutColor::new(128, 128, 128, 255)),
            fill: layout_fill(
                object.get("bar_fill_c"),
                LayoutColor::new(255, 255, 255, 255),
            ),
            border: layout_color(
                object.get("bar_border_c"),
                LayoutColor::new(255, 255, 255, 255),
            ),
        }),
        _ => return Err(DeckError::Render(RenderFailure::PluginLayout)),
    };
    Ok(LayoutItem {
        key: key.to_owned(),
        rect: LayoutRect::new(
            coordinate(x)?,
            coordinate(y)?,
            coordinate(width)?,
            coordinate(height)?,
        ),
        z_order: z_order(object.get("zOrder")).unwrap_or(0),
        enabled: object
            .get("enabled")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true),
        opacity: object
            .get("opacity")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(1.0)
            .clamp(0.0, 1.0),
        background: object.get("background").and_then(parse_layout_fill),
        content,
    })
}

pub(super) fn apply_feedback_values(layout: &mut Layout, values: &Settings) {
    for item in &mut layout.items {
        let Some(fields) = values.get(&item.key).and_then(serde_json::Value::as_object) else {
            continue;
        };
        if let Some(order) = z_order(fields.get("zOrder")) {
            item.z_order = order;
        }
        if let Some(enabled) = fields.get("enabled").and_then(serde_json::Value::as_bool) {
            item.enabled = enabled;
        }
        if let Some(opacity) = fields.get("opacity").and_then(serde_json::Value::as_f64) {
            item.opacity = opacity.clamp(0.0, 1.0);
        }
        if let Some(background) = fields.get("background").and_then(parse_layout_fill) {
            item.background = Some(background);
        }
        match &mut item.content {
            LayoutContent::Text(text) => apply_text_fields(text, fields),
            LayoutContent::Pixmap(pixmap) => {
                if let Some(value) = fields.get("value").and_then(serde_json::Value::as_str) {
                    value.clone_into(&mut pixmap.value);
                }
            }
            LayoutContent::Bar(bar) => apply_bar_fields(bar, fields),
        }
    }
}

fn z_order(value: Option<&serde_json::Value>) -> Option<i16> {
    let value = value?.as_i64()?.clamp(0, 700);
    i16::try_from(value).ok()
}

pub(crate) fn valid_feedback_colour(field: &str, value: &serde_json::Value) -> bool {
    match field {
        "color" | "bar_border_c" => value.as_str().and_then(parse_layout_color).is_some(),
        "background" | "bar_bg_c" | "bar_fill_c" => parse_layout_fill(value).is_some(),
        _ => true,
    }
}

pub(super) fn apply_text_fields(
    text: &mut TextItem,
    fields: &serde_json::Map<String, serde_json::Value>,
) {
    if let Some(value) = fields.get("value") {
        text.value = scalar_text(Some(value));
    }
    if let Some(color) = fields.get("color") {
        text.color = layout_color(Some(color), text.color);
    }
    if let Some(font) = fields.get("font").and_then(serde_json::Value::as_object) {
        text.size = json_u16(font, "size", text.size).clamp(6, 64);
        text.weight = json_u16(font, "weight", text.weight).clamp(100, 1_000);
    }
    if let Some(value) = fields.get("alignment") {
        text.alignment = text_alignment(Some(value));
    }
    if let Some(value) = fields.get("text-overflow") {
        text.overflow = text_overflow(Some(value));
    }
}

pub(super) fn apply_bar_fields(
    bar: &mut BarItem,
    fields: &serde_json::Map<String, serde_json::Value>,
) {
    if let Some(value) = scalar_number(fields.get("value")) {
        bar.value = value;
    }
    if let Some(range) = fields.get("range").and_then(serde_json::Value::as_object) {
        bar.minimum = range
            .get("min")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(bar.minimum);
        bar.maximum = range
            .get("max")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(bar.maximum);
    }
    bar.subtype = json_u16(fields, "subtype", u16::from(bar.subtype)).min(4) as u8;
    bar.border_width = json_u16(fields, "border_w", bar.border_width).min(20);
    bar.bar_height = json_u16(fields, "bar_h", bar.bar_height).clamp(1, 100);
    if let Some(fill) = fields.get("bar_bg_c").and_then(parse_layout_fill) {
        bar.track = fill;
    }
    if let Some(fill) = fields.get("bar_fill_c").and_then(parse_layout_fill) {
        bar.fill = fill;
    }
    if let Some(value) = fields.get("bar_border_c") {
        bar.border = layout_color(Some(value), bar.border);
    }
}

pub(super) fn json_string<'a>(
    object: &'a serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Option<&'a str> {
    object.get(key).and_then(serde_json::Value::as_str)
}

pub(super) fn json_u16(
    object: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    fallback: u16,
) -> u16 {
    object
        .get(key)
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| u16::try_from(value).ok())
        .unwrap_or(fallback)
}

pub(super) fn nested_u16(
    object: &serde_json::Map<String, serde_json::Value>,
    member: &str,
    key: &str,
    fallback: u16,
) -> u16 {
    object
        .get(member)
        .and_then(serde_json::Value::as_object)
        .map_or(fallback, |object| json_u16(object, key, fallback))
}

pub(super) fn nested_number(
    object: &serde_json::Map<String, serde_json::Value>,
    member: &str,
    key: &str,
) -> Option<f64> {
    object
        .get(member)
        .and_then(serde_json::Value::as_object)
        .and_then(|object| object.get(key))
        .and_then(serde_json::Value::as_f64)
}

pub(super) fn scalar_text(value: Option<&serde_json::Value>) -> String {
    match value {
        // clone: the rendered scalar outlives its borrowed JSON payload.
        Some(serde_json::Value::String(value)) => value.clone(),
        Some(serde_json::Value::Number(value)) => value.to_string(),
        _ => String::new(),
    }
}

pub(super) fn scalar_number(value: Option<&serde_json::Value>) -> Option<f64> {
    match value {
        Some(serde_json::Value::Number(value)) => value.as_f64(),
        Some(serde_json::Value::String(value)) if value.len() <= 64 => value
            .parse::<f64>()
            .ok()
            .filter(|number| number.is_finite()),
        _ => None,
    }
}

pub(super) fn text_alignment(value: Option<&serde_json::Value>) -> TextAlignment {
    match value.and_then(serde_json::Value::as_str) {
        Some("left") => TextAlignment::Left,
        Some("right") => TextAlignment::Right,
        _ => TextAlignment::Center,
    }
}

pub(super) fn text_overflow(value: Option<&serde_json::Value>) -> TextOverflow {
    match value.and_then(serde_json::Value::as_str) {
        Some("ellipsis") => TextOverflow::Ellipsis,
        Some("fade") => TextOverflow::Fade,
        _ => TextOverflow::Clip,
    }
}

pub(super) fn layout_fill(value: Option<&serde_json::Value>, fallback: LayoutColor) -> LayoutFill {
    value
        .and_then(parse_layout_fill)
        .unwrap_or(LayoutFill::Solid(fallback))
}

pub(super) fn parse_layout_fill(value: &serde_json::Value) -> Option<LayoutFill> {
    let text = value.as_str()?.trim();
    if !text.contains(':') {
        return parse_layout_color(text).map(LayoutFill::Solid);
    }
    let mut stops = text
        .split(',')
        .take(33)
        .map(|part| {
            let (offset, color) = part.split_once(':')?;
            let offset = offset.trim().parse::<f64>().ok()?;
            if !offset.is_finite() {
                return None;
            }
            let offset = offset.clamp(0.0, 1.0);
            Some(myxstream_render::GradientStop {
                offset,
                color: parse_layout_color(color.trim())?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    if stops.is_empty() || stops.len() > 32 {
        return None;
    }
    stops.sort_by(|left, right| left.offset.total_cmp(&right.offset));
    Some(LayoutFill::Gradient(stops))
}

pub(super) fn layout_color(
    value: Option<&serde_json::Value>,
    fallback: LayoutColor,
) -> LayoutColor {
    value
        .and_then(serde_json::Value::as_str)
        .and_then(parse_layout_color)
        .unwrap_or(fallback)
}

pub(super) fn parse_layout_color(value: &str) -> Option<LayoutColor> {
    let text = value.trim();
    if let Some(hex) = text.strip_prefix('#') {
        let [red, green, blue] = hex_channels(hex)?;
        return Some(LayoutColor::new(red, green, blue, 255));
    }
    let channels = match text.to_ascii_lowercase().as_str() {
        "red" => (255, 0, 0, 255),
        "green" => (0, 128, 0, 255),
        "blue" => (0, 0, 255, 255),
        "white" => (255, 255, 255, 255),
        "black" => (0, 0, 0, 255),
        "gray" | "grey" => (160, 160, 164, 255),
        "darkgray" | "darkgrey" => (128, 128, 128, 255),
        "lightgray" | "lightgrey" => (192, 192, 192, 255),
        "yellow" => (255, 255, 0, 255),
        "orange" => (255, 165, 0, 255),
        "cyan" => (0, 255, 255, 255),
        "pink" => (255, 192, 203, 255),
        "magenta" => (255, 0, 255, 255),
        "transparent" => (0, 0, 0, 0),
        _ => return None,
    };
    Some(LayoutColor::new(
        channels.0, channels.1, channels.2, channels.3,
    ))
}

/// The channels of a `rgb` or `rrggbb` colour body (feedback
/// colours). Every byte must be an ASCII hex digit, so plugin text is
/// matched byte by byte and never sliced at a byte offset that could fall
/// inside a multi-byte character.
pub(super) fn hex_channels(hex: &str) -> Option<[u8; 3]> {
    let digit = |byte: u8| {
        char::from(byte)
            .to_digit(16)
            .and_then(|value| u8::try_from(value).ok())
    };
    match *hex.as_bytes() {
        [red, green, blue] => Some([digit(red)? * 17, digit(green)? * 17, digit(blue)? * 17]),
        [red_1, red_0, green_1, green_0, blue_1, blue_0] => Some([
            (digit(red_1)? << 4) | digit(red_0)?,
            (digit(green_1)? << 4) | digit(green_0)?,
            (digit(blue_1)? << 4) | digit(blue_0)?,
        ]),
        _ => None,
    }
}

pub(super) fn composed_interval(slots: &[ComposedSlot]) -> Option<Duration> {
    slots
        .iter()
        .filter_map(|slot| slot.presentation.as_ref()?.refresh_interval())
        .min()
}

pub(super) fn composed_clock_redraw_delay(
    slots: &[ComposedSlot],
    wall_now: &Timestamp,
) -> Option<Duration> {
    let period = slots
        .iter()
        .filter_map(|slot| slot.presentation.as_ref()?.clock_cadence())
        .map(|cadence| match cadence {
            ClockCadence::Minute => Duration::from_secs(60),
            ClockCadence::Second => Duration::from_secs(1),
        })
        .min()?;
    wall_redraw_delay_at(period, wall_now)
}
