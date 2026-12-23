//! Inspect and stage a chosen package file.
//! The caller owns the staging directory and the resulting folder.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use rustix::fs::{AtFlags, Mode, OFlags, fstatvfs, open, openat, unlinkat};

use super::archive::{
    MAX_MANIFEST_BYTES, MemberKind, PACKAGE_EXPANDED_BYTES, PACKAGE_MEMBERS, PackageMember,
    PackageZip, ROOT_SUFFIX, copy_package_member, package_reader,
};
use super::links::Links;
use super::manifest::{inspect_staged_manifest, package_folder_id};

const MAX_DEPTH: u8 = 3;
const SPACE_MARGIN: u64 = 64 * 1024 * 1024;
const SKIPPED_WRAPPER: &str = "Malformed ZIP wrapper members were skipped.";
const SKIPPED_SPECIAL: &str = "Symbolic links and other special archive members were skipped.";

type RemoveTemporary<'a> = &'a dyn Fn(&File, &str) -> Result<(), UnpackError>;
type AvailableSpace<'a> = &'a dyn Fn(&File) -> Result<u64, UnpackError>;

/// A chosen archive or staging refusal. Messages never include input values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum UnpackError {
    /// The caller cancelled work before it could publish.
    #[error("The plugin package operation timed out.")]
    Expired,
    /// The chosen path could not be opened as a regular file.
    #[error("Choose a readable regular package file.")]
    Source,
    /// The staging directory could not be opened or written safely.
    #[error("The package could not be written to the staging directory.")]
    Staging,
    /// Staging output could not be removed following a failure.
    #[error("The failed package could not be removed from staging.")]
    Cleanup,
    /// Invalid ZIP structure, unsupported compression or a corrupt member.
    #[error("The package is not a valid, unencrypted stored or deflated ZIP archive.")]
    InvalidZip,
    /// A path is absolute, unsafe to normalise, or too long.
    #[error("The package contains an unsafe or overlong member path.")]
    UnsafePath,
    /// Paths collide after normalisation or describe incompatible file kinds.
    #[error("The package contains duplicate or ambiguous member paths.")]
    DuplicatePath,
    /// No plugin folder with a regular manifest was found.
    #[error("The package contains no .sdPlugin folder with a manifest.json file.")]
    NoPlugin,
    /// No plugin folder was found and a wrapper was malformed.
    #[error(
        "The package contains no .sdPlugin folder with a manifest.json file, and a ZIP wrapper member is malformed."
    )]
    NoPluginMalformedWrapper,
    /// More than one plugin folder with a manifest was found.
    #[error("The package contains more than one .sdPlugin folder with a manifest.json file.")]
    MultiplePlugins,
    /// A ZIP is nested beyond the maximum depth.
    #[error("The package exceeds the ZIP nesting limit of three archive levels.")]
    Depth,
    /// Chosen archive exceeds the compressed size limit.
    #[error("The package exceeds the compressed archive size limit of 1 GiB.")]
    ArchiveSize,
    /// Expanded bytes exceed the aggregate limit.
    #[error("The package exceeds the expanded size limit of 2 GiB.")]
    ExpandedSize,
    /// A single member exceeds the per-member limit.
    #[error("The package exceeds the single member size limit of 256 MiB.")]
    MemberSize,
    /// Too many archive members or implicit directories.
    #[error("The package exceeds the member count limit of 100,000.")]
    MemberCount,
    /// A declared compression ratio exceeds the limit.
    #[error("The package exceeds the declared compression ratio limit of 2,048:1.")]
    CompressionRatio,
    /// A central directory exceeds its byte budget.
    #[error("The package exceeds the ZIP central directory size limit of 32 MiB.")]
    DirectorySize,
    /// Staging space is below the bytes needed plus the margin.
    #[error("There is not enough space to unpack the plugin and leave 64 MiB free.")]
    FreeSpace,
    /// The folder basename does not give a valid plugin id.
    #[error("The .sdPlugin folder does not have a valid plugin id.")]
    PluginId,
    /// The folder id or an action UUID belongs to the built-in provider.
    #[error("The package uses a name reserved for myXstream's built-in actions.")]
    ReservedIdentity,
    /// A manifest exceeds the manifest-specific byte limit.
    #[error("The package exceeds the manifest size limit of 1 MiB.")]
    ManifestSize,
    /// The manifest root cannot be parsed.
    #[error("The plugin manifest is not a valid UTF-8 JSON object.")]
    Manifest,
    /// An action's controller declaration cannot be installed.
    #[error("The package contains an invalid action controller declaration.")]
    Controllers,
    /// The Linux overlay tries to change the manifest's identity.
    #[error("The Linux manifest overlay changes the manifest's identity.")]
    OverlayIdentity,
}

/// The runtime indicated by the selected entry's extension or file header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RuntimeKind {
    /// A native Linux program for the build's architecture.
    Native,
    /// A Node.js entry.
    Node,
    /// No usable entry was found for Linux.
    Unsupported(UnsupportedRuntime),
}

/// Why the entry could not be classified as supported on Linux.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum UnsupportedRuntime {
    /// The manifest describes a device driver.
    #[error("Device-driver plugins are not supported in myXstream at this time.")]
    DeviceDriver,
    /// All local entry declarations are absent.
    #[error("The manifest does not declare an entry point.")]
    NoEntry,
    /// The selected string is wrong or is not package-relative.
    #[error("The selected entry point is not a safe package-relative path.")]
    InvalidEntry,
    /// The selected file is missing.
    #[error("The selected entry point is not a packaged regular file.")]
    MissingEntry,
    /// HTML plugins need a browser engine as the backend.
    #[error("HTML plugin backends are not supported in myXstream at this time.")]
    Html,
    /// An ELF header that cannot run on this machine.
    #[error("This ELF executable is not supported on this machine.")]
    ElfMismatch,
    /// A Windows executable.
    #[error("Windows PE executables are not supported on this machine.")]
    WindowsPe,
    /// A Mach-O executable.
    #[error("Mach-O executables are not supported on this machine.")]
    MachO,
    /// An unrecognised executable format.
    #[error("The selected entry point has an unrecognised executable format.")]
    Format,
}

/// An action in the package inspection summary, in manifest order.
#[derive(Debug, PartialEq, Eq)]
pub struct InspectedAction {
    /// The manifest's action UUID.
    pub uuid: Option<String>,
    /// The manifest's display name.
    pub name: Option<String>,
    /// The declared controllers, defaulting to Keypad when omitted.
    pub controllers: Vec<String>,
}

/// The package facts available before installation consent.
#[derive(Debug, PartialEq, Eq)]
pub struct InspectionSummary {
    /// Identity taken from the .sdPlugin folder.
    pub id: String,
    /// Display name from the manifest.
    pub name: Option<String>,
    /// Author from the manifest.
    pub author: Option<String>,
    /// Version from the manifest.
    pub version: Option<String>,
    /// Runtime for this machine, or a fixed unsupported reason.
    pub runtime: RuntimeKind,
    /// Selected package-relative entry, if it is a safe path.
    pub entry_point: Option<PathBuf>,
    /// The manifest's actions.
    pub actions: Vec<InspectedAction>,
    /// A plugin or action settings page resolves within the package.
    pub has_settings_page: bool,
    /// Fixed sentences describing omissions during extraction.
    pub warnings: Vec<&'static str>,
    /// Stable ids of relevant unprovided SDK declarations.
    pub unprovided_capabilities: Vec<&'static str>,
    /// Normalised paths of omitted link members, relative to their archive.
    pub skipped_links: Vec<PathBuf>,
}

/// The staged folder and its inspection summary.
#[derive(Debug, PartialEq, Eq)]
pub struct UnpackedPackage {
    /// The newly created plugin folder directly inside staging.
    pub folder: PathBuf,
    /// Facts for the consent prompt and CLI.
    pub summary: InspectionSummary,
}

/// Reads a chosen ZIP and stages its sole plugin folder. Blocking I/O.
/// The caller owns the staging directory and must keep it private and stable
/// for the duration of the call.
///
/// # Errors
///
/// Returns an error when archive admission, inspection or staging fails.
/// On refusal any output created for this call is removed.
pub fn unpack_package(source: &Path, staging: &Path) -> Result<UnpackedPackage, UnpackError> {
    unpack_with_space(source, staging, &available_bytes, &remove_temp_file)
}

fn unpack_with_space(
    source: &Path,
    staging: &Path,
    available: AvailableSpace<'_>,
    remove_temp: RemoveTemporary<'_>,
) -> Result<UnpackedPackage, UnpackError> {
    unpack_with_budget(source, staging, available, remove_temp, &|| true)
}

/// Stage a package, stopping between bounded reads and members when cancelled.
///
/// # Errors
/// Returns an unpacking error or an expired-operation error.
pub fn unpack_package_until(
    source: &Path,
    staging: &Path,
    live: &dyn Fn() -> bool,
) -> Result<UnpackedPackage, UnpackError> {
    let result = unpack_with_budget(source, staging, &available_bytes, &remove_temp_file, live);
    if live() {
        result
    } else {
        Err(UnpackError::Expired)
    }
}

fn unpack_with_budget(
    source: &Path,
    staging: &Path,
    available: AvailableSpace<'_>,
    remove_temp: RemoveTemporary<'_>,
    live: &dyn Fn() -> bool,
) -> Result<UnpackedPackage, UnpackError> {
    let source: File = open(
        source,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY,
        Mode::empty(),
    )
    .map_err(|_| UnpackError::Source)?
    .into();
    let metadata = source.metadata().map_err(|_| UnpackError::Source)?;
    if !metadata.is_file() {
        return Err(UnpackError::Source);
    }

    let directory: File = open(
        staging,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::DIRECTORY,
        Mode::empty(),
    )
    .map_err(|_| UnpackError::Staging)?
    .into();
    let mut search = Search {
        available,
        live,
        free_at_start: available(&directory)?,
        staging,
        directory: &directory,
        scratch: None,
        remove_temp,
        remaining_members: PACKAGE_MEMBERS,
        remaining_bytes: PACKAGE_EXPANDED_BYTES,
        skipped_special: false,
        skipped_links: Vec::new(),
        malformed_wrapper: false,
    };
    let result = search.scan(source, metadata.len(), 1);
    if let Some(scratch) = search.scratch.take() {
        scratch.remove()?;
    }
    let mut selected = result?.ok_or(if search.malformed_wrapper {
        UnpackError::NoPluginMalformedWrapper
    } else {
        UnpackError::NoPlugin
    })?;
    let basename = selected
        .root
        .rsplit('/')
        .next()
        .ok_or(UnpackError::PluginId)?;
    let id = package_folder_id(basename)?;
    let folder = staging.join(basename);
    let required = selected.members().map(|(_, member)| member.size).sum();
    require_space(available(&directory)?, required)?;
    mkdir(&folder)?;
    match selected.stage(&folder, id, search) {
        Ok(summary) => Ok(UnpackedPackage { folder, summary }),
        Err(error) => {
            fs::remove_dir_all(&folder).map_err(|_| UnpackError::Cleanup)?;
            Err(error)
        }
    }
}

struct Search<'a> {
    staging: &'a Path,
    directory: &'a File,
    scratch: Option<Scratch>,
    remove_temp: RemoveTemporary<'a>,
    available: AvailableSpace<'a>,
    live: &'a dyn Fn() -> bool,
    free_at_start: u64,
    remaining_members: u64,
    remaining_bytes: u64,
    skipped_special: bool,
    skipped_links: Vec<PathBuf>,
    malformed_wrapper: bool,
}

impl Search<'_> {
    fn scan(
        &mut self,
        source: File,
        size: u64,
        depth: u8,
    ) -> Result<Option<SelectedZip>, UnpackError> {
        let mut archive =
            PackageZip::open(source, size, self.remaining_members, self.remaining_bytes)?;
        if depth > MAX_DEPTH {
            return Err(UnpackError::Depth);
        }
        self.remaining_members = self.remaining_members.saturating_sub(archive.member_count);
        self.remaining_bytes = self.remaining_bytes.saturating_sub(archive.expanded);
        require_space(
            self.free_at_start,
            PACKAGE_EXPANDED_BYTES.saturating_sub(self.remaining_bytes),
        )?;

        let local_root = find_plugin(&archive)?;
        let mut selected = None;
        for (path, member) in &archive.members {
            if !(self.live)() {
                return Err(UnpackError::Expired);
            }
            match member.kind {
                MemberKind::Special => self.skipped_special = true,
                MemberKind::LinkWithoutData => self.skipped_links.push(path.into()),
                MemberKind::Symlink
                    if local_root
                        .as_ref()
                        .is_none_or(|root| relative_member(path, root).is_none()) =>
                {
                    self.skipped_links.push(path.into());
                }
                _ => {}
            }
            let search_wrapper = member.kind == MemberKind::File
                && !path.rsplit_once('/').is_some_and(|(parent, _)| {
                    parent.split('/').any(|part| part.ends_with(ROOT_SUFFIX))
                });
            if !search_wrapper {
                let reader = package_reader(&mut archive.zip, member)?;
                copy_until(reader, io::sink(), member.size, self.live)?;
                continue;
            }
            let mut reader = package_reader(&mut archive.zip, member)?;
            let mut header = [0_u8; 4];
            let length =
                usize::try_from(member.size.min(4)).map_err(|_| UnpackError::InvalidZip)?;
            let prefix = header.get_mut(..length).ok_or(UnpackError::InvalidZip)?;
            reader
                .read_exact(prefix)
                .map_err(|_| UnpackError::InvalidZip)?;
            let stream = io::Cursor::new(&*prefix).chain(reader);
            if is_zip_header(prefix) {
                require_space((self.available)(self.directory)?, member.size)?;
                let scratch = match &mut self.scratch {
                    Some(scratch) => scratch,
                    slot @ None => slot.insert(Scratch::create(self.staging)?),
                };
                let mut nested = scratch.temporary_file(self.remove_temp)?;
                copy_until(stream, &mut nested, member.size, self.live)?;
                nested.rewind().map_err(|_| UnpackError::Staging)?;
                match self.scan(nested, member.size, depth.saturating_add(1)) {
                    Ok(Some(found)) => choose(&mut selected, found)?,
                    Ok(None) => {}
                    Err(UnpackError::InvalidZip) => self.malformed_wrapper = true,
                    Err(error) => return Err(error),
                }
            } else {
                copy_until(stream, io::sink(), member.size, self.live)?;
            }
        }
        if let Some(root) = local_root {
            choose(&mut selected, SelectedZip { archive, root })?;
        }
        Ok(selected)
    }
}

fn find_plugin(archive: &PackageZip) -> Result<Option<String>, UnpackError> {
    let mut selected = None;
    for (path, member) in &archive.members {
        if member.kind != MemberKind::File {
            continue;
        }
        if let Some(root) = path
            .strip_suffix("/manifest.json")
            .filter(|root| root.ends_with(ROOT_SUFFIX))
        {
            choose(&mut selected, root.to_owned())?;
            let overlay = archive.members.get(&format!("{root}/manifest.linux.json"));
            if member.size > MAX_MANIFEST_BYTES
                || overlay.is_some_and(|entry| {
                    entry.kind == MemberKind::File && entry.size > MAX_MANIFEST_BYTES
                })
            {
                return Err(UnpackError::ManifestSize);
            }
        }
    }
    Ok(selected)
}

fn choose<T>(selected: &mut Option<T>, found: T) -> Result<(), UnpackError> {
    if selected.is_some() {
        return Err(UnpackError::MultiplePlugins);
    }
    *selected = Some(found);
    Ok(())
}

fn is_zip_header(header: &[u8]) -> bool {
    matches!(
        header,
        b"PK\x03\x04" | b"PK\x05\x06" | b"PK\x06\x06" | b"PK\x07\x08"
    )
}

struct SelectedZip {
    archive: PackageZip,
    root: String,
}

impl SelectedZip {
    fn members(&self) -> impl Iterator<Item = (&str, &PackageMember)> {
        self.archive
            .members
            .range(format!("{}/", self.root)..)
            .map_while(|(name, member)| {
                relative_member(name, &self.root).map(|path| (path, member))
            })
    }

    fn stage(
        &mut self,
        folder: &Path,
        id: String,
        mut search: Search<'_>,
    ) -> Result<InspectionSummary, UnpackError> {
        self.extract(folder, search.live)?;
        let links = Links::read(&mut self.archive, &self.root)?;
        // Inspect the bytes that will actually be published, even if the
        // chosen source was modified in place after the initial scan.
        let mut summary = inspect_staged_manifest(folder, id, &links)?;
        self.apply_permissions(folder, &summary, &links)?;
        links.write(&self.root, folder, &mut search.skipped_links)?;
        if search.skipped_special || !search.skipped_links.is_empty() {
            summary.warnings.push(SKIPPED_SPECIAL);
        }
        if search.malformed_wrapper {
            summary.warnings.push(SKIPPED_WRAPPER);
        }
        summary.skipped_links = search.skipped_links;
        Ok(summary)
    }

    fn apply_permissions(
        &self,
        folder: &Path,
        summary: &InspectionSummary,
        links: &Links,
    ) -> Result<(), UnpackError> {
        let native = if summary.runtime == RuntimeKind::Native {
            let entry = summary
                .entry_point
                .as_ref()
                .and_then(|path| path.to_str())
                .and_then(|path| links.resolve(path))
                .ok_or(UnpackError::Staging)?;
            Some(entry)
        } else {
            None
        };
        for (path, member) in self
            .members()
            .filter(|(_, entry)| entry.kind == MemberKind::File)
        {
            let execute = if native.as_deref() == Some(path) {
                0o100
            } else {
                0
            };
            // Only regular archive member paths are used for writes. Path
            // admission excludes any link ancestor from these paths.
            fs::set_permissions(
                folder.join(path),
                fs::Permissions::from_mode(member.permissions | execute),
            )
            .map_err(|error| staging_write_error(error.kind()))?;
        }
        Ok(())
    }

    fn extract(&mut self, folder: &Path, live: &dyn Fn() -> bool) -> Result<(), UnpackError> {
        for (name, member) in self.archive.members.range(format!("{}/", self.root)..) {
            if !live() {
                return Err(UnpackError::Expired);
            }
            let Some(relative) = relative_member(name, &self.root) else {
                break;
            };
            let path = folder.join(relative);
            match member.kind {
                MemberKind::Symlink => mkdir_p(path.parent().ok_or(UnpackError::Staging)?)?,
                MemberKind::Special | MemberKind::LinkWithoutData => {}
                MemberKind::Directory => mkdir_p(&path)?,
                MemberKind::File => {
                    mkdir_p(path.parent().ok_or(UnpackError::Staging)?)?;
                    let mut file = OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(&path)
                        .map_err(|error| staging_write_error(error.kind()))?;
                    let reader = package_reader(&mut self.archive.zip, member)?;
                    copy_until(reader, &mut file, member.size, live)?;
                    file.flush()
                        .map_err(|error| staging_write_error(error.kind()))?;
                }
            }
        }
        Ok(())
    }
}

fn copy_until(
    source: impl Read,
    destination: impl Write,
    size: u64,
    live: &dyn Fn() -> bool,
) -> Result<(), UnpackError> {
    struct Guard<'a, R>(R, &'a dyn Fn() -> bool);

    impl<R: Read> Read for Guard<'_, R> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if (self.1)() {
                self.0.read(buffer)
            } else {
                Err(io::Error::from(io::ErrorKind::TimedOut))
            }
        }
    }

    copy_package_member(Guard(source, live), destination, size)
}

pub(super) fn relative_member<'a>(name: &'a str, root: &str) -> Option<&'a str> {
    name.strip_prefix(root)?.strip_prefix('/')
}

fn available_bytes(directory: &File) -> Result<u64, UnpackError> {
    let stat = fstatvfs(directory).map_err(|_| UnpackError::Staging)?;
    Ok(stat.f_bavail.saturating_mul(stat.f_frsize))
}

fn require_space(available: u64, expanded: u64) -> Result<(), UnpackError> {
    if available < expanded.saturating_add(SPACE_MARGIN) {
        return Err(UnpackError::FreeSpace);
    }
    Ok(())
}

struct Scratch {
    path: PathBuf,
    directory: File,
}

impl Scratch {
    fn create(staging: &Path) -> Result<Self, UnpackError> {
        let name = crate::tokens::nonce().map_err(|_| UnpackError::Staging)?;
        let path = staging.join(name);
        mkdir(&path)?;
        let Ok(directory) = open(
            &path,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::DIRECTORY,
            Mode::empty(),
        ) else {
            fs::remove_dir_all(&path).map_err(|_| UnpackError::Cleanup)?;
            return Err(UnpackError::Staging);
        };
        Ok(Self {
            path,
            directory: directory.into(),
        })
    }

    fn temporary_file(&self, remove: RemoveTemporary<'_>) -> Result<File, UnpackError> {
        let name = "wrapper";
        let fd = openat(
            &self.directory,
            name,
            OFlags::RDWR | OFlags::CLOEXEC | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW,
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(|error| staging_write_error(io::Error::from(error).kind()))?;
        // Keep only the descriptor. If unlink fails, the caller removes
        // the whole private scratch tree, including this named file.
        remove(&self.directory, name)?;
        Ok(fd.into())
    }

    fn remove(self) -> Result<(), UnpackError> {
        fs::remove_dir_all(self.path).map_err(|_| UnpackError::Cleanup)
    }
}

fn remove_temp_file(directory: &File, name: &str) -> Result<(), UnpackError> {
    unlinkat(directory, name, AtFlags::empty()).map_err(|_| UnpackError::Cleanup)
}

fn mkdir(path: &Path) -> Result<(), UnpackError> {
    DirBuilder::new()
        .mode(0o700)
        .create(path)
        .map_err(|error| staging_write_error(error.kind()))
}

fn mkdir_p(path: &Path) -> Result<(), UnpackError> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|error| staging_write_error(error.kind()))
}

pub(super) fn staging_write_error(kind: io::ErrorKind) -> UnpackError {
    match kind {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => UnpackError::FreeSpace,
        _ => UnpackError::Staging,
    }
}

#[cfg(test)]
mod tests;
