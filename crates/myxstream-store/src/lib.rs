//! Filesystem persistence, locks, roots, directories and blobs.

mod fs;

/// Owns the `app.toml` codec.
pub mod app_settings;

/// Owns the `AtomicConfig` commit policy and the persistence gate.
pub mod atomic;

/// Owns content-addressed blob storage.
pub mod blobs;

/// Owns the store files and their byte caps, keyed by the core
/// inventory.
pub mod inventory;

/// Owns instance locks and the store lock set.
pub mod locks;

/// Owns the private atomic writer of the diagnostics reports, shared by
/// the CLI and the GUI.
pub mod private_file;

/// Owns write-once artefacts, including restore's `<file>.failed-<Id>`.
pub mod recovery;

/// Owns the explicit backup restore procedure.
pub mod restore;

/// Owns real-environment XDG root resolution.
pub mod roots;

/// Creates, lists and removes directories for multi-file stores.
pub mod tree;

/// Shared virtual-deck process discovery and request-socket contract.
pub mod virtual_deck;

#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub use fs::{fail_directory_sync_after, faults};

/// Fsync an already-open recovery target through the store fault boundary.
///
/// Recovery owns path admission and uses this only after opening the known
/// target with the corresponding store lock held.
///
/// # Errors
///
/// Returns the underlying file-fsync failure, including an injected test
/// fault when the test-support feature is active.
pub fn sync_recovery_file(file: &std::fs::File, operation: &'static str) -> Result<(), StoreError> {
    fs::sync_file(file, operation)
}

/// Fsync an already-open recovery directory through the store fault boundary.
///
/// Recovery owns path admission and uses this only for known target/journal
/// directories while it holds the transaction locks.
///
/// # Errors
///
/// Returns the underlying directory-fsync failure, including an injected
/// test fault when the test-support feature is active.
pub fn sync_recovery_directory(file: &std::fs::File) -> Result<(), StoreError> {
    fs::sync_directory(file)
}

#[cfg(test)]
mod tests;

use std::io;

/// Failures at the persistence boundary.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StoreError {
    /// A filesystem operation failed.
    #[error("filesystem operation {operation} failed")]
    Io {
        /// The operation that failed.
        operation: &'static str,
        /// The operating-system error.
        #[source]
        source: io::Error,
    },
    /// Publication completed, but its required directory durability barrier
    /// failed. The published state must be reread before another mutation.
    #[error("published data has uncertain durability after {operation}")]
    DurabilityUncertain {
        /// The publication whose directory barrier failed.
        operation: &'static str,
        /// The operating-system error from the durability barrier.
        #[source]
        source: io::Error,
    },
    /// A caller supplied a path which cannot be traversed safely.
    #[error("path is not a safe filesystem path")]
    UnsafePath,
    /// An existing object has the wrong filesystem type.
    #[error("filesystem object is not a regular file")]
    NotRegularFile,
    /// An existing directory has the wrong filesystem type.
    #[error("filesystem object is not a directory")]
    NotDirectory,
    /// A bounded file is larger than its protocol permits.
    #[error("file exceeds the permitted size")]
    TooLarge,
    /// A file is not owned by the current user.
    #[error("file is not owned by the current user")]
    WrongOwner,
    /// Existing immutable content does not match its claimed digest.
    #[error("stored content does not match its digest")]
    DigestMismatch,
    /// An immutable destination already exists.
    #[error("destination already exists")]
    AlreadyExists,
    /// Another process owns a non-blocking instance lock.
    #[error("another process already holds the instance lock")]
    LockContended,
    /// A shared lock set could not be taken within its bounded wait.
    #[error("the store's locks could not be taken in time")]
    Busy,
    /// The operation needs a store lock the caller's lock set does not hold
    /// in the required mode.
    #[error("the required store lock is not held")]
    LockNotHeld,
    /// Persistence was attempted before a safe load outcome armed it.
    #[error("persistence is not armed")]
    PersistenceNotArmed,
    /// A conflict or an uncertain publication requires a reread and
    /// revalidation before another mutation.
    #[error("the store must be reread before another change")]
    RereadRequired,
    /// The primary file changed on disk since it was loaded.
    #[error("the file changed on disk since it was loaded")]
    Conflict,
    /// The primary is missing but a backup exists: nothing may be written
    /// until an explicit restore or an external repair.
    #[error("the store needs recovery from its backup")]
    RecoveryNeeded,
    /// A store or item that the requested operation does not serve.
    #[error("the store or item is not valid for this operation")]
    InvalidItem,
    /// The process environment does not provide a usable home directory.
    #[error("a process home directory is unavailable")]
    MissingHome,
    /// A security-sensitive filesystem object has an unacceptable mode.
    #[error("filesystem object has an invalid mode")]
    InvalidMode,
}

impl StoreError {
    pub(crate) fn io(operation: &'static str, source: impl Into<io::Error>) -> Self {
        Self::Io {
            operation,
            source: source.into(),
        }
    }

    pub(crate) fn durability(operation: &'static str, source: impl Into<io::Error>) -> Self {
        Self::DurabilityUncertain {
            operation,
            source: source.into(),
        }
    }

    /// The failure class of this error when it ends a load or a
    /// backup validation, as `StoreStatus.reason` reports it.
    /// The owning daemon's `wire.rs` maps it to the DTO.
    #[must_use]
    pub fn failure_reason(&self) -> FailureReason {
        match self {
            Self::TooLarge => FailureReason::Size,
            Self::UnsafePath | Self::NotRegularFile | Self::NotDirectory | Self::InvalidMode => {
                FailureReason::Permissions
            }
            Self::WrongOwner => FailureReason::Ownership,
            Self::DigestMismatch => FailureReason::Identity,
            Self::Conflict => FailureReason::Conflict,
            Self::RecoveryNeeded => FailureReason::RecoveryNeeded,
            _ => FailureReason::Io,
        }
    }
}

/// Why a store failed to load, a backup failed validation, or persistence
/// was disarmed by an owned-key conflict, in the vocabulary of
/// `StoreStatus.reason`.
///
/// The store layer produces the file-system classes; a codec's validator
/// produces the document classes (syntax, version, bounds, identity,
/// reference).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum FailureReason {
    /// The document does not parse.
    Syntax,
    /// `schema_version` is absent or not 1.
    Version,
    /// The file exceeds its byte cap.
    Size,
    /// A value is outside its bounds.
    Bounds,
    /// An identity rule failed.
    Identity,
    /// A cross-store reference failed.
    Reference,
    /// The object is a symlink, a non-regular file, or has an unsafe mode.
    Permissions,
    /// The object is owned by another user.
    Ownership,
    /// The file could not be read.
    Io,
    /// The file's writer-owned values changed outside that writer.
    Conflict,
    /// The primary is missing but a backup exists.
    RecoveryNeeded,
}
