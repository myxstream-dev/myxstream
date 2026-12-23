use std::ffi::OsString;
use std::path::{Path, PathBuf};

use rustix::fs::{AtFlags, linkat};
use sha2::{Digest, Sha256};

use crate::StoreError;
use crate::fs::{
    MODE_0400, MODE_0700, ensure_parent_mode, open_new, parent, random_hex, read_regular_at,
    remove_if_present, sync_published_directory, write_sync_chmod,
};

/// The kinds of blob the writer accepts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BlobKind {
    /// Authored assets: `.<digest>.<random>.tmp`, then directory fsync.
    AuthoredAsset,
    /// Action resources: `.blob-<random>.tmp`, without directory fsync.
    ActionResource,
}

/// Result of publishing immutable content.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BlobOutcome {
    /// This call linked the immutable target into place.
    Created,
    /// An identical regular target was already present.
    AlreadyPresent,
}

/// Content-addressed immutable blob store.
#[derive(Debug)]
pub struct Blob {
    base: PathBuf,
    directory: PathBuf,
    kind: BlobKind,
}

impl Blob {
    /// Creates a blob writer rooted at `directory`, below the trusted
    /// directory `base` (the symlink rule;
    /// [`crate::roots::trusted_base`]).
    #[must_use]
    pub fn new(base: impl Into<PathBuf>, directory: impl Into<PathBuf>, kind: BlobKind) -> Self {
        Self {
            base: base.into(),
            directory: directory.into(),
            kind,
        }
    }

    /// Publishes bytes under `<sha256>.blob`. Existing content is hashed and
    /// never replaced.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] for a digest mismatch, unsafe path/object, or a
    /// failed required publication or durability operation. For authored
    /// assets, [`StoreError::DurabilityUncertain`] means the immutable link is
    /// present but the containing-directory barrier failed.
    pub fn put(&self, expected_sha256: &str, bytes: &[u8]) -> Result<BlobOutcome, StoreError> {
        let (outcome, directory) = self.put_before_barrier(expected_sha256, bytes)?;
        if matches!(self.kind, BlobKind::AuthoredAsset)
            && let Some(directory) = directory
        {
            sync_published_directory(&directory, "publishing authored blob")?;
        }
        Ok(outcome)
    }

    /// Publishes a bounded batch of authored assets with one directory
    /// barrier after all immutable links. Each file is still individually
    /// written and fsynced before publication; batching only coalesces the
    /// common directory fsync. Action resources retain their no-barrier row.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::put`]. Links created before an
    /// ordinary later error are directory-synced before that error returns.
    pub fn put_many<'a, I>(&self, values: I) -> Result<Vec<BlobOutcome>, StoreError>
    where
        I: IntoIterator<Item = (&'a str, &'a [u8])>,
    {
        let mut outcomes = Vec::new();
        let mut directory = None;
        for (digest, bytes) in values {
            match self.put_before_barrier(digest, bytes) {
                Ok((outcome, published_in)) => {
                    outcomes.push(outcome);
                    if published_in.is_some() {
                        directory = published_in;
                    }
                }
                Err(error) => {
                    if matches!(self.kind, BlobKind::AuthoredAsset)
                        && let Some(directory) = directory
                    {
                        sync_published_directory(&directory, "publishing authored blobs")?;
                    }
                    return Err(error);
                }
            }
        }
        if matches!(self.kind, BlobKind::AuthoredAsset)
            && let Some(directory) = directory
        {
            sync_published_directory(&directory, "publishing authored blobs")?;
        }
        Ok(outcomes)
    }

    fn put_before_barrier(
        &self,
        expected_sha256: &str,
        bytes: &[u8],
    ) -> Result<(BlobOutcome, Option<std::os::fd::OwnedFd>), StoreError> {
        if expected_sha256.len() != 64
            || !expected_sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            || hex::encode(Sha256::digest(bytes)) != expected_sha256
        {
            return Err(StoreError::DigestMismatch);
        }
        let path = self.directory.join(format!("{expected_sha256}.blob"));
        let location = parent(&self.base, &path, true, MODE_0700)?;
        ensure_parent_mode(&location.fd, MODE_0700)?;
        if Self::existing_matches(&location.fd, &location.name, expected_sha256, bytes.len())? {
            return Ok((BlobOutcome::AlreadyPresent, None));
        }

        let random = random_hex()?;
        let temporary = temporary_name(self.kind, expected_sha256, &random);
        write_sync_chmod(
            open_new(&location.fd, &temporary, MODE_0400)?,
            bytes,
            MODE_0400,
        )?;
        let outcome = match linkat(
            &location.fd,
            &temporary,
            &location.fd,
            &location.name,
            AtFlags::empty(),
        ) {
            Ok(()) => BlobOutcome::Created,
            Err(rustix::io::Errno::EXIST) => {
                if !Self::existing_matches(
                    &location.fd,
                    &location.name,
                    expected_sha256,
                    bytes.len(),
                )? {
                    remove_if_present(&location.fd, &temporary)?;
                    return Err(StoreError::DigestMismatch);
                }
                BlobOutcome::AlreadyPresent
            }
            Err(error) => {
                remove_if_present(&location.fd, &temporary)?;
                return Err(StoreError::io("publish blob", error));
            }
        };
        remove_if_present(&location.fd, &temporary)?;
        Ok((outcome, Some(location.fd)))
    }

    fn existing_matches(
        directory: &std::os::fd::OwnedFd,
        name: &std::ffi::OsStr,
        expected: &str,
        expected_length: usize,
    ) -> Result<bool, StoreError> {
        let maximum = u64::try_from(expected_length).map_err(|_| StoreError::TooLarge)?;
        let Some((existing, _)) = read_regular_at(directory, name, maximum)? else {
            return Ok(false);
        };
        if hex::encode(Sha256::digest(existing)) == expected {
            Ok(true)
        } else {
            Err(StoreError::DigestMismatch)
        }
    }

    /// Returns the blob directory.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }
}

fn temporary_name(kind: BlobKind, digest: &str, random: &str) -> OsString {
    match kind {
        BlobKind::AuthoredAsset => OsString::from(format!(".{digest}.{random}.tmp")),
        BlobKind::ActionResource => OsString::from(format!(".blob-{random}.tmp")),
    }
}

#[cfg(test)]
mod tests;
