//! Archive service entry points and operation ordering.

use super::{
    Arc, ArchiveAdmission, ArchiveFormat, ArchiveService, BACKUP_KIND, BTreeMap, BackupInspection,
    BackupSummary, DeckError, DeviceId, DeviceManifest, Digest, ExternalText, FileCheck, Handle,
    Id, Library, OwnedSemaphorePermit, PROFILE_KIND, Path, PathBuf, Profile, ProfileArchiveSummary,
    ProfileManifest, ReservedRoots, Revision, Roots, Semaphore, Snapshot, View, admit_client_path,
    asset_references, backup_resource_error, backup_summary, catalog_envelope, device_inspection,
    device_settings_assets, encode_archive, insert_assets, inventory, manifest_bytes, now,
    profile_export_value, profile_resource_error, profile_summary_with_name, read_device,
    read_device_worker, read_profile_worker, resolve_existing_prefix, selected_profile,
    unsupported_count, write_destination,
};
use super::{RestoredDevice, format3, plugin_settings, profile_sharing::Sharing};
use crate::error::BackupImageLocation;
use crate::wire::ControlLocation;
use myxstream_deck_model::codec::deck_state::{Collection, Control};

impl ArchiveService {
    pub(crate) fn new(roots: Roots, engine: Handle, assets: Library) -> Self {
        let reserved = Arc::new(ReservedRoots {
            state: [
                resolve_existing_prefix(roots.config_dir()),
                resolve_existing_prefix(roots.data_dir()),
                resolve_existing_prefix(roots.state_dir()),
                resolve_existing_prefix(roots.cache_dir()),
            ],
            runtime: resolve_existing_prefix(roots.runtime_dir()),
        });
        Self {
            roots,
            reserved,
            engine,
            assets,
            format3: None,
            deck_settings: None,
            plugin_store: None,
            // One complete archive operation at a time bounds the admitted
            // compressed + expanded buffers, not merely their decode phase.
            archives: Arc::new(Semaphore::new(1)),
        }
    }

    /// Installs the production package/resource/theme implementation. Daemon
    /// startup supplies the live mapped deck-key receiver and its platform
    /// fallback while constructing the seams in `main`; each export borrows
    /// the receiver's current value.
    pub(crate) fn with_production_format3(
        mut self,
        keys: tokio::sync::watch::Receiver<myxstream_artwork::KeyPalette>,
        desktop_theme: bool,
    ) -> Self {
        self.format3 = Some(Arc::new(format3::ProductionDependencies::new(
            self.roots.clone(), // clone: the service and dependency seam share immutable roots.
            self.assets.clone(), // clone: both service facets share the same asset actor.
            keys,
            desktop_theme,
        )));
        self
    }

    pub(crate) fn with_deck_settings(
        mut self,
        settings: Arc<crate::deck_settings::SettingsStore>,
    ) -> Self {
        self.deck_settings = Some(settings);
        self
    }

    pub(crate) fn with_plugin_store(
        mut self,
        plugin_store: Arc<crate::plugin_host::backend::StoreBackend>,
    ) -> Self {
        self.plugin_store = Some(plugin_store);
        self
    }

    pub(crate) fn assets(&self) -> &Library {
        &self.assets
    }

    pub(crate) fn admit_input_path(&self, path: &Path) -> Result<PathBuf, DeckError> {
        admit_client_path(&self.reserved, path, true)
    }

    pub(crate) async fn export_profile_native(
        &self,
        device: &Id,
        profile: &Id,
        destination: &Path,
        source: View,
        include_unsupported: bool,
    ) -> Result<ProfileArchiveSummary, DeckError> {
        let _archive = self.archive_permit().await?;
        let destination = admit_client_path(&self.reserved, destination, false)?;
        let snapshot = self.engine.read().await?;
        let device = device.clone(); // clone: the blocking worker owns the source identity.
        let profile = profile.clone(); // clone: the blocking worker owns the selected profile identity.
        let actions = self.engine.action_contract();
        let admission_actions = Arc::clone(&actions); // clone: the encoded archive is checked before publication.
        let (profile_bytes, invalid_profile, descriptor, unsupported, sharing, references) =
            tokio::task::spawn_blocking(move || {
                let (mut value, descriptor, typed) =
                    profile_export_value(&snapshot, &device, &profile, source, actions.as_ref())?;
                let unsupported = unsupported_count(&typed.layout, actions.as_ref());
                if unsupported > 0 && !include_unsupported {
                    return Err(DeckError::UnsupportedControls);
                }
                let mut sharing = Sharing::new(&typed.layout)?;
                if typed.invalid.is_none() {
                    sharing.redact_native(&mut value, &typed.layout)?;
                }
                let references = asset_references(&value)?;
                let bytes =
                    myxstream_deck_model::codec::deck_state::archive_profile_bytes(&typed, value)
                        .map_err(|_| DeckError::FileContent(FileCheck::ProfileLayout))?;
                let invalid = typed.invalid.is_some().then_some(typed);
                Ok((bytes, invalid, descriptor, unsupported, sharing, references))
            })
            .await
            .map_err(|_| DeckError::Internal("profile export preparation worker failed"))??;
        let assets = self
            .assets
            .export_assets(&references, FileCheck::ProfileResources)
            .await?;

        self.assets
            .validate_archive_assets(&assets)
            .await
            .map_err(profile_resource_error)?;
        tokio::task::spawn_blocking(move || {
            let mut files = BTreeMap::new();
            files.insert(String::from("profile.json"), profile_bytes);
            insert_assets(&mut files, assets);
            let manifest = ProfileManifest {
                schema_version: 1,
                kind: PROFILE_KIND.to_owned(),
                created_at: now()?,
                descriptor_id: descriptor,
                members: inventory(&files)?,
            };
            files.insert(String::from("manifest.json"), manifest_bytes(&manifest)?);
            let bytes = encode_archive(&files)?;
            drop(files);
            let mut summary = if let Some(profile) = invalid_profile {
                let name = ExternalText::<256>::new(profile.name.as_str())
                    .map_err(|_| DeckError::FileContent(FileCheck::ProfileLayout))?;
                super::summary::profile_summary_with_name(
                    name,
                    &profile,
                    ArchiveFormat::Native,
                    Some(source),
                    unsupported,
                    references.len(),
                    &bytes,
                )?
            } else {
                super::archive::parse_profile(&bytes, admission_actions.as_ref())?.summary
            };
            summary.source = Some(source);
            summary.unsupported_count = super::summary::count(unsupported)?;
            summary.required_plugins = sharing.required_plugins;
            sharing.redactions.apply(&mut summary)?;
            write_destination(&destination, &bytes)?;
            Ok(summary)
        })
        .await
        .map_err(|_| DeckError::Internal("profile export worker failed"))?
    }

    pub(crate) async fn export_profile_format3<F>(
        &self,
        device: &Id,
        profile: &Id,
        destination: &Path,
        source: View,
        select_product_id: F,
    ) -> Result<ProfileArchiveSummary, DeckError>
    where
        F: FnOnce(
                &Snapshot,
                &myxstream_deck_model::codec::deck_state::Device,
                &Profile,
            ) -> Result<u16, DeckError>
            + Send,
    {
        let _archive = self.archive_permit().await?;
        let destination = admit_client_path(&self.reserved, destination, false)?;
        let snapshot = self.engine.read().await?;
        let record = snapshot
            .catalog
            .state()
            .devices
            .get(device)
            // clone: the refusal owns the unknown id beyond the snapshot borrow.
            .ok_or_else(|| DeckError::UnknownDeck(DeviceId::new(device.clone())))?;
        let typed = selected_profile(&snapshot, device, profile, source)?;
        let bundle = typed
            .bundle_source
            .clone() // clone: the blocking dependency worker owns the retained provenance.
            .ok_or(DeckError::NotBundledProfile)?;
        let product_id = select_product_id(&snapshot, record, &typed)?;
        let follows_theme = self
            .deck_settings
            .as_ref()
            .map(|settings| settings.follow_theme());
        let dependencies = self
            .format3
            .clone() // clone: the blocking dependency worker owns its injected seam.
            .ok_or(DeckError::NotBundledProfile)?;
        let controls = format3::control_ids(&typed);
        let prepared = tokio::task::spawn_blocking(move || {
            dependencies.prepare(&bundle, &controls, follows_theme)
        })
        .await
        .map_err(|_| DeckError::Internal("Format-3 dependency worker failed"))??;
        let digests = format3::image_digests(&typed)?;
        let assets = self
            .assets
            .export_assets(&digests, FileCheck::ProfileResources)
            .await?;
        tokio::task::spawn_blocking(move || {
            let bundle = typed
                .bundle_source
                .as_ref()
                .ok_or(DeckError::NotBundledProfile)?;
            let encoded = format3::encode(&typed, bundle, product_id, &prepared, &assets)?;
            let mut summary = profile_summary_with_name(
                ExternalText::<256>::new(typed.name.as_str())
                    .map_err(|_| DeckError::NotBundledProfile)?,
                &typed,
                ArchiveFormat::StreamDeck,
                Some(source),
                0,
                encoded.resource_count,
                &encoded.bytes,
            )?;
            summary.required_plugins = plugin_settings::ids(vec![prepared.package.uuid])?;
            encoded.redactions.apply(&mut summary)?;
            write_destination(&destination, &encoded.bytes)?;
            Ok(summary)
        })
        .await
        .map_err(|_| DeckError::Internal("Format-3 export worker failed"))?
    }

    pub(crate) async fn inspect_profile(
        &self,
        path: &Path,
    ) -> Result<ProfileArchiveSummary, DeckError> {
        let _archive = self.archive_permit().await?;
        let path = admit_client_path(&self.reserved, path, true)?;
        let parsed = read_profile_worker(path, self.engine.action_contract()).await?;
        self.assets
            .validate_archive_assets(&parsed.assets)
            .await
            .map_err(profile_resource_error)?;
        Ok(parsed.summary)
    }

    pub(crate) async fn import_profile_admitted(
        &self,
        device: Id,
        expected: Revision,
        path: &Path,
        expected_digest: Option<&Digest>,
        admission: ArchiveAdmission,
    ) -> Result<crate::engine::CommitResult, DeckError> {
        self.import_profile_with_admission(device, expected, path, expected_digest, Some(admission))
            .await
    }

    async fn import_profile_with_admission(
        &self,
        device: Id,
        expected: Revision,
        path: &Path,
        expected_digest: Option<&Digest>,
        admission: Option<ArchiveAdmission>,
    ) -> Result<crate::engine::CommitResult, DeckError> {
        let _archive = self.archive_permit().await?;
        let path = admit_client_path(&self.reserved, path, true)?;
        let parsed = read_profile_worker(path, self.engine.action_contract()).await?;
        let actual = parsed.summary.archive_sha256.clone(); // clone: digest comparison precedes moving the parsed profile.
        if expected_digest.is_some_and(|digest| digest != &actual) {
            return Err(DeckError::FileChanged(self.engine.committed().revision));
        }
        self.assets
            .stage_archive_assets(parsed.assets)
            .await
            .map_err(profile_resource_error)?;
        self.engine
            .import_profile(
                device,
                expected,
                (parsed.profile_id, parsed.profile, parsed.setup_controls),
                admission,
            )
            .await
    }

    async fn export_device_images(
        &self,
        collection: Option<&Collection>,
        references: &std::collections::BTreeSet<Digest>,
    ) -> Result<BTreeMap<Digest, Vec<u8>>, DeckError> {
        if let Some((reference, location)) = collection.and_then(|collection| {
            locate_image(collection, &|reference| {
                reference.starts_with("glyph:") && !crate::render_scheduler::holds_glyph(reference)
            })
        }) {
            return Err(DeckError::BackupImageMissing(
                reference.to_owned(),
                Some(Box::new(location)),
            ));
        }
        self.assets
            .export_assets(references, FileCheck::BackupResources)
            .await
            .map_err(|error| match error {
                DeckError::BackupImageMissing(reference, None) => {
                    let location = collection
                        .and_then(|collection| {
                            locate_image(collection, &|image| image == reference)
                        })
                        .map(|(_, location)| Box::new(location));
                    DeckError::BackupImageMissing(reference, location)
                }
                other => other,
            })
    }

    pub(crate) async fn export_device(
        &self,
        device_id: &Id,
        destination: &Path,
    ) -> Result<BackupSummary, DeckError> {
        let _archive = self.archive_permit().await?;
        let destination = admit_client_path(&self.reserved, destination, false)?;
        let snapshot = self.engine.read().await?;
        let state = snapshot.catalog.state();
        let device = state
            .devices
            .get(device_id)
            // clone: the error owns the rejected identity beyond this snapshot borrow.
            .ok_or_else(|| DeckError::UnknownDeck(DeviceId::new(device_id.clone())))?;
        let settings =
            snapshot
                .settings
                .get(device_id)
                .ok_or_else(|| DeckError::StoreNotLoaded {
                    store: myxstream_ipc::dto::deck::values::DeckStore::DeviceSettings,
                    item: myxstream_ipc::types::StoreItemId::new(device_id.as_str()).ok(),
                })?;
        let catalog = snapshot.catalog.clone(); // clone: blocking encoding retains the admitted snapshot.
        let device_id_owned = device_id.clone(); // clone: blocking encoding owns the selected device identity.
        let settings_references = device_settings_assets(settings.settings())?;
        let settings = settings.clone(); // clone: blocking serialisation retains the syntax-preserving document.
        let (catalog_value, settings_bytes, references) = tokio::task::spawn_blocking(move || {
            let catalog_value = catalog_envelope(&catalog, &device_id_owned)?;
            let settings_bytes = settings
                .to_bytes()
                .map_err(|_| DeckError::Internal("loaded device settings could not be encoded"))?;
            let mut references = asset_references(
                &myxstream_deck_model::codec::parse_member(
                    &catalog_value,
                    super::ARCHIVE_MEMBER_PARSE_BUDGET,
                )
                .map_err(|_| DeckError::FileContent(FileCheck::BackupConfiguration))?,
            )?;
            references.extend(settings_references);
            Ok::<_, DeckError>((catalog_value, settings_bytes, references))
        })
        .await
        .map_err(|_| DeckError::Internal("device export preparation worker failed"))??;
        // clone: the image reader and export worker use the admitted collection snapshot.
        let collection = state.collections.get(device_id).cloned();
        let assets = self
            .export_device_images(collection.as_deref(), &references)
            .await?;

        let device = device.clone(); // clone: blocking output owns the source record.
        let settings = snapshot
            .settings
            .get(device_id)
            .cloned()
            .ok_or(DeckError::Internal(
                "device settings disappeared from snapshot",
            ))?;
        let roots = self.roots.clone(); // clone: the export worker reads plugin settings using the resolved roots.
        let source_device_id = device_id.clone(); // clone: the manifest owns its source identity.
        tokio::task::spawn_blocking(move || {
            let mut files = BTreeMap::new();
            files.insert(String::from("catalog.json"), catalog_value);
            files.insert(String::from("device.toml"), settings_bytes);
            insert_assets(&mut files, assets);
            let plugin_ids = plugin_settings::export(&roots, collection.as_deref(), &mut files)?;
            let manifest = DeviceManifest {
                schema_version: 1,
                kind: BACKUP_KIND.to_owned(),
                created_at: now()?,
                source_device_id,
                descriptor_id: device.descriptor_id.as_str().to_owned(),
                members: inventory(&files)?,
            };
            files.insert(String::from("manifest.json"), manifest_bytes(&manifest)?);
            let bytes = encode_archive(&files)?;
            let summary = backup_summary(
                &device,
                &settings,
                collection.as_deref(),
                references.len(),
                &bytes,
                plugin_ids,
            )?;
            write_destination(&destination, &bytes)?;
            Ok(summary)
        })
        .await
        .map_err(|_| DeckError::Internal("device export worker failed"))?
    }

    pub(crate) async fn inspect_device(
        &self,
        target: &Id,
        path: &Path,
    ) -> Result<BackupInspection, DeckError> {
        let _archive = self.archive_permit().await?;
        let path = admit_client_path(&self.reserved, path, true)?;
        let parsed = read_device_worker(path, self.engine.action_contract()).await?;
        self.assets
            .validate_archive_assets(&parsed.assets)
            .await
            .map_err(backup_resource_error)?;
        let snapshot = self.engine.read().await?;
        device_inspection(&parsed, &snapshot, target)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the RPC admission token remains explicit beside every restore guard"
    )]
    pub(crate) async fn restore_device_admitted<H>(
        &self,
        target: Id,
        expected: Revision,
        path: &Path,
        expected_digest: &Digest,
        confirm: bool,
        controls_held: H,
        admission: ArchiveAdmission,
    ) -> Result<RestoredDevice, DeckError>
    where
        H: FnOnce(&Id) -> bool + Send + 'static,
    {
        self.restore_device_with_admission(
            target,
            expected,
            path,
            expected_digest,
            confirm,
            controls_held,
            Some(admission),
        )
        .await
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the common archive path retains the direct and RPC restore inputs"
    )]
    pub(super) async fn restore_device_with_admission<H>(
        &self,
        target: Id,
        expected: Revision,
        path: &Path,
        expected_digest: &Digest,
        confirm: bool,
        controls_held: H,
        admission: Option<ArchiveAdmission>,
    ) -> Result<RestoredDevice, DeckError>
    where
        H: FnOnce(&Id) -> bool + Send + 'static,
    {
        let _archive = self.archive_permit().await?;
        if !confirm {
            return Err(DeckError::ConfirmationRequired);
        }
        let path = admit_client_path(&self.reserved, path, true)?;
        let actions = self.engine.action_contract();
        let roots = self.roots.clone(); // clone: the blocking worker also inspects the restore journal root.
        // Inspecting the restore journals is blocking file-system work, so it
        // runs in the archive worker; its result is checked at the journal
        // check below, after the archive checks.
        let (parsed, journal_pending) = tokio::task::spawn_blocking(move || {
            let parsed = read_device(&path, actions.as_ref())?;
            Ok((parsed, crate::recovery::pending(&roots)))
        })
        .await
        .map_err(|_| DeckError::Internal("device archive worker failed"))??;
        if &parsed.archive_sha256 != expected_digest {
            return Err(DeckError::FileChanged(self.engine.committed().revision));
        }
        // Validate against the committed head before entering
        // the profile slot; `expected` performs the authoritative CAS there.
        // Do not add the generic five-second actor-read deadline inside the
        // archive operation's single 50-second server bound.
        let before = self.engine.committed();
        let inspection = device_inspection(&parsed, &before, &target)?;
        if !inspection.parts().compatible {
            return Err(DeckError::IncompatibleType);
        }
        // This check precedes every blob write. Startup recovery is
        // the only actor permitted to advance an already prepared journal.
        if journal_pending.map_err(|_| DeckError::NotSaved {
            store: myxstream_ipc::dto::deck::values::DeckStore::DeckState,
            item: None,
        })? {
            return Err(DeckError::NotSaved {
                store: myxstream_ipc::dto::deck::values::DeckStore::DeckState,
                item: None,
            });
        }
        let admitted_assets = self
            .assets
            .prepare_archive_assets(parsed.assets)
            .await
            .map_err(backup_resource_error)?;
        let assets = self.assets.clone(); // clone: the profile-slot hook owns the asset actor front door.
        let result = self
            .engine
            .restore_device(
                target,
                expected,
                parsed.collection,
                parsed.settings,
                controls_held,
                move || assets.commit_prepared_archive_assets(admitted_assets),
                admission,
            )
            .await?;
        let plugin_settings = plugin_settings::restore(
            &self.roots,
            self.plugin_store.as_ref(),
            parsed.plugin_settings,
        )
        .await?;
        Ok(RestoredDevice {
            commit: result,
            inspection,
            plugin_settings,
        })
    }

    pub(super) async fn archive_permit(&self) -> Result<OwnedSemaphorePermit, DeckError> {
        Arc::clone(&self.archives) // clone: the owned permit must retain the daemon-wide semaphore.
            .acquire_owned()
            .await
            .map_err(|_| DeckError::Internal("archive slot closed"))
    }
}

fn locate_image<'a>(
    collection: &'a Collection,
    matches: &dyn Fn(&str) -> bool,
) -> Option<(&'a str, BackupImageLocation)> {
    for (profile_id, profile) in &collection.profiles {
        let layout = &profile.layout;
        for page in &layout.pages {
            if let Some(image) = [
                page.appearance.keys.as_ref(),
                page.appearance.touch_strip.as_ref(),
            ]
            .into_iter()
            .flatten()
            .filter_map(|background| background.asset.as_ref())
            .map(myxstream_core::values::Asset::as_str)
            .find(|reference| matches(reference))
            {
                return Some((
                    image,
                    BackupImageLocation {
                        profile: profile_id.clone(), // clone: the refusal owns the source profile.
                        page: page.id.clone(),       // clone: the refusal owns the source page.
                        control: None,
                    },
                ));
            }
        }
        for (location, control) in crate::wire::layout_controls(layout) {
            if let Some((image, owner)) = control_image(control, matches) {
                let page = match location {
                    ControlLocation::Placed { page, .. } => &layout.pages.get(page)?.id,
                    ControlLocation::Unplaced(index) => &layout.unplaced.get(index)?.page_id,
                };
                return Some((
                    image,
                    BackupImageLocation {
                        profile: profile_id.clone(), // clone: the refusal owns the source profile.
                        page: page.clone(),          // clone: the refusal owns the source page.
                        control: Some(owner.id.clone()), // clone: the refusal owns the nested or top-level control identity.
                    },
                ));
            }
        }
    }
    None
}

fn control_image<'a>(
    control: &'a Control,
    matches: &dyn Fn(&str) -> bool,
) -> Option<(&'a str, &'a Control)> {
    control
        .states
        .iter()
        .map(|state| state.image.as_str())
        .find(|reference| matches(reference))
        .map(|reference| (reference, control))
        .or_else(|| {
            crate::engine::actions::nested_controls(control)
                .into_iter()
                .find_map(|child| control_image(child, matches))
        })
}

#[cfg(test)]
mod impl_tests;
