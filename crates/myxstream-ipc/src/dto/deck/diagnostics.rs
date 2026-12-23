//! Namespace `diagnostics` on deckd: the core diagnostics
//! envelope with deckd's sections. Every section obeys the core
//! redaction rule: no serial, setting, payload, token, window title, command
//! line, path or file content; devices appear as ordinal labels.

use serde::{Deserialize, Deserializer, Serialize};

use super::device::Firmware;
use super::status::BackendState;
use super::values::{DeckStore, DescriptorId, ModelName, Usb, checked, ensure, violation};
use crate::codec::reject_item;
use crate::dto::audio::diagnostics::{AppId, Component, IpcCounters, SessionDiagnostics};
use crate::dto::audio::method;
use crate::dto::audio::values::BoundedMap;
use crate::dto::plugin::lifecycle::LifecycleState;
use crate::error::Reason;
use crate::types::{
    BoundedVec, Count, Int, StoreFailure, StoreState, Text, Timestamp, ValueError, nullable,
};

/// deckd's `state` section.
#[expect(
    clippy::struct_excessive_bools,
    reason = "a wire DTO: the booleans are the members the wire defines"
)]
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonState {
    /// Whether the engine is running.
    pub running: bool,
    /// The HID backend state.
    pub backend: BackendState,
    /// Whether the backend reports a problem.
    pub backend_problem_present: bool,
    /// Whether the audio peer link is connected.
    pub audio_connected: bool,
    /// Whether the peer link reports a problem.
    pub audio_problem_present: bool,
}

/// A device's ordinal label, `device-N` (1-based, serial order, ≤ 64).
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct DeviceLabel(String);

impl DeviceLabel {
    /// The label of the `ordinal`th device (1…64).
    #[must_use]
    pub fn new(ordinal: u8) -> Option<Self> {
        (1..=64)
            .contains(&ordinal)
            .then(|| Self(format!("device-{ordinal}")))
    }

    /// Parses the wire text.
    ///
    /// # Errors
    ///
    /// Returns `bad_format` or `out_of_range`.
    pub fn parse(text: &str) -> Result<Self, ValueError> {
        let number = text
            .strip_prefix("device-")
            .filter(|number| {
                !number.is_empty()
                    && number.len() <= 2
                    && !number.starts_with('0')
                    && number.bytes().all(|byte| byte.is_ascii_digit())
            })
            .ok_or(violation(Reason::BadFormat))?;
        number
            .parse()
            .ok()
            .and_then(Self::new)
            .ok_or(violation(Reason::OutOfRange))
    }

    /// The label.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Serialize for DeviceLabel {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for DeviceLabel {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(|error| crate::codec::reject(error.reason()))
    }
}

/// One `devices` row; serials are deliberately omitted.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceRow {
    /// The ordinal label.
    pub id: DeviceLabel,
    /// The model.
    pub model: ModelName,
    /// The descriptor.
    pub descriptor_id: DescriptorId,
    /// USB ids, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub usb: Option<Usb>,
    /// Firmware, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub firmware: Option<Firmware>,
    /// Raw unit-information feature report as lower-case hexadecimal, or
    /// `null` when the device does not expose it.
    #[serde(deserialize_with = "nullable")]
    pub unit_information: Option<Text<96>>,
    /// Attached now.
    pub connected: bool,
}

fn check_devices(rows: &BoundedVec<DeviceRow, 0, 64>) -> Result<(), ValueError> {
    ensure(rows.as_slice().iter().enumerate().all(|(index, row)| {
        row.id.as_str().strip_prefix("device-") == Some(&(index + 1).to_string())
    }))
}

checked! {
    /// `devices`: one row per known device, labelled `device-1`… in order.
    #[derive(Eq)]
    pub struct DeviceRows(BoundedVec<DeviceRow, 0, 64>) = check_devices;
}

/// One `persistence` row: a store's `StoreStatus` without `path` and
/// `itemId` (redaction).
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreHealth {
    /// The store.
    pub store: DeckStore,
    /// Its state.
    pub state: StoreState,
    /// How many items failed.
    pub failed_count: Count,
    /// Why the load failed, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub reason: Option<StoreFailure>,
}

/// `persistence`: one row per deckd store, each at most once (≤ 12). A
/// repeated store is `duplicate` at its index.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct StoreHealths(BoundedVec<StoreHealth, 0, 12>);

impl StoreHealths {
    /// The rows, if no store repeats.
    ///
    /// # Errors
    ///
    /// Returns `too_many` or `duplicate`.
    pub fn new(rows: Vec<StoreHealth>) -> Result<Self, ValueError> {
        if first_repeat(&rows).is_some() {
            return Err(violation(Reason::Duplicate));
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
        let rows = BoundedVec::<StoreHealth, 0, 12>::deserialize(deserializer)?;
        match first_repeat(rows.as_slice()) {
            Some(index) => Err(reject_item(Reason::Duplicate, index)),
            None => Ok(Self(rows)),
        }
    }
}

/// deckd's `plugins` section, supplied by the plugin host.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct PluginsSection {
    /// Whether the plugin host is available.
    pub available: bool,
    /// Installed packages.
    pub installed: Count,
    /// Packages per lifecycle state (the plugin wire's `LifecycleState`).
    pub states: BoundedMap<LifecycleState, Count, 5>,
}

/// The product version, `Text(64)`.
pub type Version = Text<64>;

/// The members of a [`DeckDiagnostics`]: the core envelope, then `state`,
/// `devices`, `persistence`, `hardware`, `runtime`, `audioPeer`, `plugins`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeckDiagnosticsParts {
    /// `1`.
    pub schema_version: Int<1, 1>,
    /// When the snapshot was taken.
    pub generated_at: Timestamp,
    /// `deck`.
    pub component: Component,
    /// `app.myxstream.deck`.
    pub app_id: AppId,
    /// The product version.
    pub version: Version,
    /// `1`.
    pub protocol: Int<1, 1>,
    /// Process-wide counters; gauges include `knownDevices`,
    /// `connectedDevices`, `renderTasks`, `renderErrors`,
    /// `hardwareFailures`, `outputRetries`.
    pub daemon: SessionDiagnostics,
    /// IPC counters.
    pub ipc: IpcCounters,
    /// Engine state.
    pub state: DaemonState,
    /// Known devices, without serials.
    pub devices: DeviceRows,
    /// One row per deckd store.
    pub persistence: StoreHealths,
    /// HID gauges and timings (`hidWrite`, …).
    pub hardware: SessionDiagnostics,
    /// Runtime gauges and timings (`nativeDispatch`, …).
    pub runtime: SessionDiagnostics,
    /// The audio peer's counters.
    pub audio_peer: SessionDiagnostics,
    /// The plugin host.
    pub plugins: PluginsSection,
}

fn check_diagnostics(parts: &DeckDiagnosticsParts) -> Result<(), ValueError> {
    ensure(parts.component == Component::Deck && parts.app_id == AppId::Deck)
}

checked! {
    /// The `diagnostics.get` result on deckd:
    /// `component` is `deck` and `appId` deckd's.
    pub struct DeckDiagnostics(DeckDiagnosticsParts) = check_diagnostics;
}

method!(
    /// `diagnostics.get` on deckd.
    Get,
    "diagnostics.get",
    NoParams,
    DeckDiagnostics
);
