//! Provider-backed action contract implementation.

use super::{
    ActionContract, Arc, AuthoringGeometry, BTreeMap, CompositionPreview, ContainedFace, Control,
    ControlSite, ControlTestContext, ControlTestPolicy, Controller, DeckError, DialPosition,
    FaceRead, Geometry, HashMap, HashSet, IdAllocator, JsonPointer, KeyComposition, Layout,
    NativeFace, ProviderActions, ProviderIds, StarterTarget, State, ValidationFailure,
    ValidatorText, fixed, provider_controller, provider_validation_failure, starter_layout,
    stored_controller, validate_container_tree,
};

impl ActionContract for ProviderActions {
    fn normalise_retired(&self, control: &mut Control) {
        self.normalise_retired_tree(control);
    }

    fn accepts(&self, _site: &ControlSite<'_>, control: &Control) -> bool {
        self.validation_error_available_tree(control).is_none()
            && validate_container_tree(control, &JsonPointer::root(), true, &|control| {
                self.child_declaration(control)
            })
            .is_ok()
    }

    fn validation_error(&self, control: &Control) -> Option<ValidatorText> {
        self.validation_error_tree(control)
            .map(|failure| failure.text)
    }

    fn needs_setup(&self, control: &Control) -> bool {
        self.needs_setup_tree(control)
    }

    fn authoring_target_unavailable(&self, device: &str, control: &Control) -> bool {
        let controller = provider_controller(control.controller);
        self.find(control.action.plugin.as_str(), control.action.uuid.as_str())
            .is_some_and(|(provider, manifest, action)| {
                let context = provider.deployment_context(device, control.id.as_str());
                manifest.controllers.contains(&controller)
                    && provider.authoring_target_unavailable(
                        context.as_str(),
                        action,
                        controller,
                        &control.settings,
                    )
            })
    }

    fn control_test(
        &self,
        control: &Control,
        context: &ControlTestContext,
    ) -> Result<ControlTestPolicy, DeckError> {
        let (provider, _, identity) = self
            .find(control.action.plugin.as_str(), control.action.uuid.as_str())
            .ok_or(DeckError::PluginAction)?;
        let policy = provider.control_test(
            identity,
            provider_controller(control.controller),
            &control.settings,
            context,
        );
        if matches!(policy, Ok(ControlTestPolicy::ImportedAction)) {
            return Ok(ControlTestPolicy::ImportedAction);
        }
        if let Some(failure) = self.validation_error_tree(control) {
            return Err(DeckError::ActionSettings {
                text: failure.text,
                path: JsonPointer::root().key("control"),
                value: failure.value,
            });
        }
        validate_container_tree(
            control,
            &JsonPointer::root().key("control"),
            true,
            &|control| self.child_declaration(control),
        )?;
        match policy {
            Ok(policy) => Ok(policy),
            Err(error) => {
                let text = ValidatorText::new(provider.authoring_validation_text(&error)).ok_or(
                    DeckError::Internal("provider returned an invalid validator text"),
                )?;
                Err(DeckError::ActionSettings {
                    text,
                    path: JsonPointer::root().key("control").key("settings"),
                    value: None,
                })
            }
        }
    }

    fn run_confirmed_control_test<'a>(
        &self,
        control: &'a Control,
        direction: i32,
    ) -> super::ConfirmedTestFuture<'a> {
        let provider = self
            .indexed_action(control.action.plugin.as_str(), control.action.uuid.as_str())
            .and_then(|action| {
                let provider = self.providers.get(action.provider)?;
                // clone: the future keeps the admitted provider and its identity after releasing the registry.
                Some((Arc::clone(provider), action.identity.clone()))
            });
        Box::pin(async move {
            use myxstream_actions::provider::ControlTestFailure;
            let (provider, identity) = provider.ok_or(DeckError::PluginAction)?;
            provider
                .run_confirmed_control_test(
                    &identity,
                    provider_controller(control.controller),
                    &control.settings,
                    direction,
                    u16::try_from(control.initial_state.get()).unwrap_or_default(),
                )
                .await
                .map_err(|error| match error {
                    ControlTestFailure::TargetHeld => DeckError::TargetHeld,
                    ControlTestFailure::TargetUnavailable => DeckError::TargetUnavailable,
                    ControlTestFailure::AudioDisconnected => DeckError::AudioDisconnected,
                    ControlTestFailure::AudioUnconfirmed => DeckError::AudioUnconfirmed,
                    ControlTestFailure::DesktopUnavailable => DeckError::DesktopUnavailable,
                })
        })
    }

    fn control_test_snapshot_needs(&self, control: &Control) -> Vec<String> {
        let Some((provider, _, identity)) =
            self.find(control.action.plugin.as_str(), control.action.uuid.as_str())
        else {
            return Vec::new();
        };
        provider.runtime_snapshot_needs(identity, &control.settings)
    }

    fn native_profile_export_supported(&self, plugin: &str, action: &str) -> bool {
        plugin != myxstream_actions_builtin::manifests::ids::PROVIDER
            || (self.find(plugin, action).is_some()
                && myxstream_actions_builtin::manifests::native_profile_export_supported(action))
    }

    fn default_control(
        &self,
        controller: Controller,
        ids: &mut IdAllocator,
    ) -> Result<Option<Control>, DeckError> {
        for provider in &self.providers {
            let Some((action, settings)) = provider.authoring_default_control(controller) else {
                continue;
            };
            // Only an action the registry indexes for the controller.
            let Some(states) = self.default_states(
                action.plugin.as_str(),
                action.action.as_str(),
                controller,
                &settings,
            ) else {
                continue;
            };
            let reference = myxstream_deck_model::codec::deck_state::ActionRef {
                plugin: myxstream_core::values::PackageId::new(action.plugin.as_str())
                    .map_err(|_| DeckError::Internal("a default action has an invalid plugin"))?,
                uuid: myxstream_deck_model::codec::values::ActionUuid::new(action.action.as_str())
                    .ok_or(DeckError::Internal("a default action has an invalid uuid"))?,
                extra: serde_json::Map::new(),
            };
            let id = ids.allocate().map_err(|_| DeckError::RevisionExhausted)?;
            let mut control = Control::new(id, reference, stored_controller(controller));
            control.settings = settings;
            if !states.is_empty() {
                control.states = states;
            }
            return Ok(Some(control));
        }
        Ok(None)
    }

    fn native_face(
        &self,
        control: &Control,
        device: Option<&myxstream_actions::DeviceId>,
    ) -> Option<NativeFace> {
        let (provider, manifest, identity) =
            self.find(control.action.plugin.as_str(), control.action.uuid.as_str())?;
        let controller = provider_controller(control.controller);
        manifest.controllers.contains(&controller).then(|| {
            let settings = Self::effective_face_settings(
                provider,
                manifest,
                identity,
                controller,
                &control.settings,
            );
            provider.authoring_native_face(identity, controller, device, &settings)
        })?
    }

    fn composition_preview<'a>(
        &self,
        control: &'a Control,
        requested: Option<usize>,
    ) -> Option<CompositionPreview<'a>> {
        let (provider, manifest, identity) =
            self.find(control.action.plugin.as_str(), control.action.uuid.as_str())?;
        let controller = provider_controller(control.controller);
        let bank = control.dial_bank.as_ref()?;
        let settings = Self::effective_face_settings(
            provider,
            manifest,
            identity,
            controller,
            &control.settings,
        );
        let selected = provider
            .authoring_composition_preview(
                identity,
                controller,
                &settings,
                bank.members.len(),
                requested,
            )?
            .active_member;
        Some(CompositionPreview {
            member: bank.members.get(selected)?,
            position: DialPosition {
                active_child: selected,
                children: bank.members.len(),
            },
        })
    }

    fn key_composition_preview(
        &self,
        control: &Control,
        device: &myxstream_actions::DeviceId,
        index: u8,
        installed: &dyn Fn(&Control, Controller) -> bool,
        target_unavailable: &dyn Fn(&str) -> bool,
    ) -> Option<KeyComposition> {
        let (provider, _, _) =
            self.find(control.action.plugin.as_str(), control.action.uuid.as_str())?;
        // A plugin child is present when its package is installed and it is
        // eligible for this container, running or not, as on the deck.
        let container = self.builtin_container_controller(control);
        let binding =
            crate::device_runtime::dial_preview_binding(device, control, index, |child| {
                child.action.plugin.as_str() == myxstream_actions_builtin::manifests::ids::PROVIDER
                    || container.is_some_and(|container| installed(child, container))
            })
            .ok()?;
        provider.authoring_key_composition_preview(&binding, target_unavailable)
    }

    fn native_face_at(
        &self,
        control: &Control,
        device: Option<&myxstream_actions::DeviceId>,
        state: usize,
    ) -> Option<NativeFace> {
        let (provider, manifest, identity) =
            self.find(control.action.plugin.as_str(), control.action.uuid.as_str())?;
        let controller = provider_controller(control.controller);
        manifest.controllers.contains(&controller).then(|| {
            let settings = Self::effective_face_settings(
                provider,
                manifest,
                identity,
                controller,
                &control.settings,
            );
            provider.authoring_native_face_at(identity, controller, device, &settings, state)
        })?
    }

    fn contained_face(
        &self,
        container: &Control,
        action: &Control,
        pages: &[&str],
    ) -> Option<ContainedFace> {
        let (container_provider, _, container_identity) = self.find(
            container.action.plugin.as_str(),
            container.action.uuid.as_str(),
        )?;
        let (action_provider, manifest, action_identity) =
            self.find(action.action.plugin.as_str(), action.action.uuid.as_str())?;
        let controller = provider_controller(action.controller);
        if !manifest.controllers.contains(&controller) {
            return None;
        }
        let settings = Self::effective_face_settings(
            action_provider,
            manifest,
            action_identity,
            controller,
            &action.settings,
        );
        container_provider.authoring_contained_face(
            container_identity,
            action_identity,
            controller,
            &settings,
            usize::try_from(action.initial_state.get()).unwrap_or(0),
            pages,
        )
    }

    fn is_container(&self, control: &Control) -> bool {
        self.find(control.action.plugin.as_str(), control.action.uuid.as_str())
            .is_some_and(|(_, manifest, _)| {
                manifest
                    .extension
                    .as_ref()
                    .and_then(|extension| extension.children.as_ref())
                    .is_some()
            })
    }

    fn face_reads(&self, control: &Control) -> Option<Vec<FaceRead>> {
        let (provider, manifest, identity) =
            self.find(control.action.plugin.as_str(), control.action.uuid.as_str())?;
        let controller = provider_controller(control.controller);
        let settings = Self::effective_face_settings(
            provider,
            manifest,
            identity,
            controller,
            &control.settings,
        );
        manifest
            .face_contract(controller, &settings)
            .map(|contract| contract.reads.clone()) // clone: the caller owns the effective contract reads.
    }

    fn base_state_images(&self, plugin: &str, action: &str) -> Vec<String> {
        self.find(plugin, action)
            .map_or_else(Vec::new, |(_, manifest, _)| {
                manifest
                    .states
                    .iter()
                    .map(|state| state.image.clone()) // clone: the caller owns the manifest's image ids.
                    .collect()
            })
    }

    fn default_image(&self, control: &Control, state: usize) -> Option<String> {
        self.default_states(
            control.action.plugin.as_str(),
            control.action.uuid.as_str(),
            provider_controller(control.controller),
            &control.settings,
        )?
        .get(state)
        .map(|state| state.image.as_str())
        .filter(|image| !image.is_empty())
        .map(str::to_owned)
    }

    fn option_faces(
        &self,
        control: &Control,
        device: Option<&myxstream_actions::DeviceId>,
        key: &str,
    ) -> Option<Vec<Option<NativeFace>>> {
        let (provider, manifest, identity) =
            self.find(control.action.plugin.as_str(), control.action.uuid.as_str())?;
        let controller = provider_controller(control.controller);
        if !manifest.controllers.contains(&controller) {
            return None;
        }
        let schema = manifest.extension.as_ref()?.schema().ok()?;
        let field = schema.fields().iter().find(|field| {
            field.option_preview.is_face()
                && field.key.as_deref() == Some(key)
                && field.applies_to(controller)
        })?;
        let settings = Self::effective_face_settings(
            provider,
            manifest,
            identity,
            controller,
            &control.settings,
        );
        Some(
            field
                .options
                .iter()
                .map(|option| {
                    provider.authoring_option_face(
                        identity,
                        controller,
                        device,
                        &settings,
                        key,
                        &option.value,
                    )
                })
                .collect(),
        )
    }

    fn publication_error(
        &self,
        control: &Control,
        profiles: &HashSet<String>,
        pages: &HashSet<String>,
    ) -> Option<ValidationFailure> {
        if let Some(error) = self.validation_error_available_tree(control) {
            return Some(error);
        }
        if validate_container_tree(control, &JsonPointer::root(), true, &|control| {
            self.child_declaration(control)
        })
        .is_err()
        {
            return fixed("This action's child controls are invalid.")
                .map(|text| ValidationFailure { text, value: None });
        }
        let (provider, _, _) =
            self.find(control.action.plugin.as_str(), control.action.uuid.as_str())?;
        control
            .to_stored_value()
            .ok()
            .and_then(|value| {
                provider
                    .validate_authoring_publication(
                        &value,
                        provider_controller(control.controller),
                        profiles,
                        pages,
                    )
                    .err()
            })
            .and_then(|error| provider_validation_failure(provider, &error))
    }

    fn unknown_device_reference(
        &self,
        control: &Control,
        known: &dyn Fn(&str, bool) -> bool,
    ) -> Option<(String, String)> {
        self.unavailable_authored_device(control, known)
            .or_else(|| {
                super::nested_controls(control)
                    .into_iter()
                    .find_map(|child| self.unknown_device_reference(child, known))
            })
    }

    fn profile_references(&self, control: &Control) -> Vec<myxstream_core::values::Id> {
        let mut profiles = self.collect_references(control, &|provider, value| {
            provider.authoring_profile_references(value)
        });
        profiles.sort_unstable();
        profiles.dedup();
        profiles
    }

    fn validate_authored_structure(
        &self,
        control: &Control,
        path: JsonPointer,
    ) -> Result<(), DeckError> {
        if let Some(failure) = self.validation_error_tree(control) {
            return Err(DeckError::ActionSettings {
                text: failure.text,
                path: path.key("settings"),
                value: failure.value,
            });
        }
        if let Some(failure) = self.plugin_child_error(control, false) {
            return Err(DeckError::ActionSettings {
                text: failure.text,
                path: path.key("children"),
                value: failure.value,
            });
        }
        validate_container_tree(control, &path, true, &|control| {
            self.child_declaration(control)
        })
    }

    fn validate_replacement(
        &self,
        existing: Option<&Control>,
        control: &mut Control,
        path: JsonPointer,
    ) -> Result<(), DeckError> {
        if !self.contains_preserved_node(control) {
            return self.validate_authored_structure(control, path);
        }
        if !self.preserve_unavailable_tree(existing, control) {
            return Err(DeckError::ActionSettings {
                text: fixed("The action provider is unavailable.").ok_or(DeckError::Internal(
                    "invalid unavailable-action validator text",
                ))?,
                path: path.key("settings"),
                value: None,
            });
        }
        if let Some(failure) = self.validation_error_available_tree(control) {
            return Err(DeckError::ActionSettings {
                text: failure.text,
                path: path.key("settings"),
                value: failure.value,
            });
        }
        if let Some(failure) = self.authored_stored_compatibility_error(existing, control) {
            return Err(DeckError::ActionSettings {
                text: failure.text,
                path: path.key("settings"),
                value: failure.value,
            });
        }
        validate_container_tree(control, &path, true, &|control| {
            self.child_declaration(control)
        })
    }

    fn default_states(
        &self,
        plugin: &str,
        action: &str,
        controller: Controller,
        settings: &myxstream_actions::Settings,
    ) -> Option<Vec<State>> {
        let (provider, manifest, action_id) = self.find(plugin, action)?;
        if !manifest.controllers.contains(&controller) {
            return None;
        }
        provider
            .authoring_default_states(action_id, controller, settings)
            .map(|defaults| {
                defaults
                    .iter()
                    .map(|default| {
                        use myxstream_deck_model::codec::deck_state::{
                            Alignment, FontSize, StateText,
                        };

                        let mut state = State::default();
                        if let Some(image) = default
                            .image
                            .as_deref()
                            .and_then(myxstream_deck_model::codec::deck_state::StateImage::new)
                        {
                            // A Deck Key glyph state starts with its title in
                            // the glyph's band, where a glyph key's text has
                            // always been; Top and Middle draw over the glyph.
                            if image.as_str().starts_with("glyph:") {
                                state.alignment = Alignment::Bottom;
                            }
                            state.image = image;
                        }

                        if default.provider_image {
                            state.extra.insert(
                                "providerDefaultImage".to_owned(),
                                serde_json::Value::from(state.image.as_str()),
                            );
                        }
                        if let Some(title) = default.title.as_deref().and_then(StateText::new) {
                            state.extra.insert(
                                "providerDefaultTitle".to_owned(),
                                serde_json::Value::from(title.as_str()),
                            );
                        }
                        if let Some(visible) = default.show_title {
                            state.show_title = visible;
                        }
                        if let Some(alignment) = match default.alignment.as_deref() {
                            Some("top") => Some(Alignment::Top),
                            Some("middle") => Some(Alignment::Middle),
                            Some("bottom") => Some(Alignment::Bottom),
                            _ => None,
                        } {
                            state.alignment = alignment;
                        }
                        if let Some(colour) = default.colour.as_deref().and_then(|colour| {
                            myxstream_core::values::ColorOrTheme::parse(colour).ok()
                        }) {
                            state.colour = colour;
                        }
                        if let Some(size) = default.font_size {
                            state.font_size = FontSize::clamped(i64::from(size));
                        }
                        state.bold = default.bold;
                        state.italic = default.italic;
                        state
                    })
                    .collect()
            })
    }

    fn remap_layout_references(
        &self,
        control: &mut Control,
        page_ids: &BTreeMap<myxstream_core::values::Id, myxstream_core::values::Id>,
    ) {
        let page_ids = page_ids
            .iter()
            .map(|(source, target)| (source.as_str().to_owned(), target.as_str().to_owned()))
            .collect::<HashMap<_, _>>();
        self.remap_references(control, |provider, value| {
            provider.remap_authoring_layout_references(value, &page_ids);
        });
    }

    fn remap_profile_reference(
        &self,
        control: &mut Control,
        source: &myxstream_core::values::Id,
        target: Option<&myxstream_core::values::Id>,
    ) {
        self.remap_references(control, |provider, value| {
            provider.remap_authoring_profile_references(
                value,
                source.as_str(),
                target.map_or("", myxstream_core::values::Id::as_str),
            );
        });
    }

    fn profile_reference_controls(
        &self,
        control: &Control,
        target: &myxstream_core::values::Id,
    ) -> Vec<myxstream_core::values::Id> {
        self.collect_references(control, &|provider, value| {
            provider.authoring_profile_reference_controls(value, target.as_str())
        })
    }

    fn references_profile(&self, control: &Control, profile: &myxstream_core::values::Id) -> bool {
        self.find(control.action.plugin.as_str(), control.action.uuid.as_str())
            .is_some_and(|(provider, _, _)| {
                provider.authoring_references_profile(&reference_data(control), profile.as_str())
            })
            || super::nested_controls(control)
                .into_iter()
                .any(|child| self.references_profile(child, profile))
    }

    fn audio_starter(
        &self,
        name: &str,
        targets: &[StarterTarget],
        step: u8,
        geometry: Geometry,
        ids: &mut IdAllocator,
    ) -> Result<Layout, DeckError> {
        let targets = serde_json::to_value(targets)
            .map_err(|_| DeckError::Internal("starter targets could not be encoded"))?;
        let mut ids = ProviderIds(ids);
        let mut refusal = None;
        let mut value = None;
        for provider in &self.providers {
            let Some(created) = provider.authoring_starter_profile(
                name,
                &targets,
                step,
                AuthoringGeometry {
                    keys: geometry.keys,
                    dials: geometry.dials,
                },
                &mut ids,
            ) else {
                continue;
            };
            match created {
                Ok(created) => {
                    value = Some(created);
                    break;
                }
                Err(error) => {
                    refusal = fixed(provider.authoring_validation_text(&error));
                }
            }
        }
        let value = value.ok_or_else(|| {
            refusal.map_or(DeckError::UnsupportedControls, |text| {
                DeckError::ActionSettings {
                    text,
                    path: JsonPointer::root().key("targets"),
                    value: None,
                }
            })
        })?;
        starter_layout(&value, geometry)
    }
}

// The host visits each stored control and dispatches its settings to its own provider.
fn reference_data(control: &Control) -> serde_json::Value {
    serde_json::json!({
        "id": control.id,
        "action": {"plugin": control.action.plugin.as_str(), "uuid": control.action.uuid.as_str()},
        "settings": control.settings,
    })
}

impl ProviderActions {
    fn collect_references(
        &self,
        control: &Control,
        collect: &impl Fn(
            &dyn myxstream_actions::provider::ActionProvider,
            &serde_json::Value,
        ) -> Vec<String>,
    ) -> Vec<myxstream_core::values::Id> {
        self.find(control.action.plugin.as_str(), control.action.uuid.as_str())
            .into_iter()
            .flat_map(|(provider, _, _)| collect(provider, &reference_data(control)))
            .filter_map(|id| myxstream_core::values::Id::new(id).ok())
            .chain(
                super::nested_controls(control)
                    .into_iter()
                    .flat_map(|child| self.collect_references(child, collect)),
            )
            .collect()
    }

    fn remap_references(
        &self,
        control: &mut Control,
        remap: impl Fn(&dyn myxstream_actions::provider::ActionProvider, &mut serde_json::Value),
    ) {
        super::authoring::visit_controls_mut(control, &mut |control| {
            if let Some((provider, _, _)) =
                self.find(control.action.plugin.as_str(), control.action.uuid.as_str())
            {
                let mut value = reference_data(control);
                remap(provider, &mut value);
                if let Some(serde_json::Value::Object(settings)) =
                    value.get_mut("settings").map(serde_json::Value::take)
                {
                    control.settings = settings;
                }
            }
        });
    }
}
