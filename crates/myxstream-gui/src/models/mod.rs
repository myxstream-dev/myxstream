//! Root-owned cross-screen models: screens read
//! them through `ViewCtx` and change them through `RootCtx`. Focus, drag and
//! overlay state live here, never in widget-internal state.

pub mod deck_display_name;
pub mod drag_host;
pub mod focus;
pub mod overlay;
pub mod shortcuts;
pub mod toasts;
