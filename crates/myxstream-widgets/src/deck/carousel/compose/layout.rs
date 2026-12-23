//! Face inputs and the local geometry for keys, dials and the display.

use iced::{Color, Point, Rectangle, Size};
use myxstream_core::deck_geometry::DeckModel;

use super::super::projection::FRAME_PADDING;
use crate::audio::support::count_f32;
use crate::deck::DeviceFaceColors;
use crate::deck::device_geometry::{DeviceGeometry, DialGeometry, device_geometry};
use crate::deck::face::FaceImage;
use crate::deck::strip::StripGeometry;

/// One key of a page face (the slot record the live face reads).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FaceKey {
    pub glyph: String,
    pub title: String,
    /// The glyph and title's design role (`textHeading` when empty).
    pub role: String,
    pub empty: bool,
    pub selected: bool,
    pub face: Option<FaceImage>,
    pub meter: Option<f32>,
}

/// One dial zone of a page face.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FaceZone {
    pub occupied: bool,
    /// Whether this empty zone is the current slot and therefore owns "+".
    pub selected: bool,
    pub title: String,
    pub face: Option<FaceImage>,
}

/// Neo's page information bar on a page face: the
/// composed side planes show the same name and position as the live bar.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FaceInfoBar {
    pub name: String,
    /// One-based page number and page count, when the caller knows them.
    pub position: Option<(usize, usize)>,
    /// Whether each touch point has a page in its direction.
    pub touch_tint: [bool; 2],
    /// The colour the device lights both touch points with, when the deck
    /// reports it; it replaces `touch_tint`'s accent rule, so a
    /// plane matches the live plate.
    pub touch_colour: Option<Color>,
    /// The page's live Infobar slot face; without one the
    /// bar draws the page name and position locally.
    pub face: Option<FaceImage>,
    /// The page's Infobar slot holds no control: the window is its ground,
    /// nothing else.
    pub empty: bool,
}

/// A face's slot outlines in page coordinates. They are never rasterised
/// into the page pixels: a plane strokes them along its projected edges in
/// screen pixels after the warp, so a constant thin outline survives
/// foreshortening. Every slot wears the same skin frame and only the
/// settled current plane may overlay its current slot.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlaneOutlines {
    /// Every key's tile box, assigned or empty.
    pub keys: Vec<Rectangle>,
    /// The touch display's box and the left edges of its zones after the
    /// first (the dividers).
    pub strip: Option<(Rectangle, Vec<f32>)>,
    /// Neo's Infobar window.
    pub info_bar: Option<Rectangle>,
    /// Physical dial boxes on every face whose device exposes dials.
    pub dials: Vec<Rectangle>,
    /// Neo's touch points, in the same page coordinates. They are lights,
    /// never stroked; the boxes stay with the
    /// plane's slot geometry for its readers.
    pub touch_points: Vec<Rectangle>,
}

impl PlaneOutlines {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
            && self.strip.is_none()
            && self.info_bar.is_none()
            && self.dials.is_empty()
    }
}

/// The touch strip of a page face, when the deck has one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FaceStrip {
    pub native_width: u32,
    pub native_height: u32,
    pub zones: Vec<FaceZone>,
}

/// A page face, owned so it can be composed on a blocking thread.
#[derive(Clone, Debug, PartialEq)]
pub struct FaceSpec {
    /// The page id (names the nodes: `previewKey_<id>_<i>`, …).
    pub page_id: String,
    /// 426 × 304 wide, 248 × 178 compact.
    pub face: Size,
    /// Physical model for the workbench. `None` selects the generic fixture
    /// geometry used by isolated widget specimens.
    pub model: Option<DeckModel>,
    /// Exact chassis-local geometry when the owning device is known. This
    /// also carries generic virtual grids and model-shaped virtual fronts.
    pub geometry: Option<DeviceGeometry>,
    /// Whether registry encoder circles belong on this front. Model-shaped
    /// virtual decks retain the model's key geometry without hardware dials.
    pub show_dials: bool,
    /// Renderer-resolved grounds for a physical device face.
    pub device_faces: Option<DeviceFaceColors>,
    pub columns: usize,
    /// 96 wide, 56 compact.
    pub key_size: f32,
    /// `controlGap`: 14 wide, 8 compact.
    pub gap: f32,
    pub keys: Vec<FaceKey>,
    pub strip: Option<FaceStrip>,
    /// Neo's info bar, drawn on the composed face when the geometry has a
    /// window but no touch strip.
    pub info_bar: Option<FaceInfoBar>,
}

/// The page face's boxes in page coordinates (the frame's top-left is the
/// origin; the face is inset by [`FRAME_PADDING`]).
#[derive(Clone, Debug, PartialEq)]
pub struct FaceLayout {
    pub page: Size,
    pub face: Rectangle,
    /// The centred `Column { grid; strip }`.
    pub column: Rectangle,
    pub grid: Rectangle,
    pub keys: Vec<Rectangle>,
    pub strip: Option<StripGeometry>,
    pub dials: Vec<DialGeometry>,
}

impl FaceLayout {
    #[must_use]
    #[expect(
        clippy::too_many_lines,
        reason = "the physical and generic face projections are kept together for direct geometry comparison"
    )]
    pub fn new(spec: &FaceSpec) -> Self {
        // clone: face layout takes an owned copy of optional caller-supplied geometry.
        if let Some(physical) = spec.geometry.clone().or_else(|| {
            spec.model
                .and_then(|model| device_geometry(model, spec.face.width))
        }) {
            let page = spec.face;
            let face = Rectangle::with_size(spec.face);
            let translate = |rectangle: Rectangle| rectangle;
            let keys: Vec<_> = physical.keys.iter().copied().map(translate).collect();
            let grid = keys.iter().fold(Rectangle::default(), |bounds, key| {
                if bounds.width == 0.0 {
                    *key
                } else {
                    let left = bounds.x.min(key.x);
                    let top = bounds.y.min(key.y);
                    let right = (bounds.x + bounds.width).max(key.x + key.width);
                    let bottom = (bounds.y + bounds.height).max(key.y + key.height);
                    Rectangle::new(Point::new(left, top), Size::new(right - left, bottom - top))
                }
            });
            let strip = spec
                .strip
                .as_ref()
                .zip(physical.display)
                .map(|(strip, display)| {
                    StripGeometry::new(
                        display.position(),
                        display.width,
                        strip.native_width,
                        strip.native_height,
                        strip.zones.len(),
                    )
                });
            let dials = physical
                .dials
                .into_iter()
                .filter(|_| spec.show_dials)
                .map(|dial| DialGeometry {
                    centre: dial.centre,
                    ..dial
                })
                .collect();
            return Self {
                page,
                face,
                column: face,
                grid,
                keys,
                strip,
                dials,
            };
        }
        let page = Size::new(
            spec.face.width + 2.0 * FRAME_PADDING,
            spec.face.height + 2.0 * FRAME_PADDING,
        );
        let face = Rectangle::new(Point::new(FRAME_PADDING, FRAME_PADDING), spec.face);
        let columns = spec.columns.max(1);
        let rows = spec.keys.len().div_ceil(columns);
        let span = |count: usize| {
            if count == 0 {
                0.0
            } else {
                count_f32(count) * spec.key_size + count_f32(count - 1) * spec.gap
            }
        };
        let grid_size = Size::new(span(columns.min(spec.keys.len().max(1))), span(rows));
        let strip_size = spec
            .strip
            .as_ref()
            .filter(|strip| {
                StripGeometry::exists(strip.native_width, strip.native_height, strip.zones.len())
            })
            .map(|strip| {
                StripGeometry::new(
                    Point::ORIGIN,
                    spec.face.width,
                    strip.native_width,
                    strip.native_height,
                    strip.zones.len(),
                )
                .size
            });
        let column_size = Size::new(
            grid_size
                .width
                .max(strip_size.map_or(0.0, |size| size.width)),
            grid_size.height + strip_size.map_or(0.0, |size| spec.gap + size.height),
        );
        // `anchors.centerIn: parent`.
        let column = Rectangle::new(
            Point::new(
                face.x + (face.width - column_size.width) / 2.0,
                face.y + (face.height - column_size.height) / 2.0,
            ),
            column_size,
        );
        let grid = Rectangle::new(column.position(), grid_size);
        let keys = (0..spec.keys.len())
            .map(|index| {
                let (row, column_index) = (index / columns, index % columns);
                Rectangle::new(
                    Point::new(
                        grid.x + count_f32(column_index) * (spec.key_size + spec.gap),
                        grid.y + count_f32(row) * (spec.key_size + spec.gap),
                    ),
                    Size::new(spec.key_size, spec.key_size),
                )
            })
            .collect();
        let strip = spec.strip.as_ref().and_then(|strip| {
            strip_size.map(|_| {
                StripGeometry::new(
                    Point::new(column.x, grid.y + grid_size.height + spec.gap),
                    spec.face.width,
                    strip.native_width,
                    strip.native_height,
                    strip.zones.len(),
                )
            })
        });
        Self {
            page,
            face,
            column,
            grid,
            keys,
            strip,
            dials: Vec::new(),
        }
    }
}
