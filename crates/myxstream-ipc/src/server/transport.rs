//! Listening socket creation and teardown.
//!
//! [`prepare_socket`] runs in `main`, **before the tokio runtime is built
//! and before any other thread exists**, because binding the socket changes
//! the process-wide umask. [`BoundSocket::listen`] runs later, at the
//! daemon's readiness step inside the runtime. Between the two the path
//! exists and `connect` is refused.

use std::fs::{self, DirBuilder};
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};

use rustix::fs::Mode;
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType};

/// `listen` backlog.
const LISTEN_BACKLOG: i32 = 64;
/// The umask under which the socket is bound, so it is `0600` from the
/// instant it exists.
const BIND_UMASK: u32 = 0o177;
/// Mode bits that make `R` unsafe: group- or other-writable.
const UNSAFE_DIR_BITS: u32 = 0o022;

/// Why the listening socket could not be prepared. Every variant except
/// [`PrepareError::Lock`] is fatal with exit status 1; the daemon maps a
/// contended lock to exit status 4.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PrepareError<E> {
    /// The instance lock was not acquired. The socket path was not
    /// touched.
    #[error("instance lock not acquired")]
    Lock(#[source] E),
    /// `R` is not a directory owned by this uid (a symlink is
    /// refused), or it is group- or other-writable. The lock was not taken.
    #[error("runtime directory is not a private directory of this user")]
    UnsafeRuntimeDir,
    /// The socket path holds a file that is neither a socket nor a
    /// symlink; it is left in place.
    #[error("socket path is occupied by a file that is not a socket")]
    Occupied,
    /// The bound socket is not a `0600` socket owned by this uid.
    #[error("bound socket has an unexpected type, mode or owner")]
    UnsafeSocket,
    /// The socket path has no parent directory or no file name.
    #[error("socket path has no parent directory or file name")]
    BadPath,
    /// A system call failed.
    #[error("{step} failed")]
    Io {
        /// The step that failed.
        step: &'static str,
        /// The cause.
        #[source]
        source: io::Error,
    },
}

impl<E> PrepareError<E> {
    fn io(step: &'static str) -> impl FnOnce(io::Error) -> Self {
        move |source| Self::Io { step, source }
    }
}

/// The identity of the socket file this process bound.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SocketIdentity {
    path: PathBuf,
    dev: u64,
    ino: u64,
}

impl SocketIdentity {
    /// Unlinks the path only if it is still the inode bound at start.
    /// Returns whether it unlinked.
    pub(crate) fn unlink_if_owned(&self) -> io::Result<bool> {
        match fs::symlink_metadata(&self.path) {
            Ok(meta) if meta.dev() == self.dev && meta.ino() == self.ino => {
                fs::remove_file(&self.path)?;
                Ok(true)
            }
            Ok(_) => Ok(false),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }
}

/// A socket bound under umask `0177` but not yet listening.
#[derive(Debug)]
pub struct BoundSocket {
    fd: OwnedFd,
    identity: SocketIdentity,
}

impl BoundSocket {
    /// The socket path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.identity.path
    }

    /// Close an early-bound socket that never reached the listening server,
    /// then unlink it only if the path still names this socket inode.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if inspecting or unlinking the still-owned socket
    /// path fails.
    pub fn close(self) -> io::Result<()> {
        let Self { fd, identity } = self;
        drop(fd);
        identity.unlink_if_owned().map(|_| ())
    }

    /// Calls `listen(backlog 64)` and registers with the tokio
    /// runtime. Call it at the daemon's readiness step.
    ///
    /// # Errors
    ///
    /// Fails outside a tokio runtime, or when `listen` fails.
    pub fn listen(self) -> io::Result<Listener> {
        if tokio::runtime::Handle::try_current().is_err() {
            self.close()?;
            return Err(io::Error::other("listen needs a tokio runtime"));
        }
        let Self { fd, identity } = self;
        let result = (|| {
            rustix::net::listen(&fd, LISTEN_BACKLOG)?;
            let listener = std::os::unix::net::UnixListener::from(fd);
            listener.set_nonblocking(true)?;
            Ok(Listener {
                inner: tokio::net::UnixListener::from_std(listener)?,
                identity: identity.clone(), // clone: the original performs error-path cleanup.
            })
        })();
        if result.is_err() {
            identity.unlink_if_owned()?;
        }
        result
    }
}

/// A listening socket registered with the runtime; hand it to
/// [`crate::server::Server::serve`].
#[derive(Debug)]
pub struct Listener {
    pub(crate) inner: tokio::net::UnixListener,
    pub(crate) identity: SocketIdentity,
}

impl Listener {
    /// The socket path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.identity.path
    }
}

/// Prepares the listening socket, in order: check (or create `0700`) `R`, the parent
/// of `socket_path`; acquire the instance lock with `acquire_lock` (its file
/// lives in `R`); remove a stale socket or symlink (safe only because the lock
/// is held); then bind under umask `0177` and verify the result. Returns the
/// lock, which the caller holds for the process lifetime and releases last,
/// and the bound socket.
///
/// Take `socket_path` and the lock path from core `Roots`
/// (`audio_socket_path`, `audio_lock_path`, …): socket and lock
/// names are defined only there.
///
/// **Call this before building the tokio runtime and before any other
/// thread exists**: the umask is process-wide.
///
/// # Errors
///
/// Returns the first failing step; nothing after it ran. A lock failure
/// leaves the socket path untouched.
pub fn prepare_socket<L, E>(
    socket_path: &Path,
    acquire_lock: impl FnOnce() -> Result<L, E>,
) -> Result<(L, BoundSocket), PrepareError<E>> {
    let (Some(runtime_dir), Some(_)) = (socket_path.parent(), socket_path.file_name()) else {
        return Err(PrepareError::BadPath);
    };
    if runtime_dir.as_os_str().is_empty() {
        return Err(PrepareError::BadPath);
    }
    let uid = rustix::process::geteuid().as_raw();
    // Check the runtime directory.
    check_runtime_dir_for(runtime_dir, uid)?;
    // Take the instance lock.
    let lock = acquire_lock().map_err(PrepareError::Lock)?;
    // Remove a stale socket or symlink.
    let path = socket_path.to_path_buf();
    remove_stale(&path)?;
    // Bind under the private umask and verify the socket.
    let fd = bind_private(&path)?;
    let meta = fs::symlink_metadata(&path).map_err(PrepareError::io("lstat bound socket"))?;
    let private = meta.file_type().is_socket() && meta.mode() & 0o777 == 0o600 && meta.uid() == uid;
    if !private {
        return Err(PrepareError::UnsafeSocket);
    }
    let identity = SocketIdentity {
        path,
        dev: meta.dev(),
        ino: meta.ino(),
    };
    Ok((lock, BoundSocket { fd, identity }))
}

/// Checks the runtime directory without taking a lock or touching a socket: create `R`
/// as `0700` when absent, then require a real directory owned by the
/// effective uid and not writable by group or other.
///
/// Offline restore tools use this same check before taking the daemon's
/// instance lock. Serving callers normally use [`prepare_socket`], which
/// performs this step in sequence.
///
/// # Errors
///
/// Returns [`PrepareError::UnsafeRuntimeDir`] for an unsafe directory and
/// [`PrepareError::Io`] when it cannot be inspected or created.
pub fn check_runtime_dir<E>(runtime_dir: &Path) -> Result<(), PrepareError<E>> {
    check_runtime_dir_for(runtime_dir, rustix::process::geteuid().as_raw())
}

fn check_runtime_dir_for<E>(runtime_dir: &Path, uid: u32) -> Result<(), PrepareError<E>> {
    let meta = match fs::symlink_metadata(runtime_dir) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            DirBuilder::new()
                .mode(0o700)
                .create(runtime_dir)
                .map_err(PrepareError::io("create runtime directory"))?;
            fs::symlink_metadata(runtime_dir)
                .map_err(PrepareError::io("lstat runtime directory"))?
        }
        Err(error) => return Err(PrepareError::io("lstat runtime directory")(error)),
    };
    let safe = meta.file_type().is_dir() && meta.uid() == uid && meta.mode() & UNSAFE_DIR_BITS == 0;
    if safe {
        Ok(())
    } else {
        Err(PrepareError::UnsafeRuntimeDir)
    }
}

fn remove_stale<E>(path: &Path) -> Result<(), PrepareError<E>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_socket() || meta.file_type().is_symlink() => {
            fs::remove_file(path).map_err(PrepareError::io("unlink stale socket"))
        }
        Ok(_) => Err(PrepareError::Occupied),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(PrepareError::io("lstat socket path")(error)),
    }
}

/// `socket` + `bind` under umask `0177`, restoring the previous umask
/// whatever happens.
fn bind_private<E>(path: &Path) -> Result<OwnedFd, PrepareError<E>> {
    let address = SocketAddrUnix::new(path).map_err(|errno| PrepareError::Io {
        step: "socket address",
        source: errno.into(),
    })?;
    let previous = rustix::process::umask(Mode::from_raw_mode(BIND_UMASK));
    let bound = rustix::net::socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::CLOEXEC,
        None,
    )
    .and_then(|fd| rustix::net::bind(&fd, &address).map(|()| fd));
    rustix::process::umask(previous);
    bound.map_err(|errno| PrepareError::Io {
        step: "bind socket",
        source: errno.into(),
    })
}

/// A peer is admitted only when its credentials could be
/// read and its uid equals the daemon's effective uid.
pub(crate) fn peer_admitted(peer_uid: Option<u32>, own_uid: u32) -> bool {
    peer_uid == Some(own_uid)
}

/// The daemon's effective uid.
pub(crate) fn effective_uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// The socket's `SO_SNDBUF` as the kernel reports it.
pub(crate) fn send_buffer_size(socket: impl AsFd) -> io::Result<usize> {
    Ok(rustix::net::sockopt::socket_send_buffer_size(socket)?)
}

/// Requests `SO_SNDBUF` = `bytes` (Linux stores twice the request).
pub(crate) fn set_send_buffer_size(socket: impl AsFd, bytes: usize) -> io::Result<()> {
    Ok(rustix::net::sockopt::set_socket_send_buffer_size(
        socket, bytes,
    )?)
}

/// Shuts both directions so the peer sees the close at once, even while an
/// in-flight handler still holds the connection task.
pub(crate) fn shutdown(socket: impl AsFd) {
    // Already-closed or reset sockets fail with ENOTCONN; nothing to do.
    let _ = rustix::net::shutdown(socket, rustix::net::Shutdown::Both);
}

#[cfg(test)]
mod tests;
