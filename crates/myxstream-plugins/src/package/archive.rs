//! `.streamDeckPlugin` / `.zip` admission: every check runs before any archive
//! byte is stored, and nothing is ever extracted to disk here.
//!
//! The order is: size, hash, structure, then per member the name
//! and header limits. It then inflates every member under a byte limit,
//! validates the package root and manifest, and hashes the archive again
//! to check that the input did not change during inspection.
//! Admission is strict: names are `SafeRelPath`s (NFC,
//! no `ExternalText` exclusions), the structure is this crate's own strict
//! parse (`zipdir.rs`), and the `zip` crate only inflates, cross-checked
//! entry by entry against that parse.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, BufReader, Cursor, Read, Seek, SeekFrom, Take, Write};

use myxstream_core::values::Digest;
use myxstream_deck_model::casefold::casefold;
use myxstream_ipc::types::SafeRelPath;
use sha2::{Digest as _, Sha256};
use zip::ZipArchive;
use zip::read::{ArchiveOffset, Config, ZipFile};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use super::unpack::UnpackError;
use super::zipdir::{CentralEntry, read_directory, read_directory_with_limits};

/// `MAX_ARCHIVE_BYTES`: 128 MiB.
pub const MAX_ARCHIVE_BYTES: u64 = 128 * 1024 * 1024;
/// `MAX_EXPANDED_BYTES`: 256 MiB, the sum of member sizes.
pub const MAX_EXPANDED_BYTES: u64 = 256 * 1024 * 1024;
/// `MAX_MEMBER_BYTES`: 64 MiB per member.
pub const MAX_MEMBER_BYTES: u64 = 64 * 1024 * 1024;
/// `MAX_MEMBERS`: central-directory entries, directories
/// included.
pub const MAX_MEMBERS: u64 = 4096;
/// `MAX_COMPRESSION_RATIO`, declared uncompressed over
/// compressed size.
pub const MAX_COMPRESSION_RATIO: u64 = 200;
/// `MAX_MANIFEST_BYTES`: `manifest.json` and
/// `manifest.linux.json`.
pub const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
/// A member name's byte bound, its trailing `/` included.
pub const MAX_NAME_BYTES: usize = 1024;
/// One name component's byte bound.
pub(super) const MAX_COMPONENT_BYTES: usize = 255;
/// The package root's required suffix (case-sensitive).
pub const ROOT_SUFFIX: &str = ".sdPlugin";

const READ_CHUNK: usize = 64 * 1024;
const HASH_CHUNK: usize = 1024 * 1024;

const METHOD_STORED: u16 = 0;
const METHOD_DEFLATE: u16 = 8;
const FLAG_ENCRYPTED: u16 = 0x0001;
const FLAG_STRONG_ENCRYPTION: u16 = 0x0040;
const FLAG_UTF8: u16 = 0x0800;
const MODE_TYPE_MASK: u32 = 0o170_000;
const MODE_REGULAR: u32 = 0o100_000;
const MODE_DIRECTORY: u32 = 0o040_000;
const ZIP_DECLARED_SIZE_ERROR: &str = "File is larger than its declared uncompressed size";

/// Why a package archive was refused, one variant per wire outcome.
/// deckd's `wire.rs` maps each to its
/// fixed text; [`PackageError::wire_id`] gives its site id.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum PackageError {
    /// The file name ends in neither `.streamDeckPlugin` nor `.zip`
    /// (case-sensitive).
    #[error("package extension is not .streamDeckPlugin or .zip")]
    Extension,
    /// The archive is empty or larger than [`MAX_ARCHIVE_BYTES`]: deckd's
    /// size refusal.
    #[error("package archive size is outside its bounds")]
    ArchiveSize,
    /// The archive could not be read through its descriptor.
    #[error("package archive could not be read")]
    Unreadable,
    /// A member name is not a safe relative path.
    #[error("package contains unsafe member names")]
    UnsafeNames,
    /// Two members fold to the same name, a file is also a
    /// directory, or a member carries a second (Unicode Path) name.
    #[error("package contains duplicate or ambiguous members")]
    DuplicateMembers,
    /// Encryption, an unsupported method, a non-file/directory
    /// entry, an oversize member, or an excessive compression ratio.
    #[error("package contains unsafe or excessive members")]
    UnsafeMembers,
    /// No entries, or more than [`MAX_MEMBERS`].
    #[error("package exceeds archive member limits")]
    TooManyMembers,
    /// Declared member sizes sum past [`MAX_EXPANDED_BYTES`].
    #[error("package exceeds expanded size limits")]
    ExpandedTooLarge,
    /// A member inflates to other than its declared size.
    #[error("package member size is invalid")]
    MemberSize,
    /// A manifest larger than [`MAX_MANIFEST_BYTES`].
    #[error("package manifest exceeds its size limit")]
    ManifestTooLarge,
    /// More than one root `manifest.json`.
    #[error("package has more than one manifest")]
    MultipleManifests,
    /// More than one root `manifest.linux.json`.
    #[error("package has more than one Linux manifest overlay")]
    MultipleOverlays,
    /// The ZIP structure is invalid, inconsistent or corrupt.
    #[error("package archive is invalid")]
    InvalidArchive,
    /// The archive needs exactly one `*.sdPlugin` root directory.
    #[error("package must contain one .sdPlugin root")]
    Root,
    /// No root `manifest.json`.
    #[error("package manifest is missing")]
    ManifestMissing,
    /// The bytes changed while they were inspected.
    #[error("package changed during inspection")]
    Changed,
    /// The archive no longer has the confirmed digest.
    #[error("package changed after inspection")]
    DigestMismatch,
}

impl PackageError {
    /// The wire site id of this refusal.
    #[must_use]
    pub const fn wire_id(self) -> &'static str {
        match self {
            Self::Extension => "PKG-0",
            Self::ArchiveSize => "DE84",
            Self::Unreadable => "DE75",
            Self::UnsafeNames => "PKG-1",
            Self::DuplicateMembers => "PKG-2",
            Self::UnsafeMembers => "PKG-3",
            Self::TooManyMembers => "PKG-4",
            Self::ExpandedTooLarge => "PKG-5",
            Self::MemberSize => "PKG-6",
            Self::ManifestTooLarge => "PKG-7",
            Self::MultipleManifests => "PKG-8",
            Self::MultipleOverlays => "PKG-9",
            Self::InvalidArchive => "PKG-10",
            Self::Root => "PKG-11",
            Self::ManifestMissing => "PKG-12",
            Self::Changed => "PKG-13",
            Self::DigestMismatch => "INS-1",
        }
    }
}

/// The archive container, from the chosen file's extension
/// (`PackageReport.archive.format`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ArchiveFormat {
    /// `.streamDeckPlugin`.
    StreamDeckPlugin,
    /// `.zip`.
    Zip,
}

impl ArchiveFormat {
    /// The format named by a file name's extension, compared
    /// case-sensitively.
    ///
    /// # Errors
    ///
    /// [`PackageError::Extension`] for any other name.
    #[expect(
        clippy::case_sensitive_file_extension_comparisons,
        reason = "the archive extension is compared case-sensitively"
    )]
    pub fn from_file_name(name: &str) -> Result<Self, PackageError> {
        if name.ends_with(".streamDeckPlugin") {
            Ok(Self::StreamDeckPlugin)
        } else if name.ends_with(".zip") {
            Ok(Self::Zip)
        } else {
            Err(PackageError::Extension)
        }
    }
}

/// The archive facts a report carries (`PackageReport.archive`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArchiveFacts {
    /// The container format.
    pub format: ArchiveFormat,
    /// The archive's size, 1…[`MAX_ARCHIVE_BYTES`].
    pub bytes: u64,
    /// The sum of the file members' sizes.
    pub expanded_bytes: u64,
    /// The number of file members (directories excluded).
    pub members: u64,
    /// The whole archive's SHA-256.
    pub sha256: Digest,
}

/// Which member bytes an admission keeps.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Retain {
    /// Only the manifest and its Linux overlay (inspection).
    Manifests,
    /// Every file (installation, which seals them).
    AllFiles,
}

/// An admitted archive: every admission invariant holds.
#[derive(Debug)]
pub struct AdmittedArchive {
    /// The report facts.
    pub facts: ArchiveFacts,
    /// The single root directory, `<id>.sdPlugin`.
    pub root: String,
    /// Every file below the root, by root-relative path, with its bytes
    /// when [`Retain::AllFiles`] was asked for.
    pub files: BTreeMap<String, Option<Vec<u8>>>,
    /// The root `manifest.json`.
    pub manifest: Vec<u8>,
    /// The root `manifest.linux.json`, if any.
    pub linux_overlay: Option<Vec<u8>>,
}

/// Limits for a rootless data archive which uses the same strict ZIP
/// admission as plugin packages.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FlatLimits {
    /// Maximum compressed archive bytes.
    pub archive_bytes: u64,
    /// Maximum sum of declared uncompressed file bytes.
    pub expanded_bytes: u64,
    /// Maximum central-directory entries, including directories.
    pub members: u64,
    /// Maximum bytes for one ordinary file member.
    pub member_bytes: u64,
}

/// Why a rootless data archive was refused.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum FlatError {
    /// The archive is empty or exceeds its compressed byte cap.
    #[error("archive size is outside its bounds")]
    Size,
    /// The source descriptor could not be read.
    #[error("archive could not be read")]
    Unreadable,
    /// A name is unsafe, ambiguous, duplicated, or collides by case-folding.
    #[error("archive contains unsafe or ambiguous names")]
    Names,
    /// An entry is encrypted, special, uses an unsupported method, or has
    /// an excessive compression ratio.
    #[error("archive contains an unsafe member")]
    Member,
    /// A member's declared expansion is more than 200 times its compressed
    /// size (a decompression bomb).
    #[error("archive member exceeds the compression ratio")]
    CompressionRatio,
    /// The member count or expanded byte cap was exceeded.
    #[error("archive exceeds aggregate limits")]
    Limits,
    /// An entry exceeds the caller-selected member cap.
    #[error("archive member exceeds its byte cap")]
    MemberSize,
    /// The central directory, local headers, CRC, or inflated size is
    /// inconsistent.
    #[error("archive structure is invalid")]
    Invalid,
    /// The descriptor changed while admission was in progress.
    #[error("archive changed during admission")]
    Changed,
}

/// Facts and fully retained bytes from one admitted rootless data archive.
#[derive(Debug)]
pub struct FlatArchive {
    /// Exact compressed archive byte count.
    pub bytes: u64,
    /// Sum of uncompressed file bytes.
    pub expanded_bytes: u64,
    /// Whole-archive SHA-256.
    pub sha256: Digest,
    /// Every directory entry after strict name admission.
    pub directories: BTreeSet<String>,
    /// Every file, keyed by its exact POSIX member name.
    pub files: BTreeMap<String, Vec<u8>>,
}

/// Admit a rootless data archive using the plugin package parser's strict
/// central-directory and inflater cross-checks.
///
/// `member_limit` may select a tighter cap by exact admitted member name
/// (for example JSON versus immutable blobs). It is called only for files.
/// The source is re-hashed after the complete inflate pass.
///
/// # Errors
///
/// Returns the first failed structural or caller-supplied bound.
pub fn admit_flat<R: Read + Seek>(
    source: &mut R,
    limits: FlatLimits,
    member_limit: impl Fn(&str) -> u64,
) -> Result<FlatArchive, FlatError> {
    let size = source
        .seek(SeekFrom::End(0))
        .map_err(|_| FlatError::Unreadable)?;
    if size == 0 || size > limits.archive_bytes {
        return Err(FlatError::Size);
    }
    let sha256 = hash(source).map_err(flat_package_error)?;
    let directory = read_directory(source, size, limits.members).map_err(flat_package_error)?;
    let mut folded = BTreeSet::new();
    let mut members = Vec::with_capacity(directory.entries.len());
    let mut expanded = 0_u64;
    for entry in &directory.entries {
        let (name, is_directory) = member_name(entry, &mut folded).map_err(flat_package_error)?;
        if compression_ratio_exceeded(entry) {
            return Err(FlatError::CompressionRatio);
        }
        member_limits_with(entry, is_directory, limits.member_bytes).map_err(flat_package_error)?;
        if !is_directory {
            if entry.uncompressed_size > member_limit(&name) {
                return Err(FlatError::MemberSize);
            }
            expanded = expanded
                .checked_add(entry.uncompressed_size)
                .ok_or(FlatError::Limits)?;
            if expanded > limits.expanded_bytes {
                return Err(FlatError::Limits);
            }
        }
        members.push((name, is_directory));
    }
    check_file_directory_conflicts(&members).map_err(flat_package_error)?;

    source
        .seek(SeekFrom::Start(0))
        .map_err(|_| FlatError::Unreadable)?;
    let mut archive = ZipArchive::with_config(
        Config {
            archive_offset: ArchiveOffset::Known(0),
        },
        &mut *source,
    )
    .map_err(|_| FlatError::Invalid)?;
    if archive.len() != directory.entries.len() {
        return Err(FlatError::Invalid);
    }
    let mut directories = BTreeSet::new();
    let mut files = BTreeMap::new();
    for (index, (entry, (name, is_directory))) in directory.entries.iter().zip(&members).enumerate()
    {
        cross_check(&mut archive, index, entry).map_err(flat_package_error)?;
        if *is_directory {
            directories.insert(name.clone()); // clone: the member inventory retains its admitted name.
            continue;
        }
        let bytes = inflate_with(
            &mut archive,
            index,
            entry.uncompressed_size,
            member_limit(name),
        )
        .map_err(flat_package_error)?;
        files.insert(name.clone(), bytes); // clone: exact names and bytes form the retained archive.
    }
    let after = source
        .seek(SeekFrom::End(0))
        .map_err(|_| FlatError::Unreadable)?;
    if after != size || hash(source).map_err(flat_package_error)? != sha256 {
        return Err(FlatError::Changed);
    }
    Ok(FlatArchive {
        bytes: size,
        expanded_bytes: expanded,
        sha256,
        directories,
        files,
    })
}

/// Write exact file members in bytewise name order as a stored ZIP, then
/// admit the result through [`admit_flat`]. This is the shared publication
/// adapter for native deck archives; callers still use their write-once
/// destination primitive.
///
/// # Errors
///
/// Returns a structural/bound refusal or ZIP encoding failure.
pub fn write_flat(
    files: &BTreeMap<String, Vec<u8>>,
    limits: FlatLimits,
    member_limit: impl Fn(&str) -> u64 + Copy,
) -> Result<Vec<u8>, FlatError> {
    write_flat_with(
        files,
        limits,
        member_limit,
        CompressionMethod::Stored,
        0o600,
    )
}

/// Write exact file members in bytewise name order as a deflated ZIP with
/// the external-profile file mode, then admit the result through
/// [`admit_flat`]. This is the measured Format-3 writer shape; native archives
/// continue to use [`write_flat`].
///
/// # Errors
///
/// Returns a structural/bound refusal or ZIP encoding failure.
pub fn write_flat_deflated(
    files: &BTreeMap<String, Vec<u8>>,
    limits: FlatLimits,
    member_limit: impl Fn(&str) -> u64 + Copy,
) -> Result<Vec<u8>, FlatError> {
    write_flat_with(
        files,
        limits,
        member_limit,
        CompressionMethod::Deflated,
        0o644,
    )
}

fn write_flat_with(
    files: &BTreeMap<String, Vec<u8>>,
    limits: FlatLimits,
    member_limit: impl Fn(&str) -> u64 + Copy,
    compression: CompressionMethod,
    permissions: u32,
) -> Result<Vec<u8>, FlatError> {
    if files.is_empty() || u64::try_from(files.len()).map_or(true, |count| count > limits.members) {
        return Err(FlatError::Limits);
    }
    let mut folded = BTreeSet::new();
    let mut expanded = 0_u64;
    for (name, bytes) in files {
        if !safe_flat_name(name) || !folded.insert(casefold(name)) {
            return Err(FlatError::Names);
        }
        let size = u64::try_from(bytes.len()).map_err(|_| FlatError::MemberSize)?;
        if size > limits.member_bytes || size > member_limit(name) {
            return Err(FlatError::MemberSize);
        }
        expanded = expanded.checked_add(size).ok_or(FlatError::Limits)?;
        if expanded > limits.expanded_bytes {
            return Err(FlatError::Limits);
        }
    }
    let cursor = Cursor::new(Vec::new());
    let mut writer = ZipWriter::new(cursor);
    let options = SimpleFileOptions::default()
        .compression_method(compression)
        .unix_permissions(permissions);
    for (name, bytes) in files {
        writer
            .start_file(name, options)
            .map_err(|_| FlatError::Invalid)?;
        writer.write_all(bytes).map_err(|_| FlatError::Invalid)?;
    }
    let bytes = writer
        .finish()
        .map_err(|_| FlatError::Invalid)?
        .into_inner();
    let mut cursor = Cursor::new(bytes);
    admit_flat(&mut cursor, limits, member_limit)?;
    Ok(cursor.into_inner())
}

fn safe_flat_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_BYTES
        && !name.ends_with('/')
        && name
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && part.len() <= MAX_COMPONENT_BYTES)
        && SafeRelPath::<MAX_NAME_BYTES>::new(name).is_ok()
}

const fn flat_package_error(error: PackageError) -> FlatError {
    match error {
        PackageError::ArchiveSize => FlatError::Size,
        PackageError::Unreadable => FlatError::Unreadable,
        PackageError::UnsafeNames | PackageError::DuplicateMembers => FlatError::Names,
        PackageError::UnsafeMembers => FlatError::Member,
        PackageError::TooManyMembers | PackageError::ExpandedTooLarge => FlatError::Limits,
        PackageError::MemberSize | PackageError::ManifestTooLarge => FlatError::MemberSize,
        PackageError::Changed => FlatError::Changed,
        PackageError::Extension
        | PackageError::MultipleManifests
        | PackageError::MultipleOverlays
        | PackageError::InvalidArchive
        | PackageError::Root
        | PackageError::ManifestMissing
        | PackageError::DigestMismatch => FlatError::Invalid,
    }
}

/// Admits the archive `source` holds. The source is read
/// through itself only; nothing is written.
///
/// # Errors
///
/// The [`PackageError`] of the first refused rule.
pub fn admit<R: Read + Seek>(
    source: &mut R,
    format: ArchiveFormat,
    retain: Retain,
) -> Result<AdmittedArchive, PackageError> {
    let size = source
        .seek(SeekFrom::End(0))
        .map_err(|_| PackageError::Unreadable)?;
    if size == 0 || size > MAX_ARCHIVE_BYTES {
        return Err(PackageError::ArchiveSize);
    }
    let sha256 = hash(source)?;
    let directory = read_directory(source, size, MAX_MEMBERS)?;

    // Pass 1: names and header limits, before any byte is inflated.
    let mut folded = BTreeSet::new();
    let mut members = Vec::with_capacity(directory.entries.len());
    let mut roots = BTreeSet::new();
    let mut expanded = 0_u64;
    for entry in &directory.entries {
        let (candidate, is_directory) = member_name(entry, &mut folded)?;
        member_limits(entry, is_directory)?;
        let root = candidate.split('/').next().unwrap_or_default().to_owned();
        roots.insert(root);
        if !is_directory {
            expanded = expanded
                .checked_add(entry.uncompressed_size)
                .ok_or(PackageError::ExpandedTooLarge)?;
            if expanded > MAX_EXPANDED_BYTES {
                return Err(PackageError::ExpandedTooLarge);
            }
        }
        members.push((candidate, is_directory));
    }
    check_file_directory_conflicts(&members)?;

    // Pass 2: inflate every file through its bound, cross-checking the
    // inflater's view of each entry against ours.
    let read = read_members(source, &directory.entries, &members, retain)?;

    if roots.len() != 1 {
        return Err(PackageError::Root);
    }
    let root = roots.into_iter().next().ok_or(PackageError::Root)?;
    let root_is_file = members
        .iter()
        .any(|(name, is_directory)| !is_directory && *name == root);
    if !root.ends_with(ROOT_SUFFIX) || root_is_file {
        return Err(PackageError::Root);
    }
    let manifest = read.manifest.ok_or(PackageError::ManifestMissing)?;
    let prefix = format!("{root}/");
    let files = read
        .files
        .into_iter()
        .filter_map(|(name, bytes)| {
            name.strip_prefix(&prefix)
                .map(|relative| (relative.to_owned(), bytes))
        })
        .collect();

    // The bytes inspected must be the bytes hashed.
    let after = source
        .seek(SeekFrom::End(0))
        .map_err(|_| PackageError::Unreadable)?;
    if after != size || hash(source)? != sha256 {
        return Err(PackageError::Changed);
    }
    Ok(AdmittedArchive {
        facts: ArchiveFacts {
            format,
            bytes: size,
            expanded_bytes: expanded,
            members: read.file_count,
            sha256,
        },
        root,
        files,
        manifest,
        linux_overlay: read.linux_overlay,
    })
}

/// Admits the archive and requires the digest the user confirmed
/// (`plugin.package.install`): the installed bytes are the
/// inspected bytes.
///
/// # Errors
///
/// [`PackageError::DigestMismatch`] when the digest differs, otherwise as
/// [`admit`].
pub fn admit_expected<R: Read + Seek>(
    source: &mut R,
    format: ArchiveFormat,
    expected: &Digest,
) -> Result<AdmittedArchive, PackageError> {
    let admitted = admit(source, format, Retain::AllFiles)?;
    if &admitted.facts.sha256 == expected {
        Ok(admitted)
    } else {
        Err(PackageError::DigestMismatch)
    }
}

fn hash<R: Read + Seek>(source: &mut R) -> Result<Digest, PackageError> {
    source
        .seek(SeekFrom::Start(0))
        .map_err(|_| PackageError::Unreadable)?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0_u8; HASH_CHUNK];
    loop {
        let count = source
            .read(&mut buffer)
            .map_err(|_| PackageError::Unreadable)?;
        if count == 0 {
            break;
        }
        digest.update(buffer.get(..count).ok_or(PackageError::Unreadable)?);
    }
    Digest::new(hex::encode(digest.finalize())).map_err(|_| PackageError::Unreadable)
}

/// Checks a member name for safe components, the `SafeRelPath`
/// rule and no case-folded collision. Returns the name and whether it is a
/// directory.
fn member_name(
    entry: &CentralEntry,
    folded: &mut BTreeSet<String>,
) -> Result<(String, bool), PackageError> {
    if entry.unicode_path {
        // A second name the inflater might prefer: ambiguous.
        return Err(PackageError::DuplicateMembers);
    }
    let utf8_declared = entry.flags & FLAG_UTF8 != 0;
    if !utf8_declared && !entry.name.is_ascii() {
        // Without the UTF-8 flag a non-ASCII name is CP437, whose decoded
        // form could disagree with what the user sees: refused.
        return Err(PackageError::UnsafeNames);
    }
    let name = std::str::from_utf8(&entry.name).map_err(|_| PackageError::UnsafeNames)?;
    let is_directory = name.ends_with('/');
    let candidate = if is_directory {
        name.strip_suffix('/').unwrap_or(name)
    } else {
        name
    };
    let components_safe = candidate
        .split('/')
        .all(|part| !matches!(part, "" | "." | "..") && part.len() <= MAX_COMPONENT_BYTES);
    if candidate.is_empty()
        || name.len() > MAX_NAME_BYTES
        || !components_safe
        || SafeRelPath::<MAX_NAME_BYTES>::new(candidate).is_err()
    {
        return Err(PackageError::UnsafeNames);
    }
    if !folded.insert(casefold(candidate)) {
        return Err(PackageError::DuplicateMembers);
    }
    Ok((candidate.to_owned(), is_directory))
}

/// The member header must describe an unencrypted file or directory with
/// a supported method and sizes within the size and compression ratio limits.
fn member_limits(entry: &CentralEntry, is_directory: bool) -> Result<(), PackageError> {
    member_limits_with(entry, is_directory, MAX_MEMBER_BYTES)
}

fn member_limits_with(
    entry: &CentralEntry,
    is_directory: bool,
    maximum: u64,
) -> Result<(), PackageError> {
    let kind = (entry.external_attr >> 16) & MODE_TYPE_MASK;
    let kind_ok = if is_directory {
        kind == 0 || kind == MODE_DIRECTORY
    } else {
        kind == 0 || kind == MODE_REGULAR
    };
    let size = entry.uncompressed_size;
    let compressed = entry.compressed_size;
    let ratio_exceeded = compression_ratio_exceeded(entry);
    if entry.flags & (FLAG_ENCRYPTED | FLAG_STRONG_ENCRYPTION) != 0
        || !matches!(entry.method, METHOD_STORED | METHOD_DEFLATE)
        || !kind_ok
        || size > maximum
        || (size > 0 && compressed == 0)
        || ratio_exceeded
    {
        return Err(PackageError::UnsafeMembers);
    }
    Ok(())
}

fn compression_ratio_exceeded(entry: &CentralEntry) -> bool {
    entry.uncompressed_size > 0
        && entry.compressed_size > 0
        && entry
            .compressed_size
            .checked_mul(MAX_COMPRESSION_RATIO)
            .is_some_and(|limit| entry.uncompressed_size > limit)
}

/// A file may not also be a directory of another member (`a/b` and
/// `a/b/c`): extraction could not represent both.
fn check_file_directory_conflicts(members: &[(String, bool)]) -> Result<(), PackageError> {
    let files: BTreeSet<&str> = members
        .iter()
        .filter(|(_, is_directory)| !is_directory)
        .map(|(name, _)| name.as_str())
        .collect();
    for (name, _) in members {
        let mut prefix = name.as_str();
        while let Some((parent, _)) = prefix.rsplit_once('/') {
            if files.contains(parent) {
                return Err(PackageError::DuplicateMembers);
            }
            prefix = parent;
        }
    }
    Ok(())
}

struct ReadMembers {
    files: Vec<(String, Option<Vec<u8>>)>,
    manifest: Option<Vec<u8>>,
    linux_overlay: Option<Vec<u8>>,
    file_count: u64,
}

fn is_root_member(name: &str, member: &str) -> bool {
    name.strip_suffix(member)
        .and_then(|head| head.strip_suffix('/'))
        .is_some_and(|root| !root.is_empty() && !root.contains('/'))
}

fn read_members<R: Read + Seek>(
    source: &mut R,
    entries: &[CentralEntry],
    members: &[(String, bool)],
    retain: Retain,
) -> Result<ReadMembers, PackageError> {
    source
        .seek(SeekFrom::Start(0))
        .map_err(|_| PackageError::Unreadable)?;
    let mut archive = ZipArchive::with_config(
        Config {
            archive_offset: ArchiveOffset::Known(0),
        },
        &mut *source,
    )
    .map_err(|_| PackageError::InvalidArchive)?;
    if archive.len() != entries.len() {
        return Err(PackageError::InvalidArchive);
    }
    let mut result = ReadMembers {
        files: Vec::new(),
        manifest: None,
        linux_overlay: None,
        file_count: 0,
    };
    for (index, (entry, (name, is_directory))) in entries.iter().zip(members).enumerate() {
        cross_check(&mut archive, index, entry)?;
        if *is_directory {
            continue;
        }
        result.file_count = result
            .file_count
            .checked_add(1)
            .ok_or(PackageError::TooManyMembers)?;
        let root_manifest = is_root_member(name, "manifest.json");
        let root_overlay = is_root_member(name, "manifest.linux.json");
        if (root_manifest || root_overlay) && entry.uncompressed_size > MAX_MANIFEST_BYTES {
            return Err(PackageError::ManifestTooLarge);
        }
        let keep = root_manifest || root_overlay || retain == Retain::AllFiles;
        let bytes = inflate(&mut archive, index, entry.uncompressed_size, keep)?;
        if root_manifest {
            if result.manifest.is_some() {
                return Err(PackageError::MultipleManifests);
            }
            // clone: the manifest is kept for projection and as an archive member.
            result.manifest.clone_from(&bytes);
        } else if root_overlay {
            if result.linux_overlay.is_some() {
                return Err(PackageError::MultipleOverlays);
            }
            // clone: the overlay is kept for projection and as an archive member.
            result.linux_overlay.clone_from(&bytes);
        }
        let kept = if retain == Retain::AllFiles {
            bytes
        } else {
            None
        };
        // clone: the member name is retained in the file inventory.
        result.files.push((name.clone(), kept));
    }
    Ok(result)
}

/// The inflater's entry `index` must be the entry this crate admitted.
fn cross_check<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    index: usize,
    entry: &CentralEntry,
) -> Result<(), PackageError> {
    let file = archive
        .by_index_raw(index)
        .map_err(|_| PackageError::InvalidArchive)?;
    let same = file.name_raw() == entry.name.as_slice()
        && file.header_start() == entry.header_start
        && file.compressed_size() == entry.compressed_size
        && file.size() == entry.uncompressed_size
        && file.crc32() == entry.crc
        && file
            .data_start()
            .is_none_or(|start| start == entry.data_start);
    if same {
        Ok(())
    } else {
        Err(PackageError::InvalidArchive)
    }
}

/// Inflates entry `index`, refusing output past or short of `declared`.
/// Reading to the end lets the inflater verify the CRC.
fn inflate<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    index: usize,
    declared: u64,
    keep: bool,
) -> Result<Option<Vec<u8>>, PackageError> {
    inflate_optional(archive, index, declared, MAX_MEMBER_BYTES, keep)
}

fn inflate_with<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    index: usize,
    declared: u64,
    maximum: u64,
) -> Result<Vec<u8>, PackageError> {
    inflate_optional(archive, index, declared, maximum, true)?.ok_or(PackageError::MemberSize)
}

fn inflate_optional<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    index: usize,
    declared: u64,
    maximum: u64,
    keep: bool,
) -> Result<Option<Vec<u8>>, PackageError> {
    let mut file = archive
        .by_index(index)
        .map_err(|_| PackageError::InvalidArchive)?;
    let capacity = if keep {
        usize::try_from(declared).map_err(|_| PackageError::MemberSize)?
    } else {
        0
    };
    let mut kept = keep.then(|| Vec::with_capacity(capacity));
    let mut buffer = vec![0_u8; READ_CHUNK];
    let mut total = 0_u64;
    loop {
        let count = file.read(&mut buffer).map_err(|error| {
            // zip 9 bounds inflation at the declared size before returning
            // bytes to us. Report a size mismatch. All other decoder and CRC
            // failures indicate an invalid archive.
            if error.kind() == std::io::ErrorKind::InvalidData
                && error.to_string() == ZIP_DECLARED_SIZE_ERROR
            {
                PackageError::MemberSize
            } else {
                PackageError::InvalidArchive
            }
        })?;
        if count == 0 {
            break;
        }
        total = total
            .checked_add(u64::try_from(count).map_err(|_| PackageError::MemberSize)?)
            .ok_or(PackageError::MemberSize)?;
        if total > declared || total > maximum {
            return Err(PackageError::MemberSize);
        }
        if let Some(kept) = kept.as_mut() {
            kept.extend_from_slice(buffer.get(..count).ok_or(PackageError::MemberSize)?);
        }
    }
    if total != declared {
        return Err(PackageError::MemberSize);
    }
    Ok(kept)
}

// Staging admission uses the same structural ZIP checks
// and inflater, with the installed-package ceilings.

pub(super) const PACKAGE_ARCHIVE_BYTES: u64 = 1024 * 1024 * 1024;
pub(super) const PACKAGE_EXPANDED_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub(super) const PACKAGE_MEMBERS: u64 = 100_000;
const PACKAGE_MEMBER_BYTES: u64 = 256 * 1024 * 1024;
const PACKAGE_RATIO: u64 = 2048;
const PACKAGE_DIRECTORY_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MemberKind {
    Directory,
    File,
    Symlink,
    LinkWithoutData,
    Special,
}

pub(super) struct PackageMember {
    pub(super) index: usize,
    pub(super) kind: MemberKind,
    pub(super) size: u64,
    pub(super) permissions: u32,
    pub(super) unix_link: Option<Vec<u8>>,
}

pub(super) type Members = BTreeMap<String, PackageMember>;

pub(super) type PackageReader = Take<BufReader<File>>;

pub(super) struct PackageZip {
    pub(super) zip: ZipArchive<PackageReader>,
    pub(super) members: Members,
    pub(super) expanded: u64,
    pub(super) member_count: u64,
}

impl PackageZip {
    pub(super) fn open(
        source: File,
        size: u64,
        remaining_members: u64,
        remaining_bytes: u64,
    ) -> Result<Self, UnpackError> {
        if size > PACKAGE_ARCHIVE_BYTES {
            return Err(UnpackError::ArchiveSize);
        }
        // Cap both parsers at the descriptor's measured length even if the
        // source grows in place while it is being inspected.
        let mut source = BufReader::new(source).take(size);
        let mut directory = read_directory_with_limits(
            &mut source,
            size,
            remaining_members,
            Some(PACKAGE_DIRECTORY_BYTES),
        )
        .map_err(|error| match error {
            PackageError::TooManyMembers => UnpackError::MemberCount,
            PackageError::ExpandedTooLarge => UnpackError::DirectorySize,
            _ => UnpackError::InvalidZip,
        })?;
        let mut zip = ZipArchive::with_config(
            Config {
                archive_offset: ArchiveOffset::Known(0),
            },
            source,
        )
        .map_err(|_| UnpackError::InvalidZip)?;
        if zip.has_duplicate_names() {
            return Err(UnpackError::DuplicatePath);
        }
        if zip.len() != directory.entries.len() {
            return Err(UnpackError::InvalidZip);
        }

        let mut members = BTreeMap::new();
        let mut expanded = 0_u64;
        for (index, entry) in directory.entries.iter_mut().enumerate() {
            cross_check(&mut zip, index, entry).map_err(|_| UnpackError::InvalidZip)?;
            let name = zip
                .name_for_index(index)
                .ok_or(UnpackError::InvalidZip)?
                .map_err(|_| UnpackError::UnsafePath)?;
            let path = normalise_package_path(&name).ok_or(UnpackError::UnsafePath)?;
            if entry.unicode_path || members.contains_key(&path) {
                return Err(UnpackError::DuplicatePath);
            }
            let member = package_member(index, entry, name.ends_with(['/', '\\']))?;
            expanded = expanded.saturating_add(member.size);
            if expanded > remaining_bytes {
                return Err(UnpackError::ExpandedSize);
            }
            members.insert(path, member);
        }
        let member_count = count_package_paths(&members, remaining_members)?;
        Ok(Self {
            zip,
            members,
            expanded,
            member_count,
        })
    }
}

pub(super) fn relative_path_text(path: &str) -> bool {
    !path.starts_with(['/', '\\'])
        && path.len() <= MAX_NAME_BYTES
        && !path.chars().any(char::is_control)
}

pub(super) fn has_drive_prefix(component: &str) -> bool {
    component
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphabetic)
        && component.as_bytes().get(1) == Some(&b':')
}

/// Normalise a path within an installed package.
#[must_use]
pub fn normalise_package_path(path: &str) -> Option<String> {
    if !relative_path_text(path) {
        return None;
    }
    let mut normal = String::with_capacity(path.len());
    for part in path.split(['/', '\\']) {
        if part == ".." || part.len() > MAX_COMPONENT_BYTES {
            return None;
        }
        if matches!(part, "" | ".") {
            continue;
        }
        if normal.is_empty() {
            if has_drive_prefix(part) {
                return None;
            }
        } else {
            normal.push('/');
        }
        normal.push_str(part);
    }
    (!normal.is_empty()).then_some(normal)
}

fn package_member(
    index: usize,
    entry: &mut CentralEntry,
    trailing_separator: bool,
) -> Result<PackageMember, UnpackError> {
    let size = entry.uncompressed_size;
    if size > PACKAGE_MEMBER_BYTES {
        return Err(UnpackError::MemberSize);
    }
    if !matches!(entry.method, METHOD_STORED | METHOD_DEFLATE)
        || entry.flags & (FLAG_ENCRYPTED | FLAG_STRONG_ENCRYPTION) != 0
    {
        return Err(UnpackError::InvalidZip);
    }
    if size > entry.compressed_size.saturating_mul(PACKAGE_RATIO) {
        return Err(UnpackError::CompressionRatio);
    }

    let unix = matches!(entry.made_by >> 8, 3 | 19);
    let mode = if unix { entry.external_attr >> 16 } else { 0 };
    let kind = match mode & MODE_TYPE_MASK {
        MODE_DIRECTORY => MemberKind::Directory,
        0 | MODE_REGULAR if trailing_separator || (!unix && entry.external_attr & 0x10 != 0) => {
            MemberKind::Directory
        }
        0 | MODE_REGULAR if entry.unix_link.is_some() && size == 0 => MemberKind::LinkWithoutData,
        0o120_000 => MemberKind::Symlink,
        0 | MODE_REGULAR => MemberKind::File,
        _ => MemberKind::Special,
    };
    if (kind == MemberKind::Directory && size != 0)
        || (entry.method == METHOD_STORED && size != entry.compressed_size)
    {
        return Err(UnpackError::InvalidZip);
    }
    Ok(PackageMember {
        index,
        kind,
        size,
        permissions: if mode == 0 { 0o644 } else { mode & 0o777 },
        unix_link: if kind == MemberKind::Symlink && size == 0 {
            entry.unix_link.take()
        } else {
            None
        },
    })
}

fn count_package_paths(members: &Members, maximum: u64) -> Result<u64, UnpackError> {
    let mut implicit_dirs = BTreeSet::new();
    let mut count = u64::try_from(members.len()).map_err(|_| UnpackError::MemberCount)?;
    for name in members.keys() {
        let mut path = name.as_str();
        while let Some((parent, _)) = path.rsplit_once('/') {
            if let Some(member) = members.get(parent) {
                if member.kind != MemberKind::Directory {
                    return Err(UnpackError::DuplicatePath);
                }
            } else if !implicit_dirs.insert(parent) {
                // This directory and its ancestors were already checked.
                break;
            } else {
                count = count.saturating_add(1);
                if count > maximum {
                    return Err(UnpackError::MemberCount);
                }
            }
            path = parent;
        }
    }
    Ok(count)
}

pub(super) fn package_reader<'a>(
    zip: &'a mut ZipArchive<PackageReader>,
    member: &PackageMember,
) -> Result<ZipFile<'a, PackageReader>, UnpackError> {
    zip.by_index(member.index)
        .map_err(|_| UnpackError::InvalidZip)
}

pub(super) fn copy_package_member(
    mut reader: impl Read,
    mut writer: impl Write,
    expected: u64,
) -> Result<(), UnpackError> {
    // Read one extra byte to distinguish a correctly sized member from an
    // incomplete stream, and reach EOF so zip verifies the CRC.
    let mut bounded = reader.by_ref().take(expected.saturating_add(1));
    let actual = io::copy(&mut bounded, &mut writer).map_err(|error| match error.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => UnpackError::FreeSpace,
        io::ErrorKind::PermissionDenied => UnpackError::Staging,
        _ => UnpackError::InvalidZip,
    })?;
    if actual != expected {
        return Err(UnpackError::InvalidZip);
    }
    Ok(())
}
