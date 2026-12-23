//! Icon-pack archive admission and validation.

use super::{
    BTreeSet, Cursor, DeckError, ExternalText, FileCheck, FlatArchive, FlatError, FlatLimits, Id,
    MAX_ARCHIVE_BYTES, MAX_FILE_BYTES, MAX_ICON_PATH_BYTES, MAX_ICON_PATH_PARTS,
    MAX_PACK_EXPANDED_BYTES, MAX_PACK_ICONS, MAX_PACK_ID_CHARS, MAX_PACK_JSON_BYTES,
    MAX_PACK_MEMBERS, PackageId, RESERVED_PACK_IDS, Value, admit_flat, parse_member,
};
use std::fmt::Write as _;

pub(crate) fn admit_icon_pack(bytes: &[u8]) -> Result<FlatArchive, DeckError> {
    let limits = FlatLimits {
        archive_bytes: MAX_ARCHIVE_BYTES,
        expanded_bytes: MAX_PACK_EXPANDED_BYTES,
        members: MAX_PACK_MEMBERS,
        member_bytes: u64::try_from(MAX_FILE_BYTES).unwrap_or(u64::MAX),
    };
    admit_flat(&mut Cursor::new(bytes), limits, |name| {
        if name.ends_with("/manifest.json") || name.ends_with("/icons.json") {
            MAX_PACK_JSON_BYTES
        } else {
            u64::try_from(MAX_FILE_BYTES).unwrap_or(u64::MAX)
        }
    })
    .map_err(flat_error)
}

pub(super) fn flat_error(error: FlatError) -> DeckError {
    DeckError::FileContent(match error {
        FlatError::Size
        | FlatError::CompressionRatio
        | FlatError::Limits
        | FlatError::MemberSize => FileCheck::ArchiveLimits,
        FlatError::Names | FlatError::Member => FileCheck::ArchiveMembers,
        _ => FileCheck::Archive,
    })
}

#[derive(Debug)]
pub(super) struct PackHeader {
    pub(super) id: PackageId,
    pub(super) name: ExternalText<128>,
    pub(super) author: ExternalText<128>,
    pub(super) version: ExternalText<32>,
}

#[derive(Debug)]
pub(super) struct IconSource {
    pub(super) member: String,
    pub(super) name: ExternalText<256>,
    pub(super) tags: Vec<ExternalText<64>>,
}

#[derive(Debug)]
pub(super) struct ParsedPack {
    pub(super) header: PackHeader,
    pub(super) icons: Vec<IconSource>,
}

pub(super) fn parse_icon_pack(archive: &FlatArchive) -> Result<ParsedPack, DeckError> {
    let roots = archive
        .files
        .keys()
        .chain(archive.directories.iter())
        .filter_map(|name| name.split('/').next())
        .collect::<BTreeSet<_>>();
    let root = if roots.len() == 1 {
        roots.into_iter().next()
    } else {
        None
    }
    .and_then(|root| root.strip_suffix(".sdIconPack"))
    .ok_or(DeckError::FileContent(FileCheck::IconPackId))?;
    if !valid_reverse_dns(root) || reserved_pack(root) {
        return Err(DeckError::FileContent(FileCheck::IconPackId));
    }
    let id = PackageId::new(root).map_err(|_| DeckError::FileContent(FileCheck::IconPackId))?;
    let prefix = format!("{root}.sdIconPack");
    let manifest = json_member(archive, &format!("{prefix}/manifest.json"))?;
    let rows = json_member(archive, &format!("{prefix}/icons.json"))?;
    let object = manifest
        .as_object()
        .ok_or(DeckError::FileContent(FileCheck::IconPackMetadata))?;
    let header = PackHeader {
        id,
        name: pack_text::<128>(object.get("Name"))?,
        author: pack_text::<128>(object.get("Author"))?,
        version: pack_text::<32>(object.get("Version"))?,
    };
    let rows = rows
        .as_array()
        .filter(|rows| (1..=MAX_PACK_ICONS).contains(&rows.len()))
        .ok_or(DeckError::FileContent(FileCheck::IconPackCount))?;
    let mut paths = BTreeSet::new();
    let mut icons = Vec::with_capacity(rows.len());
    for row in rows {
        let row = row
            .as_object()
            .ok_or(DeckError::FileContent(FileCheck::IconPackMetadata))?;
        let path = row
            .get("path")
            .and_then(Value::as_str)
            .filter(|path| valid_icon_path(path))
            .ok_or(DeckError::FileContent(FileCheck::IconPackMetadata))?;
        if !paths.insert(path.to_owned()) {
            return Err(DeckError::FileContent(FileCheck::IconPackMetadata));
        }
        let member = format!("{prefix}/icons/{path}");
        if !archive.files.contains_key(&member) {
            return Err(DeckError::FileContent(FileCheck::IconPackImage));
        }
        let name = pack_text::<256>(row.get("name"))?;
        let tags = row
            .get("tags")
            .and_then(Value::as_array)
            .filter(|tags| tags.len() <= 32)
            .ok_or(DeckError::FileContent(FileCheck::IconPackMetadata))?
            .iter()
            .map(|tag| pack_text::<64>(Some(tag)))
            .collect::<Result<Vec<_>, _>>()?;
        icons.push(IconSource { member, name, tags });
    }
    Ok(ParsedPack { header, icons })
}

fn json_member(archive: &FlatArchive, name: &str) -> Result<Value, DeckError> {
    let bytes = archive
        .files
        .get(name)
        .ok_or(DeckError::FileContent(FileCheck::IconPackMetadata))?;
    parse_member(
        bytes,
        usize::try_from(MAX_PACK_JSON_BYTES).unwrap_or(usize::MAX),
    )
    .map_err(|_| DeckError::FileContent(FileCheck::IconPackMetadata))
}

fn pack_text<const MAX: usize>(value: Option<&Value>) -> Result<ExternalText<MAX>, DeckError> {
    let raw = value
        .and_then(Value::as_str)
        .filter(|value| value.chars().nth(MAX).is_none())
        .ok_or(DeckError::FileContent(FileCheck::IconPackMetadata))?;
    let value = raw.trim();
    if value.is_empty() {
        return Err(DeckError::FileContent(FileCheck::IconPackMetadata));
    }
    ExternalText::new(value).ok_or(DeckError::FileContent(FileCheck::IconPackMetadata))
}

fn valid_reverse_dns(value: &str) -> bool {
    value.chars().count() <= MAX_PACK_ID_CHARS
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'-')
        })
        && value.split(['.', '-']).all(|component| {
            !component.is_empty()
                && component
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
        && value.bytes().any(|byte| matches!(byte, b'.' | b'-'))
}

pub(super) fn reserved_pack(value: &str) -> bool {
    RESERVED_PACK_IDS.contains(&value)
}

fn valid_icon_path(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_ICON_PATH_BYTES
        && !value.contains('\\')
        && !value.starts_with('/')
        && !value.ends_with('/')
        && value.split('/').count() <= MAX_ICON_PATH_PARTS
        && value
            .split('/')
            .all(|component| !matches!(component, "" | "." | ".."))
}

pub(super) fn random_id() -> Result<Id, DeckError> {
    let mut raw = [0_u8; 16];
    let mut rest = &mut raw[..];
    while !rest.is_empty() {
        match rustix::rand::getrandom(&mut *rest, rustix::rand::GetRandomFlags::empty()) {
            Ok(0) => return Err(DeckError::Internal("OS randomness unavailable")),
            Ok(count) => {
                rest = rest
                    .get_mut(count..)
                    .ok_or(DeckError::Internal("OS randomness unavailable"))?;
            }
            Err(rustix::io::Errno::INTR) => {}
            Err(_) => return Err(DeckError::Internal("OS randomness unavailable")),
        }
    }
    let mut text = String::with_capacity(32);
    for byte in raw {
        write!(&mut text, "{byte:02x}").map_err(|_| DeckError::Internal("id formatting failed"))?;
    }
    Id::new(text).map_err(|_| DeckError::Internal("generated id is invalid"))
}
