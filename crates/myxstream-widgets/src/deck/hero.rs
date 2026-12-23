//! Animated Stream Deck silhouette for the Control Desk set-up flow.
//!
//! Animation state is owned by the screen. This widget is a pure renderer:
//! it receives the two endpoints, interpolation fraction, idle-wave phase,
//! and optional hardware-press ripple on every frame.
//!
//! Module map: `plate` paints static hardware; `builder` configures the animated hero; `setup` composes setup UI;
//! `paint` renders hero frames; `carousel` renders the first-run deck ring.

use iced::widget::canvas::{self, Canvas, Frame, Geometry, Path, Stroke};
use iced::widget::{Space, container, stack};
use iced::{Color, Element, Length, Pixels, Point, Rectangle, Size, Vector, mouse};
use myxstream_core::deck_geometry::{self, DeckModel};

use super::DeviceFaceColors;
use super::device_geometry::{DeviceGeometry, device_geometry};
use super::face::FaceImage;
use super::ring::{
    RingCamera, chooser_slot_size, chooser_slots, paint_contact_shadow, tessellate_circle,
    tessellate_rounded_rect,
};
use crate::semantics::{Role, SemanticValue, SemanticWidget, Semantics};
use crate::style::ButtonState;
use crate::text::{OmText, TextRole};
use crate::theme::Skin;

const DEFAULT_HERO_HEIGHT: f32 = 260.0;
const CAROUSEL_HERO_HEIGHT: f32 = 350.0;
// Dial stroke and label proportions.
pub(crate) const DIAL_EDGE_WIDTH: f32 = 1.5;
pub(crate) const DIAL_POINTER_WIDTH: f32 = 1.0;
pub(crate) const DIAL_LABEL_SCALE: f32 = 0.32;
pub(crate) const DIAL_LABEL_MIN: f32 = 7.0;
// Set-up edges are the wash at 0.70, a
// free dial ring at 0.45 and pointer ink at 0.45; dial labels are ink at
// 0.72. The landing morph starts from exactly these values.
pub(crate) const LANDING_RING_WASH: f32 = 0.45;
pub(crate) const LANDING_POINTER_INK: f32 = 0.45;
pub(crate) const LANDING_LABEL_INK: f32 = 0.72;

/// The supported physical silhouettes and bounded virtual grid preview.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeckHeroKind {
    Original,
    Plus,
    PlusXl,
    Mini,
    Xl,
    Neo,
    Pedal,
    Studio,
    Virtual {
        columns: u8,
        rows: u8,
    },
    /// A virtual deck of a model's shape: the model's chassis and
    /// keys, with no dials, touch strip, info bar or sensor windows. Built
    /// by [`DeckHeroKind::keys_only`] only for a model that has any of
    /// them; every other model shape is that model's own kind.
    KeysOnly(DeckModel),
}

impl DeckHeroKind {
    /// The kind of a keys-only virtual deck of `model`'s shape.
    #[must_use]
    pub fn keys_only(model: DeckModel) -> Self {
        let physical = deck_geometry::geometry(model);
        if physical.dial_count == 0 && physical.display.is_none() && physical.sensor_count == 0 {
            Self::from_model(model)
        } else {
            Self::KeysOnly(model)
        }
    }

    #[must_use]
    pub const fn model(self) -> Option<DeckModel> {
        match self {
            Self::KeysOnly(model) => Some(model),
            Self::Original => Some(DeckModel::Original),
            Self::Plus => Some(DeckModel::Plus),
            Self::PlusXl => Some(DeckModel::PlusXl),
            Self::Mini => Some(DeckModel::Mini),
            Self::Xl => Some(DeckModel::Xl),
            Self::Neo => Some(DeckModel::Neo),
            Self::Pedal => Some(DeckModel::Pedal),
            Self::Studio => Some(DeckModel::Studio),
            Self::Virtual { .. } => None,
        }
    }

    #[must_use]
    pub const fn from_model(model: DeckModel) -> Self {
        match model {
            DeckModel::Original => Self::Original,
            DeckModel::Mini => Self::Mini,
            DeckModel::Xl => Self::Xl,
            DeckModel::Plus => Self::Plus,
            DeckModel::PlusXl => Self::PlusXl,
            DeckModel::Neo => Self::Neo,
            DeckModel::Pedal => Self::Pedal,
            DeckModel::Studio => Self::Studio,
        }
    }

    /// Height/width ratio of the accepted control-derived silhouette.
    #[must_use]
    pub fn aspect(self) -> f32 {
        if let Some(model) = self.model() {
            let physical = deck_geometry::geometry(model).chassis;
            f32::from(physical.height) / f32::from(physical.width)
        } else if let Self::Virtual { columns, rows } = self {
            virtual_grid_units(rows) / virtual_grid_units(columns)
        } else {
            1.0
        }
    }
}

// Virtual grids use square key units, with one-quarter-key
// gaps and an equal outer margin. This keeps every 1..=8 grid legible while
// remaining a deliberately generic silhouette rather than fake hardware.
const VIRTUAL_KEY_UNITS: f32 = 4.0;
const VIRTUAL_GAP_UNITS: f32 = 1.0;

fn virtual_grid_units(count: u8) -> f32 {
    let count = f32::from(count.max(1));
    count * VIRTUAL_KEY_UNITS + (count - 1.0) * VIRTUAL_GAP_UNITS + 2.0
}

/// Scale either a registry-backed physical front or the accepted generic
/// virtual grid into one chassis-local geometry source.
#[must_use]
pub fn deck_geometry(kind: DeckHeroKind, target_width: f32) -> Option<DeviceGeometry> {
    if let DeckHeroKind::KeysOnly(model) = kind {
        return device_geometry(model, target_width).map(|geometry| DeviceGeometry {
            display: None,
            sensor_displays: Vec::new(),
            dials: Vec::new(),
            ..geometry
        });
    }
    if let Some(model) = kind.model() {
        return device_geometry(model, target_width);
    }
    let DeckHeroKind::Virtual { columns, rows } = kind else {
        return None;
    };
    if !target_width.is_finite() || target_width <= 0.0 {
        return None;
    }
    let columns = columns.max(1);
    let rows = rows.max(1);
    let scale = target_width / virtual_grid_units(columns);
    let key = VIRTUAL_KEY_UNITS * scale;
    let step = (VIRTUAL_KEY_UNITS + VIRTUAL_GAP_UNITS) * scale;
    let margin = scale;
    let keys = (0..usize::from(rows))
        .flat_map(|row| {
            (0..usize::from(columns)).map(move |column| {
                Rectangle::new(
                    Point::new(
                        margin + f32::from(u8::try_from(column).unwrap_or(u8::MAX)) * step,
                        margin + f32::from(u8::try_from(row).unwrap_or(u8::MAX)) * step,
                    ),
                    Size::new(key, key),
                )
            })
        })
        .collect();
    Some(DeviceGeometry {
        chassis: Rectangle::new(
            Point::ORIGIN,
            Size::new(target_width, target_width * kind.aspect()),
        ),
        chassis_corner_radius: scale,
        lcd: None,
        keys,
        display: None,
        sensor_displays: Vec::new(),
        dials: Vec::new(),
    })
}

/// Preview content selected on the configuration step.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum HeroPreview {
    #[default]
    None,
    Audio {
        /// Number of leading key slots the commissioned profile will occupy.
        keys: usize,
        /// Number of leading dial slots the commissioned profile will occupy.
        dials: usize,
    },
    Blank,
    Import,
    Progress,
    Ready,
    /// The dark physical face beneath workbench affordances.
    Workbench,
}

/// The semantic state of one truthful set-up step.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SetupStepState {
    Done,
    Current,
    Pending,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct HeroKey {
    bounds: Rectangle,
    column: usize,
    row: usize,
    opacity: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct HeroDial {
    center: Point,
    radius: f32,
    index: usize,
}

#[derive(Clone, Debug, PartialEq)]
struct HeroLayout {
    body: Rectangle,
    keys: Vec<HeroKey>,
    strip: Option<Rectangle>,
    sensor_displays: Vec<Rectangle>,
    dials: Vec<HeroDial>,
    controls_opacity: f32,
}

/// Scale the shared, measured physical registry into one drawing rectangle.
fn hero_layout(kind: DeckHeroKind, bounds: Rectangle) -> HeroLayout {
    const INSET: f32 = 8.0;
    let available_width = (bounds.width - INSET * 2.0).max(0.0);
    let available_height = (bounds.height - INSET * 2.0).max(0.0);
    let target_width = available_width.min(available_height / kind.aspect());
    let chassis_size = deck_geometry(kind, target_width).map_or_else(
        || Size::new(target_width, target_width * kind.aspect()),
        |geometry| geometry.chassis.size(),
    );
    let body = Rectangle::new(
        Point::new(
            bounds.x + (bounds.width - chassis_size.width) * 0.5,
            bounds.y + (bounds.height - chassis_size.height) * 0.5,
        ),
        chassis_size,
    );
    hero_layout_on_body(kind, body)
}

fn hero_layout_on_body(kind: DeckHeroKind, body: Rectangle) -> HeroLayout {
    let Some(geometry) = deck_geometry(kind, body.width) else {
        return empty_layout(body);
    };
    let columns = kind.model().map_or_else(
        || match kind {
            DeckHeroKind::Virtual { columns, .. } => usize::from(columns.max(1)),
            _ => 1,
        },
        |model| usize::from(deck_geometry::geometry(model).key_columns),
    );
    let keys = geometry
        .keys
        .iter()
        .enumerate()
        .map(|(index, key)| HeroKey {
            bounds: Rectangle::new(body.position() + Vector::new(key.x, key.y), key.size()),
            column: index % columns,
            row: index / columns,
            opacity: 1.0,
        })
        .collect();
    let strip = geometry.display.map(|display| {
        Rectangle::new(
            body.position() + Vector::new(display.x, display.y),
            display.size(),
        )
    });
    let sensor_displays = geometry
        .sensor_displays
        .iter()
        .map(|display| {
            Rectangle::new(
                body.position() + Vector::new(display.x, display.y),
                display.size(),
            )
        })
        .collect();
    let dials = geometry
        .dials
        .iter()
        .enumerate()
        .map(|(index, dial)| HeroDial {
            center: body.position() + Vector::new(dial.centre.x, dial.centre.y),
            radius: dial.radius,
            index,
        })
        .collect();
    HeroLayout {
        body,
        keys,
        strip,
        sensor_displays,
        dials,
        controls_opacity: 1.0,
    }
}

fn empty_layout(body: Rectangle) -> HeroLayout {
    HeroLayout {
        body,
        keys: Vec::new(),
        strip: None,
        sensor_displays: Vec::new(),
        dials: Vec::new(),
        controls_opacity: 1.0,
    }
}

fn morph_layout(
    from: &HeroLayout,
    to: &HeroLayout,
    target_body: Rectangle,
    fraction: f32,
    same_kind: bool,
) -> HeroLayout {
    let fraction = fraction.clamp(0.0, 1.0);
    let (source, controls_opacity) = if same_kind {
        (from, 1.0)
    } else if fraction < 0.5 {
        (from, 1.0 - fraction * 2.0)
    } else {
        (to, fraction * 2.0 - 1.0)
    };
    let scale_x = target_body.width / source.body.width.max(f32::EPSILON);
    let scale_y = target_body.height / source.body.height.max(f32::EPSILON);
    let map_point = |point: Point| {
        Point::new(
            target_body.x + (point.x - source.body.x) * scale_x,
            target_body.y + (point.y - source.body.y) * scale_y,
        )
    };
    let map_rect = |rect: Rectangle| {
        Rectangle::new(
            map_point(rect.position()),
            Size::new(rect.width * scale_x, rect.height * scale_y),
        )
    };
    HeroLayout {
        body: target_body,
        keys: source
            .keys
            .iter()
            .map(|key| HeroKey {
                bounds: map_rect(key.bounds),
                opacity: key.opacity * controls_opacity,
                ..*key
            })
            .collect(),
        strip: source.strip.map(map_rect),
        sensor_displays: source
            .sensor_displays
            .iter()
            .copied()
            .map(map_rect)
            .collect(),
        dials: source
            .dials
            .iter()
            .map(|dial| HeroDial {
                center: map_point(dial.center),
                radius: dial.radius * scale_x.min(scale_y),
                index: dial.index,
            })
            .collect(),
        controls_opacity,
    }
}

/// Lay each endpoint out at its own physical aspect before mapping the
/// selected, cross-fading face onto the animated chassis rectangle.
fn transition_layout(
    from: DeckHeroKind,
    to: DeckHeroKind,
    target_body: Rectangle,
    fraction: f32,
) -> HeroLayout {
    let endpoint = |kind: DeckHeroKind| {
        hero_layout_on_body(
            kind,
            Rectangle::new(
                target_body.position(),
                Size::new(target_body.width, target_body.width * kind.aspect()),
            ),
        )
    };
    morph_layout(
        &endpoint(from),
        &endpoint(to),
        target_body,
        fraction,
        from == to,
    )
}

/// Test-support seam for the GUI's real set-up glide rectangles.
#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub fn hero_morph_controls_inside(
    from: DeckHeroKind,
    to: DeckHeroKind,
    target_body: Rectangle,
    fraction: f32,
) -> bool {
    let layout = transition_layout(from, to, target_body, fraction);
    let rect_inside = |inner: Rectangle| {
        inner.x >= target_body.x - 0.001
            && inner.y >= target_body.y - 0.001
            && inner.x + inner.width <= target_body.x + target_body.width + 0.001
            && inner.y + inner.height <= target_body.y + target_body.height + 0.001
    };
    layout.keys.iter().all(|key| rect_inside(key.bounds))
        && layout.strip.is_none_or(rect_inside)
        && layout.sensor_displays.iter().copied().all(rect_inside)
        && layout.dials.iter().all(|dial| {
            dial.center.x - dial.radius >= target_body.x - 0.001
                && dial.center.y - dial.radius >= target_body.y - 0.001
                && dial.center.x + dial.radius <= target_body.x + target_body.width + 0.001
                && dial.center.y + dial.radius <= target_body.y + target_body.height + 0.001
        })
}

/// The independently rendered layer of a deck hero.
#[derive(Clone, Copy, Debug, Default)]
enum HeroLayer {
    #[default]
    Full,
    Edges {
        dials_only: bool,
    },
    Faces {
        info_bar: bool,
    },
}

/// A stateless, skin-driven deck drawing.
#[derive(Clone, Debug)]
pub struct DeckHero<'a> {
    skin: &'a Skin,
    from: DeckHeroKind,
    to: DeckHeroKind,
    morph: f32,
    wave: f32,
    ripple: Option<(usize, f32)>,
    preview: HeroPreview,
    progress: f32,
    preview_fraction: f32,
    device_fill: f32,
    chassis_blend: Option<f32>,
    opacity: f32,
    face_opacity: f32,
    raster_affordances_alpha: Option<f32>,
    layer: HeroLayer,
    width: Length,
    height: Length,
    name: String,
    wash: Option<Color>,
    live_faces: Vec<Option<&'a FaceImage>>,
    live_strip_faces: Vec<Option<&'a FaceImage>>,
    live_info_bar_face: Option<&'a FaceImage>,
    touch_tint: [bool; 2],
    touch_colour: Option<Color>,
    face_overlay_keys: Vec<bool>,
    face_overlay_zones: Vec<bool>,
    chassis: Option<Rectangle>,
    device_faces: Option<DeviceFaceColors>,
}

/// The workbench's non-interactive physical chassis. Live key and display
/// controls are positioned above it by the screen from the same geometry.
#[derive(Debug)]
pub struct DeckPlate<'a> {
    kind: DeckHeroKind,
    skin: &'a Skin,
    device: DeviceFaceColors,
    width: f32,
    height: f32,
    landing_fraction: f32,
    landing_wash: Option<Color>,
    surface_controls: bool,
    touch_tint: [bool; 2],
    touch_colour: Option<Color>,
}

mod builder;
mod carousel;
mod paint;
mod plate;
mod setup;
pub use carousel::{CarouselDeck, DeckCarousel};
pub use setup::{
    SetupTone, fade_veil, hero_name, setup_actions_fit, setup_body, setup_caption,
    setup_card_error, setup_card_veil, setup_error_box, setup_eyebrow, setup_positioned,
    setup_soft, setup_step, setup_veil,
};
pub(crate) use setup::{landing_edge, zone_divider_xs};
#[cfg(test)]
#[path = "hero_frame_tests.rs"]
mod hero_frame_tests;

#[cfg(test)]
mod tests;
