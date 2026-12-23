//! The skin subscription.
//!
//! The GUI follows the one skin source
//! ([`myxstream_core::skin::source::SkinSource`]): its first read
//! happens before the window paints, and its
//! change stream, which owns the poll cadence, drives an iced subscription.
//! A snapshot that changes neither the GUI tokens nor the logo spelling
//! applies nothing. A colour change also re-renders the 520×100
//! themed wordmark to `R/myxstream-theme-logo.png` and
//! changes its cache-busting source string; if that fails, the packaged
//! `myxstream.png` is shown.
//!
//! The program's two pieces of the source's seams live here: the tokio
//! [`TokioTicker`] that hands time in, and [`PlacementRounding`], the
//! compositor's corner rounding through [`WindowPlacement`]. Rendering the
//! logo and querying the compositor are blocking, so both run on
//! `spawn_blocking`.

use std::fmt;
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use futures::{Stream, StreamExt as _};
use iced::Subscription;
use iced::widget::image::Handle;
use image::codecs::png::PngEncoder;
use image::imageops::{self, FilterType};
use image::{DynamicImage, ImageEncoder as _, RgbaImage};
use myxstream_artwork::{BrandMark, DeckTheme, Raster};
use myxstream_core::skin::source::{
    CornerRounding, RoundingQuery, SkinChanges, SkinSnapshot, SkinSource, Ticker, Ticks,
};
use myxstream_core::skin::{Color, LogoColours, Tokens};

use crate::platform::placement::WindowPlacement;

/// The themed logo's size (520 × 100).
pub const LOGO_WIDTH: u32 = 520;
pub const LOGO_HEIGHT: u32 = 100;

/// The packaged wordmark, used as the source and fallback for the themed logo.
pub const PACKAGED_WORDMARK: &[u8] = include_bytes!("../../assets/myxstream.png");
/// The fallback's source string.
pub const PACKAGED_WORDMARK_SOURCE: &str = "myxstream.png";

/// The header wordmark: its pixels and the source string the layout dump
/// reports (`logoSource`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Logo {
    /// `file://…/myxstream-theme-logo.png?accent=RRggbb&foreground=rrggbb`
    /// (the theme's own spelling),
    /// or [`PACKAGED_WORDMARK_SOURCE`].
    pub source: String,
    pub width: u32,
    pub height: u32,
    /// RGBA8, row-major.
    pub rgba: Arc<Vec<u8>>,
    /// The prebuilt iced image handle reused by every shell view.
    pub handle: Handle,
}

impl Logo {
    /// Owns decoded pixels and builds their renderer handle exactly once.
    #[must_use]
    pub fn from_rgba(source: impl Into<String>, width: u32, height: u32, rgba: Vec<u8>) -> Self {
        // clone: the public decoded pixels and iced's cache handle each own the raster.
        let handle = Handle::from_rgba(width, height, rgba.clone());
        Self {
            source: source.into(),
            width,
            height,
            rgba: Arc::new(rgba),
            handle,
        }
    }
}

/// A skin change to apply: always new tokens, a new logo when the colours
/// (or their spelling) changed, and the new deck projection when the deck
/// theme or its art roles changed (the Settings poster previews follow it).
#[derive(Clone, Debug, PartialEq)]
pub struct SkinUpdate {
    pub tokens: Arc<Tokens>,
    pub logo: Option<Logo>,
    pub deck: Option<Arc<DeckTheme>>,
}

/// Why the themed logo could not be written.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LogoError {
    #[error("the themed wordmark could not be encoded")]
    Encode(#[source] image::ImageError),
    #[error("the encoded wordmark did not decode as a 520x100 image")]
    Validate,
    #[error("the logo file could not be written")]
    Io(#[source] io::Error),
}

/// Renders and writes the themed wordmark.
#[derive(Clone)]
pub struct LogoWriter {
    path: PathBuf,
    brand: Option<Arc<BrandMark>>,
}

impl fmt::Debug for LogoWriter {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LogoWriter")
            .field("path", &self.path)
            .field("brand", &self.brand.is_some())
            .finish()
    }
}

impl LogoWriter {
    /// A writer to `path` (`Roots::theme_logo_path()`), with the brand mark
    /// isolated from the packaged wordmark. Without one, every render falls
    /// back to the packaged image.
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        let brand = myxstream_artwork::decode_untrusted(PACKAGED_WORDMARK)
            .ok()
            .and_then(|decoded| BrandMark::from_wordmark(decoded.raster()).ok())
            .map(Arc::new);
        if brand.is_none() {
            tracing::warn!("the packaged wordmark could not be prepared; the plain logo is shown");
        }
        Self { path, brand }
    }

    /// The logo for `accent` and `foreground`: the themed file when it was
    /// written, else the packaged wordmark (`render_themed_logo`). Its
    /// source string carries `spelling`, the theme's own text.
    #[must_use]
    pub fn render(&self, accent: Color, foreground: Color, spelling: &LogoColours) -> Logo {
        match self.write_themed(accent, foreground, spelling) {
            Ok(logo) => logo,
            Err(error) => {
                tracing::warn!(%error, "could not render theme-coloured logo");
                packaged_logo()
            }
        }
    }

    fn write_themed(
        &self,
        accent: Color,
        foreground: Color,
        spelling: &LogoColours,
    ) -> Result<Logo, LogoError> {
        let brand = self.brand.as_ref().ok_or(LogoError::Validate)?;
        let themed = brand.themed_wordmark(accent, foreground);
        let source = RgbaImage::from_raw(themed.width(), themed.height(), themed.into_rgba8())
            .ok_or(LogoError::Validate)?;
        let fitted = DynamicImage::ImageRgba8(source)
            .resize(LOGO_WIDTH, LOGO_HEIGHT, FilterType::Lanczos3)
            .into_rgba8();
        let mut logo = RgbaImage::new(LOGO_WIDTH, LOGO_HEIGHT);
        let left = (LOGO_WIDTH - fitted.width()) / 2;
        let top = (LOGO_HEIGHT - fitted.height()) / 2;
        imageops::replace(&mut logo, &fitted, i64::from(left), i64::from(top));
        let mut png = Vec::new();
        PngEncoder::new(&mut png)
            .write_image(
                logo.as_raw(),
                LOGO_WIDTH,
                LOGO_HEIGHT,
                image::ExtendedColorType::Rgba8,
            )
            .map_err(LogoError::Encode)?;
        // Validate the encoded PNG's dimensions before rename.
        let decoded = myxstream_artwork::decode_untrusted(&png).map_err(|_| LogoError::Validate)?;
        let raster: &Raster = decoded.raster();
        if raster.width() != LOGO_WIDTH || raster.height() != LOGO_HEIGHT {
            return Err(LogoError::Validate);
        }
        publish(&self.path, &png).map_err(LogoError::Io)?;
        Ok(Logo::from_rgba(
            themed_source(&self.path, spelling),
            LOGO_WIDTH,
            LOGO_HEIGHT,
            logo.into_raw(),
        ))
    }
}

/// The packaged wordmark as a logo (the render fallback).
#[must_use]
pub fn packaged_logo() -> Logo {
    let (width, height, rgba) = myxstream_artwork::decode_untrusted(PACKAGED_WORDMARK)
        .map(|decoded| {
            let raster = decoded.into_raster();
            (raster.width(), raster.height(), raster.into_rgba8())
        })
        .unwrap_or_default();
    Logo::from_rgba(PACKAGED_WORDMARK_SOURCE, width, height, rgba)
}

/// The file URL of the logo with `?accent=…&foreground=…` appended, with
/// the theme's spelling passed through unchanged.
fn themed_source(path: &Path, spelling: &LogoColours) -> String {
    format!(
        "file://{}?accent={}&foreground={}",
        path.display(),
        spelling.accent,
        spelling.foreground
    )
}

fn hex(color: Color) -> String {
    format!("{:02x}{:02x}{:02x}", color.red, color.green, color.blue)
}

/// Per-process counter for unique temporary names.
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// Writes `bytes` through a unique same-directory temporary file opened
/// `O_CREAT|O_EXCL|O_NOFOLLOW` with mode `0600`, then renames it over
/// `path`. A failed write leaves the previous file intact.
fn publish(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use rustix::fs::{Mode, OFlags};

    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "logo path has no name"))?;
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    let temporary = directory.join(format!(
        ".{}.{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let fd = rustix::fs::open(
        &temporary,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?;
    let result = (|| {
        let mut file = File::from(fd);
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _removed = std::fs::remove_file(&temporary);
    }
    result
}

/// Hands the skin source its 1 s tick: a tokio interval, created on the
/// first poll (inside the runtime) and firing first one period later, as
/// iced's `time::every` did. A late tick delays the next rather than
/// bursting.
#[derive(Clone, Copy, Debug, Default)]
pub struct TokioTicker;

/// The shortest period a ticker accepts (a zero period would never yield).
const MIN_PERIOD: Duration = Duration::from_millis(1);

impl Ticker for TokioTicker {
    fn every(&self, period: Duration) -> Ticks {
        Box::pin(TokioTicks {
            period: period.max(MIN_PERIOD),
            interval: None,
        })
    }
}

struct TokioTicks {
    period: Duration,
    interval: Option<tokio::time::Interval>,
}

impl Stream for TokioTicks {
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

/// The compositor's corner rounding through the placement seam.
/// The query is a bounded blocking request, so the change stream's query
/// runs on `spawn_blocking`.
#[derive(Clone, Debug)]
pub struct PlacementRounding(Arc<dyn WindowPlacement>);

impl PlacementRounding {
    #[must_use]
    pub fn new(placement: Arc<dyn WindowPlacement>) -> Self {
        Self(placement)
    }
}

impl CornerRounding for PlacementRounding {
    fn rounding(&self) -> u32 {
        self.0.rounding()
    }

    fn query(&self) -> RoundingQuery {
        let placement = Arc::clone(&self.0); // clone: the blocking query owns a handle.
        Box::pin(async move {
            tokio::task::spawn_blocking(move || placement.rounding())
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(%error, "the corner rounding query stopped; corners are square");
                    0
                })
        })
    }
}

/// Per-process counter of subscription identities.
static NEXT_SUBSCRIPTION: AtomicU64 = AtomicU64::new(0);

/// The theme the window follows: the skin source, the logo writer and the
/// first read the first change is compared with. Its subscription
/// ([`SkinSubscription::subscription`]) yields a [`SkinUpdate`] per change
/// the window must apply.
#[derive(Clone, Debug)]
pub struct SkinSubscription {
    id: u64,
    source: Arc<dyn SkinSource>,
    logo: LogoWriter,
    initial: Arc<SkinSnapshot>,
}

/// iced keeps a subscription running while its identity hashes the same:
/// the identity is the boot's one subscription, not its inputs.
impl Hash for SkinSubscription {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

impl SkinSubscription {
    /// The first read, before the window paints:
    /// the tokens, the themed logo, and the subscription that follows the
    /// source from that read on. Blocking (the source's read and the logo
    /// render).
    #[must_use]
    pub fn first_read(source: Arc<dyn SkinSource>, logo: LogoWriter) -> (Self, Arc<Tokens>, Logo) {
        let initial = source.read();
        let tokens = Arc::new(initial.mapping.gui);
        let rendered = render_logo(&logo, &initial);
        log_applied(&tokens);
        let subscription = Self {
            id: NEXT_SUBSCRIPTION.fetch_add(1, Ordering::Relaxed),
            source,
            logo,
            initial,
        };
        (subscription, tokens, rendered)
    }

    /// The deck projection of the first read: the deck theme slug
    /// and the live art palette the Settings previews retint to.
    #[must_use]
    pub fn deck_theme(&self) -> DeckTheme {
        DeckTheme::from_snapshot(&self.initial)
    }

    /// The theme changes to apply, in order. When the source's stream ends
    /// (or a logo render cannot run) it logs once and the theme is no
    /// longer followed.
    pub fn subscription(&self) -> Subscription<SkinUpdate> {
        // clone: iced owns the subscription's identity and inputs.
        Subscription::run_with(self.clone(), follow)
    }
}

fn render_logo(writer: &LogoWriter, snapshot: &SkinSnapshot) -> Logo {
    let named = snapshot.mapping.gui.named;
    writer.render(named.accent, named.foreground, &snapshot.logo)
}

fn log_applied(tokens: &Tokens) {
    tracing::debug!(
        background = %hex(tokens.named.background),
        accent = %hex(tokens.named.accent),
        base = tokens.metrics.font_base_size,
        radius = tokens.metrics.corner_radius,
        "applied the desktop theme"
    );
}

/// What `next` changes for the window after `last`: `None` when nothing,
/// else whether the colours changed too, which re-renders the logo. The
/// colour strings are compared, so a respelling alone also counts as a
/// colour change (its source string changes).
fn window_change(last: &SkinSnapshot, next: &SkinSnapshot) -> Option<bool> {
    let (old, new) = (&last.mapping.gui, &next.mapping.gui);
    let colours = old.named != new.named
        || old.design != new.design
        || old.chrome != new.chrome
        || last.logo != next.logo;
    (colours || old != new).then_some(colours)
}

/// The deck projection `next` brings, when its deck theme slug or deck
/// art roles differ from `last`'s (the previews' retint target).
fn deck_change(last: &SkinSnapshot, next: &SkinSnapshot) -> Option<Arc<DeckTheme>> {
    (last.deck_theme != next.deck_theme || last.mapping.deck != next.mapping.deck)
        .then(|| Arc::new(DeckTheme::from_snapshot(next)))
}

/// The subscription's state: the source's changes and the last snapshot
/// the window applied.
struct Follow {
    changes: SkinChanges,
    last: Arc<SkinSnapshot>,
    logo: LogoWriter,
}

fn follow(spec: &SkinSubscription) -> impl Stream<Item = SkinUpdate> + use<> {
    let state = Follow {
        changes: spec.source.changes(),
        last: Arc::clone(&spec.initial), // clone: the stream compares against its own handle.
        logo: spec.logo.clone(),         // clone: the stream owns its writer.
    };
    futures::stream::unfold(state, |mut state| async move {
        loop {
            let Some(next) = state.changes.next().await else {
                tracing::warn!("the skin source stopped; the theme is no longer followed");
                return None;
            };
            let deck = deck_change(&state.last, &next);
            let Some(colours) = window_change(&state.last, &next).or(deck.as_ref().map(|_| false))
            else {
                state.last = next;
                continue;
            };
            let logo = if colours {
                let writer = state.logo.clone(); // clone: the blocking render owns a writer.
                let snapshot = Arc::clone(&next); // clone: as above, for the colours.
                match tokio::task::spawn_blocking(move || render_logo(&writer, &snapshot)).await {
                    Ok(logo) => Some(logo),
                    Err(error) => {
                        tracing::error!(%error, "theme logo worker stopped; the theme is no longer followed");
                        return None;
                    }
                }
            } else {
                None
            };
            let tokens = Arc::new(next.mapping.gui);
            log_applied(&tokens);
            state.last = next;
            return Some((SkinUpdate { tokens, logo, deck }, state));
        }
    })
}

#[cfg(test)]
#[path = "skin_test.rs"]
mod tests;
