//! HID/runtime policy that stays independent of process construction.
//!
//! The HID worker owns handles and blocking I/O. This module is the
//! non-blocking bridge into deckd, plus the deterministic input/display and
//! frame-scheduling rules used by the runtime actor.
//!
//! frames owns publication cadence and provider gesture delivery.
//! hid owns device admission and HID event/output bridges.
//! clock owns monotonic, wall-clock, and time-zone projection.
//! state owns shared runtime state and command types.
//! facade owns construction, front-door operations, and task handles.
//! connection owns per-device connection and render-work state.
//! presentation owns flash, wash, and setup-preview operations.
//! actor owns the ordered runtime event chronology.
//! operations owns retries, brightness, and capability dispatch.
//! reconcile owns device, display, virtual-input, and HID reconciliation.
//! provider owns provider commands, navigation, and presentations.
//! render owns model synchronisation, rendering, and context deployment.
//! deployment owns control bindings and deployment projections.
//! views owns RPC, desktop, audio-peer, status, and device projections.
//! input owns gesture, swipe, and idle-display policy.
//! levels owns live dial-level cadence.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use lru::LruCache;
use myxstream_actions::Error as ActionError;
use myxstream_actions::capabilities::{
    CapabilityRequest, DeckDisplayCapability, HostCapability, NavigationCapability,
};
use myxstream_actions::events::{
    ChildBinding, Composition, ContextBinding, ControlPosition, DeviceInfo as ActionDeviceInfo,
    DeviceType as ActionDeviceType, InputEvent as ActionInput, OutputCommand, ProviderCommand,
};
#[cfg(test)]
use myxstream_actions::presentation::{
    DialBackground, FaceLine, MultimediaFace, MultimediaState, VolumeDialFace, VolumeFace,
};
use myxstream_actions::presentation::{
    MemberAlignment, MemberFontFamily, MemberState, MemberTitle, NativeFace, NativePresentation,
};
use myxstream_actions::provider::{ActionProvider, Consumed, StateMemoryScope};
use myxstream_actions::provider::{ControlTestContext, ControlTestPolicy};
use myxstream_actions::{ActionId, ContextId, Controller, DeviceId as ActionDeviceId};
use myxstream_actions_builtin::host::services::ops;
use myxstream_actions_builtin::host::{DesktopSnapshot, DeviceSnapshot, HostSnapshot};
use myxstream_artwork::Raster;
use myxstream_deck_hid::{
    BackendState, BackendStatus, DeckInfo, DeviceSet, HidEvent, HidEventSink, HidSubmitter,
    InputEvent, Serial, SubmitError, TouchKind, TouchRegion, WriteClass, WriteResult,
};
use myxstream_ipc::dto::deck::common::{DeviceId, SlotKind as WireSlotKind, SlotRef};
use myxstream_ipc::dto::deck::device::{
    ArtworkClass, Capabilities, CapturedIdentify, ContextDecision, ContextDecisionParts,
    ContextMode, ContextTransition, ContextTransitionParts, ControlTestResult,
    ControlTestResultParts, Deployment, DeploymentDetail, DeploymentParts, DeviceState,
    DeviceStateParts, DisplayState, DisplayStatus, DisplayStatusParts, IdentifyState, IdleIdentify,
    SelectionSource, TestOutcome,
};
use myxstream_ipc::dto::deck::live::{
    FrameSource, LiveSlot, LiveSlotParts, LiveSlots, LiveTriggerFeedback, LiveTriggerOutcome,
};
use myxstream_ipc::dto::deck::notifications::{FrameParams, FrameParts};
use myxstream_ipc::dto::deck::values::{DeckStore, DeviceTypeId, DialImage};
use myxstream_ipc::dto::deck::{device, status};
use myxstream_ipc::types::{
    ActionUuid, BoundedVec, Count, Digest, ExternalText, Int, Name, Sentence, Text, Timestamp,
    UniqueVec,
};
use myxstream_render::ScrollKey;
use myxstream_render::{FaceTime, PresentationGeometry};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::desktop::{DesktopRuntime, DesktopSnapshotNeeds};
use crate::diagnostics::{RuntimeDiagnostics, RuntimeDiagnosticsSnapshot};
use crate::engine::{
    ActionContract, CommitResult, DeployedTarget, DeploymentReporter, DeploymentSettlement, Handle,
    Snapshot, desired_target,
};
use crate::error::DeckError;
use crate::external_text::normalise_external;
use crate::plugin_host::domain::{plugin_image_size, sdk_device_type};
use crate::render_scheduler::{
    ActionAvailability, CompositionTheme, FrameOutput, FrameSnapshot, LiveFrameScheduler,
    LivePageComposition, NeoNavigation, PluginFeedback, PluginPresentation, RenderScheduler,
    RoomBudget, ScrollPhase, SetupSurfaces, VirtualPresentationGeometry, neo_touch_navigation,
};
use crate::rpc::{BrightnessCoalescer, RuntimeSnapshot, RuntimeView};

mod actor;
mod clock;
mod connection;
mod deployment;
mod facade;
mod frames;
mod hid;
mod input;
mod levels;
mod operations;
mod plugin_keys;
mod plugin_pictures;
pub(crate) use plugin_pictures::{PluginPicture, PluginPictureField, RUNTIME_PIXMAP_PREFIX};
mod presentation;
mod provider;
mod reconcile;
mod render;
mod state;
mod views;

use actor::runtime_actor;
pub(crate) use clock::RuntimeClock;
pub use clock::SystemRuntimeClock;
#[cfg(test)]
use clock::*;
#[cfg(any(test, feature = "bench", feature = "dev-harness"))]
pub(crate) use clock::{ZoneCache, system_timestamp};
use connection::{
    ActiveFlash, AlignedWakeState, CatalogAdmissionRetry, PluginOwnership, PluginProfileTarget,
    ProfileStateContext, RegionFailure, RememberedProfileState, RenderCompletion, RenderRequest,
    RenderRequestClass, RenderWorker, RuntimeConnection, ScrollSegment, SetupPreview, SetupWindow,
    SwipeCompletion, WakeBrightness, WriteRegion, accept_aligned_wake, sync_aligned_timer,
};
#[cfg(test)]
use connection::{AlignedWake, abort_and_join};
#[cfg(test)]
pub(crate) use deployment::context_binding;
pub(crate) use deployment::dial_preview_binding;
use deployment::{action_controller, binding_at, controller_key};
use facade::ProviderIndex;
pub(crate) use facade::{DeviceRuntimeHandle, PluginProviderRefresh};
use frames::{
    ComposedFrames, FLASH_BRIGHTNESS, FLASH_DURATION, FRAME_TICK, FrameCadence, FrameCoalescer,
    FramePublication, LEVEL_PERIOD, LEVEL_STEPS, LIFECYCLE_TIMEOUT, SCROLL_PERIOD,
    ZONE_CACHE_CAPACITY,
};
pub(crate) use frames::{FACE_TICK, FaceTicker, FrameSink, ProviderGestureQueue};
#[cfg(test)]
use hid::*;
pub(crate) use hid::{
    CatalogRuntimeView, HidBridge, HidLanes, RuntimeOutput, admit_devices, virtual_outputs,
};
use input::PhysicalActivity;
#[cfg(test)]
pub(crate) use input::SystemWakeDetector;
pub(crate) use input::{
    DisplayMode, DisplayPolicy, GestureEvent, GestureTracker, IdleSchedule, SlotKind, Swipe,
    classify_page_swipe,
};
#[cfg(test)]
use levels::gate_ticker;
use levels::{GatedTicker, note_budget, overdue, stamp_wake};
pub(crate) use levels::{LevelAdmission, LiveLevelGate};
#[cfg(test)]
use operations::child_dispatch;
use operations::{
    arm_brightness_retry_after_refusal, arm_wake_brightness, finish_startup_if_rendered,
    finish_wake_brightness, handle_runtime_capability, level_wake, next_retry_delay,
    remember_presentation_brightness, restore_system_wake_brightness, retry_pending_writes,
    startup_render_targets, sync_restored_brightness, wait_retry,
};
pub(crate) use plugin_keys::KeyStateOverride;
pub(crate) use plugin_keys::PluginKeys;
use presentation::{
    connection_accepts_unconfigured_wash, end_flash, paint_wash_step, repaint_identify,
    show_setup_preview, show_unconfigured, start_flash, sync_unconfigured_presentation,
};
use provider::{
    apply_pending_level, deployed_snapshot_needs, dispatch_gesture, forget_profile_switches,
    handle_provider_command, navigate_plugin_page, navigate_relative,
    relative_navigation_available, remember_profile_state, runtime_descriptor, start_page_swipe,
    suppress_trigger_feedback, wire_kind,
};
#[cfg(test)]
use provider::{
    apply_plugin_presentation, apply_plugin_profile_switch, apply_ungated_presentation,
    apply_volume_presentation, profile_has_relative_page, test_volume_level,
};
#[cfg(test)]
use reconcile::{OfflinePreviewDisposition, offline_preview_target, validate_virtual_input};
use reconcile::{
    apply_display_transition, apply_display_transition_after_brightness, apply_updated_settings,
    device_settings, enter_sleep_display, finish_offline_preview, handle_hid_event,
    handle_virtual_input, idle_schedule, publish_offline_preview, rearm_locked_resleep,
    reconcile_overflowed, reconcile_runtime, release_virtual_owner, virtual_deck_info,
    warn_offline_preview,
};
use render::{
    RenderClass, apply_render_completion, disconnect_contexts, face_time,
    refresh_connection_for_model_change, refresh_connection_for_model_change_after_trim,
    render_connection, scroll_render_wanted, sync_stored_contexts,
};
#[cfg(test)]
use render::{deployed_context_binding, pass_write_class, provider_device_info};
pub(crate) use state::{
    DeviceRuntime, DeviceRuntimeCapabilities, RuntimeJoin, RuntimeTheme, ThemeReload,
};
use state::{IdentifyRecord, LandedTarget, OperationalState, RuntimeControl, RuntimeReporters};
#[cfg(test)]
use state::{TestIdleState, TestRenderState};
pub(crate) use views::context_result;
#[cfg(test)]
use views::{artwork_class, descriptor_id, require_preview_connected, require_visual_connected};
use views::{count, device_types, invariant, project_device, project_status, runtime_display};

#[cfg(test)]
mod tests;
