//! Deck audio targets resolved from audiod's `control` rows.
//!
//! The deck commands that name audio targets (`deck profile audio-starter`,
//! `deck key sequence --step`, `deck key route`) open one
//! extra connection to audiod after the deck one, read `control.list`
//! and close it before any deck
//! request. A reference matches a row whose `target` is equal by value to the
//! reference's target object; `audio-starter` and `key sequence` also need a
//! name that is non-blank after trimming whitespace.

use myxstream_ipc::client::{Daemon, sanitise_for_display};
use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::audio::control;
use serde_json::{Map, Value};

use super::super::Context;
use crate::errors::CliError;
use crate::number_syntax::is_space;

/// One `ControlRow`, as the CLI compares it.
#[derive(Debug)]
struct Row {
    /// The row's `target` object.
    target: Value,
    /// The row's `name`.
    name: String,
}

/// audiod's control rows, in list order.
#[derive(Debug)]
pub(super) struct AudioTargets {
    rows: Vec<Row>,
}

impl AudioTargets {
    /// Reads `control.list` on a new audio connection and closes it.
    ///
    /// # Errors
    ///
    /// The audio daemon's error class: not running (exit 3, audio text),
    /// went away, an invalid reply, or its error object.
    pub(super) async fn read(context: &Context<'_>) -> Result<Self, CliError> {
        let link = context.connect(Daemon::Audio).await?;
        let result = link.call::<control::List>(&NoParams {}).await;
        link.close();
        let result = result?;
        let rows = serde_json::to_value(&result.controls)
            .map_err(|error| CliError::Internal(format!("control rows: {error}")))?;
        let rows = rows
            .as_array()
            .map(|rows| {
                rows.iter()
                    .map(|row| Row {
                        // clone: the row's target is kept for comparison.
                        target: row.get("target").cloned().unwrap_or(Value::Null),
                        name: row
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(Self { rows })
    }

    /// The target's usable name or the lookup refusal for its CLI reference.
    pub(super) fn named(&self, target: &Value, reference: &str) -> Result<&str, CliError> {
        self.find_named(target).ok_or_else(|| {
            let shown = sanitise_for_display(reference);
            CliError::not_found(
                "audio_target",
                reference,
                format!("unknown or unavailable audio target: {shown}"),
            )
        })
    }

    /// The name of the first row whose target equals `target` and whose name
    /// is non-blank after `str.strip()`.
    fn find_named(&self, target: &Value) -> Option<&str> {
        self.rows
            .iter()
            .find(|row| row.target == *target && row.name.chars().any(|c| !is_space(c)))
            .map(|row| row.name.as_str())
    }
}

/// A target object `{kind, <member>: id}` (`ControlTarget`).
pub(super) fn target(kind: &str, members: &[(&str, &str)]) -> Value {
    let mut object = Map::new();
    object.insert(String::from("kind"), Value::from(kind));
    for (name, id) in members {
        object.insert((*name).to_owned(), Value::from(*id));
    }
    Value::Object(object)
}

/// An `input` target.
pub(super) fn input(channel_id: &str) -> Value {
    target("input", &[("channelId", channel_id)])
}

/// An `output` target.
pub(super) fn output(mix_id: &str) -> Value {
    target("output", &[("mixId", mix_id)])
}

/// A `mix` target (a route).
pub(super) fn mix(channel_id: &str, mix_id: &str) -> Value {
    target("mix", &[("channelId", channel_id), ("mixId", mix_id)])
}

#[cfg(test)]
mod tests;
