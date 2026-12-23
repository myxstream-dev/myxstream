//! `mix output-volume`: the command the
//! held hardware volume key repeats. Every spelling uses the
//! shared parser and this handler.
//!
//! Requests, and nothing else (no hello, no
//! subscription, no retry):
//! - relative, explicit id: `control.adjust` alone;
//! - relative, `@monitored`: `control.list`, then `control.adjust`;
//! - absolute: `control.list` only for `@monitored`, then `mix.setOutputVolume`.
//!
//! `--osd` adds no request: the handler returns the level the reply carries,
//! and the dispatcher shows it after closing the connection.

use myxstream_ipc::codec::{NoParams, encode_pretty};
use myxstream_ipc::dto::audio::target::ControlTarget;
use myxstream_ipc::dto::audio::{control, mix};
use serde::Serialize;
use serde_json::json;

use super::controls::adjust;
use super::{arg, wire};
use crate::arguments::Parsed;
use crate::connect::Link;
use crate::errors::CliError;
use crate::local::level::{self, MAX_VOLUME};

/// The `id` that selects the hardware volume target.
const MONITORED: &str = "@monitored";

/// Runs the leaf and returns the requested JSON and the level for `--osd`.
pub(super) async fn run(
    parsed: &Parsed,
    link: &Link,
) -> Result<(Option<String>, Option<f64>), CliError> {
    let id = arg(parsed, "id")?;
    let value = arg(parsed, "value")?;
    let show = parsed.flag("osd");
    if level::is_relative(value) {
        // Step 1: the step is checked before any request.
        let delta = level::delta(value)?;
        let mix_id = resolve(link, id).await?;
        let target = json!({"kind": "output", "mixId": mix_id});
        // Steps 3–4: the atomic daemon-side step and the strict reply check.
        let result = adjust(link, target, delta, Some(true)).await?;
        let level = result.control.volume().filter(|_| show);
        return Ok((render_json(parsed, &result)?, level));
    }
    let volume = level::absolute_percent(value, MAX_VOLUME)?;
    let mix_id = resolve(link, id).await?;
    let params = json!({"mixId": mix_id, "volume": volume});
    let result = wire::send::<mix::SetOutputVolume>(link, params).await?;
    // The value audiod read back after the write.
    let level = result
        .device
        .volume
        .map(myxstream_ipc::types::Float::get)
        .filter(|_| show);
    Ok((render_json(parsed, &result)?, level))
}

pub(super) fn render_json(
    parsed: &Parsed,
    result: &impl Serialize,
) -> Result<Option<String>, CliError> {
    if parsed.json() {
        encode_pretty(result)
            .map(Some)
            .map_err(|error| CliError::Internal(error.to_string()))
    } else {
        Ok(None)
    }
}

/// An explicit id is used as given, with no read. `@monitored` reads
/// `control.list` and selects the attached output bound to audiod's tracked
/// desktop default sink, else the first attached output, else none.
async fn resolve(link: &Link, id: &str) -> Result<String, CliError> {
    if id != MONITORED {
        return Ok(id.to_owned());
    }
    let result = link.call::<control::List>(&NoParams {}).await?;
    let mut first = None;
    for row in result.controls.as_slice() {
        if let ControlTarget::Output { mix_id } = row.target()
            && row.device().is_some()
        {
            if row.monitored() == Some(true) {
                return Ok(mix_id.as_str().to_owned());
            }
            first.get_or_insert(mix_id);
        }
    }
    first
        .map(|id| id.as_str().to_owned())
        .ok_or_else(|| CliError::Local(String::from("no physical output channel is available")))
}
