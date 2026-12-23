//! The helper's look: the skin values sent in `inspector.open` and
//! `inspector.chrome`, and the fallback cache
//! that decides `pageTheme`.

use std::collections::{HashMap, HashSet};

use myxstream_core::skin::Color;
use myxstream_ipc::dto::inspector_channel::{
    InspectorTokens, PageTheme, THEME_TEMPLATE_VERSION, ThemeColor, ThemeOutcome,
};
use myxstream_ipc::types::{Int, Text};
use myxstream_widgets::theme::Skin;

/// The skin's values for the helper, in resolved logical pixels: the
/// window and bar surfaces, accent, text roles, borders, focus and
/// destructive colours, the resolved product family (else the skin's
/// fallback family), the floating-window body size, the
/// caption size, the corner radius and the control gap. `None` only when
/// neither family is a valid `Text(128)`: the helper then keeps the GTK
/// theme and the page its own styling.
#[must_use]
pub fn tokens(skin: &Skin) -> Option<InspectorTokens> {
    let design = &skin.tokens().design;
    let chrome = &skin.tokens().chrome;
    let typography = skin.typography();
    let metrics = skin.metrics();
    Some(InspectorTokens {
        template_version: Int::new(i64::from(THEME_TEMPLATE_VERSION))?,
        background: colour(design.background)?,
        surface: colour(design.background_deep)?,
        accent: colour(design.accent)?,
        on_accent: colour(chrome.on_accent)?,
        text: colour(design.text_body)?,
        text_secondary: colour(design.text_secondary)?,
        border: colour(chrome.chrome_border)?,
        focus: colour(chrome.focus_ring)?,
        destructive: colour(chrome.destructive)?,
        font_family: Text::new(skin.family())
            .or_else(|_| Text::new(typography.fallback_family))
            .ok()?,
        body_px: Int::new(i64::from(typography.body_floating.clamp(1, 128)))?,
        caption_px: Int::new(i64::from(typography.caption.clamp(1, 128)))?,
        radius_px: Int::new(i64::from(metrics.corner_radius.min(128)))?,
        spacing_px: Int::new(i64::from(metrics.control_gap.min(128)))?,
    })
}
fn colour(value: Color) -> Option<ThemeColor> {
    Some(ThemeColor {
        red: Int::new(i64::from(value.red))?,
        green: Int::new(i64::from(value.green))?,
        blue: Int::new(i64::from(value.blue))?,
    })
}

/// Which plugin version a page belongs to: its package and installation
/// (an installation is one installed version).
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct PageKey {
    pub package: String,
    pub installation: String,
}

/// The readability fallback cache, keyed by installation and skin.
///
/// In memory only, for the GUI process's lifetime:
/// the next GUI session tries the themed page again.
#[derive(Debug, Default)]
pub struct FallbackCache {
    unreadable_pages: HashMap<InspectorTokens, HashSet<PageKey>>,
}

impl FallbackCache {
    /// `pageTheme` for `page` under `tokens`; without tokens, the plugin's
    /// own styling.
    #[must_use]
    pub fn page_theme(&self, page: &PageKey, tokens: Option<&InspectorTokens>) -> PageTheme {
        let Some(tokens) = tokens else {
            return PageTheme::Fallback;
        };
        if self
            .unreadable_pages
            .get(tokens)
            .is_some_and(|pages| pages.contains(page))
        {
            PageTheme::Fallback
        } else {
            PageTheme::Themed
        }
    }

    /// Records the helper's outcome for `page` under `tokens`.
    pub fn record(&mut self, page: &PageKey, tokens: &InspectorTokens, outcome: ThemeOutcome) {
        if outcome == ThemeOutcome::Unreadable {
            if let Some(pages) = self.unreadable_pages.get_mut(tokens) {
                if !pages.contains(page) {
                    // clone: the cache owns the new installation key.
                    pages.insert(page.clone());
                }
            } else {
                self.unreadable_pages
                    // clone: the cache owns the new skin and its first installation key.
                    .insert(tokens.clone(), HashSet::from([page.clone()]));
            }
        }
    }
}
