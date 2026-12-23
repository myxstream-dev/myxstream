//! Pure Control Desk chassis geometry shared by set-up and the workbench.
//!
//! These rectangles are in window coordinates and carry no widget inset.
//! The glide and the live face use them as their sole endpoints.

use iced::{Point, Rectangle, Size};
use myxstream_widgets::deck::{
    DeckHeroKind, RingCamera, chooser_slot_size, chooser_slots,
    workbench_chassis_rect as place_workbench_chassis,
};

use crate::app::Layout;

// The stacked layout's minimum window and content bounds.
const STACKED_MIN_WIDTH: f32 = 1_032.0;
const STACKED_MIN_HEIGHT: f32 = 720.0;
const CONTENT_OUTER_ALLOWANCE: f32 = 60.0;
const CONTENT_MAX_WIDTH: f32 = 1_080.0;
const HERO_WIDE_WIDTH: f32 = 544.0;
const HERO_HEIGHT_BUDGET: f32 = 64.0;
const HERO_CANVAS_INSET: f32 = 8.0;
const HERO_STACKED_OUTER_INSET: f32 = 64.0;
const HERO_STACKED_MAX_CANVAS: f32 = 480.0;
const HERO_WIDTH_FLOOR: f32 = 260.0;
const HERO_STACKED_TOP: f32 = 16.0;
const CONFIGURE_HERO_CANVAS_WIDTH: f32 = 560.0;
const CONFIGURE_COLUMN_GAP: f32 = 48.0;
const CONFIGURE_COLUMN_WIDTH: f32 = 480.0;
const RING_HERO_FACTOR: f32 = 0.6;
const RING_STAGE_HEIGHT_FACTOR: f32 = 1.3;
const RING_STAGE_HEIGHT_SLACK: f32 = 36.0;
// The chooser column's rows below the stage. The view lays out exactly these
// heights and gaps, so the centred text column and the absolutely placed
// stage agree at every size.
pub(crate) const CHOOSER_STAGE_TO_NAME: f32 = 12.0;
pub(crate) const CHOOSER_NAME_HEIGHT: f32 = 18.0;
pub(crate) const CHOOSER_NAME_TO_INSTRUCTION: f32 = 4.0;
pub(crate) const CHOOSER_INSTRUCTION_HEIGHT: f32 = 14.0;
pub(crate) const CHOOSER_INSTRUCTION_TO_DOTS: f32 = 8.0;
pub(crate) const CHOOSER_DOTS_HEIGHT: f32 = 20.0;
pub(crate) const CHOOSER_DOTS_TO_CONTROLS: f32 = 16.0;
pub(crate) const CHOOSER_CONTROLS_HEIGHT: f32 = 28.0;
const CHOOSER_ROWS_BELOW_STAGE: f32 = CHOOSER_STAGE_TO_NAME
    + CHOOSER_NAME_HEIGHT
    + CHOOSER_NAME_TO_INSTRUCTION
    + CHOOSER_INSTRUCTION_HEIGHT
    + CHOOSER_INSTRUCTION_TO_DOTS
    + CHOOSER_DOTS_HEIGHT
    + CHOOSER_DOTS_TO_CONTROLS
    + CHOOSER_CONTROLS_HEIGHT;
pub(crate) const WORKBENCH_TOOLBAR_HEIGHT: f32 = 44.0;
const WORKBENCH_GUTTER: f32 = 16.0;

/// The state-independent wide set-up placement used by settled and moving
/// projections.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SetupLayout {
    pub(crate) hero: Rectangle,
    pub(crate) column: Rectangle,
    pub(crate) stage: Rectangle,
}

/// The shell body between its header and footer.
#[must_use]
pub(crate) fn body(window: Size, layout: Layout) -> Rectangle {
    let frame = crate::screens::shell::FRAME_INSET;
    let header = crate::screens::shell::header::HEIGHT;
    let footer = crate::screens::shell::footer::height(layout);
    Rectangle::new(
        Point::new(frame, frame + header),
        Size::new(
            (window.width - 2.0 * frame).max(0.0),
            (window.height - 2.0 * frame - header - footer).max(0.0),
        ),
    )
}

/// The one set-up/workbench responsive rule.
#[must_use]
pub(crate) fn stacked(window: Size) -> bool {
    window.width < STACKED_MIN_WIDTH || window.height < STACKED_MIN_HEIGHT
}

/// The registry-backed chassis aspect shared by set-up and workbench endpoints.
#[must_use]
pub(crate) fn chassis_aspect(kind: DeckHeroKind) -> f32 {
    kind.aspect().max(f32::EPSILON)
}

fn content(window: Size, layout: Layout) -> Rectangle {
    let body = body(window, layout);
    let width = (body.width - CONTENT_OUTER_ALLOWANCE).clamp(0.0, CONTENT_MAX_WIDTH);
    Rectangle::new(
        Point::new(body.x + (body.width - width) * 0.5, body.y),
        Size::new(width, body.height),
    )
}

fn stacked_hero_width(window: Size) -> f32 {
    ((window.width - HERO_STACKED_OUTER_INSET).min(HERO_STACKED_MAX_CANVAS)
        - HERO_CANVAS_INSET * 2.0)
        .max(HERO_WIDTH_FLOOR)
}

/// Width of the chassis drawn by the configure hero.
#[must_use]
pub(crate) fn hero_width(window: Size, layout: Layout, kind: DeckHeroKind) -> f32 {
    if stacked(window) {
        return stacked_hero_width(window);
    }
    HERO_WIDE_WIDTH
        .min(((body(window, layout).height - HERO_HEIGHT_BUDGET) / chassis_aspect(kind)).floor())
}

/// The configure hero's chassis rectangle.
#[must_use]
pub(crate) fn setup_layout(
    window: Size,
    layout: Layout,
    kind: DeckHeroKind,
    configure_height: f32,
) -> SetupLayout {
    let body = body(window, layout);
    let width = hero_width(window, layout, kind);
    let height = width * chassis_aspect(kind);
    let outer_height = height + 2.0 * HERO_CANVAS_INSET;
    let column_height = (outer_height - HERO_CANVAS_INSET)
        .max(configure_height)
        .min((body.height - 2.0 * HERO_STACKED_TOP).max(0.0));
    let stage_height = outer_height.max(column_height);
    let stage_y = body.y + (body.height - stage_height) * 0.5;
    let x = if stacked(window) {
        body.x + (body.width - width) * 0.5
    } else {
        content(window, layout).x + HERO_CANVAS_INSET
    };
    let y = if stacked(window) {
        body.y + HERO_STACKED_TOP + HERO_CANVAS_INSET
    } else {
        stage_y + HERO_CANVAS_INSET
    };
    let hero = Rectangle::new(Point::new(x, y), Size::new(width, height));
    let content = content(window, layout);
    let column_y = if outer_height >= column_height + HERO_CANVAS_INSET {
        stage_y + HERO_CANVAS_INSET
    } else {
        stage_y
    };
    let column = Rectangle::new(
        Point::new(
            content.x + CONFIGURE_HERO_CANVAS_WIDTH + CONFIGURE_COLUMN_GAP,
            column_y,
        ),
        Size::new(
            (content.width - CONFIGURE_HERO_CANVAS_WIDTH - CONFIGURE_COLUMN_GAP)
                .clamp(0.0, CONFIGURE_COLUMN_WIDTH),
            column_height,
        ),
    );
    SetupLayout {
        hero,
        column,
        stage: Rectangle::new(
            Point::new(content.x, stage_y),
            Size::new(content.width, stage_height),
        ),
    }
}

/// The configure hero's chassis rectangle.
#[must_use]
pub(crate) fn hero_rect(
    window: Size,
    layout: Layout,
    kind: DeckHeroKind,
    configure_height: f32,
) -> Rectangle {
    setup_layout(window, layout, kind, configure_height).hero
}

/// The configure column's settled wide-layout rectangle.
///
/// It is derived from the same content box and hero canvas allocation as
/// [`hero_rect`], so an in-flight glide cannot land on a parallel formula.
#[must_use]
pub(crate) fn configure_column_rect(
    window: Size,
    layout: Layout,
    kind: DeckHeroKind,
    configure_height: f32,
) -> Rectangle {
    setup_layout(window, layout, kind, configure_height).column
}

/// The selected kind's chassis in the chooser ring's kind-independent box.
#[must_use]
pub(crate) fn ring_front_rect(window: Size, layout: Layout, kind: DeckHeroKind) -> Rectangle {
    ring_camera(window, layout).front_rect(chooser_slot_size(
        ring_slot_width(window, layout),
        chassis_aspect(kind),
    ))
}

/// The chooser's front width W. It depends on no
/// deck kind: every slot fits a W × W box, so the stage is `ceil(1.3 W) + 36`
/// and the column adds the rows below it. Wide windows clamp W so that whole
/// column fits the body; stacked windows keep 0.6 × the stacked hero.
#[must_use]
pub(crate) fn ring_slot_width(window: Size, layout: Layout) -> f32 {
    if stacked(window) {
        return (RING_HERO_FACTOR * stacked_hero_width(window)).round();
    }
    let available =
        body(window, layout).height - RING_STAGE_HEIGHT_SLACK - CHOOSER_ROWS_BELOW_STAGE;
    (RING_HERO_FACTOR * HERO_WIDE_WIDTH)
        .round()
        .min((available / RING_STAGE_HEIGHT_FACTOR).floor())
        .max(0.0)
}

fn ring_camera(window: Size, layout: Layout) -> RingCamera {
    let width = ring_slot_width(window, layout);
    let stage_height = (RING_STAGE_HEIGHT_FACTOR * width).ceil() + RING_STAGE_HEIGHT_SLACK;
    let column_height = stage_height + CHOOSER_ROWS_BELOW_STAGE;
    let body = body(window, layout);
    let stage_origin = Point::new(
        body.center_x() - width,
        body.y + (body.height - column_height) * 0.5,
    );
    RingCamera::new(stage_origin, width, width)
}

/// Fixed chooser canvas containing the complete shared ring camera.
#[must_use]
pub(crate) fn ring_stage_rect(window: Size, layout: Layout) -> Rectangle {
    ring_camera(window, layout).stage()
}

/// Pointer hit boxes for the chassis planes the chooser currently draws,
/// indexed by deck. They use the painted ring's camera, position and slot
/// box, so whitespace around the ring does not pause rotation. A deck the
/// ring does not draw (or draws fully faded) has an empty rectangle.
#[must_use]
pub(crate) fn ring_slot_rects(
    window: Size,
    layout: Layout,
    kinds: &[DeckHeroKind],
    position: f32,
) -> Vec<Rectangle> {
    let camera = ring_camera(window, layout);
    let width = ring_slot_width(window, layout);
    let mut rects = vec![Rectangle::default(); kinds.len()];
    for slot in chooser_slots(kinds.len(), position) {
        let (Some(rect), Some(kind)) = (rects.get_mut(slot.deck), kinds.get(slot.deck)) else {
            continue;
        };
        if slot.fade > 0.0 {
            *rect = camera
                .projected_bounds(slot.theta, chooser_slot_size(width, chassis_aspect(*kind)));
        }
    }
    rects
}

pub(crate) fn workbench_area(window: Size, layout: Layout) -> Rectangle {
    let body = body(window, layout);
    Rectangle::new(
        Point::new(body.x + WORKBENCH_GUTTER, body.y + WORKBENCH_TOOLBAR_HEIGHT),
        Size::new(
            (body.width - 2.0 * WORKBENCH_GUTTER).max(0.0),
            (body.height - WORKBENCH_TOOLBAR_HEIGHT - WORKBENCH_GUTTER).max(0.0),
        ),
    )
}

/// The non-overlapping Control Desk bands once the editor, actions column
/// and optional two-row tray have been reserved.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WorkbenchBands {
    pub(crate) deck: Rectangle,
    pub(crate) tray: Rectangle,
    pub(crate) editor: Rectangle,
    pub(crate) panel: Rectangle,
}

/// Resolve the workbench from the outside in. The actions panel owns the
/// right edge, the side editor precedes it, and the deck/tray canvas uses
/// only the remaining width. A zero tray or editor produces an empty band.
#[must_use]
pub(crate) fn workbench_bands(
    window: Size,
    layout: Layout,
    panel_width: f32,
    editor_width: f32,
    tray_height: f32,
) -> WorkbenchBands {
    let area = workbench_area(window, layout);
    let panel_width = panel_width.clamp(0.0, area.width);
    let panel = Rectangle::new(
        Point::new(area.x + area.width - panel_width, area.y),
        Size::new(panel_width, area.height),
    );
    let editor_width = editor_width.clamp(0.0, (area.width - panel_width).max(0.0));
    let editor = Rectangle::new(
        Point::new(panel.x - editor_width, area.y),
        Size::new(editor_width, area.height),
    );
    let canvas_x = area.x + WORKBENCH_GUTTER;
    let canvas_right = editor.x - WORKBENCH_GUTTER;
    let canvas_width = (canvas_right - canvas_x).max(0.0);
    // An open tray is drawn on the area's bottom edge, level with the editor
    // and actions dock, so its
    // band ends there; without a tray the canvas keeps its bottom gutter.
    let bottom_gutter = if tray_height > 0.0 {
        0.0
    } else {
        WORKBENCH_GUTTER
    };
    let bottom = area.y + area.height - bottom_gutter;
    let tray_height = tray_height.clamp(0.0, area.height);
    let tray_y = (bottom - tray_height).max(area.y);
    let tray = Rectangle::new(
        Point::new(canvas_x, tray_y),
        Size::new(canvas_width, tray_height.min((bottom - tray_y).max(0.0))),
    );
    let deck = Rectangle::new(
        Point::new(canvas_x, area.y),
        Size::new(canvas_width, (tray.y - area.y).max(0.0)),
    );
    WorkbenchBands {
        deck,
        tray,
        editor,
        panel,
    }
}

/// The sole workbench live-face and ready-glide destination.
#[must_use]
pub(crate) fn workbench_chassis_rect(
    window: Size,
    layout: Layout,
    kind: DeckHeroKind,
) -> Rectangle {
    place_workbench_chassis(
        workbench_area(window, layout),
        chassis_aspect(kind),
        stacked(window),
    )
}

#[cfg(test)]
mod tests;
