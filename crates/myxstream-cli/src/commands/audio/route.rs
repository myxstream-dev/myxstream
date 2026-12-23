//! `route …` and `route ducking …`.

use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::audio::control::SetMute;
use myxstream_ipc::dto::audio::ducking::{self, DuckingRow};
use myxstream_ipc::dto::audio::route;
use myxstream_ipc::types::Revision;
use serde::Serialize;
use serde_json::json;

use super::controls::toggle_mute;
use super::{arg, on, rendered, wire};
use crate::arguments::Parsed;
use crate::connect::Link;
use crate::errors::CliError;
use crate::local::level::{self, MAX_ROUTE_LEVEL};
use crate::output::Rendered;

/// The level of a route that does not exist yet, for a relative step.
const UNROUTED_LEVEL: f64 = 1.0;

/// `route list`: `route.list`; the generic list renderer over `routes`.
pub(super) async fn list(link: &Link) -> Result<Rendered, CliError> {
    let result = link.call::<route::List>(&NoParams {}).await?;
    super::level_rows(&result, &result.routes)
}

/// `route set`: `level` (default `100`) absolute → `clamp(level/100, 0,
/// 1.0)`; relative → checked, then `route.list` and the route's `volume`
/// (1.0 when unrouted) plus the step, clamped. Then `route.set {channelId,
/// mixId, volume}`.
pub(super) async fn set(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let channel = arg(parsed, "channel")?;
    let mix = arg(parsed, "mix")?;
    let raw = arg(parsed, "level")?;
    let volume = if level::is_relative(raw) {
        level::to_float(raw, "adjustment")?;
        let routes = link.call::<route::List>(&NoParams {}).await?;
        let current = routes
            .routes
            .as_slice()
            .iter()
            .find(|row| row.channel_id.as_str() == channel && row.mix_id.as_str() == mix)
            .map_or(UNROUTED_LEVEL, |row| row.volume.get());
        level::relative_percent(raw, current, MAX_ROUTE_LEVEL)?
    } else {
        level::absolute_percent(raw, MAX_ROUTE_LEVEL)?
    };
    let params = json!({"channelId": channel, "mixId": mix, "volume": volume});
    rendered(&wire::send::<route::Set>(link, params).await?)
}

/// `route clear`: `route.clear {channelId, mixId}`.
pub(super) async fn clear(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let params = json!({
        "channelId": arg(parsed, "channel")?,
        "mixId": arg(parsed, "mix")?,
    });
    rendered(&wire::send::<route::Clear>(link, params).await?)
}

/// `route mute`: `control.setMute` or `control.toggleMute` on an existing
/// Mix Channel.
pub(super) async fn mute(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let action = arg(parsed, "action")?;
    let channel = arg(parsed, "channel")?;
    let mix = arg(parsed, "mix")?;
    let target = json!({"kind": "mix", "channelId": channel, "mixId": mix});
    if action == "toggle" {
        return rendered(&toggle_mute(link, target).await?);
    }
    let params = json!({"target": target, "muted": on(action)});
    rendered(&wire::send::<SetMute>(link, params).await?)
}

/// The object `route ducking get` builds: `ducking.list`'s result with only
/// the rows of the given route, when one is given.
#[derive(Debug, Serialize)]
struct DuckingView<'a> {
    revision: Revision,
    ducking: Vec<&'a DuckingRow>,
}

/// `route ducking get`: exactly one of `channel`/`mix` is refused (after
/// connecting, before the request); then `ducking.list`, filtered locally.
/// ERR-ONLY: rendered only for `--json`.
pub(super) async fn ducking_get(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let route = match (parsed.str("channel"), parsed.str("mix")) {
        (Some(channel), Some(mix)) => Some((channel, mix)),
        (None, None) => None,
        _ => {
            return Err(CliError::Local(String::from(
                "provide both channel and mix, or neither",
            )));
        }
    };
    let result = link.call::<ducking::List>(&NoParams {}).await?;
    let view = DuckingView {
        revision: result.revision,
        ducking: result
            .ducking
            .as_slice()
            .iter()
            .filter(|row| {
                route.is_none_or(|(channel, mix)| {
                    row.channel_id.as_str() == channel && row.mix_id.as_str() == mix
                })
            })
            .collect(),
    };
    rendered(&view)
}

/// `route ducking set`: the numbers are parsed in the order threshold,
/// attenuation, attack, hold, release (the times rounded half to even),
/// the first failure reported; bounds are audiod's. Then `ducking.set
/// {channelId, mixId, enabled: true, triggerChannelId, thresholdDbfs,
/// attenuationDb, attackMs, holdMs, releaseMs}`.
pub(super) async fn ducking_set(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let channel = arg(parsed, "channel")?;
    let mix = arg(parsed, "mix")?;
    let trigger = arg(parsed, "trigger")?;
    let threshold = level::to_float(arg(parsed, "threshold")?, "threshold")?;
    let attenuation = level::to_float(arg(parsed, "attenuation")?, "attenuation")?;
    let attack = wire::round_to_json_integer(level::to_float(arg(parsed, "attack")?, "attack")?)?;
    let hold = wire::round_to_json_integer(level::to_float(arg(parsed, "hold")?, "hold")?)?;
    let release =
        wire::round_to_json_integer(level::to_float(arg(parsed, "release")?, "release")?)?;
    let params = json!({
        "channelId": channel,
        "mixId": mix,
        "enabled": true,
        "triggerChannelId": trigger,
        "thresholdDbfs": threshold,
        "attenuationDb": attenuation,
        "attackMs": attack,
        "holdMs": hold,
        "releaseMs": release,
    });
    rendered(&wire::send::<ducking::Set>(link, params).await?)
}

/// `route ducking off`: `ducking.set {channelId, mixId, enabled:
/// false}` (the settings are kept).
pub(super) async fn ducking_off(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let params = json!({
        "channelId": arg(parsed, "channel")?,
        "mixId": arg(parsed, "mix")?,
        "enabled": false,
    });
    rendered(&wire::send::<ducking::Set>(link, params).await?)
}
