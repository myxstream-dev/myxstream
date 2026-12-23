//! The offline store tools' reports.
//!
//! `myxstream-audiod` and `myxstream-deckd` run in their tool mode
//! (`check-config --json`, `restore-backup --json -- <store> [<item-id>]`)
//! and print one report on stdout; the CLI decodes it here. The reports are
//! a process interface between binaries of one package set, not a socket
//! method and not a public API.
//!
//! - Encoding: the product encoder, pretty form, via
//!   [`crate::codec::encode_pretty`].
//! - Decoding: [`decode_check_report`] and [`decode_restore_report`] parse
//!   strictly (duplicate keys, non-finite numbers and unknown members are
//!   refused) and check every report invariant. A report that does not
//!   decode, breaks an invariant or carries another `schemaVersion` is an
//!   *invalid report* ([`ToolReportError`]).

use myxstream_core::roots::inventory::{Owner, Store};
use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize, Serializer};

use crate::codec::{DecodeError, ParseError, Value, decode, parse, reject};
use crate::error::{Reason, RpcError};
use crate::limits::MAX_PATH_BYTES;
use crate::types::{
    Count, Int, StoreFailure, StoreItemId, StoreName, ValueError, nullable, string_wire_type,
};

/// The most failures a [`StoreCheck`] lists.
pub const MAX_LISTED_FAILURES: usize = 64;

/// Which daemon program wrote a report.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolComponent {
    /// `myxstream-audiod`.
    Audio,
    /// `myxstream-deckd`.
    Deck,
}

impl ToolComponent {
    /// The component's stores, in `StoreName` order, from the one store list
    /// (`myxstream-core::roots::inventory`).
    #[must_use]
    pub fn stores(self) -> Vec<StoreName> {
        Store::ALL
            .into_iter()
            .filter(|store| Self::owning(store.owner()) == self)
            .map(StoreName::from)
            .filter(|store| {
                self == Self::Audio || crate::dto::deck::values::DeckStore::of(*store).is_some()
            })
            .collect()
    }

    /// The component that owns `store`.
    #[must_use]
    pub fn of(store: StoreName) -> Self {
        Self::owning(Store::from(store).owner())
    }

    const fn owning(owner: Owner) -> Self {
        match owner {
            Owner::Audio => Self::Audio,
            Owner::Deck => Self::Deck,
        }
    }
}

/// `StoreCheck.state`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckState {
    /// The load would arm the store.
    Valid,
    /// Nothing is on disk; the load would arm the defaults.
    FirstRun,
    /// At least one failure is listed.
    Failed,
    /// The store's lock set could not be taken within 5 s; not checked.
    Busy,
}

/// `StoreFailure.backup`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupState {
    /// The sibling `.bak` validates as a restore would.
    Valid,
    /// The sibling `.bak` does not validate (`backupReason` says why).
    Invalid,
    /// There is no `.bak`.
    Absent,
    /// The store keeps none, or the failure concerns a whole multi-file store.
    NotKept,
}

/// `RestoreReport.outcome`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RestoreOutcome {
    /// The backup was published and validated.
    Restored,
    /// The backup's bytes were published, but their durability or the reload
    /// that validates them could not be confirmed; the store must be checked
    /// again.
    Unconfirmed,
    /// The owner refused; `error` says why.
    Refused,
    /// Another holder has the instance lock (the daemon or a second restore).
    DaemonRunning,
    /// The runtime directory check or the instance lock failed otherwise.
    LockFailed,
}

/// A report `path`: absolute, at most 4096 UTF-8 bytes, no NUL.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct ReportPath(String);

impl ReportPath {
    /// The path, if it is absolute, bounded and free of NUL.
    ///
    /// # Errors
    ///
    /// `too_long` or `bad_format`.
    pub fn new(path: impl Into<String>) -> Result<Self, ValueError> {
        let path = path.into();
        if path.len() > MAX_PATH_BYTES {
            return Err(ValueError::new(Reason::TooLong));
        }
        if !path.starts_with('/') || path.contains('\0') {
            return Err(ValueError::new(Reason::BadFormat));
        }
        Ok(Self(path))
    }

    /// The path.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

string_wire_type!(ReportPath);

/// One failed item or store-level failure.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FailureReport {
    /// The item, or `null` for a store-level failure (or a single-file store).
    #[serde(deserialize_with = "nullable")]
    pub item_id: Option<StoreItemId>,
    /// The file (or, for a store-level failure, the store's directory).
    pub path: ReportPath,
    /// Why the load fails.
    pub reason: StoreFailure,
    /// The sibling backup's state.
    pub backup: BackupState,
    /// Why the backup is invalid; set exactly when `backup` is `invalid`.
    #[serde(deserialize_with = "nullable")]
    pub backup_reason: Option<StoreFailure>,
}

/// One store's result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StoreCheck {
    /// Which store.
    pub store: StoreName,
    /// The file of a single-file store, the directory of a multi-file one.
    pub path: ReportPath,
    /// The result.
    pub state: CheckState,
    /// How many items the load examined.
    pub items: Count,
    /// How many items failed (at least the number listed).
    pub failed_count: Count,
    /// The first [`MAX_LISTED_FAILURES`] failures, store-level first, then
    /// by ascending item id.
    pub failures: Vec<FailureReport>,
    /// Contained issues in records of an otherwise usable store.
    #[serde(default, skip_serializing_if = "crate::types::BoundedVec::is_empty")]
    pub warnings: crate::dto::deck::common::StoredIssues,
    /// Additional retained issues beyond the displayed limit.
    #[serde(default, skip_serializing_if = "Count::is_zero")]
    pub more_warnings: Count,
}

/// The `check-config` report.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CheckReport {
    component: ToolComponent,
    stores: Vec<StoreCheck>,
}

/// The `restore-backup` report.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RestoreReport {
    component: ToolComponent,
    store: StoreName,
    item_id: Option<StoreItemId>,
    path: ReportPath,
    outcome: RestoreOutcome,
    error: Option<RpcError>,
}

/// Why a tool's stdout is an invalid report.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ToolReportError {
    /// Not one strict JSON value.
    #[error("the report is not valid JSON: {0}")]
    Parse(#[from] ParseError),
    /// The JSON does not decode as the report DTO.
    #[error("the report does not decode: {0}")]
    Decode(#[from] DecodeError),
    /// A report invariant is broken.
    #[error("the report breaks an invariant: {0}")]
    Invariant(&'static str),
}

impl CheckReport {
    /// A report, if it satisfies the report invariants: every store of `component`
    /// once, in `StoreName` order, each [`StoreCheck`] consistent.
    ///
    /// # Errors
    ///
    /// The first broken invariant.
    pub fn new(component: ToolComponent, stores: Vec<StoreCheck>) -> Result<Self, ToolReportError> {
        let names: Vec<StoreName> = stores.iter().map(|check| check.store).collect();
        if names != component.stores() {
            return Err(ToolReportError::Invariant(
                "stores are not the component's stores in StoreName order",
            ));
        }
        for check in &stores {
            check_store(check)?;
        }
        Ok(Self { component, stores })
    }

    /// Which program wrote the report.
    #[must_use]
    pub const fn component(&self) -> ToolComponent {
        self.component
    }

    /// The stores, in `StoreName` order.
    #[must_use]
    pub fn stores(&self) -> &[StoreCheck] {
        &self.stores
    }
}

fn check_store(check: &StoreCheck) -> Result<(), ToolReportError> {
    let invariant = |ok: bool, text| {
        if ok {
            Ok(())
        } else {
            Err(ToolReportError::Invariant(text))
        }
    };
    let listed = check.failures.len();
    invariant(
        check.more_warnings.get() == 0
            || check.warnings.as_slice().len() == crate::dto::deck::common::MAX_STORED_ISSUES,
        "more warnings require a full warning list",
    )?;
    invariant(
        check.warnings.is_empty() || check.state == CheckState::Valid,
        "only a usable store reports contained warnings",
    )?;
    invariant(
        listed <= MAX_LISTED_FAILURES,
        "more than 64 failures listed",
    )?;
    match check.state {
        CheckState::Failed => invariant(
            listed >= 1 && check.failed_count.get() >= u64::try_from(listed).unwrap_or(u64::MAX),
            "a failed store lists no failure or undercounts them",
        )?,
        CheckState::Busy => invariant(
            check.items.get() == 0 && check.failed_count.get() == 0 && listed == 0,
            "a busy store reports items or failures",
        )?,
        CheckState::FirstRun => invariant(
            check.items.get() == 0 && check.failed_count.get() == 0 && listed == 0,
            "a first-run store reports items or failures",
        )?,
        CheckState::Valid => invariant(
            check.failed_count.get() == 0 && listed == 0,
            "a valid store reports failures",
        )?,
    }
    let multi = check.store.is_multi_file();
    let keeps = check.store.keeps_backup();
    let mut previous: Option<Option<&StoreItemId>> = None;
    for failure in &check.failures {
        invariant(
            multi || failure.item_id.is_none(),
            "a single-file store failure names an item",
        )?;
        let not_kept = !keeps || (multi && failure.item_id.is_none());
        invariant(
            not_kept == (failure.backup == BackupState::NotKept),
            "backup is not_kept exactly for stores without a backup and store-level failures",
        )?;
        invariant(
            failure.backup_reason.is_some() == (failure.backup == BackupState::Invalid),
            "backupReason is set exactly when the backup is invalid",
        )?;
        let current = failure.item_id.as_ref();
        if let Some(previous) = previous {
            let ascending = match (previous, current) {
                (Some(before), Some(after)) => {
                    before.as_str().as_bytes() < after.as_str().as_bytes()
                }
                (None, Some(_)) => true,
                (_, None) => false,
            };
            invariant(
                ascending,
                "failures are not store-level first, then by ascending item id",
            )?;
        }
        previous = Some(current);
    }
    Ok(())
}

impl Serialize for CheckReport {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut object = serializer.serialize_struct("CheckReport", 3)?;
        object.serialize_field("schemaVersion", &1)?;
        object.serialize_field("component", &self.component)?;
        object.serialize_field("stores", &self.stores)?;
        object.end()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CheckReportWire {
    #[expect(
        dead_code,
        reason = "decoding checks the version; the value is always 1"
    )]
    schema_version: Int<1, 1>,
    component: ToolComponent,
    stores: Vec<StoreCheck>,
}

impl RestoreReport {
    /// A report, if it satisfies the report invariants: `store` belongs to
    /// `component`, `itemId` is set exactly for `device_settings` and
    /// `plugin_settings`, and `error` is set exactly when `outcome` is
    /// `refused`.
    ///
    /// # Errors
    ///
    /// The first broken invariant.
    pub fn new(
        component: ToolComponent,
        store: StoreName,
        item_id: Option<StoreItemId>,
        path: ReportPath,
        outcome: RestoreOutcome,
        error: Option<RpcError>,
    ) -> Result<Self, ToolReportError> {
        if ToolComponent::of(store) != component {
            return Err(ToolReportError::Invariant(
                "the store is not the component's",
            ));
        }
        let takes_item = matches!(store, StoreName::DeviceSettings | StoreName::PluginSettings);
        if item_id.is_some() != takes_item {
            return Err(ToolReportError::Invariant(
                "itemId is set exactly for device_settings and plugin_settings",
            ));
        }
        if error.is_some() != (outcome == RestoreOutcome::Refused) {
            return Err(ToolReportError::Invariant(
                "error is set exactly when the outcome is refused",
            ));
        }
        Ok(Self {
            component,
            store,
            item_id,
            path,
            outcome,
            error,
        })
    }

    /// Which program wrote the report.
    #[must_use]
    pub const fn component(&self) -> ToolComponent {
        self.component
    }

    /// The restored store.
    #[must_use]
    pub const fn store(&self) -> StoreName {
        self.store
    }

    /// The restored item.
    #[must_use]
    pub const fn item_id(&self) -> Option<&StoreItemId> {
        self.item_id.as_ref()
    }

    /// The tool's own derivation of the file.
    #[must_use]
    pub fn path(&self) -> &str {
        self.path.as_str()
    }

    /// What happened.
    #[must_use]
    pub const fn outcome(&self) -> RestoreOutcome {
        self.outcome
    }

    /// The refusal, when `outcome` is `refused`.
    #[must_use]
    pub const fn error(&self) -> Option<&RpcError> {
        self.error.as_ref()
    }
}

impl Serialize for RestoreReport {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut object = serializer.serialize_struct("RestoreReport", 7)?;
        object.serialize_field("schemaVersion", &1)?;
        object.serialize_field("component", &self.component)?;
        object.serialize_field("store", &self.store)?;
        object.serialize_field("itemId", &self.item_id)?;
        object.serialize_field("path", &self.path)?;
        object.serialize_field("outcome", &self.outcome)?;
        object.serialize_field("error", &self.error)?;
        object.end()
    }
}

/// The members of a `RestoreReport` other than `error`, which the error
/// table decodes ([`RpcError`] is decoded from the codec's value tree).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RestoreReportWire {
    #[expect(
        dead_code,
        reason = "decoding checks the version; the value is always 1"
    )]
    schema_version: Int<1, 1>,
    component: ToolComponent,
    store: StoreName,
    #[serde(deserialize_with = "nullable")]
    item_id: Option<StoreItemId>,
    path: ReportPath,
    outcome: RestoreOutcome,
    #[expect(dead_code, reason = "decoded separately as an error object")]
    error: serde::de::IgnoredAny,
}

/// Decodes a `check-config` report.
///
/// # Errors
///
/// [`ToolReportError`] for an invalid report.
pub fn decode_check_report(bytes: &[u8]) -> Result<CheckReport, ToolReportError> {
    let value = parse(bytes)?;
    let wire: CheckReportWire = decode(&value)?;
    CheckReport::new(wire.component, wire.stores)
}

/// Decodes a `restore-backup` report. `error` must be `null` or an error
/// object as a daemon would send it (the client's admission).
///
/// # Errors
///
/// [`ToolReportError`] for an invalid report.
pub fn decode_restore_report(bytes: &[u8]) -> Result<RestoreReport, ToolReportError> {
    let value = parse(bytes)?;
    let wire: RestoreReportWire = decode(&value)?;
    let error = match value.member("error") {
        None | Some(Value::Null) => None,
        Some(object) => Some(
            RpcError::from_wire(object)
                .ok_or_else(|| ToolReportError::Decode(reject::<DecodeError>(Reason::BadFormat)))?,
        ),
    };
    RestoreReport::new(
        wire.component,
        wire.store,
        wire.item_id,
        wire.path,
        wire.outcome,
        error,
    )
}

#[cfg(test)]
mod tests;
