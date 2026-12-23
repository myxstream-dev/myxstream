//! Shared projection of built-in catalogue appearance defaults.

use std::fmt::Write as _;

use myxstream_actions::{Settings, schema::FieldType};
use myxstream_ipc::dto::deck::layout::{StateImage, StateInput, StateText};
use myxstream_ipc::dto::plugin::catalog::{BuiltinAction, CategoryRole};
use myxstream_ipc::types::{BoundedVec, Controller};

use myxstream_ipc::dto::audio::model::{Channel, Mix};

/// Manifest palette token used in a stored `glyph:` reference. Navigation
/// is `nav` on the wire even though the action-tree skin maps it to accent.
pub(crate) const fn category_glyph_role(role: CategoryRole) -> &'static str {
    match role {
        CategoryRole::Nav => "nav",
        CategoryRole::Red => "red",
        CategoryRole::Green => "green",
        CategoryRole::Blue => "blue",
        CategoryRole::Cyan => "cyan",
        CategoryRole::Magenta => "magenta",
        CategoryRole::Yellow => "yellow",
        CategoryRole::Orange => "orange",
    }
}

/// A fresh form's title is seeded from the action row before every linked
/// key state is written.
pub(crate) fn catalogue_states(
    action: &BuiltinAction,
    role: CategoryRole,
    controller: Controller,
) -> Option<BoundedVec<StateInput, 1, 16>> {
    let title = action
        .default_title
        .as_ref()
        .map_or(action.name.as_str(), |title| title.as_str());
    let images = if controller == Controller::Encoder {
        vec![action.icon.as_str()]
    } else {
        action
            .states
            .as_slice()
            .iter()
            .map(|state| state.image.as_str())
            .collect()
    };
    let states = images
        .into_iter()
        .map(|image| {
            // Keep the provider-owned glyph defaults explicit as soon as
            // `states` is present: otherwise deckd completes partial
            // states from generic model defaults, not the action manifest.
            let image = if image.is_empty() {
                None
            } else {
                Some(
                    StateImage::new(format!("glyph:{}:{}", image, category_glyph_role(role)))
                        .ok()?,
                )
            };
            Some(StateInput {
                title: Some(StateText::new(title.to_owned()).ok()?),
                image,
                ..StateInput::default()
            })
        })
        .collect::<Option<Vec<_>>>()?;
    BoundedVec::new(states).ok()
}

/// The Audio Desk appearance facts a target-backed native face can draw.
///
/// This is deliberately narrower than an audio revision: level, mute,
/// effects and routing changes do not alter a state-free authoring face.
/// A key qualifies through the manifest's stateful-face property; an
/// encoder through its native face declaration. No action identity is used.
pub(crate) fn audio_face_signature(
    action: &BuiltinAction,
    controller: Controller,
    settings: &Settings,
    channels: &[Channel],
    mixes: &[Mix],
) -> Option<String> {
    let declares_face = action
        .faces
        .as_slice()
        .iter()
        .any(|face| face.controller == controller);
    if !declares_face || controller == Controller::Keypad && !action.set_state {
        return None;
    }
    let mut signature = String::new();
    for field in action
        .settings
        .schema()
        .fields()
        .iter()
        .filter(|field| field.kind == FieldType::Target && field.applies_to(controller))
    {
        let Some(target) = field
            .key
            .as_deref()
            .and_then(|key| settings.get(key))
            .and_then(serde_json::Value::as_object)
        else {
            continue;
        };
        let kind = target
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let channel_id = target
            .get("channelId")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let mix_id = target
            .get("mixId")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let _ = write!(signature, "{kind}:{channel_id}:{mix_id}:");
        if matches!(kind, "input" | "mix") {
            if let Some(channel) = channels.iter().find(|row| row.id.as_str() == channel_id) {
                let _ = write!(
                    signature,
                    "channel={}:{:?}:{:?};",
                    channel.name.as_str(),
                    channel.icon,
                    (controller == Controller::Encoder).then_some(channel.colour)
                );
            } else {
                signature.push_str("channel=missing;");
            }
        }
        if matches!(kind, "output" | "mix") {
            if let Some(mix) = mixes.iter().find(|row| row.id.as_str() == mix_id) {
                let _ = write!(
                    signature,
                    "mix={}:{:?}:{:?};",
                    mix.name.as_str(),
                    mix.icon,
                    (controller == Controller::Encoder).then_some(mix.colour)
                );
            } else {
                signature.push_str("mix=missing;");
            }
        }
    }
    (!signature.is_empty()).then_some(signature)
}
