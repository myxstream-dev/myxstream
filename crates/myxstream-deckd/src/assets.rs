//! Authored assets and imported Stream Deck icon packs.
//!
//! File descriptors are read once and every untrusted raster passes through
//! myxstream-artwork. The decode gate is daemon-wide and deliberately
//! precedes the asset mutation slot: at most two roughly-120-MiB decodes can
//! coexist, while index publication remains serialized. An icon pack holds a
//! second one-permit slot for its complete admission and commit.
//!
//! `library` owns asset persistence, import, and mutation operations.
//! `resolution` owns artwork resolution, bundled assets, and blob persistence.
//! `packs` owns icon-pack archive admission and validation.
//! `tests` owns asset workflow tests.

mod authoring;
mod library;
pub(crate) use authoring::ArtworkAdmission;
mod packs;
mod resolution;

pub(crate) use packs::admit_icon_pack;
use packs::{IconSource, PackHeader, parse_icon_pack, random_id, reserved_pack};
#[cfg(test)]
pub(crate) use resolution::test_bundled_png;
#[cfg(test)]
use resolution::thumbnail;
pub(crate) use resolution::{ImportedPluginPicture, PluginSvgSource, read_regular};
use resolution::{
    blob_entry, bundled_catalogue, count, decode_error, ensure_loaded, map_restore_error,
    ordered_packs, overlay_bundled, pack_summaries, publish_index, publish_index_locked, put_blob,
    remove_asset_blobs, restore_index, store_not_loaded, store_save,
};

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Cursor;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, Weak};

use lru::LruCache;
use myxstream_artwork::{DecodeError, Raster, SourceFormat, decode_untrusted};
use myxstream_core::roots::Roots;
use myxstream_core::roots::inventory::Store;
use myxstream_core::timestamp::Timestamp as CoreTimestamp;
use myxstream_core::values::{Asset, Digest, Id, PackageId};
use myxstream_deck_model::casefold::casefold;
use myxstream_deck_model::codec::assets::{
    AssetIndex, BlobEntry, Icon, IconPack, IconPackSource, MAX_IMPORTED_ICON_PACKS, MAX_PACK_ICONS,
    MediaType,
};
use myxstream_deck_model::codec::cache::{BlobSize, Dimensions, Side};
use myxstream_deck_model::codec::deck_state::StateImage;
use myxstream_deck_model::codec::values::ExternalText;
use myxstream_deck_model::codec::{StoredTimestamp, parse_member};
use myxstream_ipc::dto::deck::asset as dto;
use myxstream_ipc::dto::deck::errors::FileCheck;
use myxstream_ipc::dto::deck::values::DeckStore;
use myxstream_ipc::types::{BoundedVec, Count};
use myxstream_plugins::package::archive::{FlatArchive, FlatError, FlatLimits, admit_flat};
use myxstream_store::StoreError;
use myxstream_store::atomic::{AtomicConfig, Commit, Loaded, PersistAfterLoad};
use myxstream_store::blobs::{Blob, BlobKind, BlobOutcome};
use myxstream_store::locks::{LockName, LockSet};
use myxstream_store::restore::RestoreError;
use myxstream_store::roots::trusted_base;
use myxstream_store::tree::{EntryKind, list_directory, remove_regular_entries};
use rustix::fs::{Mode, OFlags, open};
use serde_json::{Map, Value};

use crate::error::DeckError;

pub(crate) const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const MAX_ARCHIVE_BYTES: u64 = 64 * 1024 * 1024;
pub(crate) const MAX_PACK_EXPANDED_BYTES: u64 = 64 * 1024 * 1024;
pub(crate) const MAX_PACK_MEMBERS: u64 = 1024;
pub(crate) const MAX_PACK_JSON_BYTES: u64 = 2 * 1024 * 1024;
const MAX_PACK_ID_CHARS: usize = 128;
const MAX_ICON_PATH_BYTES: usize = 256;
const MAX_ICON_PATH_PARTS: usize = 8;
pub(crate) const MAX_CONCURRENT_DECODES: usize = 2;
// Decoded RGBA resources live in a 32 MiB byte-accounted LRU, so repeated
// faces never decode twice while memory stays bounded. Thumbnails are keyed
// by both immutable content digest and requested maximum side.
const RESOLVED_CACHE_BYTES: usize = 32 * 1024 * 1024;

const RESERVED_PACK_IDS: [&str; 4] = [
    "app.myxstream.keys",
    "app.myxstream.brand-keys",
    "app.myxstream.bundled",
    "app.myxstream.artwork",
];

#[derive(Clone, Copy, Debug)]
pub(crate) struct ImageFacts {
    format: SourceFormat,
    width: u32,
    height: u32,
}

type BundledBlob = (Digest, Vec<u8>, BlobEntry);
type BundledCatalogue = (Vec<IconPack>, Vec<BundledBlob>);

pub(crate) trait ImageDecoder: Send + Sync + std::fmt::Debug {
    fn decode(&self, bytes: &[u8]) -> Result<ImageFacts, DecodeError>;

    fn decode_raster(&self, bytes: &[u8]) -> Result<Raster, DecodeError> {
        Ok(decode_untrusted(bytes)?.into_raster())
    }

    fn encode_package_thumbnail(&self, raster: &Raster) -> Option<Vec<u8>> {
        myxstream_render::encode_preview_png(raster).ok()
    }
}

#[derive(Debug)]
pub(crate) struct ArtworkDecoder;

impl ImageDecoder for ArtworkDecoder {
    fn decode(&self, bytes: &[u8]) -> Result<ImageFacts, DecodeError> {
        let decoded = decode_untrusted(bytes)?;
        Ok(ImageFacts {
            format: decoded.format(),
            width: decoded.raster().width(),
            height: decoded.raster().height(),
        })
    }
}

#[cfg(all(test, not(debug_assertions)))]
#[derive(Debug)]
struct FastTestDecoder;

#[cfg(all(test, not(debug_assertions)))]
impl ImageDecoder for FastTestDecoder {
    fn decode(&self, _bytes: &[u8]) -> Result<ImageFacts, DecodeError> {
        Ok(ImageFacts {
            format: SourceFormat::Png,
            width: 1,
            height: 1,
        })
    }
}

#[derive(Debug)]
struct State {
    index: AssetIndex,
    load_failed: bool,
    /// Why admission failed, reported as the `asset_index` store status.
    load_failure: Option<myxstream_store::FailureReason>,
}

#[derive(Debug)]
struct Inner {
    roots: Roots,
    // Reviewer justification: readers take this only for an
    // in-memory snapshot. The separate publication lock owns the persistence
    // gate across writer I/O, so readers never wait for a blob write or fsync.
    state: Mutex<State>,
    publication: Mutex<PersistAfterLoad>,
    decodes: Arc<DecodeGate>,
    pack: Arc<tokio::sync::Semaphore>,
    decoder: Arc<dyn ImageDecoder>,
    resolved: Mutex<ResolvedCache>,
    // The installed catalogue owns these sources. Render workers use weak
    // lookups so package removal leaves only the ordinary raster asset.
    plugin_svgs: Mutex<BTreeMap<Digest, Weak<PluginSvgSource>>>,
    // Blocking resolvers share one warning window per plugin.
    picture_warnings: Mutex<resolution::PictureWarnings>,
}

#[derive(Debug)]
struct ResolvedCache {
    entries: LruCache<(Digest, u32, u32), Arc<Raster>>,
    bytes: usize,
}

impl ResolvedCache {
    fn new() -> Self {
        Self {
            entries: LruCache::unbounded(),
            bytes: 0,
        }
    }

    fn get(&mut self, key: &(Digest, u32, u32)) -> Option<Arc<Raster>> {
        self.entries.get(key).map(Arc::clone)
    }

    fn put(&mut self, key: (Digest, u32, u32), raster: &Arc<Raster>) {
        if let Some(previous) = self.entries.put(
            key,
            Arc::clone(raster), // clone: the caller and bounded LRU share one decoded thumbnail.
        ) {
            self.bytes = self.bytes.saturating_sub(previous.as_rgba8().len());
        }
        self.bytes = self.bytes.saturating_add(raster.as_rgba8().len());
        while self.bytes > RESOLVED_CACHE_BYTES {
            let Some((_key, removed)) = self.entries.pop_lru() else {
                self.bytes = 0;
                break;
            };
            self.bytes = self.bytes.saturating_sub(removed.as_rgba8().len());
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }
}

#[derive(Debug)]
struct DecodeGate {
    active: Mutex<usize>,
    available: Condvar,
}

impl DecodeGate {
    fn new() -> Self {
        Self {
            active: Mutex::new(0),
            available: Condvar::new(),
        }
    }

    fn acquire(&self) -> Option<DecodePermit<'_>> {
        let mut active = self.active.lock().ok()?;
        while *active >= MAX_CONCURRENT_DECODES {
            active = self.available.wait(active).ok()?;
        }
        *active += 1;
        Some(DecodePermit { gate: self })
    }
}

struct DecodePermit<'a> {
    gate: &'a DecodeGate,
}

impl Drop for DecodePermit<'_> {
    fn drop(&mut self) {
        if let Ok(mut active) = self.gate.active.lock() {
            *active = active.saturating_sub(1);
            self.gate.available.notify_one();
        }
    }
}

/// The loaded asset-index actor front door.
#[derive(Clone, Debug)]
pub(crate) struct Library {
    inner: Arc<Inner>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct AssetSweep {
    pub(crate) resources: usize,
    pub(crate) blobs: usize,
}

/// One idempotent asset mutation.
#[derive(Debug)]
pub(crate) struct ImportedAsset {
    pub(crate) asset: dto::AssetInfo,
}

/// One idempotent icon-pack mutation.
#[derive(Debug)]
pub(crate) struct ImportedPack {
    pub(crate) pack: dto::IconPackSummary,
    pub(crate) changed: bool,
}

/// Public icon-pack rows changed by an asset-index restore.
#[derive(Debug)]
pub(crate) struct AssetRestore {
    pub(crate) changed: Vec<dto::IconPackSummary>,
    pub(crate) removed: Vec<PackageId>,
}

/// Fully decoded and digest-checked archive images, not yet published.
#[derive(Debug)]
pub(crate) struct PreparedArchiveAssets(Vec<(Digest, Vec<u8>, ImageFacts)>);

pub(crate) struct ArchiveAssetRollback {
    library: Library,
    previous: AssetIndex,
    published: AssetIndex,
    created: Vec<Digest>,
}

impl ArchiveAssetRollback {
    pub(crate) fn rollback(self) -> Result<(), DeckError> {
        let mut publication = self
            .library
            .inner
            .publication
            .lock()
            .map_err(|_| DeckError::Internal("asset publication lock poisoned"))?;
        let current = self
            .library
            .inner
            .state
            .lock()
            .map_err(|_| DeckError::Internal("asset state lock poisoned"))?
            .index
            // clone: rollback compares an owned snapshot after releasing the state lock.
            .clone();
        if current != self.published {
            return Err(DeckError::Internal(
                "asset index changed before transaction rollback",
            ));
        }
        restore_index(&self.library.inner.roots, &mut publication, &self.previous)?;
        self.library.replace_index(self.previous)?;
        for digest in self.created {
            let path = self
                .library
                .inner
                .roots
                .data_dir()
                .join("assets")
                .join("blobs")
                .join(format!("{}.blob", digest.as_str()));
            match std::fs::remove_file(path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(DeckError::Internal("asset blob rollback failed")),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod impl_tests;
