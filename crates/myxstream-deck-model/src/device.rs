//! Capability descriptors for supported Stream Deck models.

use serde::Serialize;

pub use myxstream_core::deck_geometry::{DeckModel, PhysicalGeometry};

/// Persisted metadata for one supported deck model.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct DeviceDescriptor {
    /// Stable descriptor id.
    pub id: &'static str,
    /// User-facing model name.
    pub name: &'static str,
    /// USB vendor id.
    pub vid: u16,
    /// USB product ids, with the canonical virtual-device id first.
    pub pids: &'static [u16],
    /// Key columns.
    pub key_cols: u16,
    /// Key rows.
    pub key_rows: u16,
    /// Key image width and height.
    pub key_size: [u16; 2],
    /// Encoder count.
    pub dials: u8,
    /// Whether a touch strip exists.
    pub touch_strip: bool,
    /// Whether the device has a visual surface.
    pub is_visual: bool,
    /// Persisted key image format metadata.
    pub key_image_format: &'static str,
    /// Persisted horizontal/vertical flip metadata.
    pub key_flip: [bool; 2],
    /// Persisted clockwise rotation metadata.
    pub key_rotation: u16,
    /// Touchscreen dimensions.
    pub touchscreen_size: Option<[u16; 2]>,
    /// Number of independent touch keys.
    pub touch_keys: u8,
    /// Independent window dimensions.
    pub window_size: Option<[u16; 2]>,
}

impl DeviceDescriptor {
    /// Number of key slots.
    #[must_use]
    pub const fn key_count(self) -> usize {
        self.key_cols as usize * self.key_rows as usize
    }

    /// Canonical USB product id used by virtual-device projections.
    #[must_use]
    pub const fn canonical_pid(self) -> u16 {
        match self.pids {
            [first, ..] => *first,
            [] => 0,
        }
    }

    /// Front-face geometry used to draw this model at physical proportions.
    #[must_use]
    pub fn physical_geometry(self) -> Option<&'static PhysicalGeometry> {
        DeckModel::from_descriptor_id(self.id).map(myxstream_core::deck_geometry::geometry)
    }
}

const VENDOR_ID: u16 = 0x0fd9;
const REGISTRY: [DeviceDescriptor; 9] = [
    DeviceDescriptor {
        id: "streamdeck-original",
        name: "Stream Deck",
        vid: VENDOR_ID,
        pids: &[0x0060],
        key_cols: 5,
        key_rows: 3,
        key_size: [72, 72],
        dials: 0,
        touch_strip: false,
        is_visual: true,
        key_image_format: "BMP",
        key_flip: [false, false],
        key_rotation: 0,
        touchscreen_size: None,
        touch_keys: 0,
        window_size: None,
    },
    DeviceDescriptor {
        id: "streamdeck-mk2",
        name: "Stream Deck MK.2",
        vid: VENDOR_ID,
        pids: &[0x006d, 0x0080, 0x00a5, 0x00b9],
        key_cols: 5,
        key_rows: 3,
        key_size: [72, 72],
        dials: 0,
        touch_strip: false,
        is_visual: true,
        key_image_format: "JPEG",
        key_flip: [false, false],
        key_rotation: 0,
        touchscreen_size: None,
        touch_keys: 0,
        window_size: None,
    },
    DeviceDescriptor {
        id: "streamdeck-mini",
        name: "Stream Deck Mini",
        vid: VENDOR_ID,
        pids: &[0x0063, 0x0090, 0x00b3, 0x00b8],
        key_cols: 3,
        key_rows: 2,
        key_size: [80, 80],
        dials: 0,
        touch_strip: false,
        is_visual: true,
        key_image_format: "BMP",
        key_flip: [false, false],
        key_rotation: 90,
        touchscreen_size: None,
        touch_keys: 0,
        window_size: None,
    },
    DeviceDescriptor {
        id: "streamdeck-xl",
        name: "Stream Deck XL",
        vid: VENDOR_ID,
        pids: &[0x006c, 0x008f, 0x00ba],
        key_cols: 8,
        key_rows: 4,
        key_size: [96, 96],
        dials: 0,
        touch_strip: false,
        is_visual: true,
        key_image_format: "JPEG",
        key_flip: [false, false],
        key_rotation: 0,
        touchscreen_size: None,
        touch_keys: 0,
        window_size: None,
    },
    DeviceDescriptor {
        id: "streamdeck-neo",
        name: "Stream Deck Neo",
        vid: VENDOR_ID,
        pids: &[0x009a],
        key_cols: 4,
        key_rows: 2,
        key_size: [96, 96],
        dials: 0,
        touch_strip: false,
        is_visual: true,
        key_image_format: "JPEG",
        key_flip: [false, false],
        key_rotation: 0,
        touchscreen_size: None,
        touch_keys: 2,
        window_size: Some([248, 58]),
    },
    DeviceDescriptor {
        id: "streamdeck-pedal",
        name: "Stream Deck Pedal",
        vid: VENDOR_ID,
        pids: &[0x0086],
        key_cols: 3,
        key_rows: 1,
        key_size: [0, 0],
        dials: 0,
        touch_strip: false,
        is_visual: false,
        key_image_format: "JPEG",
        key_flip: [false, false],
        key_rotation: 0,
        touchscreen_size: None,
        touch_keys: 0,
        window_size: None,
    },
    DeviceDescriptor {
        id: "streamdeck-plus",
        name: "Stream Deck +",
        vid: VENDOR_ID,
        pids: &[0x0084],
        key_cols: 4,
        key_rows: 2,
        key_size: [120, 120],
        dials: 4,
        touch_strip: true,
        is_visual: true,
        key_image_format: "JPEG",
        key_flip: [false, false],
        key_rotation: 0,
        touchscreen_size: Some([800, 100]),
        touch_keys: 0,
        window_size: None,
    },
    DeviceDescriptor {
        id: "streamdeck-plus-xl",
        name: "Stream Deck + XL",
        vid: VENDOR_ID,
        pids: &[0x00c6],
        key_cols: 9,
        key_rows: 4,
        key_size: [112, 112],
        dials: 6,
        touch_strip: true,
        is_visual: true,
        key_image_format: "JPEG",
        key_flip: [false, false],
        key_rotation: 90,
        touchscreen_size: Some([1200, 100]),
        touch_keys: 0,
        window_size: None,
    },
    DeviceDescriptor {
        id: "streamdeck-studio",
        name: "Stream Deck Studio",
        vid: VENDOR_ID,
        pids: &[0x00aa],
        key_cols: 16,
        key_rows: 2,
        key_size: [144, 112],
        dials: 2,
        touch_strip: false,
        is_visual: true,
        key_image_format: "JPEG",
        key_flip: [false, false],
        key_rotation: 0,
        touchscreen_size: None,
        touch_keys: 0,
        window_size: None,
    },
];

/// Exact frozen descriptor registry, in reference behaviour order.
#[must_use]
pub const fn descriptors() -> &'static [DeviceDescriptor] {
    &REGISTRY
}

/// Find a descriptor by its persisted id.
#[must_use]
pub fn by_id(id: &str) -> Option<&'static DeviceDescriptor> {
    REGISTRY.iter().find(|descriptor| descriptor.id == id)
}

/// Find a supported model by its USB identity.
#[must_use]
pub fn by_vid_pid(vid: u16, pid: u16) -> Option<&'static DeviceDescriptor> {
    REGISTRY
        .iter()
        .find(|descriptor| descriptor.vid == vid && descriptor.pids.contains(&pid))
}
