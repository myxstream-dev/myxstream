//! Per-model output and feature reports, byte-equal to the upstream Stream
//! Deck library the crate reproduces.
//!
//! Every input is validated before the first report is produced, so a
//! refused transfer never puts a partial image on the wire.

use crate::blank;
use crate::model::ModelClass;

/// Report id of every image and key-stream output report.
const OUTPUT_REPORT_ID: u8 = 0x02;

/// The image a key write carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyImage<'a> {
    /// The library's blank image for the model (an empty key).
    Blank,
    /// An already encoded native payload (JPEG or BMP). An empty
    /// payload is sent as the blank image, as the library does.
    Encoded(&'a [u8]),
}

/// A touch-strip region in strip pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TouchRegion {
    /// Left edge.
    pub x: u16,
    /// Top edge.
    pub y: u16,
    /// Width, at least 1.
    pub width: u16,
    /// Height, at least 1.
    pub height: u16,
}

/// Why a transfer was refused before anything was written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub(crate) enum FramingError {
    /// The model takes no key images (Pedal).
    #[error("this model has no key displays")]
    NoKeyDisplays,
    /// The model has no touch strip.
    #[error("this model has no touch strip")]
    NoTouchStrip,
    /// The model has no independent window.
    #[error("this model has no independent window")]
    NoWindow,
    /// The model has no colour-fillable touch key at this index.
    #[error("touch key {key} is outside 8..10")]
    TouchKeyOutOfRange { key: u8 },
    /// Key index outside `0..key_count`. The library also admits
    /// `key == key_count` on most models; that is refused.
    #[error("key {key} is outside 0..{key_count}")]
    KeyOutOfRange {
        /// The requested key.
        key: u8,
        /// The model's key count.
        key_count: u8,
    },
    /// A region outside the strip, with the library's bounds.
    #[error("touch region {x},{y} {width}x{height} is outside the strip")]
    RegionOutOfBounds {
        /// Left edge.
        x: u16,
        /// Top edge.
        y: u16,
        /// Width.
        width: u16,
        /// Height.
        height: u16,
    },
    /// A touch write without a payload; the app never sends one.
    #[error("touch-strip image is empty")]
    EmptyTouchImage,
    /// The payload cannot be framed: the library would raise, overflow a
    /// header field or never terminate.
    #[error("payload of {len} bytes cannot be framed for this model")]
    PayloadSize {
        /// Payload length in bytes.
        len: usize,
    },
}

/// The output reports of one image transfer, produced one at a time into a
/// reused buffer.
#[derive(Debug)]
pub(crate) struct Transfer<'a> {
    header: Header,
    payload: &'a [u8],
    chunk: usize,
    report_len: usize,
    page: usize,
    sent: usize,
    buffer: Vec<u8>,
}

#[derive(Debug, Clone, Copy)]
enum Header {
    /// Plus, XL, Original V2, Neo, Studio, Plus XL keys.
    Key8 { key: u8 },
    /// Neo independent window.
    Window,
    /// Mini keys.
    Mini { key: u8 },
    /// Original keys, column-mirrored index.
    Original { key: u8 },
    /// Plus touch-strip region.
    Touch(TouchRegion),
}

impl Header {
    fn len(self) -> usize {
        match self {
            Self::Key8 { .. } | Self::Window => 8,
            Self::Mini { .. } | Self::Original { .. } | Self::Touch(_) => 16,
        }
    }
}

impl Transfer<'_> {
    /// Write every page with the caller's scratch, returning it on error too.
    pub(crate) fn write_reports<E>(
        mut self,
        scratch: &mut Vec<u8>,
        mut write: impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        self.buffer = std::mem::take(scratch);
        let result = (|| {
            while let Some(report) = self.next_report() {
                write(report)?;
            }
            Ok(())
        })();
        *scratch = self.buffer;
        result
    }

    /// The next report, or `None` when the transfer is complete.
    pub(crate) fn next_report(&mut self) -> Option<&[u8]> {
        if self.sent >= self.payload.len() {
            return None;
        }
        let remaining = self.payload.len() - self.sent;
        let this_len = remaining.min(self.chunk);
        let last = u8::from(this_len == remaining);
        let chunk = self.payload.get(self.sent..self.sent + this_len)?;
        if self.buffer.len() < self.report_len {
            self.buffer.resize(self.report_len, 0);
        }
        let report = self.buffer.get_mut(..self.report_len)?;
        let header = header_bytes(self.header, self.page, this_len, last);
        let header_len = self.header.len();
        let (header_out, body) = report.split_at_mut_checked(header_len)?;
        let (payload, padding) = body.split_at_mut_checked(this_len)?;
        header_out.copy_from_slice(header.get(..header_len)?);
        payload.copy_from_slice(chunk);
        padding.fill(0);
        self.sent += this_len;
        self.page += 1;
        Some(report)
    }
}

/// Header bytes for one page. Lengths and pages were range-checked when the
/// transfer was built, so the narrowing below cannot lose bits.
#[expect(
    clippy::cast_possible_truncation,
    reason = "page and length bounds are validated in the transfer constructors"
)]
fn header_bytes(header: Header, page: usize, len: usize, last: u8) -> [u8; 16] {
    let [page_lo, page_hi] = (page as u16).to_le_bytes();
    let [len_lo, len_hi] = (len as u16).to_le_bytes();
    let id = OUTPUT_REPORT_ID;
    match header {
        Header::Key8 { key } => [
            id, 0x07, key, last, len_lo, len_hi, page_lo, page_hi, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        Header::Window => [
            id, 0x0B, 0x00, last, len_lo, len_hi, page_lo, page_hi, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        Header::Mini { key } => [
            id,
            0x01,
            page as u8,
            0,
            last,
            key + 1,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ],
        Header::Original { key } => [
            id,
            0x01,
            page as u8 + 1,
            0,
            last,
            key + 1,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ],
        Header::Touch(region) => {
            let [x_lo, x_hi] = region.x.to_le_bytes();
            let [y_lo, y_hi] = region.y.to_le_bytes();
            let [w_lo, w_hi] = region.width.to_le_bytes();
            let [h_lo, h_hi] = region.height.to_le_bytes();
            [
                id, 0x0C, x_lo, x_hi, y_lo, y_hi, w_lo, w_hi, h_lo, h_hi, last, page_lo, page_hi,
                len_lo, len_hi, 0x00,
            ]
        }
    }
}

/// The most pages a 16-bit page field can number.
const MAX_PAGES_U16: usize = 1 << 16;

// 144 x 112 black RGB JPEG at quality 100.
// Studio's library blank is 80 x 120 and cannot be used.
static STUDIO_KEY_JPEG: [u8; 881] = [
    0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00, 0x01,
    0x00, 0x01, 0x00, 0x00, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0xff, 0xdb, 0x00, 0x43, 0x01, 0x01, 0x01,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0xff, 0xc0,
    0x00, 0x11, 0x08, 0x00, 0x70, 0x00, 0x90, 0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11,
    0x01, 0xff, 0xc4, 0x00, 0x1f, 0x00, 0x00, 0x01, 0x05, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09,
    0x0a, 0x0b, 0xff, 0xc4, 0x00, 0xb5, 0x10, 0x00, 0x02, 0x01, 0x03, 0x03, 0x02, 0x04, 0x03, 0x05,
    0x05, 0x04, 0x04, 0x00, 0x00, 0x01, 0x7d, 0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21,
    0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23,
    0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17,
    0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a,
    0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a,
    0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a,
    0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99,
    0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7,
    0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5,
    0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1,
    0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa, 0xff, 0xc4, 0x00, 0x1f, 0x01, 0x00, 0x03,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
    0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0xff, 0xc4, 0x00, 0xb5, 0x11, 0x00,
    0x02, 0x01, 0x02, 0x04, 0x04, 0x03, 0x04, 0x07, 0x05, 0x04, 0x04, 0x00, 0x01, 0x02, 0x77, 0x00,
    0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71, 0x13,
    0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0, 0x15,
    0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26, 0x27,
    0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
    0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
    0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88,
    0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6,
    0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4,
    0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe2,
    0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9,
    0xfa, 0xff, 0xda, 0x00, 0x0c, 0x03, 0x01, 0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3f, 0x00, 0xff,
    0x00, 0x3f, 0xfa, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28,
    0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28,
    0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28,
    0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28,
    0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28,
    0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28,
    0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28,
    0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28,
    0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28,
    0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28,
    0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28,
    0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28,
    0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28,
    0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28,
    0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28,
    0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x0a, 0x28, 0xa2, 0x80, 0x3f, 0xff,
    0xd9,
];

// 248 x 58 black JPEG sent to clear the Neo screen.
static NEO_WINDOW_JPEG: [u8; 223] = [
    0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00, 0x01,
    0x00, 0x01, 0x00, 0x00, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x08, 0x06, 0x06, 0x07, 0x06, 0x05, 0x08,
    0x07, 0x07, 0x07, 0x09, 0x09, 0x08, 0x0a, 0x0c, 0x14, 0x0d, 0x0c, 0x0b, 0x0b, 0x0c, 0x19, 0x12,
    0x13, 0x0f, 0x14, 0x1d, 0x1a, 0x1f, 0x1e, 0x1d, 0x1a, 0x1c, 0x1c, 0x20, 0x24, 0x2e, 0x27, 0x20,
    0x22, 0x2c, 0x23, 0x1c, 0x1c, 0x28, 0x37, 0x29, 0x2c, 0x30, 0x31, 0x34, 0x34, 0x34, 0x1f, 0x27,
    0x39, 0x3d, 0x38, 0x32, 0x3c, 0x2e, 0x33, 0x34, 0x32, 0xff, 0xc0, 0x00, 0x0b, 0x08, 0x00, 0x3a,
    0x00, 0xf8, 0x01, 0x01, 0x11, 0x00, 0xff, 0xc4, 0x00, 0x15, 0x00, 0x01, 0x01, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0xff, 0xc4, 0x00,
    0x14, 0x10, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0xff, 0xda, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3f, 0x00, 0x9f, 0xc0, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x7f, 0xff, 0xd9,
];

pub(crate) fn blank_key(class: ModelClass) -> Option<&'static [u8]> {
    match class {
        ModelClass::Plus => Some(&blank::PLUS_KEY_JPEG),
        ModelClass::Mini => Some(&blank::MINI_KEY_BMP),
        ModelClass::Original => Some(&blank::ORIGINAL_KEY_BMP),
        ModelClass::OriginalV2 => Some(&blank::ORIGINAL_V2_KEY_JPEG),
        ModelClass::Xl | ModelClass::Neo => Some(&blank::XL_NEO_KEY_JPEG),
        ModelClass::Studio => Some(&STUDIO_KEY_JPEG),
        ModelClass::PlusXl => Some(&blank::PLUS_XL_KEY_JPEG),
        ModelClass::Pedal => None,
    }
}

/// Validates a key write and returns its transfer.
pub(crate) fn key_transfer<'a>(
    class: ModelClass,
    key: u8,
    image: KeyImage<'a>,
) -> Result<Transfer<'a>, FramingError> {
    let report_len = match class.image_report_len() {
        Some(len) if class.is_visual() => len,
        _ => return Err(FramingError::NoKeyDisplays),
    };
    let key_count = class.key_count();
    if key >= key_count {
        return Err(FramingError::KeyOutOfRange { key, key_count });
    }
    let payload: &'a [u8] = match image {
        KeyImage::Encoded(bytes) if !bytes.is_empty() => bytes,
        KeyImage::Encoded(_) | KeyImage::Blank => {
            blank_key(class).ok_or(FramingError::NoKeyDisplays)?
        }
    };
    let len = payload.len();
    let (header, chunk) = match class {
        ModelClass::Original => {
            // Two half-length pages (a third for an odd length). A 1-byte
            // image never terminates in the library; a half larger than the
            // report body overflows it.
            let half = len / 2;
            if half == 0 || half > report_len - 16 {
                return Err(FramingError::PayloadSize { len });
            }
            (
                Header::Original {
                    key: mirror_original(key),
                },
                half,
            )
        }
        ModelClass::Mini => {
            // One unmasked page byte: at most 256 pages.
            let chunk = report_len - 16;
            if len.div_ceil(chunk) > 256 {
                return Err(FramingError::PayloadSize { len });
            }
            (Header::Mini { key }, chunk)
        }
        _ => {
            let chunk = report_len - 8;
            if len.div_ceil(chunk) > MAX_PAGES_U16 {
                return Err(FramingError::PayloadSize { len });
            }
            (Header::Key8 { key }, chunk)
        }
    };
    Ok(Transfer {
        header,
        payload,
        chunk,
        report_len,
        page: 0,
        sent: 0,
        buffer: Vec::new(),
    })
}

/// Validates a Plus or Plus XL touch-strip write and returns its transfer.
pub(crate) fn touch_transfer(
    class: ModelClass,
    region: TouchRegion,
    payload: &[u8],
) -> Result<Transfer<'_>, FramingError> {
    let screen = class.touchscreen().ok_or(FramingError::NoTouchStrip)?;
    let TouchRegion {
        x,
        y,
        width,
        height,
    } = region;
    let inside = x <= screen.width
        && y <= screen.height
        && width >= 1
        && width <= screen.width - x
        && height >= 1
        && height <= screen.height - y;
    if !inside {
        return Err(FramingError::RegionOutOfBounds {
            x,
            y,
            width,
            height,
        });
    }
    if payload.is_empty() {
        return Err(FramingError::EmptyTouchImage);
    }
    let report_len = 1024;
    let chunk = report_len - 16;
    if payload.len().div_ceil(chunk) > MAX_PAGES_U16 {
        return Err(FramingError::PayloadSize { len: payload.len() });
    }
    Ok(Transfer {
        header: Header::Touch(region),
        payload,
        chunk,
        report_len,
        page: 0,
        sent: 0,
        buffer: Vec::new(),
    })
}

/// Validates and frames a Neo independent-window write. The eight-byte
/// header and 1016-byte chunks are byte-equal to the upstream library's
/// window transfer.
pub(crate) fn window_transfer(
    class: ModelClass,
    payload: &[u8],
) -> Result<Transfer<'_>, FramingError> {
    class.window_image().ok_or(FramingError::NoWindow)?;
    // An empty image is sent as the library's blank window.
    let payload = if payload.is_empty() {
        &NEO_WINDOW_JPEG[..]
    } else {
        payload
    };
    let report_len = 1024;
    let chunk = report_len - Header::Window.len();
    if payload.len().div_ceil(chunk) > MAX_PAGES_U16 {
        return Err(FramingError::PayloadSize { len: payload.len() });
    }
    Ok(Transfer {
        header: Header::Window,
        payload,
        chunk,
        report_len,
        page: 0,
        sent: 0,
        buffer: Vec::new(),
    })
}

/// Builds the Neo colour feature report for touch keys 8 and 9.
pub(crate) fn fill_touch_key_colour(
    class: ModelClass,
    key: u8,
    rgb: [u8; 3],
) -> Result<Vec<u8>, FramingError> {
    let first = class.key_count();
    let end = first.saturating_add(class.touch_key_count());
    if key < first || key >= end {
        return Err(FramingError::TouchKeyOutOfRange { key });
    }
    Ok(padded(&[0x03, 0x06, key, rgb[0], rgb[1], rgb[2]], 32))
}

/// The Original's column mirror (`_convert_key_id_origin`).
fn mirror_original(key: u8) -> u8 {
    let cols = 5;
    let col = key % cols;
    key - col + (cols - 1 - col)
}

/// The key-stream reset output report sent right after open.
pub(crate) fn reset_key_stream(class: ModelClass) -> Option<Vec<u8>> {
    let len = class.image_report_len()?;
    let mut report = vec![0_u8; len];
    if let Some(first) = report.first_mut() {
        *first = OUTPUT_REPORT_ID;
    }
    Some(report)
}

/// The reset feature report sent on every close. The Pedal has none.
pub(crate) fn reset(class: ModelClass) -> Option<Vec<u8>> {
    match class {
        ModelClass::Original | ModelClass::Mini => Some(padded(&[0x0B, 0x63], 17)),
        ModelClass::Pedal => None,
        _ => Some(padded(&[0x03, 0x02], 32)),
    }
}

/// The brightness feature report. The
/// percentage is clamped to 0…100 as the app and the library both do. The
/// XL, Neo and Original V2 report is 33 bytes, reproducing the library's
/// slice assignment. The Pedal has none.
pub(crate) fn brightness(class: ModelClass, percent: u8) -> Option<Vec<u8>> {
    let percent = percent.min(100);
    match class {
        ModelClass::Original | ModelClass::Mini => {
            Some(padded(&[0x05, 0x55, 0xAA, 0xD1, 0x01, percent], 17))
        }
        ModelClass::Plus | ModelClass::Studio | ModelClass::PlusXl => {
            Some(padded(&[0x03, 0x08, percent], 32))
        }
        ModelClass::OriginalV2 | ModelClass::Xl | ModelClass::Neo => {
            Some(padded(&[0x03, 0x08, percent], 33))
        }
        ModelClass::Pedal => None,
    }
}

fn padded(prefix: &[u8], len: usize) -> Vec<u8> {
    let mut report = vec![0_u8; len.max(prefix.len())];
    if let Some(head) = report.get_mut(..prefix.len()) {
        head.copy_from_slice(prefix);
    }
    report
}

/// The library's feature-report string decode: decode as ASCII with
/// replacement, cut at the first NUL, and strip
/// [`is_decoded_string_whitespace`] from both ends.
pub(crate) fn extract_string(response: &[u8], offset: usize) -> String {
    let tail = response.get(offset..).unwrap_or_default();
    let cut = tail
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(tail.len());
    let text: String = tail
        .get(..cut)
        .unwrap_or_default()
        .iter()
        .map(|byte| {
            if byte.is_ascii() {
                char::from(*byte)
            } else {
                char::REPLACEMENT_CHARACTER
            }
        })
        .collect();
    text.trim_matches(is_decoded_string_whitespace).to_owned()
}

/// The whitespace stripped from a decoded feature-report string, frozen by
/// Tab (U+0009), line feed (U+000A), vertical tab (U+000B), form
/// feed (U+000C), carriage return (U+000D), the four information separators
/// (U+001C to U+001F) and space (U+0020). An ASCII-with-replacement decode
/// produces no other whitespace. `char::is_whitespace` omits the
/// separators, so it cannot be used.
fn is_decoded_string_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | '\u{1C}'..='\u{1F}' | ' '
    )
}

/// A firmware string is kept only if it is non-empty, at most 64 characters
/// and printable. A decoded string holds only ASCII and
/// U+FFFD, so printable means free of ASCII control characters.
pub(crate) fn accept_firmware(text: String) -> Option<String> {
    let printable = !text.chars().any(|c| c.is_ascii_control());
    (!text.is_empty() && text.chars().count() <= 64 && printable).then_some(text)
}
