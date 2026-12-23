//! `output device-key`: the narrow command
//! emitted by the generated compositor include.

use myxstream_ipc::dto::audio::device::{self, VolumeKeyAction};
use myxstream_ipc::dto::audio::values::NodeName;

use super::{arg, output_volume::render_json};
use crate::arguments::Parsed;
use crate::connect::Link;
use crate::errors::CliError;

pub(super) async fn run(
    parsed: &Parsed,
    link: &Link,
) -> Result<(Option<String>, Option<(f64, bool)>), CliError> {
    let device = NodeName::new(arg(parsed, "device")?).map_err(|error| {
        CliError::InvalidValue(format!("invalid compositor device name: {error}"))
    })?;
    let action = match arg(parsed, "action")? {
        "raise" => VolumeKeyAction::Raise,
        "lower" => VolumeKeyAction::Lower,
        "raise-precise" => VolumeKeyAction::RaisePrecise,
        "lower-precise" => VolumeKeyAction::LowerPrecise,
        "mute-toggle" => VolumeKeyAction::MuteToggle,
        _ => {
            return Err(CliError::Internal(String::from(
                "unreachable device-key action",
            )));
        }
    };
    let result = link
        .call::<device::KeyAction>(&device::KeyActionParams { device, action })
        .await?;
    let state = match (result.volume, result.muted) {
        (Some(volume), Some(muted)) if result.applied => Some((volume.get(), muted)),
        (None, None) if !result.applied => None,
        _ => {
            return Err(CliError::Internal(String::from(
                "device.keyAction returned inconsistent confirmed state",
            )));
        }
    };
    Ok((render_json(parsed, &result)?, state))
}
