//! The snapshot size: 2 MiB of compact equivalent JSON values for
//! deterministic logical size accounting.
//!
//! The measure is the byte length of the snapshot's **logical** value as
//! compact JSON: every known member with its value (defaults included, so
//! the measure does not depend on which members a file spells out), the
//! present optional records (`limiter`, `loudness`, `ducking`), and every
//! unknown member the stored snapshot keeps (unknown members count
//! toward size limits), matched to its record by id as the writer matches
//! them. Key order does not change a JSON object's length, so nothing is
//! built: known members are counted from the model and unknown ones from
//! the document ([`myxstream_core::toml_doc`]'s JSON size rules). Attached
//! outputs are runtime observations and are not counted.
//!
//! The same function serves the load (each snapshot against its own table)
//! and a write (the new snapshot against the stored one it replaces), so a
//! write that passes the check produces a file whose load passes it too.

use myxstream_core::toml_doc::{TomlTable, json_f64_size, json_i64_size, json_string_size};

use super::fields::{
    BALANCE, BOOST_DB, CEILING_DBTP, CHANNEL_ID, CHANNEL_KEYS, CHANNELS, COLOUR, DESIRED_OUTPUT,
    DUCKING, DUCKING_KEYS, EFFECT_KEYS, EFFECTS, ENABLED, ICON, ID, KIND, LIMITER, LIMITER_KEYS,
    LOUDNESS, LOUDNESS_KEYS, MIX_ID, MIX_KEYS, MIXES, MODE, MUTED, NAME, OUTPUT_DELAY_MS,
    OUTPUT_VOLUME, PARAMETERS, PINS, RELEASE_MS, ROUTE_KEYS, ROUTES, SEND_POINT, SNAPSHOT_KEYS,
    SOURCE_NODE, TARGET_LUFS, THRESHOLD_DBFS, TRIGGER_CHANNEL_ID, TRUE_PEAK, VIRTUAL_NAME, VOLUME,
};
use super::unknown;
use crate::model::{
    Cell, Channel, DuckingConfig, EffectConfig, LimiterConfig, LoudnessConfig, Mix, MixerModel,
    parameter_specs,
};

/// The cap on one snapshot's logical JSON size.
pub const SNAPSHOT_MAX_JSON_BYTES: usize = 2 * 1024 * 1024;

/// The logical compact-JSON size of `snapshot` (see the module
/// documentation). `stored` is the snapshot table whose unknown members the
/// snapshot keeps: the snapshot's own table at load, the replaced one on a
/// save, `None` for a snapshot that has no stored table yet.
#[must_use]
pub fn snapshot_json_size(snapshot: &MixerModel, stored: Option<&TomlTable<'_>>) -> usize {
    let mut object = Object::new(stored, SNAPSHOT_KEYS);
    let channels = elements(stored, CHANNELS);
    object.member(
        CHANNELS,
        array(snapshot.channels.iter().map(|channel| {
            channel_size(channel, find(&channels, |table| has_id(table, &channel.id)))
        })),
    );
    let mixes = elements(stored, MIXES);
    object.member(
        MIXES,
        array(
            snapshot
                .mixes
                .iter()
                .map(|mix| mix_size(mix, find(&mixes, |table| has_id(table, &mix.id)))),
        ),
    );
    let routes = elements(stored, ROUTES);
    object.member(
        ROUTES,
        array(snapshot.cells.iter().map(|route| {
            route_size(
                route,
                find(&routes, |table| {
                    table.get_str(CHANNEL_ID).ok().flatten() == Some(route.channel_id.as_str())
                        && table.get_str(MIX_ID).ok().flatten() == Some(route.mix_id.as_str())
                }),
            )
        })),
    );
    object.size()
}

/// A JSON object being measured: its known members, plus the unknown
/// members of its stored table.
struct Object {
    count: usize,
    bytes: usize,
}

impl Object {
    fn new(stored: Option<&TomlTable<'_>>, known: &[&str]) -> Self {
        let (count, bytes) = stored.map_or((0, 0), |table| table.unknown_json_size(known));
        Self { count, bytes }
    }

    fn member(&mut self, key: &str, value: usize) {
        self.count += 1;
        self.bytes = self
            .bytes
            .saturating_add(json_string_size(key))
            .saturating_add(1)
            .saturating_add(value);
    }

    fn string(&mut self, key: &str, value: &str) {
        self.member(key, json_string_size(value));
    }

    fn float(&mut self, key: &str, value: f64) {
        self.member(key, json_f64_size(value));
    }

    fn integer(&mut self, key: &str, value: i64) {
        self.member(key, json_i64_size(value));
    }

    fn boolean(&mut self, key: &str, value: bool) {
        self.member(key, if value { 4 } else { 5 });
    }

    fn size(&self) -> usize {
        container(self.count, self.bytes)
    }
}

/// Brackets, the members' bytes and the commas between `count` members.
fn container(count: usize, bytes: usize) -> usize {
    bytes
        .saturating_add(2)
        .saturating_add(count.saturating_sub(1))
}

fn array(sizes: impl Iterator<Item = usize>) -> usize {
    let (count, bytes) = sizes.fold((0_usize, 0_usize), |(count, bytes), size| {
        (count + 1, bytes.saturating_add(size))
    });
    container(count, bytes)
}

/// The element tables of the stored array `key`, if readable.
fn elements<'a>(stored: Option<&TomlTable<'a>>, key: &str) -> Vec<TomlTable<'a>> {
    stored.map_or_else(Vec::new, |table| unknown::elements(table, key))
}

fn find<'t, 'a>(
    tables: &'t [TomlTable<'a>],
    matches: impl Fn(&TomlTable<'a>) -> bool,
) -> Option<&'t TomlTable<'a>> {
    tables.iter().find(|table| matches(table))
}

fn has_id(table: &TomlTable<'_>, id: &str) -> bool {
    table.get_str(ID).ok().flatten() == Some(id)
}

fn sub_table<'a>(stored: Option<&TomlTable<'a>>, key: &str) -> Option<TomlTable<'a>> {
    stored.and_then(|table| table.get_table(key).ok().flatten())
}

fn channel_size(channel: &Channel, stored: Option<&TomlTable<'_>>) -> usize {
    let mut object = Object::new(stored, CHANNEL_KEYS);
    object.string(ID, &channel.id);
    object.string(NAME, &channel.name);
    object.string(ICON, &channel.icon);
    object.string(COLOUR, &channel.colour);
    object.member(
        PINS,
        array(channel.pins.iter().map(|pin| json_string_size(pin))),
    );
    object.string(SOURCE_NODE, &channel.source_node);
    object.float(VOLUME, channel.volume);
    object.float(BOOST_DB, channel.boost_db);
    object.boolean(MUTED, channel.muted);
    let effects = elements(stored, EFFECTS);
    object.member(
        EFFECTS,
        array(channel.effects.iter().map(|effect| {
            effect_size(
                effect,
                find(&effects, |table| {
                    has_id(table, &effect.id)
                        && table.get_str(KIND).ok().flatten() == Some(effect.kind.as_str())
                }),
            )
        })),
    );
    object.size()
}

fn effect_size(effect: &EffectConfig, stored: Option<&TomlTable<'_>>) -> usize {
    let mut object = Object::new(stored, EFFECT_KEYS);
    object.string(ID, &effect.id);
    object.string(KIND, effect.kind.as_str());
    object.boolean(ENABLED, effect.enabled);
    let names: Vec<&str> = parameter_specs(effect.kind)
        .iter()
        .map(|(name, _, _, _)| *name)
        .collect();
    let stored_parameters = sub_table(stored, PARAMETERS);
    let mut parameters = Object::new(stored_parameters.as_ref(), &names);
    for (name, value) in &effect.parameters {
        parameters.float(name, *value);
    }
    object.member(PARAMETERS, parameters.size());
    object.size()
}

fn mix_size(mix: &Mix, stored: Option<&TomlTable<'_>>) -> usize {
    let mut object = Object::new(stored, MIX_KEYS);
    object.string(ID, &mix.id);
    object.string(NAME, &mix.name);
    object.string(ICON, &mix.icon);
    object.string(COLOUR, &mix.colour);
    object.float(VOLUME, mix.volume);
    object.boolean(MUTED, mix.muted);
    object.string(DESIRED_OUTPUT, &mix.desired_output);
    object.float(OUTPUT_VOLUME, mix.output_volume);
    object.integer(OUTPUT_DELAY_MS, mix.desired_output_delay_ms);
    object.string(VIRTUAL_NAME, &mix.virtual_name);
    if let Some(limiter) = &mix.limiter {
        object.member(
            LIMITER,
            limiter_size(limiter, sub_table(stored, LIMITER).as_ref()),
        );
    }
    if let Some(loudness) = &mix.loudness {
        object.member(
            LOUDNESS,
            loudness_size(loudness, sub_table(stored, LOUDNESS).as_ref()),
        );
    }
    object.size()
}

fn limiter_size(limiter: &LimiterConfig, stored: Option<&TomlTable<'_>>) -> usize {
    let mut object = Object::new(stored, LIMITER_KEYS);
    object.float(CEILING_DBTP, limiter.ceiling_dbtp);
    object.float(RELEASE_MS, limiter.release_ms);
    object.boolean(TRUE_PEAK, limiter.true_peak);
    object.boolean(ENABLED, limiter.enabled);
    object.size()
}

fn loudness_size(loudness: &LoudnessConfig, stored: Option<&TomlTable<'_>>) -> usize {
    let mut object = Object::new(stored, LOUDNESS_KEYS);
    object.float(TARGET_LUFS, loudness.target_lufs);
    object.string(MODE, loudness.mode.as_str());
    object.size()
}

fn route_size(route: &Cell, stored: Option<&TomlTable<'_>>) -> usize {
    let mut object = Object::new(stored, ROUTE_KEYS);
    object.string(CHANNEL_ID, &route.channel_id);
    object.string(MIX_ID, &route.mix_id);
    object.float(VOLUME, route.volume);
    object.boolean(MUTED, route.muted);
    object.integer(BALANCE, route.balance);
    object.string(SEND_POINT, route.send_point.as_str());
    if let Some(ducking) = &route.ducking {
        object.member(
            DUCKING,
            ducking_size(ducking, sub_table(stored, DUCKING).as_ref()),
        );
    }
    object.size()
}

fn ducking_size(ducking: &DuckingConfig, stored: Option<&TomlTable<'_>>) -> usize {
    use super::fields::{ATTACK_MS, ATTENUATION_DB, HOLD_MS};
    let mut object = Object::new(stored, DUCKING_KEYS);
    object.string(TRIGGER_CHANNEL_ID, &ducking.trigger_channel_id);
    object.boolean(ENABLED, ducking.enabled);
    object.float(THRESHOLD_DBFS, ducking.threshold_dbfs);
    object.float(ATTENUATION_DB, ducking.attenuation_db);
    object.integer(ATTACK_MS, ducking.attack_ms);
    object.integer(HOLD_MS, ducking.hold_ms);
    object.integer(RELEASE_MS, ducking.release_ms);
    object.size()
}
