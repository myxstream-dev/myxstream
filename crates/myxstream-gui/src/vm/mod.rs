//! Pure projections the shell uses: the header context of
//! each desk and the store-problem list behind the store-problem banner. Screen view
//! models (`vm::audio`, `vm::control`) belong to their screen units.

pub mod audio;
pub mod control;
pub mod effects;
pub mod meters;
pub mod settings;

use myxstream_ipc::dto::audio::model::AudioStoreStatus;
use myxstream_ipc::dto::deck::device::DeviceState;
use myxstream_ipc::dto::deck::status::DeckStoreStatus;
use myxstream_ipc::types::{StoreState, StoreStatus};

use crate::model::audio::AudioModel;
use crate::model::deck::DeckModel;

/// The Audio Desk header context: "audiod unavailable", else "audiod
/// connected · N device(s)", N being the physical sinks.
///
/// The sample rate and quantum are not part of it: the wire has no such
/// members.
#[must_use]
pub fn header_context(audio: &AudioModel, connected: bool) -> String {
    if !connected {
        return "audiod unavailable".to_owned();
    }
    format!(
        "audiod connected · {}",
        plural(audio.outputs.len(), "device")
    )
}

/// The Control Desk header context: "deckd
/// unavailable · devices —" while disconnected, else "deckd connected · N
/// device(s)" counting connected physical decks, deduplicated by serial.
#[must_use]
pub fn deck_header_context(deck: &DeckModel) -> String {
    match connected_physical_devices(deck) {
        None => "deckd unavailable · devices —".to_owned(),
        Some(count) => format!(
            "deckd connected · {count} {}",
            if count == 1 { "device" } else { "devices" }
        ),
    }
}

/// The header context's accessible description.
#[must_use]
pub fn deck_header_description(deck: &DeckModel) -> String {
    if connected_physical_devices(deck).is_none() {
        "Physical device count unavailable.".to_owned()
    } else {
        deck_header_context(deck)
    }
}

/// The connected device count shown by the Control Desk header. It
/// includes on-screen virtual decks in the same inventory as hardware.
fn connected_physical_devices(deck: &DeckModel) -> Option<usize> {
    if !deck.is_connected() {
        return None;
    }
    let mut serials: Vec<&str> = deck
        .devices
        .iter()
        .map(DeviceState::parts)
        .filter(|device| device.connected)
        .map(|device| device.serial.as_str())
        .filter(|serial| !serial.is_empty())
        .collect();
    serials.sort_unstable();
    serials.dedup();
    Some(serials.len())
}

/// `count` and `singular`, the noun pluralised unless the count is one.
fn plural(count: usize, singular: &str) -> String {
    if count == 1 {
        format!("{count} {singular}")
    } else {
        format!("{count} {singular}s")
    }
}

/// The daemon that reported a store problem.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum StoreDaemon {
    /// audiod (`mixer.snapshot.persistence`, `store.changed`).
    Audiod,
    /// deckd (`DeckStatus.storeProblems`, `deck.changed`).
    Deckd,
}

/// One non-`armed` store for the store-problem banner.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoreProblem {
    /// Who reported it.
    pub daemon: StoreDaemon,
    /// The status.
    pub status: StoreStatus,
}

/// Which links are connected; a disconnected daemon contributes nothing.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct LinksConnected {
    /// The audio link.
    pub audio: bool,
    /// The deck link.
    pub deck: bool,
}

/// The problem list: every non-`armed` status of the
/// connected daemons, `failed` before `durability_uncertain`, then audiod
/// before deckd, then `StoreName` order.
#[must_use]
pub fn store_problems(
    audio: &AudioModel,
    deck: &DeckModel,
    connected: LinksConnected,
) -> Vec<StoreProblem> {
    let mut problems: Vec<StoreProblem> = Vec::new();
    if connected.audio {
        problems.extend(
            audio
                .persistence
                .iter()
                .map(AudioStoreStatus::get)
                .filter(|status| status.state() != StoreState::Armed)
                .map(|status| StoreProblem {
                    daemon: StoreDaemon::Audiod,
                    // clone: the banner owns its rows apart from the model.
                    status: status.clone(),
                }),
        );
    }
    if connected.deck
        && let Some(status) = &deck.status
    {
        problems.extend(
            status
                .parts()
                .store_problems
                .as_slice()
                .iter()
                .map(DeckStoreStatus::get)
                .filter(|status| status.state() != StoreState::Armed)
                .map(|status| StoreProblem {
                    daemon: StoreDaemon::Deckd,
                    // clone: the banner owns its rows apart from the model.
                    status: status.clone(),
                }),
        );
    }
    problems.sort_by_key(|problem| {
        (
            state_rank(problem.status.state()),
            problem.daemon,
            // `StoreName` derives its order from its variant table.
            problem.status.store(),
        )
    });
    problems
}

/// deckd's `moreStoreProblems` while the deck link is connected: added to
/// the entries after the first to give the banner's `+N more`.
#[must_use]
pub fn more_store_problems(deck: &DeckModel, connected: LinksConnected) -> u64 {
    if !connected.deck {
        return 0;
    }
    deck.status.as_ref().map_or(0, |status| {
        // `Int(0…8)`: never negative.
        u64::try_from(status.parts().more_store_problems.get()).unwrap_or(0)
    })
}

const fn state_rank(state: StoreState) -> u8 {
    match state {
        StoreState::Failed => 0,
        StoreState::DurabilityUncertain => 1,
        StoreState::Armed => 2,
    }
}

#[cfg(test)]
mod tests;
