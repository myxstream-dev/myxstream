//! [`DeckError`](crate::error::DeckError) → its fixed wire error.

use myxstream_core::limits::{MAX_DECODED_PIXELS, MAX_DIMENSION};
use myxstream_ipc::dto::deck::errors as site;
use myxstream_ipc::error::{Backend, RpcError, ToRpc};
use myxstream_ipc::types::Count;

use crate::error::DeckError;

use super::store_failure;

/// Logs a failed wire projection at its source, including off the RPC path.
/// Supply only a validator's rule token or a fixed rule, and only the byte
/// length of any rejected text.
pub(crate) fn wire_invariant(
    site: &'static str,
    field: &'static str,
    rule: impl std::fmt::Display,
    text_bytes: Option<usize>,
) -> DeckError {
    tracing::warn!(
        site,
        field,
        rule = %rule,
        value_kind = text_bytes.map(|_| "text"),
        value_bytes = text_bytes,
        "admitted runtime state did not fit its wire DTO"
    );
    DeckError::WireInvariant
}

fn timeout(error: &DeckError, backend: Backend, mutation: bool) -> RpcError {
    tracing::warn!(error = ?error, "deck RPC backend wait timed out");
    if mutation {
        site::control_desk_timeout_unconfirmed(backend)
    } else {
        site::control_desk_timeout(backend)
    }
}

impl ToRpc for DeckError {
    #[expect(
        clippy::too_many_lines,
        reason = "the domain catalogue remains one auditable exhaustive wire mapping"
    )]
    fn to_rpc(&self) -> RpcError {
        match self {
            Self::InvalidParameter { path, reason } => RpcError::invalid_params(path, *reason),
            Self::UnknownDeck(id) => site::unknown_deck(id),
            Self::UnknownProfile(id) => site::unknown_profile(id),
            Self::UnknownPage(id) => site::unknown_page(id),
            Self::UnknownControl(id) => site::unknown_control(id),
            Self::UnknownContextRule(id) => site::unknown_context_rule(id),
            Self::UnknownHistoryEntry(id) => site::unknown_history_entry(*id),
            Self::IconPackNotInstalled(id) => site::icon_pack_not_installed(id),
            Self::DestinationExists => site::destination_exists(),
            Self::ConfigurationChanged(revision) => site::configuration_changed(*revision),
            Self::RemovalImpactChanged(revision) => site::removal_impact_changed(*revision),
            Self::FileChanged(revision) => site::file_changed(*revision),
            Self::NotPrepared => site::not_prepared(),
            Self::AlreadyPrepared => site::already_prepared(),
            Self::Disconnected => site::disconnected(),
            Self::NoDisplay => site::no_display(),
            Self::NoTouchStrip => site::no_touch_strip(),
            Self::NoTouchPoints => site::no_touch_points(),
            Self::SinglePage => site::single_page(),
            Self::NoTouchStripBackground => site::no_touch_strip_background(),
            Self::Unsupported => site::unsupported(),
            Self::ControlsHeldIdentify => site::controls_held_identify(),
            Self::ControlsHeldRestore => site::controls_held_restore(),
            Self::StillConnected => site::still_connected(),
            Self::ReadOnlyProfile => site::read_only_profile(),
            Self::InvalidStoredProfile => site::invalid_stored_profile(),
            Self::InvalidStoredCollection => site::invalid_stored_collection(),
            Self::InvalidStoredDevice => site::invalid_stored_device(),
            Self::NotEffectiveProfile => site::not_effective_profile(),
            Self::NothingLive => site::nothing_live(),
            Self::OutsideGeometry => site::outside_geometry(),
            Self::Occupied => site::occupied(),
            Self::EmptySlot => site::empty_slot(),
            Self::LastPage => site::last_page(),
            Self::MissingResources => site::missing_resources(),
            Self::MissingImage(path) => site::missing_resources().with_path(path),
            Self::BackupImageMissing(reference, location) => {
                let mut error = site::file_content(site::FileCheck::BackupResources)
                    .with("reference", reference.to_owned());
                if let Some(location) = location {
                    error = error
                        .with("profileId", location.profile.as_str().to_owned())
                        .with("pageId", location.page.as_str().to_owned());
                    if let Some(control) = &location.control {
                        error = error.with("controlId", control.as_str().to_owned());
                    }
                }
                error
            }
            Self::IncompatibleType => site::incompatible_type(),
            Self::DraftDirty => site::draft_dirty(),
            Self::DraftStale => site::draft_stale(),
            Self::TargetHeld => site::target_held(),
            Self::VirtualDevice => site::virtual_device(),
            Self::NotVirtual => site::not_virtual(),
            Self::StaleGeneration => site::stale_generation(),
            Self::NoBackup { store, item } => site::no_backup(*store, item.as_ref()),
            Self::InvalidBackup {
                store,
                item,
                reason,
            } => site::invalid_backup(*store, item.as_ref(), store_failure(*reason)),
            Self::PluginSettingsUnreadable(package) => site::plugin_settings_unreadable(package),
            Self::TargetUnavailable => site::target_unavailable(),
            Self::PackageMissing => site::package_missing(),
            Self::IndexOutOfRange(path) => site::index_out_of_range(path),
            Self::StateOutOfRange(path) => site::state_out_of_range(path),
            Self::FirstPage => site::first_page(),
            Self::ControlsHeldReset => site::controls_held_reset(),
            Self::AudioConfirmation => site::audio_confirmation(),
            Self::DesktopConfirmation => site::desktop_confirmation(),
            Self::PluginAction => site::plugin_action(),
            Self::NoBoundedTest => site::no_bounded_test(),
            Self::BundledIconPack => site::bundled_icon_pack(),
            Self::UnsupportedControls => site::unsupported_controls(),
            Self::ConfirmationRequired => site::confirmation_required(),
            Self::ProtectedProfile(reasons) => site::protected_profile(reasons),
            Self::ReservedLocation => site::reserved_location(),
            Self::NotBundledProfile => site::not_bundled_profile(),
            Self::NameTaken(path) => site::name_taken(path),
            Self::SelfApplication(path) => site::self_application(path),
            Self::DefaultPinned(path) => site::default_pinned(path),
            Self::ScreensaverAfterSleep => site::screensaver_after_sleep(),
            Self::ActionSettings { text, path, value } => {
                // clone: the wire error owns the bounded provider value.
                site::action_settings(*text, path, value.clone())
            }
            Self::NotAFile => site::not_a_file(),
            Self::FileContent(check) => {
                let error = site::file_content(*check);
                if *check == site::FileCheck::ImageDimensions {
                    error
                        .with(
                            "maxSide",
                            Count::new(u64::from(MAX_DIMENSION)).unwrap_or(Count::MAX),
                        )
                        .with(
                            "maxPixels",
                            Count::new(MAX_DECODED_PIXELS).unwrap_or(Count::MAX),
                        )
                } else {
                    error
                }
            }
            Self::DanglingProfileReference(path) => site::dangling_profile_reference(path),
            Self::ContainerNotChild(path) => site::container_not_child(path),
            Self::ContainerMismatch { rule, path } => site::container_mismatch(*rule, path),
            Self::CollectionTooLarge => site::collection_too_large(),
            Self::TooManyIconPacks => site::too_many_icon_packs(),
            Self::PreviewTooLarge => site::preview_too_large(),
            Self::TooManyContextRules => site::too_many_context_rules(),
            Self::FileTooLarge(limit) => site::file_too_large(*limit),
            Self::TooManyProfiles => site::too_many_profiles(),
            Self::RevisionExhausted => site::revision_exhausted(),
            Self::AuthoringTooLarge => site::authoring_too_large(),
            Self::TooManyDevices => site::too_many_devices(),
            Self::AudioDisconnected => site::audio_disconnected(),
            Self::AudioUnconfirmed => site::audio_unconfirmed(),
            Self::DesktopUnavailable => site::desktop_unavailable(),
            Self::NotSaved { store, item } => site::not_saved(*store, item.as_ref()),
            Self::StoreNotLoaded { store, item } => site::store_not_loaded(*store, item.as_ref()),
            Self::ArtworkUnavailable => site::artwork_unavailable(),
            Self::SaveUnconfirmed { store, item } => site::save_unconfirmed(*store, item.as_ref()),
            Self::EmptyControl => site::empty_control(),
            Self::ControlsHeldReshape => site::controls_held_reshape(),
            Self::VirtualShapeOccupied(slot) => site::virtual_shape_occupied(slot.clone()), // clone: the reply owns the slot named by the refusal.
            Self::Format3RevisionDisconnected => site::format3_revision_disconnected(),
            Self::CopiedSourceMissing(path) => site::copied_source_missing(path),
            Self::CrossDeckPageReference(path) => site::cross_deck_page_reference(path),
            Self::CrossDeckProfileReference(path) => site::cross_deck_profile_reference(path),
            Self::EngineRequestTimeout => timeout(self, Backend::Engine, false),
            Self::EngineMutationTimeout => timeout(self, Backend::Engine, true),
            Self::StorageRequestTimeout => timeout(self, Backend::Storage, false),
            Self::StorageMutationTimeout => timeout(self, Backend::Storage, true),
            Self::DesktopRequestTimeout => timeout(self, Backend::Desktop, false),
            Self::WireInvariant => RpcError::internal(),
            Self::Internal(_) | Self::Render(_) => {
                // Internal variants contain only developer-authored static
                // causes, never request data, secrets or user paths.
                tracing::warn!(error = ?self, "deck RPC failed internally");
                RpcError::internal()
            }
        }
    }
}
