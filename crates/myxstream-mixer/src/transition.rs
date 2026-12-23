//! Dependency-ordered transition planning between mixer models.

use std::cmp::Ordering;
use std::collections::BTreeSet;

use crate::backend::cell_node;
use crate::model::{
    Cell, Channel, EQ_BAND_TYPES, EffectConfig, EffectKind, Mix, MixerModel, round_ties_even,
};

/// One typed operation that an audio adapter can carry out.
#[derive(Clone, Debug, PartialEq)]
pub enum BackendOperation {
    RemoveCell {
        channel_id: String,
        mix_id: String,
    },
    DetachMixOutput(Mix),
    RemoveChannel(String),
    RemoveMix(String),
    ApplyChannel(Channel),
    ApplyMix(Mix),
    SetChannelEffects(Channel),
    SetChannelGain(Channel),
    /// The pre tap only, never the strip fader.
    /// Planned only for a mute-only `channel.update`.
    SetChannelMute(Channel),
    SetChannelSource {
        channel: Channel,
        available_sources: BTreeSet<String>,
    },
    SetMixOutput(Mix),
    SetMixGain(Mix),
    SetMixLimiter {
        before: Mix,
        after: Mix,
    },
    SetMixLoudness {
        before: Mix,
        after: Mix,
    },
    SetMixLoudnessGain {
        mix: Mix,
        gain_db: f64,
    },
    ApplyCell(Cell),
    SetCellSendPoint(Cell),
    SetCellGain(Cell),
    ReconcileCells(BTreeSet<String>),
    RefreshMeterNodes(BTreeSet<String>),
}

impl BackendOperation {
    /// Keep only the transports named by these routes.
    #[must_use]
    pub fn reconcile_cells(cells: &[Cell]) -> Self {
        Self::ReconcileCells(
            cells
                .iter()
                .map(|cell| cell_node(&cell.channel_id, &cell.mix_id))
                .collect(),
        )
    }
}

/// A complete forward plan in safe dependency order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    pub operations: Vec<BackendOperation>,
}

/// Compute the pure host transition plan.
#[must_use]
pub fn transition(
    before: &MixerModel,
    after: &MixerModel,
    available_sources: &BTreeSet<String>,
) -> Plan {
    transition_with_loudness(before, after, available_sources, &|_| true)
}

/// [`transition`], with the 0 dB loudness-controller reset
/// (`SetMixLoudnessGain`) planned only for the mixes whose id `keep`
/// admits: the same operations in the same order as [`transition`]'s plan
/// with the other resets removed. `keep` is a trait object so that this
/// large planner is compiled once, not once per caller's closure.
#[must_use]
#[expect(
    clippy::too_many_lines,
    clippy::float_cmp,
    reason = "owned plan records outlive borrowed snapshots; exact model values drive backend updates"
)]
pub fn transition_with_loudness(
    before: &MixerModel,
    after: &MixerModel,
    available_sources: &BTreeSet<String>,
    keep: &dyn Fn(&str) -> bool,
) -> Plan {
    let channel_id: fn(&Channel) -> &str = |item| item.id.as_str();
    let mix_id: fn(&Mix) -> &str = |item| item.id.as_str();
    let cell_key: fn(&Cell) -> (&str, &str) =
        |item| (item.channel_id.as_str(), item.mix_id.as_str());
    let old_channels = OrderedRows::new(&before.channels, channel_id);
    let new_channels = OrderedRows::new(&after.channels, channel_id);
    let old_mixes = OrderedRows::new(&before.mixes, mix_id);
    let new_mixes = OrderedRows::new(&after.mixes, mix_id);
    let old_cells = OrderedRows::new(&before.cells, cell_key);
    let new_cells = OrderedRows::new(&after.cells, cell_key);
    let changed_channels: BTreeSet<&str> = old_channels
        .iter()
        .filter_map(|(id, old)| {
            new_channels
                .get(id)
                .filter(|new| !same_topology(old, new))
                .map(|_| id)
        })
        .collect();
    let changed_mixes: BTreeSet<&str> = old_mixes
        .iter()
        .filter_map(|(id, old)| {
            new_mixes
                .get(id)
                .filter(|new| mix_topology(old) != mix_topology(new))
                .map(|_| id)
        })
        .collect();
    let cell_topology_changed = |(channel_id, mix_id): (&str, &str)| {
        changed_channels.contains(channel_id) || changed_mixes.contains(mix_id)
    };
    // Operations own their model records because the plan is executed
    // asynchronously after these borrowed before/after snapshots may be gone.
    let mut operations = Vec::new();
    for (key, _, new) in old_cells.matching(&new_cells) {
        if new.is_none() || cell_topology_changed(key) {
            operations.push(BackendOperation::RemoveCell {
                channel_id: key.0.to_owned(),
                mix_id: key.1.to_owned(),
            });
        }
    }
    for (id, old) in old_mixes.iter() {
        if !old.outputs.is_empty()
            && new_mixes
                .get(id)
                .is_some_and(|new| output_name(old) != output_name(new))
        {
            let mut detached = old.to_owned();
            detached.outputs.clear();
            operations.push(BackendOperation::DetachMixOutput(detached));
        }
    }
    for (id, _) in old_channels.iter() {
        if new_channels.get(id).is_none() {
            operations.push(BackendOperation::RemoveChannel(id.to_owned()));
        }
    }
    for (id, _) in old_mixes.iter() {
        if new_mixes.get(id).is_none() {
            operations.push(BackendOperation::RemoveMix(id.to_owned()));
        }
    }
    for (id, channel) in new_channels.iter() {
        if old_channels.get(id).is_none() || changed_channels.contains(id) {
            operations.push(BackendOperation::ApplyChannel(channel.to_owned()));
        }
    }
    for (id, mix) in new_mixes.iter() {
        if old_mixes.get(id).is_none() || changed_mixes.contains(id) {
            operations.push(BackendOperation::ApplyMix(mix.to_owned()));
        }
    }
    for (id, old) in old_channels.iter() {
        let Some(new) = new_channels
            .get(id)
            .filter(|_| !changed_channels.contains(id))
        else {
            continue;
        };
        if old.effects != new.effects || old.boost_db != new.boost_db {
            operations.push(BackendOperation::SetChannelEffects(new.to_owned()));
        }
        if (old.volume, old.muted) != (new.volume, new.muted) {
            operations.push(BackendOperation::SetChannelGain(new.to_owned()));
        }
    }
    for channel in &after.channels {
        if old_channels
            .get(channel.id.as_str())
            .is_none_or(|old| old.source_node != channel.source_node)
        {
            operations.push(BackendOperation::SetChannelSource {
                channel: channel.to_owned(),
                available_sources: available_sources.to_owned(),
            });
        }
    }
    for (id, old) in old_mixes.iter() {
        let Some(new) = new_mixes.get(id).filter(|_| !changed_mixes.contains(id)) else {
            continue;
        };
        let output_moved = output_name(old) != output_name(new);
        let output_changed = (old.outputs.as_slice(), old.desired_output_delay_ms)
            != (new.outputs.as_slice(), new.desired_output_delay_ms);
        if (output_moved && !new.outputs.is_empty()) || (!output_moved && output_changed) {
            operations.push(BackendOperation::SetMixOutput(new.to_owned()));
        }
        if (old.volume, old.muted) != (new.volume, new.muted) {
            operations.push(BackendOperation::SetMixGain(new.to_owned()));
        }
        if old.limiter != new.limiter {
            operations.push(BackendOperation::SetMixLimiter {
                before: old.to_owned(),
                after: new.to_owned(),
            });
        }
        if old.loudness != new.loudness {
            operations.push(BackendOperation::SetMixLoudness {
                before: old.to_owned(),
                after: new.to_owned(),
            });
        }
    }
    for mix in &after.mixes {
        if mix.loudness.is_some() && keep(&mix.id) {
            operations.push(BackendOperation::SetMixLoudnessGain {
                mix: mix.to_owned(),
                gain_db: 0.0,
            });
        }
    }
    for (key, new, old) in new_cells.matching(&old_cells) {
        let Some(old) = old.filter(|_| !cell_topology_changed(key)) else {
            operations.push(BackendOperation::ApplyCell(new.to_owned()));
            continue;
        };
        if old.send_point != new.send_point {
            operations.push(BackendOperation::SetCellSendPoint(new.to_owned()));
        } else if (old.volume, old.muted, old.balance) != (new.volume, new.muted, new.balance) {
            operations.push(BackendOperation::SetCellGain(new.to_owned()));
        }
    }
    operations.push(BackendOperation::reconcile_cells(&after.cells));
    let mut meters = BTreeSet::new();
    for id in changed_channels {
        meters.insert(format!("myxstream_strip_{id}"));
    }
    for id in changed_mixes {
        meters.insert(format!("myxstream_virt_{id}"));
    }
    operations.push(BackendOperation::RefreshMeterNodes(meters));
    Plan { operations }
}

/// Plan one `channel.update` of the channel `target`.
///
/// The plan is [`transition`]'s, with two changes for `target` alone:
/// - when `mute_only` (the request carries `muted` but no `volume`), its mute
///   stage is written with `SetChannelMute` instead of re-writing its strip
///   fader with `SetChannelGain`;
/// - its stage write (`SetChannelGain` or `SetChannelMute`) runs
///   before its `SetChannelEffects`, so a mute never lets a raised
///   boost through first.
///
/// Any other channel's operations are left alone. Profile and other wholesale
/// transitions keep `SetChannelGain` after `SetChannelEffects`,
/// so they call [`transition`] directly.
#[must_use]
pub fn channel_update(
    before: &MixerModel,
    after: &MixerModel,
    available_sources: &BTreeSet<String>,
    target: &str,
    mute_only: bool,
) -> Plan {
    channel_update_with_loudness(before, after, available_sources, target, mute_only, &|_| {
        true
    })
}

/// [`channel_update`], with the loudness resets filtered by `keep` as in
/// [`transition_with_loudness`].
#[must_use]
pub fn channel_update_with_loudness(
    before: &MixerModel,
    after: &MixerModel,
    available_sources: &BTreeSet<String>,
    target: &str,
    mute_only: bool,
    keep: &dyn Fn(&str) -> bool,
) -> Plan {
    let mut plan = transition_with_loudness(before, after, available_sources, keep);
    if mute_only {
        plan.operations = plan
            .operations
            .into_iter()
            .map(|operation| match operation {
                BackendOperation::SetChannelGain(channel) if channel.id == target => {
                    BackendOperation::SetChannelMute(channel)
                }
                other => other,
            })
            .collect();
    }
    stage_before_effects(&mut plan.operations, target);
    plan
}

/// Move `target`'s stage write to just before its
/// `SetChannelEffects`. [`transition`] plans at most one of each per channel.
fn stage_before_effects(operations: &mut Vec<BackendOperation>, target: &str) {
    let effects = operations.iter().position(|operation| {
        matches!(operation, BackendOperation::SetChannelEffects(channel) if channel.id == target)
    });
    let stage = operations.iter().position(|operation| {
        matches!(
            operation,
            BackendOperation::SetChannelGain(channel) | BackendOperation::SetChannelMute(channel)
                if channel.id == target
        )
    });
    if let (Some(effects), Some(stage)) = (effects, stage)
        && effects < stage
    {
        let write = operations.remove(stage);
        operations.insert(effects, write);
    }
}

struct OrderedRows<K, V>(Vec<(K, V)>);

impl<'a, K: Copy + Ord, T> OrderedRows<K, &'a T> {
    fn new(items: &'a [T], key: impl Fn(&'a T) -> K) -> Self {
        // Reverse before the stable sort so deduplication keeps the last row.
        let mut rows: Vec<_> = items.iter().rev().map(|item| (key(item), item)).collect();
        rows.sort_by_key(|&(key, _)| key);
        rows.dedup_by_key(|(key, _)| *key);
        Self(rows)
    }

    fn get(&self, key: K) -> Option<&'a T> {
        let index = self.0.binary_search_by_key(&key, |&(key, _)| key).ok()?;
        self.0.get(index).map(|&(_, item)| item)
    }

    fn iter(&self) -> impl Iterator<Item = (K, &'a T)> {
        self.0.iter().copied()
    }

    fn matching(&self, other: &Self) -> impl Iterator<Item = (K, &'a T, Option<&'a T>)> {
        let mut remaining = other.0.as_slice();
        self.iter().map(move |(key, item)| {
            let matched = loop {
                let Some((&(other_key, other_item), tail)) = remaining.split_first() else {
                    break None;
                };
                match other_key.cmp(&key) {
                    Ordering::Less => remaining = tail,
                    Ordering::Equal => {
                        remaining = tail;
                        break Some(other_item);
                    }
                    Ordering::Greater => break None,
                }
            };
            (key, item, matched)
        })
    }
}

fn output_name(mix: &Mix) -> &str {
    mix.outputs
        .first()
        .map_or("", |item| item.node_name.as_str())
}
fn mix_topology(mix: &Mix) -> (&str, &str, bool, bool) {
    (
        &mix.name,
        &mix.virtual_name,
        mix.limiter.is_some(),
        mix.loudness.is_some(),
    )
}
/// Whether two channels share a graph topology: the same name,
/// and the same effects in order by id and kind, an EQ also by its band
/// count and the types of those bands, each as [`round_ties_even`] gives
/// it. A missing count is 3, as is a negative one; a missing type is 1.
fn same_topology(old: &Channel, new: &Channel) -> bool {
    old.name == new.name
        && old.effects.len() == new.effects.len()
        && old.effects.iter().zip(&new.effects).all(|(old, new)| {
            old.id == new.id
                && old.kind == new.kind
                && (old.kind != EffectKind::Equalizer || same_bands(old, new))
        })
}

/// The EQ part of [`same_topology`].
fn same_bands(old: &EffectConfig, new: &EffectConfig) -> bool {
    let count = band_count(old);
    count == band_count(new)
        && EQ_BAND_TYPES
            .iter()
            .take(count)
            .all(|name| band_type(old, name) == band_type(new, name))
}

fn band_count(effect: &EffectConfig) -> usize {
    usize::try_from(round_ties_even(
        effect.parameters.get("bandCount").copied().unwrap_or(3.0),
    ))
    .unwrap_or(3)
}

fn band_type(effect: &EffectConfig, name: &str) -> i64 {
    round_ties_even(effect.parameters.get(name).copied().unwrap_or(1.0))
}
