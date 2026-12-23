//! deckd's machine-scoped settings store.

use std::sync::atomic::{AtomicBool, Ordering};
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
use crate::presentation::SaveProblem;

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
    follow_theme: bool,
}

impl Document {
    fn first_run(follow_theme: bool) -> Self {
        let mut members = Map::new();
        members.insert("schema_version".to_owned(), Value::from(1));
        members.insert("follow_theme".to_owned(), Value::Bool(follow_theme));
        Self {
            members,
            follow_theme,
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
        let follow_theme = members
            .get("follow_theme")
            .and_then(Value::as_bool)
            .ok_or(FailureReason::Bounds)?;
        Ok(Self {
            members,
            follow_theme,
        })
    }

    fn failed(bytes: &[u8]) -> Self {
        let mut document = Self::first_run(true);
        if let Ok(members) = Self::members(bytes) {
            document.members = members;
        }
        document
    }

    fn encode(&mut self) -> Result<Vec<u8>, FailureReason> {
        self.members
            .insert("schema_version".to_owned(), Value::from(1));
        self.members
            .insert("follow_theme".to_owned(), Value::Bool(self.follow_theme));
        let mut bytes = serde_json::to_vec(&self.members).map_err(|_| FailureReason::Bounds)?;
        bytes.push(b'\n');
        (bytes.len() <= MAX_BYTES)
            .then_some(bytes)
            .ok_or(FailureReason::Size)
    }
}

#[derive(Debug)]
struct State {
    document: Document,
    gate: PersistAfterLoad,
    blocked_version: bool,
}

/// The process-wide palette preference and its atomic store.
#[derive(Debug)]
pub(crate) struct SettingsStore {
    roots: Roots,
    // Mutex rationale: RPC and restore run blocking atomic
    // store work on blocking threads; this preserves document commit order.
    state: Mutex<State>,
    value: AtomicBool,
    pending_derivation: AtomicBool,
    operation: tokio::sync::Mutex<()>,
    #[cfg(test)]
    fail_directory_sync_once: AtomicBool,
}

impl SettingsStore {
    /// Loads before any device or mirror renders. A genuine first run writes
    /// `derived`; a failed load starts true and is not derived.
    pub(crate) fn load(roots: Roots, derived: Option<bool>) -> (Arc<Self>, Option<FailureReason>) {
        let mut gate = PersistAfterLoad::default();
        let loaded = AtomicConfig::for_store(&roots, Store::DeckdSettings, None).and_then(|file| {
            let locks = LockSet::exclusive(&roots, [LockName::DeckdSettings])?;
            file.load(&locks)
        });
        let (document, failure, first_run, blocked_version) = match loaded {
            Ok(Loaded::Primary { bytes, snapshot }) => match Document::decode(&bytes) {
                Ok(document) => {
                    gate.arm(snapshot);
                    (document, None, false, false)
                }
                Err(reason) => (
                    Document::failed(&bytes),
                    Some(reason),
                    false,
                    reason == FailureReason::Version,
                ),
            },
            Ok(Loaded::FirstRun { snapshot }) => {
                gate.arm(snapshot);
                (
                    Document::first_run(derived.unwrap_or(true)),
                    None,
                    true,
                    false,
                )
            }
            Ok(Loaded::RecoveryNeeded) => (
                Document::first_run(true),
                Some(FailureReason::RecoveryNeeded),
                false,
                false,
            ),
            Err(error) => (
                Document::first_run(true),
                Some(error.failure_reason()),
                false,
                false,
            ),
        };
        let pending_derivation = first_run && derived.is_none();
        let store = Arc::new(Self {
            roots,
            value: AtomicBool::new(document.follow_theme),
            pending_derivation: AtomicBool::new(pending_derivation),
            state: Mutex::new(State {
                document,
                gate,
                blocked_version,
            }),
            operation: tokio::sync::Mutex::new(()),
            #[cfg(test)]
            fail_directory_sync_once: AtomicBool::new(false),
        });
        let failure = if first_run && let Some(derived) = derived {
            store.persist(derived).err().map(|problem| match problem {
                SaveProblem::Failed(reason) => reason,
                SaveProblem::DurabilityUncertain => FailureReason::Io,
            })
        } else {
            failure
        };
        (store, failure)
    }

    #[must_use]
    pub(crate) fn follow_theme(&self) -> bool {
        self.value.load(Ordering::Acquire)
    }

    pub(crate) fn pending_derivation(&self) -> bool {
        self.pending_derivation.load(Ordering::Acquire)
    }

    pub(crate) async fn operation(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.operation.lock().await
    }

    pub(crate) fn needs_repair(&self) -> bool {
        self.state
            .lock()
            .is_ok_and(|state| state.gate.state() == PersistState::Unarmed)
    }

    /// Publishes a changed value, preserving unknown members.
    pub(crate) fn persist(&self, follow_theme: bool) -> Result<(), SaveProblem> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| SaveProblem::Failed(FailureReason::Io))?;
        if state.blocked_version {
            return Err(SaveProblem::Failed(FailureReason::Version));
        }
        state.document.follow_theme = follow_theme;
        let bytes = state.document.encode().map_err(SaveProblem::Failed)?;
        let file = AtomicConfig::for_store(&self.roots, Store::DeckdSettings, None)
            .map_err(|error| save_problem(&error))?;
        let locks = LockSet::exclusive(&self.roots, [LockName::DeckdSettings])
            .map_err(|error| save_problem(&error))?;
        #[cfg(test)]
        if self.fail_directory_sync_once.swap(false, Ordering::AcqRel) {
            myxstream_store::fail_directory_sync_after(0);
        }
        let outcome = match state.gate.state() {
            PersistState::Unarmed => file
                .replace_failed_primary(&locks, &mut state.gate, &bytes, |candidate| {
                    Document::decode(candidate).map(|_| ())
                })
                .map(|_| ())
                .map_err(|error| restore_problem(&error)),
            PersistState::RereadRequired => {
                Self::reconcile(&file, &locks, &mut state, follow_theme)
            }
            PersistState::Armed => match file.commit(&locks, &mut state.gate, &bytes) {
                Ok(_) => Ok(()),
                Err(
                    StoreError::Conflict | StoreError::RereadRequired | StoreError::RecoveryNeeded,
                ) => Self::reconcile(&file, &locks, &mut state, follow_theme),
                Err(error) => Err(save_problem(&error)),
            },
        };
        if outcome.is_ok() || matches!(outcome, Err(SaveProblem::DurabilityUncertain)) {
            self.value.store(follow_theme, Ordering::Release);
            self.pending_derivation.store(false, Ordering::Release);
        }
        outcome
    }

    fn reconcile(
        file: &AtomicConfig,
        locks: &LockSet,
        state: &mut State,
        follow_theme: bool,
    ) -> Result<(), SaveProblem> {
        match file.load(locks).map_err(|error| save_problem(&error))? {
            Loaded::Primary { bytes, snapshot } => {
                state.document = match Document::decode(&bytes) {
                    Ok(document) => {
                        state.blocked_version = false;
                        document
                    }
                    Err(FailureReason::Version) => {
                        state.blocked_version = true;
                        return Err(SaveProblem::Failed(FailureReason::Version));
                    }
                    Err(_) => Document::failed(&bytes),
                };
                state.gate.arm(snapshot);
            }
            Loaded::FirstRun { snapshot } => {
                state.document = Document::first_run(follow_theme);
                state.blocked_version = false;
                state.gate.arm(snapshot);
            }
            Loaded::RecoveryNeeded => {
                state.document.follow_theme = follow_theme;
                let bytes = state.document.encode().map_err(SaveProblem::Failed)?;
                return file
                    .replace_failed_primary(locks, &mut state.gate, &bytes, |candidate| {
                        Document::decode(candidate).map(|_| ())
                    })
                    .map(|_| ())
                    .map_err(|error| restore_problem(&error));
            }
        }
        state.document.follow_theme = follow_theme;
        let bytes = state.document.encode().map_err(SaveProblem::Failed)?;
        file.commit(locks, &mut state.gate, &bytes)
            .map(|_| ())
            .map_err(|error| save_problem(&error))
    }

    /// Restores the validated backup and returns its live value.
    pub(crate) fn restore_backup(&self) -> Result<bool, DeckError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| DeckError::Internal("deck settings store lock poisoned"))?;
        let file = AtomicConfig::for_store(&self.roots, Store::DeckdSettings, None)
            .map_err(|_| not_saved())?;
        let locks =
            LockSet::exclusive(&self.roots, [LockName::DeckdSettings]).map_err(|_| not_saved())?;
        let mut candidate = None;
        let restored = file.restore_backup(&locks, &mut state.gate, |bytes| {
            Document::decode(bytes).map(|document| candidate = Some(document))
        });
        let uncertain = matches!(restored, Err(RestoreError::DurabilityUncertain { .. }));
        if !uncertain {
            restored.map_err(|error| map_restore_error(&error))?;
        }
        state.document = candidate.ok_or(DeckError::Internal(
            "restored deck settings were not decoded",
        ))?;
        state.blocked_version = false;
        self.pending_derivation.store(false, Ordering::Release);
        self.value
            .store(state.document.follow_theme, Ordering::Release);
        if uncertain {
            Err(DeckError::SaveUnconfirmed {
                store: DeckStore::DeckdSettings,
                item: None,
            })
        } else {
            Ok(state.document.follow_theme)
        }
    }

    pub(crate) fn status(&self, problem: SaveProblem) -> Option<DeckStoreStatus> {
        let (state, reason) = match problem {
            SaveProblem::Failed(reason) => {
                (StoreState::Failed, Some(crate::wire::store_failure(reason)))
            }
            SaveProblem::DurabilityUncertain => (StoreState::DurabilityUncertain, None),
        };
        let status = StoreStatus::new(
            StoreName::DeckdSettings,
            None,
            Count::new(1)?,
            state,
            self.roots
                .store_path(Store::DeckdSettings, None)
                .to_string_lossy()
                .into_owned(),
            reason,
        )
        .ok()?;
        DeckStoreStatus::new(status).ok()
    }

    pub(crate) fn armed_status(&self) -> Option<DeckStoreStatus> {
        let status = StoreStatus::new(
            StoreName::DeckdSettings,
            None,
            Count::ZERO,
            StoreState::Armed,
            self.roots
                .store_path(Store::DeckdSettings, None)
                .to_string_lossy()
                .into_owned(),
            None,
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
        store: DeckStore::DeckdSettings,
        item: None,
    }
}

fn map_restore_error(error: &RestoreError) -> DeckError {
    match error {
        RestoreError::NoBackup => DeckError::NoBackup {
            store: BackupStore::DeckdSettings,
            item: None,
        },
        RestoreError::InvalidBackup { reason } => DeckError::InvalidBackup {
            store: BackupStore::DeckdSettings,
            item: None,
            reason: *reason,
        },
        RestoreError::DurabilityUncertain { .. }
        | RestoreError::ReloadFailed { .. }
        | RestoreError::MovedAsideNotPublished { .. } => DeckError::SaveUnconfirmed {
            store: DeckStore::DeckdSettings,
            item: None,
        },
        _ => not_saved(),
    }
}

pub(crate) fn validate(bytes: &[u8]) -> Result<bool, FailureReason> {
    Document::decode(bytes).map(|document| document.follow_theme)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod impl_tests;
