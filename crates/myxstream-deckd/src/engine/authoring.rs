//! Per-profile D5 session state and real-wire budget admission.

use crate::wire::wire_invariant;

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, OnceLock};

use myxstream_core::values::Id;
use myxstream_deck_model::codec::deck_state::{Catalog, Layout};
use myxstream_ipc::codec::to_vec;
use myxstream_ipc::dto::deck::authoring::{
    AuthoringResult, AuthoringState, AuthoringStateParts, HistoryEntry, HistoryMode, ProfileState,
    SessionState, SessionStateParts,
};
use myxstream_ipc::dto::deck::common::{AuthoringHead, DeviceId, ProfileDigest};
use myxstream_ipc::dto::deck::values::{HistoryCount, HistoryId, HistoryStack};
use myxstream_ipc::types::{BoundedVec, Count, Digest, Id as WireId, Revision, UniqueVec};

use crate::error::DeckError;
use crate::wire;

pub(super) const HISTORY_LIMIT: usize = 50;

/// One in-memory history entry. Layout bytes are never persisted.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct HistorySnapshot {
    pub(crate) source_draft_revision: Revision,
    pub(crate) layout: Arc<Layout>,
    pub(crate) base_revision: Revision,
    pub(crate) live: bool,
}

/// One profile's in-memory editing state.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Session {
    pub(crate) draft_revision: Revision,
    pub(crate) draft: Option<Layout>,
    pub(crate) base_revision: Option<Revision>,
    pub(crate) undo: Vec<HistorySnapshot>,
    pub(crate) redo: Vec<HistorySnapshot>,
}

impl Session {
    pub(crate) fn push_undo(
        &mut self,
        layout: Layout,
        base_revision: Revision,
        live: bool,
    ) -> Result<(), DeckError> {
        push_history(
            &mut self.undo,
            HistorySnapshot {
                source_draft_revision: self.draft_revision,
                layout: Arc::new(layout),
                base_revision,
                live,
            },
        );
        self.redo.retain(|entry| !live && entry.live);
        self.bump()
    }

    pub(crate) fn bump(&mut self) -> Result<(), DeckError> {
        self.draft_revision = self
            .draft_revision
            .checked_add(1)
            .ok_or(DeckError::RevisionExhausted)?;
        Ok(())
    }

    #[must_use]
    pub(crate) fn is_dirty(&self) -> bool {
        self.draft.is_some()
    }
}

pub(super) fn push_history(entries: &mut Vec<HistorySnapshot>, entry: HistorySnapshot) {
    if entries.len() == HISTORY_LIMIT {
        // Keep the newest entry of the other mode when trimming a full history.
        let keep_first = entries.iter().rposition(|older| older.live != entry.live) == Some(0);
        entries.remove(usize::from(keep_first));
    }
    entries.push(entry);
}

fn count_layout(layout: &Layout) -> (usize, usize, usize) {
    let pages = layout.pages.len();
    let controls = layout
        .pages
        .iter()
        .map(|page| {
            page.keys.iter().filter(|slot| slot.is_some()).count()
                + page.dials.iter().filter(|slot| slot.is_some()).count()
        })
        .sum();
    (pages, controls, layout.unplaced.len())
}

fn history(
    entries: &[HistorySnapshot],
    stack: HistoryStack,
) -> Result<BoundedVec<HistoryEntry, 0, 50>, DeckError> {
    let mut rows = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().rev().enumerate() {
        let (pages, controls, unplaced) = count_layout(&entry.layout);
        let index = u8::try_from(index).map_err(|_| internal_wire())?;
        rows.push(HistoryEntry {
            history_id: HistoryId::new(stack, index).ok_or_else(internal_wire)?,
            source_draft_revision: entry.source_draft_revision,
            mode: if entry.live {
                HistoryMode::Live
            } else {
                HistoryMode::Draft
            },
            page_count: history_count(pages)?,
            control_count: history_count(controls)?,
            unplaced_count: history_count(unplaced)?,
        });
    }
    BoundedVec::new(rows)
        .map_err(|error| wire_invariant("history", "HistoryEntry[]", error.reason(), None))
}

fn history_count(value: usize) -> Result<HistoryCount, DeckError> {
    i64::try_from(value)
        .ok()
        .and_then(HistoryCount::new)
        .ok_or_else(internal_wire)
}

pub(super) fn session_dto(
    profile: &myxstream_deck_model::codec::deck_state::Profile,
    session: Option<&Session>,
    window: bool,
) -> Result<SessionState, DeckError> {
    let Some(session) = session else {
        return SessionState::new(SessionStateParts {
            draft_revision: Revision::ZERO,
            draft: None,
            base_revision: None,
            stale: false,
            undo: BoundedVec::new(Vec::new())
                .map_err(|error| wire_invariant("session_dto", "undo", error.reason(), None))?,
            redo: BoundedVec::new(Vec::new())
                .map_err(|error| wire_invariant("session_dto", "redo", error.reason(), None))?,
        })
        .map_err(|error| wire_invariant("session_dto", "SessionState", error.reason(), None));
    };
    let committed = stored_revision(profile.revision)?;
    SessionState::new(SessionStateParts {
        draft_revision: session.draft_revision,
        draft: session
            .draft
            .as_ref()
            .map(|draft| wire::layout(draft, window))
            .transpose()
            .map_err(|_| internal_wire())?,
        base_revision: session.base_revision,
        stale: session.draft.is_some() && session.base_revision != Some(committed),
        undo: history(&session.undo, HistoryStack::Undo)?,
        redo: history(&session.redo, HistoryStack::Redo)?,
    })
    .map_err(|error| wire_invariant("session_dto", "SessionState", error.reason(), None))
}

pub(super) fn profile_dto(
    id: &Id,
    profile: &myxstream_deck_model::codec::deck_state::Profile,
    session: Option<&Session>,
    window: bool,
) -> Result<ProfileState, DeckError> {
    let stored = wire::profile_state(id, profile, window)
        .map_err(|_| DeckError::Internal("stored profile does not fit profile DTO"))?;
    let mut parts = stored.into_parts();
    parts.session = session_dto(profile, session, window)?;
    ProfileState::new(parts)
        .map_err(|error| wire_invariant("profile_dto", "ProfileState", error.reason(), None))
}

pub(super) fn check_session_budgets(
    catalog: &Catalog,
    sessions: &BTreeMap<Id, BTreeMap<Id, Session>>,
    touched_device: Option<&Id>,
) -> Result<BTreeMap<Id, usize>, DeckError> {
    let mut measured = BTreeMap::new();
    for (device_id, collection) in &catalog.state().collections {
        if touched_device.is_some_and(|touched| touched != device_id) {
            continue;
        }
        let window = has_window(catalog, device_id);
        let mut dto = wire::authoring_state(device_id, catalog.revision(), collection, window)
            .map_err(|_| DeckError::Internal("committed collection does not fit authoring DTO"))?
            .into_parts();
        let device_sessions = sessions.get(device_id);
        let profiles = collection
            .profile_order
            .iter()
            .filter_map(|id| collection.profiles.get(id).map(|profile| (id, profile)))
            .map(|(id, profile)| {
                profile_dto(
                    id,
                    profile,
                    device_sessions.and_then(|sessions| sessions.get(id)),
                    window,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        dto.profiles = BoundedVec::new(profiles).map_err(|_| DeckError::TooManyProfiles)?;
        let state =
            myxstream_ipc::dto::deck::authoring::AuthoringState::new(dto).map_err(|error| {
                wire_invariant(
                    "check_session_budgets",
                    "AuthoringState",
                    error.reason(),
                    None,
                )
            })?;
        let bytes =
            to_vec(&state).map_err(|_| DeckError::Internal("authoring DTO encoding failed"))?;
        if bytes.len() > wire::MAX_AUTHORING_STATE_BYTES {
            return Err(DeckError::AuthoringTooLarge);
        }
        measured.insert(device_id.clone(), bytes.len()); // clone: the cache owns the measured device identity.
    }
    Ok(measured)
}

fn stored_revision(
    revision: myxstream_deck_model::codec::values::Revision,
) -> Result<Revision, DeckError> {
    u64::try_from(revision.get())
        .ok()
        .and_then(Count::new)
        .ok_or(DeckError::RevisionExhausted)
}

/// Whether the device's pages carry the Neo Infobar slot.
fn has_window(catalog: &Catalog, device_id: &Id) -> bool {
    catalog
        .state()
        .devices
        .get(device_id)
        .is_some_and(myxstream_deck_model::codec::deck_state::Device::has_window)
}

const fn internal_wire() -> DeckError {
    DeckError::Internal("admitted authoring state does not fit its wire DTO")
}

pub(crate) fn catalog_revision(catalog: &Catalog) -> Result<Revision, DeckError> {
    stored_revision(catalog.revision())
}

pub(crate) fn state_dto(
    snapshot: &super::Snapshot,
    device_id: &Id,
    filter: Option<&[WireId]>,
) -> Result<AuthoringState, DeckError> {
    if !snapshot.catalog.state().devices.contains_key(device_id) {
        return Err(DeckError::UnknownDeck(DeviceId::new(device_id.clone()))); // clone: the device DTO owns its identity independently of stored state.
    }
    let revision = snapshot.revision;
    let catalog_revision = catalog_revision(&snapshot.catalog)?;
    let Some(collection) = snapshot.catalog.state().collections.get(device_id) else {
        if filter.is_some_and(|ids| !ids.is_empty()) {
            return Err(DeckError::NotPrepared);
        }
        return AuthoringState::new(AuthoringStateParts {
            revision,
            device_id: DeviceId::new(device_id.clone()), // clone: the device DTO owns its identity independently of stored state.
            catalog_revision,
            collection: None,
            profiles: BoundedVec::new(Vec::new()).map_err(|_| DeckError::TooManyProfiles)?,
        })
        .map_err(|error| wire_invariant("state_dto", "AuthoringState", error.reason(), None));
    };
    let window = has_window(&snapshot.catalog, device_id);
    let mut parts =
        wire::authoring_state(device_id, snapshot.catalog.revision(), collection, window)
            .map_err(|_| internal_wire())?
            .into_parts();
    parts.revision = revision;
    let requested = filter.map(|ids| ids.iter().collect::<Vec<_>>());
    if let Some(requested) = &requested
        && let Some(unknown) = requested
            .iter()
            .find(|id| !collection.profiles.contains_key(**id))
    {
        return Err(DeckError::UnknownProfile((*unknown).clone())); // clone: the profile DTO owns its identity independently of the catalog snapshot.
    }
    let sessions = snapshot.sessions.get(device_id);
    parts.profiles = BoundedVec::new(
        collection
            .profile_order
            .iter()
            .filter(|id| requested.as_ref().is_none_or(|wanted| wanted.contains(id)))
            .filter_map(|id| collection.profiles.get(id).map(|profile| (id, profile)))
            .map(|(id, profile)| {
                profile_dto(
                    id,
                    profile,
                    sessions.and_then(|values| values.get(id)),
                    window,
                )
            })
            .collect::<Result<Vec<_>, _>>()?,
    )
    .map_err(|_| DeckError::TooManyProfiles)?;
    AuthoringState::new(parts)
        .map_err(|error| wire_invariant("state_dto", "AuthoringState", error.reason(), None))
}

/// The authoring heads of one snapshot, each built on first use.
///
/// A head reads only the catalogue (its devices, the device's collection and
/// `catalogRevision`) and that device's sessions, so the reply, N4 and
/// `deck.snapshot` of one snapshot share one build. A clone starts empty
/// because a cloned snapshot is usually edited next;
/// `Snapshot::with_revision` shares the memo for the clones that change
/// nothing a head reads. Only successful builds are kept.
#[derive(Default)]
pub(super) struct HeadMemo(Arc<OnceLock<BTreeMap<Id, OnceLock<AuthoringHead>>>>);

impl HeadMemo {
    /// The same memo, for a snapshot with the same catalogue and sessions.
    pub(super) fn share(&self) -> Self {
        Self(Arc::clone(&self.0)) // clone: both snapshots read the same heads.
    }

    /// The cell for `device_id`, laid out from the snapshot's devices on
    /// first use; `None` for a device the catalogue does not know.
    fn cell<'a>(
        &'a self,
        snapshot: &super::Snapshot,
        device_id: &Id,
    ) -> Option<&'a OnceLock<AuthoringHead>> {
        self.0
            .get_or_init(|| {
                snapshot
                    .catalog
                    .state()
                    .devices
                    .keys()
                    // clone: the memo owns its device keys.
                    .map(|device| (device.clone(), OnceLock::new()))
                    .collect()
            })
            .get(device_id)
    }
}

impl Clone for HeadMemo {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl fmt::Debug for HeadMemo {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("HeadMemo").finish_non_exhaustive()
    }
}

pub(crate) fn head(snapshot: &super::Snapshot, device_id: &Id) -> Result<AuthoringHead, DeckError> {
    memoised_head(snapshot, device_id, || {
        head_from_state(
            device_id,
            &state_dto(snapshot, device_id, None)?.into_parts(),
        )
    })
}

/// `snapshot`'s memoised head of `device_id`, or `build`'s, kept on success.
fn memoised_head(
    snapshot: &super::Snapshot,
    device_id: &Id,
    build: impl FnOnce() -> Result<AuthoringHead, DeckError>,
) -> Result<AuthoringHead, DeckError> {
    let Some(cell) = snapshot.heads.cell(snapshot, device_id) else {
        return build();
    };
    if let Some(head) = cell.get() {
        return Ok(head.clone()); // clone: the memo keeps its head for the snapshot's other readers.
    }
    let head = build()?;
    Ok(cell.get_or_init(|| head).clone()) // clone: the memo keeps its head for the snapshot's other readers.
}

/// The head of `device_id` from its complete (unfiltered) state DTO.
pub(super) fn head_from_state(
    device_id: &Id,
    state: &AuthoringStateParts,
) -> Result<AuthoringHead, DeckError> {
    let Some(collection) = state.collection.as_ref() else {
        return Ok(AuthoringHead {
            device_id: DeviceId::new(device_id.clone()), // clone: the device DTO owns its identity independently of stored state.
            catalog_revision: state.catalog_revision,
            prepared: false,
            selected_profile_id: None,
            live_profile_id: None,
            live_page_id: None,
            context_digest: None,
            profiles: BoundedVec::new(Vec::new()).map_err(|_| DeckError::TooManyProfiles)?,
        });
    };
    let context_value =
        serde_json::to_value(&collection.parts().context).map_err(|_| internal_wire())?;
    let context_digest = myxstream_core::ids::canonical_digest_owned(context_value)
        .ok()
        .and_then(|text| Digest::new(text).ok())
        .ok_or_else(internal_wire)?;
    let mut digests = Vec::with_capacity(state.profiles.as_slice().len());
    for profile in state.profiles.as_slice() {
        let value = serde_json::to_value(profile).map_err(|_| internal_wire())?;
        let digest = myxstream_core::ids::canonical_digest_owned(value)
            .ok()
            .and_then(|text| Digest::new(text).ok())
            .ok_or_else(internal_wire)?;
        digests.push(ProfileDigest {
            id: profile.parts().id.clone(), // clone: the profile DTO owns its identity independently of the catalog snapshot.
            digest,
        });
    }
    Ok(AuthoringHead {
        device_id: DeviceId::new(device_id.clone()), // clone: the device DTO owns its identity independently of stored state.
        catalog_revision: state.catalog_revision,
        prepared: true,
        selected_profile_id: collection.parts().selected_profile_id.clone(), // clone: the profile DTO owns its identity independently of the catalog snapshot.
        live_profile_id: collection.parts().live_profile_id.clone(), // clone: the profile DTO owns its identity independently of the catalog snapshot.
        live_page_id: collection.parts().live_page_id.clone(), // clone: the wire layout owns its page identity independently of stored state.
        context_digest: Some(context_digest),
        profiles: BoundedVec::new(digests).map_err(|_| DeckError::TooManyProfiles)?,
    })
}

pub(crate) fn result(
    commit: &super::CommitResult,
    device_id: &Id,
) -> Result<AuthoringResult, DeckError> {
    let full = state_dto(&commit.after, device_id, None)?.into_parts();
    let window = has_window(&commit.after.catalog, device_id);
    let collection = commit.after.catalog.state().collections.get(device_id);
    let sessions = commit.after.sessions.get(device_id);
    let profiles = commit
        .effects
        .profiles
        .iter()
        .filter_map(|id| {
            collection
                .and_then(|value| value.profiles.get(id))
                .map(|profile| (id, profile))
        })
        .map(|(id, profile)| {
            profile_dto(id, profile, sessions.and_then(|rows| rows.get(id)), window)
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(AuthoringResult {
        revision: commit.after.revision,
        changed: commit.changed,
        head: memoised_head(&commit.after, device_id, || {
            head_from_state(device_id, &full)
        })?,
        collection: full.collection,
        profiles: BoundedVec::new(profiles).map_err(|_| DeckError::TooManyProfiles)?,
        removed_profile_ids: UniqueVec::new(commit.effects.removed_profiles.clone()) // clone: the profile DTO owns its identity independently of the catalog snapshot.
            .map_err(|_| DeckError::TooManyProfiles)?,
        needs_setup_control_ids: commit.effects.needs_setup_control_ids.clone(), // clone: the reply owns the setup disclosures.
        created: commit.effects.created.clone(), // clone: the encoded reply must own data borrowed from the committed snapshot.
    })
}

#[cfg(test)]
mod impl_tests;
