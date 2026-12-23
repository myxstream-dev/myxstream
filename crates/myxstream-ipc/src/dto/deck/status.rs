//! `DeckStatus`: deckd's HID backend, audio peer link, session
//! lock, theme and store health, carried by `deck.snapshot` and
//! `deck.changed`.

use serde::{Deserialize, Deserializer, Serialize};

use super::values::{DeckStore, checked, ensure, violation};
use crate::codec::reject;
use crate::error::Reason;
use crate::types::{BoundedVec, Count, Digest, Int, StoreState, StoreStatus, ValueError, nullable};

/// The HID backend state.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendState {
    /// `stopped`.
    Stopped,
    /// `starting`.
    Starting,
    /// `discovering`.
    Discovering,
    /// `ready`.
    Ready,
    /// `error`.
    Error,
    /// `unavailable`.
    Unavailable,
    /// `stopping`.
    Stopping,
}

/// The HID backend's problem; OS detail goes to the log.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendProblem {
    /// "A Stream Deck could not be opened".
    OpenFailed,
    /// "A Stream Deck update failed".
    WriteFailed,
    /// "Stream Deck access is unavailable on this system".
    LibraryUnavailable,
}

/// `DeckStatus.backend`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Backend {
    /// The backend state.
    pub state: BackendState,
    /// The problem, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub problem: Option<BackendProblem>,
}

/// The audio peer link.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioLinkState {
    /// `connected`.
    Connected,
    /// `disconnected`: "Audio Desk is disconnected".
    Disconnected,
    /// `incompatible`: "Audio Desk needs a matching update".
    Incompatible,
    /// `unavailable`: "Audio feedback is unavailable".
    Unavailable,
    /// `unconfirmed`: "Audio operation unconfirmed; it will not be retried".
    Unconfirmed,
    /// `invalid_response`.
    InvalidResponse,
}

/// `DeckStatus.audio`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct AudioLink {
    /// The peer link state.
    pub link: AudioLinkState,
}

/// Why session-lock detection reports what it does, seam-neutral.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LockReason {
    /// `none`.
    None,
    /// `not_configured`.
    NotConfigured,
    /// `no_desktop_session`.
    NoDesktopSession,
    /// `ipc_error`.
    IpcError,
    /// `unsupported`.
    Unsupported,
}

/// `DeckStatus.sessionLock`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SessionLock {
    /// Whether lock detection works.
    pub available: bool,
    /// Whether the desktop is locked, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub locked: Option<bool>,
    /// Why.
    pub reason: LockReason,
}

/// A `StoreStatus` of one of deckd's twelve stores.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct DeckStoreStatus(StoreStatus);

impl DeckStoreStatus {
    /// The status, if its store is deckd's.
    ///
    /// # Errors
    ///
    /// Returns `bad_format` for another daemon's store.
    pub fn new(status: StoreStatus) -> Result<Self, ValueError> {
        match DeckStore::of(status.store()) {
            Some(_) => Ok(Self(status)),
            None => Err(violation(Reason::BadFormat)),
        }
    }

    /// The store.
    #[must_use]
    pub fn store(&self) -> DeckStore {
        // `new` admitted only deckd stores.
        DeckStore::of(self.0.store()).unwrap_or(DeckStore::DeckState)
    }

    /// The status.
    #[must_use]
    pub const fn get(&self) -> &StoreStatus {
        &self.0
    }
}

impl<'de> Deserialize<'de> for DeckStoreStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let status = StoreStatus::deserialize(deserializer)?;
        Self::new(status).map_err(|error| reject(error.reason()))
    }
}

/// The members of a [`DeckStatus`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeckStatusParts {
    /// The HID backend.
    pub backend: Backend,
    /// The audio peer link.
    pub audio: AudioLink,
    /// Session-lock detection.
    pub session_lock: SessionLock,
    /// The deck palette digest; a change recolours faces and previews.
    pub theme_digest: Digest,
    /// Whether deckd's skin source follows desktop theme inputs.
    pub desktop_theme: bool,
    /// Whether every deck follows the desktop theme palette.
    pub follow_theme: bool,
    /// Non-armed stores: `failed` before `durability_uncertain`, then in
    /// `StoreName` order (≤ 2).
    pub store_problems: BoundedVec<DeckStoreStatus, 0, 2>,
    /// Further non-armed stores not listed (≤ 9).
    pub more_store_problems: Int<0, 9>,
    /// Physical decks ignored because 64 are known.
    pub ignored_devices: Count,
}

fn check_status(parts: &DeckStatusParts) -> Result<(), ValueError> {
    let problems = parts.store_problems.as_slice();
    let rank = |status: &DeckStoreStatus| {
        let state = match status.get().state() {
            StoreState::Failed => 0,
            StoreState::DurabilityUncertain => 1,
            StoreState::Armed => 2,
        };
        (state, status.get().store())
    };
    let ordered = problems
        .windows(2)
        .all(|pair| matches!(pair, [first, second] if rank(first) < rank(second)));
    ensure(
        problems
            .iter()
            .all(|status| status.get().state() != StoreState::Armed)
            && ordered
            && (parts.more_store_problems.get() == 0 || problems.len() == 2),
    )
}

checked! {
    /// deckd's status (`DeckStatus`; ≤ 50,316 B): store problems
    /// are non-armed deckd stores, unique and ordered; more are counted only
    /// once two are listed.
    #[derive(Eq)]
    pub struct DeckStatus(DeckStatusParts) = check_status;
}
