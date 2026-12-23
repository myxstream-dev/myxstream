//! The image clipboard seam.
//!
//! The system clipboard is used for image import only ("Clipboard" in
//! the icon menu). Whether it holds an image is re-evaluated on window
//! focus-in and when the icon menu opens, the only moments it is
//! observable; that check reads only the offered MIME types.
//!
//! An import works in this order: the raw payload is read with the
//! 64 MiB source cap enforced **while** reading (a bounded, deadline-bound
//! read of the pipe); it is decoded through the untrusted decode point with
//! that source cap (`myxstream_artwork::decode_untrusted_with_source_limit`),
//! which checks the header dimensions before any pixel buffer exists and
//! keeps every other check of `decode_untrusted`; the pixels are re-encoded
//! as a PNG, and a PNG over 8 MiB is refused. The deck link stages
//! the PNG in the GUI scratch directory and sends it by path.
//!
//! The Linux implementation reads the Wayland data-control clipboard with
//! `wl-clipboard-rs`. There is no X11 image paste: the
//! supported desktop is Wayland-only, and under X11 the
//! clipboard reports no image.

use std::fmt;
use std::io::{self, Read};
use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use image::ImageEncoder as _;
use image::codecs::png::PngEncoder;
use myxstream_artwork::{DecodeError, decode_untrusted_with_source_limit};

/// `CLIPBOARD_IMAGE_LIMIT`: the largest PNG handed to the import.
pub const CLIPBOARD_IMAGE_LIMIT: usize = 8 * 1024 * 1024;
/// `CLIPBOARD_SOURCE_LIMIT`: the largest clipboard payload read at all.
pub const CLIPBOARD_SOURCE_LIMIT: usize = 64 * 1024 * 1024;
/// The bound on one clipboard read (5 s).
/// A source that never finishes writing is abandoned.
pub const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// Shown when the clipboard image is too large.
pub const CLIPBOARD_TOO_LARGE: &str = "Clipboard image is too large";
/// Shown when the clipboard holds no image.
pub const CLIPBOARD_EMPTY: &str = "The clipboard does not hold an image";
/// Shown when the clipboard image cannot be prepared.
pub const CLIPBOARD_UNREADABLE: &str = "The clipboard image could not be prepared for import";

/// The image types the import accepts, in preference order: the formats
/// the untrusted decode point reads.
pub const IMAGE_TYPES: [&str; 3] = ["image/png", "image/jpeg", "image/webp"];

/// Why the clipboard gave no payload.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum ClipboardError {
    /// The clipboard is empty or offers no such type.
    #[error("the clipboard holds no such content")]
    Empty,
    /// The payload exceeded the read cap.
    #[error("the clipboard payload exceeds the read limit")]
    TooLarge,
    /// The clipboard could not be read (no compositor support, I/O, or the
    /// source did not finish within the read timeout).
    #[error("the clipboard could not be read")]
    Unreadable,
}

/// Why an import was refused; [`ImportRefusal::text`] is the user-facing
/// message.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImportRefusal {
    Empty,
    TooLarge,
    Unreadable,
}

impl ImportRefusal {
    #[must_use]
    pub const fn text(self) -> &'static str {
        match self {
            Self::Empty => CLIPBOARD_EMPTY,
            Self::TooLarge => CLIPBOARD_TOO_LARGE,
            Self::Unreadable => CLIPBOARD_UNREADABLE,
        }
    }
}

/// The clipboard seam: offered types and a bounded raw read. Nothing here
/// decodes.
pub trait ImageClipboard: Send + Sync + fmt::Debug {
    /// The MIME types the clipboard offers (blocking).
    ///
    /// # Errors
    ///
    /// [`ClipboardError`] when the clipboard cannot be asked.
    fn offered_types(&self) -> Result<Vec<String>, ClipboardError>;

    /// The raw payload of `mime_type`, at most `limit` bytes (blocking).
    ///
    /// # Errors
    ///
    /// [`ClipboardError::TooLarge`] as soon as the payload passes `limit`;
    /// [`ClipboardError::Empty`] when the type is not offered; otherwise
    /// [`ClipboardError::Unreadable`].
    fn read(&self, mime_type: &str, limit: usize) -> Result<Vec<u8>, ClipboardError>;
}

/// The first accepted image type the clipboard offers.
fn offered_image_type(clipboard: &dyn ImageClipboard) -> Result<&'static str, ClipboardError> {
    let offered = clipboard.offered_types()?;
    IMAGE_TYPES
        .into_iter()
        .find(|wanted| offered.iter().any(|offered| offered == wanted))
        .ok_or(ClipboardError::Empty)
}

/// `clipboardHasImage` (blocking): an accepted image type is offered.
#[must_use]
pub fn has_image(clipboard: &dyn ImageClipboard) -> bool {
    offered_image_type(clipboard).is_ok()
}

/// The clipboard image as a PNG of at most 8 MiB (blocking).
///
/// # Errors
///
/// [`ImportRefusal`] with the text the editor shows.
pub fn clipboard_png(clipboard: &dyn ImageClipboard) -> Result<Vec<u8>, ImportRefusal> {
    let mime_type = offered_image_type(clipboard).map_err(read_refusal)?;
    // The source cap while reading,
    // then the header dimensions before any pixel buffer (the decode's own
    // header check).
    let payload = clipboard
        .read(mime_type, CLIPBOARD_SOURCE_LIMIT)
        .map_err(read_refusal)?;
    let decoded = decode_untrusted_with_source_limit(&payload, CLIPBOARD_SOURCE_LIMIT)
        .map_err(decode_refusal)?;
    let raster = decoded.raster();
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(
            raster.as_rgba8(),
            raster.width(),
            raster.height(),
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|_| ImportRefusal::Unreadable)?;
    if png.len() > CLIPBOARD_IMAGE_LIMIT {
        return Err(ImportRefusal::TooLarge);
    }
    Ok(png)
}

const fn read_refusal(error: ClipboardError) -> ImportRefusal {
    match error {
        ClipboardError::Empty => ImportRefusal::Empty,
        ClipboardError::TooLarge => ImportRefusal::TooLarge,
        ClipboardError::Unreadable => ImportRefusal::Unreadable,
    }
}

/// Size and dimension refusals are "too large";
/// anything else cannot be prepared.
const fn decode_refusal(error: DecodeError) -> ImportRefusal {
    match error {
        DecodeError::Size | DecodeError::Dimensions => ImportRefusal::TooLarge,
        _ => ImportRefusal::Unreadable,
    }
}

/// Reads `source` to its end, refusing as soon as it passes `limit` bytes
/// or `timeout` elapses. The descriptor is switched to non-blocking and
/// waited on with `poll`, so a writer that stalls cannot hold the read.
///
/// # Errors
///
/// [`ClipboardError::TooLarge`] past `limit`; [`ClipboardError::Unreadable`]
/// on an I/O error or the deadline.
pub fn read_bounded<R: Read + AsFd>(
    mut source: R,
    limit: usize,
    timeout: Duration,
) -> Result<Vec<u8>, ClipboardError> {
    use rustix::event::{PollFd, PollFlags, poll};
    use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};

    let unreadable = |error: &dyn fmt::Display| {
        tracing::debug!(%error, "clipboard payload unreadable");
        ClipboardError::Unreadable
    };
    let flags = fcntl_getfl(source.as_fd()).map_err(|error| unreadable(&error))?;
    fcntl_setfl(source.as_fd(), flags | OFlags::NONBLOCK).map_err(|error| unreadable(&error))?;
    let deadline = Instant::now() + timeout;
    let mut payload = Vec::new();
    let mut chunk = vec![0_u8; 64 * 1024];
    loop {
        match source.read(&mut chunk) {
            Ok(0) => return Ok(payload),
            Ok(count) => {
                if payload.len().saturating_add(count) > limit {
                    return Err(ClipboardError::TooLarge);
                }
                payload.extend_from_slice(chunk.get(..count).unwrap_or_default());
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(unreadable(&"the clipboard source did not finish"));
                }
                let wait = rustix::time::Timespec {
                    tv_sec: i64::try_from(remaining.as_secs()).unwrap_or(i64::MAX),
                    tv_nsec: i64::from(remaining.subsec_nanos()),
                };
                let mut fds = [PollFd::new(&source, PollFlags::IN)];
                match poll(&mut fds, Some(&wait)) {
                    Ok(_) | Err(rustix::io::Errno::INTR) => {}
                    Err(error) => return Err(unreadable(&error)),
                }
            }
            Err(error) => return Err(unreadable(&error)),
        }
    }
}

/// The Wayland data-control clipboard (`wl-clipboard-rs`).
#[derive(Clone, Copy, Debug, Default)]
pub struct WaylandClipboard;

impl ImageClipboard for WaylandClipboard {
    fn offered_types(&self) -> Result<Vec<String>, ClipboardError> {
        use wl_clipboard_rs::paste::{ClipboardType, Error, Seat, get_mime_types_ordered};
        match get_mime_types_ordered(ClipboardType::Regular, Seat::Unspecified) {
            Ok(types) => Ok(types),
            Err(Error::ClipboardEmpty | Error::NoMimeType) => Ok(Vec::new()),
            Err(error) => {
                tracing::debug!(%error, "clipboard unavailable");
                Err(ClipboardError::Unreadable)
            }
        }
    }

    fn read(&self, mime_type: &str, limit: usize) -> Result<Vec<u8>, ClipboardError> {
        use wl_clipboard_rs::paste::{ClipboardType, Error, MimeType, Seat, get_contents};
        match get_contents(
            ClipboardType::Regular,
            Seat::Unspecified,
            MimeType::Specific(mime_type),
        ) {
            Ok((pipe, _)) => read_bounded(pipe, limit, READ_TIMEOUT),
            Err(Error::ClipboardEmpty | Error::NoMimeType) => Err(ClipboardError::Empty),
            Err(error) => {
                tracing::debug!(%error, "clipboard unavailable");
                Err(ClipboardError::Unreadable)
            }
        }
    }
}

/// No clipboard: never an image (headless runs).
#[derive(Clone, Copy, Debug, Default)]
pub struct NoClipboard;

impl ImageClipboard for NoClipboard {
    fn offered_types(&self) -> Result<Vec<String>, ClipboardError> {
        Ok(Vec::new())
    }

    fn read(&self, _mime_type: &str, _limit: usize) -> Result<Vec<u8>, ClipboardError> {
        Err(ClipboardError::Empty)
    }
}

#[cfg(test)]
#[path = "clipboard_test.rs"]
mod tests;
