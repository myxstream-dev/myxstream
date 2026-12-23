//! Asset library persistence, import, and mutation operations.

use crate::wire::wire_invariant;

#[cfg(all(test, not(debug_assertions)))]
use super::FastTestDecoder;
use super::{
    Arc, ArchiveAssetRollback, ArtworkDecoder, Asset, AssetIndex, AssetRestore, AssetSweep,
    AtomicConfig, BTreeMap, BTreeSet, Blob, BlobKind, BlobOutcome, BoundedVec, DeckError,
    DecodeGate, Digest, EntryKind, FileCheck, Icon, IconPack, IconPackSource, IconSource, Id,
    ImageDecoder, ImageFacts, ImportedAsset, ImportedPack, Inner, Library, Loaded, LockName,
    LockSet, MAX_ARCHIVE_BYTES, MAX_FILE_BYTES, MAX_IMPORTED_ICON_PACKS, Map, Mutex, PackHeader,
    PackageId, Path, PersistAfterLoad, PreparedArchiveAssets, ResolvedCache, Roots, State,
    StateImage, Store, admit_icon_pack, blob_entry, bundled_catalogue, count, decode_error, dto,
    ensure_loaded, list_directory, map_restore_error, ordered_packs, overlay_bundled,
    pack_summaries, parse_icon_pack, publish_index, publish_index_locked, put_blob, random_id,
    read_regular, remove_asset_blobs, remove_regular_entries, reserved_pack, store_not_loaded,
    store_save, trusted_base,
};

impl Library {
    /// Load and arm D/assets/index.json. A malformed primary is never
    /// replaced or silently reset.
    pub(crate) fn load(roots: Roots) -> Result<Self, DeckError> {
        Self::load_inner(roots, Arc::new(ArtworkDecoder), true, false)
    }

    /// Construct the read-only in-memory fallback when even opening the
    /// asset index failed. The persistence gate deliberately remains
    /// unarmed; bundled artwork is best-effort and no caller can overwrite
    /// the refused primary.
    pub(crate) fn degraded(roots: Roots) -> Self {
        let library = Self {
            inner: Arc::new(Inner {
                roots,
                state: Mutex::new(State {
                    index: AssetIndex::default(),
                    load_failed: true,
                    load_failure: Some(myxstream_store::FailureReason::Io),
                }),
                publication: Mutex::new(PersistAfterLoad::default()),
                decodes: Arc::new(DecodeGate::new()),
                pack: Arc::new(tokio::sync::Semaphore::new(1)),
                decoder: Arc::new(ArtworkDecoder),
                resolved: Mutex::new(ResolvedCache::new()),
                plugin_svgs: Mutex::new(BTreeMap::new()),
                picture_warnings: Mutex::default(),
            }),
        };
        if let Err(error) = library.install_bundled_degraded() {
            tracing::warn!(?error, "bundled fallback artwork is unavailable");
        }
        library
    }

    /// Whether the asset index failed admission and this library contains
    /// bundled read-only fallback data only.
    pub(crate) fn is_degraded(&self) -> bool {
        self.inner
            .state
            .lock()
            .map_or(true, |state| state.load_failed)
    }

    /// The `asset_index` failure reason when the library is degraded.
    pub(crate) fn load_failure(&self) -> Option<myxstream_store::FailureReason> {
        self.inner
            .state
            .lock()
            .map_or(Some(myxstream_store::FailureReason::Io), |state| {
                state.load_failed.then(|| {
                    state
                        .load_failure
                        .unwrap_or(myxstream_store::FailureReason::Io)
                })
            })
    }

    /// Restore and atomically adopt `asset_index` under the same publication
    /// boundary used by imports and icon-pack mutations.
    pub(crate) fn restore_backup(&self) -> Result<AssetRestore, DeckError> {
        let mut publication = self
            .inner
            .publication
            .lock()
            .map_err(|_| DeckError::Internal("asset publication lock poisoned"))?;
        let file = AtomicConfig::for_store(&self.inner.roots, Store::AssetIndex, None)
            .map_err(|error| store_save(&error))?;
        let locks = LockSet::exclusive(&self.inner.roots, [LockName::Assets])
            .map_err(|error| store_save(&error))?;
        let before = {
            let state = self
                .inner
                .state
                .lock()
                .map_err(|_| DeckError::Internal("asset state lock poisoned"))?;
            pack_summaries(&state.index)?
        };
        let (bundled_packs, bundled_blobs) = bundled_catalogue()?;
        let mut candidate = None;
        let mut after = None;
        file.restore_backup(&locks, &mut publication, |bytes| {
            let mut index = AssetIndex::decode(bytes)
                .map_err(|error| crate::stores::load_reason(error.reason()))?;
            overlay_bundled(&mut index, &bundled_packs, &bundled_blobs);
            let summaries =
                pack_summaries(&index).map_err(|_| myxstream_store::FailureReason::Bounds)?;
            candidate = Some(index);
            after = Some(summaries);
            Ok(())
        })
        .map_err(|error| map_restore_error(&error))?;
        let index = candidate.ok_or(DeckError::Internal("restored asset index was not decoded"))?;
        {
            let mut state = self
                .inner
                .state
                .lock()
                .map_err(|_| DeckError::Internal("asset state lock poisoned"))?;
            state.index = index;
            state.load_failed = false;
            state.load_failure = None;
        }
        self.inner
            .resolved
            .lock()
            .map_err(|_| DeckError::Internal("resolved image cache lock poisoned"))?
            .clear();
        let after = after.ok_or(DeckError::Internal(
            "restored asset summaries were not decoded",
        ))?;
        let changed = after
            .iter()
            .filter(|(id, summary)| before.get(*id) != Some(*summary))
            .map(|(_, summary)| summary.clone()) // clone: the notification owns the adopted summary.
            .collect();
        let removed = before
            .keys()
            .filter(|id| !after.contains_key(*id))
            .cloned()
            .collect();
        Ok(AssetRestore { changed, removed })
    }

    /// Removes crash-published plugin resource rows and asset blobs that the
    /// admitted catalogue does not reference. The publication mutex orders
    /// this daemon's writers and `D/locks/assets.lock` is held from before the
    /// candidate is built until the last blob is unlinked.
    /// Blob removal follows the durable, revision-bumped index publication,
    /// so an interrupted sweep is safe to repeat.
    pub(crate) fn sweep_orphans(
        &self,
        controls: &BTreeSet<(Id, Id)>,
        catalog_assets: &BTreeSet<Digest>,
    ) -> Result<AssetSweep, DeckError> {
        let mut publication = self
            .inner
            .publication
            .lock()
            .map_err(|_| DeckError::Internal("asset publication lock poisoned"))?;
        let locks = LockSet::exclusive(&self.inner.roots, [LockName::Assets])
            .map_err(|error| store_save(&error))?;
        let before = {
            let state = self
                .inner
                .state
                .lock()
                .map_err(|_| DeckError::Internal("asset state lock poisoned"))?;
            ensure_loaded(&state)?;
            state.index.clone() // clone: the candidate is validated and committed before publication.
        };
        let mut next = before.clone(); // clone: failure keeps the exact loaded image.
        next.action_resources.retain(|row| {
            row.resource_id
                .as_str()
                .split_once('/')
                .and_then(|(control, _)| Id::new(control).ok())
                .is_some_and(|control| {
                    // clone: the transient lookup key does not consume the indexed installation id.
                    controls.contains(&(row.installation_id.clone(), control))
                })
        });
        let mut referenced = catalog_assets.clone(); // clone: index-owned references extend the catalog set.
        for pack in &next.icon_packs {
            for icon in &pack.icons {
                if let Ok(digest) = Digest::new(icon.asset.digest()) {
                    referenced.insert(digest);
                }
            }
        }
        for row in &next.action_resources {
            if let Ok(digest) = Digest::new(row.asset.digest()) {
                referenced.insert(digest);
            }
        }
        next.blobs.retain(|digest, _| referenced.contains(digest));
        let mut report = AssetSweep {
            resources: before
                .action_resources
                .len()
                .saturating_sub(next.action_resources.len()),
            blobs: 0,
        };
        if next != before {
            next = publish_index_locked(&self.inner.roots, &mut publication, next, &locks)?;
            self.replace_index(next.clone())?; // clone: file cleanup still reads the retained digest set.
        }

        // A crash can leave a blob before the index publication, so scan
        // the directory rather than considering only rows in the old index.
        let blob_directory = self.inner.roots.data_dir().join("assets/blobs");
        let base = trusted_base(&self.inner.roots, &blob_directory)
            .map_err(|_| DeckError::Internal("orphan asset blob scan failed"))?;
        let entries = list_directory(&base, &blob_directory)
            .map_err(|_| DeckError::Internal("orphan asset blob scan failed"))?
            .unwrap_or_default();
        let remove = entries
            .into_iter()
            .filter_map(|(name, kind)| {
                let retained = name
                    .to_str()
                    .and_then(|name| name.strip_suffix(".blob"))
                    .and_then(|digest| Digest::new(digest).ok())
                    .is_some_and(|digest| next.blobs.contains_key(&digest));
                (!retained && kind == EntryKind::File).then_some(name)
            })
            .collect::<Vec<_>>();
        report.blobs = remove_regular_entries(&base, &blob_directory, &remove)
            .map_err(|_| DeckError::Internal("orphan asset blob removal failed"))?;
        if next != before || report.blobs != 0 {
            self.inner
                .resolved
                .lock()
                .map_err(|_| DeckError::Internal("asset cache lock poisoned"))?
                .clear();
        }
        Ok(report)
    }

    #[cfg(all(test, not(debug_assertions)))]
    pub(crate) fn load_fast_decode_test(roots: Roots) -> Result<Self, DeckError> {
        Self::load_inner(roots, Arc::new(FastTestDecoder), false, false)
    }

    fn load_inner(
        roots: Roots,
        decoder: Arc<dyn ImageDecoder>,
        persist_bundled_blobs: bool,
        inject_hydration_io: bool,
    ) -> Result<Self, DeckError> {
        let file =
            AtomicConfig::for_store(&roots, Store::AssetIndex, None).map_err(store_not_loaded)?;
        let locks = LockSet::exclusive(
            &roots,
            [file.lock().clone()], // clone: the lock set owns the asset-index lock name.
        )
        .map_err(store_not_loaded)?;
        let loaded = file.load(&locks);
        let (index, snapshot, load_failure) = match loaded {
            Ok(Loaded::Primary {
                bytes, snapshot, ..
            }) => match AssetIndex::decode(&bytes) {
                Ok(index) => (index, Some(snapshot), None),
                Err(error) => (
                    AssetIndex::default(),
                    None,
                    Some(crate::stores::load_reason(error.reason())),
                ),
            },
            Ok(Loaded::FirstRun { snapshot }) => (AssetIndex::default(), Some(snapshot), None),
            Ok(Loaded::RecoveryNeeded) => (
                AssetIndex::default(),
                None,
                Some(myxstream_store::FailureReason::RecoveryNeeded),
            ),
            Err(error) => (AssetIndex::default(), None, Some(error.failure_reason())),
        };
        let load_failed = load_failure.is_some();
        let mut gate = PersistAfterLoad::default();
        if let Some(snapshot) = snapshot {
            gate.arm(snapshot);
        }
        // Hydration publishes through a fresh lock acquisition; release the
        // load lock before entering that normal mutation path.
        drop(locks);
        drop(file);
        let library = Self {
            inner: Arc::new(Inner {
                roots,
                state: Mutex::new(State {
                    index,
                    load_failed,
                    load_failure,
                }),
                publication: Mutex::new(gate),
                decodes: Arc::new(DecodeGate::new()),
                pack: Arc::new(tokio::sync::Semaphore::new(1)),
                decoder,
                resolved: Mutex::new(ResolvedCache::new()),
                plugin_svgs: Mutex::new(BTreeMap::new()),
                picture_warnings: Mutex::default(),
            }),
        };
        if load_failed {
            library.install_bundled_degraded()?;
            return Ok(library);
        }
        #[cfg(test)]
        if inject_hydration_io {
            // Arm only after loading the ordinary store: the test seam is
            // specifically a bundled-pack installation failure.
            myxstream_store::fail_directory_sync_after(0);
        }
        #[cfg(not(test))]
        let _ = inject_hydration_io;
        if let Err(error) = library.hydrate_bundled(persist_bundled_blobs) {
            tracing::warn!(reason = ?error, "bundled icon-pack hydration is not durable");
            library.install_bundled_degraded()?;
        }
        Ok(library)
    }

    /// Import one still PNG/JPEG/WebP from an already-admitted client path.
    pub(crate) async fn import(&self, path: &Path) -> Result<ImportedAsset, DeckError> {
        let path = path.to_path_buf();
        let bytes = tokio::task::spawn_blocking(move || read_regular(&path, MAX_FILE_BYTES))
            .await
            .map_err(|_| DeckError::Internal("asset read worker failed"))??;
        let facts = self.decode(&bytes).await?;
        let this = self.clone(); // clone: the D6 worker owns the actor handle and admitted bytes.
        tokio::task::spawn_blocking(move || this.commit_asset(&bytes, facts))
            .await
            .map_err(|_| DeckError::Internal("asset persistence worker failed"))?
    }

    /// Imports immutable package-owned image bytes through the same decode,
    /// content-addressed blob, and index publication path as a client file.
    pub(crate) async fn import_bytes(
        &self,
        bytes: &'static [u8],
    ) -> Result<ImportedAsset, DeckError> {
        let facts = self.decode(bytes).await?;
        let this = self.clone(); // clone: the blocking publisher owns the library actor handle.
        tokio::task::spawn_blocking(move || this.commit_asset(bytes, facts))
            .await
            .map_err(|_| DeckError::Internal("asset persistence worker failed"))?
    }

    /// Validate every archive blob before publishing any of them, then add
    /// all missing rows in one asset-index commit.
    pub(crate) async fn stage_archive_assets(
        &self,
        assets: BTreeMap<Digest, Vec<u8>>,
    ) -> Result<(), DeckError> {
        let admitted = self.prepare_archive_assets(assets).await?;
        let this = self.clone(); // clone: the D6 worker owns all admitted immutable blobs.
        tokio::task::spawn_blocking(move || this.commit_prepared_archive_assets(admitted))
            .await
            .map_err(|_| DeckError::Internal("archive asset persistence worker failed"))?
    }

    /// Decode and digest-check a resource set without publishing it. Device
    /// restore performs this before entering the profile slot.
    pub(crate) async fn prepare_archive_assets(
        &self,
        assets: BTreeMap<Digest, Vec<u8>>,
    ) -> Result<PreparedArchiveAssets, DeckError> {
        let mut admitted = Vec::with_capacity(assets.len());
        for (digest, bytes) in assets {
            admitted.push(self.admit_archive_asset(digest, bytes).await?);
        }
        Ok(PreparedArchiveAssets(admitted))
    }

    /// Publish an already admitted resource set. Device restore calls this
    /// synchronously from its profile-slot transaction, before the journal.
    pub(crate) fn commit_prepared_archive_assets(
        &self,
        admitted: PreparedArchiveAssets,
    ) -> Result<(), DeckError> {
        self.commit_archive_assets_transactional(admitted).map(drop)
    }

    /// Publish admitted profile artwork before a catalogue write and return an
    /// undo token for a later catalogue refusal.
    pub(crate) fn commit_archive_assets_transactional(
        &self,
        admitted: PreparedArchiveAssets,
    ) -> Result<ArchiveAssetRollback, DeckError> {
        self.commit_archive_assets(admitted.0)
    }

    /// Decode and hash-check a complete archive resource set without
    /// publishing blobs or the asset index. Inspect methods use this same
    /// admission path as import/restore.
    pub(crate) async fn validate_archive_assets(
        &self,
        assets: &BTreeMap<Digest, Vec<u8>>,
    ) -> Result<(), DeckError> {
        for (digest, bytes) in assets {
            if Digest::of(bytes) != *digest {
                return Err(DeckError::FileContent(FileCheck::ProfileResources));
            }
            let facts = self.decode(bytes).await.map_err(|error| match error {
                DeckError::FileContent(_) => DeckError::FileContent(FileCheck::ProfileResources),
                other => other,
            })?;
            let _ = facts;
        }
        Ok(())
    }

    async fn admit_archive_asset(
        &self,
        digest: Digest,
        bytes: Vec<u8>,
    ) -> Result<(Digest, Vec<u8>, ImageFacts), DeckError> {
        if Digest::of(&bytes) != digest {
            return Err(DeckError::FileContent(FileCheck::ProfileResources));
        }
        let facts = self.decode(&bytes).await.map_err(|error| match error {
            DeckError::FileContent(_) => DeckError::FileContent(FileCheck::ProfileResources),
            other => other,
        })?;
        Ok((digest, bytes, facts))
    }

    /// Does this library hold the referenced asset?
    pub(crate) fn holds_asset(&self, reference: &str) -> bool {
        let Some(digest) = Asset::new(reference)
            .ok()
            .and_then(|asset| Digest::new(asset.digest()).ok())
        else {
            return false;
        };
        self.inner
            .state
            .lock()
            .is_ok_and(|state| state.index.blobs.contains_key(&digest))
    }

    /// Read and revalidate exact blobs for an export. Missing or mismatched
    /// dependencies refuse the supposedly self-contained archive.
    pub(crate) async fn export_assets(
        &self,
        digests: &BTreeSet<Digest>,
        check: FileCheck,
    ) -> Result<BTreeMap<Digest, Vec<u8>>, DeckError> {
        let missing = |digest: &Digest| {
            if check == FileCheck::BackupResources {
                DeckError::BackupImageMissing(format!("asset:{}", digest.as_str()), None)
            } else {
                DeckError::FileContent(check)
            }
        };
        {
            let state = self
                .inner
                .state
                .lock()
                .map_err(|_| DeckError::Internal("asset state lock poisoned"))?;
            if let Some(digest) = digests
                .iter()
                .find(|digest| !state.index.blobs.contains_key(*digest))
            {
                return Err(missing(digest));
            }
        }
        let mut exported = BTreeMap::new();
        for digest in digests {
            let path = self
                .inner
                .roots
                .data_dir()
                .join("assets")
                .join("blobs")
                .join(format!("{}.blob", digest.as_str()));
            let bytes = tokio::task::spawn_blocking(move || read_regular(&path, MAX_FILE_BYTES))
                .await
                .map_err(|_| DeckError::Internal("asset read worker failed"))?
                .map_err(|_| missing(digest))?;
            if Digest::of(&bytes) != *digest {
                return Err(missing(digest));
            }
            // Export is a byte-for-byte operation. The asset index admitted
            // this blob at its writer; SVG/BMP rows must remain exportable
            // even though the untrusted raster importer admits only three
            // still formats.
            exported.insert(digest.clone(), bytes); // clone: archive member inventory owns the digest key.
        }
        Ok(exported)
    }

    /// Import or replace one external .streamDeckIconPack.
    pub(crate) async fn import_pack(&self, path: &Path) -> Result<ImportedPack, DeckError> {
        if !path
            .as_os_str()
            .to_str()
            .is_some_and(|value| value.ends_with(".streamDeckIconPack"))
        {
            return Err(DeckError::FileContent(FileCheck::Archive));
        }
        let _pack = Arc::clone(&self.inner.pack) // clone: the permit owns the daemon-wide pack semaphore.
            .acquire_owned()
            .await
            .map_err(|_| DeckError::Internal("icon-pack slot closed"))?;
        let path = path.to_path_buf();
        let (admitted, parsed) = tokio::task::spawn_blocking(move || {
            let raw = read_regular(
                &path,
                usize::try_from(MAX_ARCHIVE_BYTES).unwrap_or(usize::MAX),
            )?;
            let admitted = admit_icon_pack(&raw)?;
            let parsed = parse_icon_pack(&admitted)?;
            Ok::<_, DeckError>((admitted, parsed))
        })
        .await
        .map_err(|_| DeckError::Internal("icon-pack admission worker failed"))??;
        let mut decoded = Vec::with_capacity(parsed.icons.len());
        for source in parsed.icons {
            let bytes = admitted
                .files
                .get(&source.member)
                .cloned()
                .ok_or(DeckError::FileContent(FileCheck::IconPackImage))?;
            let facts = self.decode(&bytes).await.map_err(|error| match error {
                DeckError::FileContent(_) => DeckError::FileContent(FileCheck::IconPackImage),
                other => other,
            })?;
            decoded.push((source, bytes, facts));
        }
        let this = self.clone(); // clone: the D6 worker owns the parsed pack and index actor.
        tokio::task::spawn_blocking(move || {
            this.commit_pack(admitted.sha256, parsed.header, decoded)
        })
        .await
        .map_err(|_| DeckError::Internal("icon-pack persistence worker failed"))?
    }

    /// Remove an imported pack. Blobs remain content-addressed roots for
    /// controls that still reference them.
    pub(crate) async fn remove_pack(&self, id: &PackageId) -> Result<PackageId, DeckError> {
        if reserved_pack(id.as_str()) {
            return Err(DeckError::BundledIconPack);
        }
        let _pack = Arc::clone(&self.inner.pack) // clone: the permit owns the daemon-wide pack semaphore.
            .acquire_owned()
            .await
            .map_err(|_| DeckError::Internal("icon-pack slot closed"))?;
        let this = self.clone(); // clone: the D6 worker owns the actor handle and requested id.
        let id = id.clone(); // clone: mutation and reply retain the pack identity independently.
        tokio::task::spawn_blocking(move || this.commit_remove(id))
            .await
            .map_err(|_| DeckError::Internal("icon-pack persistence worker failed"))?
    }

    /// List headers in specified pack order: bundled rows, then imported
    /// rows by Unicode case-folded name and exact id.
    pub(crate) fn packs(&self) -> Result<Vec<dto::IconPackSummary>, DeckError> {
        let state = self
            .inner
            .state
            .lock()
            .map_err(|_| DeckError::Internal("asset state lock poisoned"))?;
        ordered_packs(&state.index)
            .into_iter()
            .map(crate::wire::icon_pack_summary)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| DeckError::Internal("stored icon pack does not fit wire"))
    }

    /// Resolve the action-resource rows owned by one installed package for
    /// a Format-3 projection. Resource ids use `<control-id>/<key>`; bytes
    /// are verified and copied exactly, without image decoding.
    pub(crate) fn format3_resources(
        &self,
        installation: &Id,
        controls: &[Id],
    ) -> Result<
        BTreeMap<Id, BTreeMap<String, crate::interchange::format3::Format3Resource>>,
        DeckError,
    > {
        let wanted = controls.iter().collect::<BTreeSet<_>>();
        let resources = {
            let state = self
                .inner
                .state
                .lock()
                .map_err(|_| DeckError::Internal("asset state lock poisoned"))?;
            ensure_loaded(&state)?;
            state
                .index
                .action_resources
                .iter()
                .filter(|row| &row.installation_id == installation)
                .cloned()
                .collect::<Vec<_>>()
        };
        let mut result = BTreeMap::new();
        for row in resources {
            let (control, key) = row
                .resource_id
                .as_str()
                .split_once('/')
                .ok_or(DeckError::NotBundledProfile)?;
            let control = Id::new(control).map_err(|_| DeckError::NotBundledProfile)?;
            if !wanted.contains(&control) {
                continue;
            }
            let basename = row
                .public_file_name()
                .ok_or(DeckError::NotBundledProfile)?
                .to_owned();
            let digest =
                Digest::new(row.asset.digest()).map_err(|_| DeckError::NotBundledProfile)?;
            let path = self
                .inner
                .roots
                .data_dir()
                .join("assets")
                .join("blobs")
                .join(format!("{}.blob", digest.as_str()));
            let bytes =
                read_regular(&path, MAX_FILE_BYTES).map_err(|_| DeckError::NotBundledProfile)?;
            if Digest::of(&bytes) != digest {
                return Err(DeckError::NotBundledProfile);
            }
            let previous = result.entry(control).or_insert_with(BTreeMap::new).insert(
                key.to_owned(),
                crate::interchange::format3::Format3Resource { basename, bytes },
            );
            if previous.is_some() {
                return Err(DeckError::NotBundledProfile);
            }
        }
        Ok(result)
    }

    /// Page through icon metadata. Every requested preview calls the render
    /// seam; only an individual rendering failure becomes `None`.
    pub(crate) async fn icons(
        &self,
        params: &dto::IconListParams,
        renderer: &dyn crate::rpc::RenderSeam,
    ) -> Result<dto::IconListResult, DeckError> {
        let selected = params.parts().pack_id.as_ref();
        let icons = {
            let state = self
                .inner
                .state
                .lock()
                .map_err(|_| DeckError::Internal("asset state lock poisoned"))?;
            if let Some(id) = selected
                && !state.index.icon_packs.iter().any(|pack| &pack.id == id)
            {
                return Err(DeckError::IconPackNotInstalled(id.clone())); // clone: the refusal owns the request identity.
            }
            ordered_packs(&state.index)
                .into_iter()
                .filter(|pack| selected.is_none_or(|id| &pack.id == id))
                .flat_map(|pack| {
                    let bundled = pack.source == IconPackSource::Bundled;
                    pack.icons
                        .iter()
                        .cloned()
                        // clone: each returned icon row owns its pack identity.
                        .map(move |icon| (pack.id.clone(), bundled, icon))
                })
                .collect::<Vec<_>>()
        };
        let total = icons.len();
        let offset = params
            .parts()
            .offset
            .and_then(|value| usize::try_from(value.get()).ok())
            .unwrap_or(0)
            .min(total);
        let limit = usize::try_from(params.parts().effective_limit()).unwrap_or(0);
        let end = offset.saturating_add(limit).min(total);
        let mut page = Vec::with_capacity(end.saturating_sub(offset));
        for (pack, bundled, icon) in icons.get(offset..end).unwrap_or_default() {
            // A bundled Deck Key is a theme glyph: the row names it and its
            // preview is composed in the active theme.
            // Every other icon is fixed art, previewed as stored.
            let glyph = bundled
                .then(|| crate::glyphs::theme_glyph_reference(&icon.asset))
                .flatten();
            let preview = if params.parts().previews() {
                let image = match &glyph {
                    // clone: the preview request owns the reference the row also carries.
                    Some(glyph) => Some(glyph.clone()),
                    None => StateImage::new(icon.asset.as_str()),
                };
                match image {
                    Some(image) => renderer.preview_icon(&image).await.ok(),
                    None => None,
                }
            } else {
                None
            };
            page.push(
                crate::wire::icon(pack, icon, glyph.as_ref(), preview)
                    .map_err(|_| DeckError::Internal("stored icon does not fit wire"))?,
            );
        }
        let parts = dto::IconListResultParts {
            revision: myxstream_ipc::types::Revision::ZERO,
            pack_id: selected.cloned(),
            total: count(total)?,
            offset: count(offset)?,
            next_offset: (end < total).then(|| count(end)).transpose()?,
            icons: BoundedVec::new(page)
                .map_err(|error| wire_invariant("icons", "icons", error.reason(), None))?,
        };
        dto::IconListResult::new(parts)
            .map_err(|error| wire_invariant("icons", "IconPage", error.reason(), None))
    }

    pub(super) async fn decode(&self, bytes: &[u8]) -> Result<ImageFacts, DeckError> {
        let gate = Arc::clone(&self.inner.decodes); // clone: the blocking decoder waits on the daemon-wide memory gate.
        let decoder = Arc::clone(&self.inner.decoder); // clone: the worker owns the pure decoder.
        let bytes = bytes.to_vec(); // clone: one decode allocation lives only for this bounded worker.
        tokio::task::spawn_blocking(move || {
            let _permit = gate
                .acquire()
                .ok_or(DeckError::Internal("image decode gate poisoned"))?;
            decoder.decode(&bytes).map_err(decode_error)
        })
        .await
        .map_err(|_| DeckError::Internal("image decode worker failed"))?
    }

    pub(super) fn replace_index(&self, published: AssetIndex) -> Result<(), DeckError> {
        self.inner
            .state
            .lock()
            .map_err(|_| DeckError::Internal("asset state lock poisoned"))?
            .index = published;
        self.inner
            .resolved
            .lock()
            .map_err(|_| DeckError::Internal("resolved image cache lock poisoned"))?
            .clear();
        Ok(())
    }

    pub(super) fn commit_asset(
        &self,
        bytes: &[u8],
        facts: ImageFacts,
    ) -> Result<ImportedAsset, DeckError> {
        let digest = Digest::of(bytes);
        let mut publication = self
            .inner
            .publication
            .lock()
            .map_err(|_| DeckError::Internal("asset publication lock poisoned"))?;
        let current = {
            let state = self
                .inner
                .state
                .lock()
                .map_err(|_| DeckError::Internal("asset state lock poisoned"))?;
            ensure_loaded(&state)?;
            if let Some(entry) = state.index.blobs.get(&digest) {
                let asset = crate::wire::asset_info(&digest, entry)
                    .map_err(|_| DeckError::Internal("stored asset does not fit wire"))?;
                return Ok(ImportedAsset { asset });
            }
            state.index.clone() // clone: writer publication proceeds without blocking snapshot readers.
        };
        let entry = blob_entry(bytes, facts)?;
        let _outcome = put_blob(&self.inner.roots, &digest, bytes)?;
        let mut candidate = current; // clone above isolated publication from concurrent readers.
        candidate.blobs.insert(digest.clone(), entry); // clone: candidate and reply lookup share the digest.
        let published = publish_index(&self.inner.roots, &mut publication, candidate)?;
        let entry = published
            .blobs
            .get(&digest)
            .cloned()
            .ok_or(DeckError::Internal("published asset is absent"))?;
        self.replace_index(published)?;
        Ok(ImportedAsset {
            asset: crate::wire::asset_info(&digest, &entry)
                .map_err(|_| DeckError::Internal("published asset does not fit wire"))?,
        })
    }

    fn commit_archive_assets(
        &self,
        admitted: Vec<(Digest, Vec<u8>, ImageFacts)>,
    ) -> Result<ArchiveAssetRollback, DeckError> {
        if admitted.is_empty() {
            let current = self
                .inner
                .state
                .lock()
                .map_err(|_| DeckError::Internal("asset state lock poisoned"))?
                .index
                // clone: the no-op undo token owns both sides of its equality guard.
                .clone();
            return Ok(ArchiveAssetRollback {
                library: self.clone(), // clone: the no-op undo token retains the library seam.
                // clone: previous and published independently own the same no-op snapshot.
                previous: current.clone(),
                published: current,
                created: Vec::new(),
            });
        }
        let mut publication = self
            .inner
            .publication
            .lock()
            .map_err(|_| DeckError::Internal("asset publication lock poisoned"))?;
        let current = {
            let state = self
                .inner
                .state
                .lock()
                .map_err(|_| DeckError::Internal("asset state lock poisoned"))?;
            ensure_loaded(&state)?;
            state.index.clone() // clone: writer publication proceeds without blocking snapshot readers.
        };
        let mut entries = Vec::with_capacity(admitted.len());
        let mut created = Vec::new();
        for (digest, bytes, facts) in admitted {
            let entry = blob_entry(&bytes, facts)?;
            match put_blob(&self.inner.roots, &digest, &bytes) {
                // clone: cleanup retains the digest while the index entry consumes it.
                Ok(BlobOutcome::Created) => created.push(digest.clone()),
                Ok(BlobOutcome::AlreadyPresent) => {}
                Err(error) => {
                    remove_asset_blobs(&self.inner.roots, &created);
                    return Err(error);
                }
            }
            entries.push((digest, entry));
        }
        let mut candidate = current.clone(); // clone: the undo token retains the exact prior index.
        let mut changed = false;
        for (digest, entry) in entries {
            if let std::collections::btree_map::Entry::Vacant(slot) = candidate.blobs.entry(digest)
            {
                slot.insert(entry);
                changed = true;
            }
        }
        if changed {
            let published = match publish_index(&self.inner.roots, &mut publication, candidate) {
                Ok(published) => published,
                Err(error) => {
                    remove_asset_blobs(&self.inner.roots, &created);
                    return Err(error);
                }
            };
            // clone: in-memory state and the rollback guard independently own the published index.
            self.replace_index(published.clone())?;
            return Ok(ArchiveAssetRollback {
                library: self.clone(), // clone: rollback retains the serialized library seam.
                previous: current,
                published,
                created,
            });
        }
        Ok(ArchiveAssetRollback {
            library: self.clone(), // clone: rollback removes newly-created unindexed blobs.
            // clone: previous and published independently own the unchanged snapshot.
            previous: current.clone(),
            published: current,
            created,
        })
    }

    pub(super) fn commit_pack(
        &self,
        archive_sha256: Digest,
        header: PackHeader,
        decoded: Vec<(IconSource, Vec<u8>, ImageFacts)>,
    ) -> Result<ImportedPack, DeckError> {
        let mut entries = Vec::with_capacity(decoded.len());
        let mut icons = Vec::with_capacity(decoded.len());
        for (source, bytes, facts) in decoded {
            let digest = Digest::of(&bytes);
            entries.push((digest.clone(), bytes.clone(), blob_entry(&bytes, facts)?)); // clone: the icon and staging inventory share immutable source bytes.
            let id = random_id()?;
            icons.push(Icon {
                id,
                name: source.name,
                asset: Asset::from_digest(&digest),
                tags: source.tags,
                extra: Map::new(),
            });
        }
        let mut publication = self
            .inner
            .publication
            .lock()
            .map_err(|_| DeckError::Internal("asset publication lock poisoned"))?;
        let current = {
            let state = self
                .inner
                .state
                .lock()
                .map_err(|_| DeckError::Internal("asset state lock poisoned"))?;
            ensure_loaded(&state)?;
            state.index.clone() // clone: writer publication proceeds without blocking snapshot readers.
        };
        if let Some(existing) = current
            .icon_packs
            .iter()
            .find(|pack| pack.id == header.id && pack.archive_sha256 == archive_sha256)
        {
            return Ok(ImportedPack {
                pack: crate::wire::icon_pack_summary(existing)
                    .map_err(|_| DeckError::Internal("stored icon pack does not fit wire"))?,
                changed: false,
            });
        }
        // The pack-count bound is refused before
        // any icon is copied.
        let imported = current
            .icon_packs
            .iter()
            .filter(|pack| pack.source == IconPackSource::Imported && pack.id != header.id)
            .count();
        if imported >= MAX_IMPORTED_ICON_PACKS {
            return Err(DeckError::TooManyIconPacks);
        }
        for (digest, bytes, _) in &entries {
            let _outcome = put_blob(&self.inner.roots, digest, bytes)?;
        }
        let pack_id = header.id.clone(); // clone: lookup survives moving the id into the stored pack.
        let pack = IconPack {
            id: header.id,
            name: header.name,
            author: header.author,
            version: header.version,
            source: IconPackSource::Imported,
            archive_sha256,
            icons,
            extra: Map::new(),
        };
        let mut candidate = current; // clone above isolates publication from snapshot readers.
        for (digest, _, entry) in entries {
            candidate.blobs.entry(digest).or_insert(entry);
        }
        candidate.icon_packs.retain(|other| other.id != pack.id);
        candidate.icon_packs.push(pack);
        let published = publish_index(&self.inner.roots, &mut publication, candidate)?;
        let stored = published
            .icon_packs
            .iter()
            .find(|candidate| candidate.id == pack_id)
            .cloned()
            .ok_or(DeckError::Internal("published icon pack is absent"))?;
        self.replace_index(published)?;
        Ok(ImportedPack {
            pack: crate::wire::icon_pack_summary(&stored)
                .map_err(|_| DeckError::Internal("published icon pack does not fit wire"))?,
            changed: true,
        })
    }

    fn commit_remove(&self, id: PackageId) -> Result<PackageId, DeckError> {
        let mut publication = self
            .inner
            .publication
            .lock()
            .map_err(|_| DeckError::Internal("asset publication lock poisoned"))?;
        let current = {
            let state = self
                .inner
                .state
                .lock()
                .map_err(|_| DeckError::Internal("asset state lock poisoned"))?;
            ensure_loaded(&state)?;
            state.index.clone() // clone: writer publication proceeds without blocking snapshot readers.
        };
        let Some(pack) = current.icon_packs.iter().find(|pack| pack.id == id) else {
            return Err(DeckError::IconPackNotInstalled(id));
        };
        if pack.source == IconPackSource::Bundled {
            return Err(DeckError::BundledIconPack);
        }
        let mut candidate = current; // clone above keeps the candidate writer-owned.
        candidate.icon_packs.retain(|pack| pack.id != id);
        let published = publish_index(&self.inner.roots, &mut publication, candidate)?;
        self.replace_index(published)?;
        Ok(id)
    }

    fn hydrate_bundled(&self, persist_blobs: bool) -> Result<(), DeckError> {
        // Bundled catalogue construction and pack order.
        let (packs, blobs) = bundled_catalogue()?;
        let mut publication = self
            .inner
            .publication
            .lock()
            .map_err(|_| DeckError::Internal("asset publication lock poisoned"))?;
        let current = {
            let state = self
                .inner
                .state
                .lock()
                .map_err(|_| DeckError::Internal("asset state lock poisoned"))?;
            if state.load_failed {
                return Ok(());
            }
            state.index.clone() // clone: hydration fsyncs never hold the reader lock.
        };
        if persist_blobs {
            let directory = self.inner.roots.data_dir().join("assets").join("blobs");
            Blob::new(
                self.inner.roots.data_dir(),
                directory,
                BlobKind::AuthoredAsset,
            )
            .put_many(
                blobs
                    .iter()
                    .map(|(digest, bytes, _)| (digest.as_str(), bytes.as_slice())),
            )
            .map_err(|error| store_save(&error))?;
        }
        let mut candidate = current; // clone above makes publication an isolated candidate.
        candidate
            .icon_packs
            .retain(|pack| pack.source != IconPackSource::Bundled);
        candidate.icon_packs.splice(0..0, packs);
        for (digest, _, entry) in blobs {
            candidate.blobs.entry(digest).or_insert(entry);
        }
        if candidate
            != self
                .inner
                .state
                .lock()
                .map_err(|_| DeckError::Internal("asset state lock poisoned"))?
                .index
        {
            let published = publish_index(&self.inner.roots, &mut publication, candidate)?;
            self.replace_index(published)?;
        }
        Ok(())
    }

    fn install_bundled_degraded(&self) -> Result<(), DeckError> {
        let (packs, blobs) = bundled_catalogue()?;
        {
            let mut state = self
                .inner
                .state
                .lock()
                .map_err(|_| DeckError::Internal("asset state lock poisoned"))?;
            state.load_failed = true;
            state
                .load_failure
                .get_or_insert(myxstream_store::FailureReason::Io);
            state
                .index
                .icon_packs
                .retain(|pack| pack.source != IconPackSource::Bundled);
            state.index.icon_packs.splice(0..0, packs);
            for (digest, _, entry) in blobs {
                state.index.blobs.entry(digest).or_insert(entry);
            }
        }
        self.inner
            .resolved
            .lock()
            .map_err(|_| DeckError::Internal("resolved image cache lock poisoned"))?
            .clear();
        Ok(())
    }
}

#[cfg(test)]
mod impl_tests;
