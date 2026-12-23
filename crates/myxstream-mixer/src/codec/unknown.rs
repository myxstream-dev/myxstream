//! Counting the unknown members a document retains: every member
//! of a known record whose name is not in that record's known set. An
//! unknown table counts once, whatever it holds.

use myxstream_core::toml_doc::TomlTable;

use super::fields::{
    CHANNEL_KEYS, CHANNELS, DUCKING, DUCKING_KEYS, EFFECT_KEYS, EFFECTS, KIND, LIMITER,
    LIMITER_KEYS, LOUDNESS, LOUDNESS_KEYS, MIX_KEYS, MIXES, PARAMETERS, ROUTE_KEYS, ROUTES,
};
use crate::model::{EffectKind, parameter_specs};

/// The unknown members inside the `channels`, `mixes` and `routes` records
/// of `table` (not counting `table`'s own members).
pub(super) fn in_lists(table: &TomlTable<'_>) -> usize {
    let mut count = 0;
    for channel in elements(table, CHANNELS) {
        count += channel.unknown_count(CHANNEL_KEYS);
        for effect in elements(&channel, EFFECTS) {
            count += effect.unknown_count(EFFECT_KEYS);
            let kind = effect
                .get_str(KIND)
                .ok()
                .flatten()
                .and_then(EffectKind::parse);
            if let (Some(kind), Some(parameters)) =
                (kind, effect.get_table(PARAMETERS).ok().flatten())
            {
                let names: Vec<&str> = parameter_specs(kind)
                    .iter()
                    .map(|(name, _, _, _)| *name)
                    .collect();
                count += parameters.unknown_count(&names);
            }
        }
    }
    for mix in elements(table, MIXES) {
        count += mix.unknown_count(MIX_KEYS);
        count += sub(&mix, LIMITER, LIMITER_KEYS);
        count += sub(&mix, LOUDNESS, LOUDNESS_KEYS);
    }
    for route in elements(table, ROUTES) {
        count += route.unknown_count(ROUTE_KEYS);
        count += sub(&route, DUCKING, DUCKING_KEYS);
    }
    count
}

fn sub(table: &TomlTable<'_>, key: &str, known: &[&str]) -> usize {
    table
        .get_table(key)
        .ok()
        .flatten()
        .map_or(0, |sub| sub.unknown_count(known))
}

pub(super) fn elements<'a>(table: &TomlTable<'a>, key: &str) -> Vec<TomlTable<'a>> {
    let Some(list) = table.get_tables(key).ok().flatten() else {
        return Vec::new();
    };
    (0..list.len())
        .filter_map(|index| list.get(index).and_then(Result::ok))
        .collect()
}
