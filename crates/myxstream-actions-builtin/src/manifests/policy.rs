//! Built-in policy for provider-neutral deck authoring operations.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use myxstream_actions::{
    ActionUuid, Controller as ActionController, Settings,
    manifest::{
        Catalogue, Children, ChildrenKind, ChildrenRule, ContainerAcceptance,
        TERMINAL_LAST_OPERATION_KEY, terminal_last_action,
    },
    provider::AuthoringGeometry,
};
use myxstream_deck_model::{
    Error as DeckError,
    authoring::{ActionPolicy, Geometry, IdGenerator},
    containers::{
        Child, ChildCapabilities, ChildSlot, ContainerData, ContainerOwner, Controller,
        SequenceOptions, SwitchList, check_container_child, check_not_container_child,
        validate_action_trigger, validate_action_wheel, validate_dial_stack, validate_key_logic,
        validate_random, validate_sequence, validate_switch,
    },
};
use serde_json::{Map, Value, json};

use crate::{
    Error,
    manifests::{self, ActionKind},
    validators::{TimeZoneCatalog, Validators},
};

const PROVIDER: &str = "app.myxstream";
/// Gesture action controls follow this container's child acceptance rules
/// (a gesture row is stored as a Key Logic child).
const KEY_LOGIC: &str = "app.myxstream.workflow.key-logic";
// Errors this policy returns: `DeckError::Invalid` is a built-in provider
// rule; `DeckError::Container` is a manifest-derived `container` rule.
const INVALID_ACTION: DeckError = DeckError::Invalid("invalid built-in action");
const INVALID_CONTAINER: DeckError = DeckError::Invalid("invalid built-in container");

/// One parsed container child and its Switch list.
type ParsedChild<'b> = (Child<&'b Value>, Option<SwitchList>);

/// The parsed built-in action catalogue and validators, shareable by every
/// profile site in one catalogue check.
#[derive(Clone, Debug)]
pub struct BuiltinActionCatalogue(Arc<Validators>);

thread_local! {
    static BUILD_OBSERVER: RefCell<Option<Arc<AtomicUsize>>> = const { RefCell::new(None) };
}

struct BuildObserverGuard(Option<Arc<AtomicUsize>>);

impl Drop for BuildObserverGuard {
    fn drop(&mut self) {
        BUILD_OBSERVER.with(|observer| {
            observer.replace(self.0.take());
        });
    }
}

/// Runs `operation` while counting every catalogue construction on this
/// thread. This is test instrumentation for the load-work bound; clones of
/// an already-built catalogue do not increment it.
#[doc(hidden)]
pub fn observe_catalogue_builds<T>(counter: Arc<AtomicUsize>, operation: impl FnOnce() -> T) -> T {
    let previous = BUILD_OBSERVER.with(|observer| observer.replace(Some(counter)));
    let _guard = BuildObserverGuard(previous);
    operation()
}

impl BuiltinActionCatalogue {
    /// Parses the embedded manifests and constructs the validator registry.
    ///
    /// # Errors
    ///
    /// Returns an error when the embedded built-in catalogue is invalid.
    pub fn new() -> Result<Self, Error> {
        BUILD_OBSERVER.with(|observer| {
            let counter = observer.borrow().clone(); // clone: the counter outlives the thread-local RefCell borrow.
            if let Some(counter) = counter {
                counter.fetch_add(1, Ordering::Relaxed);
            }
        });
        Ok(Self(Arc::new(Validators::new()?)))
    }

    /// The shared manifest catalogue with authoring forms.
    #[must_use]
    pub fn catalogue(&self) -> Arc<Catalogue> {
        Arc::clone(&self.0.authored_forms) // clone: consumers share the immutable authoring catalogue.
    }

    /// The validators for both stored and authored settings.
    #[must_use]
    pub fn validators(&self) -> &Validators {
        &self.0
    }

    #[cfg(feature = "host")]
    pub(crate) fn share_validators(&self) -> Arc<Validators> {
        Arc::clone(&self.0) // clone: the runtime and authoring policy share the immutable validators.
    }

    /// Binds the shared catalogue to one profile site's references.
    #[must_use]
    pub fn bind<'a>(
        &self,
        zones: &'a dyn TimeZoneCatalog,
        known_profiles: &'a HashSet<String>,
        known_pages: &'a HashSet<String>,
    ) -> BuiltinActionPolicy<'a> {
        BuiltinActionPolicy {
            // clone: policies share one immutable parsed catalogue.
            catalogue: self.clone(),
            zones,
            known_profiles,
            known_pages,
        }
    }
}

pub struct BuiltinActionPolicy<'a> {
    catalogue: BuiltinActionCatalogue,
    zones: &'a dyn TimeZoneCatalog,
    known_profiles: &'a HashSet<String>,
    known_pages: &'a HashSet<String>,
}

impl std::fmt::Debug for BuiltinActionPolicy<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BuiltinActionPolicy")
            .field("catalogue", &self.catalogue)
            .field("known_profiles", &self.known_profiles)
            .field("known_pages", &self.known_pages)
            .finish_non_exhaustive()
    }
}

impl<'a> BuiltinActionPolicy<'a> {
    /// Load the catalogue and bind publication-time reference catalogs.
    ///
    /// `known_profiles` and `known_pages` describe the current device/profile.
    /// Remote-device profile references are shape-checked but are not looked up.
    ///
    /// # Errors
    ///
    /// Returns an error when the embedded built-in catalogue is invalid.
    pub fn new(
        zones: &'a dyn TimeZoneCatalog,
        known_profiles: &'a HashSet<String>,
        known_pages: &'a HashSet<String>,
    ) -> Result<Self, Error> {
        Ok(BuiltinActionCatalogue::new()?.bind(zones, known_profiles, known_pages))
    }

    fn validate_builtin(
        &self,
        data: &Value,
        controller: Controller,
    ) -> Result<Settings, DeckError> {
        let object = data.as_object().ok_or(INVALID_ACTION)?;
        let action = object
            .get("action")
            .and_then(Value::as_object)
            .ok_or(INVALID_ACTION)?;
        let action_id = action
            .get("uuid")
            .and_then(Value::as_str)
            .ok_or(INVALID_ACTION)?;
        let action_id = ActionUuid::new(action_id);
        let settings = object
            .get("settings")
            .and_then(Value::as_object)
            .ok_or(INVALID_ACTION)?;
        refuse_reserved_keys(settings)?;
        let (canonical, configured) = match self.catalogue.0.validate_compatible(
            &action_id,
            action_controller(controller),
            settings,
            self.zones,
        ) {
            Ok(canonical) => (canonical, true),
            Err(Error::Unconfigured(_)) => {
                // An unconfigured action may be placed with its placeholder
                // absent or empty. Handler-backed actions
                // without a manifest field follow the same rule.
                // clone: the canonical form is owned; the control stays borrowed.
                (settings.clone(), false)
            }
            Err(_) => return Err(INVALID_ACTION),
        };
        if configured {
            self.validate_reference(&action_id, &canonical)?;
        }
        self.validate_children(&action_id, object, controller, &canonical)?;
        Ok(canonical)
    }

    fn validate_reference(
        &self,
        action: &ActionUuid,
        settings: &Settings,
    ) -> Result<(), DeckError> {
        match manifests::classify(action) {
            Some(ActionKind::Profile)
                if settings.get("device").and_then(Value::as_str) == Some("current") =>
            {
                let profile = settings
                    .get("profileId")
                    .and_then(Value::as_str)
                    .ok_or(INVALID_ACTION)?;
                if profile != "next" && !self.known_profiles.contains(profile) {
                    return Err(INVALID_ACTION);
                }
            }
            Some(ActionKind::PageGoto) => {
                let page = settings
                    .get("page")
                    .and_then(Value::as_str)
                    .ok_or(INVALID_ACTION)?;
                if !self.known_pages.contains(page) {
                    return Err(INVALID_ACTION);
                }
            }
            Some(ActionKind::Navigate)
                if settings.get("destination").and_then(Value::as_str) == Some("page") =>
            {
                let page = settings
                    .get("pageId")
                    .and_then(Value::as_str)
                    .ok_or(INVALID_ACTION)?;
                if !self.known_pages.contains(page) {
                    return Err(INVALID_ACTION);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn validate_children(
        &self,
        parent: &ActionUuid,
        object: &Map<String, Value>,
        controller: Controller,
        parent_settings: &Settings,
    ) -> Result<(), DeckError> {
        let kind = manifests::classify(parent).ok_or(INVALID_ACTION)?;
        let children = object.get("children");
        let bank = object.get("dial_bank");
        let Some(declaration) = manifests::find_action(&self.catalogue.0.authored_forms, parent)
            .and_then(|descriptor| descriptor.extension.as_ref())
            .and_then(|extension| extension.children.as_ref())
        else {
            return if is_empty_children(children) && bank.is_none_or(Value::is_null) {
                Ok(())
            } else {
                Err(INVALID_CONTAINER)
            };
        };
        let parent_controller = if matches!(
            kind,
            ActionKind::DialBank | ActionKind::DialSelector | ActionKind::DialTrigger
        ) {
            Controller::Encoder
        } else {
            Controller::Keypad
        };
        if controller != parent_controller {
            return Err(INVALID_CONTAINER);
        }
        // A `kind: "bank"` declaration bounds `dial_bank.members`, which are
        // not container children; every other declaration bounds `children`.
        let (rows, owner) = if declaration.kind == ChildrenKind::Bank {
            if !is_empty_children(children) {
                return Err(INVALID_CONTAINER);
            }
            let bank = bank.and_then(Value::as_object).ok_or(INVALID_CONTAINER)?;
            let members = bank
                .get("members")
                .and_then(Value::as_array)
                .ok_or(INVALID_CONTAINER)?;
            // `selected` is absent (0) or an index into `members`; the
            // canonical empty bank has selected 0.
            if let Some(selected) = bank.get("selected") {
                let index = selected
                    .as_u64()
                    .and_then(|index| usize::try_from(index).ok())
                    .ok_or(INVALID_CONTAINER)?;
                if (members.is_empty() && index != 0)
                    || (!members.is_empty() && index >= members.len())
                {
                    return Err(INVALID_CONTAINER);
                }
            }
            (members, None)
        } else {
            if !bank.is_none_or(Value::is_null) {
                return Err(INVALID_CONTAINER);
            }
            let rows = children
                .and_then(Value::as_array)
                .ok_or(INVALID_CONTAINER)?;
            (rows, Some(container_owner(declaration)?))
        };
        let child_controller = deck_controller(declaration.controller);
        let parsed = rows
            .iter()
            .map(|row| self.child(row, child_controller, kind, owner.as_ref()))
            .collect::<Result<Vec<_>, _>>()?;
        validate_parsed_container(
            kind,
            parsed,
            parent_settings,
            &self.catalogue.0.authored_forms,
        )
    }

    /// Parse one container child or Dial Stack member.
    ///
    /// `owner` is what the parent owns of a container child, or `None` for a
    /// `dial_bank` member, which is not a container child.
    fn child<'b>(
        &self,
        data: &'b Value,
        controller: Controller,
        parent: ActionKind,
        owner: Option<&ContainerOwner>,
    ) -> Result<ParsedChild<'b>, DeckError> {
        let object = data.as_object().ok_or(INVALID_CONTAINER)?;
        // A child's optional container metadata is part of the built-in
        // provider contract.  Malformed metadata is therefore a provider
        // validation refusal, not an internal/model container error.
        let container = ContainerData::from_control(data).map_err(|_| INVALID_CONTAINER)?;
        match owner {
            Some(owner) => check_container_child(container.as_ref(), owner),
            None => check_not_container_child(container.as_ref()),
        }
        .map_err(DeckError::Container)?;
        if !is_absent_or_empty(object.get("children"))
            || !is_absent_or_empty(object.get("dial_bank"))
            || !is_absent_or_empty(object.get("gestures"))
        {
            // Child controls hold no containers or gestures.
            return Err(INVALID_CONTAINER);
        }
        let action = object
            .get("action")
            .and_then(Value::as_object)
            .ok_or(INVALID_CONTAINER)?;
        if action.get("plugin").and_then(Value::as_str) != Some(PROVIDER) {
            // Foreign children are opaque here. The
            // provider-neutral deckd registry proves installation,
            // controller support and `SupportedInMultiActions`; treating
            // the child like an absent built-in keeps provider-specific
            // container rules from leaking across that boundary and lets a
            // stored uninstalled child retain its place.
            return Ok(absent_child(
                data,
                controller,
                container.unwrap_or_default(),
            ));
        }
        let uuid = action
            .get("uuid")
            .and_then(Value::as_str)
            .ok_or(INVALID_CONTAINER)?;
        let action_id = ActionUuid::new(uuid);
        let Some(descriptor) = manifests::find_action(&self.catalogue.0.authored_forms, &action_id)
        else {
            return Ok(absent_child(
                data,
                controller,
                container.unwrap_or_default(),
            ));
        };
        let extension = descriptor.extension.as_ref().ok_or(INVALID_CONTAINER)?;
        let child_kind = manifests::classify(&action_id);
        let container = container.unwrap_or_default();
        if let Some(state) = container.state
            && (!extension.set_state
                || !matches!(descriptor.states.as_slice(), [first, second]
                    if !first.name.is_empty() && !second.name.is_empty())
                || usize::from(u8::from(state)) >= descriptor.states.len())
        {
            return Err(INVALID_CONTAINER);
        }
        if container.delays.is_some()
            && matches!(child_kind, Some(ActionKind::Wait | ActionKind::Condition))
        {
            // A Delay or Audio condition step has no press.
            return Err(INVALID_CONTAINER);
        }
        let canonical = self.validate_builtin(data, controller)?;
        let accepts = |capability| extension.containers.contains(&capability);
        let capabilities = ChildCapabilities {
            // The neutral validators reuse capability slots across related
            // container families, so supply only the current parent's exact
            // provider declaration.
            multi_action: match parent {
                ActionKind::Sequence | ActionKind::Switch => {
                    accepts(ContainerAcceptance::MultiAction)
                        || matches!(child_kind, Some(ActionKind::Navigate))
                }
                ActionKind::Random => accepts(ContainerAcceptance::MultiAction),
                ActionKind::KeyLogic => accepts(ContainerAcceptance::KeyLogic),
                _ => false,
            },
            dial_stack: parent == ActionKind::DialBank && accepts(ContainerAcceptance::DialStack),
            action_wheel: match parent {
                ActionKind::DialSelector => accepts(ContainerAcceptance::ActionWheel),
                ActionKind::DialTrigger => accepts(ContainerAcceptance::ActionTrigger),
                _ => false,
            },
            momentary_mute: matches!(child_kind, Some(ActionKind::AudioMute))
                && canonical.get("behaviour").and_then(Value::as_str) == Some("momentary"),
            has_children: false,
        };
        if parent == ActionKind::Random
            && matches!(child_kind, Some(ActionKind::Wait | ActionKind::Condition))
        {
            return Err(INVALID_CONTAINER);
        }
        let wait_ms = if child_kind == Some(ActionKind::Wait) {
            canonical
                .get("milliseconds")
                .and_then(Value::as_u64)
                .and_then(|milliseconds| u32::try_from(milliseconds).ok())
                .ok_or(INVALID_CONTAINER)?
        } else {
            0
        };
        Ok((
            Child {
                value: data,
                capabilities,
                controller,
                slot: container.slot,
                delays: container.delays,
                wait_ms,
            },
            container.list,
        ))
    }

    /// Validate a published control's `gestures`, for any owner.
    ///
    /// Gestures belong to keys. Each is a declared choice or an action
    /// control. Only built-in actions declare gesture choices; the Elgato
    /// protocol has none, so a `choice` under a plugin owner names
    /// an undeclared choice and fails closed.
    fn validate_gestures(
        &self,
        data: &Value,
        controller: Controller,
        builtin_owner: bool,
    ) -> Result<(), DeckError> {
        let Some(gestures) = data.get("gestures").filter(|value| !value.is_null()) else {
            return Ok(());
        };
        let gestures = gestures.as_object().ok_or(INVALID_ACTION)?;
        if gestures.is_empty() {
            return Ok(());
        }
        if controller != Controller::Keypad {
            return Err(INVALID_ACTION);
        }
        let choices = if builtin_owner {
            let action = data
                .pointer("/action/uuid")
                .and_then(Value::as_str)
                .map(ActionUuid::new)
                .ok_or(INVALID_ACTION)?;
            manifests::find_action(&self.catalogue.0.authored_forms, &action)
                .and_then(|descriptor| descriptor.extension.as_ref())
                .map(|extension| &extension.gestures)
        } else {
            None
        };
        let mut actions = false;
        for (name, gesture) in gestures {
            let gesture = gesture.as_object().ok_or(INVALID_ACTION)?;
            match gesture.get("kind").and_then(Value::as_str) {
                Some("choice") if !gesture.contains_key("control") => {
                    let choice = gesture
                        .get("choice")
                        .and_then(Value::as_str)
                        .ok_or(INVALID_ACTION)?;
                    let settings = match gesture.get("settings") {
                        None => None,
                        Some(settings) => Some(settings.as_object().ok_or(INVALID_ACTION)?),
                    };
                    let declared = match (name.as_str(), choices) {
                        ("double_press", Some(choices)) => choices.double.as_slice(),
                        ("hold", Some(choices)) => choices.hold.as_slice(),
                        _ => &[],
                    };
                    if !declared.iter().any(|declared| declared.id == choice) {
                        return Err(INVALID_ACTION);
                    }
                    if let Some(settings) = settings {
                        refuse_reserved_keys(settings)?;
                    }
                }
                Some("action") if !gesture.contains_key("choice") => {
                    self.validate_gesture_control(gesture.get("control").ok_or(INVALID_ACTION)?)?;
                    actions = true;
                }
                _ => return Err(INVALID_ACTION),
            }
        }
        if actions {
            self.validate_logic_press(data)?;
        }
        Ok(())
    }

    /// A key with a gesture action runs as Key Logic with its own Press as
    /// the `single` child, so the Press obeys the Key Logic child rules too:
    /// a built-in action the declaration accepts, Mute toggle-only. A plugin
    /// Press is not checked (its key edges go to the plugin first); only a
    /// built-in Press is checked here.
    fn validate_logic_press(&self, data: &Value) -> Result<(), DeckError> {
        if data.pointer("/action/plugin").and_then(Value::as_str) != Some(PROVIDER) {
            return Ok(());
        }
        let declaration = manifests::find_action(
            &self.catalogue.0.authored_forms,
            &ActionUuid::new(KEY_LOGIC),
        )
        .and_then(|descriptor| descriptor.extension.as_ref())
        .and_then(|extension| extension.children.as_ref())
        .ok_or(INVALID_ACTION)?;
        let action = data
            .pointer("/action/uuid")
            .and_then(Value::as_str)
            .map(ActionUuid::new)
            .ok_or(INVALID_ACTION)?;
        let accepted = manifests::find_action(&self.catalogue.0.authored_forms, &action)
            .and_then(|descriptor| descriptor.extension.as_ref())
            .is_some_and(|extension| {
                extension.containers.contains(&declaration.accepts)
                    && !declaration.exclude.contains(&action)
            })
            || declaration.extra_actions.contains(&action);
        let momentary = manifests::classify(&action) == Some(ActionKind::AudioMute)
            && data.pointer("/settings/behaviour").and_then(Value::as_str) == Some("momentary");
        if accepted && !momentary {
            Ok(())
        } else {
            Err(INVALID_ACTION)
        }
    }

    /// A gesture's action control: no container data, no gestures,
    /// children or bank, and the Key Logic child acceptance rules taken from
    /// the Key Logic manifest declaration. The accepted set is built-in, so a
    /// plugin action is refused, as for a Key Logic child.
    fn validate_gesture_control(&self, control: &Value) -> Result<(), DeckError> {
        let object = control.as_object().ok_or(INVALID_ACTION)?;
        check_not_container_child(
            ContainerData::from_control(control)
                .map_err(DeckError::Container)?
                .as_ref(),
        )
        .map_err(DeckError::Container)?;
        if !is_absent_or_empty(object.get("gestures"))
            || !is_absent_or_empty(object.get("children"))
            || !is_absent_or_empty(object.get("dial_bank"))
        {
            return Err(INVALID_ACTION);
        }
        let declaration = manifests::find_action(
            &self.catalogue.0.authored_forms,
            &ActionUuid::new(KEY_LOGIC),
        )
        .and_then(|descriptor| descriptor.extension.as_ref())
        .and_then(|extension| extension.children.as_ref())
        .ok_or(INVALID_ACTION)?;
        let controller = deck_controller(declaration.controller);
        if control.pointer("/action/plugin").and_then(Value::as_str) != Some(PROVIDER) {
            return Err(INVALID_ACTION);
        }
        let action = control
            .pointer("/action/uuid")
            .and_then(Value::as_str)
            .map(ActionUuid::new)
            .ok_or(INVALID_ACTION)?;
        if manifests::find_action(&self.catalogue.0.authored_forms, &action).is_none() {
            // A stored built-in id this build no longer has stays opaque.
            return Ok(());
        }
        if !self.supports_controller(control, controller) {
            return Err(INVALID_ACTION);
        }
        let accepted = manifests::find_action(&self.catalogue.0.authored_forms, &action)
            .and_then(|descriptor| descriptor.extension.as_ref())
            .is_some_and(|extension| {
                extension.containers.contains(&declaration.accepts)
                    && !declaration.exclude.contains(&action)
            })
            || declaration.extra_actions.contains(&action);
        if !accepted {
            return Err(INVALID_ACTION);
        }
        let canonical = self.validate_builtin(control, controller)?;
        if declaration.rules.contains(&ChildrenRule::MuteToggleOnly)
            && manifests::classify(&action) == Some(ActionKind::AudioMute)
            && canonical.get("behaviour").and_then(Value::as_str) == Some("momentary")
        {
            return Err(INVALID_ACTION);
        }
        Ok(())
    }

    fn canonical_audio_targets(
        &self,
        rows: &[Value],
        step: u8,
        geometry: Geometry,
    ) -> Result<Vec<(String, Value)>, DeckError> {
        let mut identities = HashSet::new();
        let mut canonical = Vec::with_capacity(rows.len());
        for row in rows {
            let row = row.as_object().ok_or(INVALID_ACTION)?;
            if row.len() != 2 || !row.contains_key("name") || !row.contains_key("target") {
                return Err(INVALID_ACTION);
            }
            let label = row
                .get("name")
                .and_then(Value::as_str)
                .map(trim_whitespace_and_information_separators)
                .ok_or(INVALID_ACTION)?;
            if label.is_empty() || label.chars().count() > 256 {
                return Err(INVALID_ACTION);
            }
            let target = row.get("target").ok_or(INVALID_ACTION)?.to_owned();
            if !identities.insert(target_identity(&target)?) {
                return Err(INVALID_ACTION);
            }
            self.validate_starter_target(&target, step, geometry)?;
            canonical.push((label.to_owned(), target));
        }
        Ok(canonical)
    }

    fn validate_starter_target(
        &self,
        target: &Value,
        step: u8,
        geometry: Geometry,
    ) -> Result<(), DeckError> {
        if geometry.keys > 0 {
            let settings = Map::from_iter([
                (String::from("target"), target.to_owned()),
                (String::from("step"), json!(0.01)),
                (String::from("behaviour"), Value::from("toggle")),
            ]);
            self.catalogue
                .0
                .validate(
                    &ActionUuid::new("app.myxstream.audio.mute"),
                    ActionController::Keypad,
                    &settings,
                    self.zones,
                )
                .map_err(|_| INVALID_ACTION)?;
        }
        if geometry.dials > 0 {
            let settings = Map::from_iter([
                (String::from("target"), target.to_owned()),
                (String::from("step"), json!(f64::from(step) / 100.0)),
                (String::from("fineStep"), json!(0.01)),
            ]);
            self.catalogue
                .0
                .validate(
                    &ActionUuid::new("app.myxstream.audio.volume"),
                    ActionController::Encoder,
                    &settings,
                    self.zones,
                )
                .map_err(|_| INVALID_ACTION)?;
        }
        Ok(())
    }
}

impl ActionPolicy for BuiltinActionPolicy<'_> {
    fn supports_controller(&self, data: &Value, controller: Controller) -> bool {
        let Some(action) = data.get("action").and_then(Value::as_object) else {
            return false;
        };
        if action.get("plugin").and_then(Value::as_str) == Some(PROVIDER) {
            let Some(uuid) = action.get("uuid").and_then(Value::as_str) else {
                return false;
            };
            return manifests::find_action(
                &self.catalogue.0.authored_forms,
                &ActionUuid::new(uuid),
            )
            .is_some_and(|item| item.controllers.contains(&action_controller(controller)));
        }
        action
            .get("controllers")
            .and_then(Value::as_array)
            .is_some_and(|controllers| {
                let expected = match controller {
                    Controller::Keypad => "Keypad",
                    Controller::Encoder => "Encoder",
                    Controller::Neo => "Neo",
                };
                controllers
                    .iter()
                    .any(|value| value.as_str() == Some(expected))
            })
    }

    fn validate_for_publication(
        &self,
        data: &Value,
        controller: Controller,
    ) -> Result<(), DeckError> {
        if !self.supports_controller(data, controller) {
            return Err(INVALID_ACTION);
        }
        // A published control is never a container child, whatever its
        // provider; neither is a gesture's action control.
        check_not_container_child(
            ContainerData::from_control(data)
                .map_err(DeckError::Container)?
                .as_ref(),
        )
        .map_err(DeckError::Container)?;
        let builtin = data.pointer("/action/plugin").and_then(Value::as_str) == Some(PROVIDER);
        self.validate_gestures(data, controller, builtin)?;
        if builtin {
            let action = data
                .pointer("/action/uuid")
                .and_then(Value::as_str)
                .map(ActionUuid::new)
                .ok_or(INVALID_ACTION)?;
            if matches!(
                manifests::classify(&action),
                Some(ActionKind::Wait | ActionKind::Condition)
            ) {
                return Err(INVALID_ACTION);
            }
            self.validate_builtin(data, controller).map(|_| ())
        } else if is_empty_children(data.get("children"))
            && data.get("dial_bank").is_none_or(Value::is_null)
        {
            Ok(())
        } else {
            Err(INVALID_CONTAINER)
        }
    }

    fn remap_layout_references(
        &self,
        data: &mut Value,
        page_ids: &HashMap<String, String>,
        _folder_ids: &HashMap<String, String>,
    ) {
        visit_data_mut(data, &mut |row| {
            let builtin = row.pointer("/action/plugin").and_then(Value::as_str) == Some(PROVIDER);
            if !builtin {
                return;
            }
            let uuid = row.pointer("/action/uuid").and_then(Value::as_str);
            let (field, page) = match uuid {
                Some("app.myxstream.deck.page-goto") => (
                    "page",
                    row.pointer("/settings/page").and_then(Value::as_str),
                ),
                Some("app.myxstream.deck.navigate")
                    if row.pointer("/settings/destination").and_then(Value::as_str)
                        == Some("page") =>
                {
                    (
                        "pageId",
                        row.pointer("/settings/pageId").and_then(Value::as_str),
                    )
                }
                _ => ("", None),
            };
            if let Some(new) = page.and_then(|old| page_ids.get(old)).cloned()
                && let Some(settings) = row.get_mut("settings").and_then(Value::as_object_mut)
            {
                settings.insert(String::from(field), Value::from(new));
            }
        });
    }

    fn remap_profile_references(&self, data: &mut Value, source: &str, target: &str) {
        visit_data_mut(data, &mut |row| {
            if is_current_profile_reference(row, source)
                && let Some(settings) = row.get_mut("settings").and_then(Value::as_object_mut)
            {
                settings.insert(String::from("profileId"), Value::from(target));
            }
        });
    }

    fn references_profile(&self, data: &Value, profile_id: &str) -> bool {
        let mut found = false;
        visit_data(data, &mut |row| {
            found |= is_current_profile_reference(row, profile_id);
        });
        found
    }

    fn audio_starter_profile(
        &self,
        name: &str,
        targets: &Value,
        step: u8,
        geometry: Geometry,
        ids: &mut dyn IdGenerator,
    ) -> Result<Value, DeckError> {
        if geometry.keys > 256 || geometry.dials > 64 {
            return Err(INVALID_ACTION);
        }
        let rows = targets.as_array().ok_or(INVALID_ACTION)?;
        let plan = AuthoringGeometry {
            keys: geometry.keys,
            dials: geometry.dials,
        }
        .audio_starter_plan(rows.len());
        if plan.is_none() || !(1..=10).contains(&step) {
            return Err(INVALID_ACTION);
        }
        let name = trim_whitespace_and_information_separators(name);
        if name.is_empty() || name.chars().count() > 256 {
            return Err(INVALID_ACTION);
        }
        let canonical = self.canonical_audio_targets(rows, step, geometry)?;
        let page_id = ids.next_id()?;
        let mut keys = vec![Value::Null; geometry.keys];
        let mut dials = vec![Value::Null; geometry.dials];
        for (index, (label, target)) in canonical.into_iter().enumerate() {
            let state = json!({"title":label,"font_size":18});
            if geometry.keys > 0 {
                *keys.get_mut(index).ok_or(INVALID_ACTION)? = control(
                    &ids.next_id()?,
                    "app.myxstream.audio.mute",
                    "Keypad",
                    &Map::from_iter([
                        // clone: key and dial controls each own the same validated target.
                        (String::from("target"), target.clone()),
                        (String::from("step"), json!(0.01)),
                        (String::from("behaviour"), Value::from("toggle")),
                    ]),
                    &state,
                );
            }
            if geometry.dials > 0 {
                *dials.get_mut(index).ok_or(INVALID_ACTION)? = control(
                    &ids.next_id()?,
                    "app.myxstream.audio.volume",
                    "Encoder",
                    &Map::from_iter([
                        (String::from("target"), target),
                        (String::from("step"), json!(f64::from(step) / 100.0)),
                        (String::from("fineStep"), json!(0.01)),
                    ]),
                    &state,
                );
            }
        }
        // Both pages are unnamed, shown as "Page 1"
        // by position.
        let empty_page = json!({
            "id":ids.next_id()?,
            "keys":vec![Value::Null; geometry.keys],"dials":vec![Value::Null; geometry.dials]
        });
        let profile_id = ids.next_id()?;
        Ok(json!({
            "id":profile_id,"name":name,
            "published":{"revision":0,"layout":{"pages":[empty_page],"folders":[],"unplaced":[]}},
            "draft":{"revision":0,"basePublishedRevision":0,
                "layout":{"pages":[{"id":page_id,"keys":keys,"dials":dials}],"folders":[],"unplaced":[]},
                "undo":[],"redo":[]}
        }))
    }
}

/// No built-in settings key begins with `$`: `$delays`,
/// `$state` and `$slot` stay reserved; that data is `container`.
fn refuse_reserved_keys(settings: &Map<String, Value>) -> Result<(), DeckError> {
    if settings.keys().any(|key| key.starts_with('$')) {
        Err(INVALID_ACTION)
    } else {
        Ok(())
    }
}

/// Absent, `null`, `[]` or `{}`.
fn is_absent_or_empty(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::Array(items)) => items.is_empty(),
        Some(Value::Object(members)) => members.is_empty(),
        Some(_) => false,
    }
}

fn is_empty_children(children: Option<&Value>) -> bool {
    children.is_none_or(Value::is_null)
        || children
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
}

/// What a parent owns, from its manifest `children` declaration only
/// (`delays: true`, `lists`, `slots`, or a Keypad non-bank child list), never
/// from an action list.
fn container_owner(declaration: &Children) -> Result<ContainerOwner, DeckError> {
    let lists = declaration
        .lists
        .iter()
        .flat_map(|selector| &selector.options)
        .map(|option| {
            option
                .value
                .as_u64()
                .and_then(|value| u8::try_from(value).ok())
                .and_then(|value| SwitchList::try_from(value).ok())
        })
        .collect::<Option<Vec<_>>>()
        .ok_or(INVALID_CONTAINER)?;
    let slots = declaration
        .slots
        .iter()
        .flat_map(|selector| &selector.options)
        .map(|option| {
            // clone: decoding takes an owned value; the catalogue keeps its copy.
            serde_json::from_value::<ChildSlot>(option.value.clone()).ok()
        })
        .collect::<Option<Vec<_>>>()
        .ok_or(INVALID_CONTAINER)?;
    Ok(ContainerOwner {
        delays: declaration.delays,
        lists,
        slots,
        state: declaration.controller == myxstream_actions::Controller::Keypad
            && declaration.kind != ChildrenKind::Bank,
    })
}

fn action_controller(controller: Controller) -> ActionController {
    match controller {
        Controller::Keypad => ActionController::Keypad,
        Controller::Encoder => ActionController::Encoder,
        Controller::Neo => ActionController::Neo,
    }
}

fn deck_controller(controller: ActionController) -> Controller {
    match controller {
        ActionController::Keypad => Controller::Keypad,
        ActionController::Encoder => Controller::Encoder,
        ActionController::Neo => Controller::Neo,
    }
}

fn validate_parsed_container(
    kind: ActionKind,
    parsed: Vec<ParsedChild<'_>>,
    parent_settings: &Settings,
    catalogue: &Catalogue,
) -> Result<(), DeckError> {
    let result = match kind {
        ActionKind::Sequence => {
            let children = parsed
                .into_iter()
                .map(|(child, _)| child)
                .collect::<Vec<_>>();
            validate_terminal(&children, catalogue)?;
            validate_sequence(
                &children,
                SequenceOptions {
                    timeout_ms: parent_settings
                        .get("stepTimeoutMs")
                        .and_then(Value::as_u64)
                        .and_then(|value| u16::try_from(value).ok())
                        .unwrap_or(5_000),
                },
            )
        }
        ActionKind::Switch => validate_switch_lists(parsed, catalogue),
        ActionKind::Random => validate_random(&children_of(parsed)),
        ActionKind::KeyLogic => validate_key_logic(&children_of(parsed)),
        ActionKind::DialBank => validate_dial_stack(&children_of(parsed)),
        ActionKind::DialSelector => validate_action_wheel(&children_of(parsed)),
        ActionKind::DialTrigger => validate_action_trigger(&children_of(parsed)),
        _ => Err(INVALID_CONTAINER),
    };
    result.map_err(|_| INVALID_CONTAINER)
}

/// A stored child whose built-in id this build no longer has. It
/// keeps its place and its container data, and counts toward its list, but
/// declares nothing a parent could check. Its siblings and parent are still
/// validated in full.
fn absent_child(data: &Value, controller: Controller, container: ContainerData) -> ParsedChild<'_> {
    (
        Child {
            value: data,
            capabilities: ChildCapabilities {
                multi_action: true,
                dial_stack: true,
                action_wheel: true,
                momentary_mute: false,
                has_children: false,
            },
            controller,
            slot: container.slot,
            delays: container.delays,
            wait_ms: 0,
        },
        container.list,
    )
}

fn children_of(parsed: Vec<ParsedChild<'_>>) -> Vec<Child<&Value>> {
    parsed.into_iter().map(|(child, _)| child).collect()
}

/// Each Switch list is its own sequence with its own wait budget; an absent
/// `container.list` is the first list.
fn validate_switch_lists(
    parsed: Vec<ParsedChild<'_>>,
    catalogue: &Catalogue,
) -> Result<(), DeckError> {
    let (first, second): (Vec<_>, Vec<_>) = parsed
        .into_iter()
        .partition(|(_, list)| list.unwrap_or_default() == SwitchList::First);
    let first = children_of(first);
    let second = children_of(second);
    validate_terminal(&first, catalogue)?;
    validate_terminal(&second, catalogue)?;
    validate_switch(&first, &second, SequenceOptions::default())
}

fn validate_terminal(children: &[Child<&Value>], catalogue: &Catalogue) -> Result<(), DeckError> {
    for (index, child) in children.iter().enumerate() {
        if index + 1 == children.len() {
            break;
        }
        let data = child.value;
        let uuid = data.pointer("/action/uuid").and_then(Value::as_str);
        let operation = data
            .get("settings")
            .and_then(|settings| settings.get(TERMINAL_LAST_OPERATION_KEY))
            .and_then(Value::as_str);
        let action =
            uuid.and_then(|uuid| manifests::find_action(catalogue, &ActionUuid::new(uuid)));
        if action
            .and_then(|action| action.extension.as_ref())
            .and_then(|extension| terminal_last_action(extension.terminal_last(), operation))
            .is_some()
        {
            return Err(INVALID_CONTAINER);
        }
    }
    Ok(())
}

fn is_current_profile_reference(data: &Value, profile: &str) -> bool {
    is_switch_profile(data)
        && data
            .pointer("/settings/device")
            .and_then(Value::as_str)
            .unwrap_or("current")
            == "current"
        && data.pointer("/settings/profileId").and_then(Value::as_str) == Some(profile)
}

/// List individual Switch Profile controls in a stored control tree.
#[must_use]
pub fn profile_reference_controls(data: &Value, target: &str) -> Vec<String> {
    let mut ids = Vec::new();
    visit_data(data, &mut |row| {
        if is_current_profile_reference(row, target)
            && let Some(id) = row.get("id").and_then(Value::as_str)
        {
            ids.push(id.to_owned());
        }
    });
    ids
}

fn is_switch_profile(data: &Value) -> bool {
    data.pointer("/action/plugin").and_then(Value::as_str) == Some(PROVIDER)
        && data.pointer("/action/uuid").and_then(Value::as_str) == Some(super::ids::DECK_PROFILE)
}

/// Project a native archive's Switch Profile settings. The source deck is
/// known on export; an older archive can only identify the Current deck.
pub fn project_profile_archive(control: &mut Value, source_device: Option<&str>, profile: &str) {
    visit_data_mut(control, &mut |row| {
        if !is_switch_profile(row) {
            return;
        }
        let Some(settings) = row.get_mut("settings").and_then(Value::as_object_mut) else {
            return;
        };
        let device = match settings.get("device") {
            None => "current",
            Some(Value::String(device))
                if myxstream_core::values::Id::new(device.as_str()).is_ok() =>
            {
                device.as_str()
            }
            _ => return,
        };
        let Some(target) = settings.get("profileId").and_then(Value::as_str) else {
            return;
        };
        if !target.is_empty() && myxstream_core::values::Id::new(target).is_err() {
            return;
        }
        let current = device == "current";
        let source = source_device == Some(device);
        let local_target = matches!(target, "next" | "") || target == profile;
        let clear = (!current && !source) || !local_target;
        if !current {
            settings.insert("device".to_owned(), Value::from("current"));
        }
        if clear {
            settings.insert("profileId".to_owned(), Value::from(""));
        }
    });
}

/// Whether a stored Switch Profile control needs a target.
#[must_use]
pub fn switch_profile_needs_setup(
    control: &myxstream_deck_model::codec::deck_state::Control,
) -> bool {
    control.action.plugin.as_str() == PROVIDER
        && control.action.uuid.as_str() == super::ids::DECK_PROFILE
        && control.settings.get("profileId").and_then(Value::as_str) == Some("")
}

/// Whether a Switch Profile target denotes a stored profile rather than a
/// provider sentinel or malformed authoring value. Only the `host`
/// provider asks (`host::mod`), so it exists only with that feature.
#[cfg(feature = "host")]
pub(crate) fn is_profile_reference_id(profile: &str) -> bool {
    profile != "next"
        && (1..=128).contains(&profile.len())
        && profile
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

/// Visit a control and every nested control: container `children`,
/// `dial_bank.members` and gesture action controls.
fn visit_data(data: &Value, visitor: &mut impl FnMut(&Value)) {
    let mut pending = vec![data];
    while let Some(row) = pending.pop() {
        visitor(row);
        let Some(object) = row.as_object() else {
            continue;
        };
        for (key, value) in object {
            match key.as_str() {
                "children" => pending.extend(value.as_array().into_iter().flatten()),
                "dial_bank" => pending.extend(
                    value
                        .get("members")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten(),
                ),
                "gestures" => pending.extend(
                    value
                        .as_object()
                        .into_iter()
                        .flat_map(Map::values)
                        .filter_map(|gesture| gesture.get("control")),
                ),
                _ => {}
            }
        }
    }
}

/// [`visit_data`] with mutable access.
fn visit_data_mut(data: &mut Value, visitor: &mut impl FnMut(&mut Value)) {
    let mut pending = vec![data];
    while let Some(row) = pending.pop() {
        visitor(row);
        let Some(object) = row.as_object_mut() else {
            continue;
        };
        for (key, value) in object.iter_mut() {
            match key.as_str() {
                "children" => pending.extend(value.as_array_mut().into_iter().flatten()),
                "dial_bank" => pending.extend(
                    value
                        .get_mut("members")
                        .and_then(Value::as_array_mut)
                        .into_iter()
                        .flatten(),
                ),
                "gestures" => pending.extend(
                    value
                        .as_object_mut()
                        .into_iter()
                        .flat_map(Map::values_mut)
                        .filter_map(|gesture| gesture.get_mut("control")),
                ),
                _ => {}
            }
        }
    }
}

fn target_identity(target: &Value) -> Result<(String, String, String), DeckError> {
    let target = target.as_object().ok_or(INVALID_ACTION)?;
    Ok((
        target
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        target
            .get("channelId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        target
            .get("mixId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    ))
}

fn control(id: &str, uuid: &str, controller: &str, settings: &Settings, state: &Value) -> Value {
    json!({
        "id":id,
        "data":{
            "action":{"uuid":uuid,"plugin":PROVIDER,"controllers":[controller]},
            "settings":settings,"states":[state]
        }
    })
}

/// Trim Unicode whitespace and ASCII information separators from both ends.
fn trim_whitespace_and_information_separators(value: &str) -> &str {
    value.trim_matches(|character| {
        matches!(
            character,
            '\u{9}'
                | '\u{a}'
                | '\u{b}'
                | '\u{c}'
                | '\u{d}'
                | '\u{1c}'
                | '\u{1d}'
                | '\u{1e}'
                | '\u{1f}'
                | '\u{20}'
                | '\u{85}'
                | '\u{a0}'
                | '\u{1680}'
                | '\u{2000}'
                | '\u{2001}'
                | '\u{2002}'
                | '\u{2003}'
                | '\u{2004}'
                | '\u{2005}'
                | '\u{2006}'
                | '\u{2007}'
                | '\u{2008}'
                | '\u{2009}'
                | '\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
        )
    })
}

#[cfg(test)]
mod tests;
