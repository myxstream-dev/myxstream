//! The Om primitives: one widget per `om/` component that carries paint,
//! state or interaction.
//!
//! The `Om*` names are the desktop design vocabulary the primitives follow
//! (Tier A). They are product components, not platform code:
//! nothing in them assumes a desktop beyond what the skin supplies.
//! Every constructor takes the [`Skin`](crate::theme::Skin); a
//! primitive asks its style function ([`crate::style`]) for shape and
//! decoration.
//!
//! Conventions every widget here follows:
//!
//! - It reads colours from the skin only (through [`Roles`](crate::theme::Roles))
//!   and reports [`Semantics`](crate::semantics::Semantics) whose type is the
//!   component name, with the properties the captured dumps carry for it.
//! - Focus is application state: a control is told `focused` (the app's
//!   `focused == self.id`) and reports its
//!   [`FocusId`](crate::focus::FocusId) and whether it is a Tab stop
//!   (`actions.focus`; disabled controls keep `enabled: true` at opacity
//!   0.45). A focused control answers its own keys
//!   and captures them, so they never reach the app's global key listener.
//! - Keyboard-style focus indications (2 px rings, accent borders, the
//!   switch's accent track edge, the slider knob border, tabs, switch rows
//!   and the select's focus fill) are drawn iff `focused && ring_visible`;
//!   `ring_visible` comes from the app's `FocusModel` ring policy
//!   (keyboard-only, [`RingPolicy`](crate::focus::RingPolicy)). Text entry
//!   (`OmTextInput`, `OmNumberField`, `XTextAreaField`) shows its focus fill
//!   and accent edge whenever it is focused, pointer or keyboard, like
//!   `:focus` on a browser input; only its ring is gated.
//! - Alt+mnemonics are routed by the app, never consumed here: a control with a mnemonic underlines its letter and reports it as
//!   `Semantics::access_key`. The app's shortcut table walks the semantic
//!   tree of the top overlay scope for a node with that `access_key` and
//!   `actions.press`; the activation anchor is that node's `focus`
//!   [`FocusId`](crate::focus::FocusId), or the nearest ancestor's (a tab
//!   node sits under its `OmTabs`, and reports its label as `name`). The app
//!   then sends the activation message it gave that control (`on_press`,
//!   `on_activate(value)`). [`KeyPress::is_alt_letter`] matches the key.
//! - Overlay state (open menus, dialogues, the stack) is application state too:
//!   openers publish their anchor bounds in window coordinates, and
//!   [`overlay::OmOverlayHost`] renders the app-owned stack.
//! - A wrapper widget that can hold a menu-opening `Control` must forward
//!   `overlay()` to its content: the control records its window
//!   translation there, which anchors the menu it opens.
//! - Colour and position changes animate only through
//!   [`anim::Tween`](crate::anim::Tween) with the app's
//!   [`Motion`](crate::theme::Motion), so reduced motion reaches every one of
//!   them.
//! - Only the required members are implemented;
//!   `OmMenu` has no direct command mode.

pub mod button;
pub mod chip;
pub(crate) mod control;
pub mod dialog;
pub mod display;
pub mod field;
pub mod image;
pub mod menu;
pub mod number_field;
pub mod overlay;
pub mod panel;
pub mod popup;
pub mod scrim;
pub mod scroll;
pub mod select;
mod selectable_text;
pub mod slider;
pub mod switch;
pub mod tabs;
pub mod text_input;
pub mod toast;
pub mod toggle;
pub mod tooltip;
pub mod window_frame;

// The style sub-traits of the Om families and their skins (`crate::style`
// re-exports the traits and their value types).
mod omarchy_controls;
mod omarchy_core;
mod omarchy_fields;
mod omarchy_overlays;
pub(crate) mod style_controls;
pub(crate) mod style_core;
pub(crate) mod style_fields;
pub(crate) mod style_overlays;
#[cfg(any(test, feature = "test-support"))]
mod test_skin_controls;
#[cfg(any(test, feature = "test-support"))]
mod test_skin_core;
#[cfg(any(test, feature = "test-support"))]
mod test_skin_fields;
#[cfg(any(test, feature = "test-support"))]
mod test_skin_overlays;

pub use button::{ButtonVariant, OmButton, button_fade};
pub use chip::{OmChip, chip_edge_width, chip_fixed_size};
pub use control::KeyPress;
pub use dialog::{
    BoundsScope, DIALOG_ACTION_GAP, DialogDismiss, OmDialog, focus_scope, initial_focus,
};
pub use display::{
    BadgeStatus, OmBadge, OmDivider, OmEmptyState, OmKeyValueList, OmKeycap, OmProgressMarker,
    ProgressMarker,
};
pub use field::input_id;
pub use image::{OmImage, OmTiledImage};
pub use menu::{
    IconStatus, MenuAction, MenuEvent, MenuPreview, MenuRow, MenuRowCells, MenuState, OmMenu,
    divider_extent as menu_divider_extent, menu_divider, menu_row_cells,
};
pub use number_field::{NumberRules, OmNumberField};
pub use overlay::{OmOverlayHost, OverlayEntry};
pub use panel::{OmPanel, OmPanelCard};
pub use popup::{OmPopupSurface, Placement, PopupDismiss};
pub use scrim::OmScrim;
pub use scroll::{OmScrollView, ScrollActivity, ScrollBarFade};
pub use select::{OmSelect, SelectOption};
pub use selectable_text::OmSelectableText;
pub use slider::OmSlider;
pub use switch::{OmSwitch, OmSwitchRow};
pub use tabs::{OmTabs, TabItem, TabsVariant, tab_strip_chrome_width};
pub use text_input::{OmTextInput, XTextAreaField};
pub use toast::{OmToast, ToastStatus};
pub use toggle::{OmCheckbox, OmRadio};
pub use tooltip::{TOOLTIP_DELAY, om_tooltip};
pub use window_frame::{OmSolidSurface, OmSurface, OmWindowFrame, OmWindowSurface};

#[cfg(test)]
mod decoration_tests;
#[cfg(test)]
mod primitives_tests;
#[cfg(test)]
mod regressions;
#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod vectors;
