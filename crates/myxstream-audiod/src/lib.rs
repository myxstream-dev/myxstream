//! Audio daemon engine, RPC table, controllers, lifecycle, wire conversion, and diagnostics.

/// Owns ducking and loudness controllers.
pub(crate) mod controllers;

/// Owns daemon diagnostics.
pub(crate) mod diagnostics;

/// Owns USB audio device-key sysfs pairing and compositor dispatch.
pub mod device_keys;

/// Owns the mixer engine actor.
pub(crate) mod engine;

/// The feature-gated fake adapter used only by isolated real-binary
/// scenarios. The module and its activation marker are absent from product
/// binaries.
#[cfg(feature = "dev-harness")]
pub mod harness;

/// Narrow, non-product entry points for Criterion's fake-only measurements.
#[cfg(feature = "bench")]
#[doc(hidden)]
pub mod bench_support;

/// The daemon's domain refusals, in domain values.
pub(crate) mod error;

/// The runtime liveness watchdog.
pub(crate) mod watchdog;

/// Owns the load sequence of audiod's three stores, shared by
/// the startup load, `check-config` and the restore validator: the check
/// is the load.
pub(crate) mod stores;

/// Owns the offline tool mode: `check-config` and `restore-backup`.
pub mod tool;

/// Owns meter watch reconciliation and realtime publication.
pub(crate) mod meter;

/// Shared online/offline backup restoration.
pub(crate) mod restore;

/// Owns the audio RPC method table.
pub(crate) mod rpc;

/// Owns startup, signal handling, ordered shutdown and the running server.
pub mod serve;

/// Exclusively converts mixer domain values to and from wire DTOs.
pub(crate) mod wire;

#[cfg(test)]
pub(crate) mod test_support;
