//! `mix list|create|delete|set|bind|unbind|delay`. `mix output-volume` is
//! [`super::output_volume`].

use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::audio::mix;
use myxstream_ipc::dto::audio::model::Mix;
use serde_json::{Map, Value, json};

use super::{arg, on, rendered, wire};
use crate::arguments::Parsed;
use crate::connect::Link;
use crate::errors::CliError;
use crate::local::level::{self, MAX_VOLUME};
use crate::local::slug::id_or_slug;
use crate::output::Rendered;

/// The largest output delay, ms (`DelayMs`).
const MAX_DELAY_MS: f64 = 1000.0;

/// `mix list`: `mix.list`; the generic list renderer over `mixes`.
pub(super) async fn list(link: &Link) -> Result<Rendered, CliError> {
    let result = link.call::<mix::List>(&NoParams {}).await?;
    super::level_rows(&result, &result.mixes)
}

/// `mix create`: `mix.create {id, name[, icon]}`.
pub(super) async fn create(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let name = arg(parsed, "name")?;
    let mut params = json!({
        "id": id_or_slug(parsed.str("id"), name),
        "name": name,
    });
    if let (Some(icon), Some(members)) = (parsed.str("icon"), params.as_object_mut()) {
        members.insert(String::from("icon"), json!(icon));
    }
    rendered(&wire::send::<mix::Create>(link, params).await?)
}

/// `mix delete`: `mix.remove {id}`.
pub(super) async fn delete(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let params = json!({ "id": arg(parsed, "id")? });
    rendered(&wire::send::<mix::Remove>(link, params).await?)
}

/// `mix set`: changes `name`, `icon`, `virtualName`, `muted`, then
/// `volume` (a relative value is checked, then reads
/// `mix.list`, and the id must be listed); nothing to change is refused.
/// Then `mix.update {id, …}`.
pub(super) async fn set(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let id = arg(parsed, "id")?;
    let mut changes = Map::new();
    changes.insert(String::from("id"), json!(id));
    for (dest, member) in [
        ("name", "name"),
        ("icon", "icon"),
        ("virtual_name", "virtualName"),
    ] {
        if let Some(value) = parsed.str(dest) {
            changes.insert(member.to_owned(), json!(value));
        }
    }
    for (dest, member) in [("mute", "muted")] {
        if let Some(value) = parsed.str(dest) {
            changes.insert(member.to_owned(), json!(on(value)));
        }
    }
    if let Some(volume) = parsed.str("volume") {
        let volume = if level::is_relative(volume) {
            // The step is checked before the read.
            level::to_float(volume, "adjustment")?;
            let current = listed_mix(link, id).await?.volume.get();
            level::relative_percent(volume, current, MAX_VOLUME)?
        } else {
            level::absolute_percent(volume, MAX_VOLUME)?
        };
        changes.insert(String::from("volume"), json!(volume));
    }
    if changes.len() == 1 {
        return Err(CliError::Local(String::from(
            "provide at least one output channel setting",
        )));
    }
    rendered(&wire::send::<mix::Update>(link, Value::Object(changes)).await?)
}

/// `mix bind`: `mix.setOutput {mixId, device}`, the node name verbatim.
pub(super) async fn bind(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let params = json!({
        "mixId": arg(parsed, "id")?,
        "device": arg(parsed, "device")?,
    });
    rendered(&wire::send::<mix::SetOutput>(link, params).await?)
}

/// `mix unbind`: `mix.setOutput {mixId, device: null}`.
pub(super) async fn unbind(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let params = json!({ "mixId": arg(parsed, "id")?, "device": null });
    rendered(&wire::send::<mix::SetOutput>(link, params).await?)
}

/// `mix delay`: `value = to_float(milliseconds, "delay")` before any
/// request; a relative value adds the listed mix's `outputDelayMs` (one
/// `mix.list`); `delayMs = clamp(round(value), 0, 1000)` (half to even).
/// Then `mix.setOutputDelay {mixId, delayMs}`.
pub(super) async fn delay(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let id = arg(parsed, "id")?;
    let raw = arg(parsed, "milliseconds")?;
    let mut value = level::to_float(raw, "delay")?;
    if level::is_relative(raw) {
        let current = listed_mix(link, id).await?.output_delay_ms.get();
        // `DelayMs` is 0…1000, so the conversion is exact.
        value += f64::from(i32::try_from(current).map_err(|_| wire::invalid_reply())?);
    }
    let delay = level::clamp(
        crate::number_syntax::round_half_even(value),
        0.0,
        MAX_DELAY_MS,
    );
    let params = json!({ "mixId": id, "delayMs": wire::round_to_json_integer(delay)? });
    rendered(&wire::send::<mix::SetOutputDelay>(link, params).await?)
}

/// `mix.list` and the row of `id`; an unlisted id is the CLI's own
/// `KeyError` (`no such channel or mix: <id>`).
async fn listed_mix(link: &Link, id: &str) -> Result<Mix, CliError> {
    let result = link.call::<mix::List>(&NoParams {}).await?;
    result
        .mixes
        .into_vec()
        .into_iter()
        .find(|row| row.id.as_str() == id)
        .ok_or_else(|| CliError::UnknownId(id.to_owned()))
}
