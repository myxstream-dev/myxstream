//! Persisted collection → `AuthoringState` with empty in-memory sessions.

use myxstream_deck_model::codec::deck_state as stored;
use myxstream_ipc::dto::deck::authoring as wire;
use myxstream_ipc::dto::deck::common::{
    BundledProfileName, DeviceId, SdkDeviceType, StoredIssueLevel,
};
use myxstream_ipc::types::{BoundedVec, Count, Name, Revision, UniqueVec};

use super::ConversionError;
use super::layout;

fn fail(path: &'static str) -> ConversionError {
    ConversionError::at(path)
}

fn revision(
    value: myxstream_deck_model::codec::values::Revision,
    path: &'static str,
) -> Result<Revision, ConversionError> {
    let value = u64::try_from(value.get()).map_err(|_| fail(path))?;
    Count::new(value).ok_or_else(|| fail(path))
}

fn rule(value: &stored::Rule) -> Result<wire::ContextRule, ConversionError> {
    Ok(wire::ContextRule {
        invalid: value
            .invalid
            .as_ref()
            .and_then(|record| super::issue_at(record.error(), StoredIssueLevel::ContextRule)),
        // clone: the wire rule owns both stored identities.
        id: value.id.clone(),
        name: Name::new(value.name.as_str()).map_err(|_| fail("context.rules.name"))?,
        application_class: wire::ApplicationClass::new(value.application_class.as_str())
            .map_err(|_| fail("context.rules.applicationClass"))?,
        // clone: the wire rule owns both stored identities.
        profile_id: value.profile_id.clone(),
        enabled: value.enabled,
        priority: wire::Priority::new(value.priority.get())
            .ok_or_else(|| fail("context.rules.priority"))?,
        workspace: value
            .workspace
            .as_ref()
            .map(|workspace| wire::Workspace::new(workspace.as_str()))
            .transpose()
            .map_err(|_| fail("context.rules.workspace"))?,
    })
}

fn context(value: &stored::Collection) -> Result<wire::ContextPolicy, ConversionError> {
    let rules = value
        .context
        .rules
        .iter()
        .map(rule)
        .collect::<Result<Vec<_>, _>>()?;
    wire::ContextPolicy::new(wire::ContextPolicyParts {
        invalid_default: value
            .context
            .invalid_default
            .as_ref()
            .and_then(|record| super::issue_at(record.error(), StoredIssueLevel::ContextDefault)),
        enabled: value.context.enabled,
        default_profile_id: value.context.default_profile_id.clone(), // clone: the wire policy owns the stored default identity.
        rules: BoundedVec::new(rules).map_err(|_| fail("context.rules"))?,
    })
    .map_err(|_| fail("context.rules"))
}

fn bundle(value: &stored::BundleSource) -> Result<wire::BundleSource, ConversionError> {
    Ok(wire::BundleSource {
        // clone: the wire provenance owns the installation identity.
        installation_id: value.installation_id.clone(),
        profile_name: BundledProfileName::new(value.profile_name.as_str())
            .map_err(|_| fail("bundleSource.profileName"))?,
        device_type: SdkDeviceType::new(value.device_type.get())
            .ok_or_else(|| fail("bundleSource.deviceType"))?,
        // clone: the wire provenance owns the archive digest.
        archive_sha256: value.archive_sha256.clone(),
        readonly: value.readonly,
    })
}

pub(crate) fn profile_state(
    id: &myxstream_core::values::Id,
    value: &stored::Profile,
    window: bool,
) -> Result<wire::ProfileState, ConversionError> {
    let committed_revision = revision(value.revision, "profiles.revision")?;
    let empty = BoundedVec::new(Vec::new()).map_err(|_| fail("profiles.session.history"))?;
    let session = wire::SessionState::new(wire::SessionStateParts {
        draft_revision: Count::ZERO,
        draft: None,
        base_revision: None,
        stale: false,
        // clone: undo and redo are distinct owned empty histories.
        undo: empty.clone(),
        redo: empty,
    })
    .map_err(|_| fail("profiles.session"))?;
    wire::ProfileState::new(wire::ProfileStateParts {
        invalid: value
            .invalid
            .as_ref()
            .and_then(|record| super::issue_at(record.error(), StoredIssueLevel::Profile)),
        // clone: the wire profile owns its map-key identity.
        id: id.clone(),
        name: Name::new(value.name.as_str()).map_err(|_| fail("profiles.name"))?,
        revision: committed_revision,
        layout: layout::layout(&value.layout, window)?,
        bundle_source: value.bundle_source.as_ref().map(bundle).transpose()?,
        session,
    })
    .map_err(|_| fail("profiles.session"))
}

/// Builds the complete stored view for one collection. A load starts the
/// authoring stream at revision zero; `catalog_revision` remains the
/// persisted catalogue CAS revision. `window` is whether the device's pages
/// carry the Neo Infobar slot.
///
/// # Errors
///
/// Returns the first stored member that cannot inhabit its wire type.
pub fn authoring_state(
    device_id: &myxstream_core::values::Id,
    catalog_revision: myxstream_deck_model::codec::values::Revision,
    collection: &stored::Collection,
    window: bool,
) -> Result<wire::AuthoringState, ConversionError> {
    // clone: the wire header owns the persisted profile ordering.
    let order = UniqueVec::new(collection.profile_order.clone())
        .map_err(|_| fail("collection.profileOrder"))?;
    let header = wire::CollectionHeader::new(wire::CollectionHeaderParts {
        no_usable_profiles: !collection.profiles.is_empty()
            && collection.context.default_profile_id.is_none()
            && collection.effective_default_profile().is_none(),
        profile_order: order,
        // clone: the wire header owns each persisted selection reference.
        selected_profile_id: collection.selected_profile_id.clone(),
        // clone: the wire header owns each persisted selection reference.
        live_profile_id: collection.live_target().map(|(profile, _)| profile.clone()),
        // clone: the wire header owns each persisted selection reference.
        live_page_id: collection.live_target().map(|(_, page)| page.clone()),
        context: context(collection)?,
    })
    .map_err(|_| fail("collection"))?;
    let profiles = collection
        .profile_order
        .iter()
        .filter_map(|id| collection.profiles.get(id).map(|value| (id, value)))
        .map(|(id, value)| profile_state(id, value, window))
        .collect::<Result<Vec<_>, _>>()?;
    let catalog_revision = revision(catalog_revision, "catalogRevision")?;
    wire::AuthoringState::new(wire::AuthoringStateParts {
        revision: Revision::ZERO,
        // clone: the authoring reply owns the requested device identity.
        device_id: DeviceId::new(device_id.clone()),
        catalog_revision,
        collection: Some(header),
        profiles: BoundedVec::new(profiles).map_err(|_| fail("profiles"))?,
    })
    .map_err(|_| fail("profiles"))
}
