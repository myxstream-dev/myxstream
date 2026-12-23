//! Control-surface rows from the model and the
//! device observations. No presentation data.

use myxstream_ipc::dto::audio::model::{ControlRow, OutputState};
use myxstream_ipc::dto::audio::values::{ControlName, TargetId, Unit};
use myxstream_ipc::types::Float;
use myxstream_mixer::backend::DeviceState;
use myxstream_mixer::model::{Cell, Channel, Mix};

use super::{FieldError, member, present};

fn target_id(id: &str, field: &'static str) -> Result<TargetId, FieldError> {
    member(TargetId::new(id), field)
}

fn unit(value: f64, field: &'static str) -> Result<Unit, FieldError> {
    present(Float::new(value), field)
}

/// The `input` row of a channel.
pub(crate) fn input_row(channel: &Channel) -> Result<ControlRow, FieldError> {
    Ok(ControlRow::input(
        target_id(&channel.id, "target")?,
        member(ControlName::new(channel.name.as_str()), "name")?,
        unit(channel.volume, "volume")?,
        channel.muted,
    ))
}

/// The `output` row of a mix. `device` is the attached sink's `WirePlumber`
/// volume and mute, `None` when unreadable; it is consulted only while the
/// mix is attached.
///
/// - virtual-only (`desiredOutput` empty): `virtual`, the master level and
///   mute;
/// - desired but detached: `virtual_output_unavailable`, the master level
///   and mute;
/// - attached, readable: `physical`, the device volume and mute;
/// - attached, unreadable: `physical_output_unavailable`, no volume, the
///   master mute.
pub(crate) fn output_row(
    mix: &Mix,
    device: Option<&DeviceState>,
    monitored: bool,
) -> Result<ControlRow, FieldError> {
    let attached = mix
        .outputs
        .first()
        .map(|output| present(super::observed::node_name(&output.node_name), "device"))
        .transpose()?;
    let (state, muted) = match (attached, device) {
        (None, _) if mix.desired_output.is_empty() => {
            (OutputState::Virtual(unit(mix.volume, "volume")?), mix.muted)
        }
        (None, _) => (
            OutputState::VirtualOutputUnavailable(unit(mix.volume, "volume")?),
            mix.muted,
        ),
        (Some(name), Some(reading)) => (
            OutputState::Physical {
                device: name,
                volume: unit(reading.volume.clamp(0.0, 1.0), "volume")?,
            },
            reading.muted,
        ),
        (Some(name), None) => (
            OutputState::PhysicalOutputUnavailable { device: name },
            mix.muted,
        ),
    };
    Ok(ControlRow::output(
        target_id(&mix.id, "target")?,
        member(ControlName::new(mix.name.as_str()), "name")?,
        state,
        muted,
        monitored,
    ))
}

/// The `mix` row of a channel × mix pair: `<channel name> → <mix name>`,
/// the send's level and mute when `cell` exists, otherwise the
/// `not_routed` row of `control.toggleRoute`.
pub(crate) fn route_row(
    channel: &Channel,
    mix: &Mix,
    cell: Option<&Cell>,
) -> Result<ControlRow, FieldError> {
    let name = format!("{} \u{2192} {}", channel.name, mix.name);
    let send = cell
        .map(|cell| present(Float::new(cell.volume), "volume").map(|level| (level, cell.muted)))
        .transpose()?;
    Ok(ControlRow::mix(
        target_id(&channel.id, "target")?,
        target_id(&mix.id, "target")?,
        member(ControlName::new(name), "name")?,
        send,
    ))
}
