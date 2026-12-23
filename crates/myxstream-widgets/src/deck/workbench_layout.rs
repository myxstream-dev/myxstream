//! Shared Control Desk block placement.

use iced::{Point, Rectangle, Size};

// The rail is the reference main-column edge.
pub const RAIL_WIDTH: f32 = 52.0;
// Main-column side allowance.
const BLOCK_HORIZONTAL_ALLOWANCE: f32 = 32.0;
// Stacked main-column allowance.
const STACKED_HORIZONTAL_ALLOWANCE: f32 = 24.0;
// The maximum stage/block width.
const BLOCK_MAX_WIDTH: f32 = 1_080.0;
// Maximum stacked block and its chassis inset.
const STACKED_BLOCK_MAX_WIDTH: f32 = 480.0;
pub const STACKED_CHASSIS_INSET: f32 = 16.0;
// Wide chassis.
pub const WIDE_CHASSIS_WIDTH: f32 = 544.0;
// Stage head/foot and pager outside the chassis. Editing is contextual, so
// no edit row is part of the block.
pub const BLOCK_HEIGHT_EXCLUDING_CHASSIS: f32 = 90.0;
// Face inset inside its carousel plane.
pub const CAROUSEL_FRAME_PADDING: f32 = 14.0;
// Centred or low-height top inset.
pub const BLOCK_VERTICAL_INSET: f32 = 16.0;
// Usable compact floor; scroll below it.
const MIN_LEGIBLE_CHASSIS: f32 = 240.0;

/// Place the complete workbench block within `body` beside the collapsed rail.
///
/// Every expanded picker/editor is an overlay, so only the 52 px
/// rail is reserved and closed, opening and open states have identical deck
/// geometry.
#[must_use]
pub fn workbench_block_rect(body: Rectangle, content_height: f32, stacked: bool) -> Rectangle {
    let dock_width = RAIL_WIDTH.min(body.width.max(0.0));
    let main_width = (body.width - dock_width).max(0.0);
    let allowance = if stacked {
        STACKED_HORIZONTAL_ALLOWANCE
    } else {
        BLOCK_HORIZONTAL_ALLOWANCE
    };
    let maximum = if stacked {
        STACKED_BLOCK_MAX_WIDTH
    } else {
        BLOCK_MAX_WIDTH
    };
    let width = (main_width - allowance).clamp(0.0, maximum);

    let x = body.x + (body.width - RAIL_WIDTH - width).max(0.0) / 2.0;
    let free_height = body.height - content_height;
    let y = body.y
        + if free_height >= 2.0 * BLOCK_VERTICAL_INSET {
            free_height / 2.0
        } else {
            BLOCK_VERTICAL_INSET
        };
    let y = y.round();

    Rectangle::new(Point::new(x, y), Size::new(width, content_height.max(0.0)))
}

/// Chassis width from the real body and dock budget. At compact heights it
/// shrinks enough to keep the complete block visible; below the usable deck
/// floor width, the scroll view owns the remaining vertical overflow.
#[must_use]
pub fn workbench_chassis_width(body: Rectangle, aspect: f32, stacked: bool) -> f32 {
    let block = workbench_block_rect(body, 0.0, stacked);
    let width_limit = (block.width - STACKED_CHASSIS_INSET).max(0.0);
    let aspect = aspect.max(f32::EPSILON);
    if !stacked {
        let height_limit =
            ((body.height - 2.0 * BLOCK_VERTICAL_INSET - BLOCK_HEIGHT_EXCLUDING_CHASSIS) / aspect)
                .floor()
                .max(0.0);
        return WIDE_CHASSIS_WIDTH.min(height_limit);
    }
    let height_limit =
        ((body.height - BLOCK_VERTICAL_INSET - BLOCK_HEIGHT_EXCLUDING_CHASSIS) / aspect).max(0.0);
    // At MIN_SIZE, keeping the deck legible takes priority and the enclosing
    // OmScrollView makes the edit row reachable.
    width_limit.min(height_limit.max(MIN_LEGIBLE_CHASSIS))
}

/// The sole placement of the live workbench chassis inside its block.
#[must_use]
pub fn workbench_chassis_rect(body: Rectangle, aspect: f32, stacked: bool) -> Rectangle {
    let width = workbench_chassis_width(body, aspect, stacked);
    let height = width * aspect.max(0.0);
    let block = workbench_block_rect(body, height + BLOCK_HEIGHT_EXCLUDING_CHASSIS, stacked);
    Rectangle::new(
        Point::new(block.x + (block.width - width) * 0.5, block.y + 28.0),
        Size::new(width, height),
    )
}

#[cfg(test)]
mod tests;
