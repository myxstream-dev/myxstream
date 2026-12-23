//! Artwork resolution, bundled assets, and blob persistence.

use super::{
    Arc, Asset, AssetIndex, AtomicConfig, BTreeMap, Blob, BlobEntry, BlobKind, BlobOutcome,
    BlobSize, BundledBlob, BundledCatalogue, Commit, CoreTimestamp, Count, DeckError, DeckStore,
    DecodeError, Digest, Dimensions, ExternalText, File, FileCheck, Icon, IconPack, IconPackSource,
    Id, ImageFacts, Library, LockSet, MAX_FILE_BYTES, Map, MediaType, Mode, OFlags, PackageId,
    Path, PersistAfterLoad, RESERVED_PACK_IDS, Raster, RestoreError, Roots, Side, SourceFormat,
    State, Store, StoreError, StoredTimestamp, Value, casefold, dto, open,
};
use std::io::Read as _;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Weak;
use std::time::Duration;

use lru::LruCache;
use tokio::time::Instant;

const PICTURE_WARNING_LIMIT: NonZeroUsize = match NonZeroUsize::new(4_096) {
    Some(limit) => limit,
    None => NonZeroUsize::MIN,
};
const PICTURE_WARNING_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Debug, Eq, Hash, PartialEq)]
struct Refusal {
    plugin: String,
    context: Option<String>,
    value: Digest,
    reason: &'static str,
}

#[derive(Debug)]
pub(super) struct PictureWarnings {
    counts: LruCache<Refusal, u64>,
    last_warn: BTreeMap<String, Instant>,
    generation: u64,
}

impl Default for PictureWarnings {
    fn default() -> Self {
        Self {
            counts: LruCache::new(PICTURE_WARNING_LIMIT),
            last_warn: BTreeMap::new(),
            generation: 0,
        }
    }
}

impl PictureWarnings {
    fn forget(&mut self, package: &str) {
        self.generation = self.generation.wrapping_add(1);
        self.last_warn.remove(package);
        self.counts.retain(|key, _| key.plugin != package);
    }

    fn record(
        &mut self,
        plugin: &str,
        context: Option<&str>,
        source: &str,
        reason: &'static str,
    ) -> (bool, u64) {
        let key = Refusal {
            plugin: plugin.to_owned(),
            context: context.map(str::to_owned),
            value: Digest::of(source.as_bytes()),
            reason,
        };
        if let Some(count) = self.counts.get_mut(&key) {
            *count = count.saturating_add(1);
            return (false, *count);
        }
        self.counts.put(key, 1);
        let now = Instant::now();
        self.last_warn
            .retain(|_, previous| now.duration_since(*previous) < PICTURE_WARNING_INTERVAL);
        let warn = !self.last_warn.contains_key(plugin);
        if warn {
            self.last_warn.insert(plugin.to_owned(), now);
        }
        (warn, 1)
    }
}

#[cfg(test)]
mod picture_warning_tests;

#[derive(Debug)]
pub(crate) struct PluginSvgSource {
    reference: String,
    package_root: PathBuf,
    digest: Digest,
}

#[derive(Debug)]
pub(crate) struct ImportedPluginPicture {
    pub(crate) asset: String,
    pub(crate) svg: Option<Arc<PluginSvgSource>>,
}

impl Library {
    /// Decode an optional package thumbnail under the existing daemon-wide gate.
    pub(crate) fn package_thumbnail(
        &self,
        bytes: &[u8],
        svg: bool,
    ) -> Option<myxstream_ipc::dto::plugin::installed::PackageIcon> {
        use myxstream_ipc::dto::plugin::installed::{PACKAGE_ICON_SIDE, PackageIcon};

        let _permit = self.inner.decodes.acquire()?;
        let raster = if svg {
            plugin_svg(bytes, (PACKAGE_ICON_SIDE, PACKAGE_ICON_SIDE))?
        } else {
            let image = myxstream_artwork::decode_untrusted(bytes).ok()?;
            thumbnail(image.into_raster(), PACKAGE_ICON_SIDE)?
        };
        let png = self.inner.decoder.encode_package_thumbnail(&raster)?;
        PackageIcon::from_png(png).ok()
    }

    pub(crate) async fn plugin_icon(
        &self,
        reference: String,
    ) -> Option<myxstream_ipc::dto::plugin::values::PluginIcon> {
        let library = self.to_owned();
        tokio::task::spawn_blocking(move || {
            use crate::render_scheduler::SlotImageResolver as _;
            // A 48px RGBA thumbnail fits the wire's 16KiB limit.
            let raster = library.resolve(&reference, 48)?;
            let png = myxstream_render::encode_preview_png(&raster).ok()?;
            myxstream_ipc::dto::plugin::values::PluginIcon::from_png(png).ok()
        })
        .await
        .ok()
        .flatten()
    }

    /// Admit manifest artwork through the plugin decoder, then publish the
    /// normal content-addressed reference used by authored key defaults.
    pub(crate) async fn import_plugin_picture(
        &self,
        root: &Path,
        reference: &str,
    ) -> Option<ImportedPluginPicture> {
        const MANIFEST_KEY_PIXELS: u32 = 144;
        let library = self.to_owned();
        let root = root.to_path_buf();
        let reference = reference.to_owned();
        tokio::task::spawn_blocking(move || {
            let Some((mut bytes, svg)) = plugin_image_bytes(&reference, &root) else {
                library.warn_picture(&root, None, &reference, "invalid_or_missing_source");
                return None;
            };
            let source_digest = svg.then(|| Digest::of(&bytes));
            let permit = library.inner.decodes.acquire()?;
            let facts = if svg {
                let Some(raster) = plugin_svg(&bytes, (MANIFEST_KEY_PIXELS, MANIFEST_KEY_PIXELS))
                else {
                    library.warn_picture(&root, None, &reference, "invalid_svg");
                    return None;
                };
                bytes = myxstream_render::encode_preview_png(&raster).ok()?;
                ImageFacts {
                    format: SourceFormat::Png,
                    width: raster.width(),
                    height: raster.height(),
                }
            } else {
                let Ok(facts) = library.inner.decoder.decode(&bytes) else {
                    library.warn_picture(&root, None, &reference, "invalid_raster");
                    return None;
                };
                facts
            };
            drop(permit);
            let outcome = library.commit_asset(&bytes, facts).ok()?;
            let asset = &outcome.asset.parts().asset;
            let svg = if let Some(digest) = source_digest {
                let source = Arc::new(PluginSvgSource {
                    reference,
                    package_root: root,
                    digest,
                });
                let mut sources = library.inner.plugin_svgs.lock().ok()?;
                sources.retain(|_, source| source.strong_count() != 0);
                sources.insert(Digest::new(asset.digest()).ok()?, Arc::downgrade(&source));
                Some(source)
            } else {
                None
            };
            Some(ImportedPluginPicture {
                asset: asset.as_str().to_owned(),
                svg,
            })
        })
        .await
        .ok()
        .flatten()
    }
}

impl crate::render_scheduler::SlotImageResolver for Library {
    fn resolve(&self, reference: &str, pixels: u32) -> Option<Arc<Raster>> {
        self.resolve_sized(reference, (pixels, pixels))
    }

    fn resolve_sized(&self, reference: &str, size: (u32, u32)) -> Option<Arc<Raster>> {
        let asset = Asset::new(reference).ok()?;
        let digest = Digest::new(asset.digest()).ok()?;
        {
            let state = self.inner.state.lock().ok()?;
            state.index.blobs.get(&digest)?;
        }
        let source = self
            .inner
            .plugin_svgs
            .lock()
            .ok()?
            .get(&digest)
            .and_then(Weak::upgrade);
        if let Some(source) = source
            && let Some(raster) = source.resolve(self, size)
        {
            return Some(raster);
        }
        let pixels = size.0.max(size.1);
        let cache_key = (digest.clone(), pixels, pixels); // clone: the cache key and blob path share the immutable content address.
        if let Some(raster) = self.inner.resolved.lock().ok()?.get(&cache_key) {
            return Some(raster);
        }
        let path = self
            .inner
            .roots
            .data_dir()
            .join("assets")
            .join("blobs")
            .join(format!("{}.blob", digest.as_str()));
        let bytes = read_regular(&path, MAX_FILE_BYTES).ok()?;
        if Digest::of(&bytes) != digest {
            return None;
        }
        let permit = self.inner.decodes.acquire()?;
        let raster = self.inner.decoder.decode_raster(&bytes).ok()?;
        let raster = Arc::new(thumbnail(raster, pixels)?);
        drop(permit);
        self.inner.resolved.lock().ok()?.put(cache_key, &raster);
        Some(raster)
    }

    fn resolve_plugin(
        &self,
        reference: &str,
        package_root: &Path,
        size: (u32, u32),
    ) -> Option<Arc<Raster>> {
        self.resolve_plugin_source(None, reference, package_root, size)
    }

    fn resolve_live_plugin_picture(
        &self,
        context: &str,
        reference: &str,
        package_root: &Path,
        size: (u32, u32),
    ) -> Option<Arc<Raster>> {
        self.resolve_plugin_source(Some(context), reference, package_root, size)
    }

    fn refuse_plugin_picture(&self, context: &str, reference: &str, root: &Path) {
        self.warn_picture(root, Some(context), reference, "retained_byte_budget");
    }
}

impl Library {
    pub(crate) fn forget_plugin_picture_warnings(&self, package: &PackageId) {
        if let Ok(mut warnings) = self.inner.picture_warnings.lock() {
            warnings.forget(package.as_str());
        }
    }

    fn resolve_plugin_source(
        &self,
        context: Option<&str>,
        reference: &str,
        package_root: &Path,
        size: (u32, u32),
    ) -> Option<Arc<Raster>> {
        let Some((bytes, svg)) = plugin_image_bytes(reference, package_root) else {
            self.warn_picture(
                package_root,
                context,
                reference,
                "invalid_or_missing_source",
            );
            return None;
        };
        let raster = resolve_plugin_bytes(self, &bytes, svg, size);
        if raster.is_none() {
            self.warn_picture(package_root, context, reference, "decode_or_resize_failed");
        }
        raster
    }

    fn warn_picture(&self, root: &Path, context: Option<&str>, source: &str, reason: &'static str) {
        let Some(package) = root.file_name().and_then(|name| name.to_str()) else {
            return;
        };
        let plugin = package.strip_suffix(".sdPlugin").unwrap_or(package);
        let Ok(generation) = self
            .inner
            .picture_warnings
            .lock()
            .map(|warnings| warnings.generation)
        else {
            return;
        };
        if !root.is_dir() {
            return;
        }
        // A removal during the directory check invalidates the warning.
        if let Ok(mut warnings) = self.inner.picture_warnings.lock()
            && warnings.generation == generation
        {
            let (warn, count) = warnings.record(plugin, context, source, reason);
            drop(warnings);
            let size = source.len();
            if warn {
                tracing::warn!(%plugin, context, size, count, reason, "plugin picture refused");
            } else {
                tracing::debug!(%plugin, context, size, count, reason, "plugin picture refused");
            }
        }
    }
}

impl PluginSvgSource {
    fn resolve(&self, library: &Library, size: (u32, u32)) -> Option<Arc<Raster>> {
        let key = (
            self.digest.clone(), // clone: the cache lookup joins the digest and requested size.
            size.0,
            size.1,
        );
        if let Some(raster) = library.inner.resolved.lock().ok()?.get(&key) {
            return Some(raster);
        }
        let (bytes, svg) = plugin_image_bytes(&self.reference, &self.package_root)?;
        if !svg || Digest::of(&bytes) != self.digest {
            return None;
        }
        let raster = resolve_plugin_bytes(library, &bytes, svg, size);
        if raster.is_none() {
            library.warn_picture(
                &self.package_root,
                None,
                &self.reference,
                "decode_or_resize_failed",
            );
        }
        raster
    }
}

fn resolve_plugin_bytes(
    library: &Library,
    bytes: &[u8],
    svg: bool,
    size: (u32, u32),
) -> Option<Arc<Raster>> {
    // The caller's declared media type cannot reuse a raster cache entry
    // produced with the same bytes under a different decoder.
    if svg && SourceFormat::sniff(bytes).is_some() {
        return None;
    }
    let digest = Digest::of(bytes);
    let cache_key = (digest, size.0, size.1);
    if let Some(raster) = library.inner.resolved.lock().ok()?.get(&cache_key) {
        return Some(raster);
    }
    let permit = library.inner.decodes.acquire()?;
    let raster = if svg {
        plugin_svg(bytes, size)?
    } else {
        thumbnail(
            library.inner.decoder.decode_raster(bytes).ok()?,
            size.0.max(size.1),
        )?
    };
    let raster = Arc::new(raster);
    drop(permit);
    library.inner.resolved.lock().ok()?.put(cache_key, &raster);
    Some(raster)
}

fn plugin_svg(bytes: &[u8], size: (u32, u32)) -> Option<Raster> {
    // usvg diagnostics can quote untrusted attributes.
    let quiet = tracing::Dispatch::none();
    tracing::dispatcher::with_default(&quiet, || {
        myxstream_render::rasterize_plugin_svg(bytes, size.0, size.1)
    })
}

fn plugin_image_bytes(reference: &str, package_root: &Path) -> Option<(Vec<u8>, bool)> {
    use myxstream_plugins::sdk_provider::display::{decode_image_data_uri, open_package_picture};
    let trimmed = reference.trim_start();
    if trimmed.starts_with("<svg") || trimmed.starts_with("<?xml") {
        return (reference.len() <= myxstream_render::MAX_PLUGIN_SVG_BYTES)
            .then(|| (reference.as_bytes().to_vec(), true));
    }
    if reference
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
    {
        return decode_image_data_uri(reference);
    }
    let (file, svg) = open_package_picture(package_root, reference)?;
    let bound = if svg {
        myxstream_render::MAX_PLUGIN_SVG_BYTES
    } else {
        MAX_FILE_BYTES
    };
    let mut bytes = Vec::new();
    file.take(u64::try_from(bound).ok()?.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    // Pass one extra SVG byte to the bounded renderer so it can report
    // a refusal without reading the rest of the file.
    (!bytes.is_empty() && (svg || bytes.len() <= bound)).then_some((bytes, svg))
}

pub(super) fn thumbnail(
    raster: myxstream_artwork::Raster,
    maximum: u32,
) -> Option<myxstream_artwork::Raster> {
    if maximum == 0 {
        return None;
    }
    let source_width = raster.width();
    let source_height = raster.height();
    let longest = source_width.max(source_height);
    if longest <= maximum {
        return Some(raster);
    }
    let rounded = |side: u32| {
        u32::try_from(
            (u64::from(side) * u64::from(maximum) + u64::from(longest) / 2) / u64::from(longest),
        )
        .ok()
        .map(|value| value.max(1))
    };
    let width = rounded(source_width)?;
    let height = rounded(source_height)?;
    let source = image::RgbaImage::from_raw(source_width, source_height, raster.into_rgba8())?;
    let resized = image::imageops::resize(&source, width, height, image::imageops::Lanczos3);
    myxstream_artwork::Raster::from_rgba8(width, height, resized.into_raw()).ok()
}

pub(super) fn bundled_catalogue() -> Result<BundledCatalogue, DeckError> {
    let manifest: Value =
        serde_json::from_str(include_str!("../../assets/deck-keys-manifest.json"))
            .map_err(|_| DeckError::Internal("bundled Deck Key manifest is invalid"))?;
    let actions: Value =
        serde_json::from_str(include_str!("../../assets/action-glyph-library.json"))
            .map_err(|_| DeckError::Internal("bundled action-key manifest is invalid"))?;
    let supplied = manifest
        .get("keys")
        .and_then(|value| value.get("builtin"))
        .and_then(Value::as_array)
        .ok_or(DeckError::Internal("bundled Deck Key manifest is invalid"))?;
    let action = actions
        .get("keys")
        .and_then(Value::as_array)
        .ok_or(DeckError::Internal(
            "bundled action-key manifest is invalid",
        ))?;
    let brand = manifest
        .get("keys")
        .and_then(|value| value.get("brand"))
        .and_then(Value::as_array)
        .ok_or(DeckError::Internal("bundled Deck Key manifest is invalid"))?;
    let mut blobs = Vec::new();
    let key_pack = bundled_pack(
        "app.myxstream.keys",
        "myXstream Deck Keys",
        supplied.iter().chain(action),
        &mut blobs,
    )?;
    let brand_pack = bundled_pack(
        "app.myxstream.brand-keys",
        "myXstream Brand Keys",
        brand.iter(),
        &mut blobs,
    )?;
    Ok((vec![key_pack, brand_pack], blobs))
}

fn bundled_pack<'a>(
    id: &str,
    name: &str,
    rows: impl Iterator<Item = &'a Value>,
    blobs: &mut Vec<BundledBlob>,
) -> Result<IconPack, DeckError> {
    let package =
        PackageId::new(id).map_err(|_| DeckError::Internal("bundled pack id is invalid"))?;
    let mut icons = Vec::new();
    for row in rows {
        let key = row
            .get("id")
            .or_else(|| row.get("glyph"))
            .and_then(Value::as_str)
            .ok_or(DeckError::Internal("bundled icon id is invalid"))?;
        let stable = Digest::of(format!("{id}:{key}").as_bytes());
        let icon_id = stable
            .as_str()
            .get(..32)
            .ok_or(DeckError::Internal("bundled icon id is invalid"))?;
        let bytes = crate::glyphs::generated_reference(key)
            .ok_or(DeckError::Internal("bundled icon reference is invalid"))?
            .to_vec();
        // These compile-time references are frozen 144 px Deck Key PNGs.
        // They are trusted application assets,
        // so startup does not repeatedly run the untrusted decoder over all
        // 100 icons; any external image still goes through myxstream-artwork.
        let facts = ImageFacts {
            format: SourceFormat::Png,
            width: 144,
            height: 144,
        };
        let digest = Digest::of(&bytes);
        let asset = Asset::from_digest(&digest);
        blobs.push((
            digest,
            bytes.clone(), // clone: the blob row and retained bundled payload are published together.
            blob_entry(&bytes, facts)?,
        ));
        let mut tags = Vec::new();
        for tag in [
            row.get("id").and_then(Value::as_str).unwrap_or(key),
            row.get("glyph").and_then(Value::as_str).unwrap_or(key),
            row.get("role").and_then(Value::as_str).unwrap_or("brand"),
            "deck key",
        ] {
            tags.push(
                ExternalText::new(tag).ok_or(DeckError::Internal("bundled icon tag is invalid"))?,
            );
        }
        if let Some(extra) = row.get("tags").and_then(Value::as_array) {
            for tag in extra {
                tags.push(
                    ExternalText::new(
                        tag.as_str()
                            .ok_or(DeckError::Internal("bundled icon tag is invalid"))?,
                    )
                    .ok_or(DeckError::Internal("bundled icon tag is invalid"))?,
                );
            }
        }
        icons.push(Icon {
            id: Id::new(icon_id).map_err(|_| DeckError::Internal("bundled icon id is invalid"))?,
            name: ExternalText::new(
                row.get("label")
                    .and_then(Value::as_str)
                    .ok_or(DeckError::Internal("bundled icon name is invalid"))?,
            )
            .ok_or(DeckError::Internal("bundled icon name is invalid"))?,
            asset,
            tags,
            extra: Map::new(),
        });
    }
    Ok(IconPack {
        id: package,
        name: ExternalText::new(name).ok_or(DeckError::Internal("bundled pack name is invalid"))?,
        author: ExternalText::new("myXstream")
            .ok_or(DeckError::Internal("bundled pack author is invalid"))?,
        version: ExternalText::new("1")
            .ok_or(DeckError::Internal("bundled pack version is invalid"))?,
        source: IconPackSource::Bundled,
        archive_sha256: Digest::of(id.as_bytes()),
        icons,
        extra: Map::new(),
    })
}

pub(super) fn ordered_packs(index: &AssetIndex) -> Vec<&IconPack> {
    let mut bundled = index
        .icon_packs
        .iter()
        .filter(|pack| pack.source == IconPackSource::Bundled)
        .collect::<Vec<_>>();
    let mut imported = index
        .icon_packs
        .iter()
        .filter(|pack| pack.source == IconPackSource::Imported)
        .collect::<Vec<_>>();
    bundled.sort_by_key(|pack| {
        RESERVED_PACK_IDS
            .iter()
            .position(|id| *id == pack.id.as_str())
            .unwrap_or(RESERVED_PACK_IDS.len())
    });
    imported.sort_by(|left, right| {
        casefold(left.name.as_str())
            .cmp(&casefold(right.name.as_str()))
            .then_with(|| left.id.cmp(&right.id))
    });
    bundled.extend(imported);
    bundled
}

pub(super) fn pack_summaries(
    index: &AssetIndex,
) -> Result<BTreeMap<PackageId, dto::IconPackSummary>, DeckError> {
    ordered_packs(index)
        .into_iter()
        .map(|pack| {
            crate::wire::icon_pack_summary(pack)
                .map(|summary| (pack.id.clone(), summary)) // clone: the delta map owns the pack identity.
                .map_err(|_| DeckError::Internal("stored icon pack does not fit wire"))
        })
        .collect()
}

pub(super) fn overlay_bundled(index: &mut AssetIndex, packs: &[IconPack], blobs: &[BundledBlob]) {
    index
        .icon_packs
        .retain(|pack| pack.source != IconPackSource::Bundled);
    index.icon_packs.splice(0..0, packs.iter().cloned());
    for (digest, _, entry) in blobs {
        index
            .blobs
            .entry(digest.clone()) // clone: the overlay owns the compiled digest.
            .or_insert_with(|| entry.clone()); // clone: the overlay owns the compiled row.
    }
}

pub(super) fn ensure_loaded(state: &State) -> Result<(), DeckError> {
    if state.load_failed {
        Err(store_not_loaded(StoreError::InvalidItem))
    } else {
        Ok(())
    }
}

pub(super) fn count(value: usize) -> Result<Count, DeckError> {
    let value = u64::try_from(value).map_err(|_| DeckError::RevisionExhausted)?;
    Count::new(value).ok_or(DeckError::RevisionExhausted)
}

pub(super) fn blob_entry(bytes: &[u8], facts: ImageFacts) -> Result<BlobEntry, DeckError> {
    let size = BlobSize::new(i64::try_from(bytes.len()).unwrap_or(i64::MAX))
        .ok_or(DeckError::FileContent(FileCheck::ImageSize))?;
    let width = Side::new(i64::from(facts.width))
        .ok_or(DeckError::FileContent(FileCheck::ImageDimensions))?;
    let height = Side::new(i64::from(facts.height))
        .ok_or(DeckError::FileContent(FileCheck::ImageDimensions))?;
    let dimensions =
        Dimensions::new(width, height).ok_or(DeckError::FileContent(FileCheck::ImageDimensions))?;
    let timestamp = CoreTimestamp::new(time::OffsetDateTime::now_utc())
        .ok()
        .and_then(StoredTimestamp::from_timestamp)
        .ok_or(DeckError::Internal(
            "wall clock is outside timestamp bounds",
        ))?;
    Ok(BlobEntry {
        size,
        media_type: match facts.format {
            SourceFormat::Png => MediaType::Png,
            SourceFormat::Jpeg => MediaType::Jpeg,
            SourceFormat::Webp => MediaType::Webp,
        },
        dimensions: Some(dimensions),
        created_at: timestamp,
        source: None,
        extra: Map::new(),
    })
}

pub(super) fn put_blob(
    roots: &Roots,
    digest: &Digest,
    bytes: &[u8],
) -> Result<BlobOutcome, DeckError> {
    let directory = roots.data_dir().join("assets").join("blobs");
    Blob::new(roots.data_dir(), directory, BlobKind::AuthoredAsset)
        .put(digest.as_str(), bytes)
        .map_err(|error| store_save(&error))
}

pub(super) fn remove_asset_blobs(roots: &Roots, digests: &[Digest]) {
    for digest in digests {
        let _ = std::fs::remove_file(
            roots
                .data_dir()
                .join("assets")
                .join("blobs")
                .join(format!("{}.blob", digest.as_str())),
        );
    }
}

pub(super) fn restore_index(
    roots: &Roots,
    gate: &mut PersistAfterLoad,
    previous: &AssetIndex,
) -> Result<(), DeckError> {
    let bytes = previous
        .encode()
        .map_err(|_| DeckError::Internal("prior asset index is invalid"))?;
    let file = AtomicConfig::for_store(roots, Store::AssetIndex, None)
        .map_err(|error| store_save(&error))?;
    let locks = LockSet::exclusive(
        roots,
        [file.lock().clone()], // clone: the rollback lock set owns the index lock name.
    )
    .map_err(|error| store_save(&error))?;
    file.commit(&locks, gate, &bytes)
        .map(drop)
        .map_err(|error| store_save(&error))
}

pub(super) fn publish_index(
    roots: &Roots,
    gate: &mut PersistAfterLoad,
    next: AssetIndex,
) -> Result<AssetIndex, DeckError> {
    let file = AtomicConfig::for_store(roots, Store::AssetIndex, None)
        .map_err(|error| store_save(&error))?;
    let locks = LockSet::exclusive(
        roots,
        [file.lock().clone()], // clone: the lock set owns the asset-index lock name.
    )
    .map_err(|error| store_save(&error))?;
    publish_index_locked(roots, gate, next, &locks)
}

pub(super) fn publish_index_locked(
    roots: &Roots,
    gate: &mut PersistAfterLoad,
    mut next: AssetIndex,
    locks: &LockSet,
) -> Result<AssetIndex, DeckError> {
    next.revision = next.revision.next().ok_or(DeckError::RevisionExhausted)?;
    let bytes = next
        .encode()
        .map_err(|_| DeckError::Internal("asset index candidate is invalid"))?;
    let file = AtomicConfig::for_store(roots, Store::AssetIndex, None)
        .map_err(|error| store_save(&error))?;
    match file
        .commit(locks, gate, &bytes)
        .map_err(|error| store_save(&error))?
    {
        Commit::Published | Commit::Unchanged => Ok(next),
    }
}

pub(super) fn store_not_loaded(_error: StoreError) -> DeckError {
    DeckError::StoreNotLoaded {
        store: DeckStore::AssetIndex,
        item: None,
    }
}

pub(super) fn store_save(error: &StoreError) -> DeckError {
    if matches!(error, StoreError::DurabilityUncertain { .. }) {
        DeckError::SaveUnconfirmed {
            store: DeckStore::AssetIndex,
            item: None,
        }
    } else {
        DeckError::NotSaved {
            store: DeckStore::AssetIndex,
            item: None,
        }
    }
}

pub(super) fn map_restore_error(error: &RestoreError) -> DeckError {
    use myxstream_ipc::dto::deck::store::BackupStore;
    match error {
        RestoreError::NoBackup => DeckError::NoBackup {
            store: BackupStore::AssetIndex,
            item: None,
        },
        RestoreError::InvalidBackup { reason } => DeckError::InvalidBackup {
            store: BackupStore::AssetIndex,
            item: None,
            reason: *reason,
        },
        RestoreError::DurabilityUncertain { .. }
        | RestoreError::ReloadFailed { .. }
        | RestoreError::MovedAsideNotPublished { .. } => DeckError::SaveUnconfirmed {
            store: DeckStore::AssetIndex,
            item: None,
        },
        _ => DeckError::NotSaved {
            store: DeckStore::AssetIndex,
            item: None,
        },
    }
}

pub(super) fn decode_error(error: DecodeError) -> DeckError {
    DeckError::FileContent(match error {
        DecodeError::Format => FileCheck::ImageFormat,
        DecodeError::Size => FileCheck::ImageSize,
        DecodeError::Animated => FileCheck::ImageAnimated,
        DecodeError::Dimensions => FileCheck::ImageDimensions,
        _ => FileCheck::ImageDecode,
    })
}

pub(crate) fn read_regular(path: &Path, maximum: usize) -> Result<Vec<u8>, DeckError> {
    let fd = open(
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .map_err(|_| DeckError::NotAFile)?;
    let mut file = File::from(fd);
    let metadata = file.metadata().map_err(|_| DeckError::NotAFile)?;
    if !metadata.file_type().is_file() {
        return Err(DeckError::NotAFile);
    }
    if metadata.len() > u64::try_from(maximum).unwrap_or(u64::MAX) {
        return Err(file_too_large(maximum));
    }
    let take = u64::try_from(maximum).unwrap_or(u64::MAX).saturating_add(1);
    let mut bytes = Vec::new();
    file.by_ref()
        .take(take)
        .read_to_end(&mut bytes)
        .map_err(|_| DeckError::NotAFile)?;
    if bytes.len() > maximum {
        return Err(file_too_large(maximum));
    }
    Ok(bytes)
}

pub(super) fn file_too_large(maximum: usize) -> DeckError {
    DeckError::FileTooLarge(
        Count::new(u64::try_from(maximum).unwrap_or(u64::MAX)).unwrap_or(Count::MAX),
    )
}

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(crate) use fixture_tests::test_bundled_png;
