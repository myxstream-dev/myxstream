//! Strict ZIP structure reader: the end-of-central-directory record (with an
//! optional, consistent ZIP64 record), every central-directory entry and its
//! local header, read through bounded positioned reads.
//!
//! This is the admission boundary's own parse. It decides which
//! archives are well-formed before any byte is inflated; the `zip` crate is
//! used afterwards only to inflate, and its view of the archive is
//! cross-checked against this one (`archive.rs`), so a parser differential
//! cannot let an entry through that this reader never saw.

use std::io::{Read, Seek, SeekFrom};

use super::archive::PackageError;

const EOCD_SIGNATURE: u32 = 0x0605_4B50;
const ZIP64_EOCD_SIGNATURE: u32 = 0x0606_4B50;
const ZIP64_LOCATOR_SIGNATURE: u32 = 0x0706_4B50;
const CENTRAL_SIGNATURE: u32 = 0x0201_4B50;
const LOCAL_SIGNATURE: u32 = 0x0403_4B50;

const EOCD_LEN: u64 = 22;
const ZIP64_LOCATOR_LEN: u64 = 20;
/// A ZIP64 end record without extensible data.
const ZIP64_EOCD_LEN: u64 = 56;
const CENTRAL_LEN: usize = 46;
const LOCAL_LEN: u64 = 30;
const MAX_COMMENT: u64 = 65_535;

/// The Info-ZIP Unicode Path extra field: a second name for the entry.
const UNICODE_PATH_EXTRA: u16 = 0x7075;
const ZIP64_EXTRA: u16 = 0x0001;
// PKWARE Unix stores a link target after atime, mtime, UID and GID.
const UNIX_EXTRA: u16 = 0x000d;
const UNIX_LINK_OFFSET: usize = 12;

const SATURATED_16: u16 = u16::MAX;
/// Flags whose local and central values must agree: encrypted (bit 0),
/// data descriptor (bit 3) and strong encryption (bit 6).
const SIGNIFICANT_FLAGS: u16 = 0b0100_1001;
const SATURATED_32: u32 = u32::MAX;

/// One central-directory entry, as validated against its local header.
#[derive(Clone, Debug)]
pub(crate) struct CentralEntry {
    /// Raw name bytes (central and local agree).
    pub name: Vec<u8>,
    /// General-purpose flags.
    pub flags: u16,
    /// Compression method.
    pub method: u16,
    /// Declared CRC-32.
    pub crc: u32,
    /// Declared compressed size.
    pub compressed_size: u64,
    /// Declared uncompressed size.
    pub uncompressed_size: u64,
    /// ZIP creator's operating system and version.
    pub made_by: u16,
    /// PKWARE Unix extra-field link target, when present.
    pub unix_link: Option<Vec<u8>>,
    /// External attributes.
    pub external_attr: u32,
    /// Offset of the local header.
    pub header_start: u64,
    /// Offset of the first data byte.
    pub data_start: u64,
    /// Whether the entry carried an Info-ZIP Unicode Path extra field.
    pub unicode_path: bool,
}

impl CentralEntry {
    /// One past the last data byte (a data descriptor may follow).
    pub(crate) fn data_end(&self) -> Option<u64> {
        self.data_start.checked_add(self.compressed_size)
    }
}

/// The validated directory of an archive.
#[derive(Debug)]
pub(crate) struct Directory {
    pub entries: Vec<CentralEntry>,
}

/// Little-endian field reader over a byte slice; every read is checked.
struct Fields<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Fields<'a> {
    const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(count)?;
        let slice = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(slice)
    }

    fn u16(&mut self) -> Option<u16> {
        let bytes = self.take(2)?;
        Some(u16::from_le_bytes(bytes.try_into().ok()?))
    }

    fn u32(&mut self) -> Option<u32> {
        let bytes = self.take(4)?;
        Some(u32::from_le_bytes(bytes.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        let bytes = self.take(8)?;
        Some(u64::from_le_bytes(bytes.try_into().ok()?))
    }

    fn is_empty(&self) -> bool {
        self.at >= self.bytes.len()
    }
}

fn invalid() -> PackageError {
    PackageError::InvalidArchive
}

/// Reads exactly `length` bytes at `offset`.
fn read_at<R: Read + Seek>(
    source: &mut R,
    offset: u64,
    length: u64,
) -> Result<Vec<u8>, PackageError> {
    let length = usize::try_from(length).map_err(|_| invalid())?;
    source
        .seek(SeekFrom::Start(offset))
        .map_err(|_| PackageError::Unreadable)?;
    let mut buffer = vec![0_u8; length];
    source.read_exact(&mut buffer).map_err(|_| invalid())?;
    Ok(buffer)
}

fn contains_signature(bytes: &[u8], signature: u32) -> bool {
    let needle = signature.to_le_bytes();
    bytes.windows(4).any(|window| window == needle)
}

struct EndRecord {
    entries: u64,
    central_size: u64,
    central_offset: u64,
    /// Where the central directory must end: the EOCD or the ZIP64 record.
    central_end: u64,
}

/// Locates and validates the end records of an archive of `size` bytes.
fn end_record<R: Read + Seek>(source: &mut R, size: u64) -> Result<EndRecord, PackageError> {
    if size < EOCD_LEN {
        return Err(invalid());
    }
    let window = size.min(EOCD_LEN.saturating_add(MAX_COMMENT));
    let tail_start = size.saturating_sub(window);
    let tail = read_at(source, tail_start, window)?;
    // The EOCD must end exactly at the end of the file, its comment length
    // accounting for every byte after it. Exactly one position may do so.
    let mut found = None;
    for (index, window_bytes) in tail.windows(4).enumerate() {
        if window_bytes != EOCD_SIGNATURE.to_le_bytes() {
            continue;
        }
        let mut fields = Fields::new(tail.get(index..).ok_or_else(invalid)?);
        let record = fields.take(22);
        let Some(record) = record else { continue };
        let comment = u16::from_le_bytes([
            *record.get(20).ok_or_else(invalid)?,
            *record.get(21).ok_or_else(invalid)?,
        ]);
        let end = index
            .checked_add(22)
            .and_then(|end| end.checked_add(usize::from(comment)));
        if end == Some(tail.len()) {
            if found.is_some() {
                return Err(invalid());
            }
            found = Some(index);
        }
    }
    let index = found.ok_or_else(invalid)?;
    let mut fields = Fields::new(tail.get(index..).ok_or_else(invalid)?);
    let _signature = fields.u32().ok_or_else(invalid)?;
    let disk = fields.u16().ok_or_else(invalid)?;
    let central_disk = fields.u16().ok_or_else(invalid)?;
    let disk_entries = fields.u16().ok_or_else(invalid)?;
    let total_entries = fields.u16().ok_or_else(invalid)?;
    let central_size = fields.u32().ok_or_else(invalid)?;
    let central_offset = fields.u32().ok_or_else(invalid)?;
    let comment_len = fields.u16().ok_or_else(invalid)?;
    let comment = fields.take(usize::from(comment_len)).ok_or_else(invalid)?;
    if disk != 0 || central_disk != 0 || disk_entries != total_entries {
        return Err(invalid());
    }
    // A comment that carries another end record is ambiguous.
    if [
        EOCD_SIGNATURE,
        ZIP64_EOCD_SIGNATURE,
        ZIP64_LOCATOR_SIGNATURE,
    ]
    .iter()
    .any(|&signature| contains_signature(comment, signature))
    {
        return Err(invalid());
    }
    let eocd_offset = tail_start
        .checked_add(u64::try_from(index).map_err(|_| invalid())?)
        .ok_or_else(invalid)?;

    let locator = eocd_offset
        .checked_sub(ZIP64_LOCATOR_LEN)
        .map(|offset| read_at(source, offset, ZIP64_LOCATOR_LEN).map(|bytes| (offset, bytes)))
        .transpose()?
        .filter(|(_, bytes)| bytes.get(..4) == Some(&ZIP64_LOCATOR_SIGNATURE.to_le_bytes()[..]));
    let saturated = total_entries == SATURATED_16
        || central_size == SATURATED_32
        || central_offset == SATURATED_32;
    let Some((locator_offset, locator)) = locator else {
        if saturated {
            return Err(invalid());
        }
        return Ok(EndRecord {
            entries: u64::from(total_entries),
            central_size: u64::from(central_size),
            central_offset: u64::from(central_offset),
            central_end: eocd_offset,
        });
    };
    zip64_end_record(
        source,
        locator_offset,
        &locator,
        &Classic {
            entries: total_entries,
            central_size,
            central_offset,
        },
    )
}

/// The classic EOCD fields a ZIP64 record must agree with.
struct Classic {
    entries: u16,
    central_size: u32,
    central_offset: u32,
}

/// The ZIP64 locator names a record that immediately precedes it, and every
/// classic field that is not saturated must agree with that record.
fn zip64_end_record<R: Read + Seek>(
    source: &mut R,
    locator_offset: u64,
    locator: &[u8],
    classic: &Classic,
) -> Result<EndRecord, PackageError> {
    let &Classic {
        entries: total_entries,
        central_size,
        central_offset,
    } = classic;
    let mut fields = Fields::new(locator);
    let _signature = fields.u32().ok_or_else(invalid)?;
    let record_disk = fields.u32().ok_or_else(invalid)?;
    let record_offset = fields.u64().ok_or_else(invalid)?;
    let disks = fields.u32().ok_or_else(invalid)?;
    if record_disk != 0
        || disks != 1
        || record_offset.checked_add(ZIP64_EOCD_LEN) != Some(locator_offset)
    {
        return Err(invalid());
    }
    let record = read_at(source, record_offset, ZIP64_EOCD_LEN)?;
    let mut fields = Fields::new(&record);
    let signature = fields.u32().ok_or_else(invalid)?;
    let record_size = fields.u64().ok_or_else(invalid)?;
    let _made_by = fields.u16().ok_or_else(invalid)?;
    let _needed = fields.u16().ok_or_else(invalid)?;
    let disk64 = fields.u32().ok_or_else(invalid)?;
    let central_disk64 = fields.u32().ok_or_else(invalid)?;
    let disk_entries64 = fields.u64().ok_or_else(invalid)?;
    let total_entries64 = fields.u64().ok_or_else(invalid)?;
    let central_size64 = fields.u64().ok_or_else(invalid)?;
    let central_offset64 = fields.u64().ok_or_else(invalid)?;
    let agrees = |classic: u64, saturated: bool, wide: u64| saturated || classic == wide;
    if signature != ZIP64_EOCD_SIGNATURE
        || record_size != ZIP64_EOCD_LEN.saturating_sub(12)
        || disk64 != 0
        || central_disk64 != 0
        || disk_entries64 != total_entries64
        || !agrees(
            u64::from(total_entries),
            total_entries == SATURATED_16,
            total_entries64,
        )
        || !agrees(
            u64::from(central_size),
            central_size == SATURATED_32,
            central_size64,
        )
        || !agrees(
            u64::from(central_offset),
            central_offset == SATURATED_32,
            central_offset64,
        )
    {
        return Err(invalid());
    }
    Ok(EndRecord {
        entries: total_entries64,
        central_size: central_size64,
        central_offset: central_offset64,
        central_end: record_offset,
    })
}

/// Reads and validates the whole directory of an archive of `size` bytes:
/// the end records, every central entry, and every local header.
///
/// `max_members` bounds the entry count before the central directory is
/// read ([`PackageError::TooManyMembers`]).
pub(crate) fn read_directory<R: Read + Seek>(
    source: &mut R,
    size: u64,
    max_members: u64,
) -> Result<Directory, PackageError> {
    read_directory_with_limits(source, size, max_members, None)
}

pub(crate) fn read_directory_with_limits<R: Read + Seek>(
    source: &mut R,
    size: u64,
    max_members: u64,
    max_directory_bytes: Option<u64>,
) -> Result<Directory, PackageError> {
    let end = end_record(source, size)?;
    if end.entries > max_members || (end.entries == 0 && max_directory_bytes.is_none()) {
        return Err(PackageError::TooManyMembers);
    }
    if max_directory_bytes.is_some_and(|maximum| end.central_size > maximum) {
        return Err(PackageError::ExpandedTooLarge);
    }
    // No prepended data, no gap: the directory ends exactly at its end
    // record.
    if end.central_offset.checked_add(end.central_size) != Some(end.central_end) {
        return Err(invalid());
    }
    let central = read_at(source, end.central_offset, end.central_size)?;
    let mut fields = Fields::new(&central);
    let count = usize::try_from(end.entries).map_err(|_| invalid())?;
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        entries.push(central_entry(&mut fields)?);
    }
    if !fields.is_empty() {
        return Err(invalid());
    }
    for entry in &mut entries {
        check_local(
            source,
            entry,
            end.central_offset,
            max_directory_bytes.is_some(),
        )?;
    }
    check_layout(&entries, end.central_offset)?;
    Ok(Directory { entries })
}

fn central_entry(fields: &mut Fields<'_>) -> Result<CentralEntry, PackageError> {
    let header = fields.take(CENTRAL_LEN).ok_or_else(invalid)?;
    let mut header = Fields::new(header);
    let signature = header.u32().ok_or_else(invalid)?;
    let made_by = header.u16().ok_or_else(invalid)?;
    let _needed = header.u16().ok_or_else(invalid)?;
    let flags = header.u16().ok_or_else(invalid)?;
    let method = header.u16().ok_or_else(invalid)?;
    let _time = header.u16().ok_or_else(invalid)?;
    let _date = header.u16().ok_or_else(invalid)?;
    let crc = header.u32().ok_or_else(invalid)?;
    let compressed = header.u32().ok_or_else(invalid)?;
    let uncompressed = header.u32().ok_or_else(invalid)?;
    let name_len = header.u16().ok_or_else(invalid)?;
    let extra_len = header.u16().ok_or_else(invalid)?;
    let comment_len = header.u16().ok_or_else(invalid)?;
    let disk = header.u16().ok_or_else(invalid)?;
    let _internal = header.u16().ok_or_else(invalid)?;
    let external_attr = header.u32().ok_or_else(invalid)?;
    let offset = header.u32().ok_or_else(invalid)?;
    if signature != CENTRAL_SIGNATURE || (disk != 0 && disk != SATURATED_16) {
        return Err(invalid());
    }
    let name = fields
        .take(usize::from(name_len))
        .ok_or_else(invalid)?
        .to_vec();
    let extra = fields.take(usize::from(extra_len)).ok_or_else(invalid)?;
    fields.take(usize::from(comment_len)).ok_or_else(invalid)?;

    let mut uncompressed_size = u64::from(uncompressed);
    let mut compressed_size = u64::from(compressed);
    let mut header_start = u64::from(offset);
    let mut unicode_path = false;
    let mut unix_link = None;
    let mut zip64_seen = false;
    let mut extras = Fields::new(extra);
    while !extras.is_empty() {
        let id = extras.u16().ok_or_else(invalid)?;
        let length = extras.u16().ok_or_else(invalid)?;
        let data = extras.take(usize::from(length)).ok_or_else(invalid)?;
        match id {
            UNICODE_PATH_EXTRA => unicode_path = true,
            UNIX_EXTRA if data.len() > UNIX_LINK_OFFSET => {
                unix_link = bounded_unix_target(data);
            }
            ZIP64_EXTRA => {
                if zip64_seen {
                    return Err(invalid());
                }
                zip64_seen = true;
                // Values appear only for saturated fields, in this order.
                let mut wide = Fields::new(data);
                if uncompressed == SATURATED_32 {
                    uncompressed_size = wide.u64().ok_or_else(invalid)?;
                }
                if compressed == SATURATED_32 {
                    compressed_size = wide.u64().ok_or_else(invalid)?;
                }
                if offset == SATURATED_32 {
                    header_start = wide.u64().ok_or_else(invalid)?;
                }
                if disk == SATURATED_16 && wide.u32().ok_or_else(invalid)? != 0 {
                    return Err(invalid());
                }
                if !wide.is_empty() {
                    return Err(invalid());
                }
            }
            _ => {}
        }
    }
    // A saturated field without its ZIP64 value is unresolved.
    if !zip64_seen
        && (uncompressed == SATURATED_32
            || compressed == SATURATED_32
            || offset == SATURATED_32
            || disk == SATURATED_16)
    {
        return Err(invalid());
    }
    Ok(CentralEntry {
        name,
        flags,
        method,
        crc,
        compressed_size,
        uncompressed_size,
        made_by,
        unix_link,
        external_attr,
        header_start,
        data_start: 0,
        unicode_path,
    })
}

/// The local header must agree with its central entry: signature, flags'
/// encryption and descriptor bits, method, name bytes, and (without a data
/// descriptor) CRC and sizes. Records where the data starts.
fn check_local<R: Read + Seek>(
    source: &mut R,
    entry: &mut CentralEntry,
    central_start: u64,
    read_link_metadata: bool,
) -> Result<(), PackageError> {
    let header_end = entry
        .header_start
        .checked_add(LOCAL_LEN)
        .ok_or_else(invalid)?;
    if header_end > central_start {
        return Err(invalid());
    }
    let header = read_at(source, entry.header_start, LOCAL_LEN)?;
    let mut fields = Fields::new(&header);
    let signature = fields.u32().ok_or_else(invalid)?;
    let _needed = fields.u16().ok_or_else(invalid)?;
    let flags = fields.u16().ok_or_else(invalid)?;
    let method = fields.u16().ok_or_else(invalid)?;
    let _time = fields.u16().ok_or_else(invalid)?;
    let _date = fields.u16().ok_or_else(invalid)?;
    let crc = fields.u32().ok_or_else(invalid)?;
    let compressed = fields.u32().ok_or_else(invalid)?;
    let uncompressed = fields.u32().ok_or_else(invalid)?;
    let name_len = fields.u16().ok_or_else(invalid)?;
    let extra_len = fields.u16().ok_or_else(invalid)?;
    if signature != LOCAL_SIGNATURE
        || method != entry.method
        || flags & SIGNIFICANT_FLAGS != entry.flags & SIGNIFICANT_FLAGS
        || usize::from(name_len) != entry.name.len()
    {
        return Err(invalid());
    }
    let variable = u64::from(name_len)
        .checked_add(u64::from(extra_len))
        .ok_or_else(invalid)?;
    let data_start = header_end.checked_add(variable).ok_or_else(invalid)?;
    if data_start > central_start {
        return Err(invalid());
    }
    let local_name = read_at(source, header_end, u64::from(name_len))?;
    if local_name != entry.name {
        return Err(invalid());
    }
    if read_link_metadata && extra_len > 0 && entry.unix_link.is_none() {
        let extra_start = header_end
            .checked_add(u64::from(name_len))
            .ok_or_else(invalid)?;
        let extra = read_at(source, extra_start, u64::from(extra_len))?;
        entry.unix_link = local_unix_link(&extra);
    }
    let descriptor = flags & 0b1000 != 0;
    if !descriptor {
        let sizes_agree = (compressed == SATURATED_32
            || u64::from(compressed) == entry.compressed_size)
            && (uncompressed == SATURATED_32 || u64::from(uncompressed) == entry.uncompressed_size);
        if crc != entry.crc || !sizes_agree {
            return Err(invalid());
        }
    }
    entry.data_start = data_start;
    let data_end = entry.data_end().ok_or_else(invalid)?;
    if data_end > central_start {
        return Err(invalid());
    }
    Ok(())
}

fn bounded_unix_target(data: &[u8]) -> Option<Vec<u8>> {
    let target = data.get(UNIX_LINK_OFFSET..)?;
    // A single invalid byte records an overlong target without retaining it.
    if target.len() > super::archive::MAX_NAME_BYTES {
        return Some(vec![0]);
    }
    Some(target.to_vec())
}

// The target generally appears only in the local Unix extra field.
fn local_unix_link(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut fields = Fields::new(bytes);
    while !fields.is_empty() {
        let id = fields.u16()?;
        let size = fields.u16()?;
        let data = fields.take(usize::from(size))?;
        if id == UNIX_EXTRA && data.len() > UNIX_LINK_OFFSET {
            return bounded_unix_target(data);
        }
    }
    None
}

/// Entries tile the area before the central directory without overlap,
/// starting at offset 0 (no prepended data).
fn check_layout(entries: &[CentralEntry], central_start: u64) -> Result<(), PackageError> {
    let mut spans: Vec<(u64, u64)> = entries
        .iter()
        .map(|entry| entry.data_end().map(|end| (entry.header_start, end)))
        .collect::<Option<_>>()
        .ok_or_else(invalid)?;
    spans.sort_unstable();
    if spans.first().map_or(central_start, |span| span.0) != 0 {
        return Err(invalid());
    }
    let mut previous_end = 0_u64;
    for (index, (start, end)) in spans.iter().enumerate() {
        if index > 0 && *start < previous_end {
            return Err(invalid());
        }
        previous_end = *end;
    }
    if previous_end > central_start {
        return Err(invalid());
    }
    Ok(())
}
