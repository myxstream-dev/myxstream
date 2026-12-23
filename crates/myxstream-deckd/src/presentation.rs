//! deckd's saved device-presentation copy.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use myxstream_core::json::{
    Budget, DepthRule, Limits, NumberPolicy, RootRule, UnsafeIntegerPolicy,
    parse_preserving_charged,
};
use myxstream_core::roots::Roots;
use myxstream_core::roots::inventory::Store;
use myxstream_ipc::dto::deck::status::DeckStoreStatus;
use myxstream_ipc::dto::deck::store::BackupStore;
use myxstream_ipc::dto::deck::values::DeckStore;
use myxstream_ipc::types::{Count, StoreName, StoreState, StoreStatus};
use myxstream_store::atomic::{AtomicConfig, Loaded, PersistAfterLoad, PersistState};
use myxstream_store::locks::{LockName, LockSet};
use myxstream_store::restore::RestoreError;
use myxstream_store::{FailureReason, StoreError};
use serde_json::{Map, Value};

use crate::error::DeckError;

const MAX_BYTES: usize = 4 * 1024;
const LIMITS: Limits = Limits {
    max_bytes: MAX_BYTES,
    max_depth: 128,
    depth_rule: DepthRule::Values,
    max_containers: MAX_BYTES,
    max_string_chars: MAX_BYTES,
    max_data_string_bytes: None,
    root: RootRule::Object,
    numbers: NumberPolicy {
        unsafe_integers: UnsafeIntegerPolicy::Preserve,
    },
    max_heap_bytes: MAX_BYTES * myxstream_core::json::PARSE_BYTES_PER_INPUT_BYTE,
};

#[derive(Debug)]
struct Document {
    members: Map<String, Value>,
    reduced_motion: bool,
}

impl Document {
    fn first_run() -> Self {
        let mut members = Map::new();
        members.insert("schema_version".to_owned(), Value::from(1));
        members.insert("reduced_motion".to_owned(), Value::Bool(false));
        Self {
            members,
            reduced_motion: false,
        }
    }

    fn members(bytes: &[u8]) -> Result<Map<String, Value>, FailureReason> {
        let mut budget = Budget::new(LIMITS.max_heap_bytes);
        let value = parse_preserving_charged(bytes, LIMITS, &mut budget).map_err(|error| {
            if matches!(error, myxstream_core::json::ParseError::TooDeep) {
                FailureReason::Bounds
            } else if matches!(
                error,
                myxstream_core::json::ParseError::InputTooLong
                    | myxstream_core::json::ParseError::Budget
            ) {
                FailureReason::Size
            } else {
                FailureReason::Syntax
            }
        })?;
        let Value::Object(members) = value else {
            return Err(FailureReason::Syntax);
        };
        Ok(members)
    }

    fn decode(bytes: &[u8]) -> Result<Self, FailureReason> {
        let members = Self::members(bytes)?;
        match members.get("schema_version") {
            Some(Value::Number(version)) if version.as_u64() == Some(1) => {}
            _ => return Err(FailureReason::Version),
        }
        let reduced_motion = members
            .get("reduced_motion")
            .and_then(Value::as_bool)
            .ok_or(FailureReason::Bounds)?;
        Ok(Self {
            members,
            reduced_motion,
        })
    }

    fn failed(bytes: &[u8]) -> Self {
        let mut document = Self::first_run();
        if let Ok(members) = Self::members(bytes) {
            document.members = members;
        }
        document.reduced_motion = false;
        document
    }

    fn encode(&mut self) -> Result<Vec<u8>, FailureReason> {
        self.members
            .insert("schema_version".to_owned(), Value::from(1));
        self.members.insert(
            "reduced_motion".to_owned(),
            Value::Bool(self.reduced_motion),
        );
        let mut bytes = serde_json::to_vec(&self.members).map_err(|_| FailureReason::Bounds)?;
        bytes.push(b'\n');
        if bytes.len() > MAX_BYTES {
            return Err(FailureReason::Size);
        }
        Ok(bytes)
    }
}

#[derive(Debug)]
struct State {
    document: Document,
    gate: PersistAfterLoad,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SaveProblem {
    Failed(FailureReason),
    DurabilityUncertain,
}

/// One persistence attempt: its outcome and the store operation number it
/// finished as, taken under the store mutex.
#[derive(Debug)]
pub(crate) struct Persisted {
    pub(crate) outcome: Result<(), SaveProblem>,
    pub(crate) operation: u64,
}

/// The process-wide value and its persistence gate.
///
/// Async threads read only the atomics. `state` is taken only by blocking
/// work (`persist`, `restore_backup`), which holds it across the store lock
/// wait and fsyncs.
#[derive(Debug)]
pub(crate) struct PresentationStore {
    roots: Roots,
    // Mutex rationale: `persist` and restore perform blocking
    // AtomicJson operations on `spawn_blocking`; one synchronous lock keeps
    // the retained document and its persistence gate in commit order.
    state: Mutex<State>,
    /// The document's `reduced_motion`, mirrored for lock-free reads.
    value: AtomicBool,
    /// The copy on disk is not known to hold a valid published document, so
    /// a same-value `persist` rewrites it.
    needs_reconcile: AtomicBool,
    /// Completed `persist` and publishing `restore_backup` operations, in
    /// mutex order.
    operations: AtomicU64,
    write_failure_logged: AtomicBool,
}

impl PresentationStore {
    /// Loads the copy before the runtime is constructed. A failed load
    /// returns false and retains enough of a parseable document to preserve
    /// unknown members when the writer repairs it.
    pub(crate) fn load(roots: Roots) -> (Arc<Self>, Option<FailureReason>) {
        let mut gate = PersistAfterLoad::default();
        let loaded =
            AtomicConfig::for_store(&roots, Store::DeckdPresentation, None).and_then(|file| {
                let locks = LockSet::exclusive(&roots, [LockName::DeckdPresentation])?;
                file.load(&locks)
            });
        let (document, failure, needs_reconcile) = match loaded {
            Ok(Loaded::Primary { bytes, snapshot }) => match Document::decode(&bytes) {
                Ok(document) => {
                    gate.arm(snapshot);
                    (document, None, false)
                }
                Err(reason) => (Document::failed(&bytes), Some(reason), true),
            },
            Ok(Loaded::FirstRun { snapshot }) => {
                gate.arm(snapshot);
                (Document::first_run(), None, false)
            }
            Ok(Loaded::RecoveryNeeded) => (
                Document::first_run(),
                Some(FailureReason::RecoveryNeeded),
                true,
            ),
            Err(error) => (Document::first_run(), Some(error.failure_reason()), true),
        };
        (
            Arc::new(Self {
                roots,
                value: AtomicBool::new(document.reduced_motion),
                state: Mutex::new(State { document, gate }),
                needs_reconcile: AtomicBool::new(needs_reconcile),
                operations: AtomicU64::new(0),
                write_failure_logged: AtomicBool::new(false),
            }),
            failure,
        )
    }

    /// The document's value. Never waits on store I/O.
    #[must_use]
    pub(crate) fn reduced_motion(&self) -> bool {
        self.value.load(Ordering::Acquire)
    }

    /// Whether a same-value `persist` must rewrite the copy. Never waits on store
    /// I/O, so the runtime actor may ask it.
    #[must_use]
    pub(crate) fn needs_reconcile(&self) -> bool {
        self.needs_reconcile.load(Ordering::Acquire)
    }

    /// The number of the last completed store operation.
    #[must_use]
    pub(crate) fn operation(&self) -> u64 {
        self.operations.load(Ordering::Acquire)
    }

    /// Whether no store operation has completed since `operation`, so an
    /// outcome stamped with it is still the store's latest.
    #[must_use]
    pub(crate) fn is_latest(&self, operation: u64) -> bool {
        self.operation() == operation
    }

    /// Saves the latest already accepted value. A failed startup load is
    /// repaired, and a conflicting external edit is reread and merged before
    /// publication so unknown members survive.
    pub(crate) fn persist(&self, reduced: bool) -> Persisted {
        let Ok(mut state) = self.state.lock() else {
            return Persisted {
                outcome: Err(SaveProblem::Failed(FailureReason::Io)),
                operation: self.operation(),
            };
        };
        let outcome = self.persist_locked(&mut state, reduced);
        self.needs_reconcile
            .store(outcome.is_err(), Ordering::Release);
        if outcome.is_ok() {
            self.write_failure_logged.store(false, Ordering::Release);
        }
        let operation = self.operations.fetch_add(1, Ordering::AcqRel) + 1;
        drop(state);
        Persisted { outcome, operation }
    }

    fn persist_locked(&self, state: &mut State, reduced: bool) -> Result<(), SaveProblem> {
        state.document.reduced_motion = reduced;
        self.value.store(reduced, Ordering::Release);
        let bytes = state.document.encode().map_err(SaveProblem::Failed)?;
        let file = AtomicConfig::for_store(&self.roots, Store::DeckdPresentation, None)
            .map_err(|error| save_problem(&error))?;
        let locks = LockSet::exclusive(&self.roots, [LockName::DeckdPresentation])
            .map_err(|error| save_problem(&error))?;

        match state.gate.state() {
            PersistState::Unarmed => file
                .replace_failed_primary(&locks, &mut state.gate, &bytes, |candidate| {
                    Document::decode(candidate).map(|_| ())
                })
                .map(|_| ())
                .map_err(|error| restore_problem(&error)),
            PersistState::RereadRequired => Self::reconcile_conflict(&file, &locks, state, reduced),
            PersistState::Armed => match file.commit(&locks, &mut state.gate, &bytes) {
                Ok(_) => Ok(()),
                Err(
                    StoreError::Conflict | StoreError::RereadRequired | StoreError::RecoveryNeeded,
                ) => Self::reconcile_conflict(&file, &locks, state, reduced),
                Err(error) => Err(save_problem(&error)),
            },
        }
    }

    fn reconcile_conflict(
        file: &AtomicConfig,
        locks: &LockSet,
        state: &mut State,
        reduced: bool,
    ) -> Result<(), SaveProblem> {
        match file.load(locks).map_err(|error| save_problem(&error))? {
            Loaded::Primary { bytes, snapshot } => {
                if let Ok(document) = Document::decode(&bytes) {
                    state.document = document;
                    state.document.reduced_motion = reduced;
                    let bytes = state.document.encode().map_err(SaveProblem::Failed)?;
                    state.gate.arm(snapshot);
                    file.commit(locks, &mut state.gate, &bytes)
                        .map(|_| ())
                        .map_err(|error| save_problem(&error))
                } else {
                    state.document = Document::failed(&bytes);
                    state.document.reduced_motion = reduced;
                    let bytes = state.document.encode().map_err(SaveProblem::Failed)?;
                    file.replace_failed_primary(locks, &mut state.gate, &bytes, |candidate| {
                        Document::decode(candidate).map(|_| ())
                    })
                    .map(|_| ())
                    .map_err(|error| restore_problem(&error))
                }
            }
            Loaded::FirstRun { snapshot } => {
                state.document = Document::first_run();
                state.document.reduced_motion = reduced;
                let bytes = state.document.encode().map_err(SaveProblem::Failed)?;
                state.gate.arm(snapshot);
                file.commit(locks, &mut state.gate, &bytes)
                    .map(|_| ())
                    .map_err(|error| save_problem(&error))
            }
            Loaded::RecoveryNeeded => {
                state.document.reduced_motion = reduced;
                let bytes = state.document.encode().map_err(SaveProblem::Failed)?;
                file.replace_failed_primary(locks, &mut state.gate, &bytes, |candidate| {
                    Document::decode(candidate).map(|_| ())
                })
                .map(|_| ())
                .map_err(|error| restore_problem(&error))
            }
        }
    }

    /// Restores the validated `.bak`. A restore that publishes, cleanly or
    /// with uncertain durability, completes a store operation, so an older
    /// writer outcome no longer describes the store.
    pub(crate) fn restore_backup(&self) -> Result<bool, DeckError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| DeckError::Internal("presentation store lock poisoned"))?;
        let restored = self.restore_locked(&mut state);
        match &restored {
            Ok(reduced) => {
                self.value.store(*reduced, Ordering::Release);
                self.needs_reconcile.store(false, Ordering::Release);
            }
            Err(DeckError::SaveUnconfirmed { .. }) => {
                self.needs_reconcile.store(true, Ordering::Release);
            }
            Err(_) => return restored,
        }
        self.operations.fetch_add(1, Ordering::AcqRel);
        drop(state);
        restored
    }

    fn restore_locked(&self, state: &mut State) -> Result<bool, DeckError> {
        let file = AtomicConfig::for_store(&self.roots, Store::DeckdPresentation, None)
            .map_err(|_| not_saved())?;
        let locks = LockSet::exclusive(&self.roots, [LockName::DeckdPresentation])
            .map_err(|_| not_saved())?;
        let mut candidate = None;
        file.restore_backup(&locks, &mut state.gate, |bytes| {
            Document::decode(bytes).map(|document| candidate = Some(document))
        })
        .map_err(|error| map_restore_error(&error))?;
        state.document = candidate.ok_or(DeckError::Internal(
            "restored presentation copy was not decoded",
        ))?;
        Ok(state.document.reduced_motion)
    }

    pub(crate) fn warn_write_once(&self, problem: SaveProblem) {
        if !self.write_failure_logged.swap(true, Ordering::AcqRel) {
            tracing::warn!(?problem, "deckd presentation copy could not be saved");
        }
    }

    pub(crate) fn status(&self, problem: Option<SaveProblem>) -> Option<DeckStoreStatus> {
        let problem = problem?;
        let (state, reason) = match problem {
            SaveProblem::Failed(reason) => {
                (StoreState::Failed, Some(crate::wire::store_failure(reason)))
            }
            SaveProblem::DurabilityUncertain => (StoreState::DurabilityUncertain, None),
        };
        let status = StoreStatus::new(
            StoreName::from(Store::DeckdPresentation),
            None,
            Count::new(1)?,
            state,
            self.roots
                .store_path(Store::DeckdPresentation, None)
                .to_string_lossy()
                .into_owned(),
            reason,
        )
        .ok()?;
        DeckStoreStatus::new(status).ok()
    }
}

fn save_problem(error: &StoreError) -> SaveProblem {
    if matches!(error, StoreError::DurabilityUncertain { .. }) {
        SaveProblem::DurabilityUncertain
    } else {
        SaveProblem::Failed(error.failure_reason())
    }
}

fn restore_problem(error: &RestoreError) -> SaveProblem {
    if matches!(error, RestoreError::DurabilityUncertain { .. }) {
        SaveProblem::DurabilityUncertain
    } else {
        SaveProblem::Failed(match error {
            RestoreError::InvalidBackup { reason } | RestoreError::ReloadFailed { reason } => {
                *reason
            }
            RestoreError::NotRestored { source }
            | RestoreError::MovedAsideNotPublished { source, .. }
            | RestoreError::DurabilityUncertain { source } => source.failure_reason(),
            RestoreError::NoBackup => FailureReason::RecoveryNeeded,
            _ => FailureReason::Io,
        })
    }
}

fn not_saved() -> DeckError {
    DeckError::NotSaved {
        store: DeckStore::DeckdPresentation,
        item: None,
    }
}

fn map_restore_error(error: &RestoreError) -> DeckError {
    match error {
        RestoreError::NoBackup => DeckError::NoBackup {
            store: BackupStore::DeckdPresentation,
            item: None,
        },
        RestoreError::InvalidBackup { reason } => DeckError::InvalidBackup {
            store: BackupStore::DeckdPresentation,
            item: None,
            reason: *reason,
        },
        RestoreError::DurabilityUncertain { .. }
        | RestoreError::ReloadFailed { .. }
        | RestoreError::MovedAsideNotPublished { .. } => DeckError::SaveUnconfirmed {
            store: DeckStore::DeckdPresentation,
            item: None,
        },
        _ => not_saved(),
    }
}

pub(crate) fn validate(bytes: &[u8]) -> Result<bool, FailureReason> {
    Document::decode(bytes).map(|document| document.reduced_motion)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod impl_tests;
