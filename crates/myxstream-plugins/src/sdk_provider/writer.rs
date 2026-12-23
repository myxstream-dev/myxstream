//! Ordered global settings writes and reads, with a fence for online restore.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use myxstream_core::values::{Id, PackageId};
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio::task::JoinHandle;

use super::actor::Actor;
use super::settings::SettingsBackend;
use crate::protocol::outbound::Outbound;
use crate::stores::settings::Settings;

/// Jobs queued per installation.
pub(super) const WRITE_QUEUE: usize = 64;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Origin {
    Plugin,
    Inspector(Id),
    Runtime,
}

#[derive(Debug)]
pub(super) enum Job {
    Global {
        settings: Settings,
        origin: Origin,
    },
    Read {
        origin: Origin,
    },
    Fence {
        reached: oneshot::Sender<()>,
        release: oneshot::Receiver<()>,
    },
}

#[derive(Debug)]
pub(crate) struct Done {
    installation: Id,
    job: Job,
    committed: bool,
}

#[derive(Debug, Default)]
struct WriteGate {
    mutation: Mutex<()>,
    closed: AtomicBool,
}

#[derive(Debug)]
pub(super) struct Writer {
    jobs: mpsc::Sender<Job>,
    gate: Arc<WriteGate>,
    task: JoinHandle<()>,
}

pub(super) struct HeldSettingsReload {
    releases: Vec<oneshot::Sender<()>>,
    reads: Vec<(Id, Origin)>,
}

impl HeldSettingsReload {
    fn hold_read(&mut self, installation: Id, origin: Origin) -> bool {
        if self.reads.len() >= WRITE_QUEUE {
            return false;
        }
        self.reads.push((installation, origin));
        true
    }
}

pub(super) enum SettingsReload {
    Active(HeldSettingsReload),
    Orphaned(HeldSettingsReload),
}

impl Writer {
    pub(super) fn start(
        backend: Arc<dyn SettingsBackend>,
        package: PackageId,
        installation: Id,
        done: mpsc::Sender<Done>,
    ) -> Self {
        let (jobs, mut queue) = mpsc::channel(WRITE_QUEUE);
        let gate = Arc::new(WriteGate::default());
        // clone: the writer task and its command handle share the stop gate.
        let worker_gate = Arc::clone(&gate);
        let task = tokio::spawn(async move {
            while let Some(job) = queue.recv().await {
                if let Job::Fence { reached, release } = job {
                    let _ = reached.send(());
                    let _ = release.await;
                    continue;
                }
                let committed = match &job {
                    Job::Global { settings, .. } => {
                        let _mutation = worker_gate.mutation.lock().await;
                        if worker_gate.closed.load(Ordering::Acquire) {
                            break;
                        }
                        backend.store_global(&package, settings).await.is_ok()
                    }
                    _ => true,
                };
                let finished = Done {
                    // clone: each completion names its installation.
                    installation: installation.clone(),
                    job,
                    committed,
                };
                if done.send(finished).await.is_err() {
                    break;
                }
            }
        });
        Self { jobs, gate, task }
    }

    pub(super) fn fence(&self) -> Option<(oneshot::Receiver<()>, oneshot::Sender<()>)> {
        let (reached, answer) = oneshot::channel();
        let (release, held) = oneshot::channel();
        self.jobs
            .try_send(Job::Fence {
                reached,
                release: held,
            })
            .ok()?;
        Some((answer, release))
    }

    pub(super) async fn quiesce(&self) {
        self.gate.closed.store(true, Ordering::Release);
        let _finished = self.gate.mutation.lock().await;
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Actor {
    pub(super) fn begin_settings_reload(
        &mut self,
        package: PackageId,
    ) -> Result<super::SettingsReloadBarrier, super::SdkError> {
        if let Some(reload) = self.settings_reloads.get_mut(&package) {
            return match reload {
                SettingsReload::Active(_) => Err(super::SdkError::Stopped),
                SettingsReload::Orphaned(held) => {
                    let held = HeldSettingsReload {
                        releases: std::mem::take(&mut held.releases),
                        reads: Vec::new(),
                    };
                    *reload = SettingsReload::Active(held);
                    Ok(super::SettingsReloadBarrier {
                        reached: Vec::new(),
                        adopted: true,
                    })
                }
            };
        }
        let mut reached = Vec::new();
        let mut releases = Vec::new();
        for running in self
            .installations
            .values()
            .filter(|running| running.profile.package == package)
        {
            if let Some(writer) = running.writer.as_ref() {
                let Some((answer, release)) = writer.fence() else {
                    drop(releases);
                    return Err(super::SdkError::Stopped);
                };
                reached.push(answer);
                releases.push(release);
            }
        }
        self.settings_reloads.insert(
            package,
            SettingsReload::Active(HeldSettingsReload {
                releases,
                reads: Vec::new(),
            }),
        );
        Ok(super::SettingsReloadBarrier {
            reached,
            adopted: false,
        })
    }

    pub(super) fn orphan_settings_reload(&mut self, package: &PackageId) {
        let reads = if let Some(reload) = self.settings_reloads.get_mut(package)
            && let SettingsReload::Active(held) = reload
        {
            let orphaned = HeldSettingsReload {
                releases: std::mem::take(&mut held.releases),
                reads: Vec::new(),
            };
            let reads = std::mem::take(&mut held.reads);
            *reload = SettingsReload::Orphaned(orphaned);
            reads
        } else {
            Vec::new()
        };
        for (installation, origin) in reads {
            self.answer_global(&installation, &origin);
        }
    }

    pub(super) fn release_settings_reload(&mut self, package: &PackageId) {
        let reads = match self.settings_reloads.remove(package) {
            Some(SettingsReload::Active(held) | SettingsReload::Orphaned(held)) => {
                drop(held.releases);
                held.reads
            }
            None => Vec::new(),
        };
        for (installation, origin) in reads {
            self.answer_global(&installation, &origin);
        }
    }

    pub(super) fn queue_job(&mut self, installation: &Id, job: Job) -> bool {
        let Some(running) = self.installations.get(installation) else {
            return false;
        };
        if let Some(reload) = self.settings_reloads.get_mut(&running.profile.package)
            && let Job::Read { origin } = &job
        {
            match reload {
                SettingsReload::Active(held) => {
                    return held.hold_read(installation.to_owned(), origin.to_owned());
                }
                SettingsReload::Orphaned(_) => {
                    self.answer_global(installation, origin);
                    return true;
                }
            }
        }
        let queued = running.stored.is_some()
            && running
                .writer
                .as_ref()
                .is_some_and(|writer| writer.jobs.try_send(job).is_ok());
        if !queued {
            self.log_once(
                "settings-refused",
                "a plugin global settings request was refused",
            );
        }
        queued
    }

    pub(super) fn on_done(&mut self, done: Done) {
        if !done.committed {
            self.log_once(
                "settings-refused",
                "a plugin global settings write was refused",
            );
            return;
        }
        match done.job {
            Job::Global { settings, origin } => {
                self.global_committed(&done.installation, settings, &origin);
            }
            Job::Read { origin } => self.answer_global(&done.installation, &origin),
            Job::Fence { .. } => {}
        }
    }

    pub(super) fn global_committed(
        &mut self,
        installation: &Id,
        settings: Settings,
        origin: &Origin,
    ) {
        if let Some(stored) = self
            .installations
            .get_mut(installation)
            .and_then(|running| running.stored.as_mut())
        {
            // clone: the cache keeps a copy; the event carries the other.
            stored.global = settings.clone();
        }
        let event = Outbound::DidReceiveGlobalSettings { settings };
        match origin {
            // The plugin's own set reaches every open inspector of the
            // plugin, not the plugin (GLB-01/02).
            Origin::Plugin | Origin::Runtime => {
                let Ok(frame) = event.encode_for(crate::capabilities::Kind::PageEvent) else {
                    return;
                };
                let sessions: Vec<Id> = self
                    .inspectors
                    .values()
                    .filter(|session| &session.installation == installation && session.registered)
                    // clone: the ids are collected before delivering.
                    .map(|session| session.id.clone())
                    .collect();
                for session in sessions {
                    // clone: each inspector gets its own copy of the frame.
                    self.deliver_to_inspector(&session, frame.clone());
                }
            }
            Origin::Inspector(session) => {
                self.count_settings_change(session);
                self.send_plugin(installation, event);
            }
        }
    }

    fn answer_global(&mut self, installation: &Id, origin: &Origin) {
        let event = Outbound::DidReceiveGlobalSettings {
            settings: self.global(installation),
        };
        match origin {
            // The requesting inspector only (GLB-06).
            Origin::Inspector(session) => {
                if let Ok(frame) = event.encode_for(crate::capabilities::Kind::PageEvent) {
                    self.deliver_to_inspector(session, frame);
                }
            }
            Origin::Plugin | Origin::Runtime => self.send_plugin(installation, event),
        }
    }

    pub(super) fn count_settings_change(&mut self, session: &Id) {
        if let Some(session) = self.inspectors.get_mut(session) {
            session.counters.settings_changed = session.counters.settings_changed.saturating_add(1);
        }
    }
}
#[cfg(test)]
mod tests;
