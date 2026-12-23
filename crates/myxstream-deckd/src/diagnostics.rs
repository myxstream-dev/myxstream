//! Runtime-owned deck diagnostics counters and gauges.

use std::sync::atomic::{AtomicU64, Ordering};

/// Point-in-time runtime metrics used by `diagnostics.get`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct RuntimeDiagnosticsSnapshot {
    pub(crate) swipes_suppressed: u64,
    pub(crate) swipes_rejected: u64,
    pub(crate) display_wakes: u64,
    pub(crate) hardware_failures: usize,
    pub(crate) output_retries: usize,
    pub(crate) render_tasks: usize,
    pub(crate) render_errors: usize,
    pub(crate) held_controls: usize,
}

/// Monotonic counters shared by the runtime actor and its read-only RPC view.
#[derive(Debug, Default)]
pub(crate) struct RuntimeDiagnostics {
    swipes_suppressed: AtomicU64,
    swipes_rejected: AtomicU64,
    display_wakes: AtomicU64,
    hardware_failures: AtomicU64,
    output_retries: AtomicU64,
    render_tasks: AtomicU64,
    render_errors: AtomicU64,
    held_controls: AtomicU64,
}

impl RuntimeDiagnostics {
    pub(crate) fn swipe_suppressed(&self) {
        self.swipes_suppressed.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn swipe_rejected(&self) {
        self.swipes_rejected.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn display_woke(&self) {
        self.display_wakes.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn observe_gauges(
        &self,
        hardware_failures: usize,
        output_retries: usize,
        render_tasks: usize,
        render_errors: usize,
        held_controls: usize,
    ) {
        let store = |target: &AtomicU64, value: usize| {
            target.store(u64::try_from(value).unwrap_or(u64::MAX), Ordering::Relaxed);
        };
        store(&self.hardware_failures, hardware_failures);
        store(&self.output_retries, output_retries);
        store(&self.render_tasks, render_tasks);
        store(&self.render_errors, render_errors);
        store(&self.held_controls, held_controls);
    }

    pub(crate) fn snapshot(&self) -> RuntimeDiagnosticsSnapshot {
        RuntimeDiagnosticsSnapshot {
            swipes_suppressed: self.swipes_suppressed.load(Ordering::Relaxed),
            swipes_rejected: self.swipes_rejected.load(Ordering::Relaxed),
            display_wakes: self.display_wakes.load(Ordering::Relaxed),
            hardware_failures: usize::try_from(self.hardware_failures.load(Ordering::Relaxed))
                .unwrap_or(usize::MAX),
            output_retries: usize::try_from(self.output_retries.load(Ordering::Relaxed))
                .unwrap_or(usize::MAX),
            render_tasks: usize::try_from(self.render_tasks.load(Ordering::Relaxed))
                .unwrap_or(usize::MAX),
            render_errors: usize::try_from(self.render_errors.load(Ordering::Relaxed))
                .unwrap_or(usize::MAX),
            held_controls: usize::try_from(self.held_controls.load(Ordering::Relaxed))
                .unwrap_or(usize::MAX),
        }
    }
}
