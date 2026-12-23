//! `OmScrim`: the dimming layer under a dialogue or a drawer,
//! its colour the skin's [`CoreStyle::scrim`](crate::style::CoreStyle::scrim)
//! for its [`ScrimKind`]: under the product skin `bgDeeper` at 0.55 below a
//! dialogue and black at 0.6 below the Audio Desk drawer.
//!
//! It fills the box it is given and reports a `Rectangle` node with its
//! colour. It only draws: outside clicks
//! are the overlay blocker's (`OmOverlayHost`), never the
//! scrim's.

use iced::{Element, Length};

use super::display::Swatch;
use super::switch::rectangle;
use crate::style::ScrimKind;
use crate::theme::Skin;

/// See the module documentation.
#[derive(Debug)]
pub struct OmScrim<'a> {
    skin: &'a Skin,
    kind: ScrimKind,
    object_name: Option<String>,
}

impl<'a> OmScrim<'a> {
    /// A dialogue scrim; choose the drawer's with [`OmScrim::kind`].
    #[must_use]
    pub fn new(skin: &'a Skin) -> Self {
        Self {
            skin,
            kind: ScrimKind::Dialog,
            object_name: None,
        }
    }

    /// Which scrim: under a dialogue (the default) or the drawer.
    #[must_use]
    pub fn kind(mut self, kind: ScrimKind) -> Self {
        self.kind = kind;
        self
    }

    /// The node's `objectName` (`omDialogScrim`, `audioDrawerScrim`).
    #[must_use]
    pub fn object_name(mut self, name: impl Into<String>) -> Self {
        self.object_name = Some(name.into());
        self
    }
}

impl<'a, Message: 'a> From<OmScrim<'a>> for Element<'a, Message> {
    fn from(scrim: OmScrim<'a>) -> Self {
        let color = scrim.skin.style().scrim(scrim.skin, scrim.kind).color;
        let mut semantics = rectangle(color);
        semantics.object_name = scrim.object_name;
        // `Swatch::new` is the solid-rectangle fast path: one renderer quad,
        // with no generic decoration traversal over this window-sized layer.
        Swatch::new(Length::Fill, Length::Fill, color)
            .semantics(semantics)
            .into()
    }
}
