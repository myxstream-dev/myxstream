//! Model → TOML for the three lists of `mixer.toml` and of a profile
//! snapshot, as an in-place edit of the loaded document (writers
//! mutate known members, never rebuild the document).
//!
//! The writer diffs the new model against the model the document decoded
//! to, and touches only what differs:
//! - a kept record (same id; for effects also the same kind; for routes the
//!   same `(channel_id, mix_id)`) stays in place with its comments and
//!   unknown members, and only its changed members are written, so an
//!   absent member still at its default stays absent;
//! - a new record is written complete, every known member explicit;
//! - a removed record goes, its header comments kept by the document layer;
//! - attached outputs are runtime observations and are never written.
//!
//! `old == None` writes a fresh table (a new file or a new profile).

use myxstream_core::toml_doc::{TomlScalar, TomlTableMut, TomlWriteError};

use super::fields::{
    ATTACK_MS, ATTENUATION_DB, BALANCE, BOOST_DB, CEILING_DBTP, CHANNEL_ID, CHANNELS, COLOUR,
    DESIRED_OUTPUT, DUCKING, EFFECTS, ENABLED, HOLD_MS, ICON, ID, KIND, LIMITER, LOUDNESS, MIX_ID,
    MIXES, MODE, MUTED, NAME, OUTPUT_DELAY_MS, OUTPUT_VOLUME, PARAMETERS, PINS, RELEASE_MS, ROUTES,
    SEND_POINT, SOURCE_NODE, TARGET_LUFS, THRESHOLD_DBFS, TRIGGER_CHANNEL_ID, TRUE_PEAK,
    VIRTUAL_NAME, VOLUME, default_virtual_name,
};
use crate::model::{
    Cell, Channel, DuckingConfig, EffectConfig, LimiterConfig, LoudnessConfig, Mix, MixerModel,
};

/// Writes `new`'s lists into `table`, whose content decoded to `old`.
pub(super) fn write_lists(
    table: &mut TomlTableMut<'_>,
    old: Option<&MixerModel>,
    new: &MixerModel,
) -> Result<(), TomlWriteError> {
    write_list(
        table,
        CHANNELS,
        old.map(|model| model.channels.as_slice()),
        &new.channels,
        true,
        |old, new| old.id == new.id,
        write_channel,
    )?;
    write_list(
        table,
        MIXES,
        old.map(|model| model.mixes.as_slice()),
        &new.mixes,
        false,
        |old, new| old.id == new.id,
        write_mix,
    )?;
    write_list(
        table,
        ROUTES,
        old.map(|model| model.cells.as_slice()),
        &new.cells,
        false,
        |old, new| old.channel_id == new.channel_id && old.mix_id == new.mix_id,
        write_route,
    )
}

/// Persists route-volume compatibility clamps without rewriting any other
/// member of the loaded records.
pub(super) fn write_route_volume_repairs(
    table: &mut TomlTableMut<'_>,
    model: &MixerModel,
    repairs: &[usize],
) -> Result<(), TomlWriteError> {
    if repairs.is_empty() {
        return Ok(());
    }
    let plan: Vec<Option<usize>> = (0..model.cells.len()).map(Some).collect();
    let mut routes = table.tables(ROUTES, &plan)?;
    for index in repairs {
        let route = model.cells.get(*index).ok_or(TomlWriteError::InvalidPlan)?;
        let mut stored = routes.get(*index).ok_or(TomlWriteError::InvalidPlan)?;
        stored.set(VOLUME, TomlScalar::Float(route.volume))?;
    }
    Ok(())
}

/// Reconciles the array of tables `key` from `old` to `new`.
///
/// `old` describes the file's elements only when the member is present; an
/// absent member decoded to its default, so every element is then new. A
/// list whose absent default is not empty (`channels`) is written as an
/// explicit `key = []` when it becomes empty.
pub(super) fn write_list<T: PartialEq>(
    table: &mut TomlTableMut<'_>,
    key: &str,
    old: Option<&[T]>,
    new: &[T],
    empty_needs_member: bool,
    same: impl Fn(&T, &T) -> bool,
    write: impl Fn(&mut TomlTableMut<'_>, Option<&T>, &T) -> Result<(), TomlWriteError>,
) -> Result<(), TomlWriteError> {
    if old == Some(new) {
        return Ok(());
    }
    let stored = if table.contains(key) {
        old.unwrap_or_default()
    } else {
        &[]
    };
    if new.is_empty() {
        if empty_needs_member {
            table.clear_tables(key)?;
        } else if table.contains(key) {
            table.tables(key, &[])?;
        }
        return Ok(());
    }
    let plan: Vec<Option<usize>> = new
        .iter()
        .map(|item| stored.iter().position(|old| same(old, item)))
        .collect();
    let mut elements = table.tables(key, &plan)?;
    for (index, (item, slot)) in new.iter().zip(&plan).enumerate() {
        let previous = slot.and_then(|old| stored.get(old));
        if previous == Some(item) {
            continue;
        }
        // The plan made exactly `new.len()` elements; a missing one is a
        // defect, reported so the document is poisoned rather than left out
        // of step with the model.
        let mut element = elements.get(index).ok_or(TomlWriteError::InvalidPlan)?;
        write(&mut element, previous, item)?;
    }
    Ok(())
}

/// Writes `new` where it differs from `old` (everything when `old` is
/// `None`).
pub(super) fn put_str(
    table: &mut TomlTableMut<'_>,
    key: &str,
    old: Option<&str>,
    new: &str,
) -> Result<(), TomlWriteError> {
    if old != Some(new) {
        table.set(key, TomlScalar::String(new))?;
    }
    Ok(())
}

fn put_f64(
    table: &mut TomlTableMut<'_>,
    key: &str,
    old: Option<f64>,
    new: f64,
) -> Result<(), TomlWriteError> {
    if old != Some(new) {
        table.set(key, TomlScalar::Float(new))?;
    }
    Ok(())
}

fn put_i64(
    table: &mut TomlTableMut<'_>,
    key: &str,
    old: Option<i64>,
    new: i64,
) -> Result<(), TomlWriteError> {
    if old != Some(new) {
        table.set(key, TomlScalar::Integer(new))?;
    }
    Ok(())
}

fn put_bool(
    table: &mut TomlTableMut<'_>,
    key: &str,
    old: Option<bool>,
    new: bool,
) -> Result<(), TomlWriteError> {
    if old != Some(new) {
        table.set(key, TomlScalar::Bool(new))?;
    }
    Ok(())
}

fn write_channel(
    table: &mut TomlTableMut<'_>,
    old: Option<&Channel>,
    new: &Channel,
) -> Result<(), TomlWriteError> {
    put_str(table, ID, old.map(|o| o.id.as_str()), &new.id)?;
    put_str(table, NAME, old.map(|o| o.name.as_str()), &new.name)?;
    put_str(table, ICON, old.map(|o| o.icon.as_str()), &new.icon)?;
    put_str(table, COLOUR, old.map(|o| o.colour.as_str()), &new.colour)?;
    if old.map(|o| &o.pins) != Some(&new.pins) {
        table.set_strings(PINS, &new.pins)?;
    }
    put_str(
        table,
        SOURCE_NODE,
        old.map(|o| o.source_node.as_str()),
        &new.source_node,
    )?;
    put_f64(table, VOLUME, old.map(|o| o.volume), new.volume)?;
    put_f64(table, BOOST_DB, old.map(|o| o.boost_db), new.boost_db)?;
    put_bool(table, MUTED, old.map(|o| o.muted), new.muted)?;
    write_list(
        table,
        EFFECTS,
        old.map(|o| o.effects.as_slice()),
        &new.effects,
        false,
        |old, new| old.id == new.id && old.kind == new.kind,
        write_effect,
    )
}

fn write_effect(
    table: &mut TomlTableMut<'_>,
    old: Option<&EffectConfig>,
    new: &EffectConfig,
) -> Result<(), TomlWriteError> {
    put_str(table, ID, old.map(|o| o.id.as_str()), &new.id)?;
    put_str(table, KIND, old.map(|o| o.kind.as_str()), new.kind.as_str())?;
    put_bool(table, ENABLED, old.map(|o| o.enabled), new.enabled)?;
    if old.map(|o| &o.parameters) == Some(&new.parameters) {
        return Ok(());
    }
    let mut parameters = table.table_or_insert(PARAMETERS)?;
    for (name, value) in &new.parameters {
        let previous = old.and_then(|o| o.parameters.get(name).copied());
        put_f64(&mut parameters, name, previous, *value)?;
    }
    Ok(())
}

fn write_mix(
    table: &mut TomlTableMut<'_>,
    old: Option<&Mix>,
    new: &Mix,
) -> Result<(), TomlWriteError> {
    put_str(table, ID, old.map(|o| o.id.as_str()), &new.id)?;
    put_str(table, NAME, old.map(|o| o.name.as_str()), &new.name)?;
    put_str(table, ICON, old.map(|o| o.icon.as_str()), &new.icon)?;
    put_str(table, COLOUR, old.map(|o| o.colour.as_str()), &new.colour)?;
    put_f64(table, VOLUME, old.map(|o| o.volume), new.volume)?;
    put_bool(table, MUTED, old.map(|o| o.muted), new.muted)?;
    put_str(
        table,
        DESIRED_OUTPUT,
        old.map(|o| o.desired_output.as_str()),
        &new.desired_output,
    )?;
    put_f64(
        table,
        OUTPUT_VOLUME,
        old.map(|o| o.output_volume),
        new.output_volume,
    )?;
    put_i64(
        table,
        OUTPUT_DELAY_MS,
        old.map(|o| o.desired_output_delay_ms),
        new.desired_output_delay_ms,
    )?;
    // An absent `virtual_name` follows the name, so it is written
    // when it changes, and also when a rename would move the default away
    // from it.
    let follows_default =
        !table.contains(VIRTUAL_NAME) && new.virtual_name == default_virtual_name(&new.name);
    if old.map(|o| o.virtual_name.as_str()) != Some(new.virtual_name.as_str()) || !follows_default {
        put_str(table, VIRTUAL_NAME, None, &new.virtual_name)?;
    }
    write_optional(
        table,
        LIMITER,
        old.and_then(|o| o.limiter.as_ref()),
        new.limiter.as_ref(),
        write_limiter,
    )?;
    write_optional(
        table,
        LOUDNESS,
        old.and_then(|o| o.loudness.as_ref()),
        new.loudness.as_ref(),
        write_loudness,
    )
}

/// Writes an `Optional<T>` sub-table: removed when it becomes absent,
/// created complete when it appears (`old` is `None` both for a new record
/// and for a record without the sub-table), edited member by member
/// otherwise.
fn write_optional<T: PartialEq>(
    table: &mut TomlTableMut<'_>,
    key: &str,
    old: Option<&T>,
    new: Option<&T>,
    write: impl Fn(&mut TomlTableMut<'_>, Option<&T>, &T) -> Result<(), TomlWriteError>,
) -> Result<(), TomlWriteError> {
    if old == new {
        return Ok(());
    }
    match new {
        None => {
            table.remove(key)?;
        }
        Some(new) => {
            let mut sub = table.table_or_insert(key)?;
            write(&mut sub, old, new)?;
        }
    }
    Ok(())
}

fn write_limiter(
    table: &mut TomlTableMut<'_>,
    old: Option<&LimiterConfig>,
    new: &LimiterConfig,
) -> Result<(), TomlWriteError> {
    put_f64(
        table,
        CEILING_DBTP,
        old.map(|o| o.ceiling_dbtp),
        new.ceiling_dbtp,
    )?;
    put_f64(table, RELEASE_MS, old.map(|o| o.release_ms), new.release_ms)?;
    put_bool(table, TRUE_PEAK, old.map(|o| o.true_peak), new.true_peak)?;
    put_bool(table, ENABLED, old.map(|o| o.enabled), new.enabled)
}

fn write_loudness(
    table: &mut TomlTableMut<'_>,
    old: Option<&LoudnessConfig>,
    new: &LoudnessConfig,
) -> Result<(), TomlWriteError> {
    put_f64(
        table,
        TARGET_LUFS,
        old.map(|o| o.target_lufs),
        new.target_lufs,
    )?;
    put_str(table, MODE, old.map(|o| o.mode.as_str()), new.mode.as_str())
}

fn write_route(
    table: &mut TomlTableMut<'_>,
    old: Option<&Cell>,
    new: &Cell,
) -> Result<(), TomlWriteError> {
    put_str(
        table,
        CHANNEL_ID,
        old.map(|o| o.channel_id.as_str()),
        &new.channel_id,
    )?;
    put_str(table, MIX_ID, old.map(|o| o.mix_id.as_str()), &new.mix_id)?;
    put_f64(table, VOLUME, old.map(|o| o.volume), new.volume)?;
    put_bool(table, MUTED, old.map(|o| o.muted), new.muted)?;
    put_i64(table, BALANCE, old.map(|o| o.balance), new.balance)?;
    put_str(
        table,
        SEND_POINT,
        old.map(|o| o.send_point.as_str()),
        new.send_point.as_str(),
    )?;
    write_optional(
        table,
        DUCKING,
        old.and_then(|o| o.ducking.as_ref()),
        new.ducking.as_ref(),
        write_ducking,
    )
}

fn write_ducking(
    table: &mut TomlTableMut<'_>,
    old: Option<&DuckingConfig>,
    new: &DuckingConfig,
) -> Result<(), TomlWriteError> {
    put_str(
        table,
        TRIGGER_CHANNEL_ID,
        old.map(|o| o.trigger_channel_id.as_str()),
        &new.trigger_channel_id,
    )?;
    put_bool(table, ENABLED, old.map(|o| o.enabled), new.enabled)?;
    put_f64(
        table,
        THRESHOLD_DBFS,
        old.map(|o| o.threshold_dbfs),
        new.threshold_dbfs,
    )?;
    put_f64(
        table,
        ATTENUATION_DB,
        old.map(|o| o.attenuation_db),
        new.attenuation_db,
    )?;
    put_i64(table, ATTACK_MS, old.map(|o| o.attack_ms), new.attack_ms)?;
    put_i64(table, HOLD_MS, old.map(|o| o.hold_ms), new.hold_ms)?;
    put_i64(table, RELEASE_MS, old.map(|o| o.release_ms), new.release_ms)
}
