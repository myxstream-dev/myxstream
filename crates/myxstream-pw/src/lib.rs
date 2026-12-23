//! `PipeWire` registry, control, metering, node-host, device, and stream adapter.
//!
//! [`PwBackend`] implements `myxstream_mixer::backend::AudioBackend` over the
//! control thread ([`PwControl`]), the node-host supervisor ([`NodeHosts`])
//! and the device tool ([`DeviceTool`]).
//!
//! [`PwMeters`] is the meter plane ([`MeterPlane`]): the second `MainLoop`
//! thread with the in-process taps and the loudness worker. The engine decides which taps run with [`watch_set`] and
//! [`reconcile`], and publishes with the hooks
//! ([`frame_level`], [`Quantised`], [`SelectedLevels`]).

mod backend;
mod binding;
mod control;
mod devices;
mod meters;
mod node_host;
mod programs;
mod text;

#[cfg(test)]
mod test_programs;

/// Narrow, non-product entry points for Criterion's measurements of the
/// pure hot paths.
#[cfg(feature = "bench")]
#[doc(hidden)]
pub mod bench_support;

pub use backend::PwBackend;
pub use binding::{PwControl, PwMeters};
pub use devices::{DeviceTool, WpctlDevices};
pub use meters::dsp::{LevelReading, ScopeDecimator, ScopeSlice, SlotReduction, slice_frames};
pub use meters::loudness::LoudnessReading;
pub use meters::plane::{MAX_TAPS, MeterPlane, TapReadings};
pub use meters::runtime::{
    Measurement, SCOPE_SLICES_KEPT, ScopeSlices, Stamped, TapLevels, TapStatus,
};
pub use meters::select::{
    FrameLevel, MAX_SELECTION, Quantised, STALE_AFTER, SelectError, SelectedFrame, SelectedLevels,
    current_level, frame_level,
};
pub use meters::tap::{ChannelPosition, MeterError, TAP_RATE, TapKey, TapKind, TapSpec};
pub use meters::watch_set::{
    GraphView, MeterDemand, Reconcile, WatchSet, key_for, reconcile, watch_set,
};
pub use node_host::{
    HostKey, HostStatus, InputSourceSpec, LockProbe, LoopbackSpec, NodeHostSupervisor, NodeHosts,
    OrphanSignal, ProcSource, ProcessSeams, Signaller, SupervisorPaths,
};
pub use programs::Programs;
