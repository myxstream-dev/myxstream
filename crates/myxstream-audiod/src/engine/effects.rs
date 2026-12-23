//! Session-local, revision-fenced effect-chain history.

use std::collections::HashMap;
use std::sync::Arc;

use myxstream_mixer::model::{EffectConfig, MixerModel};

use crate::wire::entity::ChainState;

const MAX_STATES: usize = 64;

#[derive(Clone, Debug, PartialEq)]
struct Timeline {
    states: Vec<Vec<EffectConfig>>,
    cursor: usize,
    revision: u64,
}

impl Timeline {
    fn new(effects: &[EffectConfig], revision: u64) -> Self {
        Self {
            states: vec![effects.to_vec()],
            cursor: 0,
            revision,
        }
    }

    fn state(&self) -> ChainState {
        ChainState {
            revision: self.revision,
            can_undo: self.cursor > 0,
            can_redo: self.cursor + 1 < self.states.len(),
        }
    }
}

/// Each channel's timeline sits behind its own `Arc`, so copying the
/// histories for a candidate snapshot shares every timeline, and an edit
/// makes only the timeline it changes unique.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct EffectHistories {
    channels: HashMap<String, Arc<Timeline>>,
}

impl EffectHistories {
    pub(crate) fn new(model: &MixerModel, revision: u64) -> Self {
        let channels = model
            .channels
            .iter()
            .map(|channel| {
                (
                    channel.id.clone(), // clone: each independent timeline owns its channel key.
                    Arc::new(Timeline::new(&channel.effects, revision)),
                )
            })
            .collect();
        Self { channels }
    }

    pub(crate) fn state(&self, channel_id: &str) -> ChainState {
        self.channels
            .get(channel_id)
            .map_or(ChainState::AT_START, |timeline| timeline.state())
    }

    pub(crate) fn target(&self, channel_id: &str, direction: i8) -> Option<Vec<EffectConfig>> {
        let timeline = self.channels.get(channel_id)?;
        let target = timeline.cursor.checked_add_signed(isize::from(direction))?;
        timeline.states.get(target).cloned()
    }

    pub(crate) fn record(&mut self, channel_id: &str, effects: &[EffectConfig], revision: u64) {
        let Some(timeline) = self.channels.get_mut(channel_id) else {
            self.channels.insert(
                channel_id.to_owned(),
                Arc::new(Timeline::new(effects, revision)),
            );
            return;
        };
        if timeline.states.get(timeline.cursor).map(Vec::as_slice) == Some(effects) {
            return;
        }
        let timeline = Arc::make_mut(timeline);
        timeline.states.truncate(timeline.cursor + 1);
        timeline.states.push(effects.to_vec());
        if timeline.states.len() > MAX_STATES {
            timeline.states.remove(0);
        }
        timeline.cursor = timeline.states.len().saturating_sub(1);
        timeline.revision = revision;
    }

    pub(crate) fn move_cursor(&mut self, channel_id: &str, direction: i8, revision: u64) {
        let Some(timeline) = self.channels.get_mut(channel_id) else {
            return;
        };
        if let Some(cursor) = timeline.cursor.checked_add_signed(isize::from(direction))
            && cursor < timeline.states.len()
        {
            let timeline = Arc::make_mut(timeline);
            timeline.cursor = cursor;
            timeline.revision = revision;
        }
    }

    pub(crate) fn insert(&mut self, channel_id: &str, effects: &[EffectConfig], revision: u64) {
        self.channels.insert(
            channel_id.to_owned(),
            Arc::new(Timeline::new(effects, revision)),
        );
    }

    pub(crate) fn discard(&mut self, channel_id: &str) {
        self.channels.remove(channel_id);
    }

    pub(crate) fn reset_to_model(&mut self, model: &MixerModel, revision: u64) {
        *self = Self::new(model, revision);
    }
}

#[cfg(test)]
mod tests;
