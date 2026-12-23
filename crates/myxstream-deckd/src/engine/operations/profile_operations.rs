//! Profile, context, and authoring operations.
//!
//! `authoring` covers profile authoring, draft validation and publication.

mod authoring;

use super::controls::locate_control;
use super::editing::restore_draft;
use super::{
    ActionContract, Arc, ArchiveAdmission, BTreeMap, BTreeSet, Candidate, CandidateCatalog,
    CommitResult, Created, DeckError, DeviceId, DeviceSettingsDocument, Effects, Handle, Id,
    IdAllocator, JsonPointer, Map, Revision, Session, SettingsChange, Snapshot, Surfaces,
    desired_target_in, dto, edit_session, editable, effect, empty_profile, fresh_layout_ids,
    index_error, invariant, map_archive_validation, new_page_infobar, operation_profile, profile,
    profile_effect, removal_preview, require_collection, require_collection_mut, require_device,
    retarget_layout, self_application, stored, stored_name, stored_revision, stored_values,
    unique_name, validate_application, validate_layout_actions, validate_rule_target, workspace,
};

impl Handle {
    /// Detach every profile installed by one exact package installation.
    /// Layouts and authored assignments remain byte-for-byte unchanged.
    pub(crate) async fn release_bundled_profiles(
        &self,
        installation: Id,
    ) -> Result<usize, DeckError> {
        let result = self
            .mutate(None, move |candidate, _, _| {
                let mut profiles = Vec::new();
                let mut authoring_devices = Vec::new();
                for (device, collection) in &mut candidate.catalog.collections {
                    let collection = Arc::make_mut(collection);
                    let before = profiles.len();
                    for (profile_id, profile) in &mut collection.profiles {
                        if profile
                            .bundle_source
                            .as_ref()
                            .is_some_and(|source| source.installation_id == installation)
                        {
                            profile.bundle_source = None;
                            // clone: the changed-profile effect owns the catalogue key.
                            profiles.push(profile_id.clone());
                        }
                    }
                    if profiles.len() != before {
                        // clone: the notification target set owns the catalogue device key.
                        authoring_devices.push(DeviceId::new(device.clone()));
                    }
                }
                Ok(Effects {
                    // A deliberately absent device id selects the full-catalog
                    // prepare path: all releases publish in one CAS/write.
                    authoring_devices,
                    profiles,
                    ..Effects::default()
                })
            })
            .await?;
        Ok(result.effects.profiles.len())
    }

    /// Replace one device's collection and settings with a fully admitted
    /// backup. The target's device record (id, serial and descriptor) is
    /// deliberately untouched.
    #[expect(
        clippy::too_many_arguments,
        reason = "the admitted archive hand-off keeps each restore input typed"
    )]
    pub(crate) async fn restore_device<F, H>(
        &self,
        device: Id,
        expected: Revision,
        collection: stored::Collection,
        mut settings: DeviceSettingsDocument,
        controls_held: H,
        stage_assets: F,
        admission: Option<ArchiveAdmission>,
    ) -> Result<CommitResult, DeckError>
    where
        F: FnOnce() -> Result<(), DeckError> + Send + 'static,
        H: FnOnce(&Id) -> bool + Send + 'static,
    {
        let result = self
            .mutate_archive(Some(expected), admission, move |candidate, _, _| {
                require_device(&candidate.catalog, &device)?;
                // Sample the runtime only after the expected revision has
                // been compared and while this edit owns the profile slot.
                if controls_held(&device) {
                    return Err(DeckError::ControlsHeldRestore);
                }
                let document =
                    candidate
                        .settings
                        .get(&device)
                        .ok_or_else(|| DeckError::StoreNotLoaded {
                            store: myxstream_ipc::dto::deck::values::DeckStore::DeviceSettings,
                            item: myxstream_ipc::types::StoreItemId::new(device.as_str()).ok(),
                        })?;
                let previous = document
                    .on_disk_bytes()
                    .map_err(|_| invariant("loaded device settings could not be encoded"))?;
                settings
                    .retarget(device.clone()) // clone: the catalog collection and settings document share the target id.
                    .map_err(|_| invariant("admitted backup settings could not be retargeted"))?;
                let bytes = settings
                    .bytes_for_write()
                    .map_err(|_| invariant("admitted backup settings could not be encoded"))?;
                stage_assets()?;
                candidate
                    .catalog
                    .collections
                    .insert(device.clone(), Arc::new(collection)); // clone: catalog and effects both retain the target id.
                candidate.settings.insert(device.clone(), settings); // clone: settings and effects both retain the target id.
                candidate.settings_change = Some(SettingsChange::Put {
                    device: device.clone(), // clone: transaction and effects both retain the target id.
                    before: previous,
                    bytes,
                });
                candidate.sessions.remove(&device);
                super::super::Candidate::clear_provider_values(
                    &mut candidate.provider_values,
                    &device,
                    None,
                );
                candidate.context_pages.remove(&device);
                Ok(Effects {
                    device_id: Some(DeviceId::new(device)),
                    device_changed: true,
                    revoke_plugin_ownership: true,
                    settings_restored: true,
                    ..Effects::default()
                })
            })
            .await;
        map_archive_validation(
            result,
            myxstream_ipc::dto::deck::errors::FileCheck::BackupConfiguration,
        )
    }

    pub(crate) async fn create_audio_starter(
        &self,
        params: profile::AudioStarterParams,
    ) -> Result<CommitResult, DeckError> {
        let device = params.device_id.id().clone(); // clone: the candidate and emitted effect each retain this device identity.
        self.mutate(
            Some(params.expected_revision),
            move |candidate, ids, actions| {
                let record = require_device(&candidate.catalog, &device)?;
                let geometry = record.geometry();
                let window = record.has_window();
                {
                    let collection = require_collection(&candidate.catalog, &device)?;
                    unique_name(collection, params.name.as_str(), None)?;
                    if collection.profiles.len() >= 10 {
                        return Err(DeckError::TooManyProfiles);
                    }
                }
                let profile_id = ids.allocate().map_err(|_| DeckError::RevisionExhausted)?;
                let mut layout = actions.audio_starter(
                    params.name.as_str(),
                    params.targets.as_slice(),
                    u8::try_from(params.step.get())
                        .map_err(|_| invariant("bounded starter step does not fit u8"))?,
                    geometry,
                    ids,
                )?;
                // Every page the starter creates on a deck with a
                // window starts with the Infobar's default control.
                for page in &mut layout.pages {
                    if page.infobar.is_none() {
                        page.infobar = new_page_infobar(window, actions, ids)?;
                    }
                }
                let published_page = ids.allocate().map_err(|_| DeckError::RevisionExhausted)?;
                let published_infobar = new_page_infobar(window, actions, ids)?;
                let collection = require_collection_mut(&mut candidate.catalog, &device)?;
                collection.profiles.insert(
                    profile_id.clone(), // clone: the mutation lookup and returned effect each retain this profile identity.
                    // The committed head is an empty revision-0
                    // page; the generated audio controls are an unpublished
                    // revision-0 draft based on that head.
                    empty_profile(
                        params.name.as_str(),
                        published_page,
                        geometry,
                        published_infobar,
                    )?,
                );
                collection.profile_order.push(profile_id.clone()); // clone: the mutation lookup and returned effect each retain this profile identity.
                candidate
                    .sessions
                    .entry(device.clone()) // clone: session state and the emitted effect retain the device identity.
                    .or_default()
                    .insert(
                        profile_id.clone(), // clone: session state and the emitted effect retain the profile identity.
                        Session {
                            draft: Some(layout),
                            base_revision: Some(Revision::ZERO),
                            ..Session::default()
                        },
                    );
                Ok(Effects {
                    device_id: Some(DeviceId::new(device.clone())), // clone: the candidate and emitted effect each retain this device identity.
                    profiles: vec![profile_id.clone()], // clone: the mutation lookup and returned effect each retain this profile identity.
                    created: Created {
                        profile_id: Some(profile_id),
                        ..Created::default()
                    },
                    revoke_plugin_ownership: true,
                    ..Effects::default()
                })
            },
        )
        .await
    }

    pub(crate) async fn duplicate_profile(
        &self,
        params: profile::DuplicateParams,
    ) -> Result<CommitResult, DeckError> {
        let device = params.device_id.id().clone(); // clone: the candidate and emitted effect each retain this device identity.
        self.mutate(
            Some(params.expected_revision),
            move |candidate, ids, actions| {
                let collection = require_collection_mut(&mut candidate.catalog, &device)?;
                let source = collection
                    .profiles
                    .get(&params.profile_id)
                    .cloned()
                    .ok_or_else(|| DeckError::UnknownProfile(params.profile_id.clone()))?; // clone: the mutation lookup and returned effect each retain this profile identity.
                if source.invalid.is_some() {
                    return Err(DeckError::InvalidStoredProfile);
                }
                unique_name(collection, params.name.as_str(), None)?;
                if collection.profiles.len() >= 10 {
                    return Err(DeckError::TooManyProfiles);
                }
                let profile_id = ids.allocate().map_err(|_| DeckError::RevisionExhausted)?;
                let mut layout = source.layout;
                fresh_layout_ids(&mut layout, ids, actions, &params.profile_id, &profile_id)?;
                let mut known_profiles: BTreeSet<Id> = collection
                    .profiles
                    .iter()
                    .filter(|(_, profile)| profile.invalid.is_none())
                    .map(|(id, _)| id)
                    .cloned()
                    .collect();
                known_profiles.insert(profile_id.clone()); // clone: validation owns the new id while the profile insertion still needs it.
                // The publication is validated before a duplicate is
                // admitted.
                validate_layout_actions(&profile_id, &layout, &known_profiles, actions)?;
                let first_page = layout.first_available_page().map(|page| page.id.clone()); // clone: navigation state and the edited layout each retain this page identity.
                collection.profiles.insert(
                    profile_id.clone(), // clone: the mutation lookup and returned effect each retain this profile identity.
                    stored::Profile {
                        invalid: None,
                        name: stored_name(params.name.as_str())?,
                        revision: stored_values::Revision::ZERO,
                        layout,
                        bundle_source: None,
                        extra: Map::new(),
                    },
                );
                collection.profile_order.push(profile_id.clone()); // clone: the mutation lookup and returned effect each retain this profile identity.
                if params.activate == Some(true) {
                    collection.selected_profile_id = Some(profile_id.clone()); // clone: the mutation lookup and returned effect each retain this profile identity.
                    collection.live_profile_id = Some(profile_id.clone()); // clone: the mutation lookup and returned effect each retain this profile identity.
                    collection.live_page_id = first_page;
                }
                Ok(Effects {
                    device_id: Some(DeviceId::new(device.clone())), // clone: the candidate and emitted effect each retain this device identity.
                    profiles: vec![profile_id.clone()], // clone: the mutation lookup and returned effect each retain this profile identity.
                    created: Created {
                        profile_id: Some(profile_id),
                        ..Created::default()
                    },
                    device_changed: params.activate == Some(true),
                    revoke_plugin_ownership: true,
                    ..Effects::default()
                })
            },
        )
        .await
    }

    pub(crate) async fn rename_profile(
        &self,
        params: profile::RenameParams,
    ) -> Result<CommitResult, DeckError> {
        let device = params.device_id.id().clone(); // clone: the candidate and emitted effect each retain this device identity.
        self.mutate(Some(params.expected_revision), move |candidate, _, _| {
            let collection = require_collection_mut(&mut candidate.catalog, &device)?;
            let target = collection
                .profiles
                .get(&params.profile_id)
                .ok_or_else(|| DeckError::UnknownProfile(params.profile_id.clone()))?; // clone: the mutation lookup and returned effect each retain this profile identity.
            editable(target)?;
            unique_name(collection, params.name.as_str(), Some(&params.profile_id))?;
            let target = collection
                .profiles
                .get_mut(&params.profile_id)
                .ok_or_else(|| DeckError::UnknownProfile(params.profile_id.clone()))?; // clone: the mutation lookup and returned effect each retain this profile identity.
            target.name = stored_name(params.name.as_str())?;
            Ok(profile_effect(&device, params.profile_id))
        })
        .await
    }

    pub(crate) async fn move_profile(
        &self,
        params: profile::MoveParams,
    ) -> Result<CommitResult, DeckError> {
        let device = params.device_id.id().clone(); // clone: the candidate and emitted effect each retain this device identity.
        self.mutate(Some(params.expected_revision), move |candidate, _, _| {
            let collection = require_collection_mut(&mut candidate.catalog, &device)?;
            if collection
                .profiles
                .get(&params.profile_id)
                .is_some_and(|profile| profile.invalid.is_some())
            {
                return Err(DeckError::InvalidStoredProfile);
            }
            let Some(from) = collection
                .profile_order
                .iter()
                .position(|id| id == &params.profile_id)
            else {
                return Err(DeckError::UnknownProfile(params.profile_id.clone())); // clone: the mutation lookup and returned effect each retain this profile identity.
            };
            let to = usize::try_from(params.index.get()).map_err(|_| index_error())?;
            if to >= collection.profile_order.len() {
                return Err(index_error());
            }
            let id = collection.profile_order.remove(from);
            collection.profile_order.insert(to, id);
            Ok(effect(&device))
        })
        .await
    }

    pub(crate) async fn activate_profile(
        &self,
        params: profile::ActivateParams,
    ) -> Result<CommitResult, DeckError> {
        let device = params.device_id.id().clone(); // clone: the candidate and emitted effect each retain this device identity.
        self.mutate(params.expected_revision, move |candidate, _, actions| {
            let collection = require_collection_mut(&mut candidate.catalog, &device)?;
            let known_profiles = collection
                .profiles
                .iter()
                .filter(|(_, profile)| profile.invalid.is_none())
                .map(|(id, _)| id)
                .cloned()
                .collect();
            let profile = collection
                .profiles
                .get(&params.profile_id)
                // clone: the error owns the requested profile identity.
                .ok_or_else(|| DeckError::UnknownProfile(params.profile_id.clone()))?;
            if profile.invalid.is_some() {
                return Err(DeckError::InvalidStoredProfile);
            }
            let already_live = collection.live_profile_id.as_ref() == Some(&params.profile_id);
            // Selecting an already-live profile is skipped entirely; do not
            // introduce a stricter provider revalidation on that idempotent
            // path.
            if !already_live {
                validate_layout_actions(
                    &params.profile_id,
                    &profile.layout,
                    &known_profiles,
                    actions,
                )?;
            }
            let page = match params.page_id {
                Some(page) if profile.layout.page(&page).is_some() => page,
                Some(page) => return Err(DeckError::UnknownPage(page)),
                None if collection.live_profile_id.as_ref() == Some(&params.profile_id) => {
                    collection
                        .live_page_id
                        .clone() // clone: page validation keeps the stored selection available for the later mutation.
                        .filter(|page| profile.layout.page(page).is_some())
                        .or_else(|| {
                            profile
                                .layout
                                .first_available_page()
                                // clone: selection owns an id borrowed from the target layout.
                                .map(|page| page.id.clone())
                        })
                        .ok_or(DeckError::LastPage)?
                }
                None => profile
                    .layout
                    .first_available_page()
                    .map(|page| page.id.clone()) // clone: navigation state and the edited layout each retain this page identity.
                    .ok_or(DeckError::LastPage)?,
            };
            let selection_changed = collection.selected_profile_id.as_ref()
                != Some(&params.profile_id)
                || collection.live_profile_id.as_ref() != Some(&params.profile_id)
                || collection.live_page_id.as_ref() != Some(&page);
            collection.selected_profile_id = Some(params.profile_id.clone()); // clone: the mutation lookup and returned effect each retain this profile identity.
            collection.live_profile_id = Some(params.profile_id);
            collection.live_page_id = Some(page);
            Ok(Effects {
                device_id: Some(DeviceId::new(device)),
                device_changed: selection_changed,
                revoke_plugin_ownership: true,
                ..Effects::default()
            })
        })
        .await
    }

    pub(crate) async fn navigate_profile(
        &self,
        params: profile::NavigateParams,
    ) -> Result<CommitResult, DeckError> {
        self.navigate_profile_with_override(params, None).await
    }

    pub(crate) async fn navigate_profile_with_override(
        &self,
        params: profile::NavigateParams,
        plugin_override: Option<(Id, Id)>,
    ) -> Result<CommitResult, DeckError> {
        let device = params.device_id.id().clone(); // clone: the candidate and emitted effect each retain this device identity.
        let override_for_projection = plugin_override.clone(); // clone: compare the shown target after the mutation consumes its own override.
        let mut result = self
            .mutate(params.expected_revision, move |candidate, _, _| {
                let context_enabled = candidate
                    .catalog
                    .collections
                    .get(&device)
                    .is_some_and(|collection| collection.context.enabled);
                let effective_override = context_enabled.then_some(plugin_override).flatten();
                let target = candidate
                    .catalog
                    .collections
                    .get(&device)
                    .and_then(|collection| {
                        desired_target_in(
                            collection,
                            candidate.context_decisions.get(&device),
                            candidate.context_pages.get(&device),
                            effective_override.as_ref(),
                        )
                    })
                    .ok_or(DeckError::NothingLive)?;
                let collection = require_collection_mut(&mut candidate.catalog, &device)?;
                let profile = collection
                    .profiles
                    .get(&target.profile_id)
                    .ok_or_else(|| DeckError::UnknownProfile(target.profile_id.clone()))?; // clone: error reporting and the resolved target both own the profile id.
                if profile.layout.page(&params.page_id).is_none() {
                    return Err(DeckError::UnknownPage(params.page_id));
                }
                if params.page_id == target.page_id {
                    return Ok(effect(&device));
                }
                if context_enabled {
                    candidate
                        .context_pages
                        .entry(device.clone()) // clone: session navigation and the emitted device effect each own the id.
                        .or_default()
                        .insert(target.profile_id, params.page_id);
                } else {
                    collection.live_page_id = Some(params.page_id);
                }
                Ok(Effects {
                    device_id: Some(DeviceId::new(device)),
                    device_changed: true,
                    ..Effects::default()
                })
            })
            .await?;
        result.changed |= result.effects.device_changed
            && result.effects.device_id.as_ref().is_some_and(|device| {
                let override_target = override_for_projection.as_ref();
                super::super::desired_target(&result.before, device.id(), override_target)
                    != super::super::desired_target(&result.after, device.id(), override_target)
            });
        Ok(result)
    }

    pub(crate) async fn set_default_profile(
        &self,
        params: profile::ProfileParams,
    ) -> Result<CommitResult, DeckError> {
        let device = params.device_id.id().clone(); // clone: the candidate and emitted effect each retain this device identity.
        self.mutate(Some(params.expected_revision), move |candidate, _, _| {
            let collection = require_collection_mut(&mut candidate.catalog, &device)?;
            let profile = collection
                .profiles
                .get(&params.profile_id)
                // clone: the lookup error owns the requested target identity.
                .ok_or_else(|| DeckError::UnknownProfile(params.profile_id.clone()))?;
            if profile.invalid.is_some() {
                return Err(DeckError::InvalidStoredProfile);
            }
            if profile.layout.first_available_page().is_none() {
                return Err(DeckError::UnknownProfile(params.profile_id));
            }
            collection.context.default_profile_id = Some(params.profile_id.clone()); // clone: the mutation lookup and returned effect each retain this profile identity.
            collection.context.invalid_default = None;
            collection
                .context
                .rules
                .retain(|rule| rule.invalid.is_some() || rule.profile_id != params.profile_id);
            Ok(Effects {
                device_id: Some(DeviceId::new(device)),
                device_changed: true,
                // Changing the native default is an ownership-taking profile
                // operation.
                revoke_plugin_ownership: true,
                ..Effects::default()
            })
        })
        .await
    }

    pub(crate) async fn set_context_enabled(
        &self,
        params: profile::ContextEnabledParams,
    ) -> Result<CommitResult, DeckError> {
        let device = params.device_id.id().clone(); // clone: the candidate and emitted effect each retain this device identity.
        self.mutate(Some(params.expected_revision), move |candidate, _, _| {
            let collection = require_collection_mut(&mut candidate.catalog, &device)?;
            collection.context.enabled = params.enabled;
            Ok(Effects {
                device_id: Some(DeviceId::new(device)),
                device_changed: true,
                ..Effects::default()
            })
        })
        .await
    }

    pub(crate) async fn add_context_rule(
        &self,
        params: profile::AddRuleParams,
    ) -> Result<CommitResult, DeckError> {
        let device = params.device_id.id().clone(); // clone: the candidate and emitted effect each retain this device identity.
        self.mutate(Some(params.expected_revision), move |candidate, ids, _| {
            let collection = require_collection_mut(&mut candidate.catalog, &device)?;
            if collection.context.rules.len() >= 128 {
                return Err(DeckError::TooManyContextRules);
            }
            validate_rule_target(collection, &params.rule.profile_id)?;
            validate_application(params.rule.application_class.0.as_str())?;
            let id = ids.allocate().map_err(|_| DeckError::RevisionExhausted)?;
            collection.context.rules.push(stored::Rule {
                invalid: None,
                id: id.clone(), // clone: the mutation and its returned DTO each retain this persisted identity.
                name: stored_name(params.rule.name.0.as_str())?,
                application_class: stored_values::Text::new(
                    params.rule.application_class.0.as_str(),
                )
                .ok_or_else(self_application)?,
                profile_id: params.rule.profile_id,
                enabled: params.rule.enabled.unwrap_or(true),
                priority: stored::Priority::new(
                    params
                        .rule
                        .priority
                        .map_or(0, myxstream_ipc::types::Int::get),
                )
                .ok_or_else(|| invariant("bounded context priority is invalid"))?,
                workspace: workspace(params.rule.workspace)?,
                extra: Map::new(),
            });
            Ok(Effects {
                device_id: Some(DeviceId::new(device)),
                created: Created {
                    rule_id: Some(id),
                    ..Created::default()
                },
                device_changed: true,
                ..Effects::default()
            })
        })
        .await
    }

    pub(crate) async fn update_context_rule(
        &self,
        params: profile::UpdateRuleParams,
    ) -> Result<CommitResult, DeckError> {
        let device = params.device_id.id().clone(); // clone: the candidate and emitted effect each retain this device identity.
        self.mutate(Some(params.expected_revision), move |candidate, _, _| {
            let collection = require_collection_mut(&mut candidate.catalog, &device)?;
            let Some(index) = collection
                .context
                .rules
                .iter()
                .position(|rule| rule.id == params.rule.id)
            else {
                return Err(DeckError::UnknownContextRule(params.rule.id));
            };
            validate_rule_target(collection, &params.rule.profile_id)?;
            validate_application(params.rule.application_class.0.as_str())?;
            let rule = collection
                .context
                .rules
                .get_mut(index)
                .ok_or_else(|| DeckError::UnknownContextRule(params.rule.id.clone()))?; // clone: stored context state and its mutation result own separate identities.
            *rule = stored::Rule {
                invalid: None,
                id: params.rule.id,
                name: stored_name(params.rule.name.0.as_str())?,
                application_class: stored_values::Text::new(
                    params.rule.application_class.0.as_str(),
                )
                .ok_or_else(self_application)?,
                profile_id: params.rule.profile_id,
                enabled: params.rule.enabled.unwrap_or(true),
                priority: stored::Priority::new(
                    params
                        .rule
                        .priority
                        .map_or(0, myxstream_ipc::types::Int::get),
                )
                .ok_or_else(|| invariant("bounded context priority is invalid"))?,
                workspace: workspace(params.rule.workspace)?,
                extra: Map::new(),
            };
            Ok(Effects {
                device_id: Some(DeviceId::new(device)),
                device_changed: true,
                ..Effects::default()
            })
        })
        .await
    }

    pub(crate) async fn remove_context_rule(
        &self,
        params: profile::RemoveRuleParams,
    ) -> Result<CommitResult, DeckError> {
        let device = params.device_id.id().clone(); // clone: the candidate and emitted effect each retain this device identity.
        self.mutate(Some(params.expected_revision), move |candidate, _, _| {
            let collection = require_collection_mut(&mut candidate.catalog, &device)?;
            let Some(index) = collection
                .context
                .rules
                .iter()
                .position(|rule| rule.id == params.rule_id)
            else {
                return Err(DeckError::UnknownContextRule(params.rule_id));
            };
            collection.context.rules.remove(index);
            Ok(Effects {
                device_id: Some(DeviceId::new(device)),
                device_changed: true,
                ..Effects::default()
            })
        })
        .await
    }

    pub(crate) async fn preview_profile_delete(
        &self,
        params: profile::PreviewDeleteParams,
    ) -> Result<profile::RemovalPreview, DeckError> {
        let snapshot = self.read().await?;
        let actions = Arc::clone(&self.actions); // clone: the D6 preview worker owns the provider registry after this borrow ends.
        tokio::task::spawn_blocking(move || {
            removal_preview(
                snapshot.revision,
                snapshot.catalog.state(),
                &snapshot.sessions,
                params.device_id.id(),
                &params.profile_id,
                actions.as_ref(),
            )
        })
        .await
        .map_err(|_| DeckError::Internal("profile removal preview worker failed"))?
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the deletion transaction retargets committed, draft, and history references"
    )]
    pub(crate) async fn delete_profile(
        &self,
        params: profile::DeleteParams,
    ) -> Result<CommitResult, DeckError> {
        let device = params.device_id.id().clone(); // clone: the candidate and emitted effect each retain this device identity.
        self.mutate(
            Some(params.expected_revision),
            move |candidate, _, actions| {
                if !params.confirm {
                    return Err(DeckError::ConfirmationRequired);
                }
                let preview = removal_preview(
                    Revision::ZERO,
                    &candidate.catalog,
                    &candidate.sessions,
                    &device,
                    &params.profile_id,
                    actions,
                )?;
                if preview.parts().impact_token != params.impact_token {
                    return Err(DeckError::RemovalImpactChanged(
                        preview.parts().catalog_revision,
                    ));
                }
                if !preview.parts().can_delete {
                    return Err(DeckError::ProtectedProfile(
                        preview
                            .parts()
                            .protected_reasons
                            .as_slice()
                            .iter()
                            .map(|reason| reason.reason)
                            .collect(),
                    ));
                }
                let collection = require_collection_mut(&mut candidate.catalog, &device)?;
                if collection
                    .profiles
                    .get(&params.profile_id)
                    .is_some_and(|profile| profile.invalid.is_some())
                {
                    let target = collection
                        .live_target()
                        .map(|(profile, page)| (profile.clone(), page.clone())); // clone: selection survives removal of its referenced record.
                    collection.profiles.remove(&params.profile_id);
                    collection
                        .profile_order
                        .retain(|id| id != &params.profile_id);
                    if collection.selected_profile_id.as_ref() == Some(&params.profile_id) {
                        collection.selected_profile_id =
                            target.as_ref().map(|(profile, _)| profile.clone()); // clone: the selected profile and live target each own the identity.
                    }
                    if collection.live_profile_id.as_ref() == Some(&params.profile_id) {
                        (collection.live_profile_id, collection.live_page_id) = target.unzip();
                    }
                    if let Some(sessions) = candidate.sessions.get_mut(&device) {
                        sessions.remove(&params.profile_id);
                    }
                    if let Some(pages) = candidate.context_pages.get_mut(&device) {
                        pages.remove(&params.profile_id);
                    }
                    Candidate::clear_provider_values(
                        &mut candidate.provider_values,
                        &device,
                        Some(&params.profile_id),
                    );
                    return Ok(Effects {
                        device_id: Some(DeviceId::new(device)),
                        removed_profiles: vec![params.profile_id],
                        device_changed: true,
                        revoke_plugin_ownership: true,
                        ..Effects::default()
                    });
                }
                let default_id = preview
                    .parts()
                    .default_profile_id
                    .clone() // clone: the mutation owns its fallback while retaining the preview for impact checks.
                    .ok_or_else(|| DeckError::ProtectedProfile(Vec::new()))?;
                let mut changed_profiles = Vec::new();
                for (profile_id, value) in &mut collection.profiles {
                    if profile_id == &params.profile_id {
                        continue;
                    }
                    let fallback = (profile_id != &default_id).then_some(&default_id);
                    if retarget_layout(&mut value.layout, &params.profile_id, fallback, actions) {
                        changed_profiles.push(profile_id.clone()); // clone: the mutation lookup and returned effect each retain this profile identity.
                    }
                }
                if let Some(sessions) = candidate.sessions.get_mut(&device) {
                    for (profile_id, session) in sessions.iter_mut() {
                        let fallback = (profile_id != &default_id).then_some(&default_id);
                        let committed_changed = changed_profiles.contains(profile_id);
                        let mut session_changed = false;
                        if let Some(layout) = &mut session.draft {
                            session_changed |=
                                retarget_layout(layout, &params.profile_id, fallback, actions);
                        }
                        for entry in session.undo.iter_mut().chain(&mut session.redo) {
                            session_changed |= retarget_layout(
                                Arc::make_mut(&mut entry.layout),
                                &params.profile_id,
                                fallback,
                                actions,
                            );
                        }
                        if committed_changed && session.draft.is_some() {
                            let published = collection
                                .profiles
                                .get(profile_id)
                                .ok_or_else(|| DeckError::UnknownProfile(profile_id.clone()))?; // clone: the error owns the rejected profile id.
                            let previous = stored_revision(published.revision)?;
                            if session.base_revision == Some(previous) {
                                let next = previous
                                    .checked_add(1)
                                    .ok_or(DeckError::RevisionExhausted)?;
                                session.base_revision = Some(next);
                                session_changed = true;
                            }
                        }
                        if session_changed {
                            session.bump()?;
                        }
                    }
                    sessions.remove(&params.profile_id);
                }
                super::super::Candidate::clear_provider_values(
                    &mut candidate.provider_values,
                    &device,
                    Some(&params.profile_id),
                );
                if let Some(pages) = candidate.context_pages.get_mut(&device) {
                    pages.remove(&params.profile_id);
                }
                collection
                    .context
                    .rules
                    .retain(|rule| rule.profile_id != params.profile_id);
                collection.profiles.remove(&params.profile_id);
                collection
                    .profile_order
                    .retain(|id| id != &params.profile_id);
                let fallback_is_live =
                    collection.live_profile_id.as_ref() == Some(&params.profile_id);
                let known_profiles = collection
                    .profiles
                    .iter()
                    .filter(|(_, profile)| profile.invalid.is_none())
                    .map(|(id, _)| id)
                    .cloned()
                    .collect();
                // Only the live fallback is validated. Retargeted non-live
                // publications remain editable when an unrelated provider is
                // unavailable.
                if fallback_is_live {
                    let profile = collection
                        .profiles
                        .get(&default_id)
                        .ok_or_else(|| DeckError::UnknownProfile(default_id.clone()))?; // clone: the error owns the missing fallback id.
                    validate_layout_actions(
                        &default_id,
                        &profile.layout,
                        &known_profiles,
                        actions,
                    )?;
                }
                if collection.selected_profile_id.as_ref() == Some(&params.profile_id) {
                    collection.selected_profile_id = Some(default_id.clone()); // clone: the mutation lookup and returned effect each retain this profile identity.
                }
                let mut device_changed = false;
                if fallback_is_live {
                    let fallback = collection
                        .profiles
                        .get(&default_id)
                        .and_then(|profile| profile.layout.first_available_page())
                        .map(|page| page.id.clone()) // clone: navigation state and the edited layout each retain this page identity.
                        .ok_or(DeckError::LastPage)?;
                    collection.live_profile_id = Some(default_id);
                    collection.live_page_id = Some(fallback);
                    device_changed = true;
                }
                Ok(Effects {
                    device_id: Some(DeviceId::new(device)),
                    profiles: changed_profiles,
                    removed_profiles: vec![params.profile_id],
                    device_changed,
                    revoke_plugin_ownership: true,
                    ..Effects::default()
                })
            },
        )
        .await
    }
}
