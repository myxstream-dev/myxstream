//! Namespace `deck`: the whole-deck snapshot and the
//! daemon-wide desktop-application and hotkey-preset look-ups, with the
//! look-up DTOs.

use myxstream_core::ids::{MAX_DESKTOP_ID_BYTES, is_desktop_id};
use serde::{Deserialize, Serialize};

use super::common::AuthoringHead;
use super::device::{DeviceState, DeviceType};
use super::status::DeckStatus;
use super::values::{checked, ensure, violation};
use crate::dto::audio::method;
use crate::error::Reason;
use crate::types::{
    BoundedVec, ExternalText, Float, FloatRange, Revision, Text, ValueError, string_wire_type,
};

/// The most known devices.
pub const MAX_DEVICES: usize = 64;

/// A snapshot can also carry up to 64 retained collections without a device.
pub const MAX_DEVICE_ROWS: usize = 2 * MAX_DEVICES;

/// `deck.doublePressSeconds`: a positive runtime gesture window, capped at
/// ten seconds so a corrupt peer cannot turn editor feedback into an
/// unbounded duration.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DoublePressSecondsRange;

impl FloatRange for DoublePressSecondsRange {
    const MIN: f64 = 0.001;
    const MAX: f64 = 10.0;
}

/// The runtime double-press window, in seconds.
pub type DoublePressSeconds = Float<DoublePressSecondsRange>;

#[cfg(test)]
mod tests;

/// The members of a [`DeckSnapshot`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeckSnapshotParts {
    /// The stream revision.
    pub revision: Revision,
    /// The deck configuration CAS revision.
    pub catalog_revision: Revision,
    /// The runtime double-press window used by physical deck gestures.
    pub double_press_seconds: DoublePressSeconds,
    /// deckd's status.
    pub status: DeckStatus,
    /// The registry, in registry order.
    pub device_types: BoundedVec<DeviceType, 0, 9>,
    /// Every known device, sorted by serial (≤ 64).
    pub devices: BoundedVec<DeviceState, 0, MAX_DEVICE_ROWS>,
    /// One head per device, in the same order.
    pub authoring: BoundedVec<AuthoringHead, 0, MAX_DEVICE_ROWS>,
}

fn check_snapshot(parts: &DeckSnapshotParts) -> Result<(), ValueError> {
    let types = parts.device_types.as_slice();
    let unique_types = types.iter().enumerate().all(|(index, kind)| {
        types
            .iter()
            .take(index)
            .all(|earlier| earlier.id != kind.id)
    });
    let devices = parts.devices.as_slice();
    let sorted = devices.windows(2).all(
        |pair| matches!(pair, [first, second] if first.parts().serial < second.parts().serial),
    );
    let heads = parts.authoring.as_slice();
    let aligned = heads.len() == devices.len()
        && heads
            .iter()
            .zip(devices)
            .all(|(head, device)| head.device_id == device.parts().device_id);
    ensure(unique_types && sorted && aligned)
}

checked! {
    /// `deck.snapshot` result (≤ 6,175,152 B): device types
    /// unique; devices sorted by serial; one head per device, in order.
    #[derive(Eq)]
    pub struct DeckSnapshot(DeckSnapshotParts) = check_snapshot;
}

/// A desktop entry id, bounded to 255 UTF-8 bytes.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct DesktopId(String);

impl DesktopId {
    /// The id, if it matches the grammar.
    ///
    /// # Errors
    ///
    /// Returns `too_long` or `bad_format`.
    pub fn new(text: impl Into<String>) -> Result<Self, ValueError> {
        let text = text.into();
        if text.len() > MAX_DESKTOP_ID_BYTES {
            return Err(violation(Reason::TooLong));
        }
        if !is_desktop_id(&text) {
            return Err(violation(Reason::BadFormat));
        }
        Ok(Self(text))
    }

    /// The id.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

string_wire_type!(DesktopId);

/// Desktop-entry text, normalised on admission.
pub type EntryText = ExternalText<255>;

/// One desktop application (`DesktopApplication`).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopApplication {
    /// The desktop entry id.
    pub id: DesktopId,
    /// Its name (the id when empty).
    pub name: EntryText,
    /// Its window class (`""` when invalid).
    pub wm_class: EntryText,
    /// Its executable (`""` when invalid).
    pub executable: EntryText,
}

/// One AI agent offered by the action editor.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiUsageAgentSource {
    /// Record id stored in action settings.
    pub id: EntryText,
    /// Clean display name.
    pub name: EntryText,
    /// Named limit windows in record order (≤ 128).
    #[serde(default, skip_serializing_if = "BoundedVec::is_empty")]
    pub limits: BoundedVec<EntryText, 0, 128>,
}

/// `deck.listDesktopApplications` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplicationsResult {
    /// The stream revision.
    pub revision: Revision,
    /// Sorted by case-folded name, then id (≤ 2048).
    pub applications: BoundedVec<DesktopApplication, 0, 2048>,
    /// Ids whose MIME types include `x-scheme-handler/https` (≤ 2048).
    pub browser_ids: BoundedVec<DesktopId, 0, 2048>,
    /// Agents with an admitted usage record (≤ 2048).
    #[serde(default, skip_serializing_if = "BoundedVec::is_empty")]
    pub ai_agents: BoundedVec<AiUsageAgentSource, 0, 2048>,
}

/// A hotkey modifier token (action-settings, verbatim).
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Modifier {
    /// `CTRL`.
    Ctrl,
    /// `ALT`.
    Alt,
    /// `SHIFT`.
    Shift,
    /// `SUPER`.
    Super,
    /// `CTRL_L`.
    CtrlL,
    /// `CTRL_R`.
    CtrlR,
    /// `SHIFT_L`.
    ShiftL,
    /// `SHIFT_R`.
    ShiftR,
    /// `ALT_L`.
    AltL,
    /// `ALT_R`.
    AltR,
    /// `SUPER_L`.
    SuperL,
    /// `SUPER_R`.
    SuperR,
}

impl Modifier {
    /// The generic modifier of the family (`CTRL` for `CTRL_L`).
    #[must_use]
    pub const fn family(self) -> Self {
        match self {
            Self::Ctrl | Self::CtrlL | Self::CtrlR => Self::Ctrl,
            Self::Alt | Self::AltL | Self::AltR => Self::Alt,
            Self::Shift | Self::ShiftL | Self::ShiftR => Self::Shift,
            Self::Super | Self::SuperL | Self::SuperR => Self::Super,
        }
    }
}

/// The members of a [`Hotkey`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct HotkeyParts {
    /// The modifiers (≤ 4, one per family).
    pub mods: BoundedVec<Modifier, 0, 4>,
    /// The key token, or `""`.
    pub key: Text<32>,
}

fn check_hotkey(parts: &HotkeyParts) -> Result<(), ValueError> {
    let mods = parts.mods.as_slice();
    let one_per_family = mods.iter().enumerate().all(|(index, modifier)| {
        mods.iter()
            .take(index)
            .all(|earlier| earlier.family() != modifier.family())
    });
    ensure(one_per_family && !(mods.is_empty() && parts.key.as_str().is_empty()))
}

checked! {
    /// A hotkey (`Hotkey`): at most one modifier per family, and
    /// not both empty. The key token vocabulary is the built-in validator's.
    #[derive(Eq)]
    pub struct Hotkey(HotkeyParts) = check_hotkey;
}

/// One hotkey preset (`HotkeyPreset`).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct HotkeyPreset {
    /// The preset group.
    pub group: Text<64>,
    /// The preset label.
    pub label: Text<64>,
    /// The hotkey: the live binding, else the table default.
    pub hotkey: Hotkey,
}

/// `deck.listHotkeyPresets` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PresetsResult {
    /// The stream revision.
    pub revision: Revision,
    /// The fixed table, in table order (≤ 64).
    pub presets: BoundedVec<HotkeyPreset, 0, 64>,
}

method!(
    /// `deck.snapshot`.
    Snapshot,
    "deck.snapshot",
    NoParams,
    DeckSnapshot
);
method!(
    /// `deck.listDesktopApplications`.
    ListDesktopApplications,
    "deck.listDesktopApplications",
    NoParams,
    ApplicationsResult
);
method!(
    /// `deck.listHotkeyPresets`.
    ListHotkeyPresets,
    "deck.listHotkeyPresets",
    NoParams,
    PresetsResult
);
