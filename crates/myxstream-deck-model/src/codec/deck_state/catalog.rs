//! Catalogue admission, cached encoding and preparation for persistence.

use std::collections::BTreeMap;
use std::sync::Arc;

use myxstream_core::values::Id;

use super::{
    Control, ControlRoot, DECK_STATE_MAX_BYTES, DeckState, LoadError, LoadReason,
    MAX_COLLECTION_BYTES, Revision, SlotKind, encode, ensure_commit_decode_budget, recovery,
};

/// Where a top-level stored control sits, for [`LoadChecks::check_control`].
#[derive(Clone, Copy, Debug)]
pub struct ControlSite<'a> {
    /// The device (and collection).
    pub device_id: &'a Id,
    /// The profile.
    pub profile_id: &'a Id,
    /// The page (an unplaced row's `page_id`).
    pub page_id: &'a Id,
    /// The slot row.
    pub kind: SlotKind,
    /// The slot index (an unplaced row's `index`).
    pub index: usize,
    /// Whether the control is an unplaced row's.
    pub unplaced: bool,
}

/// deckd's part of the `deck_state` load, which
/// this Tier 0 crate cannot run itself: the provider
/// rules need the action catalogue and the wire budgets need the
/// ipc DTOs. [`Decoded::admit`] runs both; nothing else turns a decoded
/// catalogue into one that may be persisted.
pub trait LoadChecks {
    /// Canonicalises narrowly declared stored compatibility values before
    /// provider validation and persistence.
    fn normalise_control(&self, _site: &ControlSite<'_>, _control: &mut Control) {}

    /// The provider rules for one stored top-level control with its
    /// children, gestures and bank (built-in settings, container
    /// acceptance and member ownership, `$` keys, bank members' Encoder
    /// controller). deckd passes [`Control::to_stored_value`] to its
    /// `ActionPolicy`. `false` fails the load with `bounds` at the control.
    fn check_control(&self, site: &ControlSite<'_>, control: &Control) -> bool;

    /// The reason and (safe) member path for a failed stored provider check.
    fn check_stored_control(
        &self,
        site: &ControlSite<'_>,
        control: &Control,
        path: &str,
    ) -> Option<LoadError> {
        (!self.check_control(site, control)).then(|| LoadError::at(LoadReason::Bounds, path))
    }

    /// Checks a stored control with its real wire budget, in isolation.
    ///
    /// # Errors
    ///
    /// The failed check, with a path relative to `path` or at `path`.
    fn check_control_budget(&self, _control: &Control, _path: &str) -> Result<(), LoadError> {
        Ok(())
    }

    /// The wire budgets (`check_budgets`): `JsonObject` admission of
    /// settings, the stored-control bound and the 15 MiB authoring
    /// bound, with their reasons.
    ///
    /// # Errors
    ///
    /// The first failing budget, as a [`LoadError`].
    fn check_budgets(&self, state: &DeckState) -> Result<(), LoadError>;
}

/// A `deck-state.json` that passed the codec's load steps (1–7) but not
/// yet deckd's ([`LoadChecks`]). It may be inspected and shown, never
/// persisted: only [`Decoded::admit`] yields a [`Catalog`].
#[derive(Clone, Debug, PartialEq)]
pub struct Decoded(pub(super) DeckState);

impl Decoded {
    /// The decoded catalogue, for inspection.
    #[must_use]
    pub fn state(&self) -> &DeckState {
        &self.0
    }

    /// The decoded catalogue, by value, for inspection.
    #[must_use]
    pub fn into_state(self) -> DeckState {
        self.0
    }

    /// Load steps 8 and 9: the provider rules over every stored control,
    /// then the wire budgets. Persistence may be armed only on the result.
    ///
    /// # Errors
    ///
    /// The first failing check's [`LoadError`]; the store stays unarmed.
    pub fn admit(mut self, checks: &impl LoadChecks) -> Result<Catalog, LoadError> {
        self.0.normalise_controls(checks);
        run_checks(&self.0, checks)?;
        self.into_catalog()
    }

    /// Admit a strictly decoded stored catalogue while retaining the
    /// original bytes of controls that fail the provider or wire checks.
    ///
    /// # Errors
    ///
    /// A file-level failure or a catalogue that cannot be encoded.
    pub fn admit_stored(
        mut self,
        bytes: &[u8],
        checks: &impl LoadChecks,
    ) -> Result<Catalog, LoadError> {
        recovery::contain_control_checks(&mut self.0, bytes, checks)?;
        recovery::contain_authoring_budgets(&mut self.0, bytes, checks)?;
        self.into_catalog()
    }

    fn into_catalog(self) -> Result<Catalog, LoadError> {
        let (bytes, collection_sizes) =
            self.0
                .encode_with_collection_sizes()
                .map_err(|error| match error {
                    super::WriteError::Invalid(error) => error,
                    super::WriteError::TooLarge => LoadError::new(LoadReason::Size),
                    super::WriteError::Encoding | super::WriteError::Toml(_) => {
                        LoadError::new(LoadReason::Bounds)
                    }
                })?;
        Ok(Catalog {
            has_retained_records: self.0.has_retained_records(),
            state: Arc::new(self.0),
            bytes: Arc::new(bytes),
            collection_sizes: Arc::new(collection_sizes),
            pending_size: None,
        })
    }
}

fn run_checks(state: &DeckState, checks: &impl LoadChecks) -> Result<(), LoadError> {
    state.check_controls(|site, control| checks.check_control(site, control))?;
    checks.check_budgets(state)
}

/// The admitted catalogue deckd persists. An authoring mutation prepares
/// an immutable successor for adoption after publication.
/// [`Catalog::with_revision_at_least`] can raise a revision in memory after
/// a storage failure to keep it monotonic while deckd runs.
/// [`Catalog::with_provider_control`] adopts settings and resource references
/// for batched publication without advancing the revision.
#[derive(Clone, Debug)]
pub struct Catalog {
    pub(super) state: Arc<DeckState>,
    pub(super) bytes: Arc<Vec<u8>>,
    pub(super) collection_sizes: Arc<BTreeMap<Id, usize>>,
    pub(super) pending_size: Option<usize>,
    pub(super) has_retained_records: bool,
}

impl PartialEq for Catalog {
    fn eq(&self, other: &Self) -> bool {
        self.state == other.state
    }
}

/// The outcome of [`Catalog::prepare_commit`].
#[derive(Clone, Debug, PartialEq)]
pub enum Prepared {
    /// Nothing changed: nothing is written and no revision advances.
    Unchanged,
    /// The next catalogue and the bytes to publish before adopting it.
    Changed {
        /// The catalogue after the commit.
        catalog: Catalog,
        /// Its `deck-state.json` bytes.
        bytes: Arc<Vec<u8>>,
    },
}

impl Prepared {
    fn changed(
        state: DeckState,
        bytes: Vec<u8>,
        collection_sizes: BTreeMap<Id, usize>,
        has_retained_records: bool,
    ) -> Self {
        let bytes = Arc::new(bytes);
        Self::Changed {
            catalog: Catalog {
                state: Arc::new(state),
                bytes: Arc::clone(&bytes), // clone: the cache and publisher share the canonical bytes.
                collection_sizes: Arc::new(collection_sizes),
                pending_size: None,
                has_retained_records,
            },
            bytes,
        }
    }
}

/// A refused commit. Nothing changes.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum CommitError {
    /// The expected catalogue revision is stale.
    #[error("revision conflict: expected {expected}, current {current}")]
    Conflict {
        /// The caller's expected revision.
        expected: i64,
        /// The current revision.
        current: i64,
    },
    /// A revision would pass 2^53 − 1 (`limit_exceeded`).
    #[error("revision exhausted")]
    Exhausted,
    /// The result breaks a storage rule or a deckd load check.
    #[error("invalid catalog: {0}")]
    Invalid(LoadError),
    /// The result cannot be written (over the 64 MiB file cap).
    #[error("catalog cannot be written: {0}")]
    Write(super::WriteError),
}

impl From<super::WriteError> for CommitError {
    fn from(error: super::WriteError) -> Self {
        match error {
            super::WriteError::Invalid(error) => Self::Invalid(error),
            other => Self::Write(other),
        }
    }
}

type EncodedCatalog = (Catalog, Arc<Vec<u8>>);

impl Catalog {
    /// The valid first-run catalogue of a missing file: empty, revision 0
    /// (it has no control and no budget to check).
    #[must_use]
    pub fn first_run() -> Self {
        Self {
            state: Arc::new(DeckState::default()),
            bytes: Arc::new(b"{\"schema_version\":1}\n".to_vec()),
            collection_sizes: Arc::new(BTreeMap::new()),
            pending_size: None,
            has_retained_records: false,
        }
    }

    /// The catalog.
    #[must_use]
    pub fn state(&self) -> &DeckState {
        &self.state
    }

    /// The catalogue revision (`catalogRevision`).
    #[must_use]
    pub fn revision(&self) -> Revision {
        self.state.revision
    }

    /// Its `deck-state.json` bytes (a first write, a backup export).
    ///
    /// # Errors
    ///
    /// [`super::WriteError::TooLarge`] over the file cap.
    pub fn encode(&self) -> Result<Vec<u8>, super::WriteError> {
        self.encode_shared().map(Arc::unwrap_or_clone)
    }

    /// Its encoded store bytes, shared when the cache is current.
    ///
    /// # Errors
    ///
    /// Returns the encoding error if pending settings cannot be encoded.
    pub fn encode_shared(&self) -> Result<Arc<Vec<u8>>, super::WriteError> {
        if self.pending_size.is_some() {
            self.state.encode_admitted().map(Arc::new)
        } else {
            // clone: the publisher shares the immutable canonical bytes.
            Ok(Arc::clone(&self.bytes))
        }
    }

    /// Refreshes the canonical cache for publication of a pending settings batch.
    ///
    /// # Errors
    ///
    /// Returns the catalogue encoding or decode-budget failure.
    pub fn encode_pending(&self) -> Result<EncodedCatalog, CommitError> {
        let bytes = self.encode_shared()?;
        ensure_commit_decode_budget(&bytes, &self.state)?;
        Ok((
            Self {
                state: Arc::clone(&self.state), // clone: the refreshed cache shares the admitted state.
                bytes: Arc::clone(&bytes), // clone: the cache and batch writer share the canonical bytes.
                collection_sizes: Arc::clone(&self.collection_sizes), // clone: the batch preserves the admitted size index.
                pending_size: None,
                has_retained_records: self.has_retained_records,
            },
            bytes,
        ))
    }

    /// Replace one top-level tree that differs only in admitted provider
    /// settings. The engine supplies the edited tree and checks its wire
    /// budgets. Re-measure only that tree for the stored byte limits.
    ///
    /// # Errors
    ///
    /// Returns a size error when the catalogue or its collection would be
    /// too large, or an encoding error when the addressed tree is absent.
    pub fn with_provider_control(
        &self,
        device_id: &Id,
        profile_id: &Id,
        location: ControlRoot,
        edited: Control,
    ) -> Result<Self, super::WriteError> {
        use crate::codec::fields::node_len;
        // clone: the candidate shares the state until the addressed collection is edited.
        let mut state = Arc::clone(&self.state);
        let collection = Arc::make_mut(
            Arc::make_mut(&mut state)
                .collections
                .get_mut(device_id)
                .ok_or(super::WriteError::Encoding)?,
        );
        let profile = collection
            .profiles
            .get_mut(profile_id)
            .ok_or(super::WriteError::Encoding)?;
        let control = location
            .get_mut(&mut profile.layout)
            .ok_or(super::WriteError::Encoding)?;
        let before = node_len(&encode::control(control, false)?);
        let after = node_len(&encode::control(&edited, false)?);
        // clone: the candidate must preserve the previous cached collection sizes.
        let mut sizes = Arc::clone(&self.collection_sizes);
        let collection_size = Arc::make_mut(&mut sizes)
            .get_mut(device_id)
            .ok_or(super::WriteError::Encoding)?;
        *collection_size = collection_size.saturating_sub(before).saturating_add(after);
        let pending_size = self
            .pending_size
            .unwrap_or(self.bytes.len())
            .saturating_sub(before)
            .saturating_add(after);
        if *collection_size > MAX_COLLECTION_BYTES || pending_size > DECK_STATE_MAX_BYTES {
            return Err(super::WriteError::TooLarge);
        }
        let replace_retained_tree =
            control.invalid_in_tree().is_some() || edited.invalid_in_tree().is_some();
        *control = edited;
        let has_retained_records = if replace_retained_tree {
            state.has_retained_records()
        } else {
            self.has_retained_records
        };
        Ok(Self {
            state,
            // clone: the pending catalogue keeps the last encoded image until flush.
            bytes: Arc::clone(&self.bytes),
            collection_sizes: sizes,
            pending_size: Some(pending_size),
            has_retained_records,
        })
    }

    /// Requires the caller's expected catalogue revision.
    ///
    /// # Errors
    ///
    /// [`CommitError::Conflict`] when it is stale.
    pub fn check_revision(&self, expected: i64) -> Result<(), CommitError> {
        if expected == self.state.revision.get() {
            Ok(())
        } else {
            Err(CommitError::Conflict {
                expected,
                current: self.state.revision.get(),
            })
        }
    }

    /// Prepares the commit of `edited`, an operation applied to a copy of
    /// this catalogue. The revisions in `edited` are not
    /// authority: each surviving profile keeps its revision, + 1 when its
    /// committed layout changed; every new profile starts at 0; the catalogue
    /// gets + 1. A result equal to this catalogue is
    /// [`Prepared::Unchanged`].
    /// Otherwise the result passes every load step again, deckd's
    /// [`LoadChecks`] included, and is encoded.
    ///
    /// # Errors
    ///
    /// [`CommitError`]; this catalogue is unchanged either way.
    pub fn prepare_commit(
        &self,
        expected: i64,
        mut edited: DeckState,
        checks: &impl LoadChecks,
    ) -> Result<Prepared, CommitError> {
        self.check_revision(expected)?;
        edited.revision = self.state.revision;
        edited.materialize_default_profiles();
        edited.normalise_controls(checks);
        for (device_id, collection) in &mut edited.collections {
            let collection = Arc::make_mut(collection);
            if recovery::has_invalid_controls(collection) {
                recovery::relocate_controls(collection, device_id);
            }
            let before = self.state.collections.get(device_id);
            for (profile_id, profile) in &mut collection.profiles {
                profile.revision = match before.and_then(|before| before.profiles.get(profile_id)) {
                    None => Revision::ZERO,
                    Some(previous) if previous.layout == profile.layout => previous.revision,
                    Some(previous) => previous.revision.next().ok_or(CommitError::Exhausted)?,
                };
            }
            if before.is_some_and(|before| before.as_ref() != collection) {
                collection.invalid_profile_order = None;
            }
        }
        if edited == *self.state {
            return Ok(Prepared::Unchanged);
        }
        edited.revision = self.state.revision.next().ok_or(CommitError::Exhausted)?;
        edited.validate().map_err(CommitError::Invalid)?;
        run_checks(&edited, checks).map_err(CommitError::Invalid)?;
        let (bytes, collection_sizes) = edited.encode_with_collection_sizes()?;
        ensure_commit_decode_budget(&bytes, &edited)?;
        let has_retained_records = edited.has_retained_records();
        Ok(Prepared::changed(
            edited,
            bytes,
            collection_sizes,
            has_retained_records,
        ))
    }

    /// Prepares a commit whose operation is scoped to one device.
    ///
    /// The current catalogue already passed full load admission. Deckd's
    /// profile slot changes at most one device per transaction, so unchanged
    /// devices retain their admitted structure, references and provider/wire
    /// budgets. Only `device_id` is revalidated. A healthy catalogue uses
    /// the patch path, which enforces the global byte cap. A commit that
    /// starts or ends with retained records also verifies the written bytes.
    ///
    /// # Errors
    ///
    /// [`CommitError`], as [`Self::prepare_commit`].
    pub fn prepare_device_commit(
        &self,
        expected: i64,
        device_id: &Id,
        mut edited: DeckState,
        checks: &impl LoadChecks,
    ) -> Result<Prepared, CommitError> {
        self.check_revision(expected)?;
        edited.revision = self.state.revision;
        if let Some(collection) = edited.collections.get_mut(device_id) {
            Arc::make_mut(collection).materialize_default_profile();
        }
        edited.normalise_controls_for_device(device_id, checks);
        let before = self.state.collections.get(device_id);
        if let Some(collection) = edited.collections.get_mut(device_id) {
            let collection = Arc::make_mut(collection);
            if recovery::has_invalid_controls(collection) {
                recovery::relocate_controls(collection, device_id);
            }
            for (profile_id, profile) in &mut collection.profiles {
                profile.revision = match before.and_then(|value| value.profiles.get(profile_id)) {
                    None => Revision::ZERO,
                    Some(previous) if previous.layout == profile.layout => previous.revision,
                    Some(previous) => previous.revision.next().ok_or(CommitError::Exhausted)?,
                };
            }
        }
        if edited.devices.get(device_id) == self.state.devices.get(device_id)
            && edited.collections.get(device_id) == self.state.collections.get(device_id)
        {
            return Ok(Prepared::Unchanged);
        }
        if let Some(collection) = edited.collections.get_mut(device_id)
            && Some(&*collection) != before
        {
            Arc::make_mut(collection).invalid_profile_order = None;
        }
        edited.revision = self.state.revision.next().ok_or(CommitError::Exhausted)?;
        edited
            .validate_device(device_id)
            .map_err(CommitError::Invalid)?;
        edited
            .check_controls_for_device(device_id, |site, control| {
                checks.check_control(site, control)
            })
            .map_err(CommitError::Invalid)?;
        let mut budget_state = DeckState {
            revision: edited.revision,
            ..DeckState::default()
        };
        if let Some(device) = edited.devices.get(device_id) {
            budget_state
                .devices
                .insert(device_id.clone(), device.clone()); // clone: the one-device budget fixture owns its device key and record.
        }
        if let Some(collection) = edited.collections.get(device_id) {
            budget_state
                .collections
                .insert(device_id.clone(), Arc::clone(collection)); // clone: the budget fixture shares immutable collection data.
        }
        checks
            .check_budgets(&budget_state)
            .map_err(CommitError::Invalid)?;
        let uses_retained_controls = [before, edited.collections.get(device_id)]
            .into_iter()
            .flatten()
            .any(|collection| recovery::has_invalid_controls(collection));
        let (bytes, collection_size) = if uses_retained_controls {
            let bytes = edited.encode_admitted()?;
            let size = edited
                .collections
                .get(device_id)
                .map(|collection| encode::collection_size(device_id, collection))
                .transpose()
                .map_err(CommitError::Invalid)?;
            (bytes, size)
        } else if self.pending_size.is_some() {
            let bytes = self.state.encode_admitted()?;
            encode::patch_device_commit(&bytes, &self.state, &edited, device_id)?
        } else {
            encode::patch_device_commit(&self.bytes, &self.state, &edited, device_id)?
        };
        let touched_has_retained = budget_state.has_retained_records();
        if self.has_retained_records || touched_has_retained {
            ensure_commit_decode_budget(&bytes, &edited)?;
        }
        let has_retained_records =
            touched_has_retained || (self.has_retained_records && edited.has_retained_records());
        let mut collection_sizes = (*self.collection_sizes).clone(); // clone: the next catalog owns an independently updated size index.
        match collection_size {
            Some(size) => {
                collection_sizes.insert(device_id.clone(), size); // clone: the size index owns its device key.
            }
            None => {
                collection_sizes.remove(device_id);
            }
        }
        Ok(Prepared::changed(
            edited,
            bytes,
            collection_sizes,
            has_retained_records,
        ))
    }

    /// Prepares the revision-only commit of a session draft change:
    /// the catalogue revision + 1 and nothing else, written
    /// like any other change (it is not a no-op).
    ///
    /// # Errors
    ///
    /// [`CommitError::Conflict`] for a stale `expected`;
    /// [`CommitError::Exhausted`] at 2^53 − 1; [`CommitError::Write`] when
    /// the bytes cannot be written.
    pub fn prepare_revision_only(&self, expected: i64) -> Result<EncodedCatalog, CommitError> {
        self.check_revision(expected)?;
        // This catalogue stays current until the store publishes the bytes.
        // clone: the next catalogue is a separate value.
        let mut next = (*self.state).clone();
        next.revision = self.state.revision.next().ok_or(CommitError::Exhausted)?;
        let bytes = Arc::new(self.revision_bytes(&next)?);
        Ok((
            Self {
                state: Arc::new(next),
                bytes: Arc::clone(&bytes), // clone: the cache and publisher share the revised bytes.
                collection_sizes: Arc::clone(&self.collection_sizes), // clone: revision-only commits share the immutable device-size cache.
                pending_size: None,
                has_retained_records: self.has_retained_records,
            },
            bytes,
        ))
    }

    /// This catalogue with its revision raised to at least `floor` and
    /// nothing else changed, for deckd's memory whether or
    /// not the raise reaches disk. It normally carries the
    /// [`Self::prepare_revision_floor`] bytes. When those cannot be
    /// produced, it keeps the current bytes, whose root revision is then
    /// lower: every later commit writes the root revision afresh
    /// ([`Self::prepare_commit`] re-encodes; the device and revision-only
    /// commits replace it), so the file never carries the lower value
    /// past the next save.
    #[must_use]
    pub fn with_revision_at_least(&self, floor: Revision) -> Self {
        match self.prepare_revision_floor(floor) {
            Ok(Some((raised, _))) => raised,
            Ok(None) => self.clone(), // clone: the catalog shares its immutable state and caches.
            Err(_) => {
                // clone: the raised catalogue is a separate value.
                let mut next = (*self.state).clone();
                next.revision = floor;
                Self {
                    state: Arc::new(next),
                    bytes: Arc::clone(&self.bytes), // clone: the bytes stay those on disk until the next commit.
                    collection_sizes: Arc::clone(&self.collection_sizes), // clone: the raise shares the immutable device-size cache.
                    pending_size: self.pending_size,
                    has_retained_records: self.has_retained_records,
                }
            }
        }
    }

    /// Prepares the revision-only rewrite that raises this catalogue's
    /// revision to `floor` and changes nothing else.
    /// deckd installs a restored or adopted catalogue at
    /// max(current + 1, its own revision), so no `catalogRevision` is
    /// reused within its lifetime or after a restart. `None` when the
    /// revision is already at least `floor`: nothing needs writing.
    ///
    /// # Errors
    ///
    /// [`CommitError::Write`] when the bytes cannot be written.
    pub fn prepare_revision_floor(
        &self,
        floor: Revision,
    ) -> Result<Option<EncodedCatalog>, CommitError> {
        if self.state.revision >= floor {
            return Ok(None);
        }
        // This catalogue stays current until the store publishes the bytes.
        // clone: the raised catalogue is a separate value.
        let mut next = (*self.state).clone();
        next.revision = floor;
        let bytes = Arc::new(self.revision_bytes(&next)?);
        Ok(Some((
            Self {
                state: Arc::new(next),
                bytes: Arc::clone(&bytes), // clone: the cache and publisher share the revised bytes.
                collection_sizes: Arc::clone(&self.collection_sizes), // clone: a revision-only rewrite shares the immutable device-size cache.
                pending_size: None,
                has_retained_records: self.has_retained_records,
            },
            bytes,
        )))
    }

    fn revision_bytes(&self, next: &DeckState) -> Result<Vec<u8>, CommitError> {
        if self.pending_size.is_some() {
            // The revision commit also publishes the pending provider values.
            let bytes = next.encode_admitted()?;
            ensure_commit_decode_budget(&bytes, next)?;
            Ok(bytes)
        } else {
            // For an admitted catalogue, only the revision's digits change.
            Ok(encode::replace_root_revision(&self.bytes, next.revision)?)
        }
    }
}
