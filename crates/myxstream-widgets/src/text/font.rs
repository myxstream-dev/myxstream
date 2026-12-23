//! Product font resolution and generic fallbacks.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock, PoisonError};

use iced::Font;
use iced::advanced::graphics::text::font_system;
use iced::font::Weight;
use myxstream_core::skin::Typography;

/// The font a skin's text draws in at `weight`: `typography.family` when
/// the renderer's font database has it, else `typography.fallback_family`
/// (`monospace`). A missing
/// family is a `warn!` once per family (degraded but
/// continuing).
///
/// Every path that draws product text resolves through here (or through
/// [`resolve_family`] for a direct shaper), so a missing family falls back
/// to the same face everywhere. The semantics keep
/// reporting `typography.family`: the requested family.
#[must_use]
pub fn resolve_font(typography: &Typography, weight: Weight) -> Font {
    let family = if family_available(typography) {
        Font::with_name(typography.family)
    } else {
        generic_or_named(typography.fallback_family)
    };
    Font { weight, ..family }
}

/// The family name to hand a text shaper directly (the carousel's
/// cosmic-text faces): `typography.family` when installed, else the
/// fallback, as [`resolve_font`] chooses.
#[must_use]
pub fn resolve_family(typography: &Typography) -> &'static str {
    if family_available(typography) {
        typography.family
    } else {
        typography.fallback_family
    }
}

/// A resolved family as cosmic-text's family selector: the CSS generic
/// names map to cosmic-text's generic families, as iced's
/// [`Font::MONOSPACE`] does.
pub(crate) fn shaper_family(
    family: &'static str,
) -> iced::advanced::graphics::text::cosmic_text::Family<'static> {
    use iced::advanced::graphics::text::cosmic_text::Family;
    match family {
        "monospace" => Family::Monospace,
        "sans-serif" => Family::SansSerif,
        "serif" => Family::Serif,
        name => Family::Name(name),
    }
}

/// `Font::MONOSPACE` and the other CSS generics for a generic fallback
/// name, else the named family.
fn generic_or_named(family: &'static str) -> Font {
    match family {
        "monospace" => Font::MONOSPACE,
        "sans-serif" => Font::DEFAULT,
        "serif" => Font {
            family: iced::font::Family::Serif,
            ..Font::DEFAULT
        },
        name => Font::with_name(name),
    }
}

/// Whether the renderer's font database has `typography.family`, checked
/// once per family for the process. The first miss logs the family and the
/// fallback it draws instead.
fn family_available(typography: &Typography) -> bool {
    // A process-wide memo of a read-only fact (the system font set), filled
    // on first use: no actor owns it, and the lock is held only to read or
    // insert one entry, never across the font-database query.
    static AVAILABLE: OnceLock<Mutex<HashMap<&'static str, bool>>> = OnceLock::new();
    let cache = AVAILABLE.get_or_init(|| Mutex::new(HashMap::new()));
    let family = typography.family;
    if let Some(available) = cache
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(family)
        .copied()
    {
        return available;
    }
    let available = {
        let mut system = font_system()
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        system.raw().db().faces().any(|face| {
            face.families
                .iter()
                .any(|(name, _)| name.as_str() == family)
        })
    };
    let first = cache
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(family, available)
        .is_none();
    if first && !available {
        tracing::warn!(
            target: "myxstream_widgets::text",
            family,
            fallback = typography.fallback_family,
            "system font unavailable; drawing the fallback family"
        );
        #[cfg(test)]
        WARNED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(family);
    }
    available
}

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(super) use fixture_tests::WARNED;
#[cfg(test)]
pub(crate) use fixture_tests::product_font_available;
