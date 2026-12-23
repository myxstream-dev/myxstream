//! Library model classes, the enumeration probe table and per-class
//! constants.
//!
//! The registry of *supported* decks lives in `myxstream-deck-model`; this
//! crate owns the wire class selected for every library probe row.

/// Elgato's USB vendor id.
pub const ELGATO_VENDOR_ID: u16 = 0x0FD9;

/// One wire protocol per library class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ModelClass {
    /// `StreamDeckOriginal` (`0x0060`): 15 keys, BMP, 8191-byte reports.
    Original,
    /// `StreamDeckOriginalV2` (Original V2 and the MK.2 family).
    OriginalV2,
    /// `StreamDeckMini` (Mini and its variants): 6 keys, BMP.
    Mini,
    /// `StreamDeckXL` (XL and XL V2): 32 keys, JPEG.
    Xl,
    /// `StreamDeckNeo`: 8 keys plus 2 touch keys, JPEG.
    Neo,
    /// `StreamDeckPedal`: 3 keys, no display.
    Pedal,
    /// `StreamDeckPlus`: 8 keys, 4 dials, 800×100 touch strip, JPEG.
    Plus,
    /// `StreamDeckStudio`: 32 keys and 2 dials.
    Studio,
    /// `StreamDeckPlusXL`: 36 keys, 6 dials and a 1200×100 touch strip.
    PlusXl,
}

/// The library's probe order: 18 `(PID, class)` pairs, each enumerated in
/// turn. `0x00B9` appears twice (`MK2_MODULE` and `MK2_V2`); both
/// map to the same class.
pub(crate) const PROBE_ORDER: [(u16, ModelClass); 18] = [
    (0x0060, ModelClass::Original),
    (0x006D, ModelClass::OriginalV2),
    (0x00A5, ModelClass::OriginalV2),
    (0x00B9, ModelClass::OriginalV2),
    (0x0063, ModelClass::Mini),
    (0x00B3, ModelClass::Mini),
    (0x009A, ModelClass::Neo),
    (0x006C, ModelClass::Xl),
    (0x0080, ModelClass::OriginalV2),
    (0x00B9, ModelClass::OriginalV2),
    (0x0086, ModelClass::Pedal),
    (0x0090, ModelClass::Mini),
    (0x00B8, ModelClass::Mini),
    (0x008F, ModelClass::Xl),
    (0x00BA, ModelClass::Xl),
    (0x00AA, ModelClass::Studio),
    (0x0084, ModelClass::Plus),
    (0x00C6, ModelClass::PlusXl),
];

/// The library class that drives an Elgato product id, if any.
#[must_use]
pub fn class_for_product(vendor_id: u16, product_id: u16) -> Option<ModelClass> {
    if vendor_id != ELGATO_VENDOR_ID {
        return None;
    }
    PROBE_ORDER
        .iter()
        .find(|(pid, _)| *pid == product_id)
        .map(|(_, class)| *class)
}

/// Encoded image format of a key or touch-strip payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ImageEncoding {
    /// Baseline JPEG.
    Jpeg,
    /// 24-bit bottom-up BMP.
    Bmp,
}

/// The chroma sampling of a JPEG payload, set per target. Every
/// JPEG target is 4:4:4; a target that needs
/// 4:2:0 again sets it in its own descriptor. A BMP payload ignores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum JpegChroma {
    /// 4:2:0 chroma subsampling.
    Subsampled420,
    /// 4:4:4, no chroma subsampling.
    Full444,
}

/// How the library transforms a composed image before encoding it
/// (`PILHelper.to_native_*_format`). The render crate applies it;
/// the class constants, not the persisted descriptor, are authoritative.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageSpec {
    /// Target width in pixels.
    pub width: u16,
    /// Target height in pixels.
    pub height: u16,
    /// Encoded format.
    pub encoding: ImageEncoding,
    /// Chroma sampling when `encoding` is JPEG.
    pub chroma: JpegChroma,
    /// Mirror left↔right after rotation.
    pub flip_horizontal: bool,
    /// Mirror top↔bottom after rotation.
    pub flip_vertical: bool,
    /// Counter-clockwise rotation in degrees, applied before flipping.
    pub rotation: u16,
}

/// A feature-report read: request id and length, and where the library
/// slices the string out of the response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FeatureRequest {
    pub(crate) report_id: u8,
    pub(crate) len: usize,
    pub(crate) string_offset: usize,
}

impl ModelClass {
    /// The library's `DECK_TYPE`, retained for HID diagnostics.
    #[must_use]
    pub fn deck_type(self) -> &'static str {
        match self {
            Self::Original | Self::OriginalV2 => "Stream Deck Original",
            Self::Mini => "Stream Deck Mini",
            Self::Xl => "Stream Deck XL",
            Self::Neo => "Stream Deck Neo",
            Self::Pedal => "Stream Deck Pedal",
            Self::Plus => "Stream Deck +",
            Self::Studio => "Stream Deck Studio",
            Self::PlusXl => "Stream Deck + XL",
        }
    }

    /// `KEY_COUNT`: keys that take images.
    #[must_use]
    pub fn key_count(self) -> u8 {
        match self {
            Self::Original | Self::OriginalV2 => 15,
            Self::Mini => 6,
            Self::Xl | Self::Studio => 32,
            Self::Neo | Self::Plus => 8,
            Self::Pedal => 3,
            Self::PlusXl => 36,
        }
    }

    /// Key inputs the reader reports: `KEY_COUNT + TOUCH_KEY_COUNT`. The Neo
    /// reports its two touch keys as indices 8 and 9.
    #[must_use]
    pub fn input_key_count(self) -> u8 {
        match self {
            Self::Neo => 10,
            other => other.key_count(),
        }
    }

    /// `DIAL_COUNT`.
    #[must_use]
    pub fn dial_count(self) -> u8 {
        match self {
            Self::Plus => 4,
            Self::Studio => 2,
            Self::PlusXl => 6,
            _ => 0,
        }
    }

    /// `DECK_VISUAL`: whether the deck takes key images and brightness.
    #[must_use]
    pub fn is_visual(self) -> bool {
        !matches!(self, Self::Pedal)
    }

    /// Key image geometry and transform (`KEY_*` constants).
    #[must_use]
    pub fn key_image(self) -> Option<ImageSpec> {
        let (side_w, side_h, encoding, flip_h, flip_v, rotation) = match self {
            Self::Original => (72, 72, ImageEncoding::Bmp, true, true, 0),
            Self::OriginalV2 => (72, 72, ImageEncoding::Jpeg, true, true, 0),
            Self::Mini => (80, 80, ImageEncoding::Bmp, false, true, 90),
            Self::Xl | Self::Neo => (96, 96, ImageEncoding::Jpeg, true, true, 0),
            Self::Plus => (120, 120, ImageEncoding::Jpeg, false, false, 0),
            Self::Studio => (144, 112, ImageEncoding::Jpeg, false, false, 0),
            Self::PlusXl => (112, 112, ImageEncoding::Jpeg, false, false, 90),
            Self::Pedal => return None,
        };
        Some(ImageSpec {
            width: side_w,
            height: side_h,
            encoding,
            chroma: JpegChroma::Full444,
            flip_horizontal: flip_h,
            flip_vertical: flip_v,
            rotation,
        })
    }

    /// Independent touch-key count. Neo reports these after its eight
    /// image keys, at indices 8 and 9.
    #[must_use]
    pub fn touch_key_count(self) -> u8 {
        u8::from(self == Self::Neo) * 2
    }

    /// Independent window geometry and transform.
    #[must_use]
    pub fn window_image(self) -> Option<ImageSpec> {
        (self == Self::Neo).then_some(ImageSpec {
            width: 248,
            height: 58,
            encoding: ImageEncoding::Jpeg,
            chroma: JpegChroma::Full444,
            flip_horizontal: false,
            flip_vertical: false,
            rotation: 180,
        })
    }

    /// Touch-strip geometry (`TOUCHSCREEN_*` constants).
    #[must_use]
    pub fn touchscreen(self) -> Option<ImageSpec> {
        let (width, rotation) = match self {
            Self::Plus => (800, 0),
            Self::PlusXl => (1200, 90),
            _ => return None,
        };
        Some(ImageSpec {
            width,
            height: 100,
            encoding: ImageEncoding::Jpeg,
            chroma: JpegChroma::Full444,
            flip_horizontal: false,
            flip_vertical: false,
            rotation,
        })
    }

    /// Length of one image output report (`IMAGE_REPORT_LENGTH` /
    /// `_IMG_PACKET_LEN`), which is also the key-stream reset length.
    pub(crate) fn image_report_len(self) -> Option<usize> {
        match self {
            Self::Original => Some(8191),
            Self::Pedal => None,
            _ => Some(1024),
        }
    }

    /// Bytes requested by one `hid_read`.
    pub(crate) fn input_report_len(self) -> usize {
        match self {
            Self::Original => 16,
            Self::OriginalV2 => 19,
            Self::Mini | Self::Pedal => 7,
            Self::Xl => 36,
            Self::Neo | Self::Plus => 14,
            Self::Studio => 43,
            Self::PlusXl => 64,
        }
    }

    /// The serial-number feature read. The Mini reads 17 bytes only for PID
    /// `0x0063` and 32 for its other PIDs.
    pub(crate) fn serial_request(self, product_id: u16) -> FeatureRequest {
        match self {
            Self::Original => feature(0x03, 17, 5),
            Self::Mini => feature(0x03, if product_id == 0x0063 { 17 } else { 32 }, 5),
            Self::Plus | Self::Studio => feature(0x06, 32, 5),
            Self::OriginalV2 | Self::Xl | Self::Neo | Self::Pedal | Self::PlusXl => {
                feature(0x06, 32, 2)
            }
        }
    }

    /// The firmware-version feature read.
    pub(crate) fn firmware_request(self) -> FeatureRequest {
        match self {
            Self::Original | Self::Mini => feature(0x04, 17, 5),
            Self::Plus | Self::Studio => feature(0x05, 32, 5),
            Self::OriginalV2 | Self::Xl | Self::Neo | Self::Pedal | Self::PlusXl => {
                feature(0x05, 32, 6)
            }
        }
    }

    /// Studio Get Unit Information request, read after firmware.
    pub(crate) fn unit_information_request(self) -> Option<FeatureRequest> {
        (self == Self::Studio).then_some(feature(0x08, 32, 0))
    }
}

const fn feature(report_id: u8, len: usize, string_offset: usize) -> FeatureRequest {
    FeatureRequest {
        report_id,
        len,
        string_offset,
    }
}
