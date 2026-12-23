//! The settings companion and its dialogues use this fixed copy.

use myxstream_ipc::dto::inspector_channel::StatusState;

/// The companion's own Close control.
pub const CLOSE_LABEL: &str = "Close";
/// The unavailable state's Retry button.
pub const RETRY_LABEL: &str = "Retry";
/// The loading status.
pub const LOADING_TEXT: &str = "Loading Property Inspector…";
/// The unavailable status.
pub const UNAVAILABLE_TEXT: &str = "Property Inspector host unavailable";
/// The badge prefix of every plugin-originated dialogue.
pub const PLUGIN_BADGE: &str = "From plugin:";

/// The window title (the action name is always present in a session).
#[must_use]
pub fn window_title(action_name: &str) -> String {
    format!("Live configuration · {action_name}")
}

/// The status strip's text.
#[must_use]
pub fn status_text(state: StatusState, messages: u64, blocked: u64) -> String {
    match state {
        StatusState::Loading => LOADING_TEXT.to_owned(),
        StatusState::Connected => {
            format!("Connected · {messages} messages · {blocked} blocked")
        }
        StatusState::Unavailable => UNAVAILABLE_TEXT.to_owned(),
    }
}

/// Whether the status shows Retry (only the unavailable state does).
#[must_use]
pub const fn shows_retry(state: StatusState) -> bool {
    matches!(state, StatusState::Unavailable)
}

/// Whether a key `WebKit` did not consume closes the window.
/// The helper keeps only Escape and native window close.
/// `name` is the GDK keyval name.
#[must_use]
pub fn is_close_key(name: &str) -> bool {
    name == "Escape"
}

/// The title of a plugin script dialogue (`alert`, `confirm`, `prompt`).
#[must_use]
pub fn dialog_title(package_name: &str) -> String {
    format!("{PLUGIN_BADGE} {package_name}")
}

/// The title of a plugin file chooser.
#[must_use]
pub fn file_chooser_title(package_name: &str, multiple: bool) -> String {
    let what = if multiple { "Open files" } else { "Open file" };
    format!("{PLUGIN_BADGE} {package_name} · {what}")
}

/// The title of a plugin colour chooser.
#[must_use]
pub fn colour_chooser_title(package_name: &str) -> String {
    format!("{PLUGIN_BADGE} {package_name} · Choose a colour")
}

#[cfg(test)]
mod tests;
