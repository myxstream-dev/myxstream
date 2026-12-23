//! `level` and `mute`, and the two atomic
//! `control.*` requests the relative forms send: `control.adjust`
//! (relative `level`, relative `channel set --volume`, the `mix
//! output-volume` relative step) and `control.toggleMute` (`mute toggle`,
//! `route mute toggle`).

use myxstream_ipc::dto::audio::{channel, control};
use serde_json::{Value, json};

use super::{arg, on, rendered, wire};
use crate::arguments::Parsed;
use crate::connect::Link;
use crate::errors::CliError;
use crate::local::level::{self, MAX_VOLUME};
use crate::output::Rendered;

/// `control.adjust {target, delta[, requirePhysical]}`, then the reply
/// check: `control.target` must equal the request's `target` by value
/// (the `control.adjust` result), else the reply is `InvalidReply`.
///
/// # Errors
///
/// As [`wire::send`], and `InvalidReply` for a target that is not echoed.
pub(super) async fn adjust(
    link: &Link,
    target: Value,
    delta: f64,
    require_physical: Option<bool>,
) -> Result<control::ControlResult, CliError> {
    // The request serialises a copy of `target`; the original is compared
    // with the reply's.
    let mut params = json!({"target": &target, "delta": delta});
    if let (Some(require), Some(members)) = (require_physical, params.as_object_mut()) {
        members.insert(String::from("requirePhysical"), json!(require));
    }
    let result = wire::send::<control::Adjust>(link, params).await?;
    echoed(&result, &target)?;
    Ok(result)
}

/// `control.toggleMute {target}`. Its result states no target-echo
/// invariant, so none is checked.
///
/// # Errors
///
/// As [`wire::send`].
pub(super) async fn toggle_mute(
    link: &Link,
    target: Value,
) -> Result<control::ControlResult, CliError> {
    wire::send::<control::ToggleMute>(link, json!({ "target": target })).await
}

/// Whether the reply's `control.target` equals the request's `target`.
fn echoed(result: &control::ControlResult, expected: &Value) -> Result<(), CliError> {
    let target = serde_json::to_value(result.control.target())
        .map_err(|error| CliError::Internal(format!("could not read the reply target: {error}")))?;
    if *expected == target {
        Ok(())
    } else {
        Err(wire::invalid_reply())
    }
}

/// `level`: an absolute value is `channel.update {id, volume}` with
/// `volume = clamp(level / 100, 0, 1)`; a relative one is one atomic
/// `control.adjust {target: {kind: input, channelId}, delta}`.
pub(super) async fn level(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let channel = arg(parsed, "channel")?;
    let value = arg(parsed, "value")?;
    if level::is_relative(value) {
        let delta = level::delta(value)?;
        let target = json!({"kind": "input", "channelId": channel});
        return rendered(&adjust(link, target, delta, None).await?);
    }
    let volume = level::absolute_percent(value, MAX_VOLUME)?;
    let params = json!({"id": channel, "volume": volume});
    rendered(&wire::send::<channel::Update>(link, params).await?)
}

/// `mute`: `on`/`off` is `channel.update {id, muted}`; `toggle` is one
/// atomic `control.toggleMute {target: {kind: input, channelId}}`.
pub(super) async fn mute(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let action = arg(parsed, "action")?;
    let channel = arg(parsed, "channel")?;
    if action == "toggle" {
        let target = json!({"kind": "input", "channelId": channel});
        return rendered(&toggle_mute(link, target).await?);
    }
    let params = json!({"id": channel, "muted": on(action)});
    rendered(&wire::send::<channel::Update>(link, params).await?)
}
