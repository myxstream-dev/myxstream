//! Offline built-in provider data and stored control validation.

use myxstream_deck_model::authoring::ActionPolicy;

use super::{
    ActionError, ActionId, ActionManifest, ActionProvider, Arc, AuthoringState,
    BuiltinActionCatalogue, Catalogue, CommandStream, Consumed, Context, ContextId, Failure,
    FailureReason, HashSet, InputEvent, Manifest, OnceLock, Pin, Poll, ProviderActions,
    ProviderCommand, ProviderController, ProviderId, Settings, StoredSettingsPolicy, Stream,
    async_trait, mask_stored_settings,
};

pub(super) fn stored_actions() -> Result<&'static ProviderActions, Failure> {
    static ACTIONS: OnceLock<Option<ProviderActions>> = OnceLock::new();
    ACTIONS
        .get_or_init(|| {
            Some(ProviderActions::new(vec![Arc::new(
                StoredBuiltinProvider::new()?,
            )]))
        })
        .as_ref()
        .ok_or_else(|| Failure::reason(FailureReason::Bounds))
}

#[derive(Debug)]
struct StoredBuiltinProvider {
    id: ProviderId,
    authoring: BuiltinActionCatalogue,
}

impl StoredBuiltinProvider {
    /// `None` when the bundled built-in data cannot be parsed.
    fn new() -> Option<Self> {
        Some(Self {
            id: ProviderId::new(myxstream_actions_builtin::host::PROVIDER_ID),
            authoring: BuiltinActionCatalogue::new().ok()?,
        })
    }
}

#[async_trait]
impl ActionProvider for StoredBuiltinProvider {
    fn id(&self) -> &ProviderId {
        &self.id
    }

    fn describe(&self) -> Arc<Catalogue> {
        self.authoring.catalogue()
    }

    fn authoring_action_id(
        &self,
        _manifest: &Manifest,
        action: &ActionManifest,
    ) -> Option<ActionId> {
        Some(ActionId {
            plugin: myxstream_actions_builtin::manifests::plugin_uuid(),
            action: action.uuid.clone(), // clone: the provider contract returns an owned identity.
        })
    }

    fn authoring_validation_text(&self, _error: &ActionError) -> &'static str {
        "Built-in action settings are invalid."
    }

    async fn deliver(
        &self,
        _context: &ContextId,
        _event: InputEvent,
    ) -> Result<Consumed, ActionError> {
        Err(ActionError::Provider(String::from(
            "offline provider cannot deliver events",
        )))
    }

    fn commands(&self) -> CommandStream {
        Box::pin(EmptyCommands)
    }

    fn validate(
        &self,
        action: &ActionId,
        controller: ProviderController,
        settings: &Settings,
    ) -> Result<Settings, ActionError> {
        if action.plugin.as_str() != myxstream_actions_builtin::ids::PROVIDER {
            return Err(ActionError::Provider(String::from(
                "not a built-in action package",
            )));
        }
        self.authoring
            .validators()
            .validate_stored(&action.action, controller, settings, &syntactic_zone)
            .map_err(|error| match error {
                myxstream_actions_builtin::Error::Unconfigured(message) => {
                    ActionError::Unconfigured(message)
                }
                error => ActionError::Validation(error.to_string()),
            })
    }

    fn authoring_default_states(
        &self,
        action: &ActionId,
        controller: ProviderController,
        settings: &Settings,
    ) -> Option<Vec<AuthoringState>> {
        if action.plugin.as_str() != myxstream_actions_builtin::ids::PROVIDER {
            return None;
        }
        myxstream_actions_builtin::manifests::seeded_images(
            &self.authoring.catalogue(),
            &action.action,
            controller,
            settings,
        )
        .map(|images| {
            images
                .into_iter()
                .map(|image| AuthoringState {
                    image,
                    ..AuthoringState::default()
                })
                .collect()
        })
    }

    fn validate_authoring_publication(
        &self,
        data: &serde_json::Value,
        controller: ProviderController,
        known_profiles: &HashSet<String>,
        known_pages: &HashSet<String>,
    ) -> Result<(), ActionError> {
        let mut compatible = data.clone(); // clone: stored compatibility masks only the validation copy.
        mask_stored_settings(&mut compatible, StoredSettingsPolicy::StorePublication);
        self.authoring
            .bind(&syntactic_zone, known_profiles, known_pages)
            .validate_for_publication(&compatible, stored_controller(controller))
            .map_err(|error| ActionError::Validation(error.to_string()))
    }
}

struct EmptyCommands;

impl Stream for EmptyCommands {
    type Item = ProviderCommand;

    fn poll_next(self: Pin<&mut Self>, _context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Poll::Ready(None)
    }
}

const fn stored_controller(
    controller: ProviderController,
) -> myxstream_deck_model::containers::Controller {
    match controller {
        ProviderController::Keypad => myxstream_deck_model::containers::Controller::Keypad,
        ProviderController::Encoder => myxstream_deck_model::containers::Controller::Encoder,
        ProviderController::Neo => myxstream_deck_model::containers::Controller::Neo,
    }
}

/// The IANA name grammar accepted while persistent state loads. Availability
/// is host state and is checked only when an action is published or used.
pub(super) fn syntactic_zone(zone: &str) -> bool {
    !zone.is_empty()
        && zone.len() <= 255
        && !zone.starts_with('/')
        && zone.split('/').all(|component| {
            !component.is_empty()
                && component != "."
                && component != ".."
                && component.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'+' | b'.')
                })
        })
}
