//! `deck device …`.

use myxstream_core::skin::Neutral;
use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::audio::values::AtLeastOne;
use myxstream_ipc::dto::deck::backup::{
    ExportDevice, InspectDevice, PLUGIN_SETTINGS_RESTORE_WARNING, RestoreDevice,
};
use myxstream_ipc::dto::deck::device::{
    DeviceState, Flash, Remove, Reset, ScreensaverSettings, SetDisplayPower, UpdateSettings,
};
use myxstream_ipc::dto::deck::general::{self, DeckSnapshot};
use myxstream_ipc::dto::deck::{asset, device::DisplayState, values::SleepPreset};
use myxstream_ipc::types::{Patch, Revision};
use serde::Serialize;
use serde_json::{Map, Value, json};

use super::wire::{admit, object, path, path_value, required_int, required_str};
use super::{Context, Done, device_id_value, render, rendered, serial_device_id, silent};
use crate::connect::Link;
use crate::errors::CliError;
use crate::local::paths::Access;
use crate::output::PlainValue;
use crate::output::{Noticed, terminal};

pub(super) async fn run(context: &Context<'_>, op: &[&str], link: Link) -> Result<Done, CliError> {
    match op {
        ["list"] => list(link).await,
        ["status"] => status(context, link).await,
        ["rename"] => rename(context, link).await,
        ["remove"] => remove(context, link).await,
        ["reset"] => reset(context, link).await,
        ["sleep-after"] => sleep_after(context, link).await,
        ["screensaver", "show"] => screensaver_show(context, link).await,
        ["screensaver", "set"] => screensaver_set(context, link).await,
        ["screensaver", "clear"] => update(context, link, "screensaver", Value::Null).await,
        ["swipe"] => {
            let on = required_str(context, "state")? == "on";
            update(context, link, "swipeChangesPage", Value::from(on)).await
        }
        ["sleep"] => display_power(context, link, "sleeping").await,
        ["wake"] => display_power(context, link, "awake").await,
        ["flash"] => flash(context, link).await,
        ["backup", "create"] => backup_create(context, link).await,
        ["backup", "inspect"] => backup_inspect(context, link).await,
        ["backup", "restore"] => backup_restore(context, link).await,
        _ => {
            link.close();
            Err(super::unknown_leaf(op))
        }
    }
}

/// `deck device list`: `deck.snapshot`; the inventory text; `--json` prints
/// the snapshot.
async fn list(link: Link) -> Result<Done, CliError> {
    let snapshot = link.call::<general::Snapshot>(&NoParams {}).await;
    link.close();
    let snapshot = snapshot?;
    let value = PlainValue::from_daemon_dto(&snapshot).map_err(CliError::Internal)?;
    rendered(&snapshot, render::inventory(&value))
}

/// The `devices[]` row of `snapshot` for the CLI's `serial`, else the
/// `unknown deck serial: <serial>` refusal.
fn device_row<'a>(snapshot: &'a DeckSnapshot, serial: &str) -> Result<&'a DeviceState, CliError> {
    let id = serial_device_id(serial)?;
    snapshot
        .parts()
        .devices
        .as_slice()
        .iter()
        .find(|device| device.parts().device_id == id)
        .ok_or_else(|| crate::local::device::unknown_serial(serial, &id))
}

/// `deck device status`: `deck.snapshot`; the device's row; the device status
/// text (with the snapshot's session-lock detection); `--json` prints the row.
async fn status(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let serial = required_str(context, "serial")?;
    let snapshot = link.call::<general::Snapshot>(&NoParams {}).await;
    link.close();
    let snapshot = snapshot?;
    let device = device_row(&snapshot, serial)?;
    let row = PlainValue::from_daemon_dto(device).map_err(CliError::Internal)?;
    let lock = PlainValue::from_daemon_dto(&snapshot.parts().status.parts().session_lock)
        .map_err(CliError::Internal)?;
    rendered(device, render::device_status(&row, &lock))
}

/// The object `deck device screensaver show` builds.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ScreensaverView<'a> {
    serial: &'a str,
    display_state: DisplayState,
    sleep_after_minutes: SleepPreset,
    screensaver: &'a ScreensaverSettings,
    inventory_revision: Revision,
}

/// `deck device screensaver show`: `deck.snapshot`; the built object;
/// the screensaver text.
async fn screensaver_show(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let serial = required_str(context, "serial")?;
    let snapshot = link.call::<general::Snapshot>(&NoParams {}).await;
    link.close();
    let snapshot = snapshot?;
    let device = device_row(&snapshot, serial)?.parts();
    let settings = device.settings.parts();
    let view = ScreensaverView {
        serial,
        display_state: device.display.parts().state,
        sleep_after_minutes: settings.sleep_after_minutes,
        screensaver: &settings.screensaver,
        inventory_revision: snapshot.parts().catalog_revision,
    };
    let value = PlainValue::from_daemon_dto(&view).map_err(CliError::Internal)?;
    rendered(&view, render::screensaver(&value))
}

/// `deck device rename`: `deck.device.updateSettings {deviceId:
/// device_id, name}`, no `expectedRevision`; SILENT.
async fn rename(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let params = admit::<UpdateSettings>(object([
        ("deviceId", Value::from(required_str(context, "device_id")?)),
        ("name", Value::from(required_str(context, "name")?)),
    ]))?;
    silent(link.call::<UpdateSettings>(&params).await, link)
}

/// `deck device remove`: `deck.device.remove {deviceId, expectedRevision,
/// confirm}`; SILENT; only the root `--json`.
async fn remove(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let params = admit::<Remove>(object([
        ("deviceId", Value::from(required_str(context, "device_id")?)),
        ("expectedRevision", required_int(context, "revision")?),
        ("confirm", Value::from(context.parsed.flag("confirm"))),
    ]))?;
    silent(link.call::<Remove>(&params).await, link)
}

/// `deck device reset`: `deck.device.reset {deviceId, expectedRevision,
/// confirm}`; SILENT; standard root and leaf `--json` handling.
async fn reset(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let params = admit::<Reset>(object([
        ("deviceId", Value::from(required_str(context, "device_id")?)),
        ("expectedRevision", required_int(context, "revision")?),
        ("confirm", Value::from(context.parsed.flag("confirm"))),
    ]))?;
    silent(link.call::<Reset>(&params).await, link)
}

/// `deck device sleep-after`: `-1` is "when the desktop locks"
/// (`sleepOnLock: true, sleepAfterMinutes: 0`); any other value is
/// `sleepAfterMinutes: minutes, sleepOnLock: false`. deckd
/// admits only the `SleepPreset` values. SILENT.
async fn sleep_after(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let minutes = context
        .parsed
        .int("minutes")
        .ok_or_else(|| CliError::Internal(String::from("missing argument minutes")))?;
    let (sleep, on_lock) = if minutes.as_i64() == Some(-1) {
        (Value::from(0), true)
    } else {
        (super::wire::int(minutes), false)
    };
    let params = admit::<UpdateSettings>(object([
        ("deviceId", device_id_value(context)?),
        ("sleepAfterMinutes", sleep),
        ("sleepOnLock", Value::from(on_lock)),
    ]))?;
    silent(link.call::<UpdateSettings>(&params).await, link)
}

/// `deck device screensaver set`: `[deck.asset.import {path}]` for
/// `--image`, then `deck.device.updateSettings {deviceId, screensaver}` with
/// the patch `{enabled: true, timeoutMinutes, fit, background, source,
/// asset}` (`custom_image` with an asset, else `branding` and `asset: null`).
/// Both requests are admitted before the first is sent:
/// with `--image` the patch is admitted with
/// a placeholder asset that the import's asset then replaces. SILENT.
async fn screensaver_set(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let image = match context.parsed.str("image") {
        Some(image) => Some(admit::<asset::Import>(object([(
            "path",
            path_value(image, Access::Read, context).await?,
        )]))?),
        None => None,
    };
    let asset = if image.is_some() {
        Some(Value::from(format!("asset:{}", "0".repeat(64))))
    } else {
        context.parsed.str("asset").map(Value::from)
    };
    let source = if asset.is_some() {
        "custom_image"
    } else {
        "branding"
    };
    let patch = object([
        ("enabled", Value::from(true)),
        ("timeoutMinutes", required_int(context, "minutes")?),
        (
            "fit",
            Value::from(context.parsed.str("fit").unwrap_or("fit")),
        ),
        (
            "background",
            Value::from(context.parsed.str("background").unwrap_or(Neutral::BLACK)),
        ),
        ("source", Value::from(source)),
        ("asset", asset.unwrap_or(Value::Null)),
    ]);
    let mut params = admit::<UpdateSettings>(object([
        ("deviceId", device_id_value(context)?),
        ("screensaver", Value::Object(patch)),
    ]))?;
    if let Some(image) = image {
        let imported = link.call::<asset::Import>(&image).await?;
        let mut settings = params.into_inner();
        if let Patch::Set(patch) = &mut settings.screensaver {
            patch.asset = Patch::Set(imported.asset.into_parts().asset);
        }
        params =
            AtLeastOne::new(settings).map_err(|error| CliError::Internal(error.to_string()))?;
    }
    silent(link.call::<UpdateSettings>(&params).await, link)
}

/// `deck.device.updateSettings {deviceId, <member>: value}` (`screensaver
/// clear`, `swipe`); SILENT.
async fn update(
    context: &Context<'_>,
    link: Link,
    member: &str,
    value: Value,
) -> Result<Done, CliError> {
    let params = admit::<UpdateSettings>(object([
        ("deviceId", device_id_value(context)?),
        (member, value),
    ]))?;
    silent(link.call::<UpdateSettings>(&params).await, link)
}

/// `deck device sleep` / `wake`: `deck.device.setDisplayPower {deviceId,
/// state}`; SILENT.
async fn display_power(context: &Context<'_>, link: Link, state: &str) -> Result<Done, CliError> {
    let params = admit::<SetDisplayPower>(object([
        ("deviceId", device_id_value(context)?),
        ("state", Value::from(state)),
    ]))?;
    silent(link.call::<SetDisplayPower>(&params).await, link)
}

/// `deck device flash`: `deck.device.flash {deviceId}`; SILENT.
async fn flash(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let params = admit::<Flash>(object([("deviceId", device_id_value(context)?)]))?;
    silent(link.call::<Flash>(&params).await, link)
}

/// `deck device backup create`: `deck.backup.exportDevice {deviceId,
/// path}` (a write destination, 60 s); the device backup text (create).
async fn backup_create(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let params = admit::<ExportDevice>(object([
        ("deviceId", device_id_value(context)?),
        ("path", path(context, "path", Access::Write).await?),
    ]))?;
    let result = link.call::<ExportDevice>(&params).await;
    link.close();
    let result = result?;
    let summary = PlainValue::from_daemon_dto(&result.summary).map_err(CliError::Internal)?;
    let mut text = render::device_backup(&summary, "create", None);
    render::backup_plugin_contents(&mut text, &result.summary.plugin_settings, true);
    rendered(&result, text)
}

/// `deck device backup inspect`: `deck.backup.inspectDevice {deviceId,
/// path}` (60 s); the device backup text (inspect).
async fn backup_inspect(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let params = admit::<InspectDevice>(object([
        ("deviceId", device_id_value(context)?),
        ("path", path(context, "path", Access::Read).await?),
    ]))?;
    let result = link.call::<InspectDevice>(&params).await;
    link.close();
    let result = result?;
    let inspection = PlainValue::from_daemon_dto(&result.inspection).map_err(CliError::Internal)?;
    let revision = inspection.get("catalogRevision").cloned(); // clone: one value of the reply.
    let mut text = render::device_backup(&inspection, "inspect", revision.as_ref());
    if let Some(warning) = render::backup_restore_warning(&result) {
        text.push('\n');
        text.push_str(&warning);
    } else {
        render::backup_plugin_contents(
            &mut text,
            &result.inspection.parts().plugin_settings,
            false,
        );
    }
    rendered(&result, text)
}

/// `deck device backup restore`: inspect first, then
/// `deck.backup.restoreDevice {deviceId, path, expectedRevision,
/// expectedArchiveSha256: <inspection.archiveSha256>, confirm}` with the same
/// `ClientPath`; the device backup text (restore).
async fn backup_restore(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let device_id = device_id_value(context)?;
    let path = path(context, "path", Access::Read).await?;
    let inspect = admit::<InspectDevice>(object([
        // clone: the same values go into both requests.
        ("deviceId", device_id.clone()),
        // clone: likewise.
        ("path", path.clone()),
    ]))?;
    // Both requests are admitted before the first is sent; the inspected
    // digest replaces the placeholder.
    let mut params = admit::<RestoreDevice>(object([
        ("deviceId", device_id),
        ("path", path),
        ("expectedRevision", required_int(context, "revision")?),
        ("expectedArchiveSha256", Value::from("0".repeat(64))),
        ("confirm", Value::from(context.parsed.flag("confirm"))),
    ]))?;
    let inspected = link.call::<InspectDevice>(&inspect).await?;
    let mut notices = Map::new();
    if context.json() {
        let plugins = inspected.inspection.parts().plugin_settings.as_slice();
        if !plugins.is_empty() {
            let labels = inspected.plugin_settings_labels.as_slice();
            let affected = plugins.iter().enumerate().map(|(index, id)| {
                json!({"id": id, "label": labels.get(index).and_then(Option::as_ref)})
            }).collect();
            notices = object([
                ("warning", Value::from(PLUGIN_SETTINGS_RESTORE_WARNING)),
                ("affectedPlugins", Value::Array(affected)),
            ]);
        }
    } else if let Some(warning) = render::backup_restore_warning(&inspected) {
        terminal::stderr_line(&warning);
    }
    params.expected_archive_sha256 = inspected.inspection.into_parts().archive_sha256;
    let result = link.call::<RestoreDevice>(&params).await;
    link.close();
    let result = match result {
        Ok(result) => result,
        Err(error) => return Err(error.with_data(notices)),
    };
    let inspection = PlainValue::from_daemon_dto(&result.inspection).map_err(CliError::Internal)?;
    let revision =
        PlainValue::from_daemon_dto(&result.catalog_revision).map_err(CliError::Internal)?;
    let mut text = render::device_backup(&inspection, "restore", Some(&revision));
    render::backup_plugin_outcomes(&mut text, &result);
    if context.json() {
        rendered(
            &Noticed {
                result: &result,
                notices: &notices,
            },
            text,
        )
    } else {
        rendered(&result, text)
    }
}
