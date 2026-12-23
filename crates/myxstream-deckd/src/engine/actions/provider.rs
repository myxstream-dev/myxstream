//! Provider action normalisation and state conformance.

use myxstream_actions::schema::{Field, VisibilityClause, clauses_hold};
use myxstream_actions::{ActionId, Settings};
use serde_json::Value;

use super::{
    ActionContract, ActionManifest, ActionProvider, Arc, Catalogue, Children, Control, Controller,
    HashMap, ProviderActions, State, StateImage, ValidationFailure, ValidatorText, nested_controls,
    provider_controller, provider_validation_failure,
};

#[derive(Clone, Copy)]
pub(crate) enum CatalogueReference<'a> {
    Device {
        id: &'a str,
        virtual_only: bool,
    },
    Profile {
        device: Option<&'a str>,
        id: &'a str,
    },
    Page {
        device: Option<&'a str>,
        profile: Option<&'a str>,
        id: &'a str,
    },
}

pub(super) struct IndexedAction {
    pub(super) provider: usize,
    manifest: ActionManifest,
    pub(super) identity: ActionId,
    references: Box<[ReferenceField]>,
}

#[derive(Clone, Copy)]
enum ReferenceSource {
    Device { virtual_only: bool },
    Profile,
    Page,
}

impl ReferenceSource {
    fn from_name(source: &str) -> Option<Self> {
        match source {
            "decks" => Some(Self::Device {
                virtual_only: false,
            }),
            "virtualDecks" => Some(Self::Device { virtual_only: true }),
            "profiles" => Some(Self::Profile),
            "pages" => Some(Self::Page),
            _ => None,
        }
    }

    fn reference<'a>(self, id: &'a str, settings: &'a Settings) -> CatalogueReference<'a> {
        let configured_device = || {
            settings
                .get("device")
                .and_then(Value::as_str)
                .filter(|device| *device != "current")
        };
        match self {
            Self::Device { virtual_only } => CatalogueReference::Device { id, virtual_only },
            Self::Profile => CatalogueReference::Profile {
                device: configured_device(),
                id,
            },
            Self::Page => {
                let device = configured_device();
                CatalogueReference::Page {
                    device,
                    profile: device.and_then(|_| settings.get("profileId").and_then(Value::as_str)),
                    id,
                }
            }
        }
    }
}

struct ReferenceField {
    key: String,
    source: ReferenceSource,
    options: Box<[String]>,
    visible_when: Box<[VisibilityClause]>,
}

impl ReferenceField {
    fn from_manifest(manifest: &ActionManifest) -> Box<[Self]> {
        let Some(extension) = &manifest.extension else {
            return Box::default();
        };
        // A schema without a catalogue source has no reference rules to index.
        if !extension.settings.iter().any(|field| {
            field
                .get("source")
                .and_then(Value::as_str)
                .and_then(ReferenceSource::from_name)
                .is_some()
        }) {
            return Box::default();
        }
        let Ok(schema) = extension.schema() else {
            return Box::default();
        };
        schema
            .fields()
            .iter()
            .filter_map(Self::from_field)
            .collect()
    }

    fn from_field(field: &Field) -> Option<Self> {
        let source = ReferenceSource::from_name(field.source.as_deref()?)?;
        // clone: the index owns the reference key after discarding the parsed schema.
        let key = field.key.clone()?;
        let options = field
            .options
            .iter()
            .filter_map(|option| option.value.as_str())
            .map(str::to_owned)
            .collect();
        let visible_when = if field.omit_when_hidden {
            field.visible_when.as_slice().into()
        } else {
            Box::default()
        };
        Some(Self {
            key,
            source,
            options,
            visible_when,
        })
    }

    fn candidate<'a>(&self, settings: &'a Settings) -> Option<&'a str> {
        let id = settings.get(&self.key)?.as_str()?;
        (!id.is_empty() && !self.options.iter().any(|option| option == id)).then_some(id)
    }
}

impl ProviderActions {
    #[must_use]
    pub(crate) fn new(providers: Vec<Arc<dyn ActionProvider>>) -> Self {
        let mut actions = HashMap::new();
        for (index, provider) in providers.iter().enumerate() {
            let catalogue: Arc<Catalogue> = provider.describe();
            for manifest in &catalogue.manifests {
                for action in &manifest.actions {
                    let Some(identity) = provider.authoring_action_id(manifest, action) else {
                        continue;
                    };
                    actions.insert(
                        (
                            identity.plugin.as_str().to_owned(),
                            identity.action.as_str().to_owned(),
                        ),
                        IndexedAction {
                            provider: index,
                            // clone: the registry owns manifest data after catalogue traversal.
                            manifest: action.clone(),
                            identity,
                            references: ReferenceField::from_manifest(action),
                        },
                    );
                }
            }
        }
        Self { providers, actions }
    }

    pub(super) fn find(
        &self,
        plugin: &str,
        action: &str,
    ) -> Option<(
        &dyn ActionProvider,
        &ActionManifest,
        &myxstream_actions::ActionId,
    )> {
        let action = self.indexed_action(plugin, action)?;
        Some((
            self.providers.get(action.provider)?.as_ref(),
            &action.manifest,
            &action.identity,
        ))
    }

    pub(super) fn indexed_action(&self, plugin: &str, action: &str) -> Option<&IndexedAction> {
        self.actions.get(&(plugin.to_owned(), action.to_owned()))
    }

    fn reference_fields(&self, control: &Control) -> &[ReferenceField] {
        self.indexed_action(control.action.plugin.as_str(), control.action.uuid.as_str())
            .map_or(&[], |action| action.references.as_ref())
    }

    pub(super) fn child_declaration(&self, control: &Control) -> Option<Children> {
        let (_, manifest, _) =
            self.find(control.action.plugin.as_str(), control.action.uuid.as_str())?;
        // clone: structural validation owns the child declaration.
        manifest.extension.as_ref()?.children.clone()
    }

    /// Settings used by every provider-owned authoring face. A valid
    /// control takes the provider's canonical values. An unconfigured or
    /// invalid control remains previewable from schema defaults with its
    /// stored appearance overlaid, matching the live provider fallback.
    pub(super) fn effective_face_settings(
        provider: &dyn ActionProvider,
        manifest: &ActionManifest,
        identity: &myxstream_actions::ActionId,
        controller: Controller,
        stored: &myxstream_actions::Settings,
    ) -> myxstream_actions::Settings {
        provider
            .validate(identity, controller, stored)
            .unwrap_or_else(|_| {
                let mut effective = manifest
                    .extension
                    .as_ref()
                    .and_then(|extension| extension.schema().ok())
                    .map_or_else(myxstream_actions::Settings::new, |schema| {
                        schema.defaults(controller)
                    });
                for (key, value) in stored {
                    effective.insert(key.clone(), value.clone()); // clone: the fallback face owns stored keys and values over its defaults.
                }
                effective
            })
    }

    pub(super) fn validation_error_tree(&self, control: &Control) -> Option<ValidationFailure> {
        let Some((provider, manifest, identity)) =
            self.find(control.action.plugin.as_str(), control.action.uuid.as_str())
        else {
            return fixed("The action provider is unavailable.")
                .map(|text| ValidationFailure { text, value: None });
        };
        let controller = provider_controller(control.controller);
        if !manifest.controllers.contains(&controller) {
            return fixed("This action does not support the selected controller.")
                .map(|text| ValidationFailure { text, value: None });
        }
        if let Err(error) = provider.validate(identity, controller, &control.settings)
            && !matches!(error, myxstream_actions::Error::Unconfigured(_))
        {
            return provider_validation_failure(provider, &error);
        }
        control
            .children
            .iter()
            .find_map(|child| self.validation_error_tree(child))
            .or_else(|| {
                control
                    .gestures
                    .double_press
                    .iter()
                    .chain(control.gestures.hold.iter())
                    .find_map(|gesture| match &gesture.kind {
                        myxstream_deck_model::codec::deck_state::GestureKind::Choice { .. } => None,
                        myxstream_deck_model::codec::deck_state::GestureKind::Action {
                            control,
                        } => self.validation_error_tree(control),
                    })
            })
            .or_else(|| {
                control.dial_bank.as_ref().and_then(|bank| {
                    bank.members
                        .iter()
                        .find_map(|member| self.validation_error_tree(member))
                })
            })
    }

    pub(super) fn needs_setup_tree(&self, control: &Control) -> bool {
        let own = self
            .find(control.action.plugin.as_str(), control.action.uuid.as_str())
            .is_some_and(|(provider, manifest, identity)| {
                let controller = provider_controller(control.controller);
                manifest.controllers.contains(&controller)
                    && matches!(
                        provider.validate_stored(identity, controller, &control.settings),
                        Err(myxstream_actions::Error::Unconfigured(_))
                    )
            });
        own || nested_controls(control)
            .into_iter()
            .any(|child| self.needs_setup_tree(child))
    }

    pub(super) fn validation_error_available_tree(
        &self,
        control: &Control,
    ) -> Option<ValidationFailure> {
        if let Some((provider, manifest, identity)) =
            self.find(control.action.plugin.as_str(), control.action.uuid.as_str())
        {
            let controller = provider_controller(control.controller);
            if !manifest.controllers.contains(&controller) {
                return fixed("This action does not support the selected controller.")
                    .map(|text| ValidationFailure { text, value: None });
            }
            if let Err(error) = provider.validate_stored(identity, controller, &control.settings)
                && !matches!(error, myxstream_actions::Error::Unconfigured(_))
            {
                return provider_validation_failure(provider, &error);
            }
        }
        control
            .children
            .iter()
            .find_map(|child| self.validation_error_available_tree(child))
            .or_else(|| {
                control
                    .gestures
                    .double_press
                    .iter()
                    .chain(control.gestures.hold.iter())
                    .find_map(|gesture| match &gesture.kind {
                        myxstream_deck_model::codec::deck_state::GestureKind::Choice { .. } => None,
                        myxstream_deck_model::codec::deck_state::GestureKind::Action {
                            control,
                        } => self.validation_error_available_tree(control),
                    })
            })
            .or_else(|| {
                control.dial_bank.as_ref().and_then(|bank| {
                    bank.members
                        .iter()
                        .find_map(|member| self.validation_error_available_tree(member))
                })
            })
    }

    pub(crate) fn unavailable_catalogue_reference(
        &self,
        control: &Control,
        known: &impl Fn(CatalogueReference<'_>) -> bool,
    ) -> Option<String> {
        self.reference_fields(control).iter().find_map(|field| {
            if !clauses_hold(&field.visible_when, &control.settings) {
                return None;
            }
            let candidate = field.candidate(&control.settings)?;
            (!known(field.source.reference(candidate, &control.settings))).then(|| {
                // clone: the refusal owns the unresolved key independently of the index.
                field.key.clone()
            })
        })
    }

    /// Authored writes check submitted device IDs even for hidden pickers.
    pub(super) fn unavailable_authored_device(
        &self,
        control: &Control,
        known: &dyn Fn(&str, bool) -> bool,
    ) -> Option<(String, String)> {
        self.reference_fields(control).iter().find_map(|field| {
            let ReferenceSource::Device { virtual_only } = field.source else {
                return None;
            };
            let id = field.candidate(&control.settings)?;
            (!known(id, virtual_only)).then(|| {
                // clone: the refusal keeps the field key after the catalogue read ends.
                (field.key.clone(), id.to_owned())
            })
        })
    }

    pub(crate) fn catalogue_references_resolve(
        &self,
        control: &Control,
        known: &impl Fn(CatalogueReference<'_>) -> bool,
    ) -> bool {
        control.invalid.is_some()
            || (self
                .unavailable_catalogue_reference(control, known)
                .is_none()
                && nested_controls(control)
                    .into_iter()
                    .all(|child| self.catalogue_references_resolve(child, known)))
    }

    fn stored_only_failure(&self, control: &Control) -> Option<ValidationFailure> {
        let (provider, manifest, identity) =
            self.find(control.action.plugin.as_str(), control.action.uuid.as_str())?;
        let controller = provider_controller(control.controller);
        if !manifest.controllers.contains(&controller) {
            return None;
        }
        let error = provider
            .validate(identity, controller, &control.settings)
            .err()
            .filter(|error| !matches!(error, myxstream_actions::Error::Unconfigured(_)))?;
        provider
            .validate_stored(identity, controller, &control.settings)
            .is_ok()
            .then(|| provider_validation_failure(provider, &error))
            .flatten()
    }

    fn collect_stored_only<'a>(&self, control: &'a Control, stored: &mut Vec<&'a Control>) {
        if self.stored_only_failure(control).is_some() {
            stored.push(control);
        }
        for child in nested_controls(control) {
            self.collect_stored_only(child, stored);
        }
    }

    fn claim_stored_only(
        &self,
        control: &Control,
        stored: &mut Vec<&Control>,
    ) -> Option<ValidationFailure> {
        if let Some(failure) = self.stored_only_failure(control) {
            let Some(index) = stored.iter().position(|candidate| **candidate == *control) else {
                return Some(failure);
            };
            stored.swap_remove(index);
        }
        nested_controls(control)
            .into_iter()
            .find_map(|child| self.claim_stored_only(child, stored))
    }

    pub(super) fn authored_stored_compatibility_error(
        &self,
        existing: Option<&Control>,
        control: &Control,
    ) -> Option<ValidationFailure> {
        let mut stored = Vec::new();
        if let Some(existing) = existing {
            self.collect_stored_only(existing, &mut stored);
        }
        self.claim_stored_only(control, &mut stored)
    }

    fn contains_unavailable(&self, control: &Control) -> bool {
        self.find(control.action.plugin.as_str(), control.action.uuid.as_str())
            .is_none()
            || nested_controls(control)
                .into_iter()
                .any(|nested| self.contains_unavailable(nested))
    }

    fn is_ineligible_plugin_child(
        &self,
        control: &Control,
        container_controller: Controller,
    ) -> bool {
        if control.action.plugin.as_str() == myxstream_actions_builtin::manifests::ids::PROVIDER {
            return false;
        }
        self.find(control.action.plugin.as_str(), control.action.uuid.as_str())
            .is_some_and(|(_, action, _)| {
                !action.supported_in_multi_actions
                    || provider_controller(control.controller) != container_controller
                    || !action
                        .controllers
                        .contains(&provider_controller(control.controller))
            })
    }

    pub(super) fn builtin_container_controller(&self, control: &Control) -> Option<Controller> {
        (control.action.plugin.as_str() == myxstream_actions_builtin::manifests::ids::PROVIDER)
            .then(|| {
                self.find(control.action.plugin.as_str(), control.action.uuid.as_str())
                    .and_then(|(_, action, _)| action.extension.as_ref()?.children.as_ref())
                    .map(|children| children.controller)
            })
            .flatten()
    }

    pub(super) fn contains_preserved_node(&self, control: &Control) -> bool {
        self.contains_unavailable(control)
            || (self
                .builtin_container_controller(control)
                .is_some_and(|controller| {
                    control
                        .children
                        .iter()
                        .chain(
                            control
                                .dial_bank
                                .iter()
                                .flat_map(|bank| bank.members.iter()),
                        )
                        .any(|child| self.is_ineligible_plugin_child(child, controller))
                }))
            || nested_controls(control)
                .into_iter()
                .any(|nested| self.contains_preserved_node(nested))
    }

    /// Provider-neutral half of the plugin child check. The built-in provider
    /// owns container grammar; the registry alone knows whether a foreign
    /// child is installed, admitted for this controller and opted in.
    pub(super) fn plugin_child_error(
        &self,
        control: &Control,
        allow_unavailable: bool,
    ) -> Option<ValidationFailure> {
        let (_, parent, _) =
            self.find(control.action.plugin.as_str(), control.action.uuid.as_str())?;
        if control.action.plugin.as_str() != myxstream_actions_builtin::manifests::ids::PROVIDER {
            return None;
        }
        let declaration = parent.extension.as_ref()?.children.as_ref()?;
        let children = control.children.iter().chain(
            control
                .dial_bank
                .iter()
                .flat_map(|bank| bank.members.iter()),
        );
        for child in children {
            if child.action.plugin.as_str() == myxstream_actions_builtin::manifests::ids::PROVIDER {
                continue;
            }
            let Some((_, action, _)) =
                self.find(child.action.plugin.as_str(), child.action.uuid.as_str())
            else {
                if allow_unavailable {
                    continue;
                }
                return fixed("The action provider is unavailable.")
                    .map(|text| ValidationFailure { text, value: None });
            };
            if !action.supported_in_multi_actions
                || provider_controller(child.controller) != declaration.controller
                || !action
                    .controllers
                    .contains(&provider_controller(child.controller))
            {
                return fixed("That plugin action cannot be added to this container.")
                    .map(|text| ValidationFailure { text, value: None });
            }
            if let Some(state) = child
                .container
                .as_ref()
                .and_then(|container| container.state)
                && (action.states.len() < 2 || usize::from(u8::from(state)) >= action.states.len())
            {
                return fixed("This action's child controls are invalid.")
                    .map(|text| ValidationFailure { text, value: None });
            }
        }
        None
    }

    /// Whether every unavailable node of a replacement is already stored in
    /// the control it replaces, wherever it now sits in the tree. A sibling
    /// edit may move a stored node, but a node with no stored match is newly
    /// authored and refused. Each stored node answers once, and a
    /// match keeps its persisted id.
    pub(super) fn preserve_unavailable_tree(
        &self,
        existing: Option<&Control>,
        control: &mut Control,
    ) -> bool {
        let mut stored = Vec::new();
        if let Some(existing) = existing {
            self.collect_unavailable(existing, false, &mut stored);
        }
        self.claim_unavailable(control, false, &mut stored)
    }

    fn collect_unavailable<'a>(
        &self,
        control: &'a Control,
        ineligible: bool,
        stored: &mut Vec<&'a Control>,
    ) {
        if ineligible
            || self
                .find(control.action.plugin.as_str(), control.action.uuid.as_str())
                .is_none()
        {
            stored.push(control);
        }
        let container = self.builtin_container_controller(control);
        for child in &control.children {
            self.collect_unavailable(
                child,
                container
                    .is_some_and(|controller| self.is_ineligible_plugin_child(child, controller)),
                stored,
            );
        }
        for gesture in control
            .gestures
            .double_press
            .iter()
            .chain(control.gestures.hold.iter())
        {
            if let myxstream_deck_model::codec::deck_state::GestureKind::Action { control } =
                &gesture.kind
            {
                self.collect_unavailable(control, false, stored);
            }
        }
        if let Some(bank) = &control.dial_bank {
            for member in &bank.members {
                self.collect_unavailable(
                    member,
                    container.is_some_and(|controller| {
                        self.is_ineligible_plugin_child(member, controller)
                    }),
                    stored,
                );
            }
        }
    }

    fn claim_unavailable(
        &self,
        control: &mut Control,
        ineligible: bool,
        stored: &mut Vec<&Control>,
    ) -> bool {
        if ineligible
            || self
                .find(control.action.plugin.as_str(), control.action.uuid.as_str())
                .is_none()
        {
            let same = |candidate: &&Control| {
                candidate.action == control.action
                    && candidate.settings == control.settings
                    && candidate.resources == control.resources
            };
            let Some(position) = stored
                .iter()
                .position(|candidate| {
                    candidate.id == control.id && candidate.action == control.action
                })
                .or_else(|| stored.iter().position(same))
            else {
                return false;
            };
            control.id = stored.swap_remove(position).id.clone(); // clone: the replacement retains the persisted unavailable-node identity.
        }
        let container = self.builtin_container_controller(control);
        control.children.iter_mut().all(|child| {
            self.claim_unavailable(
                child,
                container
                    .is_some_and(|controller| self.is_ineligible_plugin_child(child, controller)),
                stored,
            )
        }) && control
            .gestures
            .double_press
            .iter_mut()
            .chain(control.gestures.hold.iter_mut())
            .all(|gesture| match &mut gesture.kind {
                myxstream_deck_model::codec::deck_state::GestureKind::Choice { .. } => true,
                myxstream_deck_model::codec::deck_state::GestureKind::Action { control } => {
                    self.claim_unavailable(control, false, stored)
                }
            })
            && control.dial_bank.as_mut().is_none_or(|bank| {
                bank.members.iter_mut().all(|member| {
                    self.claim_unavailable(
                        member,
                        container.is_some_and(|controller| {
                            self.is_ineligible_plugin_child(member, controller)
                        }),
                        stored,
                    )
                })
            })
    }

    pub(super) fn normalise_retired_tree(&self, control: &mut Control) {
        if let Some((_, manifest, _)) =
            self.find(control.action.plugin.as_str(), control.action.uuid.as_str())
            && let Some(schema) = manifest
                .extension
                .as_ref()
                .and_then(|extension| extension.schema().ok())
        {
            schema.normalise_retired(
                provider_controller(control.controller),
                &mut control.settings,
            );
        }
        add_missing_states(self, control);
        for child in &mut control.children {
            self.normalise_retired_tree(child);
        }
        for gesture in [
            control.gestures.double_press.as_mut(),
            control.gestures.hold.as_mut(),
        ]
        .into_iter()
        .flatten()
        {
            if let myxstream_deck_model::codec::deck_state::GestureKind::Action { control } =
                &mut gesture.kind
            {
                self.normalise_retired_tree(control);
            }
        }
        if let Some(bank) = control.dial_bank.as_mut() {
            for member in &mut bank.members {
                self.normalise_retired_tree(member);
            }
        }
    }
}

/// Keeps a written control's stored states in step with its action's
/// effective state list:
///
/// - a state whose image is still the default of the list its previous
///   settings chose (for a new control, the manifest's `States[]`) takes
///   the default of the same state in the new list, so a look the user
///   never set follows the action;
/// - when the new list is longer, the missing states are added: each takes
///   its default image and Position from the new list and the title, Show
///   toggles, Position, font, size and style of state 0, with the colours,
///   icon scale and readout text at their defaults;
/// - a shorter list never deletes a stored state: the surplus is kept, and
///   the presented index stays within the effective list.
///
/// `previous` is the stored control's settings when the write replaces a
/// control of the same action. An unknown action is left unchanged.
pub(crate) fn conform_states(
    actions: &dyn ActionContract,
    control: &mut Control,
    previous: Option<&myxstream_actions::Settings>,
) {
    let (plugin, action) = (control.action.plugin.as_str(), control.action.uuid.as_str());
    let controller = provider_controller(control.controller);
    let Some(defaults) = actions.default_states(plugin, action, controller, &control.settings)
    else {
        return;
    };
    let old = previous.map_or_else(
        || actions.base_state_images(plugin, action),
        |settings| {
            actions
                .default_states(plugin, action, controller, settings)
                .unwrap_or_default()
                .iter()
                .map(|state| glyph_id(state.image.as_str()).to_owned())
                .collect()
        },
    );
    for ((state, old), new) in control.states.iter_mut().zip(&old).zip(&defaults) {
        if glyph_id(state.image.as_str()) == old && state.image != new.image {
            state.image = follow_default(state.image.as_str(), new.image.as_str())
                // clone: each stored state owns its image reference.
                .unwrap_or_else(|| new.image.clone());
        }
    }
    add_states(control, &defaults);
}

/// On load and normalisation, extends a stored control to its provider's
/// effective state count without changing any existing state.
fn add_missing_states(actions: &dyn ActionContract, control: &mut Control) {
    let controller = provider_controller(control.controller);
    let Some(defaults) = actions.default_states(
        control.action.plugin.as_str(),
        control.action.uuid.as_str(),
        controller,
        &control.settings,
    ) else {
        return;
    };
    add_states(control, &defaults);
}

fn add_states(control: &mut Control, defaults: &[State]) {
    let Some(template) = control.states.first().cloned() else {
        return;
    };
    for default in defaults.iter().skip(control.states.len()) {
        control.states.push(State {
            // clone: the added state owns copies of state 0's text fields.
            title: template.title.clone(),
            show_title: template.show_title,
            show_image: template.show_image,
            show_readout: template.show_readout,
            font_family: template.font_family,
            font_size: template.font_size,
            bold: template.bold,
            italic: template.italic,
            alignment: template.alignment,
            // clone: the added state owns its default image reference.
            image: default.image.clone(),
            ..State::default()
        });
    }
}

/// The glyph id of a `glyph:<id>:<role>[:<style>]` reference, `""` for any
/// other image.
/// The new default glyph for a state still showing the old default, keeping
/// a colour role the user gave the old glyph (`glyph:<id>:<role>`).
pub(super) fn follow_default(stored: &str, default: &str) -> Option<StateImage> {
    let role = stored
        .strip_prefix("glyph:")
        .and_then(|rest| rest.split_once(':'))
        .map(|(_, role)| role);
    match (role, default.strip_prefix("glyph:")) {
        (Some(role), Some(rest)) => {
            let id = rest.split(':').next().unwrap_or(rest);
            StateImage::new(format!("glyph:{id}:{role}"))
        }
        _ => None,
    }
}

fn glyph_id(reference: &str) -> &str {
    reference
        .strip_prefix("glyph:")
        .and_then(|rest| rest.split(':').next())
        .unwrap_or("")
}

pub(super) fn fixed(text: &'static str) -> Option<ValidatorText> {
    ValidatorText::new(text)
}
