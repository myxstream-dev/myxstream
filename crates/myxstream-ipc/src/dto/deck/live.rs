//! Live slots (`LiveSlot`): the runtime state and face of each
//! slot on a device's deployed page, from `deck.device.getFrames` and the
//! realtime `deck.device.frame`.

use serde::{Deserialize, Serialize};

use super::common::{SlotKind, StoredIssue, TriggerDescriptions};
use super::layout::{MAX_PAGE_DIALS, MAX_PAGE_KEYS};
use super::values::{DialImage, checked, ensure};
use crate::dto::audio::values::SendLevel;
use crate::types::{
    BoundedVec, Count, Digest, HexColor, Id, StateIndex, Text, ValueError, non_null, nullable,
};

/// Audio feedback for an audio action, in `ControlRow` units.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct LiveAudio {
    /// The volume (all faders reach 1.0), or `null`.
    #[serde(deserialize_with = "nullable")]
    pub volume: Option<SendLevel>,
    /// Muted (a held momentary Mute reports `true`), or `null`.
    #[serde(deserialize_with = "nullable")]
    pub muted: Option<bool>,
    /// Monitored, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub monitored: Option<bool>,
    /// Routed, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub routed: Option<bool>,
}

/// A dial's composition and plugin trigger descriptions.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveDial {
    /// The active child of a composition, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub active_child: Option<Count>,
    /// The composition's children, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub children: Option<Count>,
    /// Plugin trigger descriptions (normalised on admission).
    pub triggers: TriggerDescriptions,
}

/// The Neo's two touch points as the device lights them,
/// carried by the `infobar` slot so the GUI plate shows the
/// same colour as the device.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveTouchPoints {
    /// The colour both touch points show.
    pub rgb: HexColor,
    /// `true` while the face's touch tint lights them (there is another
    /// page); `false` when they show the dim surface colour (one page).
    pub lit: bool,
}

/// Which answer a Trigger gesture started.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LiveTriggerOutcome {
    /// The grow and spring back.
    Success,
    /// The sideways shake.
    Failure,
}

/// A dial Trigger tile's one-shot answer signal, played locally by the GUI.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveTriggerFeedback {
    /// Left, press or right as 0, 1 or 2.
    pub slot: u8,
    /// Deckd-owned sequence number; a changed value starts one answer.
    pub seq: Count,
    /// The gesture's result, which selects the timeline.
    pub outcome: LiveTriggerOutcome,
}

/// A slot's status or readout, `Text(128)`.
pub type SlotStatus = Text<128>;

/// What a published slot table shows (`source`): the live
/// page, or a presentation that replaces it on the device.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FrameSource {
    /// The live page's composition.
    Page,
    /// Screensaver tiles; every `controlId` is `null`.
    Screensaver,
    /// The brand wall; every `controlId` is `null`.
    Brand,
    /// A virtual deck's set-up preview tiles; every `controlId` is `null`.
    SetupPreview,
    /// Nothing composed: an empty slot table.
    None,
}

/// The members of a [`LiveSlot`].
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveSlotParts {
    /// The slot kind.
    pub kind: SlotKind,
    /// The slot index on the deployed page.
    pub index: Count,
    /// The deployed control, or `null` for an empty slot.
    #[serde(deserialize_with = "nullable")]
    pub control_id: Option<Id>,
    /// SHA-256 of the composed RGBA face, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub fingerprint: Option<Digest>,
    /// Keys: the presented state; `null` for dials.
    #[serde(deserialize_with = "nullable")]
    pub state_index: Option<StateIndex>,
    /// The slot's report or readout, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub status: Option<SlotStatus>,
    /// The failed validation of an invalid control or one of its members.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub invalid: Option<StoredIssue>,
    /// False for "Device disconnected", unavailable targets and the like.
    pub available: bool,
    /// Audio feedback, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub audio: Option<LiveAudio>,
    /// Dials only: composition and triggers; `null` for keys.
    #[serde(deserialize_with = "nullable")]
    pub dial: Option<LiveDial>,
    /// Presses ignored while this control's container was already running;
    /// absent means zero.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub busy_presses: Option<Count>,
    /// The face: `DataUri(64 KiB, 512)` for keys, `DataUri(96 KiB, 800)` for
    /// dials; always `null` in a realtime frame.
    #[serde(deserialize_with = "nullable")]
    pub image: Option<DialImage>,
    /// The `infobar` slot only: the Neo touch points' colour;
    /// absent on every other slot and while the slot awaits its face.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub touch_points: Option<LiveTouchPoints>,
    /// A dial Action Trigger's one-shot failure signal. The GUI plays the
    /// signed timeline locally from the published rest face.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub trigger_feedback: Option<LiveTriggerFeedback>,
}

/// Whether `image` is within the key-face bound, `DataUri(64 KiB, 512)`.
fn is_key_face(image: &DialImage) -> bool {
    image.png().len() <= 65_536 && image.width() <= 512 && image.height() <= 512
}

fn check_slot(parts: &LiveSlotParts) -> Result<(), ValueError> {
    let trigger_feedback_valid = parts
        .trigger_feedback
        .is_none_or(|feedback| feedback.slot <= 2 && feedback.seq != Count::ZERO);
    ensure(match parts.kind {
        SlotKind::Key => {
            parts.dial.is_none()
                && parts.touch_points.is_none()
                && parts.trigger_feedback.is_none()
                && parts.image.as_ref().is_none_or(is_key_face)
        }
        SlotKind::Dial => {
            parts.state_index.is_none() && parts.touch_points.is_none() && trigger_feedback_valid
        }
        // The Neo Infobar: one display-only face at index 0.
        SlotKind::Infobar => {
            parts.state_index.is_none()
                && parts.dial.is_none()
                && parts.trigger_feedback.is_none()
                && parts.index.get() == 0
        }
    })
}

checked! {
    /// One slot of the deployed page (`LiveSlot`): a key has no
    /// `dial` and a key-sized face; a dial has no `stateIndex`.
    pub struct LiveSlot(LiveSlotParts) = check_slot;
}

/// The most slots of a deployed page: every key, then every dial, then the
/// Neo Infobar.
pub const MAX_LIVE_SLOTS: usize = MAX_PAGE_KEYS + MAX_PAGE_DIALS + 1;

fn check_slots(slots: &BoundedVec<LiveSlot, 0, MAX_LIVE_SLOTS>) -> Result<(), ValueError> {
    let slots = slots.as_slice();
    let keys = slots
        .iter()
        .take_while(|slot| slot.parts().kind == SlotKind::Key)
        .count();
    let (key_slots, rest) = slots.split_at(keys);
    let dials = rest
        .iter()
        .take_while(|slot| slot.parts().kind == SlotKind::Dial)
        .count();
    let (dial_slots, infobar_slots) = rest.split_at(dials);
    let ascending = |run: &[LiveSlot]| {
        run.windows(2).all(
            |pair| matches!(pair, [first, second] if first.parts().index < second.parts().index),
        )
    };
    ensure(
        infobar_slots
            .iter()
            .all(|slot| slot.parts().kind == SlotKind::Infobar)
            && infobar_slots.len() <= 1
            && key_slots.len() <= MAX_PAGE_KEYS
            && dial_slots.len() <= MAX_PAGE_DIALS
            && ascending(key_slots)
            && ascending(dial_slots),
    )
}

checked! {
    /// A deployed page's slots: keys then dials, each by ascending index,
    /// then at most one Neo Infobar slot; at most 36 keys and 6 dials (the
    /// registry maxima).
    pub struct LiveSlots(BoundedVec<LiveSlot, 0, MAX_LIVE_SLOTS>) = check_slots;
}
