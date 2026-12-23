//! The deck daemon's Omarchy skin source and runtime ticker.

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use myxstream_artwork::FsProbe;
use myxstream_artwork::omarchy::{OmarchySkinSource, OmarchyThemeFiles};
use myxstream_core::skin::source::{NoRounding, SkinSource, Ticker, Ticks};

/// Builds the polled skin source over one explicitly resolved user's files.
#[must_use]
pub fn source(files: OmarchyThemeFiles) -> Arc<dyn SkinSource> {
    Arc::new(OmarchySkinSource::new(
        files,
        FsProbe,
        Arc::new(TokioTicker),
        Arc::new(NoRounding),
    ))
}

/// Hands the skin source its tick inside deckd's Tokio runtime.
#[derive(Clone, Copy, Debug)]
struct TokioTicker;

const MIN_TICK: Duration = Duration::from_millis(1);

impl Ticker for TokioTicker {
    fn every(&self, period: Duration) -> Ticks {
        Box::pin(TokioTicks {
            period: period.max(MIN_TICK),
            interval: None,
        })
    }
}

struct TokioTicks {
    period: Duration,
    interval: Option<tokio::time::Interval>,
}

impl futures_core::Stream for TokioTicks {
    type Item = Instant;

    fn poll_next(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Instant>> {
        let this = self.get_mut();
        let period = this.period;
        let interval = this.interval.get_or_insert_with(|| {
            let mut interval =
                tokio::time::interval_at(tokio::time::Instant::now() + period, period);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            interval
        });
        interval
            .poll_tick(context)
            .map(|tick| Some(tick.into_std()))
    }
}

#[cfg(test)]
mod tests;
