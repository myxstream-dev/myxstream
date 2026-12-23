//! Scroll measurement and reveal of focused semantic controls.

use super::{
    AbsoluteOffset, Any, FocusId, Focusable, Id, Message, Operation, Outcome, Rectangle, RefCell,
    Role, Scrollable, SemanticBounds, SemanticNode, SemanticsOp, Task, TextInput,
};

#[derive(Clone, Debug)]
pub(super) struct ScrollMeasure {
    pub(super) id: Id,
    pub(super) translation: iced::Vector,
    pub(super) can_scroll: bool,
}

/// Collects current semantic bounds and scroll offsets in one widget pass,
/// then chains an absolute scroll for the focused node's nearest scroll view.
struct MeasureFocusReveal {
    target: FocusId,
    semantics: RefCell<Option<SemanticsOp>>,
    scrolls: RefCell<Vec<ScrollMeasure>>,
}

impl MeasureFocusReveal {
    fn new(target: FocusId) -> Self {
        Self {
            target,
            semantics: RefCell::new(Some(SemanticsOp::new())),
            scrolls: RefCell::new(Vec::new()),
        }
    }

    fn with_semantics(&mut self, apply: impl FnOnce(&mut SemanticsOp)) {
        if let Some(semantics) = self.semantics.get_mut().as_mut() {
            apply(semantics);
        }
    }
}

struct RevealBridge<'a> {
    semantics: &'a mut dyn Operation<()>,
    scrolls: &'a mut Vec<ScrollMeasure>,
}

impl Operation<Message> for RevealBridge<'_> {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<Message>)) {
        let scrolls = &mut *self.scrolls;
        self.semantics.traverse(&mut |semantics| {
            operate(&mut RevealBridge { semantics, scrolls });
        });
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        self.semantics.container(id, bounds);
    }

    fn scrollable(
        &mut self,
        id: Option<&Id>,
        bounds: Rectangle,
        content_bounds: Rectangle,
        translation: iced::Vector,
        state: &mut dyn Scrollable,
    ) {
        if let Some(id) = id {
            self.scrolls.push(ScrollMeasure {
                // clone: the completed measurement must retain the widget id.
                id: id.clone(),
                translation,
                can_scroll: content_bounds.width > bounds.width
                    || content_bounds.height > bounds.height,
            });
        }
        self.semantics
            .scrollable(id, bounds, content_bounds, translation, state);
    }

    fn focusable(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn Focusable) {
        self.semantics.focusable(id, bounds, state);
    }

    fn text_input(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn TextInput) {
        self.semantics.text_input(id, bounds, state);
    }

    fn text(&mut self, id: Option<&Id>, bounds: Rectangle, text: &str) {
        self.semantics.text(id, bounds, text);
    }

    fn custom(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn Any) {
        self.semantics.custom(id, bounds, state);
    }
}

impl Operation<Message> for MeasureFocusReveal {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<Message>)) {
        let semantics = self.semantics.get_mut();
        let scrolls = self.scrolls.get_mut();
        if let Some(semantics) = semantics.as_mut() {
            semantics.traverse(&mut |semantics| {
                operate(&mut RevealBridge { semantics, scrolls });
            });
        }
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        self.with_semantics(|semantics| semantics.container(id, bounds));
    }

    fn scrollable(
        &mut self,
        id: Option<&Id>,
        bounds: Rectangle,
        content_bounds: Rectangle,
        translation: iced::Vector,
        state: &mut dyn Scrollable,
    ) {
        if let Some(id) = id {
            self.scrolls.get_mut().push(ScrollMeasure {
                // clone: the completed measurement must retain the widget id.
                id: id.clone(),
                translation,
                can_scroll: content_bounds.width > bounds.width
                    || content_bounds.height > bounds.height,
            });
        }
        self.with_semantics(|semantics| {
            semantics.scrollable(id, bounds, content_bounds, translation, state);
        });
    }

    fn focusable(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn Focusable) {
        self.with_semantics(|semantics| semantics.focusable(id, bounds, state));
    }

    fn text_input(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn TextInput) {
        self.with_semantics(|semantics| semantics.text_input(id, bounds, state));
    }

    fn text(&mut self, id: Option<&Id>, bounds: Rectangle, text: &str) {
        self.with_semantics(|semantics| semantics.text(id, bounds, text));
    }

    fn custom(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn Any) {
        self.with_semantics(|semantics| semantics.custom(id, bounds, state));
    }

    fn finish(&self) -> Outcome<Message> {
        let Some(semantics) = self.semantics.borrow_mut().take() else {
            return Outcome::None;
        };
        let tree = semantics.finish();
        let scrolls = self.scrolls.borrow();
        let Some(reveal) = focus_reveal_bounds(&tree.roots, &self.target, None, None, &scrolls)
        else {
            return Outcome::None;
        };
        let id = Id::from(reveal.scroll_id);
        let Some(measure) = scrolls.iter().rev().find(|measure| measure.id == id) else {
            return Outcome::None;
        };
        let x = reveal_axis(
            reveal.target.x,
            reveal.target.w,
            reveal.viewport.x,
            reveal.viewport.w,
            measure.translation.x,
        );
        let y = reveal_axis(
            reveal.target.y,
            reveal.target.h,
            reveal.viewport.y,
            reveal.viewport.h,
            measure.translation.y,
        );
        if x.is_none() && y.is_none() {
            Outcome::None
        } else {
            Outcome::Chain(Box::new(ApplyFocusReveal {
                id,
                offset: AbsoluteOffset { x, y },
            }))
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct FocusRevealBounds {
    pub(super) scroll_id: String,
    viewport: SemanticBounds,
    pub(super) target: SemanticBounds,
}

pub(super) fn focus_reveal_bounds(
    nodes: &[SemanticNode],
    target: &FocusId,
    scroll: Option<&(String, SemanticBounds)>,
    card: Option<SemanticBounds>,
    scrolls: &[ScrollMeasure],
) -> Option<FocusRevealBounds> {
    for node in nodes {
        let entered_scroll =
            node.semantics.role == Role::ScrollView && node.semantics.object_name.is_some();
        let next_scroll = if entered_scroll {
            node.semantics
                .object_name
                .as_ref()
                .filter(|id| {
                    let widget_id = Id::from((*id).clone()); // clone: iced owns the comparison id.
                    scrolls
                        .iter()
                        .any(|measure| measure.id == widget_id && measure.can_scroll)
                })
                // clone: the reveal result owns the semantic scroll id.
                .map(|id| (id.clone(), node.bounds))
                .or_else(|| scroll.cloned())
        } else {
            scroll.cloned()
        };
        let is_card = matches!(
            node.semantics.object_name.as_deref(),
            Some(
                crate::screens::settings::devices::ids::BACKUP_CARD
                    | crate::screens::settings::devices::ids::RESTORE_CARD
            )
        );
        let is_named_control =
            card.is_none() && node.semantics.object_name.as_deref() == Some(target.0.as_str());
        let next_card = if entered_scroll {
            None
        } else if is_card || is_named_control {
            Some(node.bounds)
        } else {
            card
        };
        if node.semantics.focus.as_ref() == Some(target)
            && let Some((scroll_id, viewport)) = next_scroll
        {
            let target = list_focus_reveal_target(node, viewport);
            return Some(FocusRevealBounds {
                scroll_id,
                viewport,
                target: next_card.unwrap_or(target),
            });
        }
        if let Some(found) = focus_reveal_bounds(
            &node.children,
            target,
            next_scroll.as_ref(),
            next_card,
            scrolls,
        ) {
            return Some(found);
        }
    }
    None
}

fn list_focus_reveal_target(node: &SemanticNode, viewport: SemanticBounds) -> SemanticBounds {
    if node.semantics.role != Role::List || node.bounds.h <= viewport.h {
        return node.bounds;
    }
    selected_list_item(&node.children).unwrap_or(SemanticBounds {
        h: 0.0,
        ..node.bounds
    })
}

fn selected_list_item(nodes: &[SemanticNode]) -> Option<SemanticBounds> {
    for node in nodes {
        if node.semantics.role == Role::ListItem && node.semantics.accessible.selected == Some(true)
        {
            return Some(node.bounds);
        }
        if let Some(selected) = selected_list_item(&node.children) {
            return Some(selected);
        }
    }
    None
}

fn reveal_axis(
    target_start: f64,
    target_length: f64,
    viewport_start: f64,
    viewport_length: f64,
    translation: f32,
) -> Option<f32> {
    const MARGIN: f64 = 8.0;
    let correction = if target_start < viewport_start + MARGIN {
        target_start - viewport_start - MARGIN
    } else if target_start + target_length > viewport_start + viewport_length - MARGIN {
        target_start + target_length - viewport_start - viewport_length + MARGIN
    } else {
        return None;
    };
    #[expect(
        clippy::cast_possible_truncation,
        reason = "semantic f64 coordinates originated as iced f32 layout coordinates"
    )]
    Some((translation + correction as f32).max(0.0))
}

#[derive(Debug)]
struct ApplyFocusReveal {
    id: Id,
    offset: AbsoluteOffset<Option<f32>>,
}

impl Operation<Message> for ApplyFocusReveal {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<Message>)) {
        operate(self);
    }

    fn scrollable(
        &mut self,
        id: Option<&Id>,
        _bounds: Rectangle,
        _content_bounds: Rectangle,
        _translation: iced::Vector,
        state: &mut dyn Scrollable,
    ) {
        if id == Some(&self.id) {
            state.scroll_to(self.offset);
        }
    }
}

pub(super) fn focus_reveal_task(target: FocusId) -> Task<Message> {
    iced::advanced::widget::operate(MeasureFocusReveal::new(target))
}
