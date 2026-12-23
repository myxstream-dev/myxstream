//! Physical and virtual device operations.

use crate::wire::wire_invariant;

use super::{
    Arc, ArchiveAdmission, AtLeastOne, BTreeMap, BTreeSet, CommitResult, Created, DeckError,
    DeviceId, DeviceSettingsDocument, Effects, Grid, Handle, Id, JsonPointer, Map, Name, Patch,
    Revision, SettingsChange, VirtualSurface, assign_default_name, device, dto, empty_profile,
    fill_collection, fill_random, first_cut_off, fresh_layout_ids_mapped, grid_of, imported_name,
    index_error, invariant, map_archive_validation, merge_settings, merge_virtual_surface,
    name_device, new_page_infobar, next_unnamed_deck, profile, reflow, reindex_layout,
    require_collection_mut, require_device, stored, stored_values, unique_name,
    validate_layout_actions,
};

fn validate_settings_target(
    record: &stored::Device,
    params: &device::UpdateSettingsParams,
) -> Result<(), DeckError> {
    if params.virtual_surface.is_some() && !record.virtual_device {
        return Err(DeckError::NotVirtual);
    }
    if record.virtual_device
        && (params.sleep_after_minutes.is_some()
            || params.sleep_on_lock.is_some()
            || !params.colour_trim.is_absent()
            || !params.screensaver.is_absent())
    {
        return Err(DeckError::VirtualDevice);
    }
    let (visual, touch_strip) = record.descriptor_id.registry().map_or_else(
        || {
            record
                .observed_descriptor
                .as_ref()
                .map_or((false, false), |value| (value.is_visual, value.touch_strip))
        },
        |value| (value.is_visual, value.touch_strip && !record.virtual_device),
    );
    if !record.virtual_device
        && !visual
        && (params.sleep_after_minutes.is_some()
            || params.sleep_on_lock.is_some()
            || !params.colour_trim.is_absent()
            || !params.screensaver.is_absent())
    {
        return Err(DeckError::NoDisplay);
    }
    if !touch_strip && params.swipe_changes_page.is_some() {
        return Err(DeckError::NoTouchStrip);
    }
    let touch_points = !record.virtual_device
        && record
            .descriptor_id
            .registry()
            .is_some_and(|value| value.touch_keys > 0);
    if !touch_points && params.touch_brightness.is_some() {
        return Err(DeckError::NoTouchPoints);
    }
    Ok(())
}

fn supports_colour_trim(record: &stored::Device) -> bool {
    !record.virtual_device
        && record.descriptor_id.registry().map_or_else(
            || {
                record
                    .observed_descriptor
                    .as_ref()
                    .is_some_and(|value| value.is_visual)
            },
            |value| value.is_visual,
        )
}

impl Handle {
    /// Advance every persisted virtual connection generation once for this
    /// runtime incarnation, before any synthetic connection is exposed.
    pub(crate) async fn advance_virtual_generations(&self) -> Result<CommitResult, DeckError> {
        self.mutate(None, |candidate, _, _| {
            for record in candidate
                .catalog
                .devices
                .values_mut()
                .filter(|record| record.virtual_device)
            {
                record.virtual_generation = record
                    .virtual_generation
                    .next()
                    .ok_or(DeckError::RevisionExhausted)?;
            }
            Ok(Effects::default())
        })
        .await
    }

    /// Admit one newly observed physical deck. Ordinary reconnection is a
    /// no-op; an exact now-supported VID:PID upgrades its stored unsupported
    /// descriptor. Connection generation remains runtime-only.
    #[expect(
        clippy::too_many_lines,
        reason = "supported and observed descriptor admission is one atomic catalog/settings mutation"
    )]
    pub(crate) async fn observe_physical_device(
        &self,
        observed: myxstream_deck_hid::DeckInfo,
    ) -> Result<CommitResult, DeckError> {
        self.mutate(None, move |candidate, _, _| {
            if let Some(id) = candidate
                .catalog
                .devices
                .iter()
                .find(|(_, device)| device.serial.as_str() == observed.serial.as_str())
                // clone: the effect and mutable catalogue lookup both need the known id.
                .map(|(id, _)| id.clone())
            {
                require_device(&candidate.catalog, &id)?;
                let mut upgraded = false;
                if let Some(descriptor) = myxstream_deck_model::device::by_vid_pid(
                    observed.vendor_id,
                    observed.product_id,
                ) {
                    let unsupported =
                        stored::DescriptorId::unsupported(observed.vendor_id, observed.product_id);
                    let record = candidate
                        .catalog
                        .devices
                        .get_mut(&id)
                        .ok_or_else(|| invariant("known physical device disappeared"))?;
                    if record.descriptor_id == unsupported {
                        record.descriptor_id = stored::DescriptorId::new(descriptor.id)
                            .ok_or_else(|| invariant("registry descriptor id is invalid"))?;
                        record.observed_descriptor = None;
                        upgraded = true;
                    }
                }
                return Ok(Effects {
                    device_id: Some(DeviceId::new(id)),
                    device_changed: upgraded,
                    ..Effects::default()
                });
            }
            if candidate.catalog.devices.len() >= stored::MAX_DEVICES {
                return Err(DeckError::TooManyDevices);
            }
            let serial = stored::Serial::new(observed.serial.as_str())
                .ok_or_else(|| invariant("HID returned an invalid serial"))?;
            let device_id = Id::new(
                myxstream_core::ids::stable_id(["device", serial.as_str()])
                    .map_err(|_| invariant("physical device stable id could not be derived"))?
                    .to_string(),
            )
            .map_err(|_| invariant("physical device stable id is invalid"))?;
            super::editing::check_stored_device(&candidate.catalog, &device_id)?;
            let descriptor =
                myxstream_deck_model::device::by_vid_pid(observed.vendor_id, observed.product_id);
            let descriptor_id = if let Some(value) = descriptor {
                stored::DescriptorId::new(value.id)
                    .ok_or_else(|| invariant("registry descriptor id is invalid"))?
            } else {
                stored::DescriptorId::unsupported(observed.vendor_id, observed.product_id)
            };
            let observed_descriptor = if descriptor.is_some() {
                None
            } else {
                let image = observed.class.key_image();
                let touch = observed.class.touchscreen();
                Some(stored::ObservedDescriptor {
                    id: stored_values::Text::new(descriptor_id.as_str())
                        .ok_or_else(|| invariant("unsupported descriptor id is invalid"))?,
                    name: stored_values::Name::new(observed.class.deck_type())
                        .ok_or_else(|| invariant("HID model name is invalid"))?,
                    vid: stored_values::Int::new(i64::from(observed.vendor_id))
                        .ok_or_else(|| invariant("HID vendor id is invalid"))?,
                    pid: stored_values::Int::new(i64::from(observed.product_id))
                        .ok_or_else(|| invariant("HID product id is invalid"))?,
                    key_cols: stored_values::Int::new(i64::from(observed.class.key_count()))
                        .ok_or_else(|| invariant("HID key count is invalid"))?,
                    key_rows: stored_values::Int::new(1)
                        .ok_or_else(|| invariant("HID key rows are invalid"))?,
                    key_px: stored_values::Int::new(
                        image.map_or(0, |value| i64::from(value.width)),
                    )
                    .ok_or_else(|| invariant("HID key size is invalid"))?,
                    dials: stored_values::Int::new(i64::from(observed.class.dial_count()))
                        .ok_or_else(|| invariant("HID dial count is invalid"))?,
                    touch_strip: touch.is_some(),
                    is_visual: observed.class.is_visual(),
                    key_image_format: match image.map(|value| value.encoding) {
                        Some(myxstream_deck_hid::ImageEncoding::Bmp) => stored::KeyImageFormat::Bmp,
                        Some(myxstream_deck_hid::ImageEncoding::Jpeg) => {
                            stored::KeyImageFormat::Jpeg
                        }
                        _ => stored::KeyImageFormat::None,
                    },
                    key_flip_horizontal: image.is_some_and(|value| value.flip_horizontal),
                    key_flip_vertical: image.is_some_and(|value| value.flip_vertical),
                    key_rotation: stored_values::Int::new(
                        image.map_or(0, |value| i64::from(value.rotation)),
                    )
                    .ok_or_else(|| invariant("HID key rotation is invalid"))?,
                    touchscreen_size: touch
                        .map(|value| {
                            Ok([
                                stored_values::Int::new(i64::from(value.width))
                                    .ok_or_else(|| invariant("HID touch width is invalid"))?,
                                stored_values::Int::new(i64::from(value.height))
                                    .ok_or_else(|| invariant("HID touch height is invalid"))?,
                            ])
                        })
                        .transpose()?,
                    extra: Map::new(),
                })
            };
            candidate.catalog.devices.insert(
                // clone: the catalogue key remains available for settings admission.
                device_id.clone(),
                stored::Device {
                    invalid: None,
                    serial,
                    descriptor_id,
                    virtual_device: false,
                    virtual_generation: stored_values::Revision::ZERO,
                    observed_descriptor,
                    extra: Map::new(),
                },
            );
            // It carries no name; set-up names the deck.
            // clone: first-run settings own the same stable device identity.
            let mut document = DeviceSettingsDocument::first_run(device_id.clone());
            let bytes = document
                .bytes_for_write()
                .map_err(|_| invariant("new physical settings could not be encoded"))?;
            // clone: the settings map and pending durable change each own the key.
            candidate.settings.insert(device_id.clone(), document);
            candidate.settings_change = Some(SettingsChange::Put {
                // clone: the queued store mutation owns its device key.
                device: device_id.clone(),
                before: None,
                bytes,
            });
            Ok(Effects {
                device_id: Some(DeviceId::new(device_id)),
                device_changed: true,
                ..Effects::default()
            })
        })
        .await
    }

    /// `name`: the start-up pass. Every set-up physical
    /// deck without a stored name whose model name an earlier deck in
    /// catalogue order (or any named deck) already shows is given its
    /// numbered default name, one commit and one notification per deck.
    /// Idempotent: a second pass names nothing.
    pub(crate) async fn name_unnamed_decks(&self) -> Result<(), DeckError> {
        for _ in 0..=stored::MAX_DEVICES {
            let result = self
                .mutate(None, |candidate, _, _| {
                    let Some((device, name)) = next_unnamed_deck(candidate) else {
                        return Ok(Effects::default());
                    };
                    name_device(candidate, &device, name)?;
                    Ok(Effects {
                        device_id: Some(DeviceId::new(device)),
                        device_changed: true,
                        ..Effects::default()
                    })
                })
                .await?;
            if !result.effects.device_changed {
                return Ok(());
            }
        }
        Err(invariant("the default deck name pass did not settle"))
    }

    /// `infobar_filled`: the one-off start-up fill. An empty
    /// Infobar slot shows a blank window, so each collection of a deck
    /// with a window not yet marked `infobar_filled` is filled by
    /// [`fill_collection`] in a commit of its own: one collection that
    /// cannot be filled or committed is logged and left unmarked, for a
    /// later start, and never blocks the others. A
    /// marked collection is never filled again, so a slot the user clears
    /// stays empty. Returns whether any collection was committed.
    pub(crate) async fn fill_empty_infobars(&self) -> Result<bool, DeckError> {
        let snapshot = self.committed();
        let state = snapshot.catalog.state();
        let targets = state
            .collections
            .iter()
            .filter(|(device, collection)| {
                collection.invalid.is_none()
                    && !collection.infobar_filled
                    && state
                        .devices
                        .get(*device)
                        .is_some_and(stored::Device::has_window)
            })
            .map(|(device, _)| device.clone()) // clone: each commit owns its device key.
            .collect::<Vec<_>>();
        let mut committed = false;
        for device in targets {
            // clone: the log line keeps the device key the commit consumes.
            let logged = device.clone();
            let result = self
                .mutate(None, move |candidate, ids, actions| {
                    let Some(collection) = candidate.catalog.collections.get_mut(&device) else {
                        return Ok(Effects::default());
                    };
                    if collection.invalid.is_some() || collection.infobar_filled {
                        return Ok(Effects::default());
                    }
                    let Some((filled, profiles)) = fill_collection(collection, actions, ids)?
                    else {
                        tracing::warn!(
                            device = device.as_str(),
                            "the Infobar fill skipped a collection: no provider places a control"
                        );
                        return Ok(Effects::default());
                    };
                    *collection = Arc::new(filled);
                    Ok(Effects {
                        device_id: Some(DeviceId::new(device)),
                        profiles,
                        ..Effects::default()
                    })
                })
                .await;
            match result {
                Ok(result) => committed |= result.changed,
                Err(error) => tracing::warn!(
                    device = logged.as_str(),
                    ?error,
                    "the Infobar fill skipped a collection it could not commit"
                ),
            }
        }
        Ok(committed)
    }

    /// Persists the one authoritative brightness value
    /// before the runtime applies it, committed only while `current` holds
    /// when the profile slot reaches it; otherwise nothing changes. A
    /// coalesced trailing write passes a check that no restore since it
    /// took its value has replaced the device's settings; an
    /// immediate write passes one that always holds and reads the restore
    /// epoch it commits under. The check runs in the slot, which a
    /// restore's commit also holds, so it cannot be overtaken.
    pub(crate) async fn set_device_brightness_while(
        &self,
        params: device::BrightnessParams,
        current: impl FnOnce() -> bool + Send + 'static,
    ) -> Result<CommitResult, DeckError> {
        // clone: the actor mutation owns the request identity across the await.
        let device_id = params.device_id.id().clone();
        self.mutate(None, move |candidate, _, _| {
            if !current() {
                return Ok(Effects {
                    device_id: Some(DeviceId::new(device_id)),
                    ..Effects::default()
                });
            }
            let record = require_device(&candidate.catalog, &device_id)?;
            if record.virtual_device {
                return Err(DeckError::VirtualDevice);
            }
            let visual = record.descriptor_id.registry().map_or_else(
                || {
                    record
                        .observed_descriptor
                        .as_ref()
                        .is_some_and(|value| value.is_visual)
                },
                |value| value.is_visual,
            );
            if !visual {
                return Err(DeckError::NoDisplay);
            }
            let document = candidate.settings.get_mut(&device_id).ok_or_else(|| {
                DeckError::StoreNotLoaded {
                    store: myxstream_ipc::dto::deck::values::DeckStore::DeviceSettings,
                    item: myxstream_ipc::types::StoreItemId::new(device_id.as_str()).ok(),
                }
            })?;
            let before = document
                .on_disk_bytes()
                .map_err(|_| invariant("loaded device settings could not be encoded"))?;
            // clone: validation edits a candidate settings value before committing it.
            let mut settings = document.settings().clone();
            settings.brightness = stored_values::Int::new(params.percent.get())
                .ok_or_else(|| invariant("wire brightness did not fit stored brightness"))?;
            if !document
                .set(settings)
                .map_err(|_| invariant("brightness produced invalid device settings"))?
            {
                return Ok(Effects {
                    device_id: Some(DeviceId::new(device_id)),
                    ..Effects::default()
                });
            }
            let bytes = document
                .bytes_for_write()
                .map_err(|_| invariant("device brightness settings could not be encoded"))?;
            candidate.settings_change = Some(SettingsChange::Put {
                // clone: the queued store mutation owns its device key.
                device: device_id.clone(),
                before,
                bytes,
            });
            Ok(Effects {
                device_id: Some(DeviceId::new(device_id)),
                ..Effects::default()
            })
        })
        .await
    }

    pub(crate) async fn update_device_settings(
        &self,
        params: AtLeastOne<device::UpdateSettingsParams>,
    ) -> Result<CommitResult, DeckError> {
        let mut params = params.into_inner();
        let device_id = params.device_id.id().clone(); // clone: the candidate and emitted effect each retain this device identity.
        let artwork = self.artwork.clone(); // clone: screensaver admission runs inside the engine candidate.
        self.mutate(None, move |candidate, _, _| {
            if let Some(artwork) = artwork {
                artwork.admit_screensaver_images(&params.screensaver)?;
            }
            let record = require_device(&candidate.catalog, &device_id)?;
            // Clearing the name stores the model name
            // itself, as the GUI does, so the choice survives a restart and
            // the start-up naming pass never numbers it.
            if matches!(params.name, Patch::Clear) {
                params.name = Patch::Set(
                    Name::new(crate::wire::device_model(record).as_ref()).map_err(|error| {
                        wire_invariant("update_device_settings", "name", error.reason(), None)
                    })?,
                );
            }
            validate_settings_target(record, &params)?;
            let document = candidate.settings.get_mut(&device_id).ok_or_else(|| {
                DeckError::StoreNotLoaded {
                    store: myxstream_ipc::dto::deck::values::DeckStore::DeviceSettings,
                    item: myxstream_ipc::types::StoreItemId::new(device_id.as_str()).ok(),
                }
            })?;
            let mut effective = document.settings().clone(); // clone: a virtual record may need display-only defaults before patch merge.
            if record.virtual_device && effective.virtual_surface.is_none() {
                effective.virtual_surface = Some(VirtualSurface::default());
            }
            let current = crate::wire::device_settings(
                "update_device_settings",
                &effective,
                record.descriptor_id.as_str(),
                supports_colour_trim(record),
            )?;
            let colour_trim_patch = params.colour_trim.clone(); // clone: storage preserves absence separately after the effective wire merge consumes the request.
            let before = document
                .on_disk_bytes()
                .map_err(|_| invariant("loaded device settings could not be encoded"))?;
            // Only a request that sets it writes `touch_brightness`: the
            // projection carries the effective value (100 by default) on a
            // deck with touch points and none on any other, and neither
            // reaches the file.
            let touch_brightness = match params.touch_brightness {
                Some(value) => {
                    myxstream_deck_model::codec::device_settings::TouchBrightness::new(value.get())
                }
                None => document.settings().touch_brightness,
            };
            let merged = merge_settings(current.into_parts(), params)?;
            let mut stored = crate::wire::device_settings_from_wire(merged)
                .map_err(|_| invariant("merged device settings do not fit their stored model"))?;
            stored.touch_brightness = touch_brightness;
            stored.colour_trim = match colour_trim_patch {
                Patch::Absent => document.settings().colour_trim,
                Patch::Clear => None,
                Patch::Set(_) => stored.colour_trim.filter(|trim| !trim.is_identity()),
            };
            if !document
                .set(stored)
                .map_err(|_| DeckError::ScreensaverAfterSleep)?
            {
                return Ok(Effects {
                    device_id: Some(DeviceId::new(device_id)),
                    ..Effects::default()
                });
            }
            let bytes = document
                .bytes_for_write()
                .map_err(|_| invariant("validated device settings could not be encoded"))?;
            candidate.settings_change = Some(SettingsChange::Put {
                device: device_id.clone(), // clone: the candidate and emitted effect each retain this device identity.
                before,
                bytes,
            });
            Ok(Effects {
                device_id: Some(DeviceId::new(device_id)),
                device_changed: true,
                ..Effects::default()
            })
        })
        .await
    }

    pub(crate) async fn create_virtual_device(
        &self,
        params: device::CreateVirtualParams,
    ) -> Result<CommitResult, DeckError> {
        // The surface names a concrete monitor, and
        // a floating deck a concrete workspace of it; there is no "Any".
        let missing = |member: &str| DeckError::InvalidParameter {
            path: JsonPointer::root().key("virtual").key(member),
            reason: myxstream_ipc::error::Reason::Missing,
        };
        let surface_patch = params.virtual_surface.as_ref();
        if surface_patch.is_none_or(|patch| patch.monitor.is_none()) {
            return Err(missing("monitor"));
        }
        if surface_patch.is_some_and(|patch| {
            patch.placement == Some(device::VirtualPlacement::Floating) && patch.workspace.is_none()
        }) {
            return Err(missing("workspace"));
        }
        // One identifier. The serial is a random version 4 UUID,
        // lower case and hyphenated, and the device id is the same string.
        let mut random = [0_u8; 16];
        fill_random(&mut random)?;
        let uuid = uuid::Builder::from_random_bytes(random)
            .into_uuid()
            .to_string();
        self.mutate(Some(params.expected_revision), move |candidate, _ids, _| {
            if candidate.catalog.devices.len() >= stored::MAX_DEVICES {
                return Err(DeckError::TooManyDevices);
            }
            let descriptor_id = format!(
                "virtual-{}x{}",
                params.shape.columns.get(),
                params.shape.rows.get()
            );
            let serial = stored::Serial::new(uuid.as_str())
                .ok_or_else(|| invariant("generated virtual serial is invalid"))?;
            let device_id =
                Id::new(uuid.as_str()).map_err(|_| invariant("generated virtual id is invalid"))?;
            let descriptor_id = stored::DescriptorId::new(descriptor_id)
                .ok_or_else(|| invariant("virtual descriptor id is invalid"))?;
            candidate.catalog.devices.insert(
                device_id.clone(), // clone: the candidate and emitted effect each retain this device identity.
                stored::Device {
                    invalid: None,
                    serial,
                    descriptor_id,
                    virtual_device: true,
                    virtual_generation: stored_values::Revision::new(1)
                        .ok_or_else(|| invariant("initial virtual generation is invalid"))?,
                    observed_descriptor: None,
                    extra: Map::new(),
                },
            );
            let mut document = DeviceSettingsDocument::first_run(device_id.clone()); // clone: the candidate and emitted effect each retain this device identity.
            let mut settings = document.settings().clone(); // clone: validation borrows the value while the candidate retains owned settings.
            // The name is required rather than an optional preview
            // name, and no empty collection is created in advance.
            settings.name = stored_values::Name::new(Name::as_str(&params.name));
            let mut surface = VirtualSurface::default();
            if let Some(patch) = params.virtual_surface {
                merge_virtual_surface(&mut surface, patch)?;
            }
            settings.virtual_surface = Some(surface);
            document
                .set(settings)
                .map_err(|_| invariant("new virtual settings are invalid"))?;
            let bytes = document
                .bytes_for_write()
                .map_err(|_| invariant("new virtual settings could not be encoded"))?;
            candidate.settings.insert(device_id.clone(), document); // clone: the candidate and emitted effect each retain this device identity.
            candidate.settings_change = Some(SettingsChange::Put {
                device: device_id.clone(), // clone: the candidate and emitted effect each retain this device identity.
                before: None,
                bytes,
            });
            Ok(Effects {
                device_id: Some(DeviceId::new(device_id)),
                device_changed: true,
                ..Effects::default()
            })
        })
        .await
    }

    /// Changes a virtual deck's grid. Every
    /// committed page and editing draft of the device's profiles is
    /// re-indexed so each control keeps its column and row; a control the
    /// smaller grid would cut off refuses the whole request. The
    /// generation advances, so the runtime re-creates the connection.
    pub(crate) async fn reshape_virtual_device<H>(
        &self,
        params: device::ReshapeVirtualParams,
        controls_held: H,
    ) -> Result<CommitResult, DeckError>
    where
        H: FnOnce(&Id) -> bool + Send + 'static,
    {
        let device_id = params.device_id.id().clone(); // clone: the candidate and emitted effect each retain this device identity.
        self.mutate(None, move |candidate, _, _| {
            let record = require_device(&candidate.catalog, &device_id)?;
            if !record.virtual_device {
                return Err(DeckError::NotVirtual);
            }
            let current_revision = u64::try_from(candidate.catalog.base.catalog.revision().get())
                .ok()
                .and_then(Revision::new)
                .ok_or(DeckError::RevisionExhausted)?;
            if current_revision != params.expected_revision {
                return Err(DeckError::ConfigurationChanged(current_revision));
            }
            let old = grid_of(record)?;
            let new = Grid {
                columns: usize::try_from(params.columns.get()).map_err(|_| index_error())?,
                rows: usize::try_from(params.rows.get()).map_err(|_| index_error())?,
            };
            if old == new {
                return Ok(Effects {
                    device_id: Some(DeviceId::new(device_id)),
                    ..Effects::default()
                });
            }
            let collection = candidate.catalog.collections.get(&device_id);
            let sessions = candidate.sessions.get(&device_id);
            if let Some(collection) = collection
                && let Some(slot) = first_cut_off(collection, sessions, old, new)
            {
                return Err(DeckError::VirtualShapeOccupied(slot));
            }
            if controls_held(&device_id) {
                return Err(DeckError::ControlsHeldReshape);
            }
            let descriptor_id =
                stored::DescriptorId::new(format!("virtual-{}x{}", new.columns, new.rows))
                    .ok_or_else(|| invariant("reshaped virtual descriptor id is invalid"))?;
            let record = candidate
                .catalog
                .devices
                .get_mut(&device_id)
                .ok_or_else(|| DeckError::UnknownDeck(DeviceId::new(device_id.clone())))?; // clone: the error owns the unknown identity.
            record.descriptor_id = descriptor_id;
            record.virtual_generation = record
                .virtual_generation
                .next()
                .ok_or(DeckError::RevisionExhausted)?;
            if let Some(collection) = candidate.catalog.collections.get_mut(&device_id) {
                let collection = Arc::make_mut(collection);
                for profile in collection
                    .profiles
                    .values_mut()
                    .filter(|profile| profile.invalid.is_none())
                {
                    reindex_layout(&mut profile.layout, old, new);
                }
            }
            if let Some(sessions) = candidate.sessions.get_mut(&device_id) {
                for session in sessions.values_mut() {
                    if let Some(draft) = session.draft.as_mut() {
                        reindex_layout(draft, old, new);
                    }
                    // History snapshots hold the old geometry; a reshape
                    // starts a new history rather than restore a cut grid.
                    session.undo.clear();
                    session.redo.clear();
                }
            }
            Ok(Effects {
                device_id: Some(DeviceId::new(device_id)),
                device_changed: true,
                ..Effects::default()
            })
        })
        .await
    }

    pub(crate) async fn remove_device(
        &self,
        params: device::RemoveParams,
        connected: bool,
    ) -> Result<CommitResult, DeckError> {
        let device_id = params.device_id.id().clone(); // clone: the candidate and emitted effect each retain this device identity.
        self.mutate(Some(params.expected_revision), move |candidate, _, _| {
            if !params.confirm {
                return Err(DeckError::ConfirmationRequired);
            }
            let record = candidate.catalog.devices.get(&device_id);
            let retained = candidate
                .catalog
                .collections
                .get(&device_id)
                .is_some_and(|collection| collection.invalid.is_some());
            if record.is_none() && !retained {
                super::editing::recovery_device(&candidate.catalog, &device_id)?;
            }
            if connected && record.is_some_and(|record| !record.virtual_device) {
                return Err(DeckError::StillConnected);
            }
            let previous = if let Some(document) = candidate.settings.get(&device_id) {
                Some(
                    document
                        .on_disk_bytes()
                        .map_err(|_| invariant("loaded device settings could not be encoded"))?,
                )
            } else if record.is_none_or(|record| record.invalid.is_some()) {
                None
            } else {
                return Err(DeckError::StoreNotLoaded {
                    store: myxstream_ipc::dto::deck::values::DeckStore::DeviceSettings,
                    item: myxstream_ipc::types::StoreItemId::new(device_id.as_str()).ok(),
                });
            };
            candidate.catalog.devices.remove(&device_id);
            candidate.catalog.collections.remove(&device_id);
            candidate.sessions.remove(&device_id);
            super::super::Candidate::clear_provider_values(
                &mut candidate.provider_values,
                &device_id,
                None,
            );
            candidate.context_pages.remove(&device_id);
            candidate.context_decisions.remove(&device_id);
            candidate.context_transitions.remove(&device_id);
            candidate.settings.remove(&device_id);
            candidate.settings_change = previous.map(|previous| SettingsChange::Remove {
                device: device_id.clone(), // clone: the candidate and emitted effect each retain this device identity.
                previous,
                removes_device: true,
            });
            Ok(Effects {
                device_id: Some(DeviceId::new(device_id)),
                device_removed: true,
                ..Effects::default()
            })
        })
        .await
    }

    pub(crate) async fn reset_device<C, H>(
        &self,
        params: device::ResetParams,
        connected: C,
        controls_held: H,
    ) -> Result<CommitResult, DeckError>
    where
        C: FnOnce(&Id) -> bool + Send + 'static,
        H: FnOnce(&Id) -> bool + Send + 'static,
    {
        let device_id = params.device_id.id().clone(); // clone: the candidate and emitted effect each retain this device identity.
        self.mutate(None, move |candidate, _, _| {
            if !params.confirm {
                return Err(DeckError::ConfirmationRequired);
            }
            let record = super::editing::recovery_device(&candidate.catalog, &device_id)?;
            if record.descriptor_id.registry().is_none()
                && (!record.virtual_device || record.descriptor_id.virtual_grid().is_none())
            {
                return Err(DeckError::Unsupported);
            }
            if !record.virtual_device && !connected(&device_id) {
                return Err(DeckError::Disconnected);
            }
            let current_revision = u64::try_from(candidate.catalog.base.catalog.revision().get())
                .ok()
                .and_then(Revision::new)
                .ok_or(DeckError::RevisionExhausted)?;
            if current_revision != params.expected_revision {
                return Err(DeckError::ConfigurationChanged(current_revision));
            }
            if controls_held(&device_id) {
                return Err(DeckError::ControlsHeldReset);
            }
            let previous = candidate
                .settings
                .get(&device_id)
                .map(DeviceSettingsDocument::on_disk_bytes)
                .transpose()
                .map_err(|_| invariant("loaded device settings could not be encoded"))?
                .flatten();
            let retained_virtual = candidate.settings.get(&device_id).map(|document| {
                (
                    // clone: the replacement document owns the retained display name.
                    document.settings().name.clone(),
                    document
                        .settings()
                        .virtual_surface
                        // clone: reset retains an independently owned surface value.
                        .clone()
                        .unwrap_or_default(),
                )
            });
            // Reset must leave the same admitted and durable defaults as a
            // first physical plug. In particular, HID input is routed only
            // for devices with an admitted settings document.
            let mut document = DeviceSettingsDocument::first_run(device_id.clone()); // clone: the candidate document and persistence change share the stable id.
            if record.virtual_device {
                let mut settings = document.settings().clone(); // clone: the admitted document retains its own settings value.
                if let Some((name, surface)) = retained_virtual {
                    settings.name = name;
                    settings.virtual_surface = Some(surface);
                } else {
                    settings.virtual_surface = Some(VirtualSurface::default());
                }
                document
                    .set(settings)
                    .map_err(|_| invariant("first-run virtual settings are invalid"))?;
            }
            let bytes = document
                .bytes_for_first_run_write()
                .map_err(|_| invariant("first-run device settings could not be encoded"))?;
            candidate.catalog.collections.remove(&device_id);
            candidate.sessions.remove(&device_id);
            super::super::Candidate::clear_provider_values(
                &mut candidate.provider_values,
                &device_id,
                None,
            );
            candidate.context_pages.remove(&device_id);
            candidate.context_decisions.remove(&device_id);
            candidate.context_transitions.remove(&device_id);
            candidate.settings.insert(device_id.clone(), document); // clone: the candidate map and persistence change share the stable id.
            candidate.settings_change = Some(SettingsChange::Reset {
                device: device_id.clone(), // clone: the settings effect and notification retain the identity.
                previous,
                bytes,
            });
            Ok(Effects {
                device_id: Some(DeviceId::new(device_id)),
                device_changed: true,
                device_reset: true,
                revoke_plugin_ownership: true,
                ..Effects::default()
            })
        })
        .await
    }

    pub(crate) async fn initialize(
        &self,
        params: dto::DeviceRevisionParams,
    ) -> Result<CommitResult, DeckError> {
        let device = params.device_id.id().clone(); // clone: the candidate and emitted effect each retain this device identity.
        self.mutate(Some(params.expected_revision), move |candidate, _, _| {
            let record = require_device(&candidate.catalog, &device)?;
            if record.descriptor_id.registry().is_none()
                && record.descriptor_id.virtual_grid().is_none()
            {
                return Err(DeckError::Unsupported);
            }
            let window = record.has_window();
            candidate
                .catalog
                .collections
                .entry(device.clone()) // clone: the candidate and emitted effect each retain this device identity.
                .or_insert_with(|| {
                    // `infobar_filled`: every page of a
                    // new collection is created with its Infobar control,
                    // so the one-off fill never runs on it.
                    Arc::new(stored::Collection {
                        invalid: None,
                        infobar_filled: window,
                        ..stored::Collection::default()
                    })
                });
            // The set-up commit gives a deck of a model
            // another counted deck already shows its default name, so the
            // chooser shows the model name until then.
            assign_default_name(candidate, &device)?;
            Ok(Effects {
                device_id: Some(DeviceId::new(device)),
                device_changed: true,
                ..Effects::default()
            })
        })
        .await
    }

    pub(crate) async fn create_profile(
        &self,
        params: profile::CreateParams,
    ) -> Result<CommitResult, DeckError> {
        let device = params.device_id.id().clone(); // clone: the candidate and emitted effect each retain this device identity.
        self.mutate(
            Some(params.expected_revision),
            move |candidate, ids, actions| {
                let record = require_device(&candidate.catalog, &device)?;
                let geometry = record.geometry();
                let window = record.has_window();
                let collection = require_collection_mut(&mut candidate.catalog, &device)?;
                unique_name(collection, params.name.as_str(), None)?;
                if collection.profiles.len() >= 10 {
                    return Err(DeckError::TooManyProfiles);
                }
                let profile_id = ids.allocate().map_err(|_| DeckError::RevisionExhausted)?;
                let page_id = ids.allocate().map_err(|_| DeckError::RevisionExhausted)?;
                let infobar = new_page_infobar(window, actions, ids)?;
                let new_profile =
                    empty_profile(params.name.as_str(), page_id.clone(), geometry, infobar)?; // clone: the mutation lookup and returned effect each retain this profile identity.
                let first = collection.profiles.is_empty();
                collection.profiles.insert(profile_id.clone(), new_profile); // clone: the mutation lookup and returned effect each retain this profile identity.
                collection.profile_order.push(profile_id.clone()); // clone: the mutation lookup and returned effect each retain this profile identity.
                if first || params.activate == Some(true) {
                    collection.selected_profile_id = Some(profile_id.clone()); // clone: the mutation lookup and returned effect each retain this profile identity.
                    collection.live_profile_id = Some(profile_id.clone()); // clone: the mutation lookup and returned effect each retain this profile identity.
                    collection.live_page_id = Some(page_id);
                }
                Ok(Effects {
                    device_id: Some(DeviceId::new(device.clone())), // clone: the candidate and emitted effect each retain this device identity.
                    profiles: vec![profile_id.clone()], // clone: the mutation lookup and returned effect each retain this profile identity.
                    created: Created {
                        profile_id: Some(profile_id),
                        ..Created::default()
                    },
                    device_changed: first || params.activate == Some(true),
                    // Every native profile add releases SDK ownership, not only
                    // an activated first row.
                    revoke_plugin_ownership: true,
                    ..Effects::default()
                })
            },
        )
        .await
    }

    /// Import one fully archive-admitted native profile. Fresh profile,
    /// page and control ids are allocated inside the profile slot; the
    /// imported profile becomes selected and goes live if there is no live profile.
    pub(crate) async fn import_profile(
        &self,
        device: Id,
        expected: Revision,
        (source_id, mut profile, setup_controls): (Id, stored::Profile, Vec<Id>),
        admission: Option<ArchiveAdmission>,
    ) -> Result<CommitResult, DeckError> {
        let result = self
            .mutate_archive(Some(expected), admission, move |candidate, ids, actions| {
                let record = require_device(&candidate.catalog, &device)?;
                let (geometry, window) = (record.geometry(), record.has_window());
                let collection = require_collection_mut(&mut candidate.catalog, &device)?;
                if collection.profiles.len() >= 10 {
                    return Err(DeckError::TooManyProfiles);
                }
                let name = imported_name(collection, profile.name.as_str())?;
                let profile_id = ids.allocate().map_err(|_| DeckError::RevisionExhausted)?;
                let mut control_ids = BTreeMap::new();
                fresh_layout_ids_mapped(
                    &mut profile.layout,
                    ids,
                    actions,
                    &source_id,
                    &profile_id,
                    &mut control_ids,
                )?;
                reflow(&mut profile.layout, geometry, window)?;
                profile.name = name;
                profile.revision = stored_values::Revision::ZERO;
                profile.bundle_source = None;
                let needs_setup_control_ids = myxstream_ipc::types::BoundedVec::new(
                    setup_controls
                        .iter()
                        .filter_map(|id| control_ids.remove(id))
                        .collect(),
                )
                .map_err(|_| invariant("profile setup list exceeds its reply bound"))?;
                if collection.live_profile_id.is_none() {
                    let page = profile
                        .layout
                        .first_available_page()
                        .ok_or(DeckError::LastPage)?;
                    collection.live_profile_id = Some(profile_id.clone()); // clone: live selection and result both retain the fresh id.
                    collection.live_page_id = Some(page.id.clone()); // clone: the live selection and the layout both own the page id.
                }
                collection.profiles.insert(profile_id.clone(), profile); // clone: selection and result both retain the fresh id.
                collection.profile_order.push(profile_id.clone()); // clone: ordered storage and result both retain the fresh id.
                collection.selected_profile_id = Some(profile_id.clone()); // clone: the editing selection and result both retain the fresh id.
                Ok(Effects {
                    device_id: Some(DeviceId::new(device.clone())), // clone: the result retains the target identity.
                    profiles: vec![profile_id.clone()], // clone: authoring conversion retains the imported id.
                    needs_setup_control_ids,
                    created: Created {
                        profile_id: Some(profile_id),
                        ..Created::default()
                    },
                    device_changed: true,
                    revoke_plugin_ownership: true,
                    ..Effects::default()
                })
            })
            .await;
        map_archive_validation(
            result,
            myxstream_ipc::dto::deck::errors::FileCheck::ProfileLayout,
        )
    }

    /// Install one already-admitted package profile, or reuse the profile
    /// with the same exact bundle source. Fresh ids, reflow and the final
    /// control-budget and control-policy pass all run inside the profile mutation slot.
    pub(crate) async fn install_bundled_profile<F, S>(
        &self,
        device: Id,
        expected: Option<Revision>,
        mut profile: stored::Profile,
        source: stored::BundleSource,
        validate_resources: F,
        stage_resources_and_assets: S,
    ) -> Result<CommitResult, DeckError>
    where
        F: FnOnce(&BTreeMap<Id, Id>) -> Result<(), DeckError> + Send + 'static,
        S: FnOnce() -> Result<super::super::Rollback, DeckError> + Send + 'static,
    {
        self.mutate_staged(
            expected,
            move |candidate, ids, actions| {
                let record = require_device(&candidate.catalog, &device)?;
                let (geometry, window) = (record.geometry(), record.has_window());
                let collection = require_collection_mut(&mut candidate.catalog, &device)?;
                if let Some((profile_id, _)) = collection.profiles.iter().find(|(_, candidate)| {
                    candidate.bundle_source.as_ref().is_some_and(|candidate| {
                        candidate.installation_id == source.installation_id
                            && candidate.profile_name == source.profile_name
                            && candidate.device_type == source.device_type
                    })
                }) {
                    return Ok(Effects {
                        device_id: Some(DeviceId::new(device)),
                        created: Created {
                            // clone: the existing catalogue key and operation result both retain the id.
                            profile_id: Some(profile_id.clone()),
                            ..Created::default()
                        },
                        ..Effects::default()
                    });
                }
                if collection.profiles.len() >= 10 {
                    return Err(DeckError::TooManyProfiles);
                }
                let name = imported_name(collection, profile.name.as_str())?;
                let profile_id = ids.allocate().map_err(|_| DeckError::RevisionExhausted)?;
                let mut control_ids = BTreeMap::new();
                fresh_layout_ids_mapped(
                    &mut profile.layout,
                    ids,
                    actions,
                    &profile_id,
                    &profile_id,
                    &mut control_ids,
                )?;
                reflow(&mut profile.layout, geometry, window)?;
                // Check the budget after allocating and converting final ids.
                // One oversized control makes the package profile invalid before
                // resource validation or catalogue publication.
                crate::wire::check_profile_control_budgets(&profile).map_err(|_| {
                    DeckError::FileContent(
                        myxstream_ipc::dto::deck::errors::FileCheck::ProfileLayout,
                    )
                })?;
                profile.name = name;
                profile.revision = stored_values::Revision::ZERO;
                profile.bundle_source = Some(source);

                let mut known_profiles =
                    collection.profiles.keys().cloned().collect::<BTreeSet<_>>();
                // clone: action validation and the eventual catalogue insertion share the new id.
                known_profiles.insert(profile_id.clone());
                validate_layout_actions(&profile_id, &profile.layout, &known_profiles, actions)?;
                // Resource validation may read its index but must not publish:
                // The collection and authoring size checks and durable commit still follow.
                validate_resources(&control_ids)?;
                // clone: catalogue map, order, selection and result each own the new profile id.
                collection.profiles.insert(profile_id.clone(), profile);
                // clone: ordered storage owns its profile identity.
                collection.profile_order.push(profile_id.clone());
                // clone: selection owns its profile identity.
                collection.selected_profile_id = Some(profile_id.clone());
                Ok(Effects {
                    device_id: Some(DeviceId::new(device)),
                    // clone: the affected-profile list and created result each own the id.
                    profiles: vec![profile_id.clone()],
                    created: Created {
                        profile_id: Some(profile_id),
                        ..Created::default()
                    },
                    device_changed: true,
                    ..Effects::default()
                })
            },
            stage_resources_and_assets,
        )
        .await
    }
}
