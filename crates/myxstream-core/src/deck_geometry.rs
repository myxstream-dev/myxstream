//! Canonical front-face geometry for supported Stream Deck models.

/// Largest key count admitted by one page or custom virtual grid.
pub const MAX_PAGE_KEYS: usize = 36;

/// Whether a stored image reference has the Deck-Key glyph shape admitted
/// by the renderer. The glyph id may fall back to its letter disc, but the
/// role, optional style and field count must still be valid.
#[must_use]
pub fn is_deck_key_glyph_reference(reference: &str) -> bool {
    let Some(value) = reference.strip_prefix("glyph:") else {
        return false;
    };
    let mut parts = value.split(':');
    let Some(_id) = parts.next().filter(|id| !id.is_empty()) else {
        return false;
    };
    let valid_role = matches!(
        parts.next(),
        Some("red" | "green" | "blue" | "cyan" | "magenta" | "yellow" | "orange" | "nav")
    );
    let valid_style = parts
        .next()
        .is_none_or(|style| matches!(style, "action" | "rest" | "nav"));
    valid_role && valid_style && parts.next().is_none()
}

/// Whether a stored image reference is a picture whose authored offsets are
/// meaningful. A bundled library row is glyph artwork even when its stable
/// stored form is an `asset:` digest; imported picture-pack and file assets
/// are raster pictures.
#[must_use]
pub fn is_raster_picture_reference(reference: &str, bundled_library: bool) -> bool {
    !reference.is_empty() && !reference.starts_with("glyph:") && !bundled_library
}

/// Whether `reference` is an image the user chose instead of the action's
/// state-specific default. Plugin actions have no provider default, so every
/// non-empty stored image is chosen.
#[must_use]
pub fn is_chosen_image_reference(reference: &str, default: Option<&str>) -> bool {
    !reference.is_empty() && Some(reference) != default
}

/// Largest logical title size whose line box fits the Deck Key's lower
/// 30/144 glyph band at `key_height`.
#[must_use]
pub fn glyph_bar_font_limit(key_height: u32) -> u16 {
    let maximum_height = key_height
        .saturating_mul(30)
        .div_euclid(144)
        .saturating_sub(2)
        .max(1);
    (6..=64)
        .rev()
        .find(|logical| {
            let raster_size = u32::from(*logical).saturating_mul(3).div_ceil(2);
            let line_height = raster_size.saturating_mul(115).div_ceil(100);
            line_height.saturating_add(4) <= maximum_height
        })
        .unwrap_or(6)
}

/// A supported physical model, independent of its persisted descriptor.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum DeckModel {
    Original,
    Mini,
    Xl,
    Plus,
    PlusXl,
    Neo,
    Pedal,
    Studio,
}

impl DeckModel {
    /// Map a stable persisted descriptor id to its physical model.
    #[must_use]
    pub fn from_descriptor_id(id: &str) -> Option<Self> {
        match id {
            "streamdeck-original" | "streamdeck-mk2" => Some(Self::Original),
            "streamdeck-mini" => Some(Self::Mini),
            "streamdeck-xl" => Some(Self::Xl),
            "streamdeck-plus" => Some(Self::Plus),
            "streamdeck-plus-xl" => Some(Self::PlusXl),
            "streamdeck-neo" => Some(Self::Neo),
            "streamdeck-pedal" => Some(Self::Pedal),
            "streamdeck-studio" => Some(Self::Studio),
            _ => None,
        }
    }
}

/// A point in canonical layout units on a device's front face.
///
/// Devices with an Elgato layout use native LCD pixels. The Pedal uses its
/// millimetre schematic; provisional Studio uses 0.1 mm.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PhysicalPoint {
    pub x: u16,
    pub y: u16,
}

/// A size in canonical layout units.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PhysicalSize {
    pub width: u16,
    pub height: u16,
}

/// A rectangle in canonical layout units on a device's front face.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PhysicalRect {
    pub origin: PhysicalPoint,
    pub size: PhysicalSize,
}

/// Maximum key columns represented by an Elgato HID pixel layout.
pub const MAX_KEY_COLUMNS: usize = 16;
/// Maximum key rows represented by an Elgato HID pixel layout.
pub const MAX_KEY_ROWS: usize = 4;

/// The authoritative front-face layout for a supported device.
///
/// `lcd` locates the exact native-pixel coordinate space inside the body.
/// Key offsets and `display` are relative to that LCD origin. `key_grid_origin`
/// locates the first visible key, not LCD `(0,0)`. Explicit
/// offsets preserve vendor-published uneven gaps. Dial centres are relative
/// to the chassis and are schematic because the HID reference gives no dial
/// dimensions; only the first `dial_count` entries are used. The LCD-module
/// frame is retained as source metadata but is not a second device outline.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PhysicalGeometry {
    pub chassis: PhysicalSize,
    pub chassis_corner_radius: u16,
    pub lcd_module_frame: PhysicalRect,
    pub lcd: Option<PhysicalRect>,
    /// Top-left of the visible key grid in chassis coordinates.
    ///
    /// The vendor offsets below remain in native LCD coordinates. Models
    /// without a measured housing centre the bounding box of all drawn front
    /// modules inside the derived chassis.
    pub key_grid_origin: PhysicalPoint,
    pub key_columns: u16,
    pub key_rows: u16,
    pub key_column_offsets: [u16; MAX_KEY_COLUMNS],
    pub key_row_offsets: [u16; MAX_KEY_ROWS],
    pub key_size: PhysicalSize,
    pub display: Option<PhysicalRect>,
    pub sensor_displays: [PhysicalRect; 2],
    pub sensor_count: u8,
    pub dial_centres: [PhysicalPoint; 6],
    pub dial_count: u8,
    pub dial_radius: u16,
}

impl PhysicalGeometry {
    /// Number of physical press regions in the row-major key grid.
    #[must_use]
    pub const fn key_count(self) -> usize {
        self.key_columns as usize * self.key_rows as usize
    }

    /// Active vendor-published key-column origins, relative to the LCD.
    #[must_use]
    pub fn key_columns(&self) -> &[u16] {
        self.key_column_offsets
            .get(..self.key_columns as usize)
            .unwrap_or_default()
    }

    /// Active vendor-published key-row origins, relative to the LCD.
    #[must_use]
    pub fn key_rows(&self) -> &[u16] {
        self.key_row_offsets
            .get(..self.key_rows as usize)
            .unwrap_or_default()
    }
}

const fn point(x: u16, y: u16) -> PhysicalPoint {
    PhysicalPoint { x, y }
}

const fn size(width: u16, height: u16) -> PhysicalSize {
    PhysicalSize { width, height }
}

const fn rect(x: u16, y: u16, width: u16, height: u16) -> PhysicalRect {
    PhysicalRect {
        origin: point(x, y),
        size: size(width, height),
    }
}

const NO_DIALS: [PhysicalPoint; 6] = [point(0, 0); 6];
const NO_SENSORS: [PhysicalRect; 2] = [rect(0, 0, 0, 0); 2];

// The measured Plus has 61/58 native units from its chassis sides
// to the 120-unit key grid. Derived housings round their 59.5-unit mean to
// the nearest whole registry unit and use it as their minimum border.
const PLUS_SIDE_BORDER_TWICE: u16 = 119;
const PLUS_KEY_SIZE: u16 = 120;
// The measured Plus leaves 119 units below its dials; the derived
// Plus-family encoder band scales it by key size.
const PLUS_BELOW_DIALS: u16 = 119;

const fn derived_border(key_size: u16) -> u16 {
    (key_size * PLUS_SIDE_BORDER_TWICE + PLUS_KEY_SIZE) / (PLUS_KEY_SIZE * 2)
}

/// A Plus measurement scaled to another key size, rounded half up
/// (derived Plus-family rows).
const fn scale_from_plus_key(value: u16, key_size: u16) -> u16 {
    (value * key_size + PLUS_KEY_SIZE / 2) / PLUS_KEY_SIZE
}

// Plus XL encoder band: window bottom at body y 24 + 774 = 798, then
// the Plus's 169-unit window-to-dial-centre band scaled to the 112 key.
const PLUS_XL_DIAL_Y: u16 = 24 + 774 + scale_from_plus_key(169, 112);

const REGISTRY: [(DeckModel, PhysicalGeometry); 8] = [
    (
        DeckModel::Original,
        PhysicalGeometry {
            chassis: size(460 + derived_border(72) * 2, 266 + derived_border(72) * 2),
            chassis_corner_radius: 10,
            lcd_module_frame: rect(0, 0, 533, 341),
            lcd: Some(rect(25, 31, 480, 272)),
            key_grid_origin: point(derived_border(72), derived_border(72)),
            key_columns: 5,
            key_rows: 3,
            key_column_offsets: [11, 108, 205, 302, 399, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            key_row_offsets: [5, 102, 199, 0],
            key_size: size(72, 72),
            display: None,
            sensor_displays: NO_SENSORS,
            sensor_count: 0,
            dial_centres: NO_DIALS,
            dial_count: 0,
            dial_radius: 0,
        },
    ),
    (
        DeckModel::Mini,
        PhysicalGeometry {
            chassis: size(295 + derived_border(80) * 2, 188 + derived_border(80) * 2),
            chassis_corner_radius: 9,
            lcd_module_frame: rect(0, 0, 384, 278),
            lcd: Some(rect(26, 14, 320, 240)),
            key_grid_origin: point(derived_border(80), derived_border(80)),
            key_columns: 3,
            key_rows: 2,
            key_column_offsets: [14, 122, 229, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            key_row_offsets: [26, 134, 0, 0],
            key_size: size(80, 80),
            display: None,
            sensor_displays: NO_SENSORS,
            sensor_count: 0,
            dial_centres: NO_DIALS,
            dial_count: 0,
            dial_radius: 0,
        },
    ),
    (
        DeckModel::Xl,
        PhysicalGeometry {
            // The 600-unit LCD is three units taller than the key-grid body
            // obtained from the proportional minimum. Centre the drawn grid
            // in 600 so its two borders differ by only one unit.
            chassis: size(992 + derived_border(96) * 2, 600),
            chassis_corner_radius: 12,
            lcd_module_frame: rect(0, 0, 1_094, 707),
            lcd: Some(rect(34, 2, 1_024, 600)),
            key_grid_origin: point(derived_border(96), 49),
            key_columns: 8,
            key_rows: 4,
            key_column_offsets: [
                14, 142, 270, 398, 526, 654, 782, 910, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
            key_row_offsets: [47, 182, 317, 452],
            key_size: size(96, 96),
            display: None,
            sensor_displays: NO_SENSORS,
            sensor_count: 0,
            dial_centres: NO_DIALS,
            dial_count: 0,
            dial_radius: 0,
        },
    ),
    (
        DeckModel::Plus,
        PhysicalGeometry {
            // The 4× button schematic's stroke-centre key is 96 px and its
            // body is 717×717 px: 120/96 = 1.25, hence 896×896 rounded.
            // Its compressed LCD internals cannot coexist with the exact
            // 800×480 pixel layout, so only the exterior whitespace is
            // proportionally reconciled.
            chassis: size(896, 896),
            chassis_corner_radius: 20,
            lcd_module_frame: rect(1, 43, 894, 572),
            lcd: Some(rect(48, 68, 800, 480)),
            key_grid_origin: point(61, 80),
            key_columns: 4,
            key_rows: 2,
            key_column_offsets: [13, 232, 451, 670, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            key_row_offsets: [12, 172, 0, 0],
            key_size: size(120, 120),
            display: Some(rect(0, 380, 800, 100)),
            sensor_displays: NO_SENSORS,
            sensor_count: 0,
            // Schematic: centres align with key columns; diameter is one key.
            dial_centres: [
                point(121, 717),
                point(340, 717),
                point(559, 717),
                point(778, 717),
                point(0, 0),
                point(0, 0),
            ],
            dial_count: 4,
            dial_radius: 60,
        },
    ),
    (
        DeckModel::PlusXl,
        PhysicalGeometry {
            // Elgato's buttons drawing outlines the LCD module only, so the
            // housing follows the derived-border rule on the left,
            // right and top of the key/window bounds (x 11..1271, y 32..774
            // in LCD units), and the encoder band rule below. The radius is
            // the Plus's 20 scaled by key size. No photographed measurement
            // is used.
            chassis: size(
                1_260 + derived_border(112) * 2,
                PLUS_XL_DIAL_Y + 56 + scale_from_plus_key(PLUS_BELOW_DIALS, 112),
            ),
            chassis_corner_radius: scale_from_plus_key(20, 112),
            lcd_module_frame: rect(37, 19, 1_296, 810),
            lcd: Some(rect(45, 24, 1_280, 800)),
            key_grid_origin: point(derived_border(112), derived_border(112)),
            key_columns: 9,
            key_rows: 4,
            key_column_offsets: [
                11, 154, 298, 441, 585, 728, 872, 1_015, 1_159, 0, 0, 0, 0, 0, 0, 0,
            ],
            key_row_offsets: [32, 176, 318, 462],
            key_size: size(112, 112),
            display: Some(rect(40, 674, 1_200, 100)),
            sensor_displays: NO_SENSORS,
            sensor_count: 0,
            dial_centres: [
                point(185, PLUS_XL_DIAL_Y),
                point(385, PLUS_XL_DIAL_Y),
                point(585, PLUS_XL_DIAL_Y),
                point(785, PLUS_XL_DIAL_Y),
                point(985, PLUS_XL_DIAL_Y),
                point(1_185, PLUS_XL_DIAL_Y),
            ],
            dial_count: 6,
            dial_radius: 56,
        },
    ),
    (
        DeckModel::Neo,
        PhysicalGeometry {
            // Native y=9..320 covers keys plus the infobar; the sensor
            // displays sit inside the same bounding box.
            chassis: size(474 + derived_border(96) * 2, 311 + derived_border(96) * 2),
            chassis_corner_radius: 4,
            lcd_module_frame: rect(0, 0, 488, 329),
            lcd: Some(rect(45, 39, 480, 320)),
            key_grid_origin: point(derived_border(96), derived_border(96)),
            key_columns: 4,
            key_rows: 2,
            key_column_offsets: [3, 129, 255, 381, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            key_row_offsets: [9, 135, 0, 0],
            key_size: size(96, 96),
            display: Some(rect(116, 262, 248, 58)),
            sensor_displays: [rect(3, 283, 96, 16), rect(381, 283, 96, 16)],
            sensor_count: 2,
            dial_centres: NO_DIALS,
            dial_count: 0,
            dial_radius: 0,
        },
    ),
    (
        DeckModel::Pedal,
        PhysicalGeometry {
            // No LCD exists; this screen-less product is recorded in
            // whole-millimetre schematic units rather than inventing pixels.
            chassis: size(175, 244),
            chassis_corner_radius: 8,
            lcd_module_frame: rect(0, 0, 175, 244),
            lcd: None,
            // Three 45 mm press regions 14 mm apart, centred in the 175 mm
            // width: 6 mm each side.
            key_grid_origin: point(6, 30),
            key_columns: 3,
            key_rows: 1,
            key_column_offsets: [6, 65, 124, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            key_row_offsets: [30, 0, 0, 0],
            key_size: size(45, 160),
            display: None,
            sensor_displays: NO_SENSORS,
            sensor_count: 0,
            dial_centres: NO_DIALS,
            dial_count: 0,
            dial_radius: 0,
        },
    ),
    (
        DeckModel::Studio,
        PhysicalGeometry {
            // Provisional rule-derived 0.1 mm schematic.
            // It deliberately contains no photo-derived dimensions.
            chassis: size(4_470, 440),
            chassis_corner_radius: 20,
            lcd_module_frame: rect(0, 0, 4_470, 440),
            lcd: None,
            key_grid_origin: point(350, 41),
            key_columns: 16,
            key_rows: 2,
            key_column_offsets: [
                0, 237, 474, 711, 948, 1_185, 1_422, 1_659, 1_896, 2_133, 2_370, 2_607, 2_844,
                3_081, 3_318, 3_555,
            ],
            key_row_offsets: [0, 189, 0, 0],
            key_size: size(216, 168),
            display: None,
            sensor_displays: NO_SENSORS,
            sensor_count: 0,
            dial_centres: [
                point(175, 220),
                point(4_295, 220),
                point(0, 0),
                point(0, 0),
                point(0, 0),
                point(0, 0),
            ],
            dial_count: 2,
            dial_radius: 84,
        },
    ),
];

/// Every distinct supported physical geometry in this registry's order.
#[must_use]
pub fn models() -> impl ExactSizeIterator<Item = DeckModel> {
    REGISTRY.iter().map(|(model, _)| *model)
}

/// Look up one model's physical front-face geometry.
#[must_use]
pub fn geometry(model: DeckModel) -> &'static PhysicalGeometry {
    REGISTRY
        .iter()
        .find(|(candidate, _)| *candidate == model)
        .map_or(&REGISTRY[0].1, |(_, geometry)| geometry)
}

#[cfg(test)]
mod tests;
