//! Provider-neutral authoring validation seam.
//!
//! `provider` owns action normalisation and state conformance.
//! `provider_contract` owns the provider-backed action contract.
//! `authoring` owns container validation and starter-layout helpers.
//! `tests` owns action validation tests.

mod authoring;
mod provider;
mod provider_contract;

pub(crate) use authoring::nested_controls;
use authoring::{
    ProviderIds, provider_controller, starter_layout, stored_controller, validate_container_tree,
};
use provider::fixed;
#[cfg(test)]
use provider::follow_default;
pub(crate) use provider::{CatalogueReference, conform_states};

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard};

use myxstream_actions::Controller;
use myxstream_actions::manifest::{ActionManifest, Catalogue, Children, ChildrenKind, FaceRead};
use myxstream_actions::presentation::{DialPosition, KeyComposition, NativeFace};
use myxstream_actions::provider::{
    ActionProvider, AuthoringGeometry, AuthoringIds, ContainedFace, ControlTestContext,
    ControlTestPolicy,
};
use myxstream_deck_model::ContainerViolation;
use myxstream_deck_model::codec::deck_state::{
    Control, ControlSite, GestureKind, State, StateImage,
};
use myxstream_deck_model::codec::deck_state::{Geometry, Layout};
use myxstream_deck_model::containers::{
    ChildSlot, ContainerData, ContainerOwner, SwitchList, check_container_child,
    check_not_container_child,
};
use myxstream_deck_model::ids::IdAllocator;
use myxstream_ipc::codec::JsonPointer;
use myxstream_ipc::dto::deck::ValidatorText;
use myxstream_ipc::dto::deck::errors::ContainerRule;
use myxstream_ipc::dto::deck::profile::StarterTarget;

use crate::error::DeckError;

// Keep the action-settings error's `value` within the 255-byte zone-name
// bound of `stores::builtin_policy::syntactic_zone`.
const MAX_AVAILABILITY_VALUE_BYTES: usize = 255;

#[derive(Debug)]
pub(crate) struct ValidationFailure {
    pub(crate) text: ValidatorText,
    pub(crate) value: Option<String>,
}

/// The member and parent-owned position marker a provider selected for a
/// generic composition preview.
pub(crate) struct CompositionPreview<'a> {
    pub(crate) member: &'a Control,
    pub(crate) position: DialPosition,
}

pub(crate) type ConfirmedTestFuture<'a> = std::pin::Pin<
    Box<
        dyn std::future::Future<
                Output = Result<myxstream_actions::provider::ConfirmedTest, DeckError>,
            > + Send
            + 'a,
    >,
>;

/// The subset of the action-provider contract the catalogue actor needs.
pub(crate) trait ActionContract: Send + Sync + fmt::Debug {
    /// Canonicalise provider-owned settings and state shape throughout one control tree.
    fn normalise_retired(&self, _control: &mut Control) {}

    /// Publication/load validation for a complete top-level control tree.
    fn accepts(&self, site: &ControlSite<'_>, control: &Control) -> bool;

    /// The fixed action-settings validation text for a refused authored control.
    fn validation_error(&self, control: &Control) -> Option<ValidatorText>;

    /// Whether this control tree contains a provider-owned action that is
    /// valid for placement but lacks one of its required settings.
    fn needs_setup(&self, _control: &Control) -> bool {
        false
    }

    /// The provider's read-only observation of one configured control on a deck.
    fn authoring_target_unavailable(&self, _device: &str, _control: &Control) -> bool {
        false
    }

    /// Provider-owned bounded-test policy after complete tree validation.
    fn control_test(
        &self,
        _control: &Control,
        _context: &ControlTestContext,
    ) -> Result<ControlTestPolicy, DeckError> {
        Err(DeckError::NoBoundedTest)
    }

    fn run_confirmed_control_test<'a>(
        &self,
        _control: &'a Control,
        _direction: i32,
    ) -> ConfirmedTestFuture<'a> {
        Box::pin(async { Err(DeckError::TargetUnavailable) })
    }

    /// Provider-owned host facts needed only for one Control Test.
    fn control_test_snapshot_needs(&self, _control: &Control) -> Vec<String> {
        Vec::new()
    }

    /// Complete publication validation after the draft has its final
    /// profile/page reference catalogs.
    fn publication_error(
        &self,
        control: &Control,
        _profiles: &HashSet<String>,
        _pages: &HashSet<String>,
    ) -> Option<ValidationFailure> {
        self.validation_error(control)
            .map(|text| ValidationFailure { text, value: None })
    }

    /// The key and value of a device picker which the catalogue cannot resolve.
    fn unknown_device_reference(
        &self,
        _control: &Control,
        _known: &dyn Fn(&str, bool) -> bool,
    ) -> Option<(String, String)> {
        None
    }

    /// Provider-owned profile references carried by this control tree.
    fn profile_references(&self, _control: &Control) -> Vec<myxstream_core::values::Id> {
        Vec::new()
    }

    /// Manifest-derived container placement checks performed by
    /// `control.set`, before an invalid control can enter a draft.
    fn validate_authored_structure(
        &self,
        control: &Control,
        path: JsonPointer,
    ) -> Result<(), DeckError> {
        validate_container_tree(control, &path, true, &|_| None)
    }

    /// Validate a replacement while retaining unavailable nodes already in
    /// the slot. Providers that can distinguish unavailable actions may
    /// preserve those nodes; the default remains strict.
    fn validate_replacement(
        &self,
        _existing: Option<&Control>,
        control: &mut Control,
        path: JsonPointer,
    ) -> Result<(), DeckError> {
        self.validate_authored_structure(control, path)
    }

    /// Manifest state defaults for a newly authored control with
    /// `settings`, one per state of its action's effective state list.
    /// `None` means the action is unknown and
    /// publication must later refuse it.
    fn default_states(
        &self,
        plugin: &str,
        action: &str,
        controller: Controller,
        settings: &myxstream_actions::Settings,
    ) -> Option<Vec<State>>;

    /// Provider-owned page references in a copied control tree.
    fn remap_layout_references(
        &self,
        _control: &mut Control,
        _page_ids: &std::collections::BTreeMap<
            myxstream_core::values::Id,
            myxstream_core::values::Id,
        >,
    ) {
    }

    /// Provider-owned profile references in a copied/deleted control tree.
    fn remap_profile_reference(
        &self,
        _control: &mut Control,
        _source: &myxstream_core::values::Id,
        _target: Option<&myxstream_core::values::Id>,
    ) {
    }

    fn profile_reference_controls(
        &self,
        control: &Control,
        target: &myxstream_core::values::Id,
    ) -> Vec<myxstream_core::values::Id> {
        self.references_profile(control, target)
            .then(|| control.id.clone()) // clone: the preview owns the referenced control identity.
            .into_iter()
            .collect()
    }

    fn references_profile(
        &self,
        _control: &Control,
        _profile: &myxstream_core::values::Id,
    ) -> bool {
        false
    }

    /// Provider policy owns the audio-starter design and action identities.
    fn audio_starter(
        &self,
        _name: &str,
        _targets: &[StarterTarget],
        _step: u8,
        _geometry: Geometry,
        _ids: &mut IdAllocator,
    ) -> Result<Layout, DeckError> {
        Err(DeckError::UnsupportedControls)
    }

    /// Whether the provider permits this action in a native profile export.
    fn native_profile_export_supported(&self, _plugin: &str, _action: &str) -> bool {
        false
    }

    /// The control a page's empty slot of `controller` starts with: the
    /// action and settings of the first provider that
    /// places one (`ActionProvider::authoring_default_control`), with its
    /// default states, under a newly allocated id. `None`: the slot starts
    /// empty. deckd never reads the action or its settings.
    fn default_control(
        &self,
        _controller: Controller,
        _ids: &mut IdAllocator,
    ) -> Result<Option<Control>, DeckError> {
        Ok(None)
    }

    /// The native face the control's provider describes from its stored
    /// settings, for a preview of a control that is not live.
    /// deckd never reads an action's settings itself.
    fn native_face(
        &self,
        _control: &Control,
        _device: Option<&myxstream_actions::DeviceId>,
    ) -> Option<NativeFace> {
        None
    }

    /// The member of a provider-owned composition a preview draws:
    /// `requested` when the request names one, else the provider's
    /// deployment choice.
    fn composition_preview<'a>(
        &self,
        _control: &'a Control,
        _requested: Option<usize>,
    ) -> Option<CompositionPreview<'a>> {
        None
    }

    /// The provider-owned key composition stored dial `control` previews at
    /// dial `index` on `device`: what its deployed context would present.
    /// `installed` says whether a plugin child is installed and
    /// eligible for a container whose children use that controller.
    fn key_composition_preview(
        &self,
        _control: &Control,
        _device: &myxstream_actions::DeviceId,
        _index: u8,
        _installed: &dyn Fn(&Control, Controller) -> bool,
        _target_unavailable: &dyn Fn(&str) -> bool,
    ) -> Option<KeyComposition> {
        None
    }

    /// The native face the control's provider describes posed in its state
    /// `state`, for the preview of that one state. The provider decides what the state means for its face; deckd
    /// only passes the index. The default is [`Self::native_face`].
    fn native_face_at(
        &self,
        control: &Control,
        device: Option<&myxstream_actions::DeviceId>,
        _state: usize,
    ) -> Option<NativeFace> {
        self.native_face(control, device)
    }

    /// Ask the parent container's provider for one contained action's face.
    fn contained_face(
        &self,
        _container: &Control,
        _action: &Control,
        _pages: &[&str],
    ) -> Option<ContainedFace> {
        None
    }

    /// Whether this control's provider manifest declares contained actions.
    fn is_container(&self, _control: &Control) -> bool {
        false
    }

    /// The L1 appearance fields read by the control's effective native face.
    /// `None` means the action declares no face contract and retains the
    /// ordinary full-state appearance.
    fn face_reads(&self, _control: &Control) -> Option<Vec<FaceRead>> {
        None
    }

    /// The image reference the control's state `state` is seeded with, the
    /// default its provider declares for that state of its action's
    /// effective state list, for a preview's
    /// [`NativePresentation`] as the provider sends it live
    /// (`default_image`). A stored image equal to it as a whole string is
    /// the state's default. deckd reads only the
    /// provider's declaration, never the settings' meaning.
    ///
    /// [`NativePresentation`]: myxstream_actions::presentation::NativePresentation
    fn default_image(&self, _control: &Control, _state: usize) -> Option<String> {
        None
    }

    /// The image ids of the action's manifest `States[]`, the list a client
    /// that knows no `x-myxstream.states` alternative seeds from.
    fn base_state_images(&self, _plugin: &str, _action: &str) -> Vec<String> {
        Vec::new()
    }

    /// The option previews of the control's `optionPreview` select `key`: per declared option, in option order, the face its
    /// provider describes with that option chosen. `None` when the
    /// control's action declares no such select for its controller.
    fn option_faces(
        &self,
        _control: &Control,
        _device: Option<&myxstream_actions::DeviceId>,
        _key: &str,
    ) -> Option<Vec<Option<NativeFace>>> {
        None
    }
}

/// Registry over the actual providers. The engine knows no action
/// UUID; discovery, controller support, defaults and settings validation all
/// come from provider manifests and `ActionProvider::validate`.
pub(crate) struct ProviderActions {
    providers: Vec<Arc<dyn ActionProvider>>,
    actions: HashMap<(String, String), provider::IndexedAction>,
}

/// A provider registry whose action index can be rebuilt after the SDK
/// catalogue changes. The engine retains this stable contract object while
/// enable, disable and version-switch operations replace the indexed view.
pub(crate) struct ProviderRegistry {
    providers: Vec<Arc<dyn ActionProvider>>,
    // This is a synchronous immutable catalogue snapshot, not an actor-owned
    // workflow: validation cannot await a channel reply. Refresh replaces
    // the complete index while holding this short lock.
    current: RwLock<ProviderActions>,
}

impl fmt::Debug for ProviderRegistry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProviderRegistry")
            .field("providers", &self.providers.len())
            .finish_non_exhaustive()
    }
}

impl ProviderRegistry {
    #[must_use]
    pub(crate) fn new(providers: Vec<Arc<dyn ActionProvider>>) -> Self {
        let current = ProviderActions::new(providers.clone()); // clone: the stable registry and its current index share provider actors.
        Self {
            providers,
            current: RwLock::new(current),
        }
    }

    /// Re-index every provider's latest immutable catalogue.
    pub(crate) fn refresh(&self) {
        let next = ProviderActions::new(self.providers.clone()); // clone: rebuilding shares the same provider actors.
        *self.current.write().unwrap_or_else(PoisonError::into_inner) = next;
    }

    fn read(&self) -> RwLockReadGuard<'_, ProviderActions> {
        self.current.read().unwrap_or_else(PoisonError::into_inner)
    }
}

impl ActionContract for ProviderRegistry {
    fn normalise_retired(&self, control: &mut Control) {
        self.read().normalise_retired(control);
    }

    fn accepts(&self, site: &ControlSite<'_>, control: &Control) -> bool {
        self.read().accepts(site, control)
    }

    fn validation_error(&self, control: &Control) -> Option<ValidatorText> {
        self.read().validation_error(control)
    }

    fn needs_setup(&self, control: &Control) -> bool {
        self.read().needs_setup(control)
    }

    fn authoring_target_unavailable(&self, device: &str, control: &Control) -> bool {
        self.read().authoring_target_unavailable(device, control)
    }

    fn control_test(
        &self,
        control: &Control,
        context: &ControlTestContext,
    ) -> Result<ControlTestPolicy, DeckError> {
        self.read().control_test(control, context)
    }

    fn control_test_snapshot_needs(&self, control: &Control) -> Vec<String> {
        self.read().control_test_snapshot_needs(control)
    }

    fn run_confirmed_control_test<'a>(
        &self,
        control: &'a Control,
        direction: i32,
    ) -> ConfirmedTestFuture<'a> {
        self.read().run_confirmed_control_test(control, direction)
    }

    fn publication_error(
        &self,
        control: &Control,
        profiles: &HashSet<String>,
        pages: &HashSet<String>,
    ) -> Option<ValidationFailure> {
        self.read().publication_error(control, profiles, pages)
    }

    fn unknown_device_reference(
        &self,
        control: &Control,
        known: &dyn Fn(&str, bool) -> bool,
    ) -> Option<(String, String)> {
        self.read().unknown_device_reference(control, known)
    }

    fn profile_references(&self, control: &Control) -> Vec<myxstream_core::values::Id> {
        self.read().profile_references(control)
    }

    fn validate_authored_structure(
        &self,
        control: &Control,
        path: JsonPointer,
    ) -> Result<(), DeckError> {
        self.read().validate_authored_structure(control, path)
    }

    fn validate_replacement(
        &self,
        existing: Option<&Control>,
        control: &mut Control,
        path: JsonPointer,
    ) -> Result<(), DeckError> {
        self.read().validate_replacement(existing, control, path)
    }

    fn default_states(
        &self,
        plugin: &str,
        action: &str,
        controller: Controller,
        settings: &myxstream_actions::Settings,
    ) -> Option<Vec<State>> {
        self.read()
            .default_states(plugin, action, controller, settings)
    }

    fn remap_layout_references(
        &self,
        control: &mut Control,
        page_ids: &BTreeMap<myxstream_core::values::Id, myxstream_core::values::Id>,
    ) {
        self.read().remap_layout_references(control, page_ids);
    }

    fn remap_profile_reference(
        &self,
        control: &mut Control,
        source: &myxstream_core::values::Id,
        target: Option<&myxstream_core::values::Id>,
    ) {
        self.read().remap_profile_reference(control, source, target);
    }

    fn profile_reference_controls(
        &self,
        control: &Control,
        target: &myxstream_core::values::Id,
    ) -> Vec<myxstream_core::values::Id> {
        self.read().profile_reference_controls(control, target)
    }

    fn references_profile(&self, control: &Control, profile: &myxstream_core::values::Id) -> bool {
        self.read().references_profile(control, profile)
    }

    fn audio_starter(
        &self,
        name: &str,
        targets: &[StarterTarget],
        step: u8,
        geometry: Geometry,
        ids: &mut IdAllocator,
    ) -> Result<Layout, DeckError> {
        self.read()
            .audio_starter(name, targets, step, geometry, ids)
    }

    fn native_profile_export_supported(&self, plugin: &str, action: &str) -> bool {
        self.read().native_profile_export_supported(plugin, action)
    }

    fn default_control(
        &self,
        controller: Controller,
        ids: &mut IdAllocator,
    ) -> Result<Option<Control>, DeckError> {
        self.read().default_control(controller, ids)
    }

    fn native_face(
        &self,
        control: &Control,
        device: Option<&myxstream_actions::DeviceId>,
    ) -> Option<NativeFace> {
        self.read().native_face(control, device)
    }

    fn composition_preview<'a>(
        &self,
        control: &'a Control,
        requested: Option<usize>,
    ) -> Option<CompositionPreview<'a>> {
        self.read().composition_preview(control, requested)
    }

    fn key_composition_preview(
        &self,
        control: &Control,
        device: &myxstream_actions::DeviceId,
        index: u8,
        installed: &dyn Fn(&Control, Controller) -> bool,
        target_unavailable: &dyn Fn(&str) -> bool,
    ) -> Option<KeyComposition> {
        self.read()
            .key_composition_preview(control, device, index, installed, target_unavailable)
    }

    fn native_face_at(
        &self,
        control: &Control,
        device: Option<&myxstream_actions::DeviceId>,
        state: usize,
    ) -> Option<NativeFace> {
        self.read().native_face_at(control, device, state)
    }

    fn contained_face(
        &self,
        container: &Control,
        action: &Control,
        pages: &[&str],
    ) -> Option<ContainedFace> {
        self.read().contained_face(container, action, pages)
    }

    fn is_container(&self, control: &Control) -> bool {
        self.read().is_container(control)
    }

    fn face_reads(&self, control: &Control) -> Option<Vec<FaceRead>> {
        self.read().face_reads(control)
    }

    fn option_faces(
        &self,
        control: &Control,
        device: Option<&myxstream_actions::DeviceId>,
        key: &str,
    ) -> Option<Vec<Option<NativeFace>>> {
        self.read().option_faces(control, device, key)
    }

    fn default_image(&self, control: &Control, state: usize) -> Option<String> {
        self.read().default_image(control, state)
    }

    fn base_state_images(&self, plugin: &str, action: &str) -> Vec<String> {
        self.read().base_state_images(plugin, action)
    }
}

impl fmt::Debug for ProviderActions {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProviderActions")
            .field("providers", &self.providers.len())
            .field("actions", &self.actions.len())
            .finish()
    }
}

fn provider_validation_failure(
    provider: &dyn ActionProvider,
    error: &myxstream_actions::Error,
) -> Option<ValidationFailure> {
    Some(ValidationFailure {
        text: ValidatorText::new(provider.authoring_validation_text(error))?,
        value: match error {
            myxstream_actions::Error::Availability(value) => bounded_availability_value(value),
            _ => None,
        },
    })
}

fn bounded_availability_value(value: &str) -> Option<String> {
    (value.len() <= MAX_AVAILABILITY_VALUE_BYTES).then(|| value.to_owned())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod impl_tests;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(crate) use fixture_tests::PermissiveActions;
