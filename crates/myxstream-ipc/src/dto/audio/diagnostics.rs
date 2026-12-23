//! Namespace `diagnostics`: the core
//! diagnostics envelope with audiod's three sections.
//!
//! `SessionDiagnostics` is defined here because audiod is the first daemon
//! to need it; it follows the core envelope exactly and carries nothing
//! audiod-specific. `IpcCounters` and `AppId` are
//! the core's, from `dto::system`; `ipc` is filled from the server's
//! `Hub::counters`.

use serde::{Deserialize, Deserializer, Serialize};

use super::method;
use super::mixer::{AudioBackend, RealtimePath};
use super::model::AudioStore;
use super::values::{BoundedMap, NonNegativeRange, Quantised};
use crate::codec::reject;
pub use crate::dto::system::{AppId, IpcCounters};
use crate::error::Reason;
use crate::types::{
    BoundedVec, Count, Float, Int, StoreFailure, StoreState, Text, Timestamp, ValueError, nullable,
};

method!(
    /// `diagnostics.get`.
    Get,
    "diagnostics.get",
    NoParams,
    AudioDiagnostics
);

/// audiod's `SessionDiagnostics` counter names.
pub const COUNTERS: [&str; 7] = [
    "starts",
    "pinReconciliations",
    "pinReconciliationFailures",
    "outputDiscoveryPasses",
    "outputDiscoveryFailures",
    "hostReapplies",
    "hostFailures",
];
/// audiod's gauge names.
pub const GAUGES: [&str; 4] = [
    "deviceRowsOmitted",
    "meterWatches",
    "deviceMonitorResolutionFailures",
    "scopeTaps",
];
/// audiod's timing names.
pub const TIMINGS: [&str; 2] = ["pinReconcile", "mutation"];

/// A diagnostics name: `[A-Za-z0-9._-]{1,64}`.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct DiagnosticName(String);

impl DiagnosticName {
    /// The name, if it matches the grammar.
    ///
    /// # Errors
    ///
    /// Returns `too_short`, `too_long` or `bad_format`.
    pub fn new(text: impl Into<String>) -> Result<Self, ValueError> {
        let text = text.into();
        if text.is_empty() {
            return Err(ValueError::new(Reason::TooShort));
        }
        if text.len() > 64 {
            return Err(ValueError::new(Reason::TooLong));
        }
        if !text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        {
            return Err(ValueError::new(Reason::BadFormat));
        }
        Ok(Self(text))
    }

    /// The name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

crate::types::string_wire_type!(DiagnosticName);

/// A finite number `≥ 0`.
pub type NonNegative = Float<NonNegativeRange>;

/// `SessionDiagnostics.counters`: at most 128 counters, sorted by name.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Counters(BoundedMap<DiagnosticName, Count, 128>);

impl Counters {
    /// The counters, if their names are strictly ascending.
    ///
    /// # Errors
    ///
    /// Returns `too_many` or `bad_format` (unsorted or repeated).
    pub fn new(entries: Vec<(DiagnosticName, Count)>) -> Result<Self, ValueError> {
        let sorted = entries
            .windows(2)
            .all(|pair| matches!(pair, [first, second] if first.0 < second.0));
        if !sorted {
            return Err(ValueError::new(Reason::BadFormat));
        }
        BoundedMap::new(entries).map(Self)
    }

    /// The counters, by name.
    #[must_use]
    pub fn as_slice(&self) -> &[(DiagnosticName, Count)] {
        self.0.as_slice()
    }
}

impl<'de> Deserialize<'de> for Counters {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let map = BoundedMap::<DiagnosticName, Count, 128>::deserialize(deserializer)?;
        Self::new(map.into_vec()).map_err(|error| reject(error.reason()))
    }
}

/// One timing metric.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Timing {
    /// Samples since start.
    pub count: Count,
    /// Samples in the window.
    pub window_count: Count,
    /// Median, ms.
    pub p50_ms: NonNegative,
    /// 95th percentile, ms.
    pub p95_ms: NonNegative,
    /// Maximum, ms.
    pub max_ms: NonNegative,
}

/// A `recentActivity` severity.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// `debug`.
    Debug,
    /// `info`.
    Info,
    /// `warning`.
    Warning,
    /// `error`.
    Error,
}

/// One `recentActivity` entry.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Activity {
    /// Seconds since start.
    pub at_seconds: NonNegative,
    /// What happened.
    pub code: DiagnosticName,
    /// Which part of the daemon.
    pub component: DiagnosticName,
    /// How serious.
    pub severity: Severity,
    /// The outcome.
    pub outcome: DiagnosticName,
}

/// `SessionDiagnostics.bounds`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsBounds {
    /// 512.
    pub timing_samples_per_metric: Count,
    /// 50.
    pub recent_activity: Count,
}

/// `SessionDiagnostics`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDiagnostics {
    /// Uptime, seconds, millisecond resolution.
    pub uptime_seconds: Quantised<NonNegativeRange, 3>,
    /// Counters, sorted by name.
    pub counters: Counters,
    /// Gauges (at most 128).
    pub gauges: BoundedMap<DiagnosticName, NonNegative, 128>,
    /// Timings (at most 64).
    pub timings: BoundedMap<DiagnosticName, Timing, 64>,
    /// Recent activity, oldest first (at most 50).
    pub recent_activity: BoundedVec<Activity, 0, 50>,
    /// The constants.
    pub bounds: DiagnosticsBounds,
}

/// The diagnostics `component`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Component {
    /// audiod.
    Audio,
    /// deckd.
    Deck,
}

/// audiod's `state` section.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DaemonState {
    /// Whether the engine is running.
    pub running: bool,
    /// Always `pipewire`.
    pub backend: AudioBackend,
    /// Always `pipewire`.
    pub meter: AudioBackend,
    /// The realtime path of the managed children.
    pub realtime: RealtimePath,
}

/// audiod's `model` section.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCounts {
    /// Input Channels.
    pub input_channels: Count,
    /// Output Channels.
    pub output_channels: Count,
    /// Routes.
    pub routes: Count,
}

/// One `persistence` row: a `StoreStatus` without `path` (redacted),
/// as `{store, state, reason}`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StoreHealth {
    /// The store.
    pub store: AudioStore,
    /// Its state.
    pub state: StoreState,
    /// Why the load failed, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub reason: Option<StoreFailure>,
}

/// The `diagnostics.get` result: the core envelope plus `state`, `model`
/// and `persistence`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioDiagnostics {
    /// `1`.
    pub schema_version: Int<1, 1>,
    /// When the snapshot was taken.
    pub generated_at: Timestamp,
    /// `audio`.
    pub component: Component,
    /// `app.myxstream.audio`.
    pub app_id: AppId,
    /// Product version.
    pub version: Text<64>,
    /// `1`.
    pub protocol: Int<1, 1>,
    /// Process-wide counters.
    pub daemon: SessionDiagnostics,
    /// IPC counters.
    pub ipc: IpcCounters,
    /// Engine state.
    pub state: DaemonState,
    /// Model sizes.
    pub model: ModelCounts,
    /// The stores, without paths (at most 3, each at most once).
    pub persistence: StoreHealths,
}

/// `persistence` of `diagnostics.get`: at most three rows, each audiod store
/// at most once. A repeated store is `duplicate` at its index.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct StoreHealths(BoundedVec<StoreHealth, 0, 3>);

impl StoreHealths {
    /// The rows, if no store repeats.
    ///
    /// # Errors
    ///
    /// Returns `too_many` or `duplicate`.
    pub fn new(rows: Vec<StoreHealth>) -> Result<Self, ValueError> {
        if first_repeat(&rows).is_some() {
            return Err(ValueError::new(Reason::Duplicate));
        }
        BoundedVec::new(rows).map(Self)
    }

    /// The rows.
    #[must_use]
    pub fn as_slice(&self) -> &[StoreHealth] {
        self.0.as_slice()
    }
}

fn first_repeat(rows: &[StoreHealth]) -> Option<usize> {
    rows.iter().enumerate().find_map(|(index, row)| {
        rows.iter()
            .take(index)
            .any(|earlier| earlier.store == row.store)
            .then_some(index)
    })
}

impl<'de> Deserialize<'de> for StoreHealths {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let rows = BoundedVec::<StoreHealth, 0, 3>::deserialize(deserializer)?;
        match first_repeat(rows.as_slice()) {
            Some(index) => Err(crate::codec::reject_item(Reason::Duplicate, index)),
            None => Ok(Self(rows)),
        }
    }
}
