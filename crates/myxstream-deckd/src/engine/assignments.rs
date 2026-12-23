//! Settings ownership follows committed catalogue and draft bindings.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use myxstream_core::roots::Roots;
use myxstream_core::values::{Id, PackageId};
use myxstream_deck_model::codec::deck_state::{Control, Layout};
use myxstream_plugins::stores::installed::Store;
use myxstream_plugins::stores::settings::SettingsStore;
use tokio::sync::{Mutex, MutexGuard, Notify, mpsc};
use tokio::task::{JoinHandle, spawn_blocking};

use super::{Handle, Snapshot, actions::nested_controls};
use crate::error::DeckError;

const QUEUE_CAPACITY: usize = 128;

#[derive(Debug)]
pub(crate) struct SettingsLifecycle {
    // Orders catalogue commits (including persistence) against index
    // commits. Neither plugin stop nor settings I/O takes this gate.
    publication: Mutex<()>,
    work: Arc<Work>,
    updates: mpsc::Sender<Update>,
}

#[derive(Debug, Default)]
struct Work {
    // The settings worker and installed actor serialise all settings work.
    // The catalogue actor only queues work and never takes this mutex.
    gate: Mutex<()>,
    pending: AtomicUsize,
    drained: Notify,
}

struct Update {
    before: Option<Arc<Snapshot>>,
    after: Arc<Snapshot>,
}

pub(super) struct Publication<'a> {
    _gate: MutexGuard<'a, ()>,
    work: &'a Work,
    slot: mpsc::Permit<'a, Update>,
}

impl Publication<'_> {
    fn submit(self, before: Option<Arc<Snapshot>>, after: Arc<Snapshot>) {
        self.work.pending.fetch_add(1, Ordering::Release);
        self.slot.send(Update { before, after });
    }

    pub(super) fn committed(self, before: &Arc<Snapshot>, after: &Arc<Snapshot>) {
        if before.catalog.revision() != after.catalog.revision()
            || before.sessions != after.sessions
            || catalogue_armed(before) != catalogue_armed(after)
            || before.catalog != after.catalog
        {
            // clone: settings work owns both exact heads past the engine reply.
            self.submit(Some(Arc::clone(before)), Arc::clone(after));
        }
    }
}

impl SettingsLifecycle {
    pub(crate) fn start(roots: Roots) -> (Arc<Self>, JoinHandle<()>) {
        let (updates, mut inbox) = mpsc::channel::<Update>(QUEUE_CAPACITY);
        let work = Arc::new(Work::default());
        let worker = Arc::clone(&work); // clone: both transaction actors share the settings fence.
        let task = tokio::spawn(async move {
            let settings = SettingsWorker { roots };
            while let Some(Update { before, after }) = inbox.recv().await {
                let _work = worker.gate.lock().await;
                if let Some(before) = before {
                    settings.reconcile(&before, &after).await;
                } else {
                    settings.initialise(&after).await;
                }
                if worker.pending.fetch_sub(1, Ordering::AcqRel) == 1 {
                    worker.drained.notify_waiters();
                }
            }
        });
        (
            Arc::new(Self {
                publication: Mutex::new(()),
                work,
                updates,
            }),
            task,
        )
    }

    pub(crate) async fn attach(self: &Arc<Self>, engine: &Handle) {
        let Ok(slot) = self.reserve().await else {
            return;
        };
        // clone: the engine submits work for the lifetime of this installed host.
        engine.install_assignment_settings(Arc::clone(self));
        slot.submit(None, engine.committed());
        self.wait_idle().await;
    }

    pub(super) async fn reserve(&self) -> Result<Publication<'_>, DeckError> {
        let gate = self.publication.lock().await;
        // Reserve before persistence so overload cannot lose a committed
        // retirement. The engine never awaits the worker for queue space.
        let slot = self.updates.try_reserve().map_err(|error| {
            tracing::warn!(%error, "plugin settings queue could not admit catalogue mutation");
            DeckError::EngineRequestTimeout
        })?;
        Ok(Publication {
            _gate: gate,
            work: &self.work,
            slot,
        })
    }

    pub(crate) async fn transaction(&self) -> Option<(MutexGuard<'_, ()>, MutexGuard<'_, ()>)> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let work = self.work.gate.lock().await;
                let publication = self.publication.lock().await;
                if self.work.pending.load(Ordering::Acquire) == 0 {
                    return (work, publication);
                }
                drop(publication);
                drop(work);
                self.wait_idle().await;
            }
        })
        .await
        .ok()
    }

    pub(crate) async fn wait_idle(&self) {
        loop {
            let drained = self.work.drained.notified();
            tokio::pin!(drained);
            drained.as_mut().enable();
            if self.work.pending.load(Ordering::Acquire) == 0 {
                return;
            }
            drained.await;
        }
    }
}

struct SettingsWorker {
    roots: Roots,
}

impl SettingsWorker {
    async fn initialise(&self, snapshot: &Snapshot) {
        if !catalogue_armed(snapshot) {
            return;
        }
        let referenced = packages(snapshot);
        // clone: the bounded startup worker keeps its own roots.
        let roots = self.roots.clone();
        let swept = spawn_blocking(move || {
            let installed = Store::read_index(&roots)?;
            if let Err(error) = SettingsStore::sweep_unreferenced(&roots, |package| {
                installed.contains_key(package) || referenced.contains(package)
            }) {
                tracing::warn!(%error, "plugin settings sweep could not read the settings root");
            }
            Ok::<_, myxstream_plugins::stores::installed::Error>(())
        })
        .await;
        if !matches!(swept, Ok(Ok(()))) {
            tracing::warn!("plugin settings sweep could not read the installed index");
        }
    }

    async fn reconcile(&self, before: &Snapshot, after: &Snapshot) {
        if !catalogue_armed(after) {
            return;
        }
        if !catalogue_armed(before) {
            self.initialise(after).await;
            return;
        }
        let retained = packages(after);
        let retired = packages(before)
            .difference(&retained)
            .cloned()
            .collect::<Vec<_>>();
        if !retired.is_empty() {
            // clone: the retirement worker owns its roots.
            let roots = self.roots.clone();
            let purged = spawn_blocking(move || {
                let installed = Store::read_index(&roots)?;
                for package in retired {
                    if !installed.contains_key(&package)
                        && let Err(error) = SettingsStore::remove_package(&roots, &package)
                    {
                        tracing::warn!(plugin = %package, %error, "unreferenced plugin settings could not be removed");
                    }
                }
                Ok::<_, myxstream_plugins::stores::installed::Error>(())
            })
            .await;
            if !matches!(purged, Ok(Ok(()))) {
                tracing::warn!(
                    "unreferenced plugin settings could not be checked against the installed index"
                );
            }
        }
    }
}

pub(crate) fn catalogue_armed(snapshot: &Snapshot) -> bool {
    crate::lifecycle::StartupGc::decide(&snapshot.store_problems, false).resources
}

pub(crate) fn current_layouts<'a>(
    snapshot: &'a Snapshot,
    device: &Id,
    profile: &Id,
    published: &'a Layout,
) -> impl Iterator<Item = &'a Layout> {
    let draft = snapshot
        .sessions
        .get(device)
        .and_then(|profiles| profiles.get(profile))
        .and_then(|session| session.draft.as_ref());
    std::iter::once(published).chain(draft)
}

pub(crate) fn referenced(snapshot: &Snapshot, package: &PackageId) -> bool {
    packages(snapshot).contains(package)
}

fn packages(snapshot: &Snapshot) -> BTreeSet<PackageId> {
    let mut packages = BTreeSet::new();
    for (device, collection) in &snapshot.catalog.state().collections {
        for (profile_id, profile) in &collection.profiles {
            for layout in current_layouts(snapshot, device, profile_id, &profile.layout) {
                for (_, control) in crate::wire::layout_controls(layout) {
                    collect(control, &mut packages);
                }
            }
        }
    }
    packages
}

fn collect(control: &Control, packages: &mut BTreeSet<PackageId>) {
    packages.insert(control.action.plugin.clone()); // clone: the reference set owns the package id.
    for child in nested_controls(control) {
        collect(child, packages);
    }
}
