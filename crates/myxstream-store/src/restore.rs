//! The explicit backup restore, shared by `store.restoreBackup`
//! and the daemons' offline `restore-backup` tool. Each daemon
//! supplies its codec as the validator; the store layer owns the order of
//! the steps and their refusals.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use rustix::fs::{RenameFlags, renameat_with};

use crate::atomic::{
    AtomicConfig, PersistAfterLoad, Snapshot, read_owned, stage, sweep_staging, unchanged_since,
};
use crate::fs::{
    Parent, fault_point, random_hex, remove_if_present, sync_directory, sync_published_directory,
};
use crate::locks::LockSet;
use crate::recovery::preserve_failed;
use crate::{FailureReason, StoreError};

/// A completed restore.
#[derive(Debug, Eq, PartialEq)]
pub struct Restored {
    /// The resolved primary that now holds the backup's bytes.
    pub path: PathBuf,
    /// The fresh `<file>.failed-<Id>` holding the previous primary, when
    /// there was one that differed from the backup: a byte-for-byte copy,
    /// or the primary itself renamed aside when it could not be copied
    /// (over the byte cap, or not owned by this user).
    pub preserved: Option<PathBuf>,
}

/// Why a restore did not complete, and what it committed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RestoreError {
    /// No backup exists. Nothing changed.
    #[error("the store has no backup to restore")]
    NoBackup,
    /// The backup failed validation, including a symlink, non-regular,
    /// oversized or foreign-owned backup. Nothing changed.
    #[error("the backup is not valid")]
    InvalidBackup {
        /// The `StoreStatus.reason` class of the failure.
        reason: FailureReason,
    },
    /// Refused before publication: the lock is not held, the primary cannot
    /// be preserved byte for byte, or staging failed. The primary and the
    /// backup are unchanged; a preserved copy may exist.
    #[error("the backup was not restored")]
    NotRestored {
        /// The failure.
        #[source]
        source: StoreError,
    },
    /// The primary could not be copied, so it was renamed aside to a fresh
    /// `<file>.failed-<Id>`, but the backup could not then be
    /// published. The store is recovery-needed (no primary beside its
    /// `.bak`); a repeated restore publishes the backup.
    #[error("the primary was moved aside, but the backup was not published")]
    MovedAsideNotPublished {
        /// The preserved primary.
        preserved: PathBuf,
        /// The publication failure.
        #[source]
        source: StoreError,
    },
    /// The backup's bytes are published as the primary, but the directory
    /// fsync failed: durability is uncertain and the store must be reread.
    #[error("the restored file's durability is uncertain")]
    DurabilityUncertain {
        /// The durability failure.
        #[source]
        source: StoreError,
    },
    /// The backup's bytes are published, but the reload did not validate.
    /// The store must be reread.
    #[error("the restored file did not reload")]
    ReloadFailed {
        /// The `StoreStatus.reason` class of the failure.
        reason: FailureReason,
    },
}

/// What a [`RestoreError`] left on disk.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Committed {
    /// The primary and the backup are as they were.
    Unchanged,
    /// The backup's bytes are the primary; a reread is required.
    BackupPublished,
    /// The primary was renamed to its `<file>.failed-<Id>`, and nothing was
    /// published: the store is recovery-needed.
    PrimaryMovedAside,
}

impl RestoreError {
    /// The committed state this outcome reports.
    #[must_use]
    pub fn committed(&self) -> Committed {
        match self {
            Self::NoBackup | Self::InvalidBackup { .. } | Self::NotRestored { .. } => {
                Committed::Unchanged
            }
            Self::MovedAsideNotPublished { .. } => Committed::PrimaryMovedAside,
            Self::DurabilityUncertain { .. } | Self::ReloadFailed { .. } => {
                Committed::BackupPublished
            }
        }
    }
}

impl AtomicConfig {
    /// Replaces a failed primary with caller-supplied, fully validated bytes.
    /// The failed primary is preserved with the same guarantees as an
    /// explicit backup restore, while the sibling `.bak` is left untouched.
    ///
    /// # Errors
    ///
    /// Returns a [`RestoreError`] describing both the refusal and any state
    /// already committed before the failure.
    pub fn replace_failed_primary(
        &self,
        locks: &LockSet,
        gate: &mut PersistAfterLoad,
        replacement: &[u8],
        mut validate: impl FnMut(&[u8]) -> Result<(), FailureReason>,
    ) -> Result<Restored, RestoreError> {
        locks
            .require(self.lock_path(), true)
            .map_err(|source| RestoreError::NotRestored { source })?;
        validate(replacement).map_err(|reason| RestoreError::InvalidBackup { reason })?;
        let Some(location) = self
            .existing_parent()
            .map_err(|source| RestoreError::NotRestored { source })?
        else {
            return Err(RestoreError::NotRestored {
                source: StoreError::NotDirectory,
            });
        };
        let primary = match read_owned(&location.fd, &location.name, self.byte_cap()) {
            Ok(primary) => primary,
            Err(StoreError::TooLarge | StoreError::WrongOwner) => {
                return self.restore_moving_aside(&location, replacement, gate, validate);
            }
            Err(source) => return Err(RestoreError::NotRestored { source }),
        };
        let mut preserved = None;
        if primary.as_deref() != Some(replacement) {
            sweep_staging(&location).map_err(|source| RestoreError::NotRestored { source })?;
            if let Some(primary) = &primary {
                let name = preserve_failed(&location, primary)
                    .map_err(|source| RestoreError::NotRestored { source })?;
                preserved = self.path().parent().map(|directory| directory.join(&name));
            }
            let staged = stage(&location, replacement)
                .map_err(|source| RestoreError::NotRestored { source })?;
            let backup_name = crate::atomic::backup_name(&location.name);
            let published = unchanged_since(
                &location,
                &backup_name,
                self.byte_cap(),
                Snapshot::of(primary.as_deref()),
                false,
            )
            .and_then(|()| publish(&location, &staged));
            if let Err(source) = published {
                let _ = remove_if_present(&location.fd, &staged);
                return Err(RestoreError::NotRestored { source });
            }
            if let Err(source) =
                sync_published_directory(&location.fd, "replacing failed store file")
            {
                gate.require_reread();
                return Err(RestoreError::DurabilityUncertain { source });
            }
        }
        self.reload(&location, replacement, gate, validate, preserved)
    }

    /// Restores this file's sibling `.bak` under the store's
    /// exclusive lock, which `locks` must hold together with the locks of
    /// every store `validate` reads for its cross-store checks.
    ///
    /// 1. Reread the backup and validate it fully with `validate` (the
    ///    owning daemon's load code). A missing or invalid backup changes
    ///    nothing.
    /// 2. Reread the primary and preserve it, when present, as a fresh
    ///    write-once `<file>.failed-<Id>`; if that cannot complete, refuse.
    ///    A primary that cannot be copied because it is over the byte cap or
    ///    owned by another user is instead renamed to that fresh name with
    ///    `RENAME_NOREPLACE` after the backup is staged: the same inode, so
    ///    byte for byte, unbounded by the cap, and safe because the caller
    ///    holds the exclusive store lock. A symlink or a
    ///    non-regular primary is still refused.
    /// 3. Stage the validated bytes and fsync them, reread the primary once
    ///    more (a change since step 2 is refused as a conflict), then rename
    ///    and fsync the directory, keeping `.bak` intact.
    /// 4. Reload and validate, and only then arm `gate`.
    ///
    /// A primary equal to the backup is neither preserved nor rewritten.
    /// On a refusal `gate` is untouched; after publication without success it
    /// requires a reread.
    ///
    /// # Errors
    ///
    /// Returns a [`RestoreError`]; [`RestoreError::committed`] tells what
    /// it left on disk.
    pub fn restore_backup(
        &self,
        locks: &LockSet,
        gate: &mut PersistAfterLoad,
        mut validate: impl FnMut(&[u8]) -> Result<(), FailureReason>,
    ) -> Result<Restored, RestoreError> {
        locks
            .require(self.lock_path(), true)
            .map_err(|source| RestoreError::NotRestored { source })?;
        let Some(location) = self
            .existing_parent()
            .map_err(|source| RestoreError::NotRestored { source })?
        else {
            return Err(RestoreError::NoBackup);
        };
        let backup_name = crate::atomic::backup_name(&location.name);
        let backup = match read_owned(&location.fd, &backup_name, self.byte_cap()) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return Err(RestoreError::NoBackup),
            Err(error) => {
                return Err(RestoreError::InvalidBackup {
                    reason: error.failure_reason(),
                });
            }
        };
        validate(&backup).map_err(|reason| RestoreError::InvalidBackup { reason })?;

        let primary = match read_owned(&location.fd, &location.name, self.byte_cap()) {
            Ok(primary) => primary,
            Err(StoreError::TooLarge | StoreError::WrongOwner) => {
                return self.restore_moving_aside(&location, &backup, gate, validate);
            }
            Err(source) => return Err(RestoreError::NotRestored { source }),
        };
        let mut preserved = None;
        if primary.as_deref() != Some(backup.as_slice()) {
            sweep_staging(&location).map_err(|source| RestoreError::NotRestored { source })?;
            if let Some(primary) = &primary {
                let name = preserve_failed(&location, primary)
                    .map_err(|source| RestoreError::NotRestored { source })?;
                preserved = self.path().parent().map(|directory| directory.join(&name));
            }
            let staged =
                stage(&location, &backup).map_err(|source| RestoreError::NotRestored { source })?;
            // Reread right before the rename: a primary changed since it was
            // preserved is a conflict, and nothing is published.
            let published = unchanged_since(
                &location,
                &backup_name,
                self.byte_cap(),
                Snapshot::of(primary.as_deref()),
                false,
            )
            .and_then(|()| publish(&location, &staged));
            if let Err(source) = published {
                let _ = remove_if_present(&location.fd, &staged);
                return Err(RestoreError::NotRestored { source });
            }
            if let Err(source) = sync_published_directory(&location.fd, "publishing restored file")
            {
                gate.require_reread();
                tracing::warn!(path = %self.path().display(), "restored file's durability is uncertain");
                return Err(RestoreError::DurabilityUncertain { source });
            }
            if let Some(preserved) = &preserved {
                tracing::info!(
                    path = %self.path().display(),
                    preserved = %preserved.display(),
                    "restored the backup; the previous file is preserved"
                );
            }
        }

        self.reload(&location, &backup, gate, validate, preserved)
    }

    /// Step 2's other branch: stage the validated backup, rename the
    /// uncopyable primary to a fresh `<file>.failed-<Id>`, make that durable,
    /// then publish the staged backup without replacing anything that
    /// appeared at the primary's name meanwhile.
    fn restore_moving_aside(
        &self,
        location: &Parent,
        backup: &[u8],
        gate: &mut PersistAfterLoad,
        validate: impl FnMut(&[u8]) -> Result<(), FailureReason>,
    ) -> Result<Restored, RestoreError> {
        sweep_staging(location).map_err(|source| RestoreError::NotRestored { source })?;
        let staged =
            stage(location, backup).map_err(|source| RestoreError::NotRestored { source })?;
        let aside = match move_aside(location).and_then(|name| {
            sync_directory(&location.fd)?;
            Ok(name)
        }) {
            Ok(name) => name,
            Err(source) => {
                let _ = remove_if_present(&location.fd, &staged);
                return Err(RestoreError::NotRestored { source });
            }
        };
        let preserved = self
            .path()
            .parent()
            .map_or_else(|| PathBuf::from(&aside), |directory| directory.join(&aside));
        tracing::info!(
            path = %self.path().display(),
            preserved = %preserved.display(),
            "the primary could not be copied; it was renamed aside"
        );
        if let Err(source) = publish_new(location, &staged) {
            let _ = remove_if_present(&location.fd, &staged);
            return Err(RestoreError::MovedAsideNotPublished { preserved, source });
        }
        if let Err(source) = sync_published_directory(&location.fd, "publishing restored file") {
            gate.require_reread();
            tracing::warn!(path = %self.path().display(), "restored file's durability is uncertain");
            return Err(RestoreError::DurabilityUncertain { source });
        }
        self.reload(location, backup, gate, validate, Some(preserved))
    }

    /// Step 4: reread the published primary, which must be the backup's
    /// bytes, validate it, and only then arm `gate`.
    fn reload(
        &self,
        location: &Parent,
        backup: &[u8],
        gate: &mut PersistAfterLoad,
        mut validate: impl FnMut(&[u8]) -> Result<(), FailureReason>,
        preserved: Option<PathBuf>,
    ) -> Result<Restored, RestoreError> {
        let reloaded = match read_owned(&location.fd, &location.name, self.byte_cap()) {
            Ok(Some(bytes)) if bytes == backup => bytes,
            Ok(_) => {
                gate.require_reread();
                return Err(RestoreError::ReloadFailed {
                    reason: FailureReason::Io,
                });
            }
            Err(error) => {
                gate.require_reread();
                return Err(RestoreError::ReloadFailed {
                    reason: error.failure_reason(),
                });
            }
        };
        if let Err(reason) = validate(&reloaded) {
            gate.require_reread();
            return Err(RestoreError::ReloadFailed { reason });
        }
        gate.arm(Snapshot::of(Some(&reloaded)));
        Ok(Restored {
            path: self.path().to_path_buf(),
            preserved,
        })
    }
}

/// Fresh `<Id>`s tried before a move aside gives up, as for a copy.
const MOVE_ASIDE_ATTEMPTS: usize = 8;

/// Renames the primary to a fresh write-once `<file>.failed-<Id>` with
/// `RENAME_NOREPLACE`, so no existing name is ever replaced.
fn move_aside(location: &Parent) -> Result<OsString, StoreError> {
    for _ in 0..MOVE_ASIDE_ATTEMPTS {
        // clone: each attempt extends the retained target name with a fresh id.
        let mut name = location.name.clone();
        name.push(".failed-");
        name.push(random_hex()?);
        match renameat_with(
            &location.fd,
            &location.name,
            &location.fd,
            &name,
            RenameFlags::NOREPLACE,
        ) {
            Ok(()) => {
                fault_point!(PrimaryMovedAside);
                return Ok(name);
            }
            Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(StoreError::io("move primary aside", error)),
        }
    }
    Err(StoreError::AlreadyExists)
}

/// Publishes the staged backup at the primary's name, which the move aside
/// emptied, without replacing anything a lock-ignoring writer put there.
fn publish_new(location: &Parent, staged: &OsStr) -> Result<(), StoreError> {
    renameat_with(
        &location.fd,
        staged,
        &location.fd,
        &location.name,
        RenameFlags::NOREPLACE,
    )
    .map_err(|error| {
        if error == rustix::io::Errno::EXIST {
            StoreError::Conflict
        } else {
            StoreError::io("publish restored file", error)
        }
    })?;
    fault_point!(PrimaryPublished);
    Ok(())
}

/// Renames the staged backup bytes over the primary. The test-only crash
/// point after the rename sits before the caller's directory fsync.
fn publish(location: &crate::fs::Parent, staged: &std::ffi::OsStr) -> Result<(), StoreError> {
    rustix::fs::renameat(&location.fd, staged, &location.fd, &location.name)
        .map_err(|error| StoreError::io("publish restored file", error))?;
    fault_point!(PrimaryPublished);
    Ok(())
}

#[cfg(test)]
mod tests;
