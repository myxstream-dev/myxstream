//! Multimedia sound playback. A sound is one write to the sound
//! capability, which plays it into an Audio Desk
//! Input Channel and never into a hardware or the default sink; the channel
//! is resolved here from the audio rows. Tests use a fake capability, so no
//! test plays a sound.

use myxstream_actions::{ContextId, DeviceId, Settings};
use serde_json::{Map, Value};

use super::{
    Actor, Edge, Then, Who, Write,
    outcome::{self, HandlerResult, Outcome},
    run::text,
    services::{ControlRows, Service, ops},
};
impl Actor {
    /// Play Sound: a key press only.
    pub(super) fn plan_sound(
        &mut self,
        id: &ContextId,
        who: Who,
        settings: &Settings,
        owner: &str,
        edge: Edge,
    ) -> HandlerResult {
        if edge != Edge::Down {
            return Ok(None);
        }
        let rows = self.services.rows();
        if !rows.connected {
            return Err(super::services::disconnected_text(&rows.error));
        }
        let channel =
            chosen_input_channel(&rows, text(settings, "channel")).map_err(String::from)?;
        let volume = settings
            .get("volume")
            .and_then(Value::as_f64)
            .unwrap_or(50.0)
            / 100.0;
        let mut arguments = Map::new();
        let source = if settings.contains_key("sound") {
            "sound"
        } else {
            "file"
        };
        arguments.insert(source.into(), Value::from(text(settings, source)));
        arguments.insert("channel".into(), Value::String(channel));
        // Keyed by the control too: two Play Sound rows of one Multi Action
        // are two voices, not one toggled twice.
        arguments.insert(
            "key".into(),
            Value::String(voice_key(&self.device_of(id), id, owner, "")),
        );
        arguments.insert(
            "volume".into(),
            serde_json::Number::from_f64(volume).map_or(Value::Null, Value::Number),
        );
        for key in ["mode", "fade"] {
            arguments.insert(key.into(), Value::from(text(settings, key)));
        }
        arguments.insert(
            "fadeSeconds".into(),
            settings
                .get("fadeSeconds")
                .cloned()
                .unwrap_or_else(|| Value::from(1)),
        );
        // The sound itself is the feedback; only a failure is reported.
        self.queue(
            Write::new(
                id,
                who,
                Service::Sound,
                ops::sound::PLAY,
                arguments,
                Then::Failure,
            ),
            Outcome::default(),
        )
    }

    /// The deck a context is on.
    pub(super) fn device_of(&self, id: &ContextId) -> DeviceId {
        self.contexts
            .get(id)
            // clone: the caller keeps the id after the borrow ends.
            .map_or_else(|| DeviceId::new(""), |context| context.device.clone())
    }
}

/// The voice a sound plays as: `[prefix:]device:context:control`.
pub(super) fn voice_key(
    device: &DeviceId,
    context: &ContextId,
    owner: &str,
    prefix: &str,
) -> String {
    let key = format!(
        "{}:{}:{owner}",
        device.as_str(),
        context.deployment_parts().1
    );
    if prefix.is_empty() {
        key
    } else {
        format!("{prefix}:{key}")
    }
}

/// The Input Channel Play Sound plays into: exactly the one chosen (the
/// reserved `system` input by default). There is no automatic choice: an
/// empty or missing channel is refused like a deleted one.
fn chosen_input_channel(rows: &ControlRows, wanted: &str) -> Result<String, &'static str> {
    inputs(rows)
        .map(|(channel, _)| channel)
        .find(|channel| !wanted.is_empty() && *channel == wanted)
        .map(str::to_owned)
        .ok_or(outcome::SOUND_CHANNEL_UNAVAILABLE)
}

/// Every listed Input Channel's id and name.
fn inputs(rows: &ControlRows) -> impl Iterator<Item = (&str, &str)> {
    rows.rows.iter().filter_map(|row| {
        (row.target.get("kind").and_then(Value::as_str) == Some("input"))
            .then(|| row.target.get("channelId").and_then(Value::as_str))
            .flatten()
            .map(|channel| (channel, row.name.as_str()))
    })
}

/// The Input Channel a Timer cue plays into: the chosen input, with an empty
/// compatible stored value selecting the reserved `system` input. Never a
/// hardware sink or output.
pub(super) fn input_channel(rows: &ControlRows, wanted: &str) -> Result<String, &'static str> {
    let wanted = if wanted.is_empty() { "system" } else { wanted };
    chosen_input_channel(rows, wanted).map_err(|_| {
        if wanted == "system" {
            outcome::NO_SOUND_CHANNEL
        } else {
            outcome::SOUND_CHANNEL_UNAVAILABLE
        }
    })
}

#[cfg(test)]
mod tests;
