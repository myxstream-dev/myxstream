//! The GUI's scratch files and path arguments (the scratch
//! directory is `R/myxstream-scratch-gui-<pid>/`).
//!
//! Bytes the GUI holds but did not pick as a file (a clipboard image) are
//! written to a private `0600` file in the process's own `0700` directory
//! and sent by path; the file is removed after the reply, whatever it was.
//! Every path argument is a [`ClientPath`] built by canonicalising: the
//! existing file for a read, the parent directory plus the final name for a
//! write. The directory goes on orderly quit, and a later start removes the
//! directories of processes that are gone.

use std::future::Future;
use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use myxstream_core::roots::Roots;
use myxstream_ipc::types::ClientPath;
use tokio::io::AsyncWriteExt as _;

/// Per-process counter naming staged files; the directory is per process,
/// so the name only has to be unique within it.
static NEXT_FILE: AtomicU64 = AtomicU64::new(1);

/// The scratch directory prefix.
const DIR_PREFIX: &str = "myxstream-scratch-gui-";

/// Why a path could not be prepared.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ScratchError {
    /// A file-system operation failed.
    #[error("scratch file operation failed: {0}")]
    Io(#[from] io::Error),
    /// The path is not valid UTF-8 or not a valid `ClientPath`.
    #[error("the path cannot be sent to a daemon")]
    NotAClientPath,
    /// The scratch location exists but is not a plain directory.
    #[error("the scratch location is not a private directory")]
    NotADirectory,
}

/// A staged file and the path to send. Remove it after the reply
/// ([`StagedFile::remove`]); [`with_staged_png`] does that for you.
#[derive(Debug)]
pub struct StagedFile {
    path: PathBuf,
    client_path: ClientPath,
}

impl StagedFile {
    /// The canonical path to send.
    #[must_use]
    pub const fn client_path(&self) -> &ClientPath {
        &self.client_path
    }

    /// Removes the file.
    ///
    /// # Errors
    ///
    /// The I/O error of the unlink.
    pub async fn remove(self) -> io::Result<()> {
        tokio::fs::remove_file(&self.path).await
    }
}

/// Writes `bytes` to a new private PNG file in this process's scratch
/// directory and returns its canonical path.
///
/// # Errors
///
/// A file-system error, or a path that cannot be a `ClientPath`.
pub async fn stage_png(roots: &Roots, bytes: &[u8]) -> Result<StagedFile, ScratchError> {
    stage_png_as(roots, std::process::id(), bytes).await
}

/// [`stage_png`] for process `pid` (tests).
///
/// # Errors
///
/// As [`stage_png`].
pub async fn stage_png_as(
    roots: &Roots,
    pid: u32,
    bytes: &[u8],
) -> Result<StagedFile, ScratchError> {
    let directory = roots.gui_scratch_dir(pid);
    private_dir(&directory).await?;
    loop {
        let name = format!(
            "clipboard-{}.png",
            NEXT_FILE.fetch_add(1, Ordering::Relaxed)
        );
        let path = directory.join(name);
        // `create_new` is `O_CREAT | O_EXCL`: it never opens an existing
        // file, nor follows a symlink planted at the name.
        let opened = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .await;
        let mut file = match opened {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        };
        let written = async {
            file.write_all(bytes).await?;
            file.flush().await
        }
        .await;
        drop(file);
        if let Err(error) = written {
            let _cleanup = tokio::fs::remove_file(&path).await;
            return Err(error.into());
        }
        return match client_path_for_read(&path).await {
            Ok(client_path) => Ok(StagedFile { path, client_path }),
            Err(error) => {
                let _cleanup = tokio::fs::remove_file(&path).await;
                Err(error)
            }
        };
    }
}

/// Stages `bytes`, runs `request` with the path (the RPC), and removes the
/// file after the reply, success or not.
///
/// # Errors
///
/// A staging error; `request`'s own outcome is returned inside `Ok`.
pub async fn with_staged_png<T, F, Fut>(
    roots: &Roots,
    bytes: &[u8],
    request: F,
) -> Result<T, ScratchError>
where
    F: FnOnce(ClientPath) -> Fut,
    Fut: Future<Output = T>,
{
    let staged = stage_png(roots, bytes).await?;
    // clone: the request owns the path it sends; the guard removes the file.
    let outcome = request(staged.client_path.clone()).await;
    if let Err(error) = staged.remove().await {
        tracing::debug!(%error, "scratch file removal failed");
    }
    Ok(outcome)
}

/// The `ClientPath` of an existing file the user chose: the canonical path
/// of the existing file.
///
/// # Errors
///
/// The canonicalisation error, or a path that is not a `ClientPath`.
pub async fn client_path_for_read(path: &Path) -> Result<ClientPath, ScratchError> {
    let canonical = tokio::fs::canonicalize(path).await?;
    to_client_path(&canonical)
}

/// The `ClientPath` of a file to be written: the canonical parent plus the
/// final name.
///
/// # Errors
///
/// A path without a final name, the parent's canonicalisation error, or a
/// result that is not a `ClientPath`.
pub async fn client_path_for_write(path: &Path) -> Result<ClientPath, ScratchError> {
    let name = path.file_name().ok_or(ScratchError::NotAClientPath)?;
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let canonical = tokio::fs::canonicalize(parent).await?.join(name);
    to_client_path(&canonical)
}

fn to_client_path(path: &Path) -> Result<ClientPath, ScratchError> {
    let text = path.to_str().ok_or(ScratchError::NotAClientPath)?;
    ClientPath::new(text).map_err(|_| ScratchError::NotAClientPath)
}

/// Creates `directory` with mode `0700`, or accepts it when it already is a
/// real directory (never through a symlink), then enforces `0700`.
async fn private_dir(directory: &Path) -> Result<(), ScratchError> {
    let mut builder = tokio::fs::DirBuilder::new();
    builder.mode(0o700);
    match builder.create(directory).await {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let metadata = tokio::fs::symlink_metadata(directory).await?;
            if !metadata.file_type().is_dir() {
                return Err(ScratchError::NotADirectory);
            }
        }
        Err(error) => return Err(error.into()),
    }
    // The umask may have narrowed the mode; `0700` exactly.
    tokio::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700)).await?;
    Ok(())
}

/// Removes process `pid`'s scratch directory on orderly quit.
///
/// # Errors
///
/// An I/O error other than the directory being absent.
pub async fn remove_dir(roots: &Roots, pid: u32) -> io::Result<()> {
    match tokio::fs::remove_dir_all(roots.gui_scratch_dir(pid)).await {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// At start, removes the scratch directories of GUI processes that are no
/// longer running: direct children of `R` named
/// `myxstream-scratch-gui-<digits>`, real directories (never followed
/// through a symlink), whose pid is neither `own_pid` nor live. Returns how
/// many were removed.
///
/// # Errors
///
/// The I/O error of listing `R`; a directory that cannot be removed is
/// logged and skipped.
pub async fn sweep_stale(roots: &Roots, own_pid: u32) -> io::Result<usize> {
    let mut removed = 0;
    let mut entries = tokio::fs::read_dir(roots.runtime_dir()).await?;
    while let Some(entry) = entries.next_entry().await? {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_prefix(DIR_PREFIX))
            .filter(|digits| !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|digits| digits.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == own_pid || process_is_live(pid).await {
            continue;
        }
        let is_directory = tokio::fs::symlink_metadata(entry.path())
            .await
            .is_ok_and(|metadata| metadata.file_type().is_dir());
        if !is_directory {
            continue;
        }
        match tokio::fs::remove_dir_all(entry.path()).await {
            Ok(()) => removed += 1,
            Err(error) => tracing::debug!(%error, pid, "stale scratch directory not removed"),
        }
    }
    Ok(removed)
}

/// Whether `pid` names a running process (`/proc/<pid>` exists). A reused
/// pid keeps the directory: the safe direction.
async fn process_is_live(pid: u32) -> bool {
    tokio::fs::try_exists(format!("/proc/{pid}"))
        .await
        .unwrap_or(true)
}
