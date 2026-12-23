//! Display-only Stream Deck names.

use myxstream_ipc::dto::deck::device::DeviceState;

/// Names a deck by its name alone, never a serial tail: the stored name,
/// else the model, which is deckd's effective `name`. deckd gives a second
/// deck of one model a distinct stored name, so the two
/// are told apart and every client shows the same name.
#[must_use]
pub fn deck_display_name(device: &DeviceState) -> String {
    let parts = device.parts();
    parts
        .settings
        .parts()
        .name
        .as_ref()
        .map_or(parts.model.as_str(), myxstream_ipc::types::Text::as_str)
        .to_owned()
}

/// Describes a selector row without repeating a unique virtual deck's
/// machine identity. Duplicate virtual names receive only enough identity
/// to disambiguate them; physical decks retain their full serial. Settings
/// Deck Devices alone asks for the waiting-for-set-up suffix.
#[must_use]
pub fn device_selector_description(
    device: &DeviceState,
    devices: &[DeviceState],
    show_not_set_up: bool,
) -> String {
    let parts = device.parts();
    let state = if parts.connected {
        "Connected"
    } else {
        "Disconnected"
    };
    let setup = if show_not_set_up && parts.supported && !parts.prepared {
        " · Not set up"
    } else {
        ""
    };
    if !parts.is_virtual {
        return format!("{} · {state}{setup}", parts.serial);
    }
    let name = deck_display_name(device);
    let duplicate = devices
        .iter()
        .filter(|candidate| deck_display_name(candidate) == name)
        .count()
        > 1;
    if duplicate {
        format!(
            "{} · {state}{setup}",
            short_virtual_id(parts.serial.as_str())
        )
    } else {
        format!("{state}{setup}")
    }
}

/// Shorten a prefixed `virtual_` identifier or a virtual deck UUID.
#[must_use]
pub fn short_virtual_id(serial: &str) -> String {
    // Four identity characters are kept at each end.
    const SHOWN: usize = 4;
    let (prefix, id) = serial
        .strip_prefix("virtual_")
        .map_or(("", serial), |id| ("virtual_", id));
    let characters: Vec<char> = id.chars().collect();
    if characters.len() <= 2 * SHOWN + 1 {
        return serial.to_owned();
    }
    let head: String = characters.iter().take(SHOWN).collect();
    let tail: String = characters.iter().skip(characters.len() - SHOWN).collect();
    format!("{prefix}{head}…{tail}")
}
