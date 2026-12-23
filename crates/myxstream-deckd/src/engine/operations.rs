//! Typed profile and authoring operations admitted by the profile slot.
//!
//! `device_operations` owns physical and virtual device operations.
//! `profile_operations` owns profile, context, and authoring operations.
//! `editing` owns authoring edit and session helpers.
//! `naming` owns device, profile, and import naming helpers.
//! `controls` owns control mutation and validation helpers.
//! `layout` owns layout reflow, retargeting, and grid helpers.
//! `tests` owns focused operation tests.

mod controls;
mod device_operations;
mod editing;
mod layout;
mod naming;
mod profile_operations;

#[cfg(test)]
pub(super) use controls::control_build_error;
pub(crate) use controls::validate_archive_collection;
use controls::{
    Relocation, checked_control_slot, checked_slot, control_ids, copy_infobar_to_pages,
    copy_touch_strip_to_pages, fresh_control_ids, fresh_control_ids_mapped, kept_control_id,
    operation_profile, page_mut, relocate_control, set_control, set_control_with_used, slot_mut,
    state_error, stored_revision, take_control, validate_layout_actions,
};
#[cfg(test)]
use controls::{control_pointer, locate_control};
pub(super) use editing::context_decision;
use editing::{Surfaces, edit_session, fill_random, require_device};
use layout::{
    Grid, first_cut_off, grid_of, merge_settings, merge_virtual_surface, reflow, reindex_layout,
    removal_preview, retarget_layout,
};
pub(super) use naming::fill_installed;
use naming::{
    assign_default_name, control_input_path, editable, effect, empty_profile, fill_collection,
    fresh_layout_ids, fresh_layout_ids_mapped, has_touch_strip, imported_name, index_error,
    invariant, map_archive_validation, name_device, new_page_infobar, next_unnamed_deck,
    profile_effect, require_collection, require_collection_mut, self_application, stored_name,
    unique_name, validate_application, validate_rule_target, workspace,
};

#[cfg(test)]
mod walk_tests;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use myxstream_core::values::Id;
use myxstream_deck_model::casefold::casefold;
use myxstream_deck_model::codec::deck_state as stored;
use myxstream_deck_model::codec::device_settings::{DeviceSettingsDocument, VirtualSurface};
use myxstream_deck_model::codec::values as stored_values;
use myxstream_deck_model::ids::IdAllocator;
use myxstream_ipc::codec::JsonPointer;
use myxstream_ipc::dto::audio::values::AtLeastOne;
use myxstream_ipc::dto::deck::authoring::{self as dto, Created};
use myxstream_ipc::dto::deck::common::{DeviceId, SlotKind};
use myxstream_ipc::dto::deck::device;
use myxstream_ipc::dto::deck::profile;
use myxstream_ipc::dto::deck::values::{HistoryStack, SaverPreset, SleepPreset};
use myxstream_ipc::types::{
    BoundedVec, Controller, Count, Digest, Name, Patch, Revision, UniqueVec,
};
use serde_json::{Map, json};

use super::catalog::SettingsChange;
use super::{
    ActionContract, ArchiveAdmission, Candidate, CandidateCatalog, CommitResult, Effects, Handle,
    HistorySnapshot, Session, Snapshot, desired_target_in,
};
use crate::error::DeckError;
use crate::wire::ControlLocation;

#[cfg(test)]
mod tests;
