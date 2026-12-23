//! Bounded, path-redacted audiod diagnostics.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use myxstream_core::timestamp::Timestamp as CoreTimestamp;
use myxstream_ipc::dto::audio::diagnostics::{
    AppId, AudioDiagnostics, Component, Counters, DaemonState, DiagnosticName, DiagnosticsBounds,
    ModelCounts, SessionDiagnostics, StoreHealth, StoreHealths, Timing,
};
use myxstream_ipc::dto::audio::mixer::AudioBackend;
use myxstream_ipc::dto::audio::model::Persistence;
use myxstream_ipc::dto::audio::values::{BoundedMap, NonNegativeRange, Quantised};
use myxstream_ipc::dto::system::IpcCounters;
use myxstream_ipc::types::{BoundedVec, Count, Float, Int, Text, Timestamp};

use crate::engine::Snapshot;
use crate::error::AudioError;

const TIMING_WINDOW: usize = 512;

#[derive(Debug, Default)]
struct TimingWindow {
    count: u64,
    samples: VecDeque<f64>,
}

impl TimingWindow {
    fn observe(&mut self, elapsed: Duration) {
        self.count = self.count.saturating_add(1);
        if self.samples.len() == TIMING_WINDOW {
            self.samples.pop_front();
        }
        self.samples.push_back(elapsed.as_secs_f64() * 1_000.0);
    }

    fn snapshot(&self) -> TimingImage {
        TimingImage {
            count: self.count,
            samples: self.samples.iter().copied().collect(),
        }
    }
}

fn lock_timing(window: &Mutex<TimingWindow>) -> MutexGuard<'_, TimingWindow> {
    window.lock().unwrap_or_else(|poisoned| {
        tracing::error!("diagnostics timing lock poisoned; recovering samples");
        window.clear_poison();
        poisoned.into_inner()
    })
}

#[derive(Debug, Default)]
struct EngineMetricsInner {
    starts: AtomicU64,
    pin_reconciliations: AtomicU64,
    pin_reconciliation_failures: AtomicU64,
    output_discovery_passes: AtomicU64,
    output_discovery_failures: AtomicU64,
    host_reapplies: AtomicU64,
    host_failures: AtomicU64,
    mutation: Mutex<TimingWindow>,
    pin_reconcile: Mutex<TimingWindow>,
}

/// Session-local counters and bounded timing windows shared by the engine
/// actor and diagnostics RPC. No guard crosses an await.
#[derive(Clone, Debug, Default)]
pub(crate) struct EngineMetrics(Arc<EngineMetricsInner>);

impl EngineMetrics {
    pub(crate) fn ready(&self) {
        self.0.starts.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn pin_started(&self) {
        self.0.pin_reconciliations.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn pin_finished(&self, started: Instant, failed: bool) {
        if failed {
            self.0
                .pin_reconciliation_failures
                .fetch_add(1, Ordering::Relaxed);
        }
        lock_timing(&self.0.pin_reconcile).observe(started.elapsed());
    }

    pub(crate) fn output_finished(&self, discovered: bool, failed: bool) {
        if discovered {
            self.0
                .output_discovery_passes
                .fetch_add(1, Ordering::Relaxed);
        }
        if failed {
            self.0
                .output_discovery_failures
                .fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(crate) fn host_reapply_started(&self) {
        self.0.host_reapplies.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn host_failed(&self) {
        self.0.host_failures.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn mutation_finished(&self, started: Instant) {
        lock_timing(&self.0.mutation).observe(started.elapsed());
    }

    fn snapshot(&self) -> EngineMetricsImage {
        EngineMetricsImage {
            starts: self.0.starts.load(Ordering::Relaxed),
            pin_reconciliations: self.0.pin_reconciliations.load(Ordering::Relaxed),
            pin_reconciliation_failures: self.0.pin_reconciliation_failures.load(Ordering::Relaxed),
            output_discovery_passes: self.0.output_discovery_passes.load(Ordering::Relaxed),
            output_discovery_failures: self.0.output_discovery_failures.load(Ordering::Relaxed),
            host_reapplies: self.0.host_reapplies.load(Ordering::Relaxed),
            host_failures: self.0.host_failures.load(Ordering::Relaxed),
            mutation: lock_timing(&self.0.mutation).snapshot(),
            pin_reconcile: lock_timing(&self.0.pin_reconcile).snapshot(),
        }
    }
}

#[derive(Clone, Debug, Default)]
struct TimingImage {
    count: u64,
    samples: Vec<f64>,
}

#[derive(Clone, Debug, Default)]
struct EngineMetricsImage {
    starts: u64,
    pin_reconciliations: u64,
    pin_reconciliation_failures: u64,
    output_discovery_passes: u64,
    output_discovery_failures: u64,
    host_reapplies: u64,
    host_failures: u64,
    mutation: TimingImage,
    pin_reconcile: TimingImage,
}

fn timing(TimingImage { count, mut samples }: TimingImage) -> Result<Timing, AudioError> {
    samples.sort_by(f64::total_cmp);
    let rounded = |value: f64| (value * 1_000.0).round_ties_even() / 1_000.0;
    let percentile = |numerator: usize, denominator: usize| {
        if samples.is_empty() {
            return 0.0;
        }
        let rank = samples
            .len()
            .saturating_mul(numerator)
            .div_ceil(denominator);
        samples
            .get(rank.saturating_sub(1))
            .copied()
            .map_or(0.0, rounded)
    };
    let value = |value| {
        Float::<NonNegativeRange>::new(value)
            .ok_or(AudioError::Internal("invalid diagnostics timing"))
    };
    Ok(Timing {
        count: Count::new(count).unwrap_or(Count::MAX),
        window_count: Count::new(u64::try_from(samples.len()).unwrap_or(u64::MAX))
            .unwrap_or(Count::MAX),
        p50_ms: value(percentile(50, 100))?,
        p95_ms: value(percentile(95, 100))?,
        max_ms: value(samples.last().copied().map_or(0.0, rounded))?,
    })
}

#[derive(Clone, Debug)]
pub(crate) struct Diagnostics {
    started: Instant,
    metrics: EngineMetrics,
    realtime: myxstream_mixer::backend::RealtimePath,
}

impl Diagnostics {
    pub(crate) fn new(
        metrics: EngineMetrics,
        realtime: myxstream_mixer::backend::RealtimePath,
    ) -> Self {
        Self {
            started: Instant::now(),
            metrics,
            realtime,
        }
    }

    #[expect(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "the bounded diagnostics schema and its independent state sources are assembled explicitly in one place"
    )]
    pub(crate) fn snapshot(
        &self,
        state: &Snapshot,
        persistence: &Persistence,
        ipc: IpcCounters,
        device_rows_omitted: usize,
        meter_watches: usize,
        device_monitor_resolution_failures: usize,
        scope_taps: usize,
    ) -> Result<AudioDiagnostics, AudioError> {
        let count = |value: usize| {
            u64::try_from(value)
                .ok()
                .and_then(Count::new)
                .ok_or(AudioError::Internal("diagnostics count overflow"))
        };
        let name = |value: &str| {
            DiagnosticName::new(value)
                .map_err(|_| AudioError::Internal("invalid diagnostics metric name"))
        };
        let metrics = self.metrics.snapshot();
        let metric_count = |value: u64| Count::new(value).unwrap_or(Count::MAX);
        let mut counters = [
            ("starts", metric_count(metrics.starts)),
            (
                "pinReconciliations",
                metric_count(metrics.pin_reconciliations),
            ),
            (
                "pinReconciliationFailures",
                metric_count(metrics.pin_reconciliation_failures),
            ),
            (
                "outputDiscoveryPasses",
                metric_count(metrics.output_discovery_passes),
            ),
            (
                "outputDiscoveryFailures",
                metric_count(metrics.output_discovery_failures),
            ),
            ("hostReapplies", metric_count(metrics.host_reapplies)),
            ("hostFailures", metric_count(metrics.host_failures)),
        ];
        counters.sort_unstable();
        let counters = Counters::new(
            counters
                .into_iter()
                .map(|(metric, value)| name(metric).map(|metric| (metric, value)))
                .collect::<Result<Vec<_>, _>>()?,
        )
        .map_err(|_| AudioError::Internal("invalid diagnostics counters"))?;
        let meter_watches = u32::try_from(meter_watches)
            .map_err(|_| AudioError::Internal("meter watch count overflow"))?;
        let gauges = BoundedMap::new(vec![
            (
                name("deviceRowsOmitted")?,
                Float::<NonNegativeRange>::new(
                    u32::try_from(device_rows_omitted).map_or(f64::from(u32::MAX), f64::from),
                )
                .ok_or(AudioError::Internal("invalid omitted device row count"))?,
            ),
            (
                name("deviceMonitorResolutionFailures")?,
                Float::<NonNegativeRange>::new(
                    u32::try_from(device_monitor_resolution_failures)
                        .map_or(f64::from(u32::MAX), f64::from),
                )
                .ok_or(AudioError::Internal("invalid device failure count"))?,
            ),
            (
                name("meterWatches")?,
                Float::<NonNegativeRange>::new(f64::from(meter_watches))
                    .ok_or(AudioError::Internal("invalid meter watch count"))?,
            ),
            (
                name("scopeTaps")?,
                Float::<NonNegativeRange>::new(
                    u32::try_from(scope_taps).map_or(f64::from(u32::MAX), f64::from),
                )
                .ok_or(AudioError::Internal("invalid scope tap count"))?,
            ),
        ])
        .map_err(|_| AudioError::Internal("invalid diagnostics gauges"))?;
        let timings = BoundedMap::new(vec![
            (name("mutation")?, timing(metrics.mutation)?),
            (name("pinReconcile")?, timing(metrics.pin_reconcile)?),
        ])
        .map_err(|_| AudioError::Internal("invalid diagnostics timings"))?;
        let persistence = persistence
            .as_slice()
            .iter()
            .map(|status| StoreHealth {
                store: status.store(),
                state: status.get().state(),
                reason: status.get().reason(),
            })
            .collect();
        let now = CoreTimestamp::new(time::OffsetDateTime::now_utc())
            .map_err(|_| AudioError::Internal("system clock outside timestamp range"))?;
        Ok(AudioDiagnostics {
            schema_version: Int::new(1)
                .ok_or(AudioError::Internal("invalid diagnostics schema"))?,
            generated_at: Timestamp::new(now)
                .map_err(|_| AudioError::Internal("system clock outside timestamp range"))?,
            component: Component::Audio,
            app_id: AppId::Audio,
            version: Text::new(env!("CARGO_PKG_VERSION"))
                .map_err(|_| AudioError::Internal("invalid product version"))?,
            protocol: Int::new(1).ok_or(AudioError::Internal("invalid diagnostics protocol"))?,
            daemon: SessionDiagnostics {
                uptime_seconds: Quantised::round(self.started.elapsed().as_secs_f64())
                    .ok_or(AudioError::Internal("invalid diagnostics uptime"))?,
                counters,
                gauges,
                timings,
                recent_activity: BoundedVec::new(Vec::new())
                    .map_err(|_| AudioError::Internal("invalid diagnostics activity"))?,
                bounds: DiagnosticsBounds {
                    timing_samples_per_metric: Count::new(512)
                        .ok_or(AudioError::Internal("invalid diagnostics bound"))?,
                    recent_activity: Count::new(50)
                        .ok_or(AudioError::Internal("invalid diagnostics bound"))?,
                },
            },
            ipc,
            state: DaemonState {
                running: true,
                backend: AudioBackend::Pipewire,
                meter: AudioBackend::Pipewire,
                realtime: crate::wire::state::realtime(self.realtime),
            },
            model: ModelCounts {
                input_channels: count(state.model.channels.len())?,
                output_channels: count(state.model.mixes.len())?,
                routes: count(state.model.cells.len())?,
            },
            persistence: StoreHealths::new(persistence)
                .map_err(|_| AudioError::Internal("invalid persistence diagnostics"))?,
        })
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod impl_tests;
