//! `D/assets/index.json`, the asset index.
//!
//! Blob keys address exact immutable bytes at `D/assets/blobs/<Digest>`. A
//! reference to a blob the index does not list is not a load failure: the
//! asset is reported missing and the reference kept. Icon-pack
//! fields and bounds equal the wire's `IconPackSummary` and `Icon`,
//! so every stored value can be sent.

use std::collections::{BTreeMap, HashSet};

use myxstream_core::values::{Asset, Digest, Id, PackageId};
use serde_json::{Map, Value};

use super::cache::{BlobSize, Dimensions, read_dimensions, write_dimensions};
use super::fields::{self, Fields, Node, Obj, ToNode, bounded, charge};
use super::json::Budget;
use super::timestamp::StoredTimestamp;
use super::values::{ExternalText, Revision, Text, rules, string_enum};
use super::{LoadError, LoadReason, WriteError};

/// The `D/assets/index.json` byte cap.
pub const ASSET_INDEX_MAX_BYTES: usize = 16 * 1024 * 1024;

/// At most this many icon packs.
pub const MAX_ICON_PACKS: usize = 514;

/// At most this many imported icon packs.
pub const MAX_IMPORTED_ICON_PACKS: usize = 512;

/// At most this many icons in one pack.
pub const MAX_PACK_ICONS: usize = 512;

/// At most this many tags on one icon.
pub const MAX_ICON_TAGS: usize = 32;

string_enum! {
    /// `BlobEntry.media_type` (`image/webp`).
    pub enum MediaType {
        /// `image/png`
        Png = "image/png",
        /// `image/jpeg`
        Jpeg = "image/jpeg",
        /// `image/webp`
        Webp = "image/webp",
        /// `image/svg+xml`
        Svg = "image/svg+xml",
        /// `image/bmp`
        Bmp = "image/bmp",
    }
}

string_enum! {
    /// `IconPack.source`.
    pub enum IconPackSource {
        /// `bundled`
        Bundled = "bundled",
        /// `imported`: removable on the wire.
        Imported = "imported",
    }
}

/// One immutable blob (`BlobEntry`).
#[derive(Clone, Debug, PartialEq)]
pub struct BlobEntry {
    /// `size`
    pub size: BlobSize,
    /// `media_type`
    pub media_type: MediaType,
    /// `width` and `height`, absent by default.
    pub dimensions: Option<Dimensions>,
    /// `created_at`
    pub created_at: StoredTimestamp,
    /// `source`: descriptive provenance only, never a path to read.
    pub source: Option<Text<4096>>,
    /// Unknown members, kept.
    pub extra: Map<String, Value>,
}

const BLOB_KNOWN: &[&str] = &[
    "size",
    "media_type",
    "width",
    "height",
    "created_at",
    "source",
];

/// One icon of a pack (`Icon`).
#[derive(Clone, Debug, PartialEq)]
pub struct Icon {
    /// `id`, unique in its pack.
    pub id: Id,
    /// `name`: non-empty `ExternalText(256)`.
    pub name: ExternalText<256>,
    /// `asset`
    pub asset: Asset,
    /// `tags`: at most 32 non-empty `ExternalText(64)`.
    pub tags: Vec<ExternalText<64>>,
    /// Unknown members, kept.
    pub extra: Map<String, Value>,
}

const ICON_KNOWN: &[&str] = &["id", "name", "asset", "tags"];

/// One icon pack (`IconPack`).
#[derive(Clone, Debug, PartialEq)]
pub struct IconPack {
    /// `id`: a reverse-DNS `PackageId`, unique (D-Q5).
    pub id: PackageId,
    /// `name`: non-empty `ExternalText(128)`.
    pub name: ExternalText<128>,
    /// `author`
    pub author: ExternalText<128>,
    /// `version`
    pub version: ExternalText<32>,
    /// `source`
    pub source: IconPackSource,
    /// `archive_sha256`
    pub archive_sha256: Digest,
    /// `icons`: 0…512.
    pub icons: Vec<Icon>,
    /// Unknown members, kept.
    pub extra: Map<String, Value>,
}

const PACK_KNOWN: &[&str] = &[
    "id",
    "name",
    "author",
    "version",
    "source",
    "archive_sha256",
    "icons",
];

/// One plugin action resource (`Resource`).
#[derive(Clone, Debug, PartialEq)]
pub struct Resource {
    /// `installation_id`
    pub installation_id: Id,
    /// `resource_id`: non-empty `Text(1024)`.
    pub resource_id: Text<1024, { rules::NON_EMPTY }>,
    /// `asset`
    pub asset: Asset,
    /// `created_at`
    pub created_at: StoredTimestamp,
    /// `public_name`: `Text(255)`; see [`Resource::public_file_name`].
    pub public_name: Option<Text<255>>,
    /// Unknown members, kept.
    pub extra: Map<String, Value>,
}

const RESOURCE_KNOWN: &[&str] = &[
    "installation_id",
    "resource_id",
    "asset",
    "created_at",
    "public_name",
];

impl Resource {
    /// `public_name` when it is a safe file-name component (non-empty, no
    /// `/`, not `.` or `..`), the check made before the name is
    /// exposed; `None` otherwise.
    #[must_use]
    pub fn public_file_name(&self) -> Option<&str> {
        self.public_name
            .as_ref()
            .map(Text::as_str)
            .filter(|name| !name.is_empty() && !name.contains('/') && !matches!(*name, "." | ".."))
    }
}

/// The asset index.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AssetIndex {
    /// `revision`, default 0.
    pub revision: Revision,
    /// `blobs`: digest of the exact bytes → entry.
    pub blobs: BTreeMap<Digest, BlobEntry>,
    /// `icon_packs`: at most 514, of which at most 512 imported.
    pub icon_packs: Vec<IconPack>,
    /// `action_resources`, unique by (`installation_id`, `resource_id`).
    pub action_resources: Vec<Resource>,
    /// Unknown root members, kept.
    pub extra: Map<String, Value>,
}

const ROOT_KNOWN: &[&str] = &[
    super::SCHEMA_VERSION,
    "revision",
    "blobs",
    "icon_packs",
    "action_resources",
];

impl AssetIndex {
    /// Decodes `D/assets/index.json`.
    ///
    /// # Errors
    ///
    /// [`LoadError`] with the first failing reason: `size` over 16 MiB,
    /// `syntax`, `version`; `bounds` for a member of the wrong type or value
    /// or a count over its bound; `identity` for a repeated pack id, icon id
    /// within a pack, or resource (`installation_id`, `resource_id`).
    pub fn decode(bytes: &[u8]) -> Result<Self, LoadError> {
        let mut budget = Budget::new(super::INDEX_PARSE_BUDGET);
        let b = &mut budget;
        let mut root = super::read_root(bytes, ASSET_INDEX_MAX_BYTES, b)?;
        let revision = root.or("revision", Revision::ZERO)?;
        let members = root.object_or_empty("blobs")?;
        // Each blob, charged twice its size (B-tree node slack).
        charge(
            b,
            members
                .len()
                .saturating_mul(2 * (size_of::<Digest>() + size_of::<BlobEntry>())),
        )?;
        let mut blobs = BTreeMap::new();
        for (key, value) in members {
            let path = fields::join("blobs", &key);
            let digest =
                Digest::new(key).map_err(|_| LoadError::at(LoadReason::Bounds, "blobs"))?;
            blobs.insert(digest, decode_blob(Fields::new(value, path)?)?);
        }
        let packs = root.array_or_empty("icon_packs")?;
        bounded::<IconPack>(b, &packs, MAX_ICON_PACKS, "icon_packs")?;
        let icon_packs = fields::map_exact(packs, |at, value| {
            decode_pack(b, Fields::new(value, fields::index("icon_packs", at))?)
        })?;
        let resources = root.array_or_empty("action_resources")?;
        bounded::<Resource>(b, &resources, usize::MAX, "action_resources")?;
        let action_resources = fields::map_exact(resources, |at, value| {
            decode_resource(Fields::new(value, fields::index("action_resources", at))?)
        })?;
        let index = Self {
            revision,
            blobs,
            icon_packs,
            action_resources,
            extra: root.rest(),
        };
        index.validate()?;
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
    /// [`WriteError::Invalid`] when the model breaks a count or identity rule
    /// a load would refuse (or an unknown member has a known name);
    /// [`WriteError::TooLarge`] over 16 MiB.
    pub fn encode(&self) -> Result<Vec<u8>, WriteError> {
        self.validate()?;
        let mut root = super::root_object();
        root.put_unless(
            self.revision == Revision::ZERO,
            "revision",
            self.revision.node(),
        );
        let mut blobs = Vec::with_capacity(self.blobs.len());
        for (digest, blob) in &self.blobs {
            blobs.push((digest.as_str(), encode_blob(blob)?));
        }
        root.put_unless(blobs.is_empty(), "blobs", Node::Object(blobs));
        let packs = self
            .icon_packs
            .iter()
            .map(encode_pack)
            .collect::<Result<Vec<_>, _>>()?;
        root.put_unless(packs.is_empty(), "icon_packs", Node::Array(packs));
        let resources = self
            .action_resources
            .iter()
            .map(encode_resource)
            .collect::<Result<Vec<_>, _>>()?;
        root.put_unless(
            resources.is_empty(),
            "action_resources",
            Node::Array(resources),
        );
        let node = root.finish(&self.extra, ROOT_KNOWN, "")?;
        fields::document_bytes(&node, ASSET_INDEX_MAX_BYTES)
    }

    /// The count and identity rules.
    fn validate(&self) -> Result<(), LoadError> {
        if self.icon_packs.len() > MAX_ICON_PACKS
            || self
                .icon_packs
                .iter()
                .filter(|pack| pack.source == IconPackSource::Imported)
                .count()
                > MAX_IMPORTED_ICON_PACKS
        {
            return Err(LoadError::at(LoadReason::Bounds, "icon_packs"));
        }
        let mut pack_ids = HashSet::new();
        for (at, pack) in self.icon_packs.iter().enumerate() {
            let path = fields::index("icon_packs", at);
            if pack.icons.len() > MAX_PACK_ICONS {
                return Err(LoadError::at(
                    LoadReason::Bounds,
                    fields::join(&path, "icons"),
                ));
            }
            if !pack_ids.insert(&pack.id) {
                return Err(LoadError::at(
                    LoadReason::Identity,
                    fields::join(&path, "id"),
                ));
            }
            let mut icon_ids = HashSet::new();
            for (icon_at, icon) in pack.icons.iter().enumerate() {
                let icon_path = fields::index(&fields::join(&path, "icons"), icon_at);
                if icon.name.as_str().is_empty()
                    || icon.tags.len() > MAX_ICON_TAGS
                    || icon.tags.iter().any(|tag| tag.as_str().is_empty())
                {
                    return Err(LoadError::at(LoadReason::Bounds, icon_path));
                }
                if !icon_ids.insert(&icon.id) {
                    return Err(LoadError::at(
                        LoadReason::Identity,
                        fields::join(&icon_path, "id"),
                    ));
                }
            }
            if pack.name.as_str().is_empty() {
                return Err(LoadError::at(
                    LoadReason::Bounds,
                    fields::join(&path, "name"),
                ));
            }
        }
        let mut resources = HashSet::new();
        for (at, resource) in self.action_resources.iter().enumerate() {
            if !resources.insert((&resource.installation_id, &resource.resource_id)) {
                return Err(LoadError::at(
                    LoadReason::Identity,
                    fields::index("action_resources", at),
                ));
            }
        }
        Ok(())
    }
}

fn decode_blob(mut blob: Fields) -> Result<BlobEntry, LoadError> {
    Ok(BlobEntry {
        size: blob.required("size")?,
        media_type: blob.required("media_type")?,
        dimensions: read_dimensions(&mut blob)?,
        created_at: blob.required("created_at")?,
        source: blob.optional("source")?,
        extra: blob.rest(),
    })
}

fn encode_blob(blob: &BlobEntry) -> Result<Node<'_>, WriteError> {
    let mut object = Obj::new();
    object.put("size", blob.size.node());
    object.put("media_type", blob.media_type.node());
    write_dimensions(&mut object, blob.dimensions.as_ref());
    object.put("created_at", blob.created_at.node());
    if let Some(source) = &blob.source {
        object.put("source", source.node());
    }
    object.finish(&blob.extra, BLOB_KNOWN, "blobs")
}

fn decode_pack(b: &mut Budget, mut pack: Fields) -> Result<IconPack, LoadError> {
    let id = pack.required("id")?;
    let name = pack.required("name")?;
    let author = pack.required("author")?;
    let version = pack.required("version")?;
    let source = pack.required("source")?;
    let archive_sha256 = pack.required("archive_sha256")?;
    let icons_path = pack.member_path("icons");
    let Value::Array(icons) = pack.take_required("icons")? else {
        return Err(pack.invalid("icons"));
    };
    bounded::<Icon>(b, &icons, MAX_PACK_ICONS, &icons_path)?;
    let icons = fields::map_exact(icons, |at, value| {
        decode_icon(b, Fields::new(value, fields::index(&icons_path, at))?)
    })?;
    Ok(IconPack {
        id,
        name,
        author,
        version,
        source,
        archive_sha256,
        icons,
        extra: pack.rest(),
    })
}

fn encode_pack(pack: &IconPack) -> Result<Node<'_>, WriteError> {
    let mut object = Obj::new();
    object.put("id", pack.id.node());
    object.put("name", pack.name.node());
    object.put("author", pack.author.node());
    object.put("version", pack.version.node());
    object.put("source", pack.source.node());
    object.put("archive_sha256", pack.archive_sha256.node());
    let icons = pack
        .icons
        .iter()
        .map(encode_icon)
        .collect::<Result<Vec<_>, _>>()?;
    object.put("icons", Node::Array(icons));
    object.finish(&pack.extra, PACK_KNOWN, "icon_packs")
}

fn decode_icon(b: &mut Budget, mut icon: Fields) -> Result<Icon, LoadError> {
    let id = icon.required("id")?;
    let name = icon.required("name")?;
    let asset = icon.required("asset")?;
    let tags_path = icon.member_path("tags");
    let tags = icon.array_or_empty("tags")?;
    // `validate` reports too many tags at the icon itself.
    bounded::<ExternalText<64>>(b, &tags, MAX_ICON_TAGS, icon.path_of_record())?;
    let tags = fields::map_exact(tags, |at, value| {
        match value {
            Value::String(text) => ExternalText::new(text),
            _ => None,
        }
        .ok_or_else(|| LoadError::at(LoadReason::Bounds, fields::index(&tags_path, at)))
    })?;
    Ok(Icon {
        id,
        name,
        asset,
        tags,
        extra: icon.rest(),
    })
}

fn encode_icon(icon: &Icon) -> Result<Node<'_>, WriteError> {
    let mut object = Obj::new();
    object.put("id", icon.id.node());
    object.put("name", icon.name.node());
    object.put("asset", icon.asset.node());
    object.put_unless(
        icon.tags.is_empty(),
        "tags",
        Node::Array(icon.tags.iter().map(ToNode::node).collect()),
    );
    object.finish(&icon.extra, ICON_KNOWN, "icons")
}

fn decode_resource(mut resource: Fields) -> Result<Resource, LoadError> {
    Ok(Resource {
        installation_id: resource.required("installation_id")?,
        resource_id: resource.required("resource_id")?,
        asset: resource.required("asset")?,
        created_at: resource.required("created_at")?,
        public_name: resource.optional("public_name")?,
        extra: resource.rest(),
    })
}

fn encode_resource(resource: &Resource) -> Result<Node<'_>, WriteError> {
    let mut object = Obj::new();
    object.put("installation_id", resource.installation_id.node());
    object.put("resource_id", resource.resource_id.node());
    object.put("asset", resource.asset.node());
    object.put("created_at", resource.created_at.node());
    if let Some(name) = &resource.public_name {
        object.put("public_name", name.node());
    }
    object.finish(&resource.extra, RESOURCE_KNOWN, "action_resources")
}

#[cfg(test)]
mod tests;
