//! The one skin source: the current skin inputs
//! as one snapshot, read now or followed through a change stream.
//!
//! Pure seams only: nothing here reads a file, a socket or
//! a clock, and no async-runtime type appears. A platform's implementation (the one
//! skin module, beside its file readers) owns the poll cadence; the
//! programs that run it hand in time through a [`Ticker`] and the
//! compositor's corner rounding through a [`CornerRounding`]. Consumers: the
//! GUI (tokens and the themed logo), deckd (the deck theme and
//! `themeDigest`), and through the GUI the inspector chrome.

use std::fmt::Debug;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_core::Stream;

use super::{LogoColours, SkinMapping};

/// Everything the product draws from the active skin, read at one instant.
///
/// "Changed" is a value comparison of two snapshots (`PartialEq`).
#[derive(Clone, Debug, PartialEq)]
pub struct SkinSnapshot {
    /// The GUI, bar and deck token contracts, mapped from the inputs.
    pub mapping: SkinMapping,
    /// The GUI's theme name: the skin's normalised name, never
    /// empty (a missing or unusable name takes the skin's default).
    pub theme_name: String,
    /// The theme identity deck rendering matches against (touch-strip art,
    /// the `themeDigest` slug): the skin's deck slug, **empty**
    /// when the platform names no theme. It differs from
    /// [`SkinSnapshot::theme_name`] only in that empty case and the deck's
    /// length cut, so it is carried rather than derived.
    pub deck_theme: String,
    /// The theme's own spelling of the logo colours (the themed logo's
    /// source string).
    pub logo: LogoColours,
}

/// A stream of changed snapshots ([`SkinSource::changes`]).
pub type SkinChanges = Pin<Box<dyn Stream<Item = Arc<SkinSnapshot>> + Send>>;

/// The skin seam.
pub trait SkinSource: Send + Sync + Debug {
    /// Whether this source represents desktop theme inputs. A fixed review
    /// snapshot does; the built-in headless fallback does not.
    fn follows_desktop(&self) -> bool;

    /// The current inputs, read now.
    ///
    /// The only blocking call of the seam: an implementation reads its
    /// theme inputs (the one skin implementation: four small files, each
    /// at most 1 MiB, opened non-blocking, plus the compositor's corner
    /// rounding with its own bound). Call it off the async threads, or where the caller
    /// already accepts that bounded read (deckd's resume refresh).
    fn read(&self) -> Arc<SkinSnapshot>;

    /// The snapshots that differ from the previous one, in order.
    ///
    /// Never yields the initial value: the stream compares against the last
    /// [`SkinSource::read`] (or, before any, its own first read) and yields
    /// only a snapshot that differs from the one before it. A stream that
    /// ends means the skin is no longer followed. Polling it never waits on
    /// the corner-rounding query ([`CornerRounding::query`]).
    fn changes(&self) -> SkinChanges;
}

/// A stream of tick instants ([`Ticker::every`]).
pub type Ticks = Pin<Box<dyn Stream<Item = Instant> + Send>>;

/// Hands time in: a periodic tick, supplied by the program
/// that runs the poll (a runtime interval in the GUI and deckd, a manual
/// queue in tests).
pub trait Ticker: Send + Sync + Debug {
    /// Ticks every `period`; the first tick comes one period after the
    /// stream is first polled.
    fn every(&self, period: Duration) -> Ticks;
}

/// One corner-rounding query in flight ([`CornerRounding::query`]).
pub type RoundingQuery = Pin<Box<dyn Future<Output = u32> + Send>>;

/// The compositor's corner rounding in logical pixels, 0 on any failure.
pub trait CornerRounding: Send + Sync + Debug {
    /// The rounding, queried now. May block for the query's own bound;
    /// [`SkinSource::read`] uses it.
    fn rounding(&self) -> u32;

    /// The same query for the change stream, which runs on an async
    /// thread: an implementation whose query blocks must move it off the
    /// polling thread; one that does no I/O answers at once.
    fn query(&self) -> RoundingQuery;
}

/// Square corners, no compositor to ask (deckd, headless runs).
#[derive(Clone, Copy, Debug, Default)]
pub struct NoRounding;

impl CornerRounding for NoRounding {
    fn rounding(&self) -> u32 {
        0
    }

    fn query(&self) -> RoundingQuery {
        Box::pin(std::future::ready(0))
    }
}
