//! `settings get|set`, `output list` and `status`.

use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::audio::{device, mixer, settings};
use serde_json::{Map, Value, json};

use super::{generic, on, rendered, wire};
use crate::arguments::Parsed;
use crate::connect::Link;
use crate::errors::CliError;
use crate::output::Rendered;

/// The `settings set` options in order: (`dest`, group, member).
const SETTINGS: [(&str, &str, &str); 6] = [
    ("follow_default_output", "audio", "followDefaultOutput"),
    ("show_bar_icon", "bar", "showIcon"),
    ("show_mix_name_in_bar", "bar", "showMixName"),
    ("show_level_meter_in_bar", "bar", "showLevelMeter"),
    (
        "pause_playback_on_device_removal",
        "audio",
        "pausePlaybackOnDeviceRemoval",
    ),
    ("device_volume_keys", "audio", "deviceVolumeKeys"),
];

/// `status`: `mixer.status`; the generic dict renderer.
pub(super) async fn status(link: &Link) -> Result<Rendered, CliError> {
    rendered(&link.call::<mixer::Status>(&NoParams {}).await?)
}

/// `output list`: `device.listOutputs`; the generic list renderer over
/// `outputs`.
pub(super) async fn output_list(link: &Link) -> Result<Rendered, CliError> {
    let result = link.call::<device::ListOutputs>(&NoParams {}).await?;
    super::level_rows(&result, &result.outputs)
}

/// `settings get`: `settings.get`. The human text is
/// five flat lines followed by the additive
/// device-key setting; `--json` prints the nested `{revision, settings}`.
pub(super) async fn get(link: &Link) -> Result<Rendered, CliError> {
    let result = link.call::<settings::Get>(&NoParams {}).await?;
    let current = &result.settings;
    let flat = json!({
        "followDefaultOutput": current.audio.follow_default_output,
        "showBarIcon": current.bar.show_icon,
        "showMixNameInBar": current.bar.show_mix_name,
        "showLevelMeterInBar": current.bar.show_level_meter,
        "pausePlaybackOnDeviceRemoval": current.audio.pause_playback_on_device_removal,
        "deviceVolumeKeys": current.audio.device_volume_keys,
    });
    generic(&result, &flat)
}

/// `settings set`: the given options, `on`/`off` → `true`/`false`, none
/// given is refused; `settings.update` carries a group only when one of its
/// options is given (`audio` before `bar`).
pub(super) async fn set(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let mut audio = Map::new();
    let mut bar = Map::new();
    for (dest, group, member) in SETTINGS {
        if let Some(value) = parsed.str(dest) {
            let target = if group == "audio" {
                &mut audio
            } else {
                &mut bar
            };
            target.insert(member.to_owned(), json!(on(value)));
        }
    }
    if audio.is_empty() && bar.is_empty() {
        return Err(CliError::Local(String::from(
            "provide at least one settings option",
        )));
    }
    let mut params = Map::new();
    if !audio.is_empty() {
        params.insert(String::from("audio"), Value::Object(audio));
    }
    if !bar.is_empty() {
        params.insert(String::from("bar"), Value::Object(bar));
    }
    rendered(&wire::send::<settings::Update>(link, Value::Object(params)).await?)
}
