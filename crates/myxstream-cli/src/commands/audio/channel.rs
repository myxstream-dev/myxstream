//! `channel list|add|remove|set`.

use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::audio::{channel, control};
use serde_json::{Map, Value, json};

use super::controls::adjust;
use super::{arg, on, rendered, wire};
use crate::arguments::{Parsed, Value as Arg};
use crate::connect::Link;
use crate::errors::CliError;
use crate::local::level::{self, MAX_VOLUME};
use crate::local::slug::id_or_slug;
use crate::output::Rendered;

/// `channel list`: `channel.list`; the generic list renderer over the
/// `channels` rows; `--json` prints `{revision, channels}`.
pub(super) async fn list(link: &Link) -> Result<Rendered, CliError> {
    let result = link.call::<channel::List>(&NoParams {}).await?;
    super::level_rows(&result, &result.channels)
}

/// `channel add`: `channel.add {id, name, pins[, icon]}`; `id` is
/// `--id` or the slug of the name, `pins` the `--pin` values
/// (`[]` when none), `icon` only when given (the daemon's `letter` default
/// applies otherwise).
pub(super) async fn add(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let name = arg(parsed, "name")?;
    let mut params = json!({
        "id": id_or_slug(parsed.str("id"), name),
        "name": name,
        "pins": parsed.strs("pin"),
    });
    if let (Some(icon), Some(members)) = (parsed.str("icon"), params.as_object_mut()) {
        members.insert(String::from("icon"), json!(icon));
    }
    rendered(&wire::send::<channel::Add>(link, params).await?)
}

/// `channel remove`: `channel.remove {id}` (no `expectedRevision`).
pub(super) async fn remove(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let params = json!({ "id": arg(parsed, "id")? });
    rendered(&wire::send::<channel::Remove>(link, params).await?)
}

/// `channel set`, local steps in order: the `--pin`/`--clear-pins`
/// conflict; the changes `name`, `icon`, `muted`, `pins`; an absolute
/// `--volume` appended as `volume`, a relative one as the `control.adjust`
/// `delta`; nothing to do is refused. Then `channel.update` when
/// there are changes, followed by `control.adjust` for a relative volume
/// (two commits: an adjust failure leaves the update applied). `--json`
/// prints the last request's result.
pub(super) async fn set(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let id = arg(parsed, "id")?;
    // `--pin` has no default here: present only when given.
    let pins = match parsed.value("pin") {
        Some(Arg::List(_)) => Some(parsed.strs("pin")),
        _ => None,
    };
    let clear_pins = parsed.flag("clear_pins");
    if pins.is_some() && clear_pins {
        return Err(CliError::Local(String::from(
            "use either --pin or --clear-pins, not both",
        )));
    }
    let mut changes = Map::new();
    changes.insert(String::from("id"), json!(id));
    if let Some(name) = parsed.str("name") {
        changes.insert(String::from("name"), json!(name));
    }
    if let Some(icon) = parsed.str("icon") {
        changes.insert(String::from("icon"), json!(icon));
    }
    if let Some(mute) = parsed.str("mute") {
        changes.insert(String::from("muted"), json!(on(mute)));
    }
    if clear_pins {
        changes.insert(String::from("pins"), json!([]));
    } else if let Some(pins) = pins {
        changes.insert(String::from("pins"), json!(pins));
    }
    let mut delta = None;
    if let Some(volume) = parsed.str("volume") {
        if level::is_relative(volume) {
            delta = Some(level::delta(volume)?);
        } else {
            let volume = level::absolute_percent(volume, MAX_VOLUME)?;
            changes.insert(String::from("volume"), json!(volume));
        }
    }
    // `id` is always there; any other member is a change.
    let has_changes = changes.len() > 1;
    if !has_changes && delta.is_none() {
        return Err(CliError::Local(String::from(
            "provide at least one channel setting",
        )));
    }
    let Some(delta) = delta else {
        return rendered(&wire::send::<channel::Update>(link, Value::Object(changes)).await?);
    };
    if has_changes {
        wire::send::<channel::Update>(link, Value::Object(changes)).await?;
    }
    let target = json!({"kind": "input", "channelId": id});
    let result: control::ControlResult = adjust(link, target, delta, None).await?;
    rendered(&result)
}
