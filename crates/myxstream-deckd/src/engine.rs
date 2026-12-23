//! The deck mutation actor.
//!
//! The actor owns the admitted catalogue and all session drafts.  A candidate
//! is persisted before it becomes observable, and the synchronous commit
//! hook runs before the request's oneshot is completed.  Consequently an IPC
//! notification enqueued by the hook always precedes the matching reply.
//!
//! handle owns actor requests and timeout projection.
//! runtime_actor owns construction, shutdown, and the mutation loop.
//! reconcile owns restore admission, context refresh, and rollback helpers.
//! tests groups actor tests and shared fixtures by subject.

pub(crate) mod actions;
pub(crate) mod assignments;
pub(crate) mod authoring;
pub(crate) mod catalog;
#[cfg(test)]
mod head_memo_tests;
#[cfg(test)]
mod naming_tests;
mod operations;
mod provider_settings;
pub(crate) use provider_settings::{ControlSettings, get_control as control_in_tree};
#[cfg(test)]
mod revision_floor_tests;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use myxstream_core::values::Id;
use myxstream_deck_model::codec::deck_state::{Catalog, Collection, DeckState};
use myxstream_deck_model::codec::device_settings::DeviceSettingsDocument;
use myxstream_deck_model::context::{ContextDecision, DesktopContext};
use myxstream_deck_model::ids::IdAllocator;
use myxstream_ipc::dto::deck::authoring::Created;
use myxstream_ipc::dto::deck::common::DeviceId;
use myxstream_ipc::dto::deck::status::DeckStoreStatus;
use myxstream_ipc::types::{Count, Id as WireId, Revision, Timestamp};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::error::DeckError;

pub(crate) use actions::ActionContract;
#[cfg(test)]
pub(crate) use actions::PermissiveActions;
pub(crate) use authoring::{HistorySnapshot, Session};
pub(crate) use catalog::{CatalogLoadError, CatalogWriter, CommitOutcome, Persistence};
pub(crate) use operations::validate_archive_collection;

const COMMAND_CAPACITY: usize = 128;
const CONTEXT_HISTORY: usize = 10;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const RESTORE_REQUEST_TIMEOUT: Duration = Duration::from_secs(45);

/// One runtime-only context transition. The device runtime converts this to
/// the wire `ContextTransition` while building `DeviceState`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ContextTransition {
    pub(crate) at: Timestamp,
    pub(crate) context: DesktopContext,
    pub(crate) decision: ContextDecision,
}

/// Immutable committed state.  Drafts are included because D-D1 commits a
/// catalogue revision for every draft change even though their bytes are not
/// persisted.
///
/// Head memo invariant: `catalog` and `sessions` are never mutated once a
/// snapshot is built; a change builds a new snapshot or edits a clone, and a
/// clone starts with an empty memo. An `AuthoringHead` reads only those two
/// fields, never `revision` or any runtime field, so `heads` stays valid for
/// the snapshot's life. The restore and adoption paths may still set
/// `revision` after `changed_heads` has filled the memo, because that
/// revision is computed from the number of changed heads.
#[derive(Clone, Debug)]
pub(crate) struct Snapshot {
    pub(crate) revision: Revision,
    pub(crate) catalog: Catalog,
    pub(crate) settings: BTreeMap<Id, DeviceSettingsDocument>,
    pub(crate) sessions: BTreeMap<Id, BTreeMap<Id, Session>>,
    /// Last real-wire authoring-state size for every admitted device.
    /// A commit replaces only the touched entry.
    pub(crate) authoring_sizes: BTreeMap<Id, usize>,
    provider_values: Arc<provider_settings::ProviderValues>,
    /// Runtime identity of each currently stored top-level control on a deck. A
    /// delete drops the token and a later undo or `control.set` receives a
    /// new one even when a watch receiver coalesces the empty snapshot.
    control_lifetimes: BTreeMap<Id, BTreeMap<Id, Revision>>,
    pub(crate) context_pages: BTreeMap<Id, BTreeMap<Id, Id>>,
    /// Last authoritative desktop observation, shared by every deck. Keeping
    /// it in the engine lets a catalogue edit re-run the policy without waiting
    /// for another compositor event.
    pub(crate) desktop_context: Option<DesktopContext>,
    /// Runtime-only autoswitch decision per device. Desktop observations are
    /// never written into `deck-state.json`.
    pub(crate) context_decisions: BTreeMap<Id, ContextDecision>,
    /// The last ten distinct `(context, decision)` pairs per deck.
    pub(crate) context_transitions: BTreeMap<Id, VecDeque<ContextTransition>>,
    pub(crate) store_problems: Vec<DeckStoreStatus>,
    /// Each device's `AuthoringHead`, built once per snapshot.
    heads: authoring::HeadMemo,
}

impl Snapshot {
    #[must_use]
    pub(crate) fn with_settings(
        catalog: Catalog,
        settings: BTreeMap<Id, DeviceSettingsDocument>,
    ) -> Self {
        let sessions = BTreeMap::new();
        let authoring_sizes =
            authoring::check_session_budgets(&catalog, &sessions, None).unwrap_or_default();
        let desktop_context = DesktopContext {
            available: false,
            application_class: String::new(),
            workspace: String::new(),
            source: String::from("desktop"),
        };
        let context_decisions = catalog
            .state()
            .collections
            .iter()
            .map(|(device, collection)| {
                (
                    device.clone(), // clone: runtime decisions own catalog ids.
                    ContextDecision {
                        mode: String::from("unavailable"),
                        effective_profile_id: collection
                            .live_profile_id
                            .as_ref()
                            .map(|id| id.as_str().to_owned()),
                        rule_id: None,
                        reason: String::from("Desktop context is unavailable"),
                        conflict_rule_ids: Vec::new(),
                    },
                )
            })
            .collect();
        let control_lifetimes =
            reconcile_control_lifetimes(&BTreeMap::new(), &catalog, Revision::ZERO);
        Self {
            revision: Revision::ZERO,
            catalog,
            settings,
            sessions,
            authoring_sizes,
            provider_values: Arc::default(),
            control_lifetimes,
            context_pages: BTreeMap::new(),
            // An explicit unavailable observation prevents startup policy
            // from being mistaken for a real empty application/workspace.
            desktop_context: Some(desktop_context),
            context_decisions,
            context_transitions: BTreeMap::new(),
            store_problems: Vec::new(),
            heads: authoring::HeadMemo::default(),
        }
    }

    /// This snapshot at another stream revision. Nothing an authoring head
    /// reads changes, so the copy shares the head memo.
    fn with_revision(&self, revision: Revision) -> Self {
        Self {
            revision,
            heads: self.heads.share(),
            ..self.clone() // clone: runtime-only state keeps the immutable catalog/settings snapshot.
        }
    }

    pub(crate) fn provider_control(
        &self,
        device: &Id,
        profile: &Id,
        control: &Id,
    ) -> Option<&myxstream_deck_model::codec::deck_state::Control> {
        let layout = &self
            .catalog
            .state()
            .collections
            .get(device)?
            .profiles
            .get(profile)?
            .layout;
        crate::wire::layout_controls(layout)
            .filter(|(_, root)| root.invalid_in_tree().is_none())
            .find_map(|(_, root)| provider_settings::get_control(root, control))
    }

    pub(crate) fn control_lifetime(&self, device: &Id, control: &Id) -> Option<Revision> {
        self.control_lifetimes.get(device)?.get(control).copied()
    }
}

fn collection_control_ids(collection: &Collection) -> BTreeSet<Id> {
    collection
        .profiles
        .values()
        .flat_map(|profile| &profile.layout.pages)
        .flat_map(|page| {
            page.keys
                .iter()
                .chain(&page.dials)
                .chain(std::iter::once(&page.infobar))
        })
        .filter_map(Option::as_deref)
        // clone: the lifetime map owns stable IDs independently of the catalogue snapshot.
        .map(|control| control.id.clone())
        .collect()
}

fn reconcile_control_lifetimes(
    previous: &BTreeMap<Id, BTreeMap<Id, Revision>>,
    catalog: &Catalog,
    created_at: Revision,
) -> BTreeMap<Id, BTreeMap<Id, Revision>> {
    catalog
        .state()
        .collections
        .iter()
        .map(|(device, collection)| {
            let previous = previous.get(device);
            let controls = collection_control_ids(collection)
                .into_iter()
                .map(|id| {
                    let lifetime = previous
                        .and_then(|entries| entries.get(&id))
                        .copied()
                        .unwrap_or(created_at);
                    (id, lifetime)
                })
                .collect();
            (device.to_owned(), controls)
        })
        .collect()
}

/// The profile and page that the deck runtime must deploy.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DeployedTarget {
    pub(crate) profile_id: Id,
    pub(crate) page_id: Id,
}

/// A deployment the runtime has installed for input and providers and queued
/// for rendering. The engine orders these reports with catalogue commits before
/// it reserves a structural revision for the settled device row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DeploymentSettlement {
    pub(crate) device_id: DeviceId,
    pub(crate) snapshot_revision: Revision,
    pub(crate) profile_id: Option<Id>,
    pub(crate) page_id: Option<Id>,
    pub(crate) published_revision: Option<Count>,
}

impl DeploymentSettlement {
    fn changes_row(&self, other: &Self) -> bool {
        self.profile_id != other.profile_id
            || self.page_id != other.page_id
            || self.published_revision != other.published_revision
    }
}

/// Narrow reverse path from Runtime to `DeckEngine`. The latest immutable
/// settlement is retained per device; the bounded `mpsc` carries wake-ups
/// only, so saturation coalesces without losing the newest report.
#[derive(Clone)]
pub(crate) struct DeploymentReporter {
    wake: mpsc::Sender<()>,
    latest: watch::Sender<Arc<BTreeMap<Id, DeploymentSettlement>>>,
    coalesced_wakes: Arc<AtomicU64>,
}

impl fmt::Debug for DeploymentReporter {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DeploymentReporter")
            .finish_non_exhaustive()
    }
}

impl DeploymentReporter {
    pub(crate) fn landed(&self, settlement: DeploymentSettlement) {
        let device_id = settlement.device_id.id().clone(); // clone: the latest-per-device snapshot owns its key.
        let snapshot_revision = settlement.snapshot_revision.get();
        self.latest.send_modify(|latest| {
            Arc::make_mut(latest).insert(device_id.clone(), settlement); // clone: the wake log retains the device identity.
        });
        match self.wake.try_send(()) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(())) => {
                let coalesced = self
                    .coalesced_wakes
                    .fetch_add(1, Ordering::Relaxed)
                    .saturating_add(1);
                if coalesced == 1 || coalesced.is_power_of_two() {
                    tracing::warn!(
                        device_id = device_id.as_str(),
                        snapshot_revision,
                        coalesced,
                        "deck deployment wake queue is full; latest report retained"
                    );
                }
            }
            Err(mpsc::error::TrySendError::Closed(())) => tracing::warn!(
                device_id = device_id.as_str(),
                snapshot_revision,
                "deck deployment report queue is closed"
            ),
        }
    }
}

impl Snapshot {
    pub(crate) fn device_settings_problem(
        &self,
        device: &Id,
    ) -> Option<myxstream_ipc::types::StoreFailure> {
        self.store_problems.iter().find_map(|problem| {
            let info = problem.get();
            if info.store() == myxstream_ipc::types::StoreName::DeviceSettings
                && info
                    .item_id()
                    .is_some_and(|item| item.as_str() == device.as_str())
                && info.state() == myxstream_ipc::types::StoreState::Failed
            {
                info.reason()
            } else {
                None
            }
        })
    }
}

/// Resolve the target to deploy: a valid plugin override,
/// then an enabled context decision (including `unavailable`), then the live
/// pair only when there is no usable decision. Both mutations and rendering
/// call this function so they cannot write and display different targets.
pub(crate) fn desired_target(
    snapshot: &Snapshot,
    device_id: &Id,
    plugin_override: Option<&(Id, Id)>,
) -> Option<DeployedTarget> {
    if snapshot.device_settings_problem(device_id).is_some()
        || snapshot
            .catalog
            .state()
            .devices
            .get(device_id)?
            .invalid
            .is_some()
    {
        return None;
    }
    let collection = snapshot.catalog.state().collections.get(device_id)?;
    desired_target_in(
        collection,
        snapshot.context_decisions.get(device_id),
        snapshot.context_pages.get(device_id),
        plugin_override,
    )
}

pub(crate) fn desired_target_in(
    collection: &Collection,
    decision: Option<&ContextDecision>,
    context_pages: Option<&BTreeMap<Id, Id>>,
    plugin_override: Option<&(Id, Id)>,
) -> Option<DeployedTarget> {
    if collection.invalid.is_some() {
        return None;
    }
    let valid = |profile_id: &Id, page_id: &Id| {
        collection.profiles.get(profile_id).is_some_and(|profile| {
            profile.invalid.is_none() && profile.layout.page(page_id).is_some()
        })
    };
    if let Some((profile_id, page_id)) = plugin_override
        && valid(profile_id, page_id)
    {
        return Some(DeployedTarget {
            profile_id: profile_id.clone(), // clone: the resolved target outlives the override borrow.
            page_id: page_id.clone(), // clone: the resolved target outlives the override borrow.
        });
    }
    if collection.context.enabled
        && let Some(profile_id) = decision
            .and_then(|value| value.effective_profile_id.as_deref())
            .and_then(|id| Id::new(id).ok())
        && let Some(profile) = collection
            .profiles
            .get(&profile_id)
            .filter(|profile| profile.invalid.is_none())
    {
        let page_id = context_pages
            .and_then(|pages| pages.get(&profile_id))
            .filter(|page| profile.layout.page(page).is_some())
            .cloned()
            .or_else(|| {
                profile
                    .layout
                    .first_available_page()
                    .map(|page| page.id.clone()) // clone: the resolved context target owns the page id.
            }); // clone: context fallback stores the published root identity.
        if let Some(page_id) = page_id {
            return Some(DeployedTarget {
                profile_id,
                page_id,
            });
        }
    }
    let (profile_id, page_id) = collection.live_target()?;
    Some(DeployedTarget {
        profile_id: profile_id.clone(), // clone: the resolved target owns the live profile identity.
        page_id: page_id.clone(),       // clone: the resolved target owns the live page identity.
    })
}

/// Identities and rows changed by one operation.  RPC conversion uses this
/// after the actor has adopted the exact committed snapshot.
#[derive(Clone, Debug, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "commit effects track independent reconciliation and protocol flags"
)]
pub(crate) struct Effects {
    pub(crate) device_id: Option<DeviceId>,
    /// The edit evaluated the device's context at the desktop observation time.
    pub(crate) context_refreshed: bool,
    /// Devices whose authoring heads changed in a whole-catalog mutation.
    /// The vector is sorted so notification revisions are deterministic.
    pub(crate) authoring_devices: Vec<DeviceId>,
    pub(crate) profiles: Vec<WireId>,
    pub(crate) removed_profiles: Vec<WireId>,
    pub(crate) created: Created,
    pub(crate) needs_setup_control_ids: myxstream_ipc::types::BoundedVec<WireId, 0, 500>,
    pub(crate) device_changed: bool,
    pub(crate) device_removed: bool,
    /// A retained device was returned to first-run state.
    pub(crate) device_reset: bool,
    /// A native activation explicitly takes display ownership back from an
    /// SDK profile, even when the durable live profile id did not change.
    pub(crate) revoke_plugin_ownership: bool,
    /// `createVirtual` is the one method whose device notification precedes
    /// its authoring notification.
    pub(crate) device_first: bool,
    /// A device backup restore replaced the device's settings document:
    /// the runtime adopts its brightness before the device
    /// is announced.
    pub(crate) settings_restored: bool,
}

/// The observable result at the ordered commit boundary.
#[derive(Clone, Debug)]
pub(crate) struct CommitResult {
    pub(crate) before: Arc<Snapshot>,
    pub(crate) after: Arc<Snapshot>,
    pub(crate) effects: Effects,
    /// Whether catalogue or editing-session authoring changed. Runtime-only
    /// context navigation advances the stream revision but remains false.
    pub(crate) changed: bool,
    pub(crate) authoring_changed: bool,
    /// Stream revision for this particular structural notification. The
    /// final committed snapshot remains shared across all notifications.
    pub(crate) notification_revision: Revision,
}

/// Notification seam.  Implementations must not await: the actor invokes it
/// after state publication and before completing the request.
pub(crate) trait CommitSink: Send + Sync + fmt::Debug {
    fn publish(&self, result: &CommitResult);

    fn control_settings_changed(
        &self,
        _target: &myxstream_actions::events::ControlSettingsTarget,
        _snapshot: &Snapshot,
    ) {
    }
}

/// Profile-to-display hand-off. The device runtime installs its side; the
/// actor invokes it in the method's specified structural-notification order
/// and before the request reply.
pub(crate) trait DisplayHook: Send + Sync + fmt::Debug {
    fn committed(&self, result: &CommitResult);

    /// Project a commit against the last deployment the engine had already
    /// settled. A deployment made from this commit cannot race into its N2.
    fn committed_with_settlement(
        &self,
        result: &CommitResult,
        _settlement: Option<&DeploymentSettlement>,
    ) {
        self.committed(result);
    }

    /// Publish the one actor-ordered N2 for a deployment which changed the
    /// deployed target or published revision.
    fn deployment_settled(
        &self,
        _snapshot: &Arc<Snapshot>,
        _settlement: &DeploymentSettlement,
        _revision: Revision,
    ) {
    }

    /// Publish a daemon-wide status change after its structural revision is
    /// visible. Theme and peer/session status do not belong to one device.
    fn status_changed(&self, _snapshot: &Arc<Snapshot>) {}

    /// Release runtime-owned SDK selection after the engine has adopted the
    /// matching snapshot. `notified` is true only when this commit will emit
    /// its own device notification; an unchanged commit always passes false.
    fn revoke_plugin_ownership(&self, _result: &CommitResult, _notified: bool) {}

    /// The devices a `store.restoreBackup` reload from `before` to `after`
    /// changes for clients, in device order: a `DeviceState` that differs
    /// or appears, or a device record the reload no longer has.
    /// The reload replaced every settings document that
    /// differs between them, so the runtime first adopts their brightness,
    /// and the restored brightness is what is compared and
    /// announced. The actor reserves one revision for each and passes it
    /// back to [`Self::restored`].
    fn restored_devices(
        &self,
        _before: &Snapshot,
        _after: &Snapshot,
        _settlements: &BTreeMap<Id, DeploymentSettlement>,
    ) -> Vec<RestoredDevice> {
        Vec::new()
    }

    /// Announce one device from [`Self::restored_devices`] at the revision
    /// the actor reserved for it, before the restore's `deck.changed`.
    fn restored(&self, _device: RestoredDevice, _revision: Revision) {}
}

/// One device a restore changed: N2 with the projection that
/// was compared, so announcing it cannot fail; N3 for a record the reload
/// no longer has.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum RestoredDevice {
    Changed(Box<myxstream_ipc::dto::deck::device::DeviceState>),
    Removed(DeviceId),
}

/// A mutable candidate available only inside the profile slot.
pub(crate) struct Candidate {
    pub(crate) catalog: CandidateCatalog,
    pub(crate) settings: BTreeMap<Id, DeviceSettingsDocument>,
    pub(crate) settings_change: Option<catalog::SettingsChange>,
    provider_values: Arc<provider_settings::ProviderValues>,
    pub(crate) sessions: BTreeMap<Id, BTreeMap<Id, Session>>,
    pub(crate) context_pages: BTreeMap<Id, BTreeMap<Id, Id>>,
    pub(crate) desktop_context: Option<DesktopContext>,
    pub(crate) context_decisions: BTreeMap<Id, ContextDecision>,
    pub(crate) context_transitions: BTreeMap<Id, VecDeque<ContextTransition>>,
}

pub(crate) struct CandidateCatalog {
    base: Arc<Snapshot>,
    edited: Option<DeckState>,
}

impl Candidate {
    fn clear_provider_values(
        values: &mut Arc<provider_settings::ProviderValues>,
        device: &Id,
        profile: Option<&Id>,
    ) {
        Arc::make_mut(values).retain(|target, _| {
            target.device.as_str() != device.as_str()
                || profile.is_some_and(|profile| target.profile != profile.as_str())
        });
    }
}

impl CandidateCatalog {
    fn new(base: Arc<Snapshot>) -> Self {
        Self { base, edited: None }
    }

    fn changed_at(&self, device: Option<&Id>) -> bool {
        let Some(edited) = self.edited.as_ref() else {
            return false;
        };
        let Some(device) = device else {
            return edited != self.base.catalog.state();
        };
        edited.devices.get(device) != self.base.catalog.state().devices.get(device)
            || edited.collections.get(device) != self.base.catalog.state().collections.get(device)
    }

    fn take_edited(&mut self) -> Option<DeckState> {
        self.edited.take()
    }
}

impl std::ops::Deref for CandidateCatalog {
    type Target = DeckState;

    fn deref(&self) -> &Self::Target {
        self.edited
            .as_ref()
            .unwrap_or_else(|| self.base.catalog.state())
    }
}

impl std::ops::DerefMut for CandidateCatalog {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.edited
            // clone: a mutation owns an isolated copy-on-write catalogue candidate.
            .get_or_insert_with(|| self.base.catalog.state().clone())
    }
}

type Edit = Box<
    dyn FnOnce(&mut Candidate, &mut IdAllocator, &dyn ActionContract) -> Result<Effects, DeckError>
        + Send,
>;
type RevisionPublish = Box<dyn FnOnce(Revision) + Send>;
/// Publishes the restore's `deck.changed` from the actor.
type StatusPublish = Box<dyn FnOnce(&Arc<Snapshot>) + Send>;
pub(crate) type Rollback = Box<dyn FnOnce() -> Result<(), DeckError> + Send>;
type BeforePersist = Box<dyn FnOnce() -> Result<Rollback, DeckError> + Send>;

struct Mutation {
    expected: Option<Revision>,
    edit: Edit,
    before_persist: Option<BeforePersist>,
    archive_admission: Option<ArchiveAdmission>,
    reply: oneshot::Sender<Result<CommitResult, DeckError>>,
}

/// Two-phase hand-off from an archive RPC deadline into the profile slot.
/// The actor first returns the continuation sender, then waits for the RPC
/// coordinator to confirm that its admission deadline did not win the race.
pub(crate) struct ArchiveAdmission(oneshot::Sender<oneshot::Sender<()>>);

impl ArchiveAdmission {
    pub(crate) fn channel() -> (Self, oneshot::Receiver<oneshot::Sender<()>>) {
        let (admitted, wait) = oneshot::channel();
        (Self(admitted), wait)
    }

    async fn enter(self) -> bool {
        let (proceed, confirmed) = oneshot::channel();
        self.0.send(proceed).is_ok() && confirmed.await.is_ok()
    }
}

enum Message {
    Read(oneshot::Sender<Arc<Snapshot>>),
    RuntimeChanged(oneshot::Sender<Result<Arc<Snapshot>, DeckError>>),
    RuntimeChangedProjected(DeviceId, oneshot::Sender<ProjectedRuntimeResult>),
    RuntimeStatusChanged(oneshot::Sender<Result<Arc<Snapshot>, DeckError>>),
    RuntimeChangedNotified(DeviceId, oneshot::Sender<Result<Arc<Snapshot>, DeckError>>),
    Mutate(Mutation),
    ProviderSettings {
        target: myxstream_actions::events::ControlSettingsTarget,
        values: ControlSettings,
        reply: oneshot::Sender<bool>,
    },
    AdvanceRevision {
        publish: Option<RevisionPublish>,
        reply: oneshot::Sender<Result<Revision, DeckError>>,
    },
    RestoreBackup {
        store: myxstream_ipc::dto::deck::store::BackupStore,
        item: Option<String>,
        publish: Option<StatusPublish>,
        reply: oneshot::Sender<Result<myxstream_ipc::dto::deck::store::StatusResult, DeckError>>,
    },
    OwnerStoreRestorePreflight {
        store: myxstream_ipc::dto::deck::store::BackupStore,
        reply: oneshot::Sender<Result<(), DeckError>>,
    },
    OwnerStoreRestored {
        status: DeckStoreStatus,
        clear_item: Option<myxstream_ipc::types::StoreItemId>,
        reply: oneshot::Sender<Result<myxstream_ipc::dto::deck::store::StatusResult, DeckError>>,
    },
    PresentationStoreStatus {
        status: Option<DeckStoreStatus>,
        operation: u64,
        store: Arc<crate::presentation::PresentationStore>,
        reply: oneshot::Sender<Result<(), DeckError>>,
    },
    Stop(oneshot::Sender<()>),
    #[cfg(test)]
    Stall {
        entered: oneshot::Sender<()>,
        release: oneshot::Receiver<()>,
    },
}

type ProjectedRuntimeResult = Result<(Arc<Snapshot>, Option<DeploymentSettlement>), DeckError>;

/// Cloneable front door used by RPC handlers and later runtime actors.
#[derive(Clone)]
pub(crate) struct Handle {
    commands: mpsc::Sender<Message>,
    deployment_reporter: DeploymentReporter,
    state: watch::Receiver<Arc<Snapshot>>,
    sink: watch::Sender<Option<Arc<dyn CommitSink>>>,
    display: watch::Sender<Option<Arc<dyn DisplayHook>>>,
    assignment_settings: watch::Sender<Option<Arc<assignments::SettingsLifecycle>>>,
    actions: Arc<dyn ActionContract>,
    control_test: Arc<Semaphore>,
    artwork: Option<crate::assets::ArtworkAdmission>,
    #[cfg(test)]
    mutation_sent: Arc<(std::sync::atomic::AtomicUsize, tokio::sync::Notify)>,
}

impl fmt::Debug for Handle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DeckEngineHandle")
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy)]
enum RequestTimeout {
    EngineRead,
    EngineMutation,
    StorageRead,
    StorageMutation,
}

impl RequestTimeout {
    const fn error(self) -> DeckError {
        match self {
            Self::EngineRead => DeckError::EngineRequestTimeout,
            Self::EngineMutation => DeckError::EngineMutationTimeout,
            Self::StorageRead => DeckError::StorageRequestTimeout,
            Self::StorageMutation => DeckError::StorageMutationTimeout,
        }
    }
}

#[cfg(test)]
pub(crate) use tests::{
    shipped_builtin_actions, shipped_builtin_bound_presentation, shipped_builtin_live_presentation,
    shipped_builtin_registry,
};

#[cfg(test)]
mod tests;

mod handle;
mod runtime_actor;
#[cfg(test)]
pub(crate) use runtime_actor::spawn;
#[cfg(test)]
use runtime_actor::*;
pub(crate) use runtime_actor::{DeckEngine, spawn_loaded};
mod reconcile;
use reconcile::{
    Installed, adoption_effects, at_revision, authoring_notification_count,
    authoring_notification_devices, changed_heads, floor_installed, internal, prepare_mutation,
    refresh_context, refresh_snapshot_context, rollback_staged, system_timestamp,
};
