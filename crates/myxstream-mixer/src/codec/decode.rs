//! TOML → model for the `channels`, `mixes` and `routes` of `mixer.toml`
//! and of each profile snapshot. Absent optional
//! members take their defaults; a present member of the wrong type, an
//! unknown enum value or a missing required member fails the load. Each
//! record is checked as soon as it is decoded, so the first failing record
//! in document order decides the reason (never a partial model).

use indexmap::IndexMap;
use myxstream_core::limits::SEND_LEVEL_MAX;
use myxstream_core::toml_doc::{LoadReason, TomlLoadError, TomlTable, TomlTables};

use super::check::{Checker, MAX_PINS, check_references, fail, join};
use super::fields::{
    ATTACK_MS, ATTENUATION_DB, BALANCE, BOOST_DB, CEILING_DBTP, CHANNEL_ID, CHANNELS, COLOUR,
    DEFAULT_CHANNEL_ICON, DEFAULT_MIX_ICON, DESIRED_OUTPUT, DUCKING, EFFECTS, ENABLED, HOLD_MS,
    ICON, ID, KIND, LIMITER, LOUDNESS, MIX_ID, MIXES, MODE, MONITORED, MUTED, NAME,
    OUTPUT_DELAY_MS, OUTPUT_VOLUME, PARAMETERS, PINS, RELEASE_MS, ROUTES, SEND_POINT, SOURCE_NODE,
    TARGET_LUFS, THRESHOLD_DBFS, TRIGGER_CHANNEL_ID, TRUE_PEAK, VIRTUAL_NAME, VOLUME,
    default_virtual_name,
};
use crate::model::{
    Cell, Channel, DuckingConfig, EffectConfig, EffectKind, LimiterConfig, LoudnessConfig,
    LoudnessMode, MAX_CELLS, MAX_CHANNELS, MAX_EFFECTS, MAX_MIXES, Mix, MixerModel,
    SYSTEM_CHANNEL_ID, SendPoint, parameter_specs,
};

/// The swatch tie used for the System channel of a file without `channels`:
/// fixed, so a load is a pure function of the bytes and the colour is the
/// same on every start. Only a genuine first run (no file) uses the caller's
/// injected tie.
pub(super) const ABSENT_CHANNELS_TIE: usize = 0;

/// Decodes and checks the three lists of `table` (the `mixer.toml` root or
/// a profile snapshot). An absent `channels` is the System channel only,
/// with the [`ABSENT_CHANNELS_TIE`] swatch.
///
/// With `references` the references are checked too; the profiles codec
/// checks them after every profile's records instead.
pub(super) fn decode_lists(
    table: &TomlTable<'_>,
    references: bool,
) -> Result<MixerModel, TomlLoadError> {
    let mut checker = Checker::default();
    let mut model = MixerModel::default();
    match table.get_tables(CHANNELS)? {
        None => {
            model.channels = MixerModel::first_run(ABSENT_CHANNELS_TIE).channels;
            for (index, channel) in model.channels.iter().enumerate() {
                checker.channel(channel, &|| {
                    join(table.path(), &format!("{CHANNELS}[{index}]"))
                })?;
            }
        }
        Some(list) => {
            model.channels = decode_list(&list, MAX_CHANNELS, |element| {
                let channel = decode_channel(element)?;
                checker.channel(&channel, &|| element.path().to_owned())?;
                Ok(channel)
            })?;
        }
    }
    if let Some(list) = table.get_tables(MIXES)? {
        model.mixes = decode_list(&list, MAX_MIXES, |element| {
            let mix = decode_mix(element)?;
            checker.mix(&mix, &|| element.path().to_owned())?;
            Ok(mix)
        })?;
    }
    if let Some(list) = table.get_tables(ROUTES)? {
        model.cells = decode_list(&list, MAX_CELLS, |element| {
            let route = decode_route(element)?;
            checker.route(&route, &|| element.path().to_owned())?;
            Ok(route)
        })?;
    }
    if references {
        check_references(&model, table.path())?;
    }
    Ok(model)
}

/// Route members whose stored spelling was clamped while decoding. These
/// are rewritten in the in-memory document so the next save persists the
/// compatibility repair without disturbing unrelated members.
pub(super) fn route_volume_repairs(
    table: &TomlTable<'_>,
    model: &MixerModel,
) -> Result<Vec<usize>, TomlLoadError> {
    let Some(routes) = table.get_tables(ROUTES)? else {
        return Ok(Vec::new());
    };
    let mut repairs = Vec::new();
    for index in 0..routes.len() {
        let Some(route) = routes.get(index) else {
            break;
        };
        let route = route?;
        if let Some(stored) = route.get_float(VOLUME)?
            && model
                .cells
                .get(index)
                .is_some_and(|cell| cell.volume.to_bits() != stored.to_bits())
        {
            repairs.push(index);
        }
    }
    Ok(repairs)
}

/// The System channel holds no pins. Takes the pins a
/// stored `system` row carries out of `model` and returns them, in stored
/// order; the caller drops them from the document too and reports them.
pub(super) fn take_system_pins(model: &mut MixerModel) -> Vec<String> {
    model
        .channels
        .iter_mut()
        .find(|channel| channel.id == SYSTEM_CHANNEL_ID)
        .map(|channel| std::mem::take(&mut channel.pins))
        .unwrap_or_default()
}

/// `model` with `pins` back on its System row: the model as the document
/// stores it, so a write from it to `model` removes exactly those pins.
pub(super) fn with_system_pins(model: &MixerModel, pins: &[String]) -> MixerModel {
    let mut stored = model.clone(); // clone: the stored image differs from the kept model in one row.
    if let Some(system) = stored
        .channels
        .iter_mut()
        .find(|channel| channel.id == SYSTEM_CHANNEL_ID)
    {
        system.pins = pins.to_vec();
    }
    stored
}

/// Decodes every element of `list` in order, after checking its count.
fn decode_list<T>(
    list: &TomlTables<'_>,
    max: usize,
    mut decode: impl FnMut(&TomlTable<'_>) -> Result<T, TomlLoadError>,
) -> Result<Vec<T>, TomlLoadError> {
    if list.len() > max {
        return Err(fail(LoadReason::Bounds, list.path().to_owned()));
    }
    let mut items = Vec::with_capacity(list.len());
    for index in 0..list.len() {
        let Some(element) = list.get(index) else {
            break;
        };
        items.push(decode(&element?)?);
    }
    Ok(items)
}

fn required_str<'a>(table: &TomlTable<'a>, key: &str) -> Result<&'a str, TomlLoadError> {
    table.get_str(key)?.ok_or_else(|| table.invalid(key))
}

fn str_or<'a>(
    table: &TomlTable<'a>,
    key: &str,
    default: &'a str,
) -> Result<&'a str, TomlLoadError> {
    Ok(table.get_str(key)?.unwrap_or(default))
}

fn float_or(table: &TomlTable<'_>, key: &str, default: f64) -> Result<f64, TomlLoadError> {
    Ok(table.get_float(key)?.unwrap_or(default))
}

fn bool_or(table: &TomlTable<'_>, key: &str, default: bool) -> Result<bool, TomlLoadError> {
    Ok(table.get_bool(key)?.unwrap_or(default))
}

fn integer_or(table: &TomlTable<'_>, key: &str, default: i64) -> Result<i64, TomlLoadError> {
    Ok(table.get_integer(key)?.unwrap_or(default))
}

fn decode_channel(table: &TomlTable<'_>) -> Result<Channel, TomlLoadError> {
    let id = required_str(table, ID)?;
    let mut channel = Channel::new(id, str_or(table, NAME, id)?);
    str_or(table, ICON, DEFAULT_CHANNEL_ICON)?.clone_into(&mut channel.icon);
    str_or(table, COLOUR, "")?.clone_into(&mut channel.colour);
    if let Some(pins) = table.get_strings(PINS)? {
        if pins.len() > MAX_PINS {
            return Err(table.invalid(PINS));
        }
        for index in 0..pins.len() {
            if let Some(pin) = pins.get(index) {
                channel.pins.push(pin?.to_owned());
            }
        }
    }
    str_or(table, SOURCE_NODE, "")?.clone_into(&mut channel.source_node);
    channel.volume = float_or(table, VOLUME, 1.0)?;
    channel.boost_db = float_or(table, BOOST_DB, 0.0)?;
    channel.muted = bool_or(table, MUTED, false)?;
    if let Some(effects) = table.get_tables(EFFECTS)? {
        channel.effects = decode_list(&effects, MAX_EFFECTS, decode_effect)?;
    }
    Ok(channel)
}

fn decode_effect(table: &TomlTable<'_>) -> Result<EffectConfig, TomlLoadError> {
    let id = required_str(table, ID)?;
    let kind = EffectKind::parse(required_str(table, KIND)?).ok_or_else(|| table.invalid(KIND))?;
    let enabled = bool_or(table, ENABLED, true)?;
    let stored = table.get_table(PARAMETERS)?;
    let mut parameters = IndexMap::with_capacity(parameter_specs(kind).len());
    for (name, _, _, default) in parameter_specs(kind) {
        let value = match &stored {
            Some(stored) => float_or(stored, name, *default)?,
            None => *default,
        };
        parameters.insert((*name).to_owned(), value);
    }
    Ok(EffectConfig {
        id: id.to_owned(),
        kind,
        enabled,
        parameters,
    })
}

fn decode_mix(table: &TomlTable<'_>) -> Result<Mix, TomlLoadError> {
    let id = required_str(table, ID)?;
    let name = str_or(table, NAME, id)?;
    let mut mix = Mix::new(id, name);
    str_or(table, ICON, DEFAULT_MIX_ICON)?.clone_into(&mut mix.icon);
    str_or(table, COLOUR, "")?.clone_into(&mut mix.colour);
    mix.volume = float_or(table, VOLUME, 1.0)?;
    mix.muted = bool_or(table, MUTED, false)?;
    // Compatibility only: the product persists no Hardware volume target,
    // but a mixer file may still carry the member and must load. Type-check
    // and deliberately ignore it.
    let _retired_monitored = bool_or(table, MONITORED, false)?;
    str_or(table, DESIRED_OUTPUT, "")?.clone_into(&mut mix.desired_output);
    mix.output_volume = float_or(table, OUTPUT_VOLUME, 1.0)?;
    mix.desired_output_delay_ms = integer_or(table, OUTPUT_DELAY_MS, 0)?;
    mix.virtual_name = match table.get_str(VIRTUAL_NAME)? {
        Some(text) => text.to_owned(),
        None => default_virtual_name(name),
    };
    if let Some(limiter) = table.get_table(LIMITER)? {
        let defaults = LimiterConfig::default();
        mix.limiter = Some(LimiterConfig {
            ceiling_dbtp: float_or(&limiter, CEILING_DBTP, defaults.ceiling_dbtp)?,
            release_ms: float_or(&limiter, RELEASE_MS, defaults.release_ms)?,
            true_peak: bool_or(&limiter, TRUE_PEAK, defaults.true_peak)?,
            enabled: bool_or(&limiter, ENABLED, defaults.enabled)?,
        });
    }
    if let Some(loudness) = table.get_table(LOUDNESS)? {
        let defaults = LoudnessConfig::default();
        let mode = match loudness.get_str(MODE)? {
            None => LoudnessMode::Off,
            Some(text) => LoudnessMode::parse(text).ok_or_else(|| loudness.invalid(MODE))?,
        };
        mix.loudness = Some(LoudnessConfig {
            target_lufs: float_or(&loudness, TARGET_LUFS, defaults.target_lufs)?,
            mode,
        });
    }
    // Attached outputs are runtime observations, never decoded.
    Ok(mix)
}

fn decode_route(table: &TomlTable<'_>) -> Result<Cell, TomlLoadError> {
    let mut route = Cell::new(
        required_str(table, CHANNEL_ID)?,
        required_str(table, MIX_ID)?,
    );
    route.volume = float_or(table, VOLUME, SEND_LEVEL_MAX)?.clamp(0.0, SEND_LEVEL_MAX);
    route.muted = bool_or(table, MUTED, false)?;
    route.balance = integer_or(table, BALANCE, 0)?;
    route.send_point = match table.get_str(SEND_POINT)? {
        None => SendPoint::Post,
        Some(text) => SendPoint::parse(text).ok_or_else(|| table.invalid(SEND_POINT))?,
    };
    if let Some(ducking) = table.get_table(DUCKING)? {
        let mut config = DuckingConfig::new(required_str(&ducking, TRIGGER_CHANNEL_ID)?);
        config.enabled = bool_or(&ducking, ENABLED, config.enabled)?;
        config.threshold_dbfs = float_or(&ducking, THRESHOLD_DBFS, config.threshold_dbfs)?;
        config.attenuation_db = float_or(&ducking, ATTENUATION_DB, config.attenuation_db)?;
        config.attack_ms = integer_or(&ducking, ATTACK_MS, config.attack_ms)?;
        config.hold_ms = integer_or(&ducking, HOLD_MS, config.hold_ms)?;
        config.release_ms = integer_or(&ducking, RELEASE_MS, config.release_ms)?;
        route.ducking = Some(config);
    }
    Ok(route)
}
