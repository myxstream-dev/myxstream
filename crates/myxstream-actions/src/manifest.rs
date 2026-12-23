//! Provider-neutral, Elgato-shaped action manifest data.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use std::collections::HashSet;

use crate::{
    ActionUuid, Controller, Error, PluginUuid, Settings,
    schema::{OptionItem, Schema, clauses_hold, parse_visible_when},
};

/// The most states an action declares (a control stores 1 to 16).
pub const MAX_STATES: usize = 16;
/// Most `x-myxstream.states` alternatives a built-in action declares.
const MAX_STATE_ALTERNATIVES: usize = 4;
/// Most states in one `x-myxstream.states` alternative.
const MAX_ALTERNATIVE_STATES: usize = 3;

/// A provider catalogue made from one or more manifests.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Catalogue {
    /// Provider manifests in their declared order.
    pub manifests: Vec<Manifest>,
}

impl Catalogue {
    /// Validates every manifest and refuses duplicate package/action identities.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Manifest`] for an invalid or duplicate declaration.
    pub fn validate(&self) -> Result<(), Error> {
        let mut packages = HashSet::new();
        let mut actions = HashSet::new();
        for manifest in &self.manifests {
            manifest.validate()?;
            if manifest
                .uuid
                .as_ref()
                .is_some_and(|uuid| !packages.insert(uuid.as_str()))
            {
                return Err(Error::Manifest("duplicate package identity".into()));
            }
            for action in &manifest.actions {
                let package = manifest.uuid.as_ref().map(PluginUuid::as_str);
                if !actions.insert((package, action.uuid.as_str())) {
                    return Err(Error::Manifest("duplicate action identity".into()));
                }
            }
        }
        Ok(())
    }
}

/// One Elgato-shaped manifest. Provider-owned fields are losslessly retained.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Manifest {
    /// Persisted package identity for SDK manifests; built-in category data may omit it.
    #[serde(default, rename = "UUID")]
    pub uuid: Option<PluginUuid>,
    /// Package display name.
    pub name: String,
    /// Category display name when this manifest describes one built-in category.
    #[serde(default)]
    pub category: Option<String>,
    /// Category icon.
    #[serde(default)]
    pub category_icon: Option<String>,
    /// Package icon.
    pub icon: String,
    /// Provider version.
    pub version: String,
    /// Package-level Property Inspector path inherited by actions.
    #[serde(default)]
    pub property_inspector_path: Option<String>,
    /// Declared actions.
    pub actions: Vec<ActionManifest>,
    /// Built-in-only host extension. SDK adapters discard this field.
    #[serde(
        default,
        rename = "x-myxstream",
        skip_serializing_if = "Option::is_none"
    )]
    pub extension: Option<ManifestExtension>,
    /// Protocol fields owned by the provider and preserved by the contract.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Manifest {
    /// Validates provider-neutral manifest structure and built-in extensions.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Manifest`] when required identities or actions are invalid.
    pub fn validate(&self) -> Result<(), Error> {
        if self.name.is_empty()
            || self.version.is_empty()
            || self.actions.is_empty()
            || self
                .uuid
                .as_ref()
                .is_some_and(|uuid| uuid.as_str().is_empty())
        {
            return Err(Error::Manifest("manifest identity is incomplete".into()));
        }
        let mut actions = HashSet::new();
        for action in &self.actions {
            if action.uuid.as_str().is_empty() || !actions.insert(action.uuid.as_str()) {
                return Err(Error::Manifest(
                    "action identity is empty or duplicated".into(),
                ));
            }
            action.validate()?;
            if self.uuid.is_some()
                && action.extension.as_ref().is_some_and(|extension| {
                    extension
                        .schema()
                        .is_ok_and(|schema| schema.has_builtin_only_options())
                })
            {
                return Err(Error::Manifest(
                    "palette labels and current-value options are reserved for built-in actions"
                        .into(),
                ));
            }
        }
        Ok(())
    }
}

/// Built-in category metadata.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestExtension {
    /// Stable category id.
    pub category_id: String,
    /// Category sort order.
    pub order: i64,
    /// Key palette role.
    pub role: String,
    /// Future built-in metadata retained without becoming plugin protocol.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// One action declaration.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "PascalCase")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "these independent protocol flags are fixed by the external manifest schema"
)]
pub struct ActionManifest {
    /// Provider-owned action identity.
    #[serde(rename = "UUID")]
    pub uuid: ActionUuid,
    /// User-visible action name.
    pub name: String,
    /// Optional user-visible description.
    #[serde(default)]
    pub tooltip: String,
    /// Default action icon.
    pub icon: String,
    /// State defaults.
    pub states: Vec<StateDefaults>,
    /// Supported controller families.
    #[serde(default = "default_controllers")]
    pub controllers: Vec<Controller>,
    /// Whether a container may offer this action.
    #[serde(default = "default_true")]
    pub supported_in_multi_actions: bool,
    /// Whether the action chooser lists this action.
    #[serde(default = "default_true")]
    pub visible_in_actions_list: bool,
    /// Protocol enablement for key-logic containers.
    #[serde(default)]
    pub supported_in_key_logic_actions: bool,
    /// Protocol automatic-state policy.
    #[serde(default)]
    pub disable_automatic_states: bool,
    /// Protocol user-title policy.
    #[serde(default = "default_true")]
    pub user_title_enabled: bool,
    /// Dial/touch-strip declaration.
    #[serde(default)]
    pub encoder: Option<EncoderManifest>,
    /// Action-level Property Inspector path.
    #[serde(default)]
    pub property_inspector_path: Option<String>,
    /// Built-in-only action extension. SDK adapters discard this field.
    #[serde(
        default,
        rename = "x-myxstream",
        skip_serializing_if = "Option::is_none"
    )]
    pub extension: Option<ActionExtension>,
    /// Protocol fields owned by the provider and preserved by the contract.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl ActionManifest {
    /// Checks the controller declaration independently of action assets.
    ///
    /// # Errors
    /// Returns [`Error::Manifest`] for an empty or inconsistent declaration.
    pub fn validate_controllers(
        controllers: &[Controller],
        has_encoder: bool,
    ) -> Result<(), Error> {
        if controllers.is_empty() {
            return Err(Error::Manifest("action declaration is incomplete".into()));
        }
        if has_duplicates(controllers) {
            return Err(Error::Manifest("action controllers are duplicated".into()));
        }
        if has_encoder && !controllers.contains(&Controller::Encoder) {
            return Err(Error::Manifest(
                "encoder block requires Encoder controller".into(),
            ));
        }
        Ok(())
    }

    /// Validates controller/state structure and the built-in action extension.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Manifest`] for an incomplete or inconsistent action.
    pub fn validate(&self) -> Result<(), Error> {
        if self.name.is_empty() || self.states.is_empty() {
            return Err(Error::Manifest("action declaration is incomplete".into()));
        }
        Self::validate_controllers(&self.controllers, self.encoder.is_some())?;
        if self.states.len() > MAX_STATES {
            return Err(Error::Manifest("action declares too many states".into()));
        }
        if let Some(extension) = &self.extension {
            extension.validate(&self.controllers)?;
            if extension.presentation.as_ref().is_some_and(|presentation| {
                !presentation.state_when.is_empty()
                    && presentation.state_when.len() != self.states.len()
            }) {
                return Err(Error::Manifest(
                    "state presentation count must match action states".into(),
                ));
            }
        }
        Ok(())
    }
}

impl ActionManifest {
    /// The effective state list of the action on `controller` with
    /// `settings`: the first
    /// `x-myxstream.states` alternative whose `when` holds, else `States[]`.
    /// `when` is evaluated over the schema's defaults for `controller` with
    /// `settings` over them, so a newly placed control's defaults choose its
    /// list. Plugin manifests carry no extension and always yield
    /// `States[]`.
    #[must_use]
    pub fn effective_states(
        &self,
        controller: Controller,
        settings: &Settings,
    ) -> &[StateDefaults] {
        let Some(extension) = self
            .extension
            .as_ref()
            .filter(|extension| !extension.states.is_empty())
        else {
            return &self.states;
        };
        let mut merged = extension
            .schema()
            .map(|schema| schema.defaults(controller))
            .unwrap_or_default();
        for (key, value) in settings {
            merged.insert(key.to_owned(), value.to_owned());
        }
        extension
            .states
            .iter()
            .find(|alternative| {
                parse_visible_when(&alternative.when)
                    .is_ok_and(|clauses| clauses_hold(&clauses, &merged))
            })
            .map_or(&self.states, |alternative| &alternative.states)
    }

    /// The face contract of the action's native face on `controller` with
    /// `settings`: the first `x-myxstream.faces`
    /// entry for that controller whose `visibleWhen` holds, `None` when the
    /// action declares none (the editor then shows the full L1 set).
    #[must_use]
    pub fn face_contract(
        &self,
        controller: Controller,
        settings: &Settings,
    ) -> Option<&FaceContract> {
        let extension = self.extension.as_ref()?;
        let mut merged = None;
        extension.faces.iter().find(|face| {
            face.controller == controller
                && face.visible_when.as_deref().is_none_or(|expression| {
                    // Conditions see the schema defaults under the stored settings.
                    let merged = merged.get_or_insert_with(|| {
                        let mut defaults = extension
                            .schema()
                            .map(|schema| schema.defaults(controller))
                            .unwrap_or_default();
                        for (key, value) in settings {
                            defaults.insert(key.to_owned(), value.to_owned());
                        }
                        defaults
                    });
                    parse_visible_when(expression)
                        .is_ok_and(|clauses| clauses_hold(&clauses, merged))
                })
        })
    }
}

/// One `x-myxstream.states` alternative: the state list an
/// action presents while `when`, in the `visibleWhen` grammar, holds.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StateAlternative {
    /// The condition over the action's settings.
    pub when: String,
    /// The states, 1 to 3.
    pub states: Vec<StateDefaults>,
}

/// What a native face reads of a state's L1 appearance.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FaceRead {
    /// The state's Title.
    Title,
    /// The Show title toggle.
    ShowTitle,
    /// The state's image.
    Image,
    /// The title font, ink and emphasis controls. Position and size stay
    /// owned by the native face.
    TitleStyle,
    /// The stored title size as a cap below the face's own design size.
    TitleSize,
}

/// One `x-myxstream.faces` entry: the L1 fields the action's
/// native face reads on `controller`, while `visibleWhen` holds.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct FaceContract {
    /// The controller the face is drawn on.
    pub controller: Controller,
    /// An optional condition in the `visibleWhen` grammar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible_when: Option<String>,
    /// The L1 fields the face reads, each at most once.
    pub reads: Vec<FaceRead>,
}

/// Default presentation for one action state.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct StateDefaults {
    /// Default state image/glyph.
    pub image: String,
    /// Optional state name.
    #[serde(default)]
    pub name: String,
    /// Protocol fields retained for the provider.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Dial encoder layout and trigger labels.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EncoderManifest {
    /// Feedback layout id.
    #[serde(default, rename = "layout")]
    pub layout: String,
    /// Stack/ring colour.
    #[serde(default)]
    pub stack_color: String,
    /// Trigger labels.
    #[serde(default)]
    pub trigger_description: TriggerDescriptions,
    /// Protocol fields retained for the provider.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Dial trigger descriptions.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct TriggerDescriptions {
    #[serde(default)]
    pub rotate: Option<String>,
    #[serde(default)]
    pub push: Option<String>,
    #[serde(default)]
    pub touch: Option<String>,
    #[serde(default)]
    pub long_touch: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Built-in action settings, gesture, and container declarations.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionExtension {
    /// Container families that may include this action.
    #[serde(default)]
    pub containers: Vec<ContainerAcceptance>,
    /// Whether a contained action may be run to either of its named states.
    #[serde(default)]
    pub set_state: bool,
    /// `terminalLast`: the action ends the run whatever its settings, so a
    /// `terminalLast` container holds it only as the last action.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub terminal_last: bool,
    /// `terminalLastPage`: a `terminalLast` action that leaves the page; its
    /// refusal reads as a page action's.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub terminal_last_page: bool,
    /// `terminalLastOperations`: the values of the action's `operation`
    /// setting that end the run, for an action that does so only for some.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terminal_last_operations: Vec<String>,
    /// Required-input key used for unconfigured detection.
    #[serde(default)]
    pub unconfigured_field: Option<String>,
    /// Initial authored title. Absence uses the action name; an empty value
    /// deliberately creates an untitled control.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_title: Option<String>,
    /// Placeholder shown while an action with an empty default title is
    /// being authored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_placeholder: Option<String>,
    /// Exact settings-form field objects. Parse with [`crate::schema::Schema`].
    #[serde(default)]
    pub settings: Vec<Value>,
    /// Built-in gesture choices.
    #[serde(default)]
    pub gestures: GestureChoices,
    /// Container child editor/validation grammar.
    #[serde(default)]
    pub children: Option<Children>,
    /// Provider-owned state and editor-frame text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation: Option<ActionPresentation>,
    /// Setting-dependent state lists.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub states: Vec<StateAlternative>,
    /// The fields each native face reads.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub faces: Vec<FaceContract>,
    /// The key uses the text face's own fill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_face_field: Option<crate::presentation::KeyFaceField>,
    /// The drawing a Wheel gives this member, when it differs from a card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wheel_face: Option<crate::presentation::WheelFace>,
    /// Future built-in metadata retained without changing the shared grammar.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl ActionExtension {
    /// This action's terminal-last declaration, for [`terminal_last_action`].
    #[must_use]
    pub fn terminal_last(&self) -> TerminalLastDeclaration<'_, String> {
        TerminalLastDeclaration {
            action: self.terminal_last,
            page: self.terminal_last_page,
            operations: &self.terminal_last_operations,
        }
    }

    /// Parses this extension's settings schema.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Schema`] when a field does not follow the settings grammar.
    pub fn schema(&self) -> Result<Schema, Error> {
        // clone: the schema retains an independent exact raw-field projection.
        Schema::parse(self.settings.clone())
    }

    /// Validates schema controller scopes, gestures, and child limits.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Manifest`] or [`Error::Schema`] for invalid extension data.
    pub fn validate(&self, controllers: &[Controller]) -> Result<(), Error> {
        let schema = self.schema()?;
        let valid_title = |text: &str, empty: bool| {
            (empty || !text.is_empty())
                && text.chars().count() <= 128
                && !text.chars().any(char::is_control)
        };
        if self
            .default_title
            .as_deref()
            .is_some_and(|title| !valid_title(title, true))
            || self
                .title_placeholder
                .as_deref()
                .is_some_and(|placeholder| !valid_title(placeholder, false))
            || self.title_placeholder.is_some() && self.default_title.as_deref() != Some("")
        {
            return Err(Error::Manifest("action title defaults are invalid".into()));
        }
        if schema.fields().iter().any(|field| {
            field
                .controller
                .is_some_and(|controller| !controllers.contains(&controller))
        }) {
            return Err(Error::Manifest(
                "schema field names a controller the action lacks".into(),
            ));
        }
        self.gestures.validate()?;
        if (!self.gestures.double.is_empty() || !self.gestures.hold.is_empty())
            && !controllers.contains(&Controller::Keypad)
        {
            return Err(Error::Manifest("gesture choices require Keypad".into()));
        }
        if let Some(children) = &self.children {
            children.validate()?;
        }
        if let Some(presentation) = &self.presentation {
            presentation.validate()?;
        }
        let stored = |key: &str| {
            schema
                .fields()
                .iter()
                .any(|field| field.key.as_deref() == Some(key))
        };
        let condition = |expression: &str| {
            let clauses = parse_visible_when(expression)?;
            if clauses.iter().all(|clause| stored(&clause.key)) {
                Ok(())
            } else {
                Err(Error::Manifest("condition names an unknown setting".into()))
            }
        };
        // The built-in catalogue carries at most four alternatives of one to
        // three states, so a manifest past that is refused here
        // rather than failing to encode the catalogue.
        if self.states.len() > MAX_STATE_ALTERNATIVES {
            return Err(Error::Manifest("too many state alternatives".into()));
        }
        for alternative in &self.states {
            condition(&alternative.when)?;
            if alternative.states.is_empty()
                || alternative.states.len() > MAX_ALTERNATIVE_STATES
                || alternative
                    .states
                    .iter()
                    .any(|state| state.image.is_empty())
            {
                return Err(Error::Manifest("state alternative is invalid".into()));
            }
        }
        for face in &self.faces {
            if !controllers.contains(&face.controller) || has_duplicates(&face.reads) {
                return Err(Error::Manifest("face contract is invalid".into()));
            }
            if let Some(expression) = &face.visible_when {
                condition(expression)?;
            }
        }
        if !self.terminal_last().holds(&schema) {
            return Err(Error::Manifest(
                "terminal-last declaration is invalid".into(),
            ));
        }
        Ok(())
    }
}

/// Provider-owned text rendered by the shared action editor frame.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionPresentation {
    /// One state-condition template per declared state.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub state_when: Vec<String>,
    /// Optional note shown while editing the Press action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub press_note: Option<String>,
    /// Optional note shown while editing the Hold action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold_note: Option<String>,
}

impl ActionPresentation {
    fn validate(&self) -> Result<(), Error> {
        if self.state_when.iter().any(String::is_empty)
            || self.press_note.as_ref().is_some_and(String::is_empty)
            || self.hold_note.as_ref().is_some_and(String::is_empty)
        {
            return Err(Error::Manifest(
                "presentation text must not be empty".into(),
            ));
        }
        Ok(())
    }
}

/// Container acceptance marker.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ContainerAcceptance {
    MultiAction,
    KeyLogic,
    DialStack,
    ActionWheel,
    ActionTrigger,
}

/// Choices an action offers on Double press and Hold rows.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct GestureChoices {
    /// Double-press choices.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub double: Vec<GestureChoice>,
    /// Hold choices.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hold: Vec<GestureChoice>,
}

impl GestureChoices {
    /// Validates choice counts, ids, and symmetric setting patches.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Manifest`] for an invalid gesture choice.
    pub fn validate(&self) -> Result<(), Error> {
        validate_gesture_slot(&self.double)?;
        validate_gesture_slot(&self.hold)
    }
}

/// A behaviour choice that patches the Press action's settings.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GestureChoice {
    /// Stable choice id.
    pub id: String,
    /// User-visible label.
    pub label: String,
    /// Settings patch when selected.
    pub settings: Settings,
    /// Same-key patch when cleared.
    pub clear: Settings,
}

/// A container's child list, field, and provider-rule declaration.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Children {
    /// Child collection semantics and labels.
    pub kind: ChildrenKind,
    /// Catalogue acceptance marker.
    pub accepts: ContainerAcceptance,
    /// Child controller family.
    pub controller: Controller,
    /// Minimum child count.
    pub min: usize,
    /// Maximum child count.
    pub max: usize,
    /// Extra allowed action identities.
    #[serde(default, rename = "extra")]
    pub extra_actions: Vec<ActionUuid>,
    /// Excluded action identities.
    #[serde(default)]
    pub exclude: Vec<ActionUuid>,
    /// Optional slot selector.
    #[serde(default)]
    pub slots: Option<ChildSelector>,
    /// Optional list/state selector.
    #[serde(default)]
    pub lists: Option<ChildSelector>,
    /// Whether per-child delay fields are rendered.
    #[serde(default)]
    pub delays: bool,
    /// Inclusive total delay budget.
    #[serde(default)]
    pub delay_budget_ms: Option<u32>,
    /// Editor button text.
    pub edit_label: String,
    /// Structured editor title.
    pub dialog_title: String,
    /// Validation rules implemented by the provider.
    #[serde(default)]
    pub rules: Vec<ChildrenRule>,
    /// Future built-in metadata retained as data.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Children {
    /// Validates provider-neutral child cardinality and metadata.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Manifest`] for invalid limits, delays, or duplicate rules.
    pub fn validate(&self) -> Result<(), Error> {
        if self.min > self.max
            || self.max > 64
            || self.edit_label.is_empty()
            || self.dialog_title.is_empty()
        {
            return Err(Error::Manifest("children declaration is invalid".into()));
        }
        if self.delay_budget_ms.is_some() && !self.delays {
            return Err(Error::Manifest(
                "children delay budget requires delay fields".into(),
            ));
        }
        if has_duplicates(&self.rules) {
            return Err(Error::Manifest("children rules are duplicated".into()));
        }
        if self.kind == ChildrenKind::Bank
            && (self.delays || self.lists.is_some() || self.slots.is_some())
        {
            // A bank bounds `dial_bank.members`, which are not container
            // children and so carry no `container`.
            return Err(Error::Manifest(
                "a bank declaration owns no container members".into(),
            ));
        }
        if self.extra.contains_key("starter") {
            return Err(Error::Manifest(
                "children starter declarations are retired".into(),
            ));
        }
        Ok(())
    }
}

/// Container collection semantics.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ChildrenKind {
    Sequence,
    Bank,
    Composition,
}

/// A container's `slots` or `lists` declaration: the label and the options a
/// child's `container.slot` or `container.list` may take.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChildSelector {
    /// Field label in the child form.
    pub label: String,
    /// The declared values, with their labels.
    pub options: Vec<OptionItem>,
}

/// A provider-side container invariant.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ChildrenRule {
    TerminalLast,
    WaitBudget,
    MuteToggleOnly,
    PerList,
    UniqueSlots,
    KnownProfile,
}

/// The settings key whose stored value `terminalLastOperations` names.
pub const TERMINAL_LAST_OPERATION_KEY: &str = "operation";

/// What a built-in action declares about ending a run
/// (`terminalLast`), read from its manifest's `x-myxstream` block or from its
/// `action.catalog` row. `S` is the text type of the holder.
#[derive(Debug)]
pub struct TerminalLastDeclaration<'a, S> {
    /// `terminalLast`: every run of the action ends the sequence.
    pub action: bool,
    /// `terminalLastPage`: a `terminalLast` action that leaves the page.
    pub page: bool,
    /// `terminalLastOperations`: the `operation` values that end the
    /// sequence, for an action that ends it only for some.
    pub operations: &'a [S],
}

// A borrowed view, copyable whatever its text type.
impl<S> Clone for TerminalLastDeclaration<'_, S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S> Copy for TerminalLastDeclaration<'_, S> {}

impl<S: AsRef<str>> TerminalLastDeclaration<'_, S> {
    /// Whether the declaration is well formed against the action's schema:
    /// `terminalLastPage` only beside `terminalLast`, operations only without
    /// it, each operation once and each a fixed option of the stored
    /// `operation` field.
    #[must_use]
    pub fn holds(&self, schema: &Schema) -> bool {
        let operations = self.operations;
        if self.page && !self.action || self.action && !operations.is_empty() {
            return false;
        }
        operations.iter().enumerate().all(|(index, operation)| {
            let operation = operation.as_ref();
            !operations
                .iter()
                .skip(index.saturating_add(1))
                .any(|other| other.as_ref() == operation)
                && terminal_last_operation_label(schema, operation).is_some()
        })
    }
}

/// Why a contained action must be the last of its sequence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TerminalLastAction {
    /// A `terminalLastPage` action: it leaves the page.
    Page,
    /// A `terminalLast` action: it ends the run whatever its settings.
    Action,
    /// One of its `terminalLastOperations`.
    Operation,
}

/// The one terminal-last predicate (`terminalLast`). The provider's
/// validator and authoring clients resolve the contained action through
/// their catalogue and pass its declaration and stored `operation` value.
#[must_use]
pub fn terminal_last_action<S: AsRef<str>>(
    declaration: TerminalLastDeclaration<'_, S>,
    operation: Option<&str>,
) -> Option<TerminalLastAction> {
    if declaration.page {
        return Some(TerminalLastAction::Page);
    }
    if declaration.action {
        return Some(TerminalLastAction::Action);
    }
    let operation = operation?;
    declaration
        .operations
        .iter()
        .any(|declared| declared.as_ref() == operation)
        .then_some(TerminalLastAction::Operation)
}

/// The option label of `operation` in the schema's stored `operation`
/// field: the subject of an operation-scoped refusal (`Lock must be the last
/// action.`).
#[must_use]
pub fn terminal_last_operation_label<'a>(schema: &'a Schema, operation: &str) -> Option<&'a str> {
    schema
        .fields()
        .iter()
        .find(|field| {
            field.is_stored() && field.key.as_deref() == Some(TERMINAL_LAST_OPERATION_KEY)
        })?
        .options
        .iter()
        .find(|option| option.value.as_str() == Some(operation))
        .map(|option| option.label.as_str())
}

const fn default_true() -> bool {
    true
}

fn default_controllers() -> Vec<Controller> {
    vec![Controller::Keypad]
}

fn validate_gesture_slot(choices: &[GestureChoice]) -> Result<(), Error> {
    if choices.len() > 8 {
        return Err(Error::Manifest("too many gesture choices".into()));
    }
    let mut ids = HashSet::new();
    for choice in choices {
        if !is_gesture_id(&choice.id)
            || choice.label.is_empty()
            || !ids.insert(choice.id.as_str())
            || choice.settings.is_empty()
            || choice.settings.keys().any(|key| key.starts_with('$'))
            || choice.settings.len() != choice.clear.len()
            || choice
                .settings
                .keys()
                .any(|key| !choice.clear.contains_key(key))
        {
            return Err(Error::Manifest("gesture choice is invalid".into()));
        }
    }
    Ok(())
}

fn is_gesture_id(value: &str) -> bool {
    (1..=32).contains(&value.len())
        && value.bytes().enumerate().all(|(index, byte)| {
            byte.is_ascii_alphabetic() || index > 0 && byte.is_ascii_alphanumeric()
        })
        && value.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
}

fn has_duplicates<T: Eq + std::hash::Hash + Copy>(values: &[T]) -> bool {
    let mut seen = HashSet::new();
    values.iter().any(|value| !seen.insert(*value))
}
