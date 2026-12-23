//! Deck core leaves: `list`, `status`, `action`, `brightness`, `identify`, `test`, `profile`,
//! `key`, `dial`, `page`, `unplaced`, `history`.
//!
//! Every leaf receives the deck [`Link`], opened before any local work,
//! sends exactly the RPC sequence of its command, closes
//! the link and returns a [`Done`] whose `--json` object is the last
//! request's result DTO or the object the leaf builds. Requests are built by
//! [`request::params`], local refusals are
//! [`CliError::Local`] with the documented text.
//!
//! Modules: [`profile`] (`deck profile …`), [`keys`] (`deck key|dial …`),
//! [`layout`] (`deck page|unplaced|history …`), [`targets`],
//! [`native`], [`render`] (named renderers), [`request`].

mod keys;
mod layout;
mod native;
mod profile;
mod render;
mod request;
mod targets;

use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::deck::device::{self, DeviceState, FramesResult};
use myxstream_ipc::dto::deck::general::{self, DeckSnapshotParts};
use myxstream_ipc::dto::deck::settings::{Update, UpdateParams};
use myxstream_ipc::dto::plugin::catalog;
use serde::Serialize;
use serde_json::Value;

use super::{Context, Done, not_built};
use crate::connect::Link;
use crate::errors::CliError;
use crate::output::PlainValue;
use crate::output::Rendered;
use request::{device as device_value, int as int_value, int_arg, object, params, str_arg};

pub(super) async fn run(
    context: &Context<'_>,
    words: &[&str],
    link: Link,
) -> Result<Done, CliError> {
    match words {
        ["deck", "list"] => list(link).await,
        ["deck", "status"] => status(link).await,
        ["deck", "follow-theme"] => follow_theme(context, link).await,
        ["deck", "action"] => action(link).await,
        ["deck", "brightness"] => brightness(context, link).await,
        ["deck", "colour-trim"] => colour_trim(context, link).await,
        ["deck", "identify", "status"] => identify_status(context, link).await,
        ["deck", "identify", "arm"] => identify_arm(context, link).await,
        ["deck", "identify", "cancel"] => identify_cancel(context, link).await,
        ["deck", "test"] => test(context, link).await,
        ["deck", "profile", op] => profile::run(context, op, link).await,
        ["deck", "key" | "dial", ..] => keys::run(context, words, link).await,
        ["deck", "page" | "unplaced" | "history", ..] => layout::run(context, words, link).await,
        _ => {
            link.close();
            Err(not_built(words))
        }
    }
}

async fn follow_theme(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let follow_theme = str_arg(context.parsed, "state")? == "on";
    let result = link.call::<Update>(&UpdateParams { follow_theme }).await;
    link.close();
    json_only(&result?)
}

/// A result that is rendered only as JSON (SILENT leaves): its
/// human form is never shown, so it is left empty.
fn json_only<T: Serialize + ?Sized>(result: &T) -> Result<Done, CliError> {
    Rendered::new(result, String::new())
        .map(Done::Result)
        .map_err(CliError::Internal)
}

/// A result rendered by a named renderer over its own [`PlainValue`].
fn named<T: Serialize + ?Sized>(
    result: &T,
    renderer: impl FnOnce(&PlainValue) -> String,
) -> Result<Done, CliError> {
    let value = PlainValue::from_daemon_dto(result).map_err(CliError::Internal)?;
    Rendered::new(result, renderer(&value))
        .map(Done::Result)
        .map_err(CliError::Internal)
}

/// The `devices[]` row of `serial`'s device in a snapshot, or the local
/// `unknown deck serial: <serial>` refusal (as
/// `deck device status`).
fn device_row<'a>(
    snapshot: &'a DeckSnapshotParts,
    serial: &str,
) -> Result<&'a DeviceState, CliError> {
    let id = crate::local::device::device_id(serial)?;
    snapshot
        .devices
        .as_slice()
        .iter()
        .find(|device| device.parts().device_id == id)
        .ok_or_else(|| crate::local::device::unknown_serial(serial, &id))
}

/// `deck list`: `deck.snapshot`; the generic list renderer over the
/// `devices` rows whose `connected` is true; `--json` prints the snapshot.
async fn list(link: Link) -> Result<Done, CliError> {
    let snapshot = link.call::<general::Snapshot>(&NoParams {}).await;
    link.close();
    let snapshot = snapshot?;
    let connected: Vec<&DeviceState> = snapshot
        .parts()
        .devices
        .as_slice()
        .iter()
        .filter(|device| device.parts().connected || !device.parts().stored_issues.is_empty())
        .collect();
    Rendered::generic(&snapshot, &connected)
        .map(Done::Result)
        .map_err(CliError::Internal)
}

/// The object `deck status` builds: the snapshot's members plus `frames`.
#[derive(Debug, Serialize)]
struct StatusResult<'a> {
    #[serde(flatten)]
    snapshot: &'a DeckSnapshotParts,
    /// The `deck.device.getFrames` results, in `devices` order.
    frames: Vec<FramesResult>,
}

/// `deck status`: `deck.snapshot`, then `deck.device.getFrames
/// {deviceId}` per device in `devices` order; the generic dict renderer of
/// the snapshot plus `frames`, which is also the `--json` object.
async fn status(link: Link) -> Result<Done, CliError> {
    let snapshot = link.call::<general::Snapshot>(&NoParams {}).await?;
    let mut frames = Vec::new();
    for device in snapshot.parts().devices.as_slice() {
        if device.parts().orphaned_collection {
            continue;
        }
        let request = params::<device::GetFrames>(object([(
            "deviceId",
            Value::from(device.parts().device_id.as_str()),
        )]))?;
        frames.push(link.call::<device::GetFrames>(&request).await?);
    }
    link.close();
    let result = StatusResult {
        snapshot: snapshot.parts(),
        frames,
    };
    Rendered::generic(&result, &result)
        .map(Done::Result)
        .map_err(CliError::Internal)
}

/// The object `deck action` prints: `{revision, plugins}` of the catalog.
#[derive(Debug, Serialize)]
struct ActionResult<'a> {
    revision: &'a myxstream_ipc::types::Revision,
    plugins: &'a [catalog::PluginProvider],
}

/// `deck action`: `action.catalog`; the plugin actions text of its
/// `plugins`; `--json` prints `{revision, plugins}`.
async fn action(link: Link) -> Result<Done, CliError> {
    let result = link.call::<catalog::Catalog>(&NoParams {}).await;
    link.close();
    let result = result?;
    let fields = result.get();
    let shown = ActionResult {
        revision: &fields.revision,
        plugins: fields.plugins.as_slice(),
    };
    let plugins = PlainValue::from_daemon_dto(&shown.plugins).map_err(CliError::Internal)?;
    Rendered::new(&shown, render::plugin_actions(&plugins))
        .map(Done::Result)
        .map_err(CliError::Internal)
}

/// `deck brightness`: `deck.device.setBrightness {deviceId, percent}`;
/// the range is the daemon's (`-32602`).
async fn brightness(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let parsed = context.parsed;
    let request = params::<device::SetBrightness>(object([
        ("deviceId", device_value(str_arg(parsed, "serial")?)?),
        ("percent", int_arg(parsed, "percent")?),
    ]))?;
    let result = link.call::<device::SetBrightness>(&request).await;
    link.close();
    json_only(&result?)
}

/// `deck colour-trim`: patch any subset, or reset the optional table.
async fn colour_trim(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let parsed = context.parsed;
    let reset = parsed.flag("reset");
    let mut trim = serde_json::Map::new();
    for member in ["red", "green", "blue", "gamma"] {
        if let Some(value) = parsed.int(member) {
            trim.insert(member.to_owned(), int_value(value));
        }
    }
    if reset && !trim.is_empty() {
        link.close();
        return Err(CliError::Local(String::from(
            "--reset cannot be combined with colour trim values",
        )));
    }
    if !reset && trim.is_empty() {
        link.close();
        return Err(CliError::Local(String::from(
            "give --red, --green, --blue, --gamma, or --reset",
        )));
    }
    let request = params::<device::UpdateSettings>(object([
        ("deviceId", device_value(str_arg(parsed, "serial")?)?),
        (
            "colourTrim",
            if reset {
                Value::Null
            } else {
                Value::Object(trim)
            },
        ),
    ]))?;
    let result = link.call::<device::UpdateSettings>(&request).await;
    link.close();
    json_only(&result?)
}

/// `deck identify status`: `deck.snapshot`; the identify text of the
/// device's `identify`, which is also the `--json` object.
async fn identify_status(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let snapshot = link.call::<general::Snapshot>(&NoParams {}).await;
    link.close();
    let snapshot = snapshot?;
    let row = device_row(snapshot.parts(), str_arg(context.parsed, "serial")?)?;
    named(&row.parts().identify, render::identify)
}

/// `deck identify arm`: `deck.device.armIdentify {deviceId, seconds}`.
async fn identify_arm(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let parsed = context.parsed;
    let request = params::<device::ArmIdentify>(object([
        ("deviceId", device_value(str_arg(parsed, "serial")?)?),
        ("seconds", int_arg(parsed, "seconds")?),
    ]))?;
    let result = link.call::<device::ArmIdentify>(&request).await;
    link.close();
    json_only(&result?)
}

/// `deck identify cancel`: `deck.device.cancelIdentify {deviceId}`.
async fn identify_cancel(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let request = params::<device::CancelIdentify>(object([(
        "deviceId",
        device_value(str_arg(context.parsed, "serial")?)?,
    )]))?;
    let result = link.call::<device::CancelIdentify>(&request).await;
    link.close();
    json_only(&result?)
}

/// `deck test`: `deck.device.testControl {slot: {deviceId, kind, index},
/// expectedRevision, profileId, pageId, direction, confirmed}`;
/// the control test text.
async fn test(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let parsed = context.parsed;
    let direction = if parsed.str("direction") == Some("decrease") {
        -1
    } else {
        1
    };
    let slot = object([
        ("deviceId", device_value(str_arg(parsed, "serial")?)?),
        ("kind", Value::from(str_arg(parsed, "kind")?)),
        ("index", int_arg(parsed, "index")?),
    ]);
    let request = params::<device::TestControl>(object([
        ("slot", Value::Object(slot)),
        ("expectedRevision", int_arg(parsed, "revision")?),
        ("profileId", Value::from(str_arg(parsed, "profile")?)),
        ("pageId", Value::from(str_arg(parsed, "page")?)),
        ("direction", Value::from(direction)),
        ("confirmed", Value::from(parsed.flag("confirm"))),
    ]))?;
    let result = link.call::<device::TestControl>(&request).await;
    link.close();
    named(&result?, render::control_test)
}

#[cfg(test)]
pub(super) mod fixture_tests;
