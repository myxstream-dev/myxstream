//! Bundled profiles and live inspector context lookup.

use super::{
    Arc, BTreeMap, BTreeSet, BoundedVec, BundledProfileName, DeviceId, InstalledPackage, Map, Name,
    RealPluginDomain, RpcError, SdkDeviceType, SlotKind, errors, mpsc, package, profiles,
    sdk_device_type, stored_values, supports_sdk_device_type,
};
use crate::engine;
use myxstream_ipc::error::ToRpc as _;

impl RealPluginDomain {
    pub(in crate::plugin_host) fn listed_profiles(
        &self,
        id: myxstream_core::values::PackageId,
        installation: &myxstream_core::values::Id,
        bundle: &[super::BundledProfile],
    ) -> Result<package::ListProfilesResult, RpcError> {
        let snapshot = self.engine.committed();
        let mut profiles = Vec::with_capacity(bundle.len());
        for row in bundle {
            let mut installed = Vec::new();
            for (device_id, collection) in &snapshot.catalog.state().collections {
                if let Some((profile_id, candidate)) =
                    collection.profiles.iter().find(|(_, candidate)| {
                        candidate.bundle_source.as_ref().is_some_and(|source| {
                            &source.installation_id == installation
                                && source.profile_name.as_str() == row.name
                                && source.device_type.get() == i64::from(row.device_type)
                        })
                    })
                {
                    installed.push(package::InstalledProfile {
                        // clone: each wire row owns its catalogue identities.
                        device_id: DeviceId::new(device_id.clone()),
                        // clone: the listing and catalogue retain independent profile ids.
                        profile_id: profile_id.clone(),
                        name: Name::new(candidate.name.as_str().to_owned())
                            .map_err(|_| errors::report_too_large())?,
                    });
                }
            }
            installed.sort_by(|left, right| left.device_id.cmp(&right.device_id));
            profiles.push(package::BundledProfile {
                // clone: the result owns its copy of the immutable manifest name.
                name: BundledProfileName::new(row.name.clone())
                    .map_err(|_| errors::report_too_large())?,
                device_type: SdkDeviceType::new(i64::from(row.device_type))
                    .ok_or_else(errors::report_too_large)?,
                readonly: row.readonly,
                dont_auto_switch_when_installed: row.dont_auto_switch_when_installed,
                auto_install: row.auto_install,
                import_support: if supports_sdk_device_type(row.device_type) {
                    package::ImportSupport::Eligible
                } else {
                    package::ImportSupport::UnsupportedDevice
                },
                installed: BoundedVec::new(installed).map_err(|_| errors::report_too_large())?,
            });
        }
        let listing = package::BundledProfileListing::new(package::BundledProfileListingFields {
            installation_id: id,
            profiles: BoundedVec::new(profiles).map_err(|_| errors::report_too_large())?,
        })
        .map_err(|_| errors::report_too_large())?;
        Ok(package::ListProfilesResult {
            revision: snapshot.revision,
            listing,
        })
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the install hook keeps archive admission and its one catalog transaction together"
    )]
    pub(in crate::plugin_host) async fn install_profile(
        &self,
        params: package::InstallProfileParams,
        package: InstalledPackage,
        action_ids: BTreeSet<String>,
    ) -> Result<package::InstallProfileResult, RpcError> {
        let InstalledPackage {
            id,
            installation,
            folder,
        } = package;
        // clone: engine lookup and the final wire result both retain the device identity.
        let device_id = params.device_id.id().clone();
        let snapshot = self.engine.read().await.map_err(|error| error.to_rpc())?;
        let device = snapshot
            .catalog
            .state()
            .devices
            .get(&device_id)
            .ok_or_else(|| {
                // clone: the typed error owns the requested device identity.
                crate::error::DeckError::UnknownDeck(DeviceId::new(device_id.clone())).to_rpc()
            })?;
        if device.virtual_device {
            return Err(errors::device_unsupported());
        }
        let descriptor = device.descriptor_id.registry();
        let device_type = sdk_device_type(descriptor, device.virtual_device)
            .ok_or_else(|| errors::profile_does_not_match(params.profile_name.as_str()))?;
        let target = descriptor.map_or_else(
            || {
                let (columns, rows) = device
                    .descriptor_id
                    .virtual_grid()
                    .filter(|_| device.virtual_device)
                    .ok_or_else(|| errors::profile_does_not_match(params.profile_name.as_str()))?;
                Ok(super::super::profile_import::ProfileTarget {
                    descriptor_id: device.descriptor_id.as_str().to_owned(),
                    key_columns: columns,
                    key_count: columns.saturating_mul(rows),
                    dial_count: 0,
                })
            },
            |descriptor| {
                Ok(super::super::profile_import::ProfileTarget {
                    descriptor_id: descriptor.id.to_owned(),
                    key_columns: usize::from(descriptor.key_cols),
                    key_count: descriptor.key_count(),
                    dial_count: usize::from(descriptor.dials),
                })
            },
        )?;
        // The lookup matches both profile name and the
        // descriptor-derived SDK device type. Virtual decks were
        // refused above. A supported device with no matching profile gets a not-found reply.
        let actions = self.engine.action_contract();
        let profile_name = params.profile_name.as_str().to_owned();
        let package_id = id.clone(); // clone: the blocking parser owns the package id.
        let (parsed, readonly) = tokio::task::spawn_blocking(move || {
            let bundle = profiles(&folder).map_err(|_| errors::bundled_profile_unavailable())?;
            let row = bundle
                .iter()
                .find(|row| row.name == profile_name && row.device_type == device_type)
                .ok_or_else(|| errors::profile_does_not_match(&profile_name))?;
            let action_ids = action_ids.iter().map(String::as_str).collect();
            let parsed = super::super::profile_import::read_bundled_profile(
                &package_id,
                &action_ids,
                &row.name,
                &folder,
                &target,
                actions.as_ref(),
            )
            .map_err(|error| match error {
                crate::error::DeckError::FileContent(
                    myxstream_ipc::dto::deck::errors::FileCheck::ProfileLayout,
                ) => error.to_rpc(),
                _ => errors::bundled_profile_unavailable(),
            })?;
            Ok::<_, RpcError>((parsed, row.readonly))
        })
        .await
        .map_err(|_| errors::bundled_profile_unavailable())??;
        let prepared = self
            .assets
            .prepare_archive_assets(parsed.assets)
            .await
            .map_err(|_| errors::bundled_profile_unavailable())?;
        let source = myxstream_deck_model::codec::deck_state::BundleSource {
            // clone: bundle provenance and the package result own the installation id.
            installation_id: installation,
            profile_name: stored_values::Text::new(params.profile_name.as_str().to_owned())
                .ok_or_else(errors::bundled_profile_unavailable)?,
            device_type: stored_values::Int::new(i64::from(device_type))
                .ok_or_else(errors::bundled_profile_unavailable)?,
            archive_sha256: parsed.archive_sha256,
            readonly,
            extra: Map::new(),
        };
        // clone: the transaction closure owns an action-resource-store handle.
        let resources = Arc::clone(&self.resources);
        // clone: the transaction closure owns the package identity used for resource keys.
        let package = id.clone();
        let action_resources = Arc::new(parsed.action_resources);
        let (mapped_sender, mapped_receiver) = mpsc::sync_channel(1);
        // clone: validation and staged persistence share the resource store.
        let resources_for_validation = Arc::clone(&resources);
        // clone: validation and staged writes independently own the package key.
        let package_for_validation = package.clone();
        let assets = self.assets.clone(); // clone: the staged writer owns its asset library handle.
        let commit = self
            .engine
            .install_bundled_profile(
                // clone: the engine command and response assembly both use the device id.
                device_id.clone(),
                params.expected_revision,
                parsed.profile,
                source,
                move |ids| {
                    let remapped = action_resources
                        .iter()
                        .map(|(source, rows)| {
                            ids.get(source)
                                .cloned()
                                // clone: final-id resource persistence owns admitted archive bytes.
                                .map(|target| (target, rows.clone()))
                                .ok_or(crate::error::DeckError::FileContent(
                                    myxstream_ipc::dto::deck::errors::FileCheck::ProfileLayout,
                                ))
                        })
                        .collect::<Result<BTreeMap<_, _>, _>>()?;
                    if !remapped.is_empty() {
                        resources_for_validation
                            .validate_many_bytes(&package_for_validation, &remapped)
                            .map_err(|_| crate::error::DeckError::MissingResources)?;
                    }
                    mapped_sender.send(remapped).map_err(|_| {
                        crate::error::DeckError::Internal(
                            "bundled resource hand-off receiver stopped",
                        )
                    })
                },
                move || {
                    let remapped = mapped_receiver.recv().map_err(|_| {
                        crate::error::DeckError::Internal(
                            "bundled resource hand-off sender stopped",
                        )
                    })?;
                    let resource_rollback = if remapped.is_empty() {
                        None
                    } else {
                        Some(
                            resources
                                .put_many_bytes_transactional(&package, &remapped)
                                .map_err(|_| crate::error::DeckError::MissingResources)?,
                        )
                    };
                    let asset_rollback = match assets.commit_archive_assets_transactional(prepared)
                    {
                        Ok(rollback) => rollback,
                        Err(error) => {
                            if let Some(rollback) = resource_rollback {
                                rollback.rollback().map_err(|_| {
                                    crate::error::DeckError::Internal(
                                        "bundled resource rollback failed",
                                    )
                                })?;
                            }
                            return Err(error);
                        }
                    };
                    Ok(Box::new(move || {
                        let asset_result = asset_rollback.rollback();
                        let resource_result = resource_rollback.map_or(Ok(()), |rollback| {
                            rollback.rollback().map_err(|_| {
                                crate::error::DeckError::Internal(
                                    "bundled resource rollback failed",
                                )
                            })
                        });
                        asset_result.and(resource_result)
                    }) as crate::engine::Rollback)
                },
            )
            .await
            .map_err(|error| match error {
                crate::error::DeckError::MissingResources => errors::bundled_profile_unavailable(),
                other => other.to_rpc(),
            })?;
        let profile_id = commit
            .effects
            .created
            .profile_id
            // clone: catalogue lookup and response each retain the installed profile id.
            .clone()
            .ok_or_else(errors::bundled_profile_unavailable)?;
        let profile = commit
            .after
            .catalog
            .state()
            .collections
            .get(&device_id)
            .and_then(|collection| collection.profiles.get(&profile_id))
            .ok_or_else(errors::bundled_profile_unavailable)?;
        let head =
            engine::authoring::head(&commit.after, &device_id).map_err(|error| error.to_rpc())?;
        package::InstallProfileResult::new(package::InstallProfileFields {
            revision: commit.notification_revision,
            catalog_revision: head.catalog_revision,
            installation_id: id,
            device_id: params.device_id,
            profile_name: BundledProfileName::new(params.profile_name.as_str().to_owned())
                .map_err(|_| errors::bundled_profile_unavailable())?,
            profile_id,
            name: Name::new(profile.name.as_str().to_owned())
                .map_err(|_| errors::bundled_profile_unavailable())?,
            installed: commit.changed,
            head,
        })
        .map_err(|_| errors::bundled_profile_unavailable())
    }

    pub(in crate::plugin_host) async fn inspector_context(
        &self,
        slot: &myxstream_ipc::dto::deck::common::SlotRefInput,
        preferred: Option<&myxstream_core::values::Id>,
        deployment: Option<(myxstream_core::values::Id, myxstream_core::values::Id)>,
    ) -> Result<myxstream_actions::ContextId, RpcError> {
        let preferred =
            preferred.map(|context| myxstream_actions::ContextId::new(context.as_str()));
        let snapshot = self.engine.read().await.map_err(|error| error.to_rpc())?;
        let device = snapshot
            .catalog
            .state()
            .devices
            .get(slot.device_id.id())
            .ok_or_else(|| {
                // clone: the error owns the rejected request identifier.
                crate::error::DeckError::UnknownDeck(slot.device_id.clone()).to_rpc()
            })?;
        let geometry = device.geometry();
        let index = usize::try_from(slot.index.get())
            .map_err(|_| crate::error::DeckError::OutsideGeometry.to_rpc())?;
        let slot_count = match slot.kind {
            SlotKind::Key => geometry.keys,
            SlotKind::Dial => geometry.dials,
            SlotKind::Infobar => usize::from(device.has_window()),
        };
        if index >= slot_count {
            return Err(crate::error::DeckError::OutsideGeometry.to_rpc());
        }
        // Open the live plugin context of the
        // slot, which the context runtime keeps per published runtime
        // page. This intentionally does not infer from
        // the catalogue's selected/live page.
        let controller = match slot.kind {
            SlotKind::Key => myxstream_actions::Controller::Keypad,
            SlotKind::Dial => myxstream_actions::Controller::Encoder,
            SlotKind::Infobar => myxstream_actions::Controller::Neo,
        };
        let index =
            u64::try_from(index).map_err(|_| crate::error::DeckError::OutsideGeometry.to_rpc())?;
        self.sdk
            .context_at_slot_named(
                slot.device_id.id().as_str(),
                controller,
                index,
                preferred,
                deployment,
            )
            .await
            .map_err(|_| errors::no_live_plugin_action())?
            .ok_or_else(errors::no_live_plugin_action)
    }
}

#[cfg(test)]
#[path = "operations/impl_tests.rs"]
mod impl_tests;
