//! Admission and serial desktop launches for installed plugin links.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use myxstream_actions::capabilities::CapabilityRequest;
use myxstream_core::values::PackageId;
use myxstream_plugins::sdk_provider::{HostNotice, open_url_scheme};
use serde_json::{Map, Value};
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior, interval_at, timeout};

use crate::desktop::DesktopActionSeam;

const WINDOW: Duration = Duration::from_secs(10);
const OPEN_LIMIT: usize = 10;
const QUEUE_LIMIT: usize = 256;
pub(crate) const LAUNCH_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Rate {
    starts: VecDeque<Instant>,
    queued: usize,
    dropped: u64,
    last_warning: Option<Instant>,
}

impl Rate {
    fn expire(&mut self, now: Instant) {
        while self
            .starts
            .front()
            .is_some_and(|time| now.duration_since(*time) >= WINDOW)
        {
            self.starts.pop_front();
        }
    }
}

#[derive(Default)]
struct Queue {
    pending: VecDeque<(PackageId, String)>,
    rates: BTreeMap<PackageId, Rate>,
}

impl Queue {
    fn admit(&mut self, notice: HostNotice) {
        let HostNotice::OpenUrl { plugin, url } = notice;
        if open_url_scheme(&url).is_none() {
            return;
        }
        let rate = self.rates.entry(plugin.clone()).or_default(); // clone: both the limiter and queued launch retain the package id.
        rate.expire(Instant::now());
        // Pending requests reserve their start so a backlog cannot cause a
        // burst when a stalled opener relinquishes the slot.
        if rate.starts.len() + rate.queued >= OPEN_LIMIT || self.pending.len() >= QUEUE_LIMIT {
            rate.dropped = rate.dropped.saturating_add(1);
            return;
        }
        rate.queued += 1;
        self.pending.push_back((plugin, url));
    }

    fn start(&mut self) -> Option<(PackageId, String)> {
        let (plugin, url) = self.pending.pop_front()?;
        if let Some(rate) = self.rates.get_mut(&plugin) {
            let now = Instant::now();
            rate.expire(now);
            rate.queued = rate.queued.saturating_sub(1);
            rate.starts.push_back(now);
        }
        Some((plugin, url))
    }

    fn report_dropped(&mut self) {
        let now = Instant::now();
        self.rates.retain(|plugin, rate| {
            rate.expire(now);
            let can_warn = rate
                .last_warning
                .is_none_or(|time| now.duration_since(time) >= WINDOW);
            if can_warn && rate.dropped != 0 {
                let count = std::mem::take(&mut rate.dropped);
                tracing::warn!(%plugin, count, "plugin URL opens dropped");
                rate.last_warning = Some(now);
                return true;
            }
            !can_warn || rate.queued != 0 || !rate.starts.is_empty()
        });
    }
}

pub(super) async fn run(
    mut notices: mpsc::Receiver<HostNotice>,
    opener: Arc<dyn DesktopActionSeam>,
) {
    let mut queue = Queue::default();
    let mut warnings = interval_at(Instant::now() + WINDOW, WINDOW);
    warnings.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut receiving = true;
    loop {
        if let Some((plugin, url)) = queue.start() {
            let opening = open(opener.as_ref(), plugin, url);
            tokio::pin!(opening);
            loop {
                tokio::select! {
                    biased;
                    _ = warnings.tick() => queue.report_dropped(),
                    () = &mut opening => break,
                    notice = notices.recv(), if receiving => match notice {
                        Some(notice) => queue.admit(notice),
                        None => receiving = false,
                    },
                }
            }
        } else if receiving {
            tokio::select! {
                biased;
                _ = warnings.tick() => queue.report_dropped(),
                notice = notices.recv() => match notice {
                    Some(notice) => queue.admit(notice),
                    None => receiving = false,
                },
            }
        } else {
            break;
        }
    }
}

async fn open(opener: &dyn DesktopActionSeam, plugin: PackageId, url: String) {
    let Some(scheme) = open_url_scheme(&url).map(str::to_owned) else {
        return;
    };
    let request = CapabilityRequest {
        operation: "desktop.openPluginUrl".to_owned(),
        arguments: Map::from_iter([("url".to_owned(), Value::String(url))]),
    };
    match timeout(LAUNCH_TIMEOUT, opener.invoke(request)).await {
        Ok(Ok(_)) => tracing::info!(%plugin, %scheme, "opened plugin URL"),
        Ok(Err(_)) => tracing::warn!(%plugin, %scheme, "desktop could not open plugin URL"),
        Err(_) => tracing::warn!(%plugin, %scheme, "plugin URL launch timed out"),
    }
}
