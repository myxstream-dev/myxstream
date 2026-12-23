//! deckd's sole stored-model ↔ wire-DTO boundary.
//!
//! The Tier-0 deck model deliberately cannot name IPC DTOs. This module
//! therefore owns the conversions and the final load step that needs the
//! real product encoder: opaque-settings admission, the padded control
//! measure, and the 15 MiB authoring-state measure.

mod assets;
mod authoring;
pub(crate) mod catalog;
mod device;
mod errors;
mod layout;
#[cfg(test)]
pub(crate) use layout::control as control_dto;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod walk_tests;

use myxstream_deck_model::codec::deck_state::{
    Control, ControlSite, DeckState, Device, Layout, LoadChecks,
};
use myxstream_deck_model::codec::{LoadError, LoadReason};
use myxstream_ipc::codec::to_vec;
use myxstream_ipc::dto::deck::common::SlotKind;
use myxstream_ipc::dto::deck::layout::{ControlSpec, MAX_REQUEST_CONTROL_BYTES};

pub(crate) use assets::{asset_info, icon, icon_pack_summary};
pub(crate) use authoring::{authoring_state, profile_state};
pub(crate) use device::{device_model, device_settings, device_settings_from_wire};
pub(crate) use errors::wire_invariant;
pub(crate) use layout::{
    ControlBuildError, appearance_from_input, background_from_input, control, control_from_input,
    layout, state_from_input,
};

pub(crate) fn stored_issue(
    error: &LoadError,
) -> Option<myxstream_ipc::dto::deck::common::StoredIssue> {
    issue_at(
        error,
        myxstream_ipc::dto::deck::common::StoredIssueLevel::Control,
    )
}

pub(crate) fn issue_at(
    error: &LoadError,
    level: myxstream_ipc::dto::deck::common::StoredIssueLevel,
) -> Option<myxstream_ipc::dto::deck::common::StoredIssue> {
    Some(myxstream_ipc::dto::deck::common::StoredIssue {
        level,
        reason: store_failure(crate::stores::load_reason(error.reason())),
        path: myxstream_ipc::dto::deck::common::StoredIssuePath::shortened(error.path()?),
    })
}

pub(crate) fn stored_collection_issues(
    collection: &myxstream_deck_model::codec::deck_state::Collection,
) -> Vec<myxstream_ipc::dto::deck::common::StoredIssue> {
    use myxstream_ipc::dto::deck::common::StoredIssueLevel;
    fn issues(control: &Control, found: &mut Vec<myxstream_ipc::dto::deck::common::StoredIssue>) {
        found.extend(
            control
                .invalid
                .as_ref()
                .and_then(|stored| stored_issue(stored.error())),
        );
        for child in crate::engine::actions::nested_controls(control) {
            issues(child, found);
        }
    }
    let mut found = Vec::new();
    if let Some(record) = &collection.invalid {
        return issue_at(record.error(), StoredIssueLevel::Collection)
            .into_iter()
            .collect();
    }
    found.extend(
        collection
            .invalid_profile_order
            .as_ref()
            .and_then(|record| issue_at(record.error(), StoredIssueLevel::Collection)),
    );
    found.extend(
        collection
            .context
            .invalid_default
            .as_ref()
            .and_then(|record| issue_at(record.error(), StoredIssueLevel::ContextDefault)),
    );
    found.extend(collection.context.rules.iter().filter_map(|rule| {
        issue_at(
            rule.invalid.as_ref()?.error(),
            StoredIssueLevel::ContextRule,
        )
    }));
    for id in &collection.profile_order {
        if let Some(profile) = collection.profiles.get(id) {
            if let Some(record) = &profile.invalid {
                found.extend(issue_at(record.error(), StoredIssueLevel::Profile));
                continue;
            }
            found.extend(profile.layout.pages.iter().filter_map(|page| {
                issue_at(page.invalid.as_ref()?.error(), StoredIssueLevel::Page)
            }));
            for (_, control) in layout_controls(&profile.layout) {
                issues(control, &mut found);
            }
        }
    }
    found
}

pub(crate) fn stored_device_issue(
    device: &Device,
) -> Option<myxstream_ipc::dto::deck::common::StoredIssue> {
    issue_at(
        device.invalid.as_ref()?.error(),
        myxstream_ipc::dto::deck::common::StoredIssueLevel::Device,
    )
}
#[cfg(test)]
pub(crate) use layout::{layout_from_wire, typed_control};

/// The maximum compact encoding of one device's complete authoring state.
pub const MAX_AUTHORING_STATE_BYTES: usize = 15_728_640;

/// A stored value that cannot inhabit its equal-bounded wire DTO.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("`{path}` is outside its wire type")]
pub struct ConversionError {
    path: String,
    reason: ConversionReason,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ConversionReason {
    Bounds,
    Size,
}

impl ConversionError {
    fn at(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            reason: ConversionReason::Bounds,
        }
    }

    fn too_large(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            reason: ConversionReason::Size,
        }
    }

    /// The known member path; it never contains opaque stored contents.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    #[must_use]
    pub(crate) const fn load_reason(&self) -> LoadReason {
        match self.reason {
            ConversionReason::Bounds => LoadReason::Bounds,
            ConversionReason::Size => LoadReason::Size,
        }
    }
}

/// Provider-specific step 8 of the deck catalogue load. Runtime startup can
/// supply its action catalogue; tests and offline loading supply an equivalent
/// pure policy assembled from the decoded package manifests.
pub trait ControlPolicy {
    /// Canonicalise explicitly retired provider settings before admission.
    fn normalise(&self, _site: &ControlSite<'_>, _control: &mut Control) {}

    /// Whether this complete top-level stored control obeys its provider.
    fn accepts(&self, site: &ControlSite<'_>, control: &Control) -> bool;

    /// Locates a rejection of an existing record without reporting stored values.
    fn stored_failure(
        &self,
        site: &ControlSite<'_>,
        control: &Control,
        path: &str,
    ) -> Option<LoadError> {
        (!self.accepts(site, control)).then(|| LoadError::at(LoadReason::Bounds, path))
    }
}

impl<F> ControlPolicy for F
where
    F: Fn(&ControlSite<'_>, &Control) -> bool,
{
    fn accepts(&self, site: &ControlSite<'_>, control: &Control) -> bool {
        self(site, control)
    }
}

/// The reusable load checks used by startup, offline checks, restores and
/// every catalogue commit.
#[derive(Debug)]
pub struct WireChecks<P> {
    policy: P,
}

impl<P> WireChecks<P> {
    /// Uses `policy` for provider rules and this module for all wire budgets.
    #[must_use]
    pub const fn new(policy: P) -> Self {
        Self { policy }
    }
}

impl<P: ControlPolicy> LoadChecks for WireChecks<P> {
    fn normalise_control(&self, site: &ControlSite<'_>, control: &mut Control) {
        self.policy.normalise(site, control);
    }

    fn check_control(&self, site: &ControlSite<'_>, control: &Control) -> bool {
        self.policy.accepts(site, control)
    }

    fn check_control_budget(&self, control: &Control, path: &str) -> Result<(), LoadError> {
        check_control_budget(control, path, MAX_REQUEST_CONTROL_BYTES)
    }

    fn check_stored_control(
        &self,
        site: &ControlSite<'_>,
        control: &Control,
        path: &str,
    ) -> Option<LoadError> {
        self.policy.stored_failure(site, control, path)
    }

    fn check_budgets(&self, state: &DeckState) -> Result<(), LoadError> {
        check_budgets(state)
    }
}

/// The wire budget measure, in a fixed order and with the real wire
/// encoder as the single measuring point.
///
/// For each collection/profile/page/slot, settings first pass through the
/// wire `JsonObject`; then each complete top-level control is encoded with
/// every nested control id padded to at least 32 characters. After
/// all controls, each collection's complete empty-session
/// `AuthoringState` is measured.
///
/// # Errors
///
/// Returns `bounds` for a stored value outside its wire type, or `size`
/// when a control or collection exceeds its encoded-byte ceiling.
pub fn check_budgets(state: &DeckState) -> Result<(), LoadError> {
    measure_budgets(state).map(drop)
}

/// The admitted real-wire authoring size of every supplied device.
/// Callers pass a one-device state for a scoped commit and retain the result
/// as that device's budget cache entry.
pub(crate) fn measure_budgets(state: &DeckState) -> Result<Vec<(String, usize)>, LoadError> {
    measure_budgets_within(state, MAX_REQUEST_CONTROL_BYTES, MAX_AUTHORING_STATE_BYTES)
}

fn measure_budgets_within(
    state: &DeckState,
    control_limit: usize,
    authoring_limit: usize,
) -> Result<Vec<(String, usize)>, LoadError> {
    let mut measured = Vec::with_capacity(state.collections.len());
    for (device_id, collection) in &state.collections {
        if collection.invalid.is_some() {
            continue;
        }
        for profile_id in &collection.profile_order {
            let Some(profile) = collection.profiles.get(profile_id) else {
                continue;
            };
            let prefix = format!(
                "collections.{}.profiles.{}.layout",
                device_id.as_str(),
                profile_id.as_str()
            );
            for (location, control) in layout_controls(&profile.layout) {
                check_control_budget(control, &location.load_path(&prefix), control_limit)?;
            }
        }
        let window = state.devices.get(device_id).is_some_and(Device::has_window);
        let state_dto = authoring::authoring_state(device_id, state.revision, collection, window)
            .map_err(|error| LoadError::at(LoadReason::Bounds, error.path))?;
        let encoded =
            to_vec(&state_dto).map_err(|_| LoadError::at(LoadReason::Bounds, "collections"))?;
        if encoded.len() > authoring_limit {
            return Err(LoadError::at(
                LoadReason::Size,
                format!("authoring.collections.{}", device_id.as_str()),
            ));
        }
        measured.push((device_id.as_str().to_owned(), encoded.len()));
    }
    Ok(measured)
}

/// The stored spelling of a wire slot kind.
pub(crate) const fn stored_slot_kind(
    kind: SlotKind,
) -> myxstream_deck_model::codec::deck_state::SlotKind {
    use myxstream_deck_model::codec::deck_state::SlotKind as Stored;
    match kind {
        SlotKind::Key => Stored::Key,
        SlotKind::Dial => Stored::Dial,
        SlotKind::Infobar => Stored::Infobar,
    }
}

/// Where a top-level control sits in a stored layout.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ControlLocation {
    /// Slot `index` of page `page`'s keys or dials.
    Placed {
        page: usize,
        kind: SlotKind,
        index: usize,
    },
    /// Row `index` of the unplaced list.
    Unplaced(usize),
}

impl ControlLocation {
    /// The `LoadError` path of this control, below the layout path `layout`.
    fn load_path(self, layout: &str) -> String {
        match self {
            Self::Placed {
                page,
                kind: SlotKind::Key,
                index,
            } => format!("{layout}.pages[{page}].keys[{index}]"),
            Self::Placed {
                page,
                kind: SlotKind::Dial,
                index,
            } => format!("{layout}.pages[{page}].dials[{index}]"),
            Self::Placed {
                page,
                kind: SlotKind::Infobar,
                ..
            } => format!("{layout}.pages[{page}].infobar"),
            Self::Unplaced(index) => format!("{layout}.unplaced[{index}].control"),
        }
    }
}

/// Every top-level control of `layout`, in the order every check reports
/// the first failure in: page by page, its keys, its dials and its Infobar
/// slot, then the unplaced rows.
pub(crate) fn layout_controls(
    layout: &Layout,
) -> impl Iterator<Item = (ControlLocation, &Control)> {
    let placed = layout.pages.iter().enumerate().flat_map(|(page, slots)| {
        placed_controls(page, SlotKind::Key, &slots.keys)
            .chain(placed_controls(page, SlotKind::Dial, &slots.dials))
            .chain(placed_controls(
                page,
                SlotKind::Infobar,
                std::slice::from_ref(&slots.infobar),
            ))
    });
    let unplaced = layout
        .unplaced
        .iter()
        .enumerate()
        .map(|(index, row)| (ControlLocation::Unplaced(index), &row.control));
    placed.chain(unplaced)
}

fn placed_controls(
    page: usize,
    kind: SlotKind,
    slots: &[Option<Box<Control>>],
) -> impl Iterator<Item = (ControlLocation, &Control)> {
    slots
        .iter()
        .enumerate()
        .filter_map(move |(index, control)| {
            Some((
                ControlLocation::Placed { page, kind, index },
                control.as_deref()?,
            ))
        })
}

fn check_control_budget(
    control: &Control,
    path: &str,
    control_limit: usize,
) -> Result<(), LoadError> {
    if control.invalid_in_tree().is_some() {
        return Ok(());
    }
    let dto = layout::control(control).map_err(|error| {
        let suffix = error.path();
        let full = if suffix.is_empty() {
            path.to_owned()
        } else {
            format!("{path}.{suffix}")
        };
        LoadError::at(error.load_reason(), full)
    })?;
    let spec = ControlSpec::try_from(dto).map_err(|_| LoadError::at(LoadReason::Bounds, path))?;
    let measured = spec
        .measured_len()
        .map_err(|_| LoadError::at(LoadReason::Bounds, path))?;
    if measured > control_limit {
        return Err(LoadError::at(LoadReason::Size, path));
    }
    Ok(())
}

/// Re-run the control budget check for a profile after its final ids have been assigned.
/// Bundled-profile installation uses this before any resource publication.
pub(crate) fn check_profile_control_budgets(
    profile: &myxstream_deck_model::codec::deck_state::Profile,
) -> Result<(), LoadError> {
    for (location, control) in layout_controls(&profile.layout) {
        check_control_budget(
            control,
            &location.load_path("layout"),
            MAX_REQUEST_CONTROL_BYTES,
        )?;
    }
    Ok(())
}

pub(crate) fn measured_control_bytes(control: &Control) -> Result<usize, ConversionError> {
    let dto = layout::control(control)?;
    let spec = ControlSpec::try_from(dto).map_err(|_| ConversionError::at("control"))?;
    spec.measured_len()
        .map_err(|_| ConversionError::at("control"))
}

/// Store-layer reasons in deckd's fixed report/error vocabulary.
#[must_use]
pub const fn store_failure(
    reason: myxstream_store::FailureReason,
) -> myxstream_ipc::types::StoreFailure {
    use myxstream_ipc::types::StoreFailure;
    use myxstream_store::FailureReason;
    match reason {
        FailureReason::Syntax => StoreFailure::Syntax,
        FailureReason::Version => StoreFailure::Version,
        FailureReason::Size => StoreFailure::Size,
        FailureReason::Bounds => StoreFailure::Bounds,
        FailureReason::Identity => StoreFailure::Identity,
        FailureReason::Reference => StoreFailure::Reference,
        FailureReason::Permissions => StoreFailure::Permissions,
        FailureReason::Ownership => StoreFailure::Ownership,
        FailureReason::Io => StoreFailure::Io,
        FailureReason::Conflict => StoreFailure::Conflict,
        FailureReason::RecoveryNeeded => StoreFailure::RecoveryNeeded,
    }
}

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
use fixture_tests::check_budgets_within;
