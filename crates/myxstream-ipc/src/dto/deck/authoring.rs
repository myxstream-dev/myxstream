//! Namespace `deck.authoring` and the authoring DTOs: context rules and
//! policy, bundle sources, session state, profile states, the collection
//! header, `AuthoringState`, `AuthoringResult`, and the edit-operation
//! union.
//!
//! - `preview`: Authoring previews and draft command-path probes.

use serde::{Deserialize, Deserializer, Serialize};

use super::common::{
    AuthoringHead, BundledProfileName, DeviceId, MAX_PROFILES, SdkDeviceType, SlotIndex, SlotKind,
};
use super::layout::{BackgroundInput, ControlInput, Layout};
use super::tagged::{self, Tagged};
use super::values::{HistoryCount, HistoryId, checked, ensure};
use crate::codec::reject_item;
use crate::dto::audio::method;
use crate::error::Reason;
use crate::types::{
    BoundedVec, Count, Digest, Id, Int, Name, Patch, Revision, Text, Trimmed, UniqueVec,
    ValueError, non_null, nullable, rules,
};

// ------------------------------------------------------------ context rules

/// `ContextRule.applicationClass`: `Text(256)`, trimmed, non-empty; compared
/// trimmed and case-folded.
pub type ApplicationClass = Text<256, { rules::NON_EMPTY | rules::TRIMMED }>;
/// `ContextRule.priority`, −10000…10000.
pub type Priority = Int<-10_000, 10_000>;
/// `ContextRule.workspace`, `Text(256)`.
pub type Workspace = Text<256>;

/// A context rule (`ContextRule`).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextRule {
    /// The failed check for an invalid stored rule.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub invalid: Option<super::common::StoredIssue>,
    /// Allocated by deckd; unique.
    pub id: Id,
    /// The rule name, stored trimmed.
    pub name: Name,
    /// The application class it matches.
    pub application_class: ApplicationClass,
    /// The profile it selects (never the default profile).
    pub profile_id: Id,
    /// Whether it applies.
    pub enabled: bool,
    /// Its priority.
    pub priority: Priority,
    /// The workspace it is limited to, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub workspace: Option<Workspace>,
}

/// `ContextRuleSpec` (`deck.profile.addContextRule`): a [`ContextRule`]
/// without its `id`. `name` and `applicationClass` are trimmed on admission;
/// their bounds apply as received.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContextRuleSpec {
    /// The rule name.
    pub name: Trimmed<Name>,
    /// The application class.
    pub application_class: Trimmed<ApplicationClass>,
    /// The profile it selects.
    pub profile_id: Id,
    /// Whether it applies; absent is true.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub enabled: Option<bool>,
    /// Its priority; absent is 0.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub priority: Option<Priority>,
    /// The workspace; absent or `null` is none.
    #[serde(default, skip_serializing_if = "Patch::is_absent")]
    pub workspace: Patch<Workspace>,
}

/// A [`ContextRule`] in requests (`deck.profile.updateContextRule`): it
/// replaces the rule with that `id`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContextRuleInput {
    /// The rule to replace.
    pub id: Id,
    /// The rule name.
    pub name: Trimmed<Name>,
    /// The application class.
    pub application_class: Trimmed<ApplicationClass>,
    /// The profile it selects.
    pub profile_id: Id,
    /// Whether it applies; absent is true.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub enabled: Option<bool>,
    /// Its priority; absent is 0.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub priority: Option<Priority>,
    /// The workspace; absent or `null` is none.
    #[serde(default, skip_serializing_if = "Patch::is_absent")]
    pub workspace: Patch<Workspace>,
}

/// The members of a [`ContextPolicy`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextPolicyParts {
    /// The failed check for an invalid stored default.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub invalid_default: Option<super::common::StoredIssue>,
    /// Whether automatic profiles are on.
    pub enabled: bool,
    /// The default profile, or `null` when unavailable.
    #[serde(deserialize_with = "nullable")]
    pub default_profile_id: Option<Id>,
    /// The rules (≤ 128).
    pub rules: BoundedVec<ContextRule, 0, 128>,
}

fn check_context_policy(parts: &ContextPolicyParts) -> Result<(), ValueError> {
    let mut ids: Vec<&Id> = parts.rules.as_slice().iter().map(|rule| &rule.id).collect();
    ids.sort_unstable();
    ensure(ids.windows(2).all(|pair| pair.first() != pair.last()))
}

checked! {
    /// The context policy (`ContextPolicy`): rule ids unique.
    #[derive(Eq)]
    pub struct ContextPolicy(ContextPolicyParts) = check_context_policy;
}

/// Where a bundled profile came from (`BundleSource`).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleSource {
    /// The package installation.
    pub installation_id: Id,
    /// The profile name the package declares.
    pub profile_name: BundledProfileName,
    /// The Elgato SDK device type.
    pub device_type: SdkDeviceType,
    /// The package archive's digest.
    pub archive_sha256: Digest,
    /// A read-only profile refuses every edit.
    pub readonly: bool,
}

/// Which editing mode can apply this history entry.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum HistoryMode {
    /// A committed snapshot for live undo or redo.
    Live,
    /// A draft snapshot for draft undo or redo.
    Draft,
}

/// One undo or redo entry (`HistoryEntry`); layouts stay in
/// deckd.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    /// `undo:N` or `redo:N`.
    pub history_id: HistoryId,
    /// The draft revision it was taken at.
    pub source_draft_revision: Revision,
    /// The editing mode that can apply it.
    pub mode: HistoryMode,
    /// Its pages.
    pub page_count: HistoryCount,
    /// Its controls.
    pub control_count: HistoryCount,
    /// Its unplaced controls.
    pub unplaced_count: HistoryCount,
}

/// Undo or redo entries, newest first (≤ 50).
pub type History = BoundedVec<HistoryEntry, 0, 50>;

/// The members of a [`SessionState`].
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionStateParts {
    /// The draft's session counter (0 at session start).
    pub draft_revision: Revision,
    /// The session draft; `null` when clean.
    #[serde(deserialize_with = "nullable")]
    pub draft: Option<Layout>,
    /// The committed revision the draft was taken from; `null` when clean.
    #[serde(deserialize_with = "nullable")]
    pub base_revision: Option<Revision>,
    /// The draft is based on an older committed layout.
    pub stale: bool,
    /// Undo entries.
    pub undo: History,
    /// Redo entries.
    pub redo: History,
}

fn check_session(parts: &SessionStateParts) -> Result<(), ValueError> {
    ensure(
        parts.draft.is_some() == parts.base_revision.is_some()
            && (!parts.stale || parts.draft.is_some()),
    )
}

checked! {
    /// A profile's session state (`SessionState`, never stored):
    /// `draft` and `baseRevision` are both null or both set; only a draft
    /// can be stale.
    pub struct SessionState(SessionStateParts) = check_session;
}

/// The members of a [`ProfileState`].
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileStateParts {
    /// The failed check for an unavailable stored profile.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub invalid: Option<super::common::StoredIssue>,
    /// The profile.
    pub id: Id,
    /// Unique in the collection after trimmed Unicode case-folding.
    pub name: Name,
    /// The committed layout's revision.
    pub revision: Revision,
    /// The committed layout.
    pub layout: Layout,
    /// Where a bundled profile came from, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub bundle_source: Option<BundleSource>,
    /// The session state.
    pub session: SessionState,
}

fn check_profile(parts: &ProfileStateParts) -> Result<(), ValueError> {
    let session = parts.session.parts();
    let stale = session.draft.is_some() && session.base_revision != Some(parts.revision);
    ensure(session.stale == stale)
}

checked! {
    /// One profile (`ProfileState`): `session.stale` is exactly
    /// "a draft exists and its base revision is not `revision`".
    pub struct ProfileState(ProfileStateParts) = check_profile;
}

/// The members of a [`CollectionHeader`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionHeaderParts {
    /// There are retained profiles but none can supply a default or a live page.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_usable_profiles: bool,
    /// Every profile id, in order (≤ 10, unique).
    pub profile_order: UniqueVec<Id, 0, MAX_PROFILES>,
    /// The selected profile.
    #[serde(deserialize_with = "nullable")]
    pub selected_profile_id: Option<Id>,
    /// The live profile.
    #[serde(deserialize_with = "nullable")]
    pub live_profile_id: Option<Id>,
    /// A page of the live profile.
    #[serde(deserialize_with = "nullable")]
    pub live_page_id: Option<Id>,
    /// The context policy.
    pub context: ContextPolicy,
}

fn check_header(parts: &CollectionHeaderParts) -> Result<(), ValueError> {
    let order = parts.profile_order.as_slice();
    let known = |id: &Option<Id>| id.as_ref().is_none_or(|id| order.contains(id));
    let context = parts.context.parts();
    let rules_resolve = context.rules.as_slice().iter().all(|rule| {
        rule.invalid.is_some()
            || (order.contains(&rule.profile_id)
                && Some(&rule.profile_id) != context.default_profile_id.as_ref())
    });
    let default_resolves = if parts.no_usable_profiles {
        !order.is_empty() && parts.live_profile_id.is_none() && context.default_profile_id.is_none()
    } else {
        context.invalid_default.is_some()
            || context.default_profile_id.is_none() == order.is_empty()
    };
    ensure(
        parts.live_profile_id.is_some() == parts.live_page_id.is_some()
            && known(&parts.selected_profile_id)
            && known(&parts.live_profile_id)
            && known(&context.default_profile_id)
            && default_resolves
            && rules_resolve,
    )
}

checked! {
    /// A collection without its profiles (`CollectionHeader`):
    /// selections and the default resolve to listed profiles; `liveProfileId`
    /// and `livePageId` are both null when nothing is live; the default is
    /// null without profiles, with an invalid default or with no usable
    /// profiles; rules target listed, non-default profiles.
    #[derive(Eq)]
    pub struct CollectionHeader(CollectionHeaderParts) = check_header;
}

/// Profiles of an authoring reply (≤ 10).
pub type Profiles = BoundedVec<ProfileState, 0, MAX_PROFILES>;

impl ProfileState {
    /// Apply a provider notification to the committed and matching draft control.
    pub fn apply_provider_settings(
        &mut self,
        change: &super::notifications::ControlSettingsChangedParams,
    ) -> bool {
        let Some(control) = self.0.layout.provider_control_mut(&change.control_id) else {
            return false;
        };
        if !control.replace_settings(change) {
            return false;
        }
        if let Some(draft) = &mut self.0.session.0.draft
            && let Some(draft) = draft.provider_control_mut(&change.control_id)
            && draft.parts().action == control.parts().action
        {
            draft.replace_settings(change);
        }
        true
    }
}

/// The members of an [`AuthoringState`].
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthoringStateParts {
    /// The stream revision.
    pub revision: Revision,
    /// The device.
    pub device_id: DeviceId,
    /// The deck configuration CAS revision.
    pub catalog_revision: Revision,
    /// The collection header, or `null` when not set up.
    #[serde(deserialize_with = "nullable")]
    pub collection: Option<CollectionHeader>,
    /// The profiles, in `profileOrder` (or only the requested ones).
    pub profiles: Profiles,
}

fn check_state(parts: &AuthoringStateParts) -> Result<(), ValueError> {
    let profiles = parts.profiles.as_slice();
    let Some(collection) = &parts.collection else {
        return ensure(profiles.is_empty());
    };
    let order = collection.parts().profile_order.as_slice();
    let mut positions = profiles
        .iter()
        .map(|profile| order.iter().position(|id| *id == profile.parts().id));
    let mut last = None;
    ensure(positions.all(|position| {
        let ascending = position.is_some() && position > last;
        last = position;
        ascending
    }))
}

checked! {
    /// One device's authoring view (`AuthoringState`,
    /// `deck.authoring.get`): no profiles without a collection; profiles are
    /// listed ones, unique, in `profileOrder`.
    pub struct AuthoringState(AuthoringStateParts) = check_state;
}

/// The identities an authoring mutation allocated (`AuthoringResult.created`);
/// each member is absent when none was allocated.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Created {
    /// A new profile.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub profile_id: Option<Id>,
    /// A new page.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub page_id: Option<Id>,
    /// A new control.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub control_id: Option<Id>,
    /// The top-level controls allocated by an ordered bulk write.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub control_ids: Option<UniqueVec<Id, 1, 2>>,
    /// A new context rule.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub rule_id: Option<Id>,
}

/// Every authoring mutation's reply (`AuthoringResult`): `head`
/// equals the `deck.authoring.changed` payload already queued.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthoringResult {
    /// The stream revision.
    pub revision: Revision,
    /// False when nothing changed or was written.
    pub changed: bool,
    /// The device's head after the mutation.
    pub head: AuthoringHead,
    /// The collection header, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub collection: Option<CollectionHeader>,
    /// Every profile the mutation created or changed, complete.
    pub profiles: Profiles,
    /// Profiles the mutation removed (≤ 10).
    pub removed_profile_ids: UniqueVec<Id, 0, MAX_PROFILES>,
    /// Identities it allocated.
    pub created: Created,
    /// The first 500 imported Switch Profile controls requiring a target.
    #[serde(default, skip_serializing_if = "BoundedVec::is_empty")]
    pub needs_setup_control_ids: BoundedVec<Id, 0, 500>,
}

// --------------------------------------------------------- edit operations

/// `page.create`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PageCreate {
    /// The profile.
    pub profile_id: Id,
    /// The page name; absent creates an unnamed page, shown as "Page N"
    /// by its position.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<Name>,
    /// The touch-strip background. The deck needs a touch strip.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub touch_strip: Option<BackgroundInput>,
}

/// `page.rename`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PageRename {
    /// The profile.
    pub profile_id: Id,
    /// The page.
    pub page_id: Id,
    /// The new name, a single line; `null`, or a name that trims to
    /// empty, clears the stored name so the page shows its position again,
    /// and any other name is stored trimmed.
    #[serde(deserialize_with = "nullable")]
    pub name: Option<PageRenameText>,
}

/// `page.rename`'s name as received: single-line `Text(256)`, possibly
/// blank or untrimmed.
pub type PageRenameText = Text<256, { rules::SINGLE_LINE }>;

/// `page.remove`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PageRemove {
    /// The profile.
    pub profile_id: Id,
    /// The page.
    pub page_id: Id,
    /// Must be true to confirm the operation.
    pub confirm: bool,
}

/// `page.duplicate`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PageDuplicate {
    /// The profile.
    pub profile_id: Id,
    /// The source page.
    pub page_id: Id,
    /// The copy's name; absent is the source's stored name, or none when
    /// the source is unnamed.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<Name>,
}

/// `page.move`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PageMove {
    /// The profile.
    pub profile_id: Id,
    /// The page.
    pub page_id: Id,
    /// The new position must be below the page count.
    pub index: Count,
}

/// Which page background an appearance operation targets.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AppearanceTarget {
    /// The key wall.
    Keys,
    /// The touch strip.
    TouchStrip,
}

/// The members of a [`PageSetAppearance`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PageSetAppearanceParts {
    /// The profile.
    pub profile_id: Id,
    /// The page.
    pub page_id: Id,
    /// The background to set.
    pub target: AppearanceTarget,
    /// The background.
    pub appearance: BackgroundInput,
}

fn check_set_appearance(parts: &PageSetAppearanceParts) -> Result<(), ValueError> {
    ensure(
        parts.target == AppearanceTarget::TouchStrip
            || parts.appearance.parts().source_id.is_none(),
    )
}

checked! {
    /// `page.set_appearance`: `sourceId` only with `touch_strip` (else
    /// `-32602 bad_format` at the operation's own path).
    #[derive(Eq)]
    pub struct PageSetAppearance(PageSetAppearanceParts) = check_set_appearance;
}

/// `page.clear_appearance`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PageClearAppearance {
    /// The profile.
    pub profile_id: Id,
    /// The page.
    pub page_id: Id,
    /// The background to clear.
    pub target: AppearanceTarget,
}

/// `control.set`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ControlSet {
    /// The profile.
    pub profile_id: Id,
    /// The page.
    pub page_id: Id,
    /// The slot kind.
    pub kind: SlotKind,
    /// The slot index must fit the device geometry.
    pub index: SlotIndex,
    /// The control to place or replace, at most
    /// [`super::layout::MAX_REQUEST_CONTROL_BYTES`] measured (ids counted at
    /// [`super::layout::GENERATED_ID_CHARS`] characters or more).
    pub control: ControlInput,
}

/// One member of `control.set_many.writes`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ControlWrite {
    /// The page.
    pub page_id: Id,
    /// The slot kind.
    pub kind: SlotKind,
    /// The slot index must fit the device geometry.
    pub index: SlotIndex,
    /// The control to place or replace, or `None` only on the ordered second
    /// write to empty that source slot.
    pub control: Option<ControlInput>,
}

/// The first write decoded with a required, non-null control so a null is
/// rejected at its exact member path before the ordered pair is constructed.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TargetControlWrite {
    page_id: Id,
    kind: SlotKind,
    index: SlotIndex,
    control: ControlInput,
}

impl From<TargetControlWrite> for ControlWrite {
    fn from(value: TargetControlWrite) -> Self {
        Self {
            page_id: value.page_id,
            kind: value.kind,
            index: value.index,
            control: Some(value.control),
        }
    }
}

/// The second write decoded with a required but nullable control.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SourceControlWrite {
    page_id: Id,
    kind: SlotKind,
    index: SlotIndex,
    #[serde(deserialize_with = "nullable")]
    control: Option<ControlInput>,
}

impl From<SourceControlWrite> for ControlWrite {
    fn from(value: SourceControlWrite) -> Self {
        Self {
            page_id: value.page_id,
            kind: value.kind,
            index: value.index,
            control: value.control,
        }
    }
}

/// The exactly two writes of `control.set_many`.
pub type ControlWritesInner = BoundedVec<ControlWrite, 2, 2>;

fn check_control_writes(writes: &ControlWritesInner) -> Result<(), ValueError> {
    let [first, second] = writes.as_slice() else {
        return Err(super::values::violation(Reason::BadFormat));
    };
    if first.page_id == second.page_id && first.kind == second.kind && first.index == second.index {
        return Err(super::values::violation(Reason::Duplicate));
    }
    if first.control.is_none() {
        return Err(super::values::violation(Reason::NullNotAllowed));
    }
    let measured = writes
        .as_slice()
        .iter()
        .filter_map(|write| write.control.as_ref())
        .try_fold(0_usize, |total, control| {
            Ok::<_, ValueError>(total.saturating_add(control.get().measured_len()?))
        })?;
    if measured > super::layout::MAX_REQUEST_CONTROL_BYTES {
        return Err(super::values::violation(Reason::TooLong));
    }
    Ok(())
}

/// `control.set_many.writes`: exactly two different slots whose controls
/// together fit the `control.set` control bound.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(transparent)]
pub struct ControlWrites(ControlWritesInner);

impl ControlWrites {
    /// The writes, if they name distinct slots and fit the combined bound.
    ///
    /// # Errors
    ///
    /// Returns the violated rule's reason.
    pub fn new(writes: ControlWritesInner) -> Result<Self, ValueError> {
        check_control_writes(&writes)?;
        Ok(Self(writes))
    }

    /// The writes.
    #[must_use]
    pub const fn parts(&self) -> &ControlWritesInner {
        &self.0
    }

    /// The writes, by value.
    #[must_use]
    pub fn into_parts(self) -> ControlWritesInner {
        self.0
    }
}

impl<'de> Deserialize<'de> for ControlWrites {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (first, second) =
            <(TargetControlWrite, SourceControlWrite)>::deserialize(deserializer)?;
        let writes = ControlWritesInner::new(vec![first.into(), second.into()])
            .map_err(|error| crate::codec::reject(error.reason()))?;
        let [first, second] = writes.as_slice() else {
            return Self::new(writes).map_err(|error| crate::codec::reject(error.reason()));
        };
        if first.page_id == second.page_id
            && first.kind == second.kind
            && first.index == second.index
        {
            return Err(reject_item(Reason::Duplicate, 1));
        }
        Self::new(writes).map_err(|error| crate::codec::reject(error.reason()))
    }
}

/// `control.set_many`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ControlSetMany {
    /// The one profile both writes mutate.
    pub profile_id: Id,
    /// Target first, then source; exactly two different slots.
    pub writes: ControlWrites,
}

/// `control.clear`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ControlClear {
    /// The profile.
    pub profile_id: Id,
    /// The page.
    pub page_id: Id,
    /// The slot kind.
    pub kind: SlotKind,
    /// The slot index.
    pub index: SlotIndex,
    /// Must be true to confirm the operation.
    pub confirm: bool,
}

/// The foreign profile holding a cross-device `control.copy` source.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ControlCopySource {
    /// The source device.
    pub device_id: DeviceId,
    /// The source profile.
    pub profile_id: Id,
}

/// `control.move`: the source may be an unplaced control.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ControlRelocate {
    /// The profile.
    pub profile_id: Id,
    /// The control to move or copy.
    pub control_id: Id,
    /// The destination page.
    pub page_id: Id,
    /// The destination slot kind.
    pub kind: SlotKind,
    /// The destination slot index must refer to an empty slot.
    pub index: SlotIndex,
}

/// `control.copy`: the source may be an unplaced control on this profile or
/// a stored control on another device.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ControlCopy {
    /// The target profile.
    pub profile_id: Id,
    /// The control to copy.
    pub control_id: Id,
    /// A foreign source; absent means `profileId` on the request's device.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub source: Option<ControlCopySource>,
    /// The destination page.
    pub page_id: Id,
    /// The destination slot kind.
    pub kind: SlotKind,
    /// The destination slot index must refer to an empty slot.
    pub index: SlotIndex,
}

/// The only slot kind `control.set_inherit_background` takes.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DialKind {
    /// `dial`.
    Dial,
}

/// `control.set_inherit_background`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ControlSetInheritBackground {
    /// The profile.
    pub profile_id: Id,
    /// The page.
    pub page_id: Id,
    /// Always `dial`.
    pub kind: DialKind,
    /// The dial index.
    pub index: SlotIndex,
    /// Sets `inheritBackground` on the initial state.
    pub inherit: bool,
}

/// `infobar.copy_to_pages`: the page's Infobar control
/// onto the Infobar slot of every other page of the profile, in one edit.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InfobarCopyToPages {
    /// The profile.
    pub profile_id: Id,
    /// The page whose Infobar control is copied. An empty source slot is refused.
    pub page_id: Id,
}

/// `page.copy_touch_strip_to_pages`: the page's
/// touch-strip background onto every other page of the profile, in one
/// edit.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PageCopyTouchStripToPages {
    /// The profile.
    pub profile_id: Id,
    /// The source page must have a background to copy.
    pub page_id: Id,
}

/// `unplaced.remove`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UnplacedRemove {
    /// The profile.
    pub profile_id: Id,
    /// The unplaced control.
    pub control_id: Id,
    /// Must be true to confirm the operation.
    pub confirm: bool,
}

/// `draft.undo`, `draft.redo`, `draft.discard`, `draft.reflow`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DraftProfile {
    /// The profile.
    pub profile_id: Id,
}

/// `draft.restore`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DraftRestore {
    /// The profile.
    pub profile_id: Id,
    /// The history entry whose layout becomes the draft. The entry must exist.
    pub history_id: HistoryId,
    /// Must be true to confirm the operation.
    pub confirm: bool,
}

/// One edit operation: a tagged union on `op`, each
/// variant with exact members.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "op")]
pub enum EditOp {
    /// `page.create`.
    #[serde(rename = "page.create")]
    PageCreate(PageCreate),
    /// `page.rename`.
    #[serde(rename = "page.rename")]
    PageRename(PageRename),
    /// `page.remove`.
    #[serde(rename = "page.remove")]
    PageRemove(PageRemove),
    /// `page.duplicate`.
    #[serde(rename = "page.duplicate")]
    PageDuplicate(PageDuplicate),
    /// `page.move`.
    #[serde(rename = "page.move")]
    PageMove(PageMove),
    /// `page.set_appearance`.
    #[serde(rename = "page.set_appearance")]
    PageSetAppearance(PageSetAppearance),
    /// `page.clear_appearance`.
    #[serde(rename = "page.clear_appearance")]
    PageClearAppearance(PageClearAppearance),
    /// `control.set`.
    #[serde(rename = "control.set")]
    ControlSet(ControlSet),
    /// `control.set_many`.
    #[serde(rename = "control.set_many")]
    ControlSetMany(ControlSetMany),
    /// `control.clear`.
    #[serde(rename = "control.clear")]
    ControlClear(ControlClear),
    /// `control.move`.
    #[serde(rename = "control.move")]
    ControlMove(ControlRelocate),
    /// `control.copy`.
    #[serde(rename = "control.copy")]
    ControlCopy(ControlCopy),
    /// `control.set_inherit_background`.
    #[serde(rename = "control.set_inherit_background")]
    ControlSetInheritBackground(ControlSetInheritBackground),
    /// `infobar.copy_to_pages`.
    #[serde(rename = "infobar.copy_to_pages")]
    InfobarCopyToPages(InfobarCopyToPages),
    /// `page.copy_touch_strip_to_pages`.
    #[serde(rename = "page.copy_touch_strip_to_pages")]
    PageCopyTouchStripToPages(PageCopyTouchStripToPages),
    /// `unplaced.remove`.
    #[serde(rename = "unplaced.remove")]
    UnplacedRemove(UnplacedRemove),
    /// `draft.undo`.
    #[serde(rename = "draft.undo")]
    DraftUndo(DraftProfile),
    /// `draft.redo`.
    #[serde(rename = "draft.redo")]
    DraftRedo(DraftProfile),
    /// `draft.discard` (not live).
    #[serde(rename = "draft.discard")]
    DraftDiscard(DraftProfile),
    /// `draft.reflow` (not live).
    #[serde(rename = "draft.reflow")]
    DraftReflow(DraftProfile),
    /// `draft.restore` (not live).
    #[serde(rename = "draft.restore")]
    DraftRestore(DraftRestore),
}

/// The `op` of an [`EditOp`].
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub enum OpName {
    /// `page.create`.
    #[serde(rename = "page.create")]
    PageCreate,
    /// `page.rename`.
    #[serde(rename = "page.rename")]
    PageRename,
    /// `page.remove`.
    #[serde(rename = "page.remove")]
    PageRemove,
    /// `page.duplicate`.
    #[serde(rename = "page.duplicate")]
    PageDuplicate,
    /// `page.move`.
    #[serde(rename = "page.move")]
    PageMove,
    /// `page.set_appearance`.
    #[serde(rename = "page.set_appearance")]
    PageSetAppearance,
    /// `page.clear_appearance`.
    #[serde(rename = "page.clear_appearance")]
    PageClearAppearance,
    /// `control.set`.
    #[serde(rename = "control.set")]
    ControlSet,
    /// `control.set_many`.
    #[serde(rename = "control.set_many")]
    ControlSetMany,
    /// `control.clear`.
    #[serde(rename = "control.clear")]
    ControlClear,
    /// `control.move`.
    #[serde(rename = "control.move")]
    ControlMove,
    /// `control.copy`.
    #[serde(rename = "control.copy")]
    ControlCopy,
    /// `control.set_inherit_background`.
    #[serde(rename = "control.set_inherit_background")]
    ControlSetInheritBackground,
    /// `infobar.copy_to_pages`.
    #[serde(rename = "infobar.copy_to_pages")]
    InfobarCopyToPages,
    /// `page.copy_touch_strip_to_pages`.
    #[serde(rename = "page.copy_touch_strip_to_pages")]
    PageCopyTouchStripToPages,
    /// `unplaced.remove`.
    #[serde(rename = "unplaced.remove")]
    UnplacedRemove,
    /// `draft.undo`.
    #[serde(rename = "draft.undo")]
    DraftUndo,
    /// `draft.redo`.
    #[serde(rename = "draft.redo")]
    DraftRedo,
    /// `draft.discard`.
    #[serde(rename = "draft.discard")]
    DraftDiscard,
    /// `draft.reflow`.
    #[serde(rename = "draft.reflow")]
    DraftReflow,
    /// `draft.restore`.
    #[serde(rename = "draft.restore")]
    DraftRestore,
}

impl OpName {
    /// Every operation.
    pub const ALL: [Self; 21] = [
        Self::PageCreate,
        Self::PageRename,
        Self::PageRemove,
        Self::PageDuplicate,
        Self::PageMove,
        Self::PageSetAppearance,
        Self::PageClearAppearance,
        Self::ControlSet,
        Self::ControlSetMany,
        Self::ControlClear,
        Self::ControlMove,
        Self::ControlCopy,
        Self::ControlSetInheritBackground,
        Self::InfobarCopyToPages,
        Self::PageCopyTouchStripToPages,
        Self::UnplacedRemove,
        Self::DraftUndo,
        Self::DraftRedo,
        Self::DraftDiscard,
        Self::DraftReflow,
        Self::DraftRestore,
    ];

    /// Whether `deck.authoring.liveEdit` accepts it (the Live column).
    #[must_use]
    pub const fn is_live(self) -> bool {
        !matches!(
            self,
            Self::DraftDiscard | Self::DraftReflow | Self::DraftRestore
        )
    }
}

/// Every member name any operation declares.
const OP_MEMBERS: &[&str] = &[
    "profileId",
    "pageId",
    "name",
    "touchStrip",
    "confirm",
    "index",
    "target",
    "appearance",
    "kind",
    "control",
    "writes",
    "controlId",
    "source",
    "inherit",
    "historyId",
];

impl EditOp {
    /// The operation's name.
    #[must_use]
    pub const fn name(&self) -> OpName {
        match self {
            Self::PageCreate(_) => OpName::PageCreate,
            Self::PageRename(_) => OpName::PageRename,
            Self::PageRemove(_) => OpName::PageRemove,
            Self::PageDuplicate(_) => OpName::PageDuplicate,
            Self::PageMove(_) => OpName::PageMove,
            Self::PageSetAppearance(_) => OpName::PageSetAppearance,
            Self::PageClearAppearance(_) => OpName::PageClearAppearance,
            Self::ControlSet(_) => OpName::ControlSet,
            Self::ControlSetMany(_) => OpName::ControlSetMany,
            Self::ControlClear(_) => OpName::ControlClear,
            Self::ControlMove(_) => OpName::ControlMove,
            Self::ControlCopy(_) => OpName::ControlCopy,
            Self::ControlSetInheritBackground(_) => OpName::ControlSetInheritBackground,
            Self::InfobarCopyToPages(_) => OpName::InfobarCopyToPages,
            Self::PageCopyTouchStripToPages(_) => OpName::PageCopyTouchStripToPages,
            Self::UnplacedRemove(_) => OpName::UnplacedRemove,
            Self::DraftUndo(_) => OpName::DraftUndo,
            Self::DraftRedo(_) => OpName::DraftRedo,
            Self::DraftDiscard(_) => OpName::DraftDiscard,
            Self::DraftReflow(_) => OpName::DraftReflow,
            Self::DraftRestore(_) => OpName::DraftRestore,
        }
    }

    fn decode_named<'de, A: serde::de::MapAccess<'de>>(
        name: OpName,
        rest: A,
    ) -> Result<Self, A::Error> {
        use tagged::variant;
        Ok(match name {
            OpName::PageCreate => Self::PageCreate(variant(rest)?),
            OpName::PageRename => Self::PageRename(variant(rest)?),
            OpName::PageRemove => Self::PageRemove(variant(rest)?),
            OpName::PageDuplicate => Self::PageDuplicate(variant(rest)?),
            OpName::PageMove => Self::PageMove(variant(rest)?),
            OpName::PageSetAppearance => Self::PageSetAppearance(variant(rest)?),
            OpName::PageClearAppearance => Self::PageClearAppearance(variant(rest)?),
            OpName::ControlSet => Self::ControlSet(variant(rest)?),
            OpName::ControlSetMany => Self::ControlSetMany(variant(rest)?),
            OpName::ControlClear => Self::ControlClear(variant(rest)?),
            OpName::ControlMove => Self::ControlMove(variant(rest)?),
            OpName::ControlCopy => Self::ControlCopy(variant(rest)?),
            OpName::ControlSetInheritBackground => {
                Self::ControlSetInheritBackground(variant(rest)?)
            }
            OpName::InfobarCopyToPages => Self::InfobarCopyToPages(variant(rest)?),
            OpName::PageCopyTouchStripToPages => Self::PageCopyTouchStripToPages(variant(rest)?),
            OpName::UnplacedRemove => Self::UnplacedRemove(variant(rest)?),
            OpName::DraftUndo => Self::DraftUndo(variant(rest)?),
            OpName::DraftRedo => Self::DraftRedo(variant(rest)?),
            OpName::DraftDiscard => Self::DraftDiscard(variant(rest)?),
            OpName::DraftReflow => Self::DraftReflow(variant(rest)?),
            OpName::DraftRestore => Self::DraftRestore(variant(rest)?),
        })
    }
}

impl Tagged for EditOp {
    const TAG: &'static str = "op";
    const MEMBERS: &'static [&'static str] = OP_MEMBERS;
    const STRICT: bool = true;
    type Tag = OpName;

    fn decode<'de, A: serde::de::MapAccess<'de>>(tag: OpName, rest: A) -> Result<Self, A::Error> {
        Self::decode_named(tag, rest)
    }
}

impl<'de> Deserialize<'de> for EditOp {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        tagged::deserialize(deserializer)
    }
}

/// The `op` of a live edit: an [`OpName`] whose Live column is "yes".
/// Another operation is `-32602 unknown_value` at its `op` member.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct LiveOpName(OpName);

impl<'de> Deserialize<'de> for LiveOpName {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = OpName::deserialize(deserializer)?;
        if name.is_live() {
            Ok(Self(name))
        } else {
            Err(crate::codec::reject(Reason::UnknownValue))
        }
    }
}

/// A live edit operation (`deck.authoring.liveEdit`): an [`EditOp`] from
/// the Live rows.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(transparent)]
pub struct LiveEditOp(EditOp);

impl LiveEditOp {
    /// The operation, if `liveEdit` accepts it.
    ///
    /// # Errors
    ///
    /// Returns `unknown_value` for `draft.discard`, `draft.reflow` and
    /// `draft.restore`.
    pub fn new(op: EditOp) -> Result<Self, ValueError> {
        if op.name().is_live() {
            Ok(Self(op))
        } else {
            Err(super::values::violation(Reason::UnknownValue))
        }
    }

    /// The operation.
    #[must_use]
    pub const fn get(&self) -> &EditOp {
        &self.0
    }

    /// The operation, by value.
    #[must_use]
    pub fn into_inner(self) -> EditOp {
        self.0
    }
}

impl Tagged for LiveEditOp {
    const TAG: &'static str = "op";
    const MEMBERS: &'static [&'static str] = OP_MEMBERS;
    const STRICT: bool = true;
    type Tag = LiveOpName;

    fn decode<'de, A: serde::de::MapAccess<'de>>(
        tag: LiveOpName,
        rest: A,
    ) -> Result<Self, A::Error> {
        EditOp::decode_named(tag.0, rest).map(Self)
    }
}

impl<'de> Deserialize<'de> for LiveEditOp {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        tagged::deserialize(deserializer)
    }
}

// ----------------------------------------------------------------- methods

/// `deck.authoring.get` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GetParams {
    /// The device.
    pub device_id: DeviceId,
    /// Only these profiles (≤ 10, unique); absent is all.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub profile_ids: Option<UniqueVec<Id, 0, MAX_PROFILES>>,
}

/// `{deviceId, expectedRevision}` (`deck.authoring.initialize`).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeviceRevisionParams {
    /// The device.
    pub device_id: DeviceId,
    /// The expected `catalogRevision`. A mismatch returns a conflict.
    pub expected_revision: Revision,
}

/// `deck.authoring.edit` params.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditParams {
    /// The device.
    pub device_id: DeviceId,
    /// The expected `catalogRevision`.
    pub expected_revision: Revision,
    /// The operation.
    pub op: EditOp,
}

/// `deck.authoring.publish` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PublishParams {
    /// The device.
    pub device_id: DeviceId,
    /// The expected `catalogRevision`.
    pub expected_revision: Revision,
    /// The profile.
    pub profile_id: Id,
    /// Make it live; absent is false.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub activate: Option<bool>,
}

/// `deck.authoring.liveEdit` params.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LiveEditParams {
    /// The device.
    pub device_id: DeviceId,
    /// The expected `catalogRevision`.
    pub expected_revision: Revision,
    /// A Live operation.
    pub op: LiveEditOp,
}

/// An accepted `deck.authoring.validateLiveEdit` candidate. The result is
/// deliberately empty and ignores reply additions: the subsequent live edit
/// remains the only mutation and the only source of a new revision.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ValidateLiveEditResult {}

method!(
    /// `deck.authoring.get`.
    Get,
    "deck.authoring.get",
    GetParams,
    AuthoringState
);
method!(
    /// `deck.authoring.initialize`.
    Initialize,
    "deck.authoring.initialize",
    DeviceRevisionParams,
    AuthoringResult
);
method!(
    /// `deck.authoring.edit`.
    Edit,
    "deck.authoring.edit",
    EditParams,
    AuthoringResult
);
method!(
    /// `deck.authoring.publish`.
    Publish,
    "deck.authoring.publish",
    PublishParams,
    AuthoringResult
);
method!(
    /// `deck.authoring.liveEdit`.
    LiveEdit,
    "deck.authoring.liveEdit",
    LiveEditParams,
    AuthoringResult
);
method!(
    /// `deck.authoring.validateLiveEdit`.
    ValidateLiveEdit,
    "deck.authoring.validateLiveEdit",
    LiveEditParams,
    ValidateLiveEditResult
);

mod preview;
pub use preview::{
    CommandPathStatus, MAX_OPTION_PREVIEWS, MemberIndex, PreviewContained, PreviewContainedParams,
    PreviewContainedParamsParts, PreviewContainedResult, PreviewKey, PreviewKeyParams,
    PreviewKeyResult, PreviewOptions, PreviewOptionsParams, PreviewOptionsResult, PreviewPage,
    PreviewPageParams, PreviewPageResult, ProbeCommandPaths, ProbeCommandPathsParams,
    ProbeCommandPathsResult, SettingKey, SlotAppearance,
};
