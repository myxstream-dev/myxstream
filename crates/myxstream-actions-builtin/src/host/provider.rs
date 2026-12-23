//! Provider dispatch, authoring policy and the command stream.

use std::{
    pin::Pin,
    sync::{Arc, PoisonError},
    task::{Context as TaskContext, Poll},
};

use async_trait::async_trait;
use futures_core::Stream;
use myxstream_actions::{
    ActionId, ContextId, Controller, DeviceId, Error, ProviderId, Settings,
    events::{ContextBinding, InputEvent, ProviderCommand},
    manifest::Catalogue,
    presentation::{KeyComposition, NativeFace},
    provider::{
        ActionProvider, AuthoringGeometry, AuthoringIds, AuthoringState, CommandStream, Consumed,
        ContainedFace, ControlTestContext, ControlTestPolicy,
    },
};
use myxstream_deck_model::authoring::{ActionPolicy, Geometry, IdGenerator};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

use super::{BuiltinProvider, Request, context, present, run, system, target_device, test_control};
use crate::manifests::{self, ids};

#[async_trait]
impl ActionProvider for BuiltinProvider {
    fn id(&self) -> &ProviderId {
        &self.id
    }

    fn describe(&self) -> Arc<Catalogue> {
        // clone: the immutable catalogue is shared, never copied.
        Arc::clone(&self.catalogue)
    }

    fn deployment_context(&self, device: &str, control: &str) -> ContextId {
        ContextId::on_device(device, control)
    }

    fn authoring_action_id(
        &self,
        _manifest: &myxstream_actions::manifest::Manifest,
        action: &myxstream_actions::manifest::ActionManifest,
    ) -> Option<ActionId> {
        Some(ActionId {
            plugin: manifests::plugin_uuid(),
            action: action.uuid.clone(), // clone: the provider-owned identity outlives the catalogue borrow.
        })
    }

    fn state_memory_scope(
        &self,
        action: &ActionId,
    ) -> myxstream_actions::provider::StateMemoryScope {
        if matches!(
            action.action.as_str(),
            crate::manifests::ids::WORKFLOW_SWITCH | crate::manifests::ids::SYSTEM_HOTKEY_SWITCH
        ) {
            myxstream_actions::provider::StateMemoryScope::ActiveProfile
        } else {
            myxstream_actions::provider::StateMemoryScope::Deployment
        }
    }

    fn reset_state_memory_on_binding_change(&self, action: &ActionId) -> bool {
        action.action.as_str() == crate::manifests::ids::SYSTEM_HOTKEY_SWITCH
    }

    fn context_memory_scope(
        &self,
        binding: &myxstream_actions::events::ContextBinding,
    ) -> myxstream_actions::provider::ContextMemoryScope {
        let retains_memory = |action: &ActionId| {
            action.plugin.as_str() == ids::PROVIDER
                && matches!(
                    manifests::classify(&action.action),
                    Some(
                        manifests::ActionKind::Timer
                            | manifests::ActionKind::File
                            | manifests::ActionKind::Command
                    )
                )
        };
        let composition_retains_memory = binding
            .composition
            .children
            .iter()
            .chain(binding.composition.bank.iter())
            .chain(binding.composition.double_press.iter())
            .chain(binding.composition.hold.iter())
            .any(|child| retains_memory(&child.action));
        if retains_memory(&binding.action) || composition_retains_memory {
            myxstream_actions::provider::ContextMemoryScope::StoredBinding
        } else {
            myxstream_actions::provider::ContextMemoryScope::Deployment
        }
    }

    fn has_context_memory(&self) -> bool {
        true
    }

    fn authoring_validation_text(&self, error: &Error) -> &'static str {
        match error {
            Error::Validation(raw) | Error::Unconfigured(raw) => {
                crate::validators::texts::sentence(raw)
            }
            Error::ValidationSentence { sentence, .. } => sentence,
            Error::Availability(_) => crate::validators::texts::UNKNOWN_ZONE,
            _ => crate::validators::texts::FALLBACK,
        }
    }

    async fn deliver(&self, context: &ContextId, event: InputEvent) -> Result<Consumed, Error> {
        let (reply, answer) = oneshot::channel();
        self.inbox
            .send(Request::Deliver {
                context: context.to_owned(),
                event: Box::new(event),
                reply,
            })
            .await
            .map_err(|_| Error::Provider(String::from("built-in provider stopped")))?;
        answer
            .await
            .map_err(|_| Error::Provider(String::from("built-in provider stopped")))?
    }

    fn commands(&self) -> CommandStream {
        let receiver = self
            .commands
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        Box::pin(Commands(receiver))
    }

    async fn presentation_fence(&self) -> Result<Vec<ProviderCommand>, Error> {
        let (reply, answer) = oneshot::channel();
        self.inbox
            .send(Request::PresentationFence { reply })
            .await
            .map_err(|_| Error::Provider(String::from("built-in provider stopped")))?;
        answer
            .await
            .map_err(|_| Error::Provider(String::from("built-in provider stopped")))
    }

    fn validate(
        &self,
        action: &ActionId,
        controller: Controller,
        settings: &Settings,
    ) -> Result<Settings, Error> {
        if action.plugin.as_str() != ids::PROVIDER {
            return Err(Error::Provider(String::from(
                "not a built-in action package",
            )));
        }
        self.validators
            .validate(&action.action, controller, settings, &*self.zones)
            .map_err(provider_validation_error)
    }

    fn validate_stored(
        &self,
        action: &ActionId,
        controller: Controller,
        settings: &Settings,
    ) -> Result<Settings, Error> {
        if action.plugin.as_str() != ids::PROVIDER {
            return Err(Error::Provider(String::from(
                "not a built-in action package",
            )));
        }
        self.validators
            .validate_stored(&action.action, controller, settings, &*self.zones)
            .map_err(provider_validation_error)
    }

    fn control_test(
        &self,
        action: &ActionId,
        controller: Controller,
        settings: &Settings,
        context: &ControlTestContext,
    ) -> Result<ControlTestPolicy, Error> {
        let _validated = self.validate_stored(action, controller, settings)?;
        let kind = manifests::classify(&action.action)
            .ok_or_else(|| Error::Provider(String::from("unknown built-in action")))?;
        let descriptor = self
            .catalogue
            .manifests
            .iter()
            .flat_map(|manifest| &manifest.actions)
            .find(|candidate| candidate.uuid == action.action)
            .ok_or_else(|| Error::Provider(String::from("unknown built-in action")))?;
        let simulated = |summary: String| Ok(ControlTestPolicy::Simulated(summary));
        match kind {
            manifests::ActionKind::AudioMute | manifests::ActionKind::AudioVolume => {
                Ok(ControlTestPolicy::ConfirmAudio)
            }
            manifests::ActionKind::Profile => {
                let target = settings
                    .get("profileId")
                    .and_then(Value::as_str)
                    .unwrap_or("next");
                let suffix = if target == "next" {
                    String::from("would show the next profile")
                } else {
                    format!("would select {target}")
                };
                simulated(format!("Profile selection simulation · {suffix}"))
            }
            manifests::ActionKind::PagePrevious
            | manifests::ActionKind::PageNext
            | manifests::ActionKind::PageGoto
            | manifests::ActionKind::PageIndicator => {
                simulated(String::from("Navigation simulation · would change page"))
            }
            manifests::ActionKind::Navigate => {
                let destination = navigation_destination(context, settings)
                    .unwrap_or_else(|| String::from("Unknown"));
                simulated(format!("Navigation simulation · would show {destination}"))
            }
            manifests::ActionKind::Sequence
            | manifests::ActionKind::Switch
            | manifests::ActionKind::Random
            | manifests::ActionKind::KeyLogic => simulated(format!(
                "Sequence simulation · {} valid actions",
                context.children
            )),
            manifests::ActionKind::DialBank => simulated(format!(
                "Dial Stack simulation · {} valid controls",
                context.dial_members
            )),
            manifests::ActionKind::DialSelector => simulated(format!(
                "Action Wheel simulation · {} valid controls",
                context.children
            )),
            manifests::ActionKind::DialTrigger => simulated(format!(
                "Action Trigger simulation · {} valid controls",
                context.children
            )),
            manifests::ActionKind::SystemInfo => {
                let metric = settings.get("metric").and_then(Value::as_str).unwrap_or("");
                let mount = settings.get("mount").and_then(Value::as_str).unwrap_or("/");
                let status = context.sampled_status.as_deref().map_or_else(
                    || {
                        // clone: the preview releases the watch before computing status.
                        let host = Arc::clone(&self.host.borrow());
                        system::control_test_status(metric, mount, host.as_ref())
                    },
                    str::to_owned,
                );
                simulated(format!("System information preview · {status}"))
            }
            kind if test_control::confirms_desktop(kind, controller) => {
                Ok(ControlTestPolicy::ConfirmDesktop)
            }
            manifests::ActionKind::Wait | manifests::ActionKind::Condition => {
                Ok(ControlTestPolicy::NotTestable)
            }
            _ => simulated(format!("{} simulation · runs on the deck", descriptor.name)),
        }
    }

    async fn run_confirmed_control_test(
        &self,
        action: &ActionId,
        controller: Controller,
        settings: &Settings,
        direction: i32,
        initial_state: u16,
    ) -> Result<
        myxstream_actions::provider::ConfirmedTest,
        myxstream_actions::provider::ControlTestFailure,
    > {
        use myxstream_actions::provider::ControlTestFailure;
        let settings = self
            .validate_stored(action, controller, settings)
            .map_err(|_| ControlTestFailure::TargetUnavailable)?;
        let kind =
            manifests::classify(&action.action).ok_or(ControlTestFailure::TargetUnavailable)?;
        let plan = test_control::plan(kind, controller, &settings, direction, initial_state)?;
        let (reply, answer) = oneshot::channel();
        self.inbox
            .send(Request::ControlTest { plan, reply })
            .await
            .map_err(|_| ControlTestFailure::TargetUnavailable)?;
        answer
            .await
            .map_err(|_| ControlTestFailure::TargetUnavailable)?
    }

    fn validate_authoring_publication(
        &self,
        data: &Value,
        controller: Controller,
        known_profiles: &std::collections::HashSet<String>,
        known_pages: &std::collections::HashSet<String>,
    ) -> Result<(), Error> {
        let policy = self
            .authoring
            .bind(&*self.zones, known_profiles, known_pages);
        let mut compatible = data.clone(); // clone: stored compatibility alters only the whole-profile validation copy.
        crate::validators::mask_stored_settings(
            &mut compatible,
            crate::validators::StoredSettingsPolicy::HostPublication,
        );
        policy
            .validate_for_publication(&compatible, deck_controller(controller))
            .map_err(|error| Error::Validation(error.to_string()))
    }

    fn authoring_profile_references(&self, data: &Value) -> Vec<String> {
        let profiles = std::collections::HashSet::new();
        let pages = std::collections::HashSet::new();
        let policy = self.authoring.bind(&*self.zones, &profiles, &pages);
        let mut candidates = std::collections::BTreeSet::new();
        collect_authoring_strings(data, &mut candidates);
        candidates
            .into_iter()
            .filter(|profile| manifests::policy::is_profile_reference_id(profile))
            .filter(|profile| policy.references_profile(data, profile))
            .collect()
    }

    fn authoring_references_profile(&self, data: &Value, profile_id: &str) -> bool {
        let profiles = std::collections::HashSet::new();
        let pages = std::collections::HashSet::new();
        self.authoring
            .bind(&*self.zones, &profiles, &pages)
            .references_profile(data, profile_id)
    }

    fn remap_authoring_layout_references(
        &self,
        data: &mut Value,
        page_ids: &std::collections::HashMap<String, String>,
    ) {
        let profiles = std::collections::HashSet::new();
        let pages = std::collections::HashSet::new();
        self.authoring
            .bind(&*self.zones, &profiles, &pages)
            .remap_layout_references(data, page_ids, &std::collections::HashMap::new());
    }

    fn remap_authoring_profile_references(&self, data: &mut Value, source: &str, target: &str) {
        let profiles = std::collections::HashSet::new();
        let pages = std::collections::HashSet::new();
        self.authoring
            .bind(&*self.zones, &profiles, &pages)
            .remap_profile_references(data, source, target);
    }

    fn authoring_profile_reference_controls(&self, data: &Value, target: &str) -> Vec<String> {
        manifests::policy::profile_reference_controls(data, target)
    }

    fn authoring_native_face(
        &self,
        action: &ActionId,
        controller: Controller,
        device: Option<&DeviceId>,
        settings: &Settings,
    ) -> Option<NativeFace> {
        if action.plugin.as_str() != ids::PROVIDER {
            return None;
        }
        let kind = manifests::classify(&action.action)?;
        match (controller, kind) {
            (
                controller @ (Controller::Keypad | Controller::Encoder),
                kind @ (manifests::ActionKind::Clock | manifests::ActionKind::WorldClock),
            ) => present::authoring_clock_face(kind, settings, controller == Controller::Encoder),
            (Controller::Keypad, manifests::ActionKind::Timer) => {
                Some(present::timer_key_face(settings, String::new()))
            }
            (Controller::Keypad, _) => {
                // clone: release the watch borrow before face construction calls helpers.
                let controls = Arc::clone(&self.controls.borrow());
                // clone: release the watch borrow before face construction calls helpers.
                let host = Arc::clone(&self.host.borrow());
                // clone: release the watch borrow before face construction calls helpers.
                let media = Arc::clone(&self.media.borrow());
                present::key_face(
                    kind,
                    settings,
                    controls.as_ref(),
                    host.as_ref(),
                    media.as_ref(),
                )
            }
            (Controller::Neo, manifests::ActionKind::InfobarClock) => {
                Some(NativeFace::Infobar(present::infobar_face(settings)))
            }
            (Controller::Encoder, manifests::ActionKind::AudioVolume) => {
                // clone: preview composition owns the latest audio rows after the watch guard drops.
                let rows = Arc::clone(&self.controls.borrow());
                // clone: preview composition owns the latest mixer-model appearance after the watch guard drops.
                let host = Arc::clone(&self.host.borrow());
                Some(present::authoring_volume_face(settings, &rows, &host))
            }
            (Controller::Encoder, manifests::ActionKind::BrightnessDial) => {
                // clone: preview composition owns the host snapshot after the watch guard drops.
                let host = Arc::clone(&self.host.borrow());
                let value = device
                    .map(|device| target_device(device.as_str(), settings))
                    .and_then(|device| host.device(device))
                    .and_then(|device| device.brightness);
                Some(present::level_dial_face(settings, value))
            }
            (Controller::Encoder, manifests::ActionKind::Media) => {
                // clone: preview composition owns the latest media snapshot after the watch guard drops.
                let media = Arc::clone(&self.media.borrow());
                Some(present::multimedia_face(settings, &media, None))
            }
            _ => None,
        }
    }

    fn authoring_target_unavailable(
        &self,
        context: &str,
        action: &ActionId,
        controller: Controller,
        settings: &Settings,
    ) -> bool {
        use manifests::ActionKind;

        if action.plugin.as_str() != ids::PROVIDER {
            return false;
        }
        let Some(kind) = manifests::classify(&action.action).filter(|&kind| {
            matches!(
                kind,
                ActionKind::File
                    | ActionKind::Command
                    | ActionKind::Application
                    | ActionKind::VirtualToggle
            ) || run::is_audio(kind)
        }) else {
            return false;
        };
        let validity = context::Validity::of_stored(
            &self.validators,
            &action.action,
            controller,
            settings,
            &*self.zones,
        );
        let host = Arc::clone(&self.host.borrow()); // clone: the preview reads a stable host observation.
        let rows = Arc::clone(&self.controls.borrow()); // clone: release the watch guard before looking up the target.
        let probe = validity
            .settings()
            .and_then(|settings| system::path_probe_arguments(kind, settings))
            .and_then(|arguments| {
                self.path_observations
                    .borrow()
                    .get(context)
                    .filter(|observation| observation.arguments == arguments)
                    .map(|observation| observation.probe)
            });
        system::target_needs_attention(Some(kind), &validity, &host, &rows, probe)
    }

    fn authoring_composition_preview(
        &self,
        action: &ActionId,
        controller: Controller,
        _settings: &Settings,
        members: usize,
        requested: Option<usize>,
    ) -> Option<myxstream_actions::provider::AuthoringComposition> {
        // A Dial Stack starts at its first member on every deployment and
        // ignores the stored `selected`, so its preview
        // does too, unless the request names the member it edits.
        let active_member = requested.unwrap_or(0);
        (action.plugin.as_str() == ids::PROVIDER
            && controller == Controller::Encoder
            && manifests::classify(&action.action) == Some(manifests::ActionKind::DialBank)
            && active_member < members)
            .then_some(myxstream_actions::provider::AuthoringComposition { active_member })
    }

    fn authoring_key_composition_preview(
        &self,
        binding: &ContextBinding,
        target_unavailable: &dyn Fn(&str) -> bool,
    ) -> Option<KeyComposition> {
        // The context the runtime would bind at appearance, with fresh
        // memory: the preview reads what the deck reads on deployment.
        let context =
            context::Context::new(binding, &self.catalogue, &self.validators, &*self.zones)?;
        // clone: release the watch borrow before composition reads the rows.
        let rows = Arc::clone(&self.controls.borrow());
        // clone: release the watch borrow before composition reads the host snapshot.
        let host = Arc::clone(&self.host.borrow());
        // A child's preview picture is the face its provider poses for the
        // stored control, as a key's preview is.
        let posed_face = |child: &context::Child, state: u16, dial: bool| {
            let settings = child.settings.face_settings()?;
            self.authoring_native_face_at(
                &ActionId {
                    plugin: manifests::plugin_uuid(),
                    // clone: the preview identity owns the child's action id.
                    action: child.uuid.clone(),
                },
                if dial {
                    Controller::Encoder
                } else {
                    Controller::Keypad
                },
                Some(&binding.device),
                settings,
                usize::from(state),
            )
        };
        present::key_composition(
            &context,
            &present::CompositionSources {
                catalogue: &self.catalogue,
                rows: &rows,
                host: &host,
                face: &posed_face,
                target_unavailable,
            },
        )
    }

    fn authoring_native_face_at(
        &self,
        action: &ActionId,
        controller: Controller,
        device: Option<&DeviceId>,
        settings: &Settings,
        state: usize,
    ) -> Option<NativeFace> {
        let face = self.authoring_native_face(action, controller, device, settings)?;
        if controller != Controller::Keypad {
            return Some(face);
        }
        let kind = manifests::classify(&action.action)?;
        present::posed_key_face(kind, settings, face, state)
    }

    fn authoring_contained_face(
        &self,
        container: &ActionId,
        action: &ActionId,
        controller: Controller,
        settings: &Settings,
        state: usize,
        pages: &[&str],
    ) -> Option<ContainedFace> {
        let container_kind = (container.plugin.as_str() == ids::PROVIDER)
            .then(|| manifests::classify(&container.action))??;
        if !matches!(
            container_kind,
            manifests::ActionKind::Sequence
                | manifests::ActionKind::Switch
                | manifests::ActionKind::Random
                | manifests::ActionKind::KeyLogic
                | manifests::ActionKind::DialBank
                | manifests::ActionKind::DialSelector
                | manifests::ActionKind::DialTrigger
        ) {
            return None;
        }
        if action.plugin.as_str() != ids::PROVIDER {
            return None;
        }
        self.contained_preview(action, controller, settings, state, pages)
    }

    fn authoring_option_face(
        &self,
        action: &ActionId,
        controller: Controller,
        device: Option<&DeviceId>,
        settings: &Settings,
        key: &str,
        value: &Value,
    ) -> Option<NativeFace> {
        // The face `authoring_native_face` describes, with the option chosen.
        let mut chosen = settings.clone(); // clone: the preview sets one option on its own copy of the stored settings.
        chosen.insert(key.to_owned(), value.clone()); // clone: the copy owns the option's value.
        self.authoring_native_face(action, controller, device, &chosen)
    }

    fn authoring_default_control(&self, controller: Controller) -> Option<(ActionId, Settings)> {
        // A Neo's Infobar starts with "Clock and pages" at its schema
        // defaults; no other slot starts filled.
        if controller != Controller::Neo {
            return None;
        }
        let uuid = myxstream_actions::ActionUuid::new(ids::INFOBAR_CLOCK);
        let action = manifests::find_action(&self.catalogue, &uuid)?;
        let settings = action
            .extension
            .as_ref()?
            .schema()
            .ok()?
            .defaults(controller);
        Some((
            ActionId {
                plugin: manifests::plugin_uuid(),
                action: uuid,
            },
            settings,
        ))
    }

    fn authoring_default_states(
        &self,
        action: &ActionId,
        controller: Controller,
        settings: &Settings,
    ) -> Option<Vec<AuthoringState>> {
        if action.plugin.as_str() != ids::PROVIDER {
            return None;
        }
        manifests::seeded_images(&self.catalogue, &action.action, controller, settings).map(
            |images| {
                images
                    .into_iter()
                    .map(|image| AuthoringState {
                        image,
                        ..AuthoringState::default()
                    })
                    .collect()
            },
        )
    }

    fn runtime_snapshot_needs(&self, action: &ActionId, settings: &Settings) -> Vec<String> {
        if action.plugin.as_str() != ids::PROVIDER {
            return Vec::new();
        }
        match manifests::classify(&action.action) {
            Some(manifests::ActionKind::HotkeySwitch | manifests::ActionKind::Shortcut) => {
                vec![String::from("tools")]
            }
            Some(manifests::ActionKind::Text) => vec![String::from("tools")],
            Some(manifests::ActionKind::Application) => vec![String::from("applications")],
            Some(manifests::ActionKind::SystemInfo) => {
                let mut needs = vec![String::from("system")];
                let metric = settings
                    .get("metric")
                    .and_then(Value::as_str)
                    .unwrap_or("cpu");
                if metric == "cpu" {
                    needs.push(String::from("system:cpu"));
                }
                if metric == "disk" {
                    let mount = settings.get("mount").and_then(Value::as_str).unwrap_or("/");
                    if std::path::Path::new(mount).is_absolute() {
                        needs.push(format!("system:disk:{mount}"));
                    }
                }
                needs
            }
            Some(manifests::ActionKind::AiUsage) => vec![String::from("ai-usage")],
            Some(manifests::ActionKind::DesktopIntegration) => settings
                .get("operation")
                .and_then(Value::as_str)
                .map(|operation| format!("integration:{operation}"))
                .into_iter()
                .collect(),
            _ => Vec::new(),
        }
    }

    fn authoring_starter_profile(
        &self,
        name: &str,
        targets: &Value,
        step: u8,
        geometry: AuthoringGeometry,
        ids: &mut dyn AuthoringIds,
    ) -> Option<Result<Value, Error>> {
        let profiles = std::collections::HashSet::new();
        let pages = std::collections::HashSet::new();
        let policy = self.authoring.bind(&*self.zones, &profiles, &pages);
        let mut ids = ProviderIds(ids);
        Some(
            policy
                .audio_starter_profile(
                    name,
                    targets,
                    step,
                    Geometry {
                        keys: geometry.keys,
                        dials: geometry.dials,
                    },
                    &mut ids,
                )
                .map_err(|error| Error::Validation(error.to_string())),
        )
    }
}

fn provider_validation_error(error: crate::Error) -> Error {
    match error {
        crate::Error::Unconfigured(message) => Error::Unconfigured(message),
        crate::Error::Availability(value) => Error::Availability(value),
        crate::Error::ValidationSentence(raw, sentence) => {
            Error::ValidationSentence { raw, sentence }
        }
        error => Error::Validation(error.to_string()),
    }
}

fn navigation_destination(context: &ControlTestContext, settings: &Settings) -> Option<String> {
    if context.pages.is_empty() {
        return None;
    }
    let destination = settings.get("destination")?.as_str()?;
    let current = context
        .pages
        .iter()
        .position(|(id, _)| id == &context.current_page)
        .unwrap_or(0);
    let index = match destination {
        "home" | "back" => 0,
        "next" => (current + 1) % context.pages.len(),
        "previous" => (current + context.pages.len() - 1) % context.pages.len(),
        "page" => context.pages.iter().position(|(id, _)| {
            Some(id.as_str()) == settings.get("pageId").and_then(Value::as_str)
        })?,
        _ => return None,
    };
    context.pages.get(index).map(|(_, name)| name.clone()) // clone: the Control Test result owns its simulated page name.
}

struct ProviderIds<'a>(&'a mut dyn AuthoringIds);

impl IdGenerator for ProviderIds<'_> {
    fn next_id(&mut self) -> Result<String, myxstream_deck_model::Error> {
        self.0
            .next_id()
            .map_err(|_| myxstream_deck_model::Error::Invalid("id generation failed"))
    }
}

fn deck_controller(controller: Controller) -> myxstream_deck_model::containers::Controller {
    match controller {
        Controller::Keypad => myxstream_deck_model::containers::Controller::Keypad,
        Controller::Encoder => myxstream_deck_model::containers::Controller::Encoder,
        Controller::Neo => myxstream_deck_model::containers::Controller::Neo,
    }
}

fn collect_authoring_strings(value: &Value, strings: &mut std::collections::BTreeSet<String>) {
    match value {
        Value::String(value) => {
            strings.insert(value.clone()); // clone: the candidate reference set owns strings borrowed from provider data.
        }
        Value::Array(values) => {
            for value in values {
                collect_authoring_strings(value, strings);
            }
        }
        Value::Object(values) => {
            for value in values.values() {
                collect_authoring_strings(value, strings);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

/// The command stream; empty after the first `commands()` call.
struct Commands(Option<mpsc::Receiver<ProviderCommand>>);

impl Stream for Commands {
    type Item = ProviderCommand;

    fn poll_next(
        mut self: Pin<&mut Self>,
        context: &mut TaskContext<'_>,
    ) -> Poll<Option<Self::Item>> {
        match self.0.as_mut() {
            Some(receiver) => receiver.poll_recv(context),
            None => Poll::Ready(None),
        }
    }
}
