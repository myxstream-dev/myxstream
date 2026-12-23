//! The one action catalogue and `action.catalog`.
//!
//! Built-in actions carry the full settings schema; plugin actions
//! carry manifest data and never a schema. The
//! members marked *verbatim* (`containers`, `settings`,
//! `children`, `gestures`) are built-in manifest data, byte-exact: they are
//! held as the manifest wrote them and admitted by parsing them with the
//! shared `myxstream-actions` types ([`Schema::parse`],
//! [`Children::validate`], [`GestureChoices::validate`],
//! [`ContainerAcceptance`]), never as wire enums.

use std::cmp::Ordering;

use myxstream_actions::manifest::{Children, FaceRead, GestureChoices, TerminalLastDeclaration};
use myxstream_actions::schema::Schema;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::values::{
    Checked, Containers, Controllers, PluginIcon, Rules, ascii_token, rule, strictly_increasing,
    unique_by,
};
use crate::codec::reject;
use crate::dto::audio::method;
use crate::dto::deck::common::{NonEmptyExternalText, TriggerDescriptions};
use crate::error::Reason;
use crate::types::{
    ActionUuid, BoundedVec, ColorOrTheme, Controller, ExternalText, Glyph, Id, Int, JsonObject,
    PackageId, Revision, Text, ValueError, non_null, nullable, rules, string_wire_type,
};

#[cfg(doc)]
use myxstream_actions::manifest::ContainerAcceptance;

/// The encoded-byte cap of a [`PluginProvider`]: 320 KiB.
pub const PLUGIN_PROVIDER_MAX_BYTES: usize = 327_680;

/// The encoded-byte cap of the [`BuiltinProvider`]: 1 MiB (a
/// build-time constant, so deckd fails to start rather than exceed it).
pub const BUILTIN_PROVIDER_MAX_BYTES: usize = 1_048_576;

/// The encoded-byte cap of one built-in action's `settings`: 64 KiB.
pub const SETTINGS_SCHEMA_MAX_BYTES: usize = 65_536;

/// Fields per built-in settings schema.
pub const MAX_SCHEMA_FIELDS: usize = 64;

/// Installed plugin providers per catalogue.
pub const MAX_PLUGIN_PROVIDERS: usize = 256;

/// A category id, `[a-z]{1,32}`, unique in the catalog.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct CategoryId(String);

impl CategoryId {
    /// The id, if it matches the grammar.
    ///
    /// # Errors
    ///
    /// Returns `too_short`, `too_long` or `bad_format`.
    pub fn new(id: impl Into<String>) -> Result<Self, ValueError> {
        let id = id.into();
        ascii_token(&id, 32, |byte| byte.is_ascii_lowercase())?;
        Ok(Self(id))
    }

    /// The id.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

string_wire_type!(CategoryId);

/// A category's key palette role.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CategoryRole {
    /// Red.
    Red,
    /// Green.
    Green,
    /// Blue.
    Blue,
    /// Cyan.
    Cyan,
    /// Magenta.
    Magenta,
    /// Yellow.
    Yellow,
    /// Orange.
    Orange,
    /// Navigation.
    Nav,
}

/// `Category`: one built-in category.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Category {
    /// The id.
    pub id: CategoryId,
    /// The display name.
    pub name: Text<64>,
    /// The category glyph.
    pub icon: Glyph,
    /// Sort order, 0…10000.
    pub order: Int<0, 10_000>,
    /// Key palette role.
    pub role: CategoryRole,
}

/// One state rail row of a built-in action.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BuiltinState {
    /// The state glyph.
    pub image: Glyph,
    /// The state name.
    pub name: Text<64>,
}

/// A built-in action's `settings`: the field objects verbatim
/// (≤ 64 fields, ≤ 64 KiB compact), admitted by
/// `myxstream_actions::schema::Schema::parse`.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingsSchema {
    fields: Vec<JsonObject<SETTINGS_SCHEMA_MAX_BYTES>>,
    schema: Schema,
}

impl SettingsSchema {
    /// The schema of `fields`, if it fits and parses.
    ///
    /// # Errors
    ///
    /// Returns `too_many` past 64 fields, `too_long` past 64 KiB and
    /// `bad_format` when `Schema::parse` refuses it.
    pub fn new(fields: Vec<JsonObject<SETTINGS_SCHEMA_MAX_BYTES>>) -> Result<Self, ValueError> {
        let fields = BoundedVec::<_, 0, MAX_SCHEMA_FIELDS>::new(fields)?.into_vec();
        Self::admit(fields).map_err(ValueError::new)
    }

    fn admit(fields: Vec<JsonObject<SETTINGS_SCHEMA_MAX_BYTES>>) -> Result<Self, Reason> {
        // `[`, `]` and a comma between fields, as the encoder writes them.
        let encoded = fields
            .iter()
            .map(JsonObject::encoded_len)
            .sum::<usize>()
            .saturating_add(fields.len().saturating_sub(1))
            .saturating_add(2);
        if encoded > SETTINGS_SCHEMA_MAX_BYTES {
            return Err(Reason::TooLong);
        }
        let raw = fields.iter().map(JsonObject::to_serde_value).collect();
        let schema = Schema::parse(raw).map_err(|_| Reason::BadFormat)?;
        Ok(Self { fields, schema })
    }

    /// The raw field objects, verbatim.
    #[must_use]
    pub fn fields(&self) -> &[JsonObject<SETTINGS_SCHEMA_MAX_BYTES>] {
        &self.fields
    }

    /// The parsed schema.
    #[must_use]
    pub const fn schema(&self) -> &Schema {
        &self.schema
    }

    /// Whether `key` names a stored field.
    #[must_use]
    pub fn stores(&self, key: &str) -> bool {
        self.schema
            .fields()
            .iter()
            .any(|field| field.is_stored() && field.key.as_deref() == Some(key))
    }
}

impl Serialize for SettingsSchema {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.fields.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SettingsSchema {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let fields =
            BoundedVec::<JsonObject<SETTINGS_SCHEMA_MAX_BYTES>, 0, MAX_SCHEMA_FIELDS>::deserialize(
                deserializer,
            )?;
        Self::admit(fields.into_vec()).map_err(reject)
    }
}

/// A container action's `children`: the manifest object verbatim,
/// admitted by parsing and validating it as `myxstream_actions` `Children`.
#[derive(Clone, Debug, PartialEq)]
pub struct ChildrenSpec {
    raw: JsonObject,
    children: Children,
}

impl ChildrenSpec {
    /// The declaration in `raw`, if it parses and validates.
    ///
    /// # Errors
    ///
    /// Returns `bad_format`.
    pub fn new(raw: JsonObject) -> Result<Self, ValueError> {
        Self::admit(raw).map_err(ValueError::new)
    }

    fn admit(raw: JsonObject) -> Result<Self, Reason> {
        let children: Children =
            serde_json::from_value(raw.to_serde_value()).map_err(|_| Reason::BadFormat)?;
        children.validate().map_err(|_| Reason::BadFormat)?;
        Ok(Self { raw, children })
    }

    /// The object, verbatim.
    #[must_use]
    pub const fn raw(&self) -> &JsonObject {
        &self.raw
    }

    /// The parsed declaration.
    #[must_use]
    pub const fn children(&self) -> &Children {
        &self.children
    }
}

impl Serialize for ChildrenSpec {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.raw.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ChildrenSpec {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::admit(JsonObject::deserialize(deserializer)?).map_err(reject)
    }
}

/// A built-in action's `gestures`, `{double?, hold?}` of `GestureChoice`
/// (≤ 8 each): the manifest object verbatim, admitted by parsing
/// and validating it as `myxstream_actions` `GestureChoices`.
#[derive(Clone, Debug, PartialEq)]
pub struct GestureSpec {
    raw: JsonObject,
    choices: GestureChoices,
}

impl GestureSpec {
    /// The choices in `raw`, if they parse and validate.
    ///
    /// # Errors
    ///
    /// Returns `bad_format`.
    pub fn new(raw: JsonObject) -> Result<Self, ValueError> {
        Self::admit(raw).map_err(ValueError::new)
    }

    fn admit(raw: JsonObject) -> Result<Self, Reason> {
        let choices: GestureChoices =
            serde_json::from_value(raw.to_serde_value()).map_err(|_| Reason::BadFormat)?;
        choices.validate().map_err(|_| Reason::BadFormat)?;
        Ok(Self { raw, choices })
    }

    /// The object, verbatim.
    #[must_use]
    pub const fn raw(&self) -> &JsonObject {
        &self.raw
    }

    /// The parsed choices.
    #[must_use]
    pub const fn choices(&self) -> &GestureChoices {
        &self.choices
    }
}

impl Serialize for GestureSpec {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.raw.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for GestureSpec {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::admit(JsonObject::deserialize(deserializer)?).map_err(reject)
    }
}

/// A built-in encoder layout reference: `""` or `$[A-Z][0-9]`.
#[derive(Clone, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct LayoutRef(String);

impl LayoutRef {
    /// The reference, if it is `""` or `$` + an uppercase letter + a digit.
    ///
    /// # Errors
    ///
    /// Returns `bad_format`.
    pub fn new(text: impl Into<String>) -> Result<Self, ValueError> {
        let text = text.into();
        let valid = text.is_empty()
            || matches!(text.as_bytes(), [b'$', letter, digit]
                if letter.is_ascii_uppercase() && digit.is_ascii_digit());
        if valid {
            Ok(Self(text))
        } else {
            Err(ValueError::new(Reason::BadFormat))
        }
    }

    /// The reference.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

string_wire_type!(LayoutRef);

/// A built-in trigger description, `Text(64)`.
pub type BuiltinTrigger = Text<64>;

/// Built-in trigger descriptions, `{rotate?, push?, touch?, longTouch?}`:
/// each optional, never `null`.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuiltinTriggers {
    /// What rotating does.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub rotate: Option<BuiltinTrigger>,
    /// What pushing does.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub push: Option<BuiltinTrigger>,
    /// What touching does.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub touch: Option<BuiltinTrigger>,
    /// What a long touch does.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub long_touch: Option<BuiltinTrigger>,
}

/// A built-in action's dial declaration.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuiltinEncoder {
    /// The feedback layout.
    pub layout: LayoutRef,
    /// The stack colour, `""` to follow the theme.
    pub stack_color: ColorOrTheme,
    /// Trigger descriptions.
    pub triggers: BuiltinTriggers,
}

/// Manifest editor-frame text: one `{target}`
/// template per state and optional Press/Hold notes.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Presentation {
    /// One template per state (as many as `states`).
    pub state_when: BoundedVec<Text<256>, 0, 2>,
    /// A note shown while editing the Press action.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub press_note: Option<Text<1024>>,
    /// A note shown while editing the Hold action.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub hold_note: Option<Text<1024>>,
}

/// One setting-dependent state list of a built-in action
/// (`x-myxstream.states`): the states it presents
/// while `when`, in the `visibleWhen` grammar, holds.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BuiltinStateAlternative {
    /// The condition over the action's settings.
    pub when: Text<512, { rules::NON_EMPTY }>,
    /// The state rail rows while it holds (1…3).
    pub states: BoundedVec<BuiltinState, 1, 3>,
}

/// What a built-in action's native face reads on one controller
/// (`x-myxstream.faces`).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuiltinFace {
    /// The controller the face is drawn on.
    pub controller: Controller,
    /// An optional condition in the `visibleWhen` grammar.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub visible_when: Option<Text<512, { rules::NON_EMPTY }>>,
    /// The L1 fields the face reads (`title`, `showTitle`, `image`,
    /// `titleStyle`, `titleSize`), each at most once.
    pub reads: BoundedVec<FaceRead, 0, 5>,
}

/// `BuiltinAction`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is one boolean built-in manifest attribute carried verbatim; \
              `hints_hold` refuses `terminalLastPage` without `terminalLast`"
)]
pub struct BuiltinAction {
    /// The action, unique in the catalog.
    pub uuid: ActionUuid,
    /// The name, non-empty.
    pub name: Text<128, { rules::NON_EMPTY }>,
    /// Its category's id.
    pub category: CategoryId,
    /// Manifest `Tooltip`, may be empty.
    pub description: Text<1024>,
    /// The action glyph.
    pub icon: Glyph,
    /// Its controllers (1…2, unique); `Neo` for the built-in Infobar
    /// action.
    pub controllers: Controllers<1, false, true>,
    /// State rail rows (1…3).
    pub states: BoundedVec<BuiltinState, 1, 3>,
    /// Whether containers may offer it.
    pub supported_in_multi_actions: bool,
    /// Whether a container may select a state of this built-in action.
    #[serde(default, skip_serializing_if = "is_false")]
    pub set_state: bool,
    /// `x-myxstream.terminalLast`: a container with the `terminalLast` rule
    /// holds it only as the last action of a sequence.
    #[serde(default, skip_serializing_if = "is_false")]
    pub terminal_last: bool,
    /// `x-myxstream.terminalLastPage`: a `terminalLast` page action.
    #[serde(default, skip_serializing_if = "is_false")]
    pub terminal_last_page: bool,
    /// `x-myxstream.terminalLastOperations`: the `operation` values that make
    /// it terminal (0…8, unique, each a fixed `operation` option).
    #[serde(default, skip_serializing_if = "no_operations")]
    pub terminal_last_operations: BoundedVec<TerminalOperation, 0, 8>,
    /// `VisibleInActionsList`.
    pub visible: bool,
    /// Containers that may hold it, verbatim.
    pub containers: Containers,
    /// Search aliases (≤ 16).
    pub aliases: BoundedVec<Text<64>, 0, 16>,
    /// The L3 settings schema, verbatim.
    pub settings: SettingsSchema,
    /// Container child grammar, verbatim.
    #[serde(deserialize_with = "nullable")]
    pub children: Option<ChildrenSpec>,
    /// Gesture choices, verbatim.
    pub gestures: GestureSpec,
    /// Dial declaration.
    #[serde(deserialize_with = "nullable")]
    pub encoder: Option<BuiltinEncoder>,
    /// The key uses the text face's own fill.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub key_face_field: Option<myxstream_actions::presentation::KeyFaceField>,
    /// The drawing a Wheel gives this member, when it differs from a card.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub wheel_face: Option<myxstream_actions::presentation::WheelFace>,
    /// Editor-frame text.
    #[serde(deserialize_with = "nullable")]
    pub presentation: Option<Presentation>,
    /// The stored field whose emptiness marks the control unconfigured.
    #[serde(deserialize_with = "nullable")]
    pub unconfigured_field: Option<Text<48>>,
    /// Initial authored title; absence means the action name.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub default_title: Option<Text<128>>,
    /// Empty-title editor placeholder supplied by the manifest.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub title_placeholder: Option<Text<128, { rules::NON_EMPTY }>>,
    /// Setting-dependent state lists, first match wins; none holding means
    /// `states` (0…4).
    pub state_alternatives: BoundedVec<BuiltinStateAlternative, 0, 4>,
    /// Native-face contracts, per controller (0…3).
    pub faces: BoundedVec<BuiltinFace, 0, 3>,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires a shared-reference predicate"
)]
const fn is_false(value: &bool) -> bool {
    !*value
}

/// One `terminalLastOperations` value: an `operation` option value.
pub type TerminalOperation = Text<64, { rules::NON_EMPTY }>;

fn no_operations(operations: &BoundedVec<TerminalOperation, 0, 8>) -> bool {
    operations.as_slice().is_empty()
}

impl BuiltinAction {
    /// This action's terminal-last declaration, for
    /// [`myxstream_actions::manifest::terminal_last_action`].
    #[must_use]
    pub fn terminal_last(&self) -> TerminalLastDeclaration<'_, TerminalOperation> {
        TerminalLastDeclaration {
            action: self.terminal_last,
            page: self.terminal_last_page,
            operations: self.terminal_last_operations.as_slice(),
        }
    }

    /// Whether the state and face hints are well formed: every condition
    /// parses, names a stored setting, and every face names one of the
    /// action's controllers and reads each field once.
    fn hints_hold(&self) -> bool {
        if self.title_placeholder.is_some()
            && self.default_title.as_ref().map(Text::as_str) != Some("")
        {
            return false;
        }
        let condition = |expression: &str| {
            myxstream_actions::schema::parse_visible_when(expression).is_ok_and(|clauses| {
                clauses
                    .iter()
                    .all(|clause| self.settings.stores(&clause.key))
            })
        };
        self.terminal_last().holds(self.settings.schema())
            && self
                .state_alternatives
                .as_slice()
                .iter()
                .all(|alternative| condition(alternative.when.as_str()))
            && self.faces.as_slice().iter().all(|face| {
                let reads = face.reads.as_slice();
                self.controllers.as_slice().contains(&face.controller)
                    && reads.iter().enumerate().all(|(index, read)| {
                        !reads.iter().skip(index + 1).any(|other| other == read)
                    })
                    && face
                        .visible_when
                        .as_ref()
                        .is_none_or(|expression| condition(expression.as_str()))
            })
    }
}

/// The members of the [`BuiltinProvider`].
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct BuiltinProviderFields {
    /// The built-in provider's package identity.
    pub plugin: PackageId,
    /// Its display name.
    pub name: Text<128>,
    /// Categories (1…32), unique by `id`.
    pub categories: BoundedVec<Category, 1, 32>,
    /// Actions (1…256), unique by `uuid`.
    pub actions: BoundedVec<BuiltinAction, 1, 256>,
}

impl Rules for BuiltinProviderFields {
    fn check(&self) -> Result<(), Reason> {
        let categories = self.categories.as_slice();
        let actions = self.actions.as_slice();
        rule(
            unique_by(categories, |first, second| first.id.cmp(&second.id))
                && unique_by(actions, |first, second| first.uuid.cmp(&second.uuid)),
            Reason::Duplicate,
        )?;
        let consistent = actions.iter().all(|action| {
            categories
                .iter()
                .any(|category| category.id == action.category)
                && action.presentation.as_ref().is_none_or(|presentation| {
                    presentation.state_when.as_slice().len() == action.states.as_slice().len()
                })
                && action
                    .unconfigured_field
                    .as_ref()
                    .is_none_or(|field| action.settings.stores(field.as_str()))
                && action.hints_hold()
        });
        rule(consistent, Reason::BadFormat)
    }
}

/// `BuiltinProvider`: constant for the life of a deckd
/// process; every action's category exists, `presentation.stateWhen` has
/// one row per state and `unconfiguredField` names a stored field; encoded
/// size ≤ 1 MiB.
pub type BuiltinProvider = Checked<BuiltinProviderFields, BUILTIN_PROVIDER_MAX_BYTES>;

/// One state rail label of a plugin action (`null` → "State n").
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PluginActionState {
    /// The manifest state `Name`.
    #[serde(deserialize_with = "nullable")]
    pub name: Option<ExternalText<64>>,
}

/// A plugin action's dial declaration.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginEncoder {
    /// The feedback layout (manifest value).
    pub layout: ExternalText<512>,
    /// Trigger descriptions (`ExternalText(256)`, the type of
    /// `LiveSlot.dial.triggers`).
    pub trigger_description: TriggerDescriptions,
}

/// `PluginAction`: manifest data, never a schema.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the manifest flags and derived inspector availability are independent wire fields"
)]
#[serde(rename_all = "camelCase")]
pub struct PluginAction {
    /// The action, unique in the provider.
    pub uuid: ActionUuid,
    /// The name.
    pub name: NonEmptyExternalText<128>,
    /// Action icon thumbnail for the library.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub icon: Option<PluginIcon>,
    /// Manifest `Tooltip`.
    #[serde(deserialize_with = "nullable")]
    pub tooltip: Option<ExternalText<256>>,
    /// Admitted controllers only (1…2, sorted, unique).
    pub controllers: Controllers<1, true>,
    /// State rail labels (1…16).
    pub states: BoundedVec<PluginActionState, 1, 16>,
    /// Whether the manifest permits this action inside a host container.
    pub supported_in_multi_actions: bool,
    /// Whether an effective PI path resolves.
    pub property_inspector: bool,
    /// L1 title enablement.
    pub user_title_enabled: bool,
    /// L2 automatic-state enablement.
    pub disable_automatic_states: bool,
    /// Dial declaration.
    #[serde(deserialize_with = "nullable")]
    pub encoder: Option<PluginEncoder>,
}

/// The members of a [`PluginProvider`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginProviderFields {
    /// The manifest `UUID`; the persisted `action.plugin`.
    pub plugin: PackageId,
    /// The installation.
    pub installation_id: Id,
    /// The installed version.
    pub version: ExternalText<128>,
    /// The plugin group label.
    pub name: NonEmptyExternalText<128>,
    /// Manifest `Category`, else `name`.
    pub category: NonEmptyExternalText<128>,
    /// Manifest `Description`.
    #[serde(deserialize_with = "nullable")]
    pub description: Option<ExternalText<256>>,
    /// The plugin icon.
    #[serde(deserialize_with = "nullable")]
    pub icon: Option<PluginIcon>,
    /// The category icon.
    #[serde(deserialize_with = "nullable")]
    pub category_icon: Option<PluginIcon>,
    /// Admitted actions (1…64), by `uuid`.
    pub actions: BoundedVec<PluginAction, 1, 64>,
}

impl Rules for PluginProviderFields {
    fn check(&self) -> Result<(), Reason> {
        rule(
            strictly_increasing(self.actions.as_slice(), |first, second| {
                first.uuid.cmp(&second.uuid)
            }),
            Reason::BadFormat,
        )
    }
}

/// `PluginProvider`: one per installed
/// installation with an admitted action; actions sorted and unique by
/// `uuid`; encoded size ≤ 320 KiB.
pub type PluginProvider = Checked<PluginProviderFields, PLUGIN_PROVIDER_MAX_BYTES>;

/// The members of the [`ActionCatalog`].
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ActionCatalogFields {
    /// The stream revision.
    pub revision: Revision,
    /// The built-in provider.
    pub builtin: BuiltinProvider,
    /// Plugin providers (≤ 32), by (`plugin`, `installationId`).
    pub plugins: BoundedVec<PluginProvider, 0, MAX_PLUGIN_PROVIDERS>,
}

fn compare_providers(first: &PluginProvider, second: &PluginProvider) -> Ordering {
    let (first, second) = (first.get(), second.get());
    first
        .plugin
        .cmp(&second.plugin)
        .then_with(|| first.installation_id.cmp(&second.installation_id))
}

impl Rules for ActionCatalogFields {
    fn check(&self) -> Result<(), Reason> {
        let builtin = self.builtin.get();
        let plugins = self.plugins.as_slice();
        // No plugin claims the built-in provider's identity or one of its
        // action uuids, and each plugin package is listed once.
        let distinct = plugins.iter().all(|provider| {
            let provider = provider.get();
            provider.plugin != builtin.plugin
                && provider.actions.as_slice().iter().all(|action| {
                    builtin
                        .actions
                        .as_slice()
                        .iter()
                        .all(|builtin| builtin.uuid != action.uuid)
                })
        }) && unique_by(plugins, |first, second| {
            first.get().plugin.cmp(&second.get().plugin)
        });
        rule(distinct, Reason::Duplicate)?;
        rule(
            strictly_increasing(plugins, compare_providers),
            Reason::BadFormat,
        )
    }
}

/// `ActionCatalog`: the result of `action.catalog`; its
/// first member is `revision`. Plugin providers are sorted by (`plugin`,
/// `installationId`), each package once, none with the built-in provider's
/// identity or a built-in action uuid (`duplicate`).
pub type ActionCatalog = Checked<ActionCatalogFields>;

method!(
    /// `action.catalog`.
    Catalog,
    "action.catalog",
    NoParams,
    ActionCatalog
);
