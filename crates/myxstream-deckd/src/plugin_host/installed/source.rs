//! Bounded chosen-file work shared by inspection and installation.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use myxstream_core::roots::Roots;
use myxstream_ipc::dto::plugin::{errors, installed as wire};
use myxstream_ipc::error::RpcError;
use myxstream_plugins::stores::installed::{Staged, Store};
use tokio::sync::Semaphore;
use tokio::time::{Instant, timeout_at};

use super::store_error;

const PREPARING: u8 = 0;
const PUBLISHING: u8 = 1;
const EXPIRED: u8 = 2;

pub(super) struct Budget {
    pub(super) deadline: Instant,
    phase: AtomicU8,
}

impl Budget {
    pub(super) fn new(duration: Duration) -> Self {
        Self {
            deadline: Instant::now() + duration,
            phase: AtomicU8::new(PREPARING),
        }
    }

    pub(super) fn live(&self) -> bool {
        Instant::now() < self.deadline && self.phase.load(Ordering::Acquire) == PREPARING
    }

    // Expiry and publication race once. After publication starts, the
    // caller gets the outcome of the commit, including any durability error.
    pub(super) fn begin_publication(&self) -> bool {
        self.live()
            && self
                .phase
                .compare_exchange(PREPARING, PUBLISHING, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
    }

    pub(super) fn expire(&self) -> bool {
        self.phase
            .compare_exchange(PREPARING, EXPIRED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
}

pub(super) struct Source {
    roots: Roots,
    available: Arc<Semaphore>,
    #[cfg(test)]
    probe: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Source {
    pub(super) fn new(seams: &super::Seams) -> Self {
        Self {
            // clone: the blocking worker retains the resolved roots.
            roots: seams.roots.clone(),
            available: Arc::new(Semaphore::new(1)),
            #[cfg(test)]
            probe: seams.stage_probe.as_ref().map(Arc::clone),
        }
    }

    pub(super) async fn stage(
        self: &Arc<Self>,
        path: PathBuf,
        budget: Arc<Budget>,
    ) -> Result<Staged, RpcError> {
        let deadline = budget.deadline;
        let task = async {
            let permit = Arc::clone(&self.available) // clone: the worker owns the permit through cleanup.
                .acquire_owned()
                .await
                .map_err(|_| errors::package_store_unavailable())?;
            // clone: the worker may outlive the caller's deadline.
            let source = Arc::clone(self);
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                if !budget.live() {
                    return Err(wire::operation_expired());
                }
                let (file, _) = super::super::open_client_input(&source.roots, &path)?;
                let staged = Store::stage_until(source.roots.data_dir(), file, &|| budget.live())
                    .map_err(|error| store_error(&error))?;
                #[cfg(test)]
                if let Some(probe) = &source.probe {
                    probe();
                }
                if budget.live() {
                    Ok(staged)
                } else {
                    Err(wire::operation_expired())
                }
            })
            .await
            .map_err(|_| errors::package_store_unavailable())?
        };
        timeout_at(deadline, task)
            .await
            .map_err(|_| wire::operation_expired())?
    }
}
