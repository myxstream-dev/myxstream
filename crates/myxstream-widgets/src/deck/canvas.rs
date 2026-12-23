//! What the deck canvas widgets share: slot kinds, the roving rule, the
//! canvas key reading of `XDeckKey`/`XTouchStrip`, and the pointer drag
//! gesture of their `DragHandler`s.
//!
//! The drag itself is application state ([`DragController`](crate::drag::DragController)).
//! A source widget owns only the gesture in flight: it starts
//! the drag once the pointer passes the threshold, and only from then on
//! does it capture pointer moves, so a scrolling parent keeps ownership of
//! a press that never became a drag (`OmScrollView`'s content-first rule).
//! Every position it publishes is window-logical: the widget's own
//! coordinates plus the translation iced last passed to `Widget::overlay`,
//! read from `cursor.land()` because a scrollable parent translates only
//! the cursor (the `CursorMoved` event carries window space).

use iced::keyboard::Key;
use iced::keyboard::key::Named;
use iced::{Point, Vector};

use crate::om::KeyPress;

/// The default drag distance (10 px): the threshold of the key and
/// dial-zone drags, which set none of their own. The action
/// tree's rows use [`DragController::THRESHOLD`](crate::drag::DragController::THRESHOLD).
pub const CONTROL_DRAG_THRESHOLD: f32 = 10.0;

/// A canvas slot's kind (`targetIdentity.kind`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SlotKind {
    Key,
    Dial,
}

/// A canvas stop: the kind and index of one key or dial zone.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct CanvasStop {
    pub kind: SlotKind,
    pub index: usize,
}

/// The current page's slot counts and key grid width, for [`rove`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CanvasShape {
    pub columns: usize,
    pub keys: usize,
    pub dials: usize,
}

/// The stop an arrow moves to. Down from the last key row enters the strip at the same
/// column (clamped to the dial count); Up from the strip returns to the
/// last key row at the zone's column. Keys move linearly through the grid
/// (Right at a row's end continues on the next row). A target with no slot
/// is `None`: focus stays.
#[must_use]
pub fn rove(
    from: CanvasStop,
    horizontal: i32,
    vertical: i32,
    shape: CanvasShape,
) -> Option<CanvasStop> {
    let columns = shape.columns.max(1);
    let (kind, index) = match from.kind {
        SlotKind::Key => {
            if vertical > 0 && from.index + columns >= shape.keys && shape.dials > 0 {
                (
                    SlotKind::Dial,
                    (from.index % columns).min(shape.dials.saturating_sub(1)),
                )
            } else {
                let step =
                    i64::from(horizontal) + i64::from(vertical) * i64::try_from(columns).ok()?;
                let next = i64::try_from(from.index).ok()?.checked_add(step)?;
                (SlotKind::Key, usize::try_from(next).ok()?)
            }
        }
        SlotKind::Dial => {
            if vertical < 0 {
                let column = (columns - 1).min(from.index);
                // `Math.max(0, keyCount - columns + min(columns - 1, index))`.
                let index = (shape.keys + column).saturating_sub(columns);
                (SlotKind::Key, index)
            } else {
                let next = i64::try_from(from.index)
                    .ok()?
                    .checked_add(i64::from(horizontal))?;
                let last = i64::try_from(shape.dials.saturating_sub(1)).ok()?;
                (SlotKind::Dial, usize::try_from(next.clamp(0, last)).ok()?)
            }
        }
    };
    let count = match kind {
        SlotKind::Key => shape.keys,
        SlotKind::Dial => shape.dials,
    };
    (index < count).then_some(CanvasStop { kind, index })
}

/// What a key press means to a focused key or dial zone.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CanvasKey {
    /// Return, Enter or Space, whatever the modifiers: `activated`.
    Activate,
    /// Alt alone with ←/→: the C1 paging fallback (`pageRequested`).
    Page(i32),
    /// A plain arrow: `focusMoveRequested(horizontal, vertical)`.
    Move { horizontal: i32, vertical: i32 },
}

/// Reads one press. Modifier keys alone, Alt/Ctrl/Meta/Shift
/// chords (they belong to the app's shortcuts) and every other key are
/// `None` and left unaccepted.
#[must_use]
pub fn canvas_key(press: KeyPress<'_>) -> Option<CanvasKey> {
    let Key::Named(named) = press.key else {
        return None;
    };
    if matches!(named, Named::Enter | Named::Space) {
        return Some(CanvasKey::Activate);
    }
    let modifiers = press.modifiers;
    let alt_only =
        modifiers.alt() && !modifiers.control() && !modifiers.logo() && !modifiers.shift();
    match named {
        Named::ArrowLeft if alt_only => return Some(CanvasKey::Page(-1)),
        Named::ArrowRight if alt_only => return Some(CanvasKey::Page(1)),
        _ => {}
    }
    // Shift+arrows move the focused control itself;
    // the Control Desk's key listener takes them, not the roving.
    if modifiers.alt() || modifiers.control() || modifiers.logo() || modifiers.shift() {
        return None;
    }
    let (horizontal, vertical) = match named {
        Named::ArrowLeft => (-1, 0),
        Named::ArrowRight => (1, 0),
        Named::ArrowUp => (0, -1),
        Named::ArrowDown => (0, 1),
        _ => return None,
    };
    Some(CanvasKey::Move {
        horizontal,
        vertical,
    })
}

/// One press on a drag source.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Press {
    /// Where the press landed, in the widget's (scrolled) coordinates.
    origin: Point,
    /// The pointer passed the threshold: a tap is no longer possible
    /// (a tap gives up past the drag distance).
    travelled: bool,
    /// The drag started (`DragHandler.active`).
    dragging: bool,
}

/// What a gesture step asks the widget to publish.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum GestureStep {
    Nothing,
    /// Released where it was pressed, without travelling: `onTapped`.
    Tap,
    /// The drag became active: origin and pointer, window-logical.
    Started {
        origin: Point,
        position: Point,
    },
    /// The active drag moved, window-logical.
    Moved(Point),
    /// The active drag ended (release, or a lost window).
    Finished,
}

/// The press/drag gesture of one source widget (`TapHandler` plus
/// `DragHandler` with `target: null`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct DragGesture {
    press: Option<Press>,
}

impl DragGesture {
    pub(crate) fn press(&mut self, at: Point) {
        self.press = Some(Press {
            origin: at,
            travelled: false,
            dragging: false,
        });
    }

    pub(crate) const fn is_pressed(&self) -> bool {
        self.press.is_some()
    }

    pub(crate) fn is_dragging(&self) -> bool {
        self.press.is_some_and(|press| press.dragging)
    }

    /// The pointer moved to `at` (widget coordinates). A press past
    /// `threshold` starts a drag when `can_drag`; the predicate is
    /// [`DragController`](crate::drag::DragController)'s (Euclidean `>=`),
    /// so the app's controller agrees on the moment the drag begins.
    pub(crate) fn moved(
        &mut self,
        at: Point,
        threshold: f32,
        can_drag: bool,
        translation: Vector,
    ) -> GestureStep {
        let Some(press) = &mut self.press else {
            return GestureStep::Nothing;
        };
        if press.dragging {
            return GestureStep::Moved(at + translation);
        }
        if press.origin.distance(at) >= threshold {
            press.travelled = true;
            if can_drag {
                press.dragging = true;
                return GestureStep::Started {
                    origin: press.origin + translation,
                    position: at + translation,
                };
            }
        }
        GestureStep::Nothing
    }

    /// The button went up; `over` is whether the pointer is still on the
    /// source.
    pub(crate) fn release(&mut self, over: bool) -> GestureStep {
        match self.press.take() {
            Some(press) if press.dragging => GestureStep::Finished,
            Some(press) if !press.travelled && over => GestureStep::Tap,
            _ => GestureStep::Nothing,
        }
    }

    /// The window lost focus: the press ends, and a drag reports its end.
    pub(crate) fn cancel(&mut self) -> GestureStep {
        match self.press.take() {
            Some(press) if press.dragging => GestureStep::Finished,
            _ => GestureStep::Nothing,
        }
    }
}

#[cfg(test)]
mod tests;
