//! Pure reads of the audio mirror that the desk's gestures need: display
//! order, and level and mute per target.

use myxstream_ipc::dto::audio::model::{Channel, Mix};

use super::{LevelTarget, Selection};
use crate::model::audio::AudioModel;

/// The reserved System channel, the desk's first row.
const SYSTEM_ID: &str = "system";

/// The inputs in display order: System first, then the others in daemon
/// order (the projection sorts the same way).
pub(super) fn inputs(model: &AudioModel) -> impl Iterator<Item = &Channel> {
    model
        .channels
        .iter()
        .filter(|row| row.id.as_str() == SYSTEM_ID)
        .chain(
            model
                .channels
                .iter()
                .filter(|row| row.id.as_str() != SYSTEM_ID),
        )
}

/// The input at display row `row`.
pub(super) fn input_at(model: &AudioModel, row: usize) -> Option<&Channel> {
    inputs(model).nth(row)
}

/// The display row of input `id` (System is always first).
pub(super) fn input_row(model: &AudioModel, id: &str) -> Option<usize> {
    inputs(model).position(|row| row.id.as_str() == id)
}

/// The output at column `column`.
pub(super) fn output_at(model: &AudioModel, column: usize) -> Option<&Mix> {
    model.mixes.get(column)
}

/// The column of output `id`.
pub(super) fn output_column(model: &AudioModel, id: &str) -> Option<usize> {
    model.mixes.iter().position(|row| row.id.as_str() == id)
}

/// A daemon unit level (0…1) as the desk's percent, rounded half to even.
#[expect(
    clippy::cast_possible_truncation,
    reason = "the clamped rounded result is an integer in 0..=100"
)]
pub(super) fn percent(value: f64) -> f32 {
    (value.clamp(0.0, 1.0) * 100.0).round_ties_even() as f32
}

/// The output's level: a physical output shows its
/// device's level (an unreadable one reads 100), a virtual one its mix.
fn output_level(model: &AudioModel, mix: &Mix) -> f32 {
    let Some(output) = mix.attached_output.as_ref() else {
        return percent(mix.volume.get());
    };
    model
        .outputs
        .iter()
        .find(|row| row.name == *output)
        .and_then(|row| row.volume)
        .map_or(100.0, |volume| percent(volume.get()))
}

/// Whether the output is muted: the device's state for a physical output,
/// else the mix's.
pub(super) fn output_muted(model: &AudioModel, mix: &Mix) -> bool {
    mix.attached_output
        .as_ref()
        .and_then(|output| model.outputs.iter().find(|row| row.name == *output))
        .and_then(|row| row.muted)
        .unwrap_or(mix.muted)
}

/// Whether `output` is on a physical device: its level goes to the device
/// (not to the mix).
pub(super) fn is_physical(model: &AudioModel, output: &str) -> bool {
    model
        .mixes
        .iter()
        .find(|row| row.id.as_str() == output)
        .is_some_and(|row| row.attached_output.is_some())
}

/// The desired physical node when an Output Channel is currently
/// unattached or its attached row has disappeared.
pub(super) fn unavailable_output_node<'a>(model: &'a AudioModel, output: &str) -> Option<&'a str> {
    let mix = model.mixes.iter().find(|row| row.id.as_str() == output)?;
    let desired = mix.desired_output.as_str();
    if desired.is_empty() {
        return None;
    }
    let attached_present = mix
        .attached_output
        .as_ref()
        .is_some_and(|attached| model.outputs.iter().any(|row| row.name == *attached));
    (!attached_present).then_some(desired)
}

/// Whether the cell `input` → `output` is routed.
pub(super) fn is_routed(model: &AudioModel, input: &str, output: &str) -> bool {
    model
        .routes
        .iter()
        .any(|row| row.channel_id.as_str() == input && row.mix_id.as_str() == output)
}

/// The model's level of `target`, percent; `None` for a missing row or an
/// unrouted cell (no fader exists there).
pub(super) fn target_level(model: &AudioModel, target: &LevelTarget) -> Option<f32> {
    match target {
        LevelTarget::Input(id) => model
            .channels
            .iter()
            .find(|row| row.id.as_str() == id)
            .map(|row| percent(row.volume.get())),
        LevelTarget::Output(id) => model
            .mixes
            .iter()
            .find(|row| row.id.as_str() == id)
            .map(|row| output_level(model, row)),
        LevelTarget::Cell { input, output } => model
            .routes
            .iter()
            .find(|row| row.channel_id.as_str() == input && row.mix_id.as_str() == output)
            .map(|row| percent(row.volume.get())),
    }
}

/// The model's mute of `target`; `None` for a missing row or an unrouted
/// cell (a mute acts on routed cells only).
pub(super) fn target_muted(model: &AudioModel, target: &LevelTarget) -> Option<bool> {
    match target {
        LevelTarget::Input(id) => model
            .channels
            .iter()
            .find(|row| row.id.as_str() == id)
            .map(|row| row.muted),
        LevelTarget::Output(id) => model
            .mixes
            .iter()
            .find(|row| row.id.as_str() == id)
            .map(|row| output_muted(model, row)),
        LevelTarget::Cell { input, output } => model
            .routes
            .iter()
            .find(|row| row.channel_id.as_str() == input && row.mix_id.as_str() == output)
            .map(|row| row.muted),
    }
}

/// Whether a selection's rows still exist: a cell stays selected while its
/// input and output do, routed or not.
pub(super) fn selection_exists(model: &AudioModel, selection: &Selection) -> bool {
    let input = |id: &str| model.channels.iter().any(|row| row.id.as_str() == id);
    let output = |id: &str| model.mixes.iter().any(|row| row.id.as_str() == id);
    match selection {
        Selection::Input(id) => input(id),
        Selection::Output(id) => output(id),
        Selection::Cell {
            input: cell_input,
            output: cell_output,
        } => input(cell_input) && output(cell_output),
    }
}

/// An input's display name, or its id when the row is gone.
pub(super) fn input_name<'m>(model: &'m AudioModel, id: &'m str) -> &'m str {
    model
        .channels
        .iter()
        .find(|row| row.id.as_str() == id)
        .map_or(id, |row| row.name.as_str())
}

/// An output's display name, or its id when the row is gone.
pub(super) fn output_name<'m>(model: &'m AudioModel, id: &'m str) -> &'m str {
    model
        .mixes
        .iter()
        .find(|row| row.id.as_str() == id)
        .map_or(id, |row| row.name.as_str())
}

/// The channel an application is pinned to, or `""` for System.
pub(super) fn channel_for<'m>(model: &'m AudioModel, app: &str) -> &'m str {
    model
        .channels
        .iter()
        .find(|row| row.pins.as_slice().iter().any(|pin| pin.as_str() == app))
        .map_or("", |row| row.id.as_str())
}
