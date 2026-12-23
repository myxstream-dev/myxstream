//! `K/index.json`, the render cache index.
//!
//! A failed load is a cache miss: the caller leaves the broken index on
//! disk unarmed and never replaces it. Payloads live at
//! `K/blobs/<payload_sha256>`; the index never stores a path.

use std::collections::BTreeMap;

use myxstream_core::values::Digest;
use serde_json::{Map, Value};

use super::fields::{self, Fields, Node, Obj, ToNode, charge};
use super::json::Budget;
use super::timestamp::StoredTimestamp;
use super::values::{Int, Text, rules, string_enum};
use super::{LoadError, LoadReason, WriteError};

/// The `K/index.json` byte cap.
pub const CACHE_INDEX_MAX_BYTES: usize = 16 * 1024 * 1024;

/// The largest blob or payload, in bytes.
pub const MAX_BLOB_BYTES: i64 = 8 * 1024 * 1024;

/// The largest decoded image, in pixels.
pub const MAX_PIXELS: i64 = 8_000_000;

string_enum! {
    /// `CacheEntry.kind`.
    pub enum CacheKind {
        /// `artwork`
        Artwork = "artwork",
        /// `icon`
        Icon = "icon",
        /// `preview`
        Preview = "preview",
    }
}

/// A blob or payload size, 0…8,388,608 bytes.
pub type BlobSize = Int<0, MAX_BLOB_BYTES>;

/// One image side, 1…4096 pixels.
pub type Side = Int<1, 4096>;

/// `width` and `height`, present together, with at most 8,000,000 pixels.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Dimensions {
    width: Side,
    height: Side,
}

impl Dimensions {
    /// The pair, if its product is within [`MAX_PIXELS`].
    #[must_use]
    pub fn new(width: Side, height: Side) -> Option<Self> {
        (width.get() * height.get() <= MAX_PIXELS).then_some(Self { width, height })
    }

    /// Width in pixels.
    #[must_use]
    pub const fn width(self) -> Side {
        self.width
    }

    /// Height in pixels.
    #[must_use]
    pub const fn height(self) -> Side {
        self.height
    }
}

/// Reads the optional `width`/`height` pair: both or neither.
pub(crate) fn read_dimensions(fields: &mut Fields) -> Result<Option<Dimensions>, LoadError> {
    let width: Option<Side> = fields.optional("width")?;
    let height: Option<Side> = fields.optional("height")?;
    match (width, height) {
        (None, None) => Ok(None),
        (Some(width), Some(height)) => Dimensions::new(width, height)
            .map(Some)
            .ok_or_else(|| fields.invalid("height")),
        (Some(_), None) => Err(fields.invalid("height")),
        (None, Some(_)) => Err(fields.invalid("width")),
    }
}

/// Writes the optional `width`/`height` pair.
pub(crate) fn write_dimensions<'a>(object: &mut Obj<'a>, dimensions: Option<&'a Dimensions>) {
    if let Some(dimensions) = dimensions {
        object.put("width", dimensions.width.node());
        object.put("height", dimensions.height.node());
    }
}

/// One cache entry (`CacheEntry`).
#[derive(Clone, Debug, PartialEq)]
pub struct CacheEntry {
    /// `kind`
    pub kind: CacheKind,
    /// `source_sha256`
    pub source_sha256: Digest,
    /// `renderer_version`: non-empty `Text(128)`.
    pub renderer_version: Text<128, { rules::NON_EMPTY }>,
    /// `payload_sha256`: names `K/blobs/<payload_sha256>`.
    pub payload_sha256: Digest,
    /// `size`
    pub size: BlobSize,
    /// `created_at`
    pub created_at: StoredTimestamp,
    /// `theme_sha256`, `None` by default.
    pub theme_sha256: Option<Digest>,
    /// `width` and `height`, absent by default.
    pub dimensions: Option<Dimensions>,
    /// Unknown members, kept.
    pub extra: Map<String, Value>,
}

const ENTRY_KNOWN: &[&str] = &[
    "kind",
    "source_sha256",
    "renderer_version",
    "payload_sha256",
    "size",
    "created_at",
    "theme_sha256",
    "width",
    "height",
];

/// The cache index.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CacheIndex {
    /// `entries`: cache identity digest → entry.
    pub entries: BTreeMap<Digest, CacheEntry>,
    /// Unknown root members, kept.
    pub extra: Map<String, Value>,
}

const ROOT_KNOWN: &[&str] = &[super::SCHEMA_VERSION, "entries"];

impl CacheIndex {
    /// Decodes `K/index.json`.
    ///
    /// # Errors
    ///
    /// [`LoadError`] with the first failing reason: `size` over 16 MiB,
    /// `syntax`, `version`, then `bounds` for a member of the wrong type or
    /// value (a key that is not a `Digest` included).
    pub fn decode(bytes: &[u8]) -> Result<Self, LoadError> {
        let mut budget = Budget::new(super::INDEX_PARSE_BUDGET);
        let mut root = super::read_root(bytes, CACHE_INDEX_MAX_BYTES, &mut budget)?;
        let members = root.object_or_empty("entries")?;
        // Each entry, charged twice its size (B-tree node slack).
        charge(
            &mut budget,
            members
                .len()
                .saturating_mul(2 * (size_of::<Digest>() + size_of::<CacheEntry>())),
        )?;
        let mut entries = BTreeMap::new();
        for (key, value) in members {
            let path = fields::join("entries", &key);
            let digest =
                Digest::new(key).map_err(|_| LoadError::at(LoadReason::Bounds, "entries"))?;
            entries.insert(digest, decode_entry(Fields::new(value, path)?)?);
        }
        let index = Self {
            entries,
            extra: root.rest(),
        };
        index.check_writable()?;
        Ok(index)
    }

    /// The loaded index can be written back within its cap (the canonical
    /// form can be longer than the input).
    fn check_writable(&self) -> Result<(), LoadError> {
        match self.encode() {
            Ok(_) => Ok(()),
            Err(WriteError::Invalid(error)) => Err(error),
            Err(_) => Err(LoadError::new(LoadReason::Size)),
        }
    }

    /// Encodes the index in its canonical form.
    ///
    /// # Errors
    ///
    /// [`WriteError`] when an unknown member has a known name, an opaque
    /// value breaks the nesting or number rules, or the bytes exceed 16 MiB.
    pub fn encode(&self) -> Result<Vec<u8>, WriteError> {
        let mut root = super::root_object();
        let mut entries = Vec::with_capacity(self.entries.len());
        for (digest, entry) in &self.entries {
            entries.push((digest.as_str(), encode_entry(entry)?));
        }
        root.put_unless(entries.is_empty(), "entries", Node::Object(entries));
        let node = root.finish(&self.extra, ROOT_KNOWN, "")?;
        fields::document_bytes(&node, CACHE_INDEX_MAX_BYTES)
    }
}

fn decode_entry(mut entry: Fields) -> Result<CacheEntry, LoadError> {
    Ok(CacheEntry {
        kind: entry.required("kind")?,
        source_sha256: entry.required("source_sha256")?,
        renderer_version: entry.required("renderer_version")?,
        payload_sha256: entry.required("payload_sha256")?,
        size: entry.required("size")?,
        created_at: entry.required("created_at")?,
        theme_sha256: entry.optional("theme_sha256")?,
        dimensions: read_dimensions(&mut entry)?,
        extra: entry.rest(),
    })
}

fn encode_entry(entry: &CacheEntry) -> Result<Node<'_>, WriteError> {
    let mut object = Obj::new();
    object.put("kind", entry.kind.node());
    object.put("source_sha256", entry.source_sha256.node());
    object.put("renderer_version", entry.renderer_version.node());
    object.put("payload_sha256", entry.payload_sha256.node());
    object.put("size", entry.size.node());
    object.put("created_at", entry.created_at.node());
    if let Some(theme) = &entry.theme_sha256 {
        object.put("theme_sha256", theme.node());
    }
    write_dimensions(&mut object, entry.dimensions.as_ref());
    object.finish(&entry.extra, ENTRY_KNOWN, "entries")
}

#[cfg(test)]
mod tests;
