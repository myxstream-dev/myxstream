//! The two projections: inputs of the human authoring and context
//! renderers, built from
//! `deck.authoring.get` with `deck.snapshot` or `deck.context.get`,
//! respectively. The context projection is also what `deck context show --json` prints.

use myxstream_ipc::dto::deck::authoring::{
    AuthoringState, CollectionHeader, ContextPolicy, ContextRule,
};
use myxstream_ipc::dto::deck::common::DeviceId;
use myxstream_ipc::dto::deck::device::{
    ContextMode, ContextResult, ContextText, ContextTransition, DeploymentDetail, DeploymentStatus,
    DeviceState,
};
use myxstream_ipc::dto::deck::general::DeckSnapshot;
use myxstream_ipc::dto::deck::layout::Layout;
use myxstream_ipc::dto::deck::values::{DescriptorId, ModelName};
use myxstream_ipc::types::{Count, Id, Name, Revision, Timestamp, UniqueVec};
use serde::Serialize;

/// The device row of `snapshot` with `device_id`, if listed.
fn device<'a>(snapshot: &'a DeckSnapshot, device_id: &DeviceId) -> Option<&'a DeviceState> {
    snapshot
        .parts()
        .devices
        .as_slice()
        .iter()
        .find(|device| device.parts().device_id == *device_id)
}

/// One profile row of the authoring projection.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProfileSummary<'a> {
    id: &'a Id,
    name: &'a Name,
    published_revision: Revision,
    draft_revision: Revision,
    base_published_revision: Option<Revision>,
    page_count: usize,
    control_count: usize,
    unplaced_count: usize,
    can_undo: bool,
    can_redo: bool,
    dirty: bool,
}

/// The device geometry of the authoring projection.
#[derive(Debug, Serialize)]
struct Descriptor<'a> {
    id: &'a DescriptorId,
    name: &'a ModelName,
    key_cols: Count,
    key_rows: Count,
    dials: Count,
}

/// The authoring projection. *No source*: `error`,
/// `deployment.pending`, `deployment.error`, `deployment.confirmed`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AuthoringProjection<'a> {
    serial: &'a str,
    device_id: &'a DeviceId,
    revision: Revision,
    active: bool,
    live_profile_id: Option<&'a Id>,
    live_page_id: Option<&'a Id>,
    #[serde(skip_serializing_if = "Option::is_none")]
    deployment_status: Option<DeploymentStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    deployment_error: Option<DeploymentDetail>,
    profile_order: Vec<&'a Id>,
    profiles: Vec<ProfileSummary<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    descriptor: Option<Descriptor<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    deployment: Option<Deployment>,
}

/// `deployment` ← `{status: deployment.status}`.
#[derive(Debug, Serialize)]
struct Deployment {
    status: DeploymentStatus,
}

/// Pages, non-null key and dial slots, and unplaced rows of `layout`.
fn counts(layout: &Layout) -> (usize, usize, usize) {
    let parts = layout.parts();
    let pages = parts.pages.as_slice();
    let controls = pages
        .iter()
        .map(|page| {
            page.keys
                .as_slice()
                .iter()
                .chain(page.dials.as_slice())
                .filter(|slot| slot.is_some())
                .count()
        })
        .sum();
    (pages.len(), controls, parts.unplaced.as_slice().len())
}

impl<'a> AuthoringProjection<'a> {
    /// Builds the projection from `deck.authoring.get {deviceId}` and
    /// `deck.snapshot`; `serial` is the CLI's argument.
    pub(super) fn new(
        serial: &'a str,
        state: &'a AuthoringState,
        snapshot: &'a DeckSnapshot,
    ) -> Self {
        let parts = state.parts();
        let collection = parts.collection.as_ref().map(CollectionHeader::parts);
        let device = device(snapshot, &parts.device_id).map(DeviceState::parts);
        let deployment = device.map(|device| device.deployment.parts());
        let profiles = parts
            .profiles
            .as_slice()
            .iter()
            .map(|profile| {
                let profile = profile.parts();
                let session = profile.session.parts();
                let view = session.draft.as_ref().unwrap_or(&profile.layout);
                let (page_count, control_count, unplaced_count) = counts(view);
                ProfileSummary {
                    id: &profile.id,
                    name: &profile.name,
                    published_revision: profile.revision,
                    draft_revision: session.draft_revision,
                    base_published_revision: session.base_revision,
                    page_count,
                    control_count,
                    unplaced_count,
                    can_undo: !session.undo.as_slice().is_empty(),
                    can_redo: !session.redo.as_slice().is_empty(),
                    dirty: session.draft.is_some(),
                }
            })
            .collect();
        let descriptor = device.map(|device| Descriptor {
            id: &device.descriptor_id,
            name: &device.model,
            key_cols: device.capabilities.key_columns,
            key_rows: device.capabilities.key_rows,
            dials: device.capabilities.dial_count,
        });
        Self {
            serial,
            device_id: &parts.device_id,
            revision: parts.catalog_revision,
            active: collection.is_some(),
            live_profile_id: collection.and_then(|header| header.live_profile_id.as_ref()),
            live_page_id: collection.and_then(|header| header.live_page_id.as_ref()),
            deployment_status: deployment.map(|deployment| deployment.status),
            deployment_error: deployment
                .filter(|deployment| deployment.status == DeploymentStatus::Error)
                .map(|deployment| deployment.detail),
            profile_order: collection
                .map(|header| header.profile_order.as_slice().iter().collect())
                .unwrap_or_default(),
            profiles,
            descriptor,
            deployment: deployment.map(|deployment| Deployment {
                status: deployment.status,
            }),
        }
    }
}

/// `decision` of the context projection: the device's `ContextDecision`
/// with `reason` and `effectiveProfileName` added.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DecisionView<'a> {
    enabled: bool,
    available: bool,
    mode: ContextMode,
    reason: String,
    effective_profile_id: Option<&'a Id>,
    effective_profile_name: Option<&'a Name>,
    rule_id: Option<&'a Id>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_rule_id: Option<&'a Id>,
    conflict_rule_ids: &'a UniqueVec<Id, 0, 128>,
    application_class: &'a ContextText,
    workspace: &'a ContextText,
}

/// One `transitions` row: `ContextTransition` with its `reason`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TransitionView<'a> {
    at: &'a Timestamp,
    mode: ContextMode,
    profile_id: Option<&'a Id>,
    rule_id: Option<&'a Id>,
    application_class: &'a ContextText,
    workspace: &'a ContextText,
    reason: String,
}

/// The context projection: `serial` (the CLI's argument),
/// `revision` ← `catalogRevision`, `policy` ← the collection's `context`,
/// and `decision` and `transitions` ← the dedicated context read.
#[derive(Debug, Serialize)]
pub(super) struct ContextProjection<'a> {
    serial: &'a str,
    revision: Revision,
    #[serde(skip_serializing_if = "Option::is_none")]
    policy: Option<&'a ContextPolicy>,
    decision: DecisionView<'a>,
    transitions: Vec<TransitionView<'a>>,
}

/// The display text of a context decision's `mode`:
/// `rule` is "‹rule name› matched", the name looked up among
/// the policy's rules (the rule id when it is no longer listed).
fn reason(mode: ContextMode, rule_id: Option<&Id>, rules: &[ContextRule]) -> String {
    match mode {
        ContextMode::Disabled => String::from("Automatic profiles are disabled"),
        ContextMode::Unavailable => String::from("Desktop context is unavailable"),
        ContextMode::SelfFocused => {
            String::from("myXstream is focused — showing the profile you chose")
        }
        ContextMode::Conflict => String::from("Equal-priority rules select different profiles"),
        ContextMode::Rule => {
            let name = rule_id.map_or("", |id| {
                rules
                    .iter()
                    .find(|rule| rule.id == *id)
                    .map_or(id.as_str(), |rule| rule.name.as_str())
            });
            format!("{name} matched")
        }
        ContextMode::Default => String::from("No context rule matched"),
    }
}

impl<'a> ContextProjection<'a> {
    /// Builds the projection from `deck.authoring.get {deviceId}` and
    /// `deck.context.get`.
    pub(super) fn new(
        serial: &'a str,
        state: &'a AuthoringState,
        observation: &'a ContextResult,
    ) -> Self {
        let parts = state.parts();
        let policy = parts
            .collection
            .as_ref()
            .map(|header| &header.parts().context);
        let rules = policy.map_or(&[][..], |policy| policy.parts().rules.as_slice());
        let decision = observation.decision.parts();
        let profile_name = |id: Option<&Id>| {
            id.and_then(|id| {
                parts
                    .profiles
                    .as_slice()
                    .iter()
                    .find(|profile| profile.parts().id == *id)
                    .map(|profile| &profile.parts().name)
            })
        };
        let transitions = observation
            .transitions
            .as_slice()
            .iter()
            .map(ContextTransition::parts)
            .map(|row| TransitionView {
                at: &row.at,
                mode: row.mode,
                profile_id: row.profile_id.as_ref(),
                rule_id: row.rule_id.as_ref(),
                application_class: &row.application_class,
                workspace: &row.workspace,
                reason: reason(row.mode, row.rule_id.as_ref(), rules),
            })
            .collect();
        let decision = DecisionView {
            enabled: decision.enabled,
            available: decision.available,
            mode: decision.mode,
            reason: reason(decision.mode, decision.rule_id.as_ref(), rules),
            effective_profile_id: decision.effective_profile_id.as_ref(),
            effective_profile_name: profile_name(decision.effective_profile_id.as_ref()),
            rule_id: decision.rule_id.as_ref(),
            last_rule_id: decision.last_rule_id.as_ref(),
            conflict_rule_ids: &decision.conflict_rule_ids,
            application_class: &decision.application_class,
            workspace: &decision.workspace,
        };
        Self {
            serial,
            revision: parts.catalog_revision,
            policy,
            decision,
            transitions,
        }
    }
}
