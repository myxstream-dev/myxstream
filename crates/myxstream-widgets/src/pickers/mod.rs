//! The key editor's pickers: the hotkey recorder, the colour
//! picker and the key icon library.
//!
//! Each picker keeps its session state in an application-owned value
//! (`*State`) and reports what the user did as a typed event the screen
//! maps into its own message: focus, the
//! overlay stack and every daemon request stay with the app.

pub mod colour;
pub mod hotkey;
pub mod icon_library;
pub mod sound_library;

// The family's style sub-trait and its skins (`crate::style` re-exports the
// trait).
pub(crate) mod omarchy_style;
pub(crate) mod style;
#[cfg(any(test, feature = "test-support"))]
pub(crate) mod test_skin_style;

pub use colour::{ColourEvent, ColourField, ColourPickerState, XColourPicker};
pub use hotkey::{HotkeyEvent, Modifier, RecorderKeys, XHotkeyField};
pub use icon_library::{
    IconLibraryEvent, IconLibraryState, IconPack, IconRow, LibraryEffect, LibrarySize, PackSource,
    XKeyIconLibrary,
};
pub use sound_library::{
    SoundChoice, SoundEffect, SoundEvent, SoundLibraryState, SoundOption, XSoundLibrary,
};

/// Resolves the label ink of a colour swatch through the active skin.
#[must_use]
pub fn swatch_ink(
    skin: &crate::theme::Skin,
    fill: iced::Color,
    selected: bool,
    focused: bool,
) -> iced::Color {
    use crate::style::{ChipKind, ChipState};

    skin.style()
        .chip(
            skin,
            ChipKind::Swatch(fill),
            ChipState {
                selected,
                focused,
                ..ChipState::default()
            },
        )
        .ink
}

/// The tile an arrow key lands on in a one-stop tile grid:
/// `delta`
/// tiles from the selected position `at`, clamped to the `len` shown tiles.
/// With no selected position, the first tile counts as the start. `None` for
/// an empty grid.
pub(crate) fn grid_step(at: Option<usize>, delta: isize, len: usize) -> Option<usize> {
    let last = len.checked_sub(1)?;
    let target = isize::try_from(at.unwrap_or(0))
        .unwrap_or(isize::MAX)
        .saturating_add(delta);
    Some(usize::try_from(target.max(0)).unwrap_or(0).min(last))
}

/// An opaque iced colour from a validated `#RRGGBB` (user data, not a skin
/// literal).
pub(crate) fn hex_colour(hex: &str) -> Option<iced::Color> {
    if !crate::fields::is_hex_colour(hex) {
        return None;
    }
    let channel = |range: std::ops::Range<usize>| {
        hex.get(range)
            .and_then(|digits| u8::from_str_radix(digits, 16).ok())
            .map(|value| f32::from(value) / 255.0)
    };
    Some(iced::Color::from([
        channel(1..3)?,
        channel(3..5)?,
        channel(5..7)?,
        1.0,
    ]))
}

#[cfg(test)]
mod tests;
