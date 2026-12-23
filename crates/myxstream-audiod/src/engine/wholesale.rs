//! Runtime preparation shared by wholesale mixer replacements.
//!
//! A stored mixer/profile snapshot has no attached outputs. This module
//! rebuilds those runtime observations and the exact graph transition before
//! the engine commits either replacement (`profile.load` or
//! `store.restoreBackup`).

use std::collections::BTreeSet;
use std::sync::Arc;

use myxstream_mixer::backend::{AppStream, Sink};
use myxstream_mixer::model::MixerModel;
use myxstream_mixer::transition::{Plan, transition};

use super::{DeviceChange, canonical_stream_rows};
use crate::wire;

#[derive(Debug)]
pub(super) struct Prepared {
    pub(super) model: Arc<MixerModel>,
    pub(super) forward: Plan,
    pub(super) rollback: Plan,
    pub(super) streams: Vec<AppStream>,
    pub(super) stream_rows: Vec<super::PublishedStream>,
    pub(super) device_changes: Vec<DeviceChange>,
}

pub(super) fn prepare(
    current: &MixerModel,
    mut target: MixerModel,
    sinks: &[Sink],
    available_sources: &BTreeSet<String>,
    streams: Vec<AppStream>,
) -> Prepared {
    let available_sinks: BTreeSet<String> = sinks
        .iter()
        .filter(|sink| wire::observed::attachable(&sink.name))
        .map(|sink| sink.name.clone()) // clone: the transition owns available sink names.
        .collect();
    for mix in &mut target.mixes {
        mix.outputs.clear();
    }
    target.reattach_outputs(&available_sinks);
    let stream_rows = canonical_stream_rows(&target, &streams).0;
    let device_changes = output_owner_changes(current, &target, sinks);
    Prepared {
        forward: transition(current, &target, available_sources),
        rollback: transition(&target, current, available_sources),
        model: Arc::new(target),
        streams,
        stream_rows,
        device_changes,
    }
}

fn output_owner_changes(
    before: &MixerModel,
    after: &MixerModel,
    sinks: &[Sink],
) -> Vec<DeviceChange> {
    sinks
        .iter()
        .filter(|sink| owner(before, &sink.name) != owner(after, &sink.name))
        .map(|sink| DeviceChange {
            name: sink.name.clone(), // clone: the commit owns its device notification.
            description: Some(sink.description.clone()), // clone: the notification owns display text.
            state: Some(myxstream_mixer::backend::DeviceState {
                volume: sink.volume,
                muted: sink.muted,
            }),
            removed: false,
            input: false,
        })
        .collect()
}

fn owner<'a>(model: &'a MixerModel, name: &str) -> Option<&'a str> {
    model
        .mixes
        .iter()
        .find(|mix| {
            mix.outputs
                .first()
                .is_some_and(|output| output.node_name == name)
        })
        .map(|mix| mix.id.as_str())
}

#[cfg(test)]
mod tests;
