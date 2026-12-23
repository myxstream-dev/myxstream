//! Validation responsibilities.

use crate::wire::wire_invariant;

use super::{
    ArchiveAdmission, BoundedVec, Count, DeckError, DeckTopic, Duration, Future, Hub, Int,
    MethodName, Notification, Revision, Route, RpcError, Snapshot, StoreState, device, engine,
};

pub(super) fn raw_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len().saturating_mul(2));
    for byte in bytes {
        text.push(char::from(
            DIGITS.get(usize::from(byte >> 4)).copied().unwrap_or(b'0'),
        ));
        text.push(char::from(
            DIGITS
                .get(usize::from(byte & 0x0f))
                .copied()
                .unwrap_or(b'0'),
        ));
    }
    text
}

pub(super) fn merge_store_health(
    runtime: myxstream_ipc::dto::deck::status::DeckStatus,
    state: &Snapshot,
) -> Result<myxstream_ipc::dto::deck::status::DeckStatus, DeckError> {
    let mut status = runtime.into_parts();
    let mut problems = status.store_problems.into_vec();
    for problem in store_health_rows(state)? {
        if let Some(index) = problems
            .iter()
            .position(|current| current.store() == problem.store())
        {
            if let Some(current) = problems.get_mut(index) {
                *current = problem;
            }
        } else {
            problems.push(problem);
        }
    }
    problems.sort_by_key(|problem| {
        let rank = match problem.get().state() {
            StoreState::Failed => 0,
            StoreState::DurabilityUncertain => 1,
            StoreState::Armed => 2,
        };
        (rank, problem.get().store())
    });
    let more = problems.len().saturating_sub(2);
    problems.truncate(2);
    status.store_problems = BoundedVec::new(problems).map_err(|error| {
        wire_invariant("merge_store_health", "storeProblems", error.reason(), None)
    })?;
    status.more_store_problems = Int::new(
        i64::try_from(more).map_err(|_| DeckError::Internal("snapshot store count exceeds i64"))?,
    )
    .ok_or(DeckError::Internal(
        "snapshot store count is outside the wire range",
    ))?;
    myxstream_ipc::dto::deck::status::DeckStatus::new(status)
        .map_err(|error| wire_invariant("merge_store_health", "DeckStatus", error.reason(), None))
}

/// The wire status keeps one summary per store. The snapshot holds
/// individual rejected device-settings items for the per-device read.
pub(super) fn store_health_rows(
    state: &Snapshot,
) -> Result<Vec<myxstream_ipc::dto::deck::status::DeckStoreStatus>, DeckError> {
    use myxstream_ipc::dto::deck::status::DeckStoreStatus;
    use myxstream_ipc::types::StoreStatus;
    let mut rows = Vec::new();
    for store in myxstream_ipc::dto::deck::values::DeckStore::ALL {
        let mut entries = state
            .store_problems
            .iter()
            .filter(|row| row.store() == store);
        let Some(first) = entries.next() else {
            continue;
        };
        let count = entries.fold(first.get().failed_count().get(), |count, row| {
            count.saturating_add(row.get().failed_count().get())
        });
        let status = first.get();
        let row = StoreStatus::new(
            status.store(),
            status.item_id().cloned(), // clone: the wire summary owns the first affected item identity.
            Count::new(count).unwrap_or(Count::MAX),
            status.state(),
            status.path().to_owned(),
            status.reason(),
        )
        .and_then(DeckStoreStatus::new)
        .map_err(|error| {
            wire_invariant("store_health_rows", "storeProblems", error.reason(), None)
        })?;
        rows.push(row);
    }
    Ok(rows)
}

pub(super) fn restored_plugin_notification(
    notification: myxstream_ipc::dto::plugin::PluginNotification,
    revision: Revision,
) -> myxstream_ipc::dto::plugin::PluginNotification {
    use myxstream_ipc::dto::plugin::PluginNotification;
    match notification {
        PluginNotification::CatalogChanged(_) => PluginNotification::CatalogChanged(
            myxstream_ipc::dto::plugin::notifications::RevisionParams { revision },
        ),
        PluginNotification::LifecycleChanged(mut params) => {
            params.revision = revision;
            PluginNotification::LifecycleChanged(params)
        }
        other => other,
    }
}

pub(super) fn validate_visual_hardware(value: &device::DeviceState) -> Result<(), DeckError> {
    validate_hardware(value)?;
    if value.parts().capabilities.visual {
        Ok(())
    } else {
        Err(DeckError::NoDisplay)
    }
}

pub(super) fn validate_hardware(value: &device::DeviceState) -> Result<(), DeckError> {
    if value.parts().is_virtual {
        Err(DeckError::VirtualDevice)
    } else if !value.parts().connected {
        Err(DeckError::Disconnected)
    } else {
        Ok(())
    }
}

pub(super) fn validate_connected(value: &device::DeviceState) -> Result<(), DeckError> {
    if value.parts().connected {
        Ok(())
    } else {
        Err(DeckError::Disconnected)
    }
}

pub(super) fn select_format3_product_id(
    record: &myxstream_deck_model::codec::deck_state::Device,
    stored_device_type: Option<i64>,
    observed: Option<(bool, u16)>,
) -> Result<u16, DeckError> {
    if record.virtual_device {
        return stored_device_type
            .and_then(crate::interchange::format3::single_product_id_for_device_type)
            .ok_or(DeckError::NotBundledProfile);
    }
    let descriptor = record
        .descriptor_id
        .registry()
        .ok_or(DeckError::NotBundledProfile)?;
    let product_id = if let [product_id] = descriptor.pids {
        *product_id
    } else {
        let (connected, product_id) = observed.ok_or(DeckError::Format3RevisionDisconnected)?;
        if !connected {
            return Err(DeckError::Format3RevisionDisconnected);
        }
        if !descriptor.pids.contains(&product_id) {
            return Err(DeckError::NotBundledProfile);
        }
        product_id
    };
    crate::interchange::format3::model_for_product_id(product_id)
        .map(|_| product_id)
        .ok_or(DeckError::NotBundledProfile)
}

/// Validate the complete saved-draft address before a runtime/audio/desktop
/// test is allowed to run. This is intentionally ahead of the runtime seam:
/// no external state can change for an out-of-geometry or stale request.
pub(super) fn validate_control_test(
    snapshot: &Snapshot,
    params: &device::TestControlParams,
) -> Result<(), DeckError> {
    let current = engine::authoring::catalog_revision(&snapshot.catalog)?;
    if params.expected_revision != current {
        return Err(DeckError::ConfigurationChanged(current));
    }
    let device_id = params.slot.device_id.id();
    let _record = snapshot
        .catalog
        .state()
        .devices
        .get(device_id)
        // clone: the error owns the rejected request identifier.
        .ok_or_else(|| DeckError::UnknownDeck(params.slot.device_id.clone()))?;
    let collection = snapshot
        .catalog
        .state()
        .collections
        .get(device_id)
        .ok_or(DeckError::NotPrepared)?;
    let profile = collection
        .profiles
        .get(&params.profile_id)
        // clone: the error owns the rejected request identifier.
        .ok_or_else(|| DeckError::UnknownProfile(params.profile_id.clone()))?;
    let layout = snapshot
        .sessions
        .get(device_id)
        .and_then(|sessions| sessions.get(&params.profile_id))
        .and_then(|session| session.draft.as_ref())
        .unwrap_or(&profile.layout);
    let page = layout
        .page(&params.page_id)
        // clone: the error owns the rejected request identifier.
        .ok_or_else(|| DeckError::UnknownPage(params.page_id.clone()))?;
    let index = usize::try_from(params.slot.index.get()).map_err(|_| DeckError::OutsideGeometry)?;
    let control = match params.slot.kind {
        myxstream_ipc::dto::deck::common::SlotKind::Key => page.keys.get(index),
        myxstream_ipc::dto::deck::common::SlotKind::Dial => page.dials.get(index),
        myxstream_ipc::dto::deck::common::SlotKind::Infobar => {
            (index == 0).then_some(&page.infobar)
        }
    }
    .ok_or(DeckError::OutsideGeometry)?;
    if control.is_none() {
        return Err(DeckError::EmptySlot);
    }
    Ok(())
}

pub(super) type UniqueIds = myxstream_ipc::types::UniqueVec<myxstream_ipc::types::Id, 0, 10>;

pub(super) fn publish<N: Notification>(hub: &Hub<DeckTopic>, params: &N::Params) {
    if let Some(method) = MethodName::new(N::NAME) {
        let topic = match N::ROUTE {
            Route::Structural(topic) | Route::Realtime(topic) => topic,
            Route::Owned => return,
        };
        hub.publish(topic, &method, params);
    } else {
        tracing::error!(method = N::NAME, "invalid built-in notification name");
    }
}

pub(super) const ARCHIVE_SERVER_BOUND: Duration = Duration::from_secs(50);

pub(super) async fn bounded_archive_read<T>(
    operation: impl Future<Output = Result<T, DeckError>>,
) -> Result<T, DeckError> {
    bounded_archive_read_with(ARCHIVE_SERVER_BOUND, operation).await
}

pub(super) async fn bounded_archive_read_with<T>(
    bound: Duration,
    operation: impl Future<Output = Result<T, DeckError>>,
) -> Result<T, DeckError> {
    tokio::time::timeout(bound, operation)
        .await
        .map_err(|_| DeckError::StorageRequestTimeout)?
}

pub(super) async fn bounded_archive_write<T>(
    operation: impl Future<Output = Result<T, DeckError>>,
) -> Result<T, DeckError> {
    bounded_archive_write_with(ARCHIVE_SERVER_BOUND, operation).await
}

pub(super) async fn bounded_archive_write_with<T>(
    bound: Duration,
    operation: impl Future<Output = Result<T, DeckError>>,
) -> Result<T, DeckError> {
    tokio::time::timeout(bound, operation)
        .await
        .map_err(|_| DeckError::StorageMutationTimeout)?
}

pub(super) async fn bounded_archive_mutation<T, F, Fut>(operation: F) -> Result<T, DeckError>
where
    F: FnOnce(ArchiveAdmission) -> Fut,
    Fut: Future<Output = Result<T, DeckError>>,
{
    bounded_archive_mutation_with(ARCHIVE_SERVER_BOUND, operation).await
}

pub(super) async fn bounded_archive_mutation_with<T, F, Fut>(
    bound: Duration,
    operation: F,
) -> Result<T, DeckError>
where
    F: FnOnce(ArchiveAdmission) -> Fut,
    Fut: Future<Output = Result<T, DeckError>>,
{
    let (admission, mut admitted) = ArchiveAdmission::channel();
    let operation = operation(admission);
    tokio::pin!(operation);
    let deadline = tokio::time::sleep(bound);
    tokio::pin!(deadline);
    tokio::select! {
        biased;
        result = &mut operation => result,
        acknowledgement = &mut admitted => {
            let proceed = acknowledgement
                .map_err(|_| DeckError::Internal("archive mutation admission closed"))?;
            proceed
                .send(())
                .map_err(|()| DeckError::Internal("archive mutation admission was abandoned"))?;
            operation.await
        }
        () = &mut deadline => {
            Err(DeckError::StorageRequestTimeout)
        }
    }
}

pub(super) fn internal() -> RpcError {
    RpcError::internal()
}
