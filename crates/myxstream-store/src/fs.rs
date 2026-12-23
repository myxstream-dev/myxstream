use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Take, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Component, Path};

use rustix::fs::{
    AtFlags, CWD, FileType, Mode, OFlags, fchmod, fsync, mkdirat, openat, statat, unlinkat,
};

use crate::StoreError;

pub(crate) const MODE_0400: Mode = Mode::RUSR;
pub(crate) const MODE_0600: Mode = Mode::RUSR.union(Mode::WUSR);
pub(crate) const MODE_0700: Mode = Mode::RUSR.union(Mode::WUSR).union(Mode::XUSR);
pub(crate) const MODE_0777: Mode = Mode::RWXU.union(Mode::RWXG).union(Mode::RWXO);

#[derive(Debug)]
pub(crate) struct Parent {
    pub(crate) fd: OwnedFd,
    pub(crate) name: OsString,
}

/// Opens the parent directory of `path` for descriptor-relative I/O, under
/// the symlink rule.
///
/// `base` is the trusted directory: the one that *contains* a myXstream
/// root (`<XDG root>` for `<XDG root>/myxstream`), or the runtime directory
/// for files directly in it. Symlinks in `base` and its ancestors are followed. Every
/// component below `base` is opened with `O_NOFOLLOW|O_DIRECTORY`, so a
/// symlink or non-directory at or below the myXstream root is refused as
/// [`StoreError::UnsafePath`].
///
/// With `create`, missing directories are made with `mode` and each new
/// entry is made durable by fsyncing the directory that holds it.
pub(crate) fn parent(
    base: &Path,
    path: &Path,
    create: bool,
    mode: Mode,
) -> Result<Parent, StoreError> {
    let name = path
        .file_name()
        .ok_or(StoreError::UnsafePath)?
        .to_os_string();
    if name.is_empty() || name == OsStr::new(".") || name == OsStr::new("..") {
        return Err(StoreError::UnsafePath);
    }
    let directory = path.parent().ok_or(StoreError::UnsafePath)?;
    let below = directory
        .strip_prefix(base)
        .map_err(|_| StoreError::UnsafePath)?;
    let mut current = open_base(base, create, mode)?;

    for component in below.components() {
        let Component::Normal(part) = component else {
            if matches!(component, Component::CurDir) {
                continue;
            }
            return Err(StoreError::UnsafePath);
        };
        match open_directory(&current, part) {
            Ok(next) => current = next,
            Err(error) if create && error.kind() == std::io::ErrorKind::NotFound => {
                match mkdirat(&current, part, mode) {
                    Ok(()) => {
                        #[cfg(any(test, feature = "test-support"))]
                        faults::hit(faults::Point::DirectoryCreated)?;
                        sync_directory(&current)?;
                    }
                    Err(rustix::io::Errno::EXIST) => {}
                    Err(source) => {
                        return Err(StoreError::io("create parent directory", source));
                    }
                }
                current = open_directory(&current, part)
                    .map_err(|source| traversal_error("open created parent directory", source))?;
            }
            Err(error) => return Err(traversal_error("open parent directory", error)),
        }
    }

    Ok(Parent { fd: current, name })
}

/// Opens the trusted `base`, following symlinks. A missing `base` is
/// created (recursively, `mode`) only with `create`, and its parent is
/// fsynced so the new entry is durable.
fn open_base(base: &Path, create: bool, mode: Mode) -> Result<OwnedFd, StoreError> {
    let base_path = if base.as_os_str().is_empty() {
        Path::new(".")
    } else {
        base
    };
    let open = || {
        openat(
            CWD,
            base_path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
    };
    match open() {
        Ok(fd) => Ok(fd),
        Err(rustix::io::Errno::NOENT) if create => {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(mode.bits())
                .create(base_path)
                .map_err(|error| StoreError::io("create store base directory", error))?;
            #[cfg(any(test, feature = "test-support"))]
            faults::hit(faults::Point::DirectoryCreated)?;
            if let Some(above) = base_path
                .parent()
                .filter(|above| !above.as_os_str().is_empty())
            {
                let above = openat(
                    CWD,
                    above,
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .map_err(|error| StoreError::io("open store base parent", error))?;
                sync_directory(&above)?;
            }
            open().map_err(|error| StoreError::io("open store base directory", error))
        }
        Err(error) => Err(StoreError::io("open store base directory", error)),
    }
}

/// `ENOTDIR`/`ELOOP` while walking below the base mean a symlink or a
/// non-directory where a directory must be: a refusal (`permissions`), not
/// an I/O failure.
fn traversal_error(operation: &'static str, error: std::io::Error) -> StoreError {
    match error.raw_os_error() {
        Some(code)
            if code == rustix::io::Errno::NOTDIR.raw_os_error()
                || code == rustix::io::Errno::LOOP.raw_os_error() =>
        {
            StoreError::UnsafePath
        }
        _ => StoreError::io(operation, error),
    }
}

fn open_directory(parent: &OwnedFd, name: &OsStr) -> Result<OwnedFd, std::io::Error> {
    openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .map_err(Into::into)
}

pub(crate) fn ensure_parent_mode(parent: &OwnedFd, mode: Mode) -> Result<(), StoreError> {
    fchmod(parent, mode).map_err(|error| StoreError::io("set parent directory mode", error))
}

pub(crate) fn open_new(parent: &OwnedFd, name: &OsStr, mode: Mode) -> Result<OwnedFd, StoreError> {
    let fd = openat(
        parent,
        name,
        OFlags::WRONLY
            | OFlags::CREATE
            | OFlags::EXCL
            | OFlags::CLOEXEC
            | OFlags::NOFOLLOW
            | OFlags::NONBLOCK,
        mode,
    )
    .map_err(|error| StoreError::io("create file", error))?;
    #[cfg(any(test, feature = "test-support"))]
    faults::hit(faults::Point::EntryCreated)?;
    Ok(fd)
}

pub(crate) fn open_truncate(
    parent: &OwnedFd,
    name: &OsStr,
    mode: Mode,
) -> Result<OwnedFd, StoreError> {
    let fd = openat(
        parent,
        name,
        OFlags::WRONLY
            | OFlags::CREATE
            | OFlags::TRUNC
            | OFlags::CLOEXEC
            | OFlags::NOFOLLOW
            | OFlags::NONBLOCK,
        mode,
    )
    .map_err(|error| StoreError::io("open file for replacement", error))?;
    #[cfg(any(test, feature = "test-support"))]
    faults::hit(faults::Point::EntryCreated)?;
    let stat = rustix::fs::fstat(&fd)
        .map_err(|error| StoreError::io("inspect replacement file", error))?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(StoreError::NotRegularFile);
    }
    Ok(fd)
}

pub(crate) fn write_sync_chmod(fd: OwnedFd, bytes: &[u8], mode: Mode) -> Result<(), StoreError> {
    let mut file = File::from(fd);
    file.write_all(bytes)
        .map_err(|error| StoreError::io("write file", error))?;
    #[cfg(any(test, feature = "test-support"))]
    faults::hit(faults::Point::FileWritten)?;
    sync_file(&file, "sync file")?;
    fchmod(&file, mode).map_err(|error| StoreError::io("set file mode", error))
}

pub(crate) fn sync_file(fd: &impl AsFd, operation: &'static str) -> Result<(), StoreError> {
    #[cfg(any(test, feature = "test-support"))]
    faults::hit(faults::Point::FileSync)?;
    fsync(fd).map_err(|error| StoreError::io(operation, error))
}

pub(crate) fn sync_directory(fd: &impl AsFd) -> Result<(), StoreError> {
    #[cfg(any(test, feature = "test-support"))]
    faults::hit(faults::Point::DirectorySync)?;
    #[cfg(any(test, feature = "test-support"))]
    if test_sync_failure::should_fail() {
        return Err(StoreError::io(
            "sync directory",
            std::io::Error::other("injected directory sync failure"),
        ));
    }
    fsync(fd).map_err(|error| StoreError::io("sync directory", error))
}

pub(crate) fn sync_published_directory(
    fd: &OwnedFd,
    operation: &'static str,
) -> Result<(), StoreError> {
    match sync_directory(fd) {
        Err(StoreError::Io { source, .. }) => Err(StoreError::durability(operation, source)),
        other => other,
    }
}

#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub fn fail_directory_sync_after(successes: usize) {
    test_sync_failure::set(successes);
}

pub(crate) fn regular_entry(parent: &OwnedFd, name: &OsStr) -> Result<bool, StoreError> {
    match statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => {
            if FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile {
                Ok(true)
            } else {
                Err(StoreError::NotRegularFile)
            }
        }
        Err(rustix::io::Errno::NOENT) => Ok(false),
        Err(error) => Err(StoreError::io("inspect file", error)),
    }
}

pub(crate) fn read_regular_at(
    parent: &OwnedFd,
    name: &OsStr,
    maximum: u64,
) -> Result<Option<(Vec<u8>, rustix::fs::Stat)>, StoreError> {
    read_regular_at_with(parent, name, maximum, |source, capacity| {
        let mut bytes = Vec::with_capacity(capacity);
        source.read_to_end(&mut bytes)?;
        Ok(bytes)
    })
}

/// Reads a regular file through a bounded descriptor, allowing one extra
/// byte to distinguish reaching the cap from growth beyond it.
pub(crate) fn read_regular_at_with<T>(
    parent: &OwnedFd,
    name: &OsStr,
    maximum: u64,
    read: impl FnOnce(&mut Take<File>, usize) -> io::Result<T>,
) -> Result<Option<(T, rustix::fs::Stat)>, StoreError> {
    let fd = match openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        // `O_NOFOLLOW` on a symlink: a refusal, not an I/O failure.
        Err(rustix::io::Errno::LOOP) => return Err(StoreError::NotRegularFile),
        Err(error) => return Err(StoreError::io("open regular file", error)),
    };
    let stat =
        rustix::fs::fstat(&fd).map_err(|error| StoreError::io("inspect open file", error))?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(StoreError::NotRegularFile);
    }
    if stat.st_size < 0 || stat.st_size.cast_unsigned() > maximum {
        return Err(StoreError::TooLarge);
    }
    let capacity = usize::try_from(stat.st_size).map_err(|_| StoreError::TooLarge)?;
    let limit = maximum.saturating_add(1);
    let mut source = File::from(fd).take(limit);
    let result =
        read(&mut source, capacity).map_err(|error| StoreError::io("read regular file", error))?;
    if limit - source.limit() > maximum {
        return Err(StoreError::TooLarge);
    }
    Ok(Some((result, stat)))
}

pub(crate) fn remove_if_present(parent: &OwnedFd, name: &OsStr) -> Result<(), StoreError> {
    match unlinkat(parent, name, AtFlags::empty()) {
        Ok(()) => {
            #[cfg(any(test, feature = "test-support"))]
            faults::hit(faults::Point::EntryUnlinked)?;
            Ok(())
        }
        Err(rustix::io::Errno::NOENT) => Ok(()),
        Err(error) => Err(StoreError::io("remove temporary file", error)),
    }
}

pub(crate) fn random_hex() -> Result<String, StoreError> {
    let mut bytes = [0_u8; 16];
    rustix::rand::getrandom(&mut bytes, rustix::rand::GetRandomFlags::empty())
        .map_err(|error| StoreError::io("generate random filename", error))?;
    Ok(hex::encode(bytes))
}

/// The type of directory entry `name` in `parent`: the type `readdir`
/// reported, or, when the filesystem reports none (`DT_UNKNOWN`, e.g. XFS
/// with `ftype=0`), the type `lstat` finds. Symlinks are never followed.
pub(crate) fn entry_type(
    parent: impl AsFd,
    name: &OsStr,
    reported: FileType,
) -> Result<FileType, StoreError> {
    if reported != FileType::Unknown {
        return Ok(reported);
    }
    statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)
        .map(|stat| FileType::from_raw_mode(stat.st_mode))
        .map_err(|error| StoreError::io("inspect directory entry", error))
}

/// Whether any object (of any type, symlinks not followed) is at `name`.
pub(crate) fn entry_exists(parent: &OwnedFd, name: &OsStr) -> Result<bool, StoreError> {
    match statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => Ok(true),
        Err(rustix::io::Errno::NOENT) => Ok(false),
        Err(error) => Err(StoreError::io("inspect entry", error)),
    }
}

/// Marks a crash-injection point. It expands to
/// nothing outside the crate's own unit tests.
macro_rules! fault_point {
    ($point:ident) => {
        #[cfg(any(test, feature = "test-support"))]
        crate::fs::faults::hit(crate::fs::faults::Point::$point)?;
    };
}
pub(crate) use fault_point;

/// Test-only fault injection. `Fail` returns an injected I/O error from the
/// point; `Crash` panics there, which unwinds without running any of the
/// operation's error-path cleanup, as a process death would. Descriptors
/// and locks are still closed by `Drop`, as the kernel does on exit.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod faults {
    use std::cell::RefCell;

    use crate::StoreError;

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    pub enum Point {
        /// A missing directory entry was created, before its parent barrier.
        DirectoryCreated,
        /// A file entry was created or opened for truncating replacement.
        EntryCreated,
        /// A hard link was published, before its directory barrier.
        EntryLinked,
        /// An entry was renamed, before its directory barrier.
        EntryRenamed,
        /// An entry was unlinked, before its directory barrier.
        EntryUnlinked,
        /// File bytes are written, before their file fsync. This covers
        /// `WriteOnce` and blob publications.
        FileWritten,
        /// Immediately before a file fsync.
        FileSync,
        /// Immediately before a directory fsync.
        DirectorySync,
        /// Staged bytes written, not yet fsynced.
        StageWritten,
        /// Staged file fsynced.
        StageSynced,
        /// Every staging file is ready; the final reread and compare of the
        /// primary follows, then the renames.
        Staged,
        /// Final compare passed; `.bak` not yet renamed.
        BackupStaged,
        /// `.bak` renamed into place, primary not yet renamed.
        BackupPublished,
        /// Primary renamed into place, directory not yet fsynced. Only a
        /// `Crash` is meaningful here.
        PrimaryPublished,
        /// `<file>.failed-<Id>` staging written and fsynced, not yet linked.
        FailedCopyStaged,
        /// `<file>.failed-<Id>` linked, staging not yet removed.
        FailedCopyLinked,
        /// A primary that cannot be copied was renamed to its
        /// `<file>.failed-<Id>`; the backup is not yet published.
        PrimaryMovedAside,
    }

    pub enum Action {
        /// Return an injected I/O error from the point.
        Fail,
        /// Return ENOSPC from the selected I/O boundary.
        FailNoSpace,
        /// Panic at the point.
        Crash,
        /// Run a callback at the point (another writer acting in a window),
        /// then continue.
        Run(Box<dyn FnOnce()>),
    }

    impl std::fmt::Debug for Action {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Self::Fail => formatter.write_str("Fail"),
                Self::FailNoSpace => formatter.write_str("FailNoSpace"),
                Self::Crash => formatter.write_str("Crash"),
                Self::Run(_) => formatter.write_str("Run(..)"),
            }
        }
    }

    struct Armed {
        point: Point,
        skips: u32,
        action: Action,
    }

    std::thread_local! {
        static ARMED: RefCell<Option<Armed>> = const { RefCell::new(None) };
        static RECORDING: RefCell<Option<Vec<Point>>> = const { RefCell::new(None) };
    }

    /// Starts an operation trace for the current test thread.
    pub fn start_recording() {
        RECORDING.with_borrow_mut(|recording| *recording = Some(Vec::new()));
    }

    /// Finishes and returns the current thread's operation trace.
    #[must_use]
    pub fn take_recording() -> Vec<Point> {
        RECORDING.with_borrow_mut(|recording| recording.take().unwrap_or_default())
    }

    /// Fires `action` at the `skips + 1`-th time `point` is reached on this
    /// thread.
    pub fn arm(point: Point, skips: u32, action: Action) {
        ARMED.with_borrow_mut(|armed| {
            *armed = Some(Armed {
                point,
                skips,
                action,
            });
        });
    }

    /// Disarms, returning whether the armed action had fired.
    #[must_use]
    pub fn disarm() -> bool {
        ARMED.with_borrow_mut(|armed| armed.take().is_none())
    }

    #[expect(
        clippy::panic,
        reason = "test-support crash injection must unwind without error-path cleanup"
    )]
    pub(crate) fn hit(point: Point) -> Result<(), StoreError> {
        RECORDING.with_borrow_mut(|recording| {
            if let Some(recording) = recording {
                recording.push(point);
            }
        });
        let action = ARMED.with_borrow_mut(|armed| match armed {
            Some(current) if current.point == point && current.skips > 0 => {
                current.skips -= 1;
                None
            }
            Some(current) if current.point == point => armed.take().map(|fired| fired.action),
            _ => None,
        });
        match action {
            None => Ok(()),
            Some(Action::Fail) => Err(StoreError::io(
                "injected fault",
                std::io::Error::other("injected fault"),
            )),
            Some(Action::FailNoSpace) => Err(StoreError::io(
                "injected fault",
                std::io::Error::from_raw_os_error(rustix::io::Errno::NOSPC.raw_os_error()),
            )),
            Some(Action::Crash) => panic!("injected crash at {point:?}"),
            Some(Action::Run(callback)) => {
                callback();
                Ok(())
            }
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
mod test_sync_failure {
    use std::cell::Cell;

    std::thread_local! {
        static REMAINING: Cell<Option<usize>> = const { Cell::new(None) };
    }

    pub(super) fn set(successes: usize) {
        REMAINING.set(Some(successes));
    }

    pub(super) fn should_fail() -> bool {
        REMAINING.with(|remaining| match remaining.get() {
            Some(0) => {
                remaining.set(None);
                true
            }
            Some(count) => {
                remaining.set(Some(count - 1));
                false
            }
            None => false,
        })
    }
}
