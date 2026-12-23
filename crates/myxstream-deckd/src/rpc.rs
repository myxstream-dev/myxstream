//! Typed deckd profile and authoring method table.
//!
//! brightness owns persistence coalescing and service state.
//! service_state owns construction, restore, and display lanes.
//! frame_notifications owns runtime frame and commit publication.
//! method_table owns RPC registration.
//! device_handlers and profile_handlers own request execution.
//! validation owns hardware, archive, and control-test checks.
//! tests groups socket and handler tests by protocol surface.

use crate::wire::wire_invariant;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use myxstream_ipc::client::{Method, Route};
use myxstream_ipc::codec::{MethodName, NoParams};
use myxstream_ipc::dto::audio::diagnostics::{
    AppId, Component, Counters, DiagnosticName, DiagnosticsBounds, NonNegative, SessionDiagnostics,
};
use myxstream_ipc::dto::audio::values::{BoundedMap, NonNegativeRange, Quantised};
use myxstream_ipc::dto::deck::asset;
use myxstream_ipc::dto::deck::authoring;
use myxstream_ipc::dto::deck::backup;
use myxstream_ipc::dto::deck::common::{AuthoringHead, DeviceId};
use myxstream_ipc::dto::deck::device;
use myxstream_ipc::dto::deck::diagnostics as deck_diagnostics;
use myxstream_ipc::dto::deck::general;
use myxstream_ipc::dto::deck::notifications;
use myxstream_ipc::dto::deck::profile;
use myxstream_ipc::dto::deck::settings as settings_dto;
use myxstream_ipc::dto::deck::sound as sound_dto;
use myxstream_ipc::dto::deck::store as store_dto;
use myxstream_ipc::dto::deck::values::{ThemeToken, True};
use myxstream_ipc::dto::deck::{DeckTopic, Notification};
use myxstream_ipc::dto::plugin::lifecycle::LifecycleState;
use myxstream_ipc::error::{RpcError, ToRpc};
use myxstream_ipc::server::{Hub, Methods, RegistryError, Service};
use myxstream_ipc::types::{BoundedVec, Count, Int, Patch, Revision, StoreState, Text, Timestamp};

use crate::diagnostics::RuntimeDiagnosticsSnapshot;
use crate::engine::{
    self, ArchiveAdmission, CommitResult, CommitSink, DisplayHook, Handle, RestoredDevice, Snapshot,
};
use crate::error::DeckError;
use crate::interchange::ArchiveService;
use crate::sound::{SoundPreview, SystemCue};

pub(crate) type RenderFuture<'a, T> =
    Pin<Box<dyn Future<Output = Result<T, DeckError>> + Send + 'a>>;

pub(crate) type ApplicationSource = dyn Fn() -> (
        Vec<general::DesktopApplication>,
        Vec<general::DesktopId>,
        Vec<general::AiUsageAgentSource>,
    ) + Send
    + Sync;

/// A non-catalog store restored and adopted by its authoritative owner.
#[derive(Debug)]
pub(crate) struct OwnerRestore {
    pub(crate) status: myxstream_ipc::dto::deck::status::DeckStoreStatus,
    /// The row to retain if engine adoption fails after the owner changed.
    pub(crate) uncertain_status: myxstream_ipc::dto::deck::status::DeckStoreStatus,
    pub(crate) clear_item: Option<myxstream_ipc::types::StoreItemId>,
    pub(crate) deck_notifications: Vec<OwnerDeckNotification>,
    pub(crate) plugin_notifications: Vec<myxstream_ipc::dto::plugin::PluginNotification>,
    /// A post-publication outcome: health and notifications must commit
    /// before this error is returned to the caller.
    pub(crate) error: Option<DeckError>,
    /// Whether the requested primary may have been published/adopted.
    pub(crate) adopted: bool,
}

#[derive(Debug)]
pub(crate) enum OwnerDeckNotification {
    IconPackChanged(myxstream_ipc::dto::deck::asset::IconPackSummary),
    IconPackRemoved(myxstream_core::values::PackageId),
}

pub(crate) type OwnerRestoreFuture<'a> =
    Pin<Box<dyn Future<Output = Result<OwnerRestore, DeckError>> + Send + 'a>>;

/// Owner-side reload/apply boundary for stores outside the catalogue actor.
pub(crate) trait StoreOwners: Send + Sync + fmt::Debug {
    fn restore(
        &self,
        store: store_dto::BackupStore,
        item: Option<String>,
    ) -> OwnerRestoreFuture<'_>;
}

#[derive(Debug)]
struct UnavailableStoreOwners;

impl StoreOwners for UnavailableStoreOwners {
    fn restore(
        &self,
        store: store_dto::BackupStore,
        item: Option<String>,
    ) -> OwnerRestoreFuture<'_> {
        Box::pin(async move {
            Err(DeckError::NotSaved {
                store: store.store(),
                item: item.and_then(|value| myxstream_ipc::types::StoreItemId::new(value).ok()),
            })
        })
    }
}

#[derive(Debug)]
struct UnavailableSoundPreview;

#[async_trait::async_trait]
impl SoundPreview for UnavailableSoundPreview {
    async fn preview(
        &self,
        _owner: u64,
        _params: sound_dto::PreviewParams,
    ) -> Result<(), RpcError> {
        Err(RpcError::internal())
    }

    async fn stop_preview(&self) -> Result<(), RpcError> {
        Ok(())
    }

    fn connection_closed(&self, _owner: u64) {}
}

#[derive(Debug)]
struct UnavailableSystemCue;

#[async_trait::async_trait]
impl SystemCue for UnavailableSystemCue {
    async fn play_pop(&self) -> bool {
        false
    }
}

/// The renderer-owned preview slot. The device runtime supplies the real
/// scheduler; tests use deterministic fakes and no graphics or device
/// process.
pub(crate) trait RenderSeam: Send + Sync + fmt::Debug {
    /// Produce one 72 px icon preview of the image a library icon stores:
    /// a `glyph:` reference composed in the active theme as the deck draws
    /// that glyph state, or a stored asset thumbnailed as it is.
    /// A failure is local to this icon and the list result
    /// carries `null` for it.
    fn preview_icon(
        &self,
        image: &myxstream_deck_model::codec::deck_state::StateImage,
    ) -> RenderFuture<'_, myxstream_ipc::dto::deck::values::IconPreview>;

    /// `actions` describes the face of a control that is not live (the Neo
    /// Infobar); the renderer reads no action's settings.
    fn preview_page(
        &self,
        snapshot: Arc<Snapshot>,
        params: authoring::PreviewPageParams,
        actions: Arc<dyn crate::engine::ActionContract>,
    ) -> RenderFuture<'_, authoring::PreviewPageResult>;

    /// Produce one composed face for every stored action in a container.
    fn preview_contained(
        &self,
        _snapshot: Arc<Snapshot>,
        _params: authoring::PreviewContainedParams,
        _actions: Arc<dyn crate::engine::ActionContract>,
    ) -> RenderFuture<'_, authoring::PreviewContainedResult> {
        Box::pin(async { Err(DeckError::Internal("contained preview is unavailable")) })
    }

    fn preview_key(
        &self,
        snapshot: Arc<Snapshot>,
        params: authoring::PreviewKeyParams,
        actions: Arc<dyn crate::engine::ActionContract>,
    ) -> RenderFuture<'_, authoring::PreviewKeyResult>;

    /// `actions` describes each option's face; the renderer reads
    /// no action's settings.
    fn preview_options(
        &self,
        snapshot: Arc<Snapshot>,
        params: authoring::PreviewOptionsParams,
        actions: Arc<dyn crate::engine::ActionContract>,
    ) -> RenderFuture<'_, authoring::PreviewOptionsResult>;
}

/// Runtime-owned rows needed to finish `deck.snapshot`. Catalog heads are
/// always built by this unit from the exact snapshot passed to the seam.
#[derive(Clone, Debug)]
pub(crate) struct RuntimeSnapshot {
    pub(crate) status: myxstream_ipc::dto::deck::status::DeckStatus,
    pub(crate) device_types: BoundedVec<myxstream_ipc::dto::deck::device::DeviceType, 0, 9>,
    pub(crate) devices: BoundedVec<
        myxstream_ipc::dto::deck::device::DeviceState,
        0,
        { myxstream_ipc::dto::deck::general::MAX_DEVICE_ROWS },
    >,
}

/// The device runtime's snapshot hook. It is called on a blocking task.
pub(crate) trait RuntimeView: Send + Sync + fmt::Debug {
    fn install_frame_sink(&self, _sink: Arc<dyn crate::device_runtime::FrameSink>) {}

    fn frame_subscriptions_changed(&self) {}

    fn set_reduced_motion(&self, _reduced: bool) -> RenderFuture<'_, ()> {
        Box::pin(async { Err(DeckError::Disconnected) })
    }

    fn set_follow_theme(&self, _follow_theme: bool) -> RenderFuture<'_, ()> {
        Box::pin(async { Err(DeckError::Disconnected) })
    }

    fn snapshot(&self, state: &Snapshot) -> Result<RuntimeSnapshot, DeckError>;

    fn device(
        &self,
        state: &Snapshot,
        device_id: &myxstream_core::values::Id,
    ) -> Result<device::DeviceState, DeckError>;

    fn connected(&self, device_id: &myxstream_core::values::Id) -> bool;

    fn runtime_diagnostics(&self) -> RuntimeDiagnosticsSnapshot {
        RuntimeDiagnosticsSnapshot::default()
    }

    /// Pending writes, in-flight writes and capacity of the hardware queue.
    fn display_queue(&self) -> Option<[usize; 3]> {
        None
    }

    fn audio_diagnostics(&self) -> Option<SessionDiagnostics> {
        None
    }

    fn unit_information(&self, _serial: &str) -> Option<Vec<u8>> {
        None
    }

    fn catalog_changed(
        &self,
        _device_id: myxstream_core::values::Id,
        _revoke_plugin_ownership: bool,
        _notified: bool,
    ) {
    }

    fn forget_device(&self, _device_id: &myxstream_core::values::Id) {}

    /// A restore replaced the device's settings document:
    /// `brightness`, the restored value, is the device's
    /// brightness from now on. Synchronous, so the device's next projection
    /// (its N2) carries it; an attached deck then shows it.
    fn settings_restored(&self, _device_id: &myxstream_core::values::Id, _brightness: u8) {}

    /// Synchronously clear volatile state and allocate the first-run wash
    /// lease before reset's ordered N4/N2 notifications are projected.
    fn reset_device_state(
        &self,
        _snapshot: &Snapshot,
        _device_id: &myxstream_core::values::Id,
    ) -> Result<(), DeckError> {
        Ok(())
    }

    #[cfg(test)]
    fn plugin_override(
        &self,
        _device_id: myxstream_core::values::Id,
    ) -> RenderFuture<'_, Option<(myxstream_core::values::Id, myxstream_core::values::Id)>> {
        Box::pin(async { Ok(None) })
    }

    fn navigate_profile<'a>(
        &'a self,
        engine: &'a Handle,
        params: profile::NavigateParams,
    ) -> RenderFuture<'a, CommitResult> {
        Box::pin(engine.navigate_profile(params))
    }

    fn settings_updated(&self, _device_id: myxstream_core::values::Id) -> RenderFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    /// Applies a stored brightness: to the deck and the
    /// runtime's value, unless `ticket` shows a restore of the device's
    /// settings has committed since it was stored.
    fn set_brightness(
        &self,
        _state: Arc<Snapshot>,
        _params: device::BrightnessParams,
        _ticket: BrightnessTicket,
    ) -> RenderFuture<'_, device::BrightnessResult> {
        Box::pin(async { Err(DeckError::Disconnected) })
    }

    fn set_display_power(
        &self,
        _state: Arc<Snapshot>,
        _params: device::DisplayPowerParams,
    ) -> RenderFuture<'_, device::DeviceResult> {
        Box::pin(async { Err(DeckError::Disconnected) })
    }

    fn arm_identify(
        &self,
        _state: Arc<Snapshot>,
        _params: device::ArmIdentifyParams,
    ) -> RenderFuture<'_, device::IdentifyResult> {
        Box::pin(async { Err(DeckError::Disconnected) })
    }

    fn arm_identify_set_owned(
        &self,
        _owner: u64,
        _state: Arc<Snapshot>,
        _params: device::ArmIdentifySetParams,
    ) -> RenderFuture<'_, device::IdentifySetResult> {
        Box::pin(async { Err(DeckError::Disconnected) })
    }

    /// Queue actor-owned cleanup for leases belonging to a closed IPC peer.
    fn connection_closed(&self, _owner: u64) {}

    fn virtual_input_owned(
        &self,
        _owner: u64,
        _state: Arc<Snapshot>,
        _params: device::VirtualInputParams,
    ) -> RenderFuture<'_, device::VirtualInputResult> {
        Box::pin(async { Err(DeckError::Disconnected) })
    }

    fn setup_preview_set_owned(
        &self,
        _owner: u64,
        _state: Arc<Snapshot>,
        _params: device::SetupPreviewSetParams,
    ) -> RenderFuture<'_, device::SetupPreviewResult> {
        Box::pin(async { Err(DeckError::Disconnected) })
    }

    fn setup_preview_clear_owned(
        &self,
        _owner: u64,
        _state: Arc<Snapshot>,
        _params: device::DeviceParams,
    ) -> RenderFuture<'_, device::SetupPreviewResult> {
        Box::pin(async { Err(DeckError::Disconnected) })
    }

    fn cancel_identify(
        &self,
        _state: Arc<Snapshot>,
        _params: device::DeviceParams,
    ) -> RenderFuture<'_, device::IdentifyResult> {
        Box::pin(async { Err(DeckError::Disconnected) })
    }

    fn cancel_identify_set(
        &self,
        _state: Arc<Snapshot>,
        _params: device::CancelIdentifySetParams,
    ) -> RenderFuture<'_, device::CancelIdentifySetResult> {
        Box::pin(async { Err(DeckError::Disconnected) })
    }

    fn flash(
        &self,
        _state: Arc<Snapshot>,
        _params: device::DeviceParams,
    ) -> RenderFuture<'_, device::FlashResult> {
        Box::pin(async { Err(DeckError::Disconnected) })
    }

    fn test_control(
        &self,
        _state: Arc<Snapshot>,
        _params: device::TestControlParams,
    ) -> RenderFuture<'_, device::ControlTestResult> {
        Box::pin(async { Err(DeckError::NoBoundedTest) })
    }

    fn frames(
        &self,
        _state: Arc<Snapshot>,
        _params: device::GetFramesParams,
    ) -> RenderFuture<'_, device::FramesResult> {
        Box::pin(async { Err(DeckError::NothingLive) })
    }

    /// Whether any control on this device is currently held. The device
    /// runtime overrides this; catalogue-only fakes have no held controls.
    fn controls_held(&self, _device_id: &myxstream_core::values::Id) -> bool {
        false
    }
}

macro_rules! authoring_mutation {
    ($name:ident, $engine_method:ident, $params:ty) => {
        pub(super) async fn $name(
            &self,
            params: $params,
        ) -> Result<authoring::AuthoringResult, RpcError> {
            let device = params.device_id.id().clone(); // clone: request dispatch retains the identity while awaiting the actor.
            let result = self
                .engine_with_artwork()
                .$engine_method(params)
                .await
                .map_err(|error| error.to_rpc())?;
            tokio::task::spawn_blocking(move || engine::authoring::result(&result, &device))
                .await
                .map_err(|_| internal())?
                .map_err(|error| error.to_rpc())
        }
    };
}

fn diagnostic_session(
    uptime: Duration,
    mut counters: Vec<(&str, u64)>,
    mut gauges: Vec<(&str, f64)>,
) -> Result<SessionDiagnostics, DeckError> {
    let name = |value: &str| {
        DiagnosticName::new(value).map_err(|error| {
            wire_invariant(
                "diagnostic_session",
                "DiagnosticName",
                error.reason(),
                Some(value.len()),
            )
        })
    };
    let count = |value| Count::new(value).unwrap_or(Count::MAX);
    counters.sort_unstable_by_key(|(name, _)| *name);
    gauges.sort_unstable_by_key(|(name, _)| *name);
    Ok(SessionDiagnostics {
        uptime_seconds: Quantised::<NonNegativeRange, 3>::round(uptime.as_secs_f64())
            .ok_or(DeckError::Internal("invalid deck diagnostics uptime"))?,
        counters: Counters::new(
            counters
                .into_iter()
                .map(|(key, value)| Ok((name(key)?, count(value))))
                .collect::<Result<Vec<_>, DeckError>>()?,
        )
        .map_err(|error| wire_invariant("diagnostic_session", "counters", error.reason(), None))?,
        gauges: BoundedMap::new(
            gauges
                .into_iter()
                .map(|(key, value)| {
                    Ok((
                        name(key)?,
                        NonNegative::new(value)
                            .ok_or(DeckError::Internal("invalid deck diagnostics gauge"))?,
                    ))
                })
                .collect::<Result<Vec<_>, DeckError>>()?,
        )
        .map_err(|error| wire_invariant("diagnostic_session", "gauges", error.reason(), None))?,
        timings: BoundedMap::new(Vec::new()).map_err(|error| {
            wire_invariant("diagnostic_session", "timings", error.reason(), None)
        })?,
        recent_activity: BoundedVec::new(Vec::new()).map_err(|error| {
            wire_invariant("diagnostic_session", "recentActivity", error.reason(), None)
        })?,
        bounds: DiagnosticsBounds {
            timing_samples_per_metric: count(512),
            recent_activity: count(50),
        },
    })
}

#[cfg(test)]
mod registry_tests;

#[cfg(test)]
mod tests;

mod brightness;
#[cfg(test)]
use brightness::*;
#[cfg(test)]
pub(crate) use brightness::{BRIGHTNESS_PERSIST_WINDOW, BrightnessGate};
pub(crate) use brightness::{BrightnessCoalescer, BrightnessTicket, DeckService};
mod service_state;
use service_state::DisplayLanes;
#[cfg(test)]
use service_state::*;
mod frame_notifications;
mod hotkey_presets;
#[cfg(test)]
use frame_notifications::*;
use frame_notifications::{
    FrameSelection, RpcCommitSink, RpcDisplayHook, RpcFrameSink, publish_status_changed,
    settled_device,
};
mod method_table;
pub(crate) use method_table::methods;
mod validation;
#[cfg(test)]
use validation::*;
use validation::{
    UniqueIds, bounded_archive_mutation, bounded_archive_read, bounded_archive_write, internal,
    merge_store_health, publish, raw_hex, restored_plugin_notification, select_format3_product_id,
    validate_connected, validate_control_test, validate_visual_hardware,
};
mod device_handlers;
mod profile_handlers;
