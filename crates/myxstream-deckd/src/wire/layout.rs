//! Stored layout/control ↔ reply DTO conversion.

use myxstream_deck_model::codec::deck_state as stored;
#[cfg(test)]
use myxstream_deck_model::codec::values::Name as StoredName;
use myxstream_deck_model::codec::values::{
    ActionUuid as StoredActionUuid, Fit as StoredFit, Text as StoredText,
};
use myxstream_deck_model::containers as stored_container;
use myxstream_ipc::codec::JsonPointer;
use myxstream_ipc::dto::deck::common;
use myxstream_ipc::dto::deck::layout as wire;
use myxstream_ipc::dto::deck::values::{Fit as WireFit, TouchSource as WireTouchSource};
use myxstream_ipc::error::Reason;
use myxstream_ipc::types::{BoundedVec, Controller, Int, JsonObject, Patch, StateIndex};
use serde::Deserialize as _;
use serde_json::{Map, Value};
use std::collections::BTreeSet;

use myxstream_deck_model::ids::IdAllocator;

use super::ConversionError;

fn fail(path: &'static str) -> ConversionError {
    ConversionError::at(path)
}

fn json_object(
    map: &Map<String, Value>,
    path: &'static str,
) -> Result<JsonObject, ConversionError> {
    let text = serde_json::to_string(map).map_err(|_| fail(path))?;
    JsonObject::parse(&text).map_err(|error| {
        if error.reason() == Reason::TooLong {
            ConversionError::too_large(path)
        } else {
            fail(path)
        }
    })
}

fn map_object(
    object: &JsonObject,
    path: &'static str,
) -> Result<Map<String, Value>, ConversionError> {
    serde_json::from_str(&object.to_json()).map_err(|_| fail(path))
}

fn controller(value: stored_container::Controller) -> Controller {
    match value {
        stored_container::Controller::Keypad => Controller::Keypad,
        stored_container::Controller::Encoder => Controller::Encoder,
        stored_container::Controller::Neo => Controller::Neo,
    }
}

const fn action_controller(value: Controller) -> myxstream_actions::Controller {
    match value {
        Controller::Keypad => myxstream_actions::Controller::Keypad,
        Controller::Encoder => myxstream_actions::Controller::Encoder,
        Controller::Neo => myxstream_actions::Controller::Neo,
    }
}

fn stored_controller(value: Controller) -> stored_container::Controller {
    match value {
        Controller::Keypad => stored_container::Controller::Keypad,
        Controller::Encoder => stored_container::Controller::Encoder,
        Controller::Neo => stored_container::Controller::Neo,
    }
}

fn fit(value: StoredFit) -> WireFit {
    match value {
        StoredFit::Fit => WireFit::Fit,
        StoredFit::Fill => WireFit::Fill,
        StoredFit::Stretch => WireFit::Stretch,
        StoredFit::Tile => WireFit::Tile,
        StoredFit::Center => WireFit::Center,
    }
}

fn stored_fit(value: WireFit) -> StoredFit {
    match value {
        WireFit::Fit => StoredFit::Fit,
        WireFit::Fill => StoredFit::Fill,
        WireFit::Stretch => StoredFit::Stretch,
        WireFit::Tile => StoredFit::Tile,
        WireFit::Center => StoredFit::Center,
    }
}

fn touch_source(value: stored::TouchSource) -> WireTouchSource {
    match value {
        stored::TouchSource::Grid => WireTouchSource::Grid,
        stored::TouchSource::Dither => WireTouchSource::Dither,
        stored::TouchSource::Ramp => WireTouchSource::Ramp,
        stored::TouchSource::Scanlines => WireTouchSource::Scanlines,
        stored::TouchSource::Dotmatrix => WireTouchSource::Dotmatrix,
        stored::TouchSource::Tiles => WireTouchSource::Tiles,
        stored::TouchSource::Hatch => WireTouchSource::Hatch,
        stored::TouchSource::Bricks => WireTouchSource::Bricks,
        stored::TouchSource::Stars => WireTouchSource::Stars,
        stored::TouchSource::Synthgrid => WireTouchSource::Synthgrid,
        stored::TouchSource::Follow => WireTouchSource::Follow,
    }
}

fn stored_touch_source(value: WireTouchSource) -> stored::TouchSource {
    match value {
        WireTouchSource::Grid => stored::TouchSource::Grid,
        WireTouchSource::Dither => stored::TouchSource::Dither,
        WireTouchSource::Ramp => stored::TouchSource::Ramp,
        WireTouchSource::Scanlines => stored::TouchSource::Scanlines,
        WireTouchSource::Dotmatrix => stored::TouchSource::Dotmatrix,
        WireTouchSource::Tiles => stored::TouchSource::Tiles,
        WireTouchSource::Hatch => stored::TouchSource::Hatch,
        WireTouchSource::Bricks => stored::TouchSource::Bricks,
        WireTouchSource::Stars => stored::TouchSource::Stars,
        WireTouchSource::Synthgrid => stored::TouchSource::Synthgrid,
        WireTouchSource::Follow => stored::TouchSource::Follow,
    }
}

/// Converts one request background to its canonical stored defaults.
pub(crate) fn background_from_input(value: wire::BackgroundInput) -> stored::Background {
    let parts = value.into_parts();
    let mut background = stored::Background {
        source_id: parts.source_id.map(stored_touch_source),
        asset: parts.asset,
        ..stored::Background::default()
    };
    if let Some(fit) = parts.fit {
        background.fit = stored_fit(fit);
    }
    if let Some(colour) = parts.background {
        background.background = colour;
    }
    background
}

/// Converts the unsaved preview appearance request into stored form.
pub(crate) fn appearance_from_input(value: wire::AppearanceInput) -> stored::Appearance {
    stored::Appearance {
        keys: value.keys.map(|value| {
            let mut background = stored::Background {
                asset: value.asset,
                ..stored::Background::default()
            };
            if let Some(fit) = value.fit {
                background.fit = stored_fit(fit);
            }
            if let Some(colour) = value.background {
                background.background = colour;
            }
            background
        }),
        touch_strip: value.touch_strip.map(background_from_input),
        extra: Map::new(),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ControlBuildError {
    InvalidStoredSettings,
    UnknownAction,
    StateOutOfRange,
    TooLarge,
    Invalid,
    Exhausted,
    /// The completed control cannot enter the typed reply model: the first
    /// violation, at its path relative to the control.
    Member {
        path: JsonPointer,
        reason: Reason,
    },
}

type StateDefaults<'a> = dyn Fn(
        &str,
        &str,
        myxstream_actions::Controller,
        &myxstream_actions::Settings,
    ) -> Option<Vec<stored::State>>
    + 'a;

/// Fills request defaults, allocates every missing/colliding nested id and
/// converts through the checked reply DTO before producing stored data.
pub(crate) fn control_from_input(
    value: wire::ControlInput,
    top_id: myxstream_core::values::Id,
    used: &mut BTreeSet<myxstream_core::values::Id>,
    ids: &mut IdAllocator,
    defaults: &StateDefaults<'_>,
    existing: [Option<&stored::Control>; 2],
) -> Result<stored::Control, ControlBuildError> {
    let mut value =
        serde_json::to_value(value.into_inner()).map_err(|_| ControlBuildError::Invalid)?;
    let object = value.as_object_mut().ok_or(ControlBuildError::Invalid)?;
    object.insert(
        String::from("id"),
        Value::String(top_id.as_str().to_owned()),
    );
    used.insert(top_id);
    normalise_control(object, used, ids, defaults, existing, true)?;
    let wire = typed_control(&value)?;
    let measured = wire::ControlSpec::try_from(wire.clone()) // clone: validation consumes an independent wire value or identifier.
        .map_err(|error| ControlBuildError::Member {
            path: JsonPointer::root(),
            reason: error.reason(),
        })?
        .measured_len()
        .map_err(|_| ControlBuildError::Invalid)?;
    if measured > wire::MAX_REQUEST_CONTROL_BYTES {
        return Err(ControlBuildError::TooLarge);
    }
    let mut control = control_from_wire(wire).map_err(|_| ControlBuildError::Invalid)?;
    retain_provider_defaults(&mut control, defaults);
    Ok(control)
}

// Provider-owned layers never pass through the request or reply DTO. Restore
// them after admission while preserving any explicit authored appearance.
fn retain_provider_defaults(control: &mut stored::Control, defaults: &StateDefaults<'_>) {
    let controller = action_controller(match control.controller {
        myxstream_deck_model::containers::Controller::Keypad => Controller::Keypad,
        myxstream_deck_model::containers::Controller::Encoder => Controller::Encoder,
        myxstream_deck_model::containers::Controller::Neo => Controller::Neo,
    });
    if let Some(states) = defaults(
        control.action.plugin.as_str(),
        control.action.uuid.as_str(),
        controller,
        &control.settings,
    ) {
        let mut defaults = states.into_iter();
        for (state, mut default) in control.states.iter_mut().zip(&mut defaults) {
            if state.image != default.image {
                default.extra.remove("providerDefaultImage");
            }
            state.extra.extend(default.extra);
        }
        control
            .states
            .extend(defaults.filter(|state| state.extra.contains_key("providerDefaultImage")));
    }
    for child in &mut control.children {
        retain_provider_defaults(child, defaults);
    }
    for gesture in [
        &mut control.gestures.double_press,
        &mut control.gestures.hold,
    ]
    .into_iter()
    .flatten()
    {
        if let stored::GestureKind::Action { control } = &mut gesture.kind {
            retain_provider_defaults(control, defaults);
        }
    }
    if let Some(bank) = control.dial_bank.as_mut() {
        for member in &mut bank.members {
            retain_provider_defaults(member, defaults);
        }
    }
}

/// Decodes a completed control into the typed reply model with the IPC
/// codec's path-tracking decoder, so a failure names its member
/// The control came from an admitted request frame, so its
/// encoding is within the frame limits the parser applies.
pub(crate) fn typed_control(value: &Value) -> Result<wire::Control, ControlBuildError> {
    let bytes = serde_json::to_vec(value).map_err(|_| ControlBuildError::Invalid)?;
    let parsed = myxstream_ipc::codec::parse(&bytes).map_err(|_| ControlBuildError::Invalid)?;
    myxstream_ipc::codec::decode(&parsed).map_err(|error| ControlBuildError::Member {
        path: error.path().clone(), // clone: the build error outlives the decode error.
        reason: error.reason(),
    })
}

#[expect(
    clippy::too_many_lines,
    reason = "one recursive pass fills the protocol's complete control tree"
)]
fn normalise_control(
    object: &mut Map<String, Value>,
    used: &mut BTreeSet<myxstream_core::values::Id>,
    ids: &mut IdAllocator,
    defaults: &StateDefaults<'_>,
    existing: [Option<&stored::Control>; 2],
    top: bool,
) -> Result<(), ControlBuildError> {
    if !top {
        let retained = object
            .get("id")
            .and_then(Value::as_str)
            .and_then(|text| myxstream_core::values::Id::new(text).ok())
            .filter(|id| used.insert(id.clone())); // clone: validation consumes an independent wire value or identifier.
        let id = match retained {
            Some(id) => id,
            None => ids.allocate().map_err(|_| ControlBuildError::Exhausted)?,
        };
        used.insert(id.clone()); // clone: validation consumes an independent wire value or identifier.
        object.insert(String::from("id"), Value::String(id.as_str().to_owned()));
    }
    if let Some(id) = object.get("id").and_then(Value::as_str)
        && let Ok(id) = myxstream_core::values::Id::new(id)
        && let Some(control) = existing
            .into_iter()
            .flatten()
            .find_map(|previous| crate::engine::control_in_tree(previous, &id))
        && let Some(action) = object.get("action")
        && action.get("plugin").and_then(Value::as_str) == Some(control.action.plugin.as_str())
        && action.get("uuid").and_then(Value::as_str) == Some(control.action.uuid.as_str())
    {
        if !object.contains_key("settings") {
            if control.invalid.is_some() {
                return Err(ControlBuildError::InvalidStoredSettings);
            }
            object.insert(
                String::from("settings"),
                // clone: the completed request owns the stored settings.
                Value::Object(control.settings.clone()),
            );
        }
        if !object.contains_key("resources") && !control.resources.is_empty() {
            object.insert(
                String::from("resources"),
                // clone: the completed request owns the stored resource map.
                Value::Object(control.resources.clone()),
            );
        }
    }
    object
        .entry(String::from("settings"))
        .or_insert_with(|| Value::Object(Map::new()));
    // Typed, so every wire controller (the Neo Infobar's `Neo` included)
    // reaches its provider defaults.
    let controller = object
        .get("controller")
        .and_then(|value| Controller::deserialize(value).ok())
        .map(action_controller)
        .ok_or(ControlBuildError::Invalid)?;
    if !object.contains_key("states") {
        let action = object
            .get("action")
            .and_then(Value::as_object)
            .ok_or(ControlBuildError::Invalid)?;
        let plugin = action
            .get("plugin")
            .and_then(Value::as_str)
            .ok_or(ControlBuildError::Invalid)?;
        let uuid = action
            .get("uuid")
            .and_then(Value::as_str)
            .ok_or(ControlBuildError::Invalid)?;
        let settings = object
            .get("settings")
            .and_then(Value::as_object)
            .ok_or(ControlBuildError::Invalid)?;
        let states =
            defaults(plugin, uuid, controller, settings).ok_or(ControlBuildError::UnknownAction)?;
        let states = states.iter().map(state).collect::<Result<Vec<_>, _>>()?;
        object.insert(
            String::from("states"),
            serde_json::to_value(states).map_err(|_| ControlBuildError::Invalid)?,
        );
    }
    fill_state_defaults(object)?;
    let state_count = object
        .get("states")
        .and_then(Value::as_array)
        .map(Vec::len)
        .ok_or(ControlBuildError::Invalid)?;
    let initial = object
        .get("initialState")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if usize::try_from(initial).map_or(true, |index| index >= state_count) {
        return Err(ControlBuildError::StateOutOfRange);
    }
    object
        .entry(String::from("initialState"))
        .or_insert(Value::from(0));
    object
        .entry(String::from("children"))
        .or_insert_with(|| Value::Array(Vec::new()));
    object
        .entry(String::from("gestures"))
        .or_insert_with(|| Value::Object(Map::new()));
    object
        .entry(String::from("dialBank"))
        .or_insert(Value::Null);
    object
        .entry(String::from("container"))
        .or_insert(Value::Null);
    complete_container_reply(object)?;

    if let Some(children) = object.get_mut("children").and_then(Value::as_array_mut) {
        for child in children {
            normalise_control(
                child.as_object_mut().ok_or(ControlBuildError::Invalid)?,
                used,
                ids,
                defaults,
                existing,
                false,
            )?;
        }
    }
    if let Some(gestures) = object.get_mut("gestures").and_then(Value::as_object_mut) {
        for name in ["doublePress", "hold"] {
            let Some(gesture) = gestures.get_mut(name).and_then(Value::as_object_mut) else {
                continue;
            };
            // A request's choice may omit `settings`: absent is `{}`.
            if gesture.get("kind").and_then(Value::as_str) == Some("choice") {
                gesture
                    .entry(String::from("settings"))
                    .or_insert_with(|| Value::Object(Map::new()));
            }
            if let Some(control) = gesture.get_mut("control") {
                normalise_control(
                    control.as_object_mut().ok_or(ControlBuildError::Invalid)?,
                    used,
                    ids,
                    defaults,
                    existing,
                    false,
                )?;
            }
        }
    }
    if let Some(bank) = object.get_mut("dialBank").and_then(Value::as_object_mut) {
        // A request's Dial Stack may omit `selected`: absent is 0.
        bank.entry(String::from("selected"))
            .or_insert(Value::from(0));
    }
    if let Some(members) = object
        .get_mut("dialBank")
        .and_then(Value::as_object_mut)
        .and_then(|bank| bank.get_mut("members"))
        .and_then(Value::as_array_mut)
    {
        for member in members {
            normalise_control(
                member.as_object_mut().ok_or(ControlBuildError::Invalid)?,
                used,
                ids,
                defaults,
                existing,
                false,
            )?;
        }
    }
    Ok(())
}

/// `ControlSpec.container` is patch-shaped and may omit unowned members;
/// `Control` is the complete stored/reply shape and requires explicit nulls.
/// Complete the already type-checked request before the canonical conversion.
fn complete_container_reply(object: &mut Map<String, Value>) -> Result<(), ControlBuildError> {
    let Some(container) = object.get_mut("container") else {
        return Ok(());
    };
    if container.is_null() {
        return Ok(());
    }
    let container = container
        .as_object_mut()
        .ok_or(ControlBuildError::Invalid)?;
    container.entry(String::from("list")).or_insert(Value::Null);
    container.entry(String::from("slot")).or_insert(Value::Null);
    container
        .entry(String::from("state"))
        .or_insert(Value::Null);
    let delays = container
        .entry(String::from("delays"))
        .or_insert(Value::Null);
    if let Some(delays) = delays.as_object_mut() {
        delays
            .entry(String::from("pressReleaseMs"))
            .or_insert(Value::from(100));
        delays
            .entry(String::from("afterMs"))
            .or_insert(Value::from(100));
    } else if !delays.is_null() {
        return Err(ControlBuildError::Invalid);
    }
    Ok(())
}

/// `ControlSpec.states` carries partial `StateInput` values.  Complete each
/// one before decoding the reply-shaped `Control`; otherwise any explicitly
/// supplied partial state is mistaken for an impossible stored-model value.
fn fill_state_defaults(object: &mut Map<String, Value>) -> Result<(), ControlBuildError> {
    let defaults = serde_json::to_value(state(&stored::State::default())?)
        .map_err(|_| ControlBuildError::Invalid)?;
    let defaults = defaults.as_object().ok_or(ControlBuildError::Invalid)?;
    let states = object
        .get_mut("states")
        .and_then(Value::as_array_mut)
        .ok_or(ControlBuildError::Invalid)?;
    for value in states {
        let supplied = value.as_object_mut().ok_or(ControlBuildError::Invalid)?;
        // A Deck Key glyph state with no Position starts with its title in
        // the glyph's band.
        if !supplied.contains_key("alignment")
            && supplied
                .get("image")
                .and_then(Value::as_str)
                .is_some_and(|image| image.starts_with("glyph:"))
        {
            supplied.insert(String::from("alignment"), Value::from("bottom"));
        }
        for (name, default) in defaults {
            let name = name.clone(); // clone: each completed state owns its member names.
            let default = default.clone(); // clone: each state owns an independent JSON value.
            supplied.entry(name).or_insert(default);
        }
    }
    Ok(())
}

impl From<ConversionError> for ControlBuildError {
    fn from(_error: ConversionError) -> Self {
        Self::Invalid
    }
}

fn background(value: &stored::Background) -> Result<wire::Background, ConversionError> {
    wire::Background::new(wire::BackgroundParts {
        source_id: value.source_id.map(touch_source),
        // clone: the reply background owns its optional asset reference.
        asset: value.asset.clone(),
        fit: fit(value.fit),
        background: value.background,
    })
    .map_err(|_| fail("appearance.touchStrip"))
}

fn appearance(value: &stored::Appearance) -> Result<wire::Appearance, ConversionError> {
    let keys = value.keys.as_ref().map(|background| wire::KeyBackground {
        // clone: the reply background owns its optional asset reference.
        asset: background.asset.clone(),
        fit: fit(background.fit),
        background: background.background,
    });
    Ok(wire::Appearance {
        keys,
        touch_strip: value.touch_strip.as_ref().map(background).transpose()?,
    })
}

fn state(value: &stored::State) -> Result<wire::State, ConversionError> {
    Ok(wire::State {
        title: wire::StateText::new(value.title.as_str()).map_err(|_| fail("states.title"))?,
        text: wire::StateText::new(value.text.as_str()).map_err(|_| fail("states.text"))?,
        show_title: value.show_title,
        show_image: value.show_image,
        show_readout: value.show_readout,
        colour: value.colour,
        background_colour: value.background_colour,
        font_family: match value.font_family {
            stored::FontFamily::Sans => wire::FontFamily::Sans,
            stored::FontFamily::Serif => wire::FontFamily::Serif,
            stored::FontFamily::Mono => wire::FontFamily::Mono,
        },
        font_size: wire::FontSize::new(value.font_size.get())
            .ok_or_else(|| fail("states.fontSize"))?,
        bold: value.bold,
        italic: value.italic,
        inherit_background: value.inherit_background,
        alignment: match value.alignment {
            stored::Alignment::Top => wire::Alignment::Top,
            stored::Alignment::Middle => wire::Alignment::Middle,
            stored::Alignment::Bottom => wire::Alignment::Bottom,
        },
        image: wire::StateImage::new(value.image.as_str()).map_err(|_| fail("states.image"))?,
        image_scale: wire::ImageScale::new(value.image_scale.get())
            .ok_or_else(|| fail("states.imageScale"))?,
        image_offset_x: Some(
            wire::ImageOffset::new(value.image_offset_x.get())
                .ok_or_else(|| fail("states.imageOffsetX"))?,
        ),
        image_offset_y: Some(
            wire::ImageOffset::new(value.image_offset_y.get())
                .ok_or_else(|| fail("states.imageOffsetY"))?,
        ),
    })
}

fn stored_state(value: &wire::State) -> Result<stored::State, ConversionError> {
    Ok(stored::State {
        title: stored::StateText::new(value.title.as_str()).ok_or_else(|| fail("states.title"))?,
        text: stored::StateText::new(value.text.as_str()).ok_or_else(|| fail("states.text"))?,
        show_title: value.show_title,
        show_image: value.show_image,
        show_readout: value.show_readout,
        colour: value.colour,
        background_colour: value.background_colour,
        font_family: match value.font_family {
            wire::FontFamily::Sans => stored::FontFamily::Sans,
            wire::FontFamily::Serif => stored::FontFamily::Serif,
            wire::FontFamily::Mono => stored::FontFamily::Mono,
        },
        font_size: stored::FontSize::new(value.font_size.get())
            .ok_or_else(|| fail("states.fontSize"))?,
        bold: value.bold,
        italic: value.italic,
        inherit_background: value.inherit_background,
        alignment: match value.alignment {
            wire::Alignment::Top => stored::Alignment::Top,
            wire::Alignment::Middle => stored::Alignment::Middle,
            wire::Alignment::Bottom => stored::Alignment::Bottom,
        },
        image: stored::StateImage::new(value.image.as_str()).ok_or_else(|| fail("states.image"))?,
        image_scale: stored::ImageScale::new(value.image_scale.get())
            .ok_or_else(|| fail("states.imageScale"))?,
        image_offset_x: stored::ImageOffset::new(value.image_offset_x.map_or(0, Int::get))
            .ok_or_else(|| fail("states.imageOffsetX"))?,
        image_offset_y: stored::ImageOffset::new(value.image_offset_y.map_or(0, Int::get))
            .ok_or_else(|| fail("states.imageOffsetY"))?,
        extra: Map::new(),
    })
}

/// Applies a request state patch to a stored state. Keeping this conversion
/// here preserves the single DTO boundary when authoring fills manifest
/// defaults before a control enters the catalog.
pub(crate) fn state_from_input(
    value: wire::StateInput,
    mut state: stored::State,
) -> Result<stored::State, ConversionError> {
    if let Some(value) = value.title {
        state.title = stored::StateText::new(value.as_str()).ok_or_else(|| fail("states.title"))?;
    }
    if let Some(value) = value.text {
        state.text = stored::StateText::new(value.as_str()).ok_or_else(|| fail("states.text"))?;
    }
    if let Some(value) = value.show_title {
        state.show_title = value;
    }
    if let Some(value) = value.show_image {
        state.show_image = value;
    }
    if let Some(value) = value.show_readout {
        state.show_readout = value;
    }
    if let Some(value) = value.colour {
        state.colour = value;
    }
    if let Some(value) = value.background_colour {
        state.background_colour = value;
    }
    if let Some(value) = value.font_family {
        state.font_family = match value {
            wire::FontFamily::Sans => stored::FontFamily::Sans,
            wire::FontFamily::Serif => stored::FontFamily::Serif,
            wire::FontFamily::Mono => stored::FontFamily::Mono,
        };
    }
    if let Some(value) = value.font_size {
        state.font_size =
            stored::FontSize::new(value.get()).ok_or_else(|| fail("states.fontSize"))?;
    }
    if let Some(value) = value.bold {
        state.bold = value;
    }
    if let Some(value) = value.italic {
        state.italic = value;
    }
    if let Some(value) = value.inherit_background {
        state.inherit_background = value;
    }
    if let Some(value) = value.alignment {
        state.alignment = match value {
            wire::Alignment::Top => stored::Alignment::Top,
            wire::Alignment::Middle => stored::Alignment::Middle,
            wire::Alignment::Bottom => stored::Alignment::Bottom,
        };
    }
    if let Some(value) = value.image {
        state.image =
            stored::StateImage::new(value.as_str()).ok_or_else(|| fail("states.image"))?;
    }
    if let Some(value) = value.image_scale {
        state.image_scale =
            stored::ImageScale::new(value.get()).ok_or_else(|| fail("states.imageScale"))?;
    }
    if let Some(value) = value.image_offset_x {
        state.image_offset_x =
            stored::ImageOffset::new(value.get()).ok_or_else(|| fail("states.imageOffsetX"))?;
    }
    if let Some(value) = value.image_offset_y {
        state.image_offset_y =
            stored::ImageOffset::new(value.get()).ok_or_else(|| fail("states.imageOffsetY"))?;
    }
    Ok(state)
}

fn container(
    value: &stored_container::ContainerData,
) -> Result<common::ContainerData, ConversionError> {
    let delays = value
        .delays
        .as_ref()
        .map(|delays| {
            Ok(common::Delays {
                press_release_ms: common::DelayMs::new(i64::from(delays.press_release_ms.get()))
                    .ok_or_else(|| fail("container.delays.pressReleaseMs"))?,
                after_ms: common::DelayMs::new(i64::from(delays.after_ms.get()))
                    .ok_or_else(|| fail("container.delays.afterMs"))?,
            })
        })
        .transpose()?;
    Ok(common::ContainerData {
        delays,
        list: value
            .list
            .map(|list| {
                common::SwitchList::new(i64::from(u8::from(list)))
                    .ok_or_else(|| fail("container.list"))
            })
            .transpose()?,
        slot: value.slot.map(|slot| match slot {
            stored_container::ChildSlot::Single => common::ContainerSlot::Single,
            stored_container::ChildSlot::Double => common::ContainerSlot::Double,
            stored_container::ChildSlot::Hold => common::ContainerSlot::Hold,
            stored_container::ChildSlot::RotateCcw => common::ContainerSlot::RotateCcw,
            stored_container::ChildSlot::Press => common::ContainerSlot::Press,
            stored_container::ChildSlot::RotateCw => common::ContainerSlot::RotateCw,
        }),
        state: value
            .state
            .and_then(|state| common::SetState::new(i64::from(u8::from(state)))),
    })
}

fn stored_container(
    value: common::ContainerData,
) -> Result<stored_container::ContainerData, ConversionError> {
    let delays = value
        .delays
        .map(|delays| {
            let press = u16::try_from(delays.press_release_ms.get())
                .map_err(|_| fail("container.delays.pressReleaseMs"))?;
            let after = u16::try_from(delays.after_ms.get())
                .map_err(|_| fail("container.delays.afterMs"))?;
            Ok(stored_container::Delays::new(
                stored_container::DelayMs::new(press)
                    .ok_or_else(|| fail("container.delays.pressReleaseMs"))?,
                stored_container::DelayMs::new(after)
                    .ok_or_else(|| fail("container.delays.afterMs"))?,
            ))
        })
        .transpose()?;
    Ok(stored_container::ContainerData {
        delays,
        list: value
            .list
            .map(|list| match list.get() {
                0 => Ok(stored_container::SwitchList::First),
                1 => Ok(stored_container::SwitchList::Second),
                _ => Err(fail("container.list")),
            })
            .transpose()?,
        slot: value.slot.map(|slot| match slot {
            common::ContainerSlot::Single => stored_container::ChildSlot::Single,
            common::ContainerSlot::Double => stored_container::ChildSlot::Double,
            common::ContainerSlot::Hold => stored_container::ChildSlot::Hold,
            common::ContainerSlot::RotateCcw => stored_container::ChildSlot::RotateCcw,
            common::ContainerSlot::Press => stored_container::ChildSlot::Press,
            common::ContainerSlot::RotateCw => stored_container::ChildSlot::RotateCw,
        }),
        state: value
            .state
            .map(|state| {
                u8::try_from(state.get())
                    .ok()
                    .and_then(|state| stored_container::SetState::try_from(state).ok())
                    .ok_or_else(|| fail("container.state"))
            })
            .transpose()?,
        extra: Map::new(),
    })
}

fn gesture(value: &stored::Gesture) -> Result<wire::Gesture, ConversionError> {
    match &value.kind {
        stored::GestureKind::Choice { choice, settings } => {
            Ok(wire::Gesture::Choice(wire::GestureChoice {
                choice: wire::ChoiceName::new(choice.as_str())
                    .map_err(|_| fail("gestures.choice"))?,
                settings: json_object(settings, "gestures.settings")?,
            }))
        }
        stored::GestureKind::Action { control: child } => {
            Ok(wire::Gesture::Action(wire::GestureAction {
                control: Box::new(control(child)?),
            }))
        }
    }
}

fn stored_gesture(value: wire::Gesture) -> Result<stored::Gesture, ConversionError> {
    let kind = match value {
        wire::Gesture::Choice(choice) => stored::GestureKind::Choice {
            choice: StoredText::new(choice.choice.as_str())
                .ok_or_else(|| fail("gestures.choice"))?,
            settings: map_object(&choice.settings, "gestures.settings")?,
        },
        wire::Gesture::Action(action) => stored::GestureKind::Action {
            control: Box::new(control_from_wire(*action.control)?),
        },
    };
    Ok(stored::Gesture {
        kind,
        extra: Map::new(),
    })
}

/// A stored control in its explicit reply form.
///
/// # Errors
///
/// Returns the first stored member that cannot inhabit its wire type.
pub fn control(value: &stored::Control) -> Result<wire::Control, ConversionError> {
    let states = value
        .states
        .iter()
        .map(state)
        .collect::<Result<Vec<_>, _>>()?;
    let children = value
        .children
        .iter()
        .map(control)
        .collect::<Result<Vec<_>, _>>()?;
    let gestures = wire::Gestures {
        double_press: value
            .gestures
            .double_press
            .as_ref()
            .map(gesture)
            .transpose()?,
        hold: value.gestures.hold.as_ref().map(gesture).transpose()?,
    };
    let dial_bank = value
        .dial_bank
        .as_ref()
        .map(|bank| {
            let members = bank
                .members
                .iter()
                .map(control)
                .collect::<Result<Vec<_>, _>>()?;
            wire::DialBank::new(wire::DialBankParts {
                members: BoundedVec::new(members).map_err(|_| fail("dialBank.members"))?,
                selected: StateIndex::new(
                    u8::try_from(bank.selected.get()).map_err(|_| fail("dialBank.selected"))?,
                )
                .ok_or_else(|| fail("dialBank.selected"))?,
            })
            .map_err(|_| fail("dialBank.selected"))
        })
        .transpose()?;
    wire::Control::new(wire::ControlParts {
        // clone: the reply owns the stored control identity.
        id: value.id.clone(),
        action: wire::ActionRef {
            // clone: the reply owns the persisted provider identity.
            plugin: value.action.plugin.clone(),
            uuid: myxstream_ipc::types::ActionUuid::new(value.action.uuid.as_str())
                .map_err(|_| fail("action.uuid"))?,
        },
        controller: controller(value.controller),
        settings: json_object(&value.settings, "settings")?,
        resources: (!value.resources.is_empty())
            .then(|| json_object(&value.resources, "resources"))
            .transpose()?,
        states: BoundedVec::new(states).map_err(|_| fail("states"))?,
        initial_state: StateIndex::new(
            u8::try_from(value.initial_state.get()).map_err(|_| fail("initialState"))?,
        )
        .ok_or_else(|| fail("initialState"))?,
        children: BoundedVec::new(children).map_err(|_| fail("children"))?,
        gestures,
        dial_bank,
        container: value.container.as_ref().map(container).transpose()?,
        invalid: value
            .invalid
            .as_ref()
            .and_then(|invalid| super::stored_issue(invalid.error())),
    })
    .map_err(|_| fail("initialState"))
}

/// A reply DTO back to a new stored record. Unknown stored members have no
/// wire representation, so callers updating an existing record must merge
/// the returned known members into that record rather than replacing it.
///
/// # Errors
///
/// Returns the first wire member that cannot inhabit its stored type.
pub fn control_from_wire(value: wire::Control) -> Result<stored::Control, ConversionError> {
    let parts = value.into_parts();
    let action = stored::ActionRef {
        plugin: parts.action.plugin,
        uuid: StoredActionUuid::new(parts.action.uuid.as_str())
            .ok_or_else(|| fail("action.uuid"))?,
        extra: Map::new(),
    };
    let states = parts
        .states
        .into_vec()
        .into_iter()
        .map(|value| stored_state(&value))
        .collect::<Result<Vec<_>, _>>()?;
    let children = parts
        .children
        .into_vec()
        .into_iter()
        .map(control_from_wire)
        .collect::<Result<Vec<_>, _>>()?;
    let gestures = stored::Gestures {
        double_press: parts
            .gestures
            .double_press
            .map(stored_gesture)
            .transpose()?,
        hold: parts.gestures.hold.map(stored_gesture).transpose()?,
        extra: Map::new(),
    };
    let dial_bank = parts
        .dial_bank
        .map(|bank| {
            let parts = bank.into_parts();
            Ok(stored::DialBank {
                members: parts
                    .members
                    .into_vec()
                    .into_iter()
                    .map(control_from_wire)
                    .collect::<Result<Vec<_>, _>>()?,
                selected: stored::StateIndex::new(i64::from(parts.selected.get()))
                    .ok_or_else(|| fail("dialBank.selected"))?,
                extra: Map::new(),
            })
        })
        .transpose()?;
    Ok(stored::Control {
        id: parts.id,
        action,
        controller: stored_controller(parts.controller),
        settings: map_object(&parts.settings, "settings")?,
        resources: parts
            .resources
            .as_ref()
            .map(|resources| map_object(resources, "resources"))
            .transpose()?
            .unwrap_or_default(),
        states,
        initial_state: stored::StateIndex::new(i64::from(parts.initial_state.get()))
            .ok_or_else(|| fail("initialState"))?,
        children,
        gestures,
        dial_bank,
        container: parts.container.map(stored_container).transpose()?,
        invalid: None,
        extra: Map::new(),
    })
}

/// A complete stored layout in reply form. `window` is whether the
/// device's pages carry the Neo Infobar slot: its pages then
/// carry `infobar`, `null` for an empty slot (a blank window).
///
/// # Errors
///
/// Returns the first stored member that cannot inhabit its wire type.
pub fn layout(value: &stored::Layout, window: bool) -> Result<wire::Layout, ConversionError> {
    let pages = value
        .pages
        .iter()
        .map(|page| {
            Ok(wire::Page {
                invalid: page.invalid.as_ref().and_then(|record| {
                    super::issue_at(record.error(), common::StoredIssueLevel::Page)
                }),
                // clone: the wire page owns its stored identity.
                id: page.id.clone(),
                name: page
                    .name
                    .as_ref()
                    .map(|name| myxstream_ipc::types::Name::new(name.as_str()))
                    .transpose()
                    .map_err(|_| fail("pages.name"))?,
                keys: BoundedVec::new(
                    page.keys
                        .iter()
                        .map(|entry| entry.as_deref().map(control).transpose())
                        .collect::<Result<Vec<_>, _>>()?,
                )
                .map_err(|_| fail("pages.keys"))?,
                dials: BoundedVec::new(
                    page.dials
                        .iter()
                        .map(|entry| entry.as_deref().map(control).transpose())
                        .collect::<Result<Vec<_>, _>>()?,
                )
                .map_err(|_| fail("pages.dials"))?,
                infobar: match (window, page.infobar.as_deref()) {
                    (false, None) => Patch::Absent,
                    (true, None) => Patch::Clear,
                    (_, Some(value)) => Patch::Set(control(value)?),
                },
                appearance: appearance(&page.appearance)?,
            })
        })
        .collect::<Result<Vec<_>, ConversionError>>()?;
    let unplaced = value
        .unplaced
        .iter()
        .map(|row| {
            Ok(wire::Unplaced {
                // clone: the wire row owns its page reference.
                page_id: row.page_id.clone(),
                kind: match row.kind {
                    stored::SlotKind::Key => common::SlotKind::Key,
                    stored::SlotKind::Dial => common::SlotKind::Dial,
                    stored::SlotKind::Infobar => common::SlotKind::Infobar,
                },
                index: Int::new(row.index.get()).ok_or_else(|| fail("unplaced.index"))?,
                reason: wire::UnplacedReason::new(row.reason.as_str())
                    .map_err(|_| fail("unplaced.reason"))?,
                control: control(&row.control)?,
            })
        })
        .collect::<Result<Vec<_>, ConversionError>>()?;
    wire::Layout::new(wire::LayoutParts {
        pages: BoundedVec::new(pages).map_err(|_| fail("pages"))?,
        unplaced: BoundedVec::new(unplaced).map_err(|_| fail("unplaced"))?,
    })
    .map_err(|_| fail("layout"))
}

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub use fixture_tests::layout_from_wire;
