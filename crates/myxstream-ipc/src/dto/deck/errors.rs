//! deckd's error sites: one constructor per site, building
//! the row's (code, kind, text, `data`).
//!
//! Notes on the table:
//! - deckd never raises `busy` (its slots queue).
//! - Store backup, load and save failures identify the store and failed item
//!   (`null` for a single-file store), as `StoreStatus` does.
//! - A protected-profile refusal lists `protectedReasons` tokens. A file-admission
//!   refusal names the failed check.
//! - An invalid backup reuses audiod's text (every wire text names one
//!   `FixedText`).
//! - An invalid action setting returns the built-in validator's text, a
//!   [`super::ValidatorText`] the daemon maps from
//!   `myxstream-actions-builtin`'s refusal.
//! - Path, non-file and file-size refusals are re-exported from `text`.
//!   The plugin wire shares these refusals.

use super::common::DeviceId;
use super::profile::ProtectedReasonKind;
use super::store::BackupStore;
use super::text::{DeckText, ValidatorText};
use super::values::{DeckStore, HistoryId};
use crate::codec::JsonPointer;
use crate::dto::audio::AudioText;
use crate::error::{Backend, DataList, DataValue, RpcError};
use crate::types::{Count, Id, PackageId, Revision, StoreFailure, StoreItemId};

pub use super::text::{file_too_large, not_a_file, reserved_location};

/// The checks that a file-admission refusal can name in `data.check`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum FileCheck {
    /// `image_format`.
    ImageFormat,
    /// `image_size`.
    ImageSize,
    /// `image_animated`.
    ImageAnimated,
    /// `image_dimensions`.
    ImageDimensions,
    /// `image_decode`.
    ImageDecode,
    /// `archive`.
    Archive,
    /// `archive_members`.
    ArchiveMembers,
    /// `archive_limits`.
    ArchiveLimits,
    /// `backup_kind`.
    BackupKind,
    /// `backup_manifest`.
    BackupManifest,
    /// `backup_contents`.
    BackupContents,
    /// `backup_resources`.
    BackupResources,
    /// `backup_configuration`.
    BackupConfiguration,
    /// `profile_kind`.
    ProfileKind,
    /// `profile_manifest`.
    ProfileManifest,
    /// `profile_resources`.
    ProfileResources,
    /// `profile_layout`.
    ProfileLayout,
    /// `icon_pack_id`.
    IconPackId,
    /// `icon_pack_count`.
    IconPackCount,
    /// `icon_pack_metadata`.
    IconPackMetadata,
    /// `icon_pack_image`.
    IconPackImage,
}

impl FileCheck {
    /// Every check.
    pub const ALL: [Self; 21] = [
        Self::ImageFormat,
        Self::ImageSize,
        Self::ImageAnimated,
        Self::ImageDimensions,
        Self::ImageDecode,
        Self::Archive,
        Self::ArchiveMembers,
        Self::ArchiveLimits,
        Self::BackupKind,
        Self::BackupManifest,
        Self::BackupContents,
        Self::BackupResources,
        Self::BackupConfiguration,
        Self::ProfileKind,
        Self::ProfileManifest,
        Self::ProfileResources,
        Self::ProfileLayout,
        Self::IconPackId,
        Self::IconPackCount,
        Self::IconPackMetadata,
        Self::IconPackImage,
    ];

    const fn entry(self) -> (&'static str, DeckText) {
        match self {
            Self::ImageFormat => ("image_format", DeckText::FileImageFormat),
            Self::ImageSize => ("image_size", DeckText::FileImageSize),
            Self::ImageAnimated => ("image_animated", DeckText::FileImageAnimated),
            Self::ImageDimensions => ("image_dimensions", DeckText::FileImageDimensions),
            Self::ImageDecode => ("image_decode", DeckText::FileImageDecode),
            Self::Archive => ("archive", DeckText::FileArchive),
            Self::ArchiveMembers => ("archive_members", DeckText::FileArchiveMembers),
            Self::ArchiveLimits => ("archive_limits", DeckText::FileArchiveLimits),
            Self::BackupKind => ("backup_kind", DeckText::FileBackupKind),
            Self::BackupManifest => ("backup_manifest", DeckText::FileBackupManifest),
            Self::BackupContents => ("backup_contents", DeckText::FileBackupContents),
            Self::BackupResources => ("backup_resources", DeckText::FileBackupResources),
            Self::BackupConfiguration => {
                ("backup_configuration", DeckText::FileBackupConfiguration)
            }
            Self::ProfileKind => ("profile_kind", DeckText::FileProfileKind),
            Self::ProfileManifest => ("profile_manifest", DeckText::FileProfileManifest),
            Self::ProfileResources => ("profile_resources", DeckText::FileProfileResources),
            Self::ProfileLayout => ("profile_layout", DeckText::FileProfileLayout),
            Self::IconPackId => ("icon_pack_id", DeckText::FileIconPackId),
            Self::IconPackCount => ("icon_pack_count", DeckText::FileIconPackCount),
            Self::IconPackMetadata => ("icon_pack_metadata", DeckText::FileIconPackMetadata),
            Self::IconPackImage => ("icon_pack_image", DeckText::FileIconPackImage),
        }
    }

    /// The `snake_case` check id.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        self.entry().0
    }

    /// The check's fixed text.
    #[must_use]
    pub const fn text(self) -> DeckText {
        self.entry().1
    }
}

/// The container rule that a child breaks.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ContainerRule {
    /// `container_member`: a non-null member the parent does not own, or a
    /// `slot` outside the parent's declared options.
    Member,
    /// `container_required`: a required member (`slot`) is null or missing.
    Required,
}

/// A `limit` that is a constant of this document (always ≤ 2^53 − 1).
fn limit(value: u64) -> Count {
    Count::new(value).unwrap_or(Count::MAX)
}

fn text(value: &str) -> DataValue {
    DataValue::from(value.to_owned())
}

fn path(pointer: &JsonPointer) -> DataValue {
    DataValue::from(pointer.as_str().to_owned())
}

fn item(item_id: Option<&StoreItemId>) -> DataValue {
    item_id.map_or(DataValue::Null, |id| text(id.as_str()))
}

const fn failure_token(reason: StoreFailure) -> &'static str {
    match reason {
        StoreFailure::Syntax => "syntax",
        StoreFailure::Version => "version",
        StoreFailure::Size => "size",
        StoreFailure::Bounds => "bounds",
        StoreFailure::Identity => "identity",
        StoreFailure::Reference => "reference",
        StoreFailure::Permissions => "permissions",
        StoreFailure::Ownership => "ownership",
        StoreFailure::Io => "io",
        StoreFailure::Conflict => "conflict",
        StoreFailure::RecoveryNeeded => "recovery_needed",
    }
}

fn not_found(message: DeckText, entity: &'static str, id: DataValue) -> RpcError {
    RpcError::not_found(message, entity).with("id", id)
}

#[must_use]
pub fn unknown_deck(device_id: &DeviceId) -> RpcError {
    not_found(DeckText::UnknownDeck, "device", text(device_id.as_str()))
}

#[must_use]
pub fn unknown_profile(profile_id: &Id) -> RpcError {
    not_found(
        DeckText::UnknownProfile,
        "profile",
        text(profile_id.as_str()),
    )
}

#[must_use]
pub fn unknown_page(page_id: &Id) -> RpcError {
    not_found(DeckText::UnknownPage, "page", text(page_id.as_str()))
}

#[must_use]
pub fn unknown_control(control_id: &Id) -> RpcError {
    not_found(
        DeckText::UnknownControl,
        "control",
        text(control_id.as_str()),
    )
}

#[must_use]
pub fn unknown_context_rule(rule_id: &Id) -> RpcError {
    not_found(
        DeckText::UnknownContextRule,
        "context_rule",
        text(rule_id.as_str()),
    )
}

/// The `id` is the requested `HistoryId`.
#[must_use]
pub fn unknown_history_entry(history_id: HistoryId) -> RpcError {
    not_found(
        DeckText::UnknownHistoryEntry,
        "history_entry",
        DataValue::from(history_id.to_string()),
    )
}

#[must_use]
pub fn icon_pack_not_installed(pack_id: &PackageId) -> RpcError {
    not_found(
        DeckText::IconPackNotInstalled,
        "icon_pack",
        text(pack_id.as_str()),
    )
}

/// `already_exists {entity: "file"}`; no `id`, because paths never
/// enter `data`.
#[must_use]
pub fn destination_exists() -> RpcError {
    RpcError::already_exists(DeckText::DestinationExists, "file")
}

/// The conflict returns the current `catalogRevision`.
#[must_use]
pub fn configuration_changed(catalog_revision: Revision) -> RpcError {
    RpcError::conflict(DeckText::ConfigurationChanged, catalog_revision)
}

/// `conflict {currentRevision}`: the removal preview's token changed.
#[must_use]
pub fn removal_impact_changed(catalog_revision: Revision) -> RpcError {
    RpcError::conflict(DeckText::RemovalImpactChanged, catalog_revision)
}

/// `conflict {currentRevision}`: the archive changed after it was
/// inspected.
#[must_use]
pub fn file_changed(catalog_revision: Revision) -> RpcError {
    RpcError::conflict(DeckText::FileChanged, catalog_revision)
}

fn invalid_state(message: DeckText, state: &'static str) -> RpcError {
    RpcError::invalid_state(message).with("state", state)
}

#[must_use]
pub fn not_prepared() -> RpcError {
    invalid_state(DeckText::NotPrepared, "not_prepared")
}

#[must_use]
pub fn already_prepared() -> RpcError {
    invalid_state(DeckText::AlreadyPrepared, "already_prepared")
}

#[must_use]
pub fn disconnected() -> RpcError {
    invalid_state(DeckText::Disconnected, "disconnected")
}

#[must_use]
pub fn no_display() -> RpcError {
    invalid_state(DeckText::NoDisplay, "no_display")
}

#[must_use]
pub fn no_touch_strip() -> RpcError {
    invalid_state(DeckText::NoTouchStrip, "no_touch_strip")
}

#[must_use]
pub fn unsupported() -> RpcError {
    invalid_state(DeckText::Unsupported, "unsupported")
}

/// One or more controls are held during an identify request.
#[must_use]
pub fn controls_held_identify() -> RpcError {
    invalid_state(DeckText::ControlsHeldIdentify, "controls_held")
}

/// One or more controls are held during a restore request.
#[must_use]
pub fn controls_held_restore() -> RpcError {
    invalid_state(DeckText::ControlsHeldRestore, "controls_held")
}

#[must_use]
pub fn still_connected() -> RpcError {
    invalid_state(DeckText::StillConnected, "connected")
}

#[must_use]
pub fn read_only_profile() -> RpcError {
    invalid_state(DeckText::ReadOnlyProfile, "read_only")
}

#[must_use]
pub fn not_effective_profile() -> RpcError {
    invalid_state(DeckText::NotEffectiveProfile, "not_effective_profile")
}

#[must_use]
pub fn nothing_live() -> RpcError {
    invalid_state(DeckText::NothingLive, "nothing_live")
}

#[must_use]
pub fn outside_geometry() -> RpcError {
    invalid_state(DeckText::OutsideGeometry, "outside_geometry")
}

#[must_use]
pub fn occupied() -> RpcError {
    invalid_state(DeckText::Occupied, "occupied")
}

#[must_use]
pub fn empty_slot() -> RpcError {
    invalid_state(DeckText::EmptySlot, "empty_slot")
}

#[must_use]
pub fn last_page() -> RpcError {
    invalid_state(DeckText::LastPage, "last_page")
}

#[must_use]
pub fn missing_resources() -> RpcError {
    invalid_state(DeckText::MissingResources, "missing_resources")
}

#[must_use]
pub fn incompatible_type() -> RpcError {
    invalid_state(DeckText::IncompatibleType, "incompatible_type")
}

#[must_use]
pub fn draft_dirty() -> RpcError {
    invalid_state(DeckText::DraftDirty, "draft_dirty")
}

#[must_use]
pub fn draft_stale() -> RpcError {
    invalid_state(DeckText::DraftStale, "draft_stale")
}

#[must_use]
pub fn target_held() -> RpcError {
    invalid_state(DeckText::TargetHeld, "target_held")
}

#[must_use]
pub fn virtual_device() -> RpcError {
    invalid_state(DeckText::VirtualDevice, "virtual")
}

#[must_use]
pub fn not_virtual() -> RpcError {
    invalid_state(DeckText::NotVirtual, "physical")
}

#[must_use]
pub fn stale_generation() -> RpcError {
    invalid_state(DeckText::StaleGeneration, "stale_generation")
}

#[must_use]
pub fn no_backup(store: BackupStore, item_id: Option<&StoreItemId>) -> RpcError {
    invalid_state(DeckText::NoBackup, "no_backup")
        .with("store", store.store().as_str())
        .with("itemId", item(item_id))
}

/// `invalid_state {state: "invalid_backup", store, itemId, reason}`
/// (the text is audiod's, identical).
#[must_use]
pub fn invalid_backup(
    store: BackupStore,
    item_id: Option<&StoreItemId>,
    reason: StoreFailure,
) -> RpcError {
    RpcError::invalid_state(AudioText::InvalidBackup)
        .with("state", "invalid_backup")
        .with("store", store.store().as_str())
        .with("itemId", item(item_id))
        .with("reason", failure_token(reason))
}

/// `invalid_state {state: "target_unavailable"}`: audiod refused the
/// test.
#[must_use]
pub fn target_unavailable() -> RpcError {
    invalid_state(DeckText::TargetUnavailable, "target_unavailable")
}

#[must_use]
pub fn package_missing() -> RpcError {
    invalid_state(DeckText::PackageMissing, "package_missing")
}

#[must_use]
pub fn index_out_of_range(pointer: &JsonPointer) -> RpcError {
    invalid_state(DeckText::IndexOutOfRange, "index_out_of_range").with("path", path(pointer))
}

#[must_use]
pub fn state_out_of_range(pointer: &JsonPointer) -> RpcError {
    RpcError::invalid_value(DeckText::StateOutOfRange, "state_out_of_range").with_path(pointer)
}

#[must_use]
pub fn first_page() -> RpcError {
    invalid_state(DeckText::FirstPage, "first_page")
}

/// One or more controls are held during a device reset request.
#[must_use]
pub fn controls_held_reset() -> RpcError {
    invalid_state(DeckText::ControlsHeldReset, "controls_held")
}

fn refused(message: DeckText, reason: &'static str) -> RpcError {
    RpcError::refused(message).with("reason", reason)
}

#[must_use]
pub fn audio_confirmation() -> RpcError {
    refused(DeckText::AudioConfirmation, "audio_confirmation")
}

#[must_use]
pub fn desktop_confirmation() -> RpcError {
    refused(DeckText::DesktopConfirmation, "desktop_confirmation")
}

#[must_use]
pub fn plugin_action() -> RpcError {
    refused(DeckText::PluginAction, "plugin_action")
}

#[must_use]
pub fn no_bounded_test() -> RpcError {
    refused(DeckText::NoBoundedTest, "no_bounded_test")
}

#[must_use]
pub fn bundled_icon_pack() -> RpcError {
    refused(DeckText::BundledIconPack, "bundled")
}

#[must_use]
pub fn unsupported_controls() -> RpcError {
    refused(DeckText::UnsupportedControls, "unsupported_controls")
}

#[must_use]
pub fn confirmation_required() -> RpcError {
    refused(DeckText::ConfirmationRequired, "confirmation")
}

/// `refused {reason: "protected_profile", protectedReasons}`: the
/// `ProtectedReason.reason` values, in order (a list).
#[must_use]
pub fn protected_profile(reasons: &[ProtectedReasonKind]) -> RpcError {
    let items = reasons
        .iter()
        .map(|reason| DataValue::from(reason.as_str()))
        .collect();
    // At most four distinct reasons, inside the 64-item list bound.
    let list = DataList::new(items).map_or(DataValue::Null, DataValue::List);
    refused(DeckText::ProtectedProfile, "protected_profile").with("protectedReasons", list)
}

#[must_use]
pub fn not_bundled_profile() -> RpcError {
    refused(DeckText::NotBundledProfile, "not_bundled_profile")
}

fn invalid_value(message: DeckText, rule: &'static str, pointer: &JsonPointer) -> RpcError {
    RpcError::invalid_value(message, rule).with_path(pointer)
}

#[must_use]
pub fn name_taken(pointer: &JsonPointer) -> RpcError {
    invalid_value(DeckText::NameTaken, "name_taken", pointer)
}

#[must_use]
pub fn self_application(pointer: &JsonPointer) -> RpcError {
    invalid_value(DeckText::SelfApplication, "self_application", pointer)
}

#[must_use]
pub fn default_pinned(pointer: &JsonPointer) -> RpcError {
    invalid_value(DeckText::DefaultPinned, "default_pinned", pointer)
}

#[must_use]
pub fn screensaver_after_sleep() -> RpcError {
    RpcError::invalid_value(DeckText::ScreensaverAfterSleep, "screensaver_after_sleep")
}

/// `invalid_value {rule: "action_settings", path, value}`: the built-in
/// validator refused a control's settings; `pointer` names
/// the offending control and `value` names an unavailable schema value.
#[must_use]
pub fn action_settings(
    text: ValidatorText,
    pointer: &JsonPointer,
    value: Option<String>,
) -> RpcError {
    RpcError::invalid_value(text, "action_settings")
        .with_path(pointer)
        .with("value", value.map_or(DataValue::Null, DataValue::from))
}

/// `invalid_value {rule: "file_content", check}` with the check's text.
#[must_use]
pub fn file_content(check: FileCheck) -> RpcError {
    RpcError::invalid_value(check.text(), "file_content").with("check", check.as_str())
}

#[must_use]
pub fn dangling_profile_reference(pointer: &JsonPointer) -> RpcError {
    invalid_value(
        DeckText::DanglingProfileReference,
        "dangling_profile_reference",
        pointer,
    )
}

#[must_use]
pub fn copied_source_missing(pointer: &JsonPointer) -> RpcError {
    RpcError::not_found(DeckText::CopiedSourceMissing, "copied_source").with_path(pointer)
}

#[must_use]
pub fn cross_deck_page_reference(pointer: &JsonPointer) -> RpcError {
    invalid_value(
        DeckText::CrossDeckPageReference,
        "cross_deck_page_reference",
        pointer,
    )
}

#[must_use]
pub fn cross_deck_profile_reference(pointer: &JsonPointer) -> RpcError {
    invalid_value(
        DeckText::CrossDeckProfileReference,
        "cross_deck_profile_reference",
        pointer,
    )
}

/// `invalid_value {rule: "container_not_child", path}` (`path` is the
/// `container` member).
#[must_use]
pub fn container_not_child(pointer: &JsonPointer) -> RpcError {
    invalid_value(DeckText::ContainerNotChild, "container_not_child", pointer)
}

/// `invalid_value {rule, path}`: `container_member` or
/// `container_required` (`path` is the member, or the child's `container`
/// when missing).
#[must_use]
pub fn container_mismatch(rule: ContainerRule, pointer: &JsonPointer) -> RpcError {
    let rule = match rule {
        ContainerRule::Member => "container_member",
        ContainerRule::Required => "container_required",
    };
    invalid_value(DeckText::ContainerMismatch, rule, pointer)
}

#[must_use]
pub fn collection_too_large() -> RpcError {
    RpcError::limit_exceeded(
        DeckText::CollectionTooLarge,
        "collection_size",
        limit(12_582_912),
    )
}

#[must_use]
pub fn too_many_icon_packs() -> RpcError {
    RpcError::limit_exceeded(DeckText::TooManyIconPacks, "icon_packs", limit(512))
}

#[must_use]
pub fn preview_too_large() -> RpcError {
    RpcError::limit_exceeded(
        DeckText::PreviewTooLarge,
        "preview_pixels",
        limit(4_000_000),
    )
}

#[must_use]
pub fn too_many_context_rules() -> RpcError {
    RpcError::limit_exceeded(DeckText::TooManyContextRules, "context_rules", limit(128))
}

#[must_use]
pub fn too_many_profiles() -> RpcError {
    RpcError::limit_exceeded(DeckText::TooManyProfiles, "profiles", limit(10))
}

#[must_use]
pub fn revision_exhausted() -> RpcError {
    RpcError::limit_exceeded(DeckText::RevisionExhausted, "catalog_revision", Count::MAX)
}

#[must_use]
pub fn authoring_too_large() -> RpcError {
    RpcError::limit_exceeded(
        DeckText::AuthoringTooLarge,
        "authoring_size",
        limit(15_728_640),
    )
}

#[must_use]
pub fn too_many_devices() -> RpcError {
    RpcError::limit_exceeded(DeckText::TooManyDevices, "devices", limit(64))
}

fn unavailable(message: DeckText, backend: Backend) -> RpcError {
    RpcError::unavailable(message).with_backend(backend)
}

#[must_use]
pub fn audio_disconnected() -> RpcError {
    unavailable(DeckText::AudioDisconnected, Backend::Audiod)
}

#[must_use]
pub fn audio_unconfirmed() -> RpcError {
    unavailable(DeckText::AudioUnconfirmed, Backend::Audiod).with("status", "unconfirmed")
}

#[must_use]
pub fn desktop_unavailable() -> RpcError {
    unavailable(DeckText::DesktopUnavailable, Backend::Desktop)
}

fn storage(message: DeckText, store: DeckStore, item_id: Option<&StoreItemId>) -> RpcError {
    unavailable(message, Backend::Storage)
        .with("store", store.as_str())
        .with("itemId", item(item_id))
}

/// `unavailable {backend: "storage", store, itemId}`: nothing was
/// changed.
#[must_use]
pub fn not_saved(store: DeckStore, item_id: Option<&StoreItemId>) -> RpcError {
    storage(DeckText::NotSaved, store, item_id)
}

/// `unavailable {backend: "storage", store, itemId}`: the store's load
/// failed, so it is never written.
#[must_use]
pub fn store_not_loaded(store: DeckStore, item_id: Option<&StoreItemId>) -> RpcError {
    storage(DeckText::StoreNotLoaded, store, item_id)
}

/// The unreadable settings reply names the package and the stem accepted
/// by `config restore-backup`.
#[must_use]
pub fn plugin_settings_unreadable(package: &PackageId) -> RpcError {
    unavailable(DeckText::PluginSettingsUnreadable, Backend::Storage)
        .with("store", DeckStore::PluginSettings.as_str())
        .with(
            "itemId",
            myxstream_core::roots::inventory::package_settings_stem(package),
        )
        .with("pluginId", package.as_str().to_owned())
}

#[must_use]
pub fn artwork_unavailable() -> RpcError {
    unavailable(DeckText::ArtworkUnavailable, Backend::Storage)
}

/// `unavailable {backend: "storage", status: "unconfirmed", store,
/// itemId}`: durability is uncertain after the rename.
#[must_use]
pub fn save_unconfirmed(store: DeckStore, item_id: Option<&StoreItemId>) -> RpcError {
    unavailable(DeckText::SaveUnconfirmed, Backend::Storage)
        .with("status", "unconfirmed")
        .with("store", store.as_str())
        .with("itemId", item(item_id))
}

/// `invalid_state {state: "empty_control"}`: an authoring operation
/// that needs an assigned control addressed an empty layout slot.
#[must_use]
pub fn empty_control() -> RpcError {
    invalid_state(DeckText::EmptyControl, "empty_control")
}

/// The first assigned slot that does not fit a smaller virtual grid. The
/// profile, its 1-based page position and the slot's 1-based column and
/// row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OccupiedSlot {
    /// The profile holding the control.
    pub profile_id: Id,
    /// Its name.
    pub profile_name: String,
    /// The page's 1-based position in the profile.
    pub page_index: Count,
    /// The slot's 1-based column.
    pub column: Count,
    /// The slot's 1-based row.
    pub row: Count,
}

/// `invalid_state {state: "virtual_shape_occupied", profileId,
/// profileName, pageIndex, column, row}`: a virtual grid cannot shrink
/// below an assigned key.
#[must_use]
pub fn virtual_shape_occupied(slot: OccupiedSlot) -> RpcError {
    invalid_state(DeckText::VirtualShapeOccupied, "virtual_shape_occupied")
        .with("profileId", text(slot.profile_id.as_str()))
        .with("profileName", slot.profile_name)
        .with("pageIndex", slot.page_index)
        .with("column", slot.column)
        .with("row", slot.row)
}

/// `invalid_state {state: "controls_held"}`: a virtual deck is not
/// reshaped while one of its keys is held.
#[must_use]
pub fn controls_held_reshape() -> RpcError {
    invalid_state(DeckText::ControlsHeldReshape, "controls_held")
}

/// `invalid_state {state: "no_touch_points"}`: a touch light setting
/// on a deck without touch points.
#[must_use]
pub fn no_touch_points() -> RpcError {
    invalid_state(DeckText::NoTouchPoints, "no_touch_points")
}

/// `invalid_state {state: "single_page"}`: `infobar.copy_to_pages`
/// on a profile with no other page.
#[must_use]
pub fn single_page() -> RpcError {
    invalid_state(DeckText::SinglePage, "single_page")
}

/// `invalid_state {state: "no_touch_strip_background"}`:
/// `page.copy_touch_strip_to_pages` from a page without a touch-strip
/// background.
#[must_use]
pub fn no_touch_strip_background() -> RpcError {
    invalid_state(
        DeckText::NoTouchStripBackground,
        "no_touch_strip_background",
    )
}

/// `invalid_state {state: "disconnected"}`: a descriptor whose
/// revisions have different Format-3 model codes needs its connected USB PID.
#[must_use]
pub fn format3_revision_disconnected() -> RpcError {
    invalid_state(DeckText::Format3RevisionDisconnected, "disconnected")
}

/// `unavailable {backend}`: a read did not answer before deckd's
/// server-owned deadline. Its outcome is not a mutation status.
#[must_use]
pub fn control_desk_timeout(backend: Backend) -> RpcError {
    unavailable(DeckText::ControlDeskTimeout, backend)
}

/// `unavailable {backend, status: "unconfirmed"}`: a handed-off
/// mutation did not answer before deckd's server-owned deadline.
#[must_use]
pub fn control_desk_timeout_unconfirmed(backend: Backend) -> RpcError {
    unavailable(DeckText::ControlDeskTimeoutUnconfirmed, backend).with("status", "unconfirmed")
}

/// A retained profile cannot be edited.
#[must_use]
pub fn invalid_stored_profile() -> RpcError {
    invalid_state(DeckText::InvalidStoredProfile, "invalid_stored_profile")
}

/// A retained collection cannot be edited.
#[must_use]
pub fn invalid_stored_collection() -> RpcError {
    invalid_state(
        DeckText::InvalidStoredCollection,
        "invalid_stored_collection",
    )
}

/// A retained device cannot be edited.
#[must_use]
pub fn invalid_stored_device() -> RpcError {
    invalid_state(DeckText::InvalidStoredDevice, "invalid_stored_device")
}
