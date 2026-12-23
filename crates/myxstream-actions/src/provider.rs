//! The transport-neutral action-provider contract.

use std::{
    collections::{HashMap, HashSet},
    pin::Pin,
    sync::Arc,
};

use async_trait::async_trait;
use futures_core::Stream;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    ActionId, ContextId, Controller, DeviceId, Error, ProviderId, Settings,
    events::{ContextBinding, InputEvent, ProviderCommand},
    manifest::{ActionManifest, Catalogue, Manifest},
    presentation::{KeyComposition, NativeFace},
};

/// A contained native face with optional provider-supplied readout and
/// already-local wall-clock fields. Nothing here is scheduled or persisted.
#[derive(Clone, Debug, PartialEq)]
pub struct ContainedFace {
    /// The same typed drawing used by the deployed face.
    pub face: NativeFace,
    /// Fixed local clock pose. The renderer applies no zone conversion.
    pub local_time: Option<myxstream_core::timestamp::Timestamp>,
    /// Fixed readout for faces that normally receive it separately.
    pub readout: Option<String>,
}

/// Provider-to-runtime command stream without a runtime-specific type.
pub type CommandStream = Pin<Box<dyn Stream<Item = ProviderCommand> + Send>>;

/// Whether an input event was handled by its provider context.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Consumed {
    No,
    Yes,
}

/// One provider-owned visual default for a newly authored control.
///
/// A manifest state's display name is metadata, not a key title.  Providers
/// therefore return the fields that really belong in the persisted state
/// rather than exposing their manifest representation to deckd. Provider
/// images use the same stored image references as authored artwork, so the
/// same defaults are usable during placement and live presentation.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthoringState {
    /// Optional provider-supplied image reference.
    pub image: Option<String>,
    /// Whether a runtime image can supersede this default.
    pub provider_image: bool,
    /// Provider default title, below user and runtime titles.
    pub title: Option<String>,
    /// Whether the title is visible.
    pub show_title: Option<bool>,
    /// Vertical alignment understood by the authored state.
    pub alignment: Option<String>,
    /// Title colour as a hex value.
    pub colour: Option<String>,
    /// User-facing font size in points.
    pub font_size: Option<u8>,
    /// Whether the title uses bold weight.
    pub bold: bool,
    /// Whether the title is italic.
    pub italic: bool,
}

/// Slot geometry supplied to a provider-owned starter-profile policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AuthoringGeometry {
    /// Key slots per page.
    pub keys: usize,
    /// Dial slots per page.
    pub dials: usize,
}

/// A provider-owned composition selection for an authoring preview.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AuthoringComposition {
    /// The member whose complete stored presentation is previewed.
    pub active_member: usize,
}

/// The occupied controls in a valid built-in audio starter profile.
///
/// Keeping this provider-neutral shape beside [`AuthoringGeometry`] lets
/// clients preview exactly the geometry that the provider will author.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AudioStarterPlan {
    /// Number of leading key slots the starter occupies.
    pub keys: usize,
    /// Number of leading dial slots the starter occupies.
    pub dials: usize,
}

impl AuthoringGeometry {
    /// Plan a starter with one key and/or dial per selected audio target.
    #[must_use]
    pub fn audio_starter_plan(self, targets: usize) -> Option<AudioStarterPlan> {
        let capacity = if self.keys > 0 && self.dials > 0 {
            self.keys.min(self.dials)
        } else {
            self.keys.max(self.dials)
        };
        (targets > 0 && targets <= 64 && targets <= capacity).then_some(AudioStarterPlan {
            keys: usize::from(self.keys > 0) * targets,
            dials: usize::from(self.dials > 0) * targets,
        })
    }
}

/// Provider-owned policy for a bounded Control Test.
///
/// The runtime deliberately knows only these effects.  Action identities,
/// manifest categories, display names and provider settings remain private
/// to the provider that described the action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ControlTestPolicy {
    /// Describe the action without changing external state.
    Simulated(String),
    /// The provider would change live audio after explicit confirmation.
    ConfirmAudio,
    /// The provider would change the desktop after explicit confirmation.
    ConfirmDesktop,
    /// No bounded test exists for this action.
    NotTestable,
    /// Imported providers are deliberately refused without starting them.
    ImportedAction,
}

/// A confirmed control test's observable result.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConfirmedTest {
    /// Human-readable confirmation.
    pub summary: String,
    /// Whether the operation changed audio or the desktop.
    pub changed_external_state: bool,
}

/// The bounded test's failure class, independent of action identity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ControlTestFailure {
    /// A physical control owns the target.
    TargetHeld,
    /// The requested target cannot be acted on.
    TargetUnavailable,
    /// The audio peer is disconnected.
    AudioDisconnected,
    /// The audio peer did not confirm the write.
    AudioUnconfirmed,
    /// The desktop capability could not complete the action.
    DesktopUnavailable,
}

/// Provider-neutral editing facts used by a bounded Control Test.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ControlTestContext {
    /// Validated top-level child controls.
    pub children: usize,
    /// Validated Dial Stack members.
    pub dial_members: usize,
    /// Page being edited.
    pub current_page: String,
    /// Ordered `(id, name)` page rows.
    pub pages: Vec<(String, String)>,
    /// One bounded host observation made only for this test request.
    pub sampled_status: Option<String>,
}

/// Provider-neutral identity source used by starter-profile policies.
pub trait AuthoringIds {
    /// Return one generated persisted identity.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] when the finite identity source is exhausted.
    fn next_id(&mut self) -> Result<String, Error>;
}

/// Lifetime a provider requests for a context's presented state.
///
/// deckd treats this as an opaque provider contract: it never interprets an
/// action id or the meaning of the state index.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum StateMemoryScope {
    /// State starts from the authored binding on every deployment.
    #[default]
    Deployment,
    /// deckd remembers the last state index presented for the control,
    /// within the action's declared states, and hands it back as the binding
    /// state on every deployment while the control exists in the active
    /// profile. It is back at 0 after a device disconnection, an active
    /// profile change, the control's deletion or a deckd restart.
    ActiveProfile,
}

/// Lifetime requested for provider-owned context memory.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ContextMemoryScope {
    /// Every disappearance fences all context memory.
    #[default]
    Deployment,
    /// Background work may remain while the exact stored binding remains in
    /// its profile, page and slot. The runtime sends `WillHide` while the
    /// binding is merely not shown and synchronises the stored binding set.
    StoredBinding,
}

/// A native or imported action provider.
#[async_trait]
pub trait ActionProvider: Send + Sync {
    /// Stable transport/provider identity (`builtin`, `sdk`, or a future provider).
    fn id(&self) -> &ProviderId;

    /// Provider manifests as immutable shared data.
    fn describe(&self) -> Arc<Catalogue>;

    /// The persisted identity under which one described action is authored.
    ///
    /// SDK manifests normally own a package UUID. Built-in category
    /// manifests intentionally do not, so their provider supplies its one
    /// package identity here. Consumers must use this contract key rather
    /// than interpreting optional package metadata themselves.
    fn authoring_action_id(
        &self,
        manifest: &Manifest,
        action: &ActionManifest,
    ) -> Option<ActionId> {
        manifest.uuid.as_ref().map(|plugin| ActionId {
            plugin: plugin.clone(), // clone: the authored identity outlives the borrowed manifest.
            action: action.uuid.clone(), // clone: the authored identity outlives the borrowed manifest.
        })
    }

    /// Declares whether this action's presented state survives page
    /// deployment while its control remains in the active profile.
    fn state_memory_scope(&self, _action: &ActionId) -> StateMemoryScope {
        StateMemoryScope::Deployment
    }

    /// Whether a remembered active-profile state resets when this action's
    /// own deployed binding changes. The memory scope itself is unchanged.
    fn reset_state_memory_on_binding_change(&self, _action: &ActionId) -> bool {
        false
    }

    /// Declares whether this exact deployed binding may keep provider-owned
    /// background memory while it is not shown.
    fn context_memory_scope(&self, _binding: &ContextBinding) -> ContextMemoryScope {
        ContextMemoryScope::Deployment
    }

    /// Whether the runtime must send this provider stored-context catalogue
    /// updates, including an empty update after the last retained binding is
    /// deleted.
    fn has_context_memory(&self) -> bool {
        false
    }

    /// Provider-owned fixed sentence for an authoring validation failure.
    ///
    /// The wire requires a bounded static sentence. Each provider therefore
    /// owns the mapping from its internal error to the text deckd carries;
    /// deckd must not apply another provider's error table.
    fn authoring_validation_text(&self, error: &Error) -> &'static str;

    /// Identifies the current session that owns deployments of this action.
    /// A change requires a new appearance even when the binding is unchanged.
    fn deployment_generation(&self, _action: &ActionId) -> Option<u64> {
        None
    }

    /// Names a deployed context. Providers partitioning one actor across
    /// devices can include the device even when stored control IDs repeat.
    fn deployment_context(&self, _device: &str, control: &str) -> ContextId {
        ContextId::new(control)
    }

    /// Delivers one lifecycle, input, settings, device, or context event.
    async fn deliver(&self, context: &ContextId, event: InputEvent) -> Result<Consumed, Error>;

    /// Opens the provider-to-runtime command stream.
    fn commands(&self) -> CommandStream;

    /// Fences the provider actor after a host snapshot publication and
    /// returns its current whole-slot presentations. The runtime uses this
    /// bounded hook before the first frame after a display wake. Providers
    /// without host-derived presentations need not override it.
    async fn presentation_fence(&self) -> Result<Vec<ProviderCommand>, Error> {
        Ok(Vec::new())
    }

    /// Validates provider-specific settings without changing unknown owned keys.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] when the action, controller, or settings are refused.
    fn validate(
        &self,
        action: &ActionId,
        controller: Controller,
        settings: &Settings,
    ) -> Result<Settings, Error>;

    /// Validates an already persisted control. Providers may retain a narrow
    /// compatibility allowance here while [`Self::validate`] remains strict
    /// for a newly authored or replaced control.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] when stored settings are not admissible.
    fn validate_stored(
        &self,
        action: &ActionId,
        controller: Controller,
        settings: &Settings,
    ) -> Result<Settings, Error> {
        self.validate(action, controller, settings)
    }

    /// Returns this provider's bounded Control Test policy.
    ///
    /// Callers ask this policy before validating the complete control tree so
    /// imported actions can fail closed without exposing provider validation.
    /// Native implementations still validate the root settings so this
    /// contract is safe to use independently. `context` contains
    /// provider-neutral editing facts after structural validation. The
    /// default is an imported-action refusal and deliberately does not invoke
    /// [`Self::validate`].
    ///
    /// # Errors
    ///
    /// Returns [`Error`] when the action/controller/settings are refused.
    fn control_test(
        &self,
        _action: &ActionId,
        _controller: Controller,
        _settings: &Settings,
        context: &ControlTestContext,
    ) -> Result<ControlTestPolicy, Error> {
        let _ = context;
        Ok(ControlTestPolicy::ImportedAction)
    }

    /// Execute an already confirmed bounded test.
    ///
    /// # Errors
    ///
    /// Returns a typed failure if the effect cannot be confirmed.
    async fn run_confirmed_control_test(
        &self,
        _action: &ActionId,
        _controller: Controller,
        _settings: &Settings,
        _direction: i32,
        _initial_state: u16,
    ) -> Result<ConfirmedTest, ControlTestFailure> {
        Err(ControlTestFailure::TargetUnavailable)
    }

    /// Provider-owned publication validation, including embedded references.
    ///
    /// The default accepts the already settings-validated opaque value.  A
    /// provider with cross-control references overrides this method.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] when provider-owned references or publication rules
    /// reject the control.
    fn validate_authoring_publication(
        &self,
        _data: &Value,
        _controller: Controller,
        _known_profiles: &HashSet<String>,
        _known_pages: &HashSet<String>,
    ) -> Result<(), Error> {
        Ok(())
    }

    /// Provider-owned references to profiles carried anywhere in `data`.
    fn authoring_profile_references(&self, _data: &Value) -> Vec<String> {
        Vec::new()
    }

    /// Whether provider-owned data refers to `profile_id`.
    fn authoring_references_profile(&self, _data: &Value, _profile_id: &str) -> bool {
        false
    }

    /// Rewrite provider-owned page references after a layout copy.
    fn remap_authoring_layout_references(
        &self,
        _data: &mut Value,
        _page_ids: &HashMap<String, String>,
    ) {
    }

    /// Rewrite provider-owned profile references after a copy or retarget.
    /// An empty target clears the reference.
    fn remap_authoring_profile_references(&self, _data: &mut Value, _source: &str, _target: &str) {}

    /// IDs of controls in the stored tree that target a specific profile.
    fn authoring_profile_reference_controls(&self, _data: &Value, _target: &str) -> Vec<String> {
        Vec::new()
    }

    /// Visual defaults for a newly authored action on `controller` with
    /// `settings`: one per state of the action's effective state list.
    fn authoring_default_states(
        &self,
        _action: &ActionId,
        _controller: Controller,
        _settings: &Settings,
    ) -> Option<Vec<AuthoringState>> {
        None
    }

    /// The native face this provider presents for a control from its stored
    /// settings alone, for previews of a control that is not live (a Neo
    /// Infobar on another page, an offline deck). `None`: the
    /// provider describes no such face, and deckd draws none (deckd
    /// never reads one action's settings). `device` is the preview's deck;
    /// `None` means no placement context and must not select another deck.
    fn authoring_native_face(
        &self,
        _action: &ActionId,
        _controller: Controller,
        _device: Option<&DeviceId>,
        _settings: &Settings,
    ) -> Option<NativeFace> {
        None
    }

    /// Whether a fully configured control's resting target needs the setup
    /// mark in an authoring preview. Use the provider's deployment context
    /// for the deck and stored control. This is a read-only observation.
    fn authoring_target_unavailable(
        &self,
        _context: &str,
        _action: &ActionId,
        _controller: Controller,
        _settings: &Settings,
    ) -> bool {
        false
    }

    /// Selects the member of a provider-owned stored composition that an
    /// authoring preview draws. `requested` is the member the request names
    /// (a container child inspector previews the member it edits); without
    /// one, the member the composition shows when it is deployed. The caller
    /// supplies only the member count; `None` leaves the top-level control
    /// as the preview source.
    fn authoring_composition_preview(
        &self,
        _action: &ActionId,
        _controller: Controller,
        _settings: &Settings,
        _members: usize,
        _requested: Option<usize>,
    ) -> Option<AuthoringComposition> {
        None
    }

    /// The key composition a stored dial previews: the one its live context
    /// would present on deployment, built from the binding the runtime would
    /// pass at appearance, with no runtime memory.
    fn authoring_key_composition_preview(
        &self,
        _binding: &ContextBinding,
        _target_unavailable: &dyn Fn(&str) -> bool,
    ) -> Option<KeyComposition> {
        None
    }

    /// The native face this provider presents for a control posed in its
    /// state `state` (an index into the action's effective state list), for
    /// the preview of that one state. The provider
    /// decides what a state means for its face, so a two-state face draws
    /// each state in its own pose rather than the live one. The default is
    /// [`Self::authoring_native_face`]: a face that does not depend on the
    /// state index. `device` has the same placement meaning as that hook.
    fn authoring_native_face_at(
        &self,
        action: &ActionId,
        controller: Controller,
        device: Option<&DeviceId>,
        settings: &Settings,
        _state: usize,
    ) -> Option<NativeFace> {
        self.authoring_native_face(action, controller, device, settings)
    }

    /// The state-free face of one action stored inside `container`, shared by
    /// the container tray and contained-action editor. The
    /// container provider owns this decision so the runtime does not
    /// interpret container or action identities. `state` selects stored
    /// appearance only. A configurable face may include a fixed provider
    /// pose. `pages` supplies authored page order for page references.
    fn authoring_contained_face(
        &self,
        _container: &ActionId,
        _action: &ActionId,
        _controller: Controller,
        _settings: &Settings,
        _state: usize,
        _pages: &[&str],
    ) -> Option<ContainedFace> {
        None
    }

    /// The native face a control would present with the `optionPreview`
    /// select `key` set to `value` and every other setting as stored, for
    /// the option previews of the editor's select
    /// (`deck.authoring.previewOptions`). `None`: no preview for this
    /// option. deckd composes the face into the controller's geometry and
    /// never reads the settings itself. `device` has the same
    /// placement meaning as [`Self::authoring_native_face`].
    fn authoring_option_face(
        &self,
        _action: &ActionId,
        _controller: Controller,
        _device: Option<&DeviceId>,
        _settings: &Settings,
        _key: &str,
        _value: &Value,
    ) -> Option<NativeFace> {
        None
    }

    /// The action, with its settings, that a page's empty slot of
    /// `controller` starts with: deckd places it in that slot on every page
    /// it creates, and once, by a one-off migration, in existing profiles (a Neo's Infobar starts with the
    /// built-in "Clock and pages" at its defaults). `None`:
    /// this provider places nothing and the slot starts empty. deckd never
    /// reads the action or its settings.
    fn authoring_default_control(&self, _controller: Controller) -> Option<(ActionId, Settings)> {
        None
    }

    /// Provider-owned host snapshot dependencies for one deployed control.
    ///
    /// Each returned token names a provider-neutral host fact. Deckd uses the
    /// tokens only to avoid refreshing and presenting unrelated controls; it
    /// never interprets provider action identities.
    fn runtime_snapshot_needs(&self, _action: &ActionId, _settings: &Settings) -> Vec<String> {
        Vec::new()
    }

    /// Build a provider-owned starter profile as its stored JSON value.
    /// `None` means this provider owns no starter design and must be skipped.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] when the provider has no such starter or refuses
    /// its inputs.
    fn authoring_starter_profile(
        &self,
        _name: &str,
        _targets: &Value,
        _step: u8,
        _geometry: AuthoringGeometry,
        _ids: &mut dyn AuthoringIds,
    ) -> Option<Result<Value, Error>> {
        None
    }
}
