//! The live semantic tree as a `Task`.
//!
//! `myxstream_widgets::semantics::SemanticsOp` rebuilds the tree as an
//! `Operation<()>`; iced runs an operation as a task only when it finishes
//! with an output. [`CollectSemantics`] adapts it: every callback is passed
//! through unchanged (through [`Bridge`] for the nested traversals), and
//! `finish` hands out the tree. The focus model's Tab chain and opener
//! restore and the `instrument` dump all read the tree this way.

use std::any::Any;
use std::cell::RefCell;

use iced::Task;
use iced::advanced::widget::operation::{Focusable, Outcome, Scrollable, TextInput};
use iced::advanced::widget::{Id, Operation};
use iced::{Rectangle, Vector};
use myxstream_widgets::semantics::{SemanticTree, SemanticsOp};

/// Collects the semantic tree of the running interface.
#[derive(Debug, Default)]
pub struct CollectSemantics {
    /// Taken by `finish`, which iced calls once after the traversal.
    inner: RefCell<Option<SemanticsOp>>,
}

impl CollectSemantics {
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: RefCell::new(Some(SemanticsOp::new())),
        }
    }

    /// A task yielding the current tree.
    pub fn task() -> Task<SemanticTree> {
        iced::advanced::widget::operate(Self::new())
    }

    fn with(&mut self, apply: impl FnOnce(&mut SemanticsOp)) {
        if let Some(inner) = self.inner.get_mut().as_mut() {
            apply(inner);
        }
    }
}

/// Presents a `&mut dyn Operation<()>` as an `Operation<SemanticTree>`.
struct Bridge<'a>(&'a mut dyn Operation<()>);

impl Operation<SemanticTree> for Bridge<'_> {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<SemanticTree>)) {
        self.0.traverse(&mut |inner| operate(&mut Bridge(inner)));
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        self.0.container(id, bounds);
    }

    fn scrollable(
        &mut self,
        id: Option<&Id>,
        bounds: Rectangle,
        content_bounds: Rectangle,
        translation: Vector,
        state: &mut dyn Scrollable,
    ) {
        self.0
            .scrollable(id, bounds, content_bounds, translation, state);
    }

    fn focusable(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn Focusable) {
        self.0.focusable(id, bounds, state);
    }

    fn text_input(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn TextInput) {
        self.0.text_input(id, bounds, state);
    }

    fn text(&mut self, id: Option<&Id>, bounds: Rectangle, text: &str) {
        self.0.text(id, bounds, text);
    }

    fn custom(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn Any) {
        self.0.custom(id, bounds, state);
    }
}

impl Operation<SemanticTree> for CollectSemantics {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<SemanticTree>)) {
        self.with(|inner| inner.traverse(&mut |op| operate(&mut Bridge(op))));
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        self.with(|inner| inner.container(id, bounds));
    }

    fn scrollable(
        &mut self,
        id: Option<&Id>,
        bounds: Rectangle,
        content_bounds: Rectangle,
        translation: Vector,
        state: &mut dyn Scrollable,
    ) {
        self.with(|inner| inner.scrollable(id, bounds, content_bounds, translation, state));
    }

    fn focusable(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn Focusable) {
        self.with(|inner| inner.focusable(id, bounds, state));
    }

    fn text_input(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn TextInput) {
        self.with(|inner| inner.text_input(id, bounds, state));
    }

    fn text(&mut self, id: Option<&Id>, bounds: Rectangle, text: &str) {
        self.with(|inner| inner.text(id, bounds, text));
    }

    fn custom(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn Any) {
        self.with(|inner| inner.custom(id, bounds, state));
    }

    fn finish(&self) -> Outcome<SemanticTree> {
        self.inner
            .borrow_mut()
            .take()
            .map_or(Outcome::None, |inner| {
                let tree = inner.finish();
                if cfg!(any(debug_assertions, feature = "test-support")) {
                    tree.debug_assert_unique_focus_ids();
                }
                Outcome::Some(tree)
            })
    }
}

/// Whether iced's own focus is on a text entry (`text_input` or
/// `text_editor`, the widgets iced makes focusable), read from the
/// widget tree at key time, so a field
/// focused by a click or left by an Escape the field consumed is seen as it
/// is. Always finishes with an answer.
#[derive(Debug, Default)]
pub struct TextEntryFocus {
    focused: bool,
}

impl TextEntryFocus {
    /// A task yielding whether a text entry holds iced's focus.
    pub fn task() -> Task<bool> {
        iced::advanced::widget::operate(Self::default())
    }

    /// The answer so far (the harness runs the operation itself).
    #[must_use]
    pub const fn focused(&self) -> bool {
        self.focused
    }
}

impl Operation<bool> for TextEntryFocus {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<bool>)) {
        operate(self);
    }

    fn focusable(&mut self, _id: Option<&Id>, _bounds: Rectangle, state: &mut dyn Focusable) {
        self.focused |= state.is_focused();
    }

    fn finish(&self) -> Outcome<bool> {
        Outcome::Some(self.focused)
    }
}
