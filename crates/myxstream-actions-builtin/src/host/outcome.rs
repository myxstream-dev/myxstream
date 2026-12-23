//! What a handler reports, and the slot texts that the built-in provider
//! writes.

use super::services::IntegrationState;

/// A successful plain audio gesture.
pub(crate) const READY: &str = "Ready";
/// An empty container is waiting for authored actions.
pub(crate) const ADD_ACTIONS: &str = "Add actions";
/// A failure the host did not word.
pub(crate) const ACTION_FAILED: &str = "Action failed";
/// A momentary Mute whose restore failed.
pub(crate) const RESTORE_FAILED: &str = "Could not restore mute";
/// A control placed without its required input.
pub(crate) const CONFIGURE_ACTION: &str = "Configure action";
/// An audio action whose target settings are invalid.
pub(crate) const CONFIGURE_TARGET: &str = "Configure target";
/// A Volume or Mute action placed without a target.
pub(crate) const CHOOSE_CHANNEL: &str = "Choose a channel";
/// A handler action whose settings are invalid.
pub(crate) const INVALID_SETTINGS: &str = "Invalid action settings";
/// A container whose children are invalid.
pub(crate) const INVALID_SEQUENCE: &str = "Invalid sequence";
/// A fail-closed container has a retired built-in action.
pub(crate) const MISSING_ACTION: &str = "Missing action";
/// The selected member of a dial composition is a retired built-in action.
pub(crate) const MISSING: &str = "Missing";
/// A Change page control with invalid stored settings.
pub(crate) const INVALID_NAVIGATION: &str = "Invalid navigation";
/// An action the built-in provider cannot run.
pub(crate) const UNSUPPORTED: &str = "Unsupported action";
/// The audio peer is not connected.
pub(crate) const AUDIO_DISCONNECTED: &str = "Audio daemon disconnected";
/// A Multi Action pressed while running with `secondPress: ignore`.
pub(crate) const ALREADY_RUNNING: &str = "Already running";
/// A Multi Action stopped by a second press with `secondPress: cancel`.
pub(crate) const CANCELLED: &str = "Cancelled";
/// A quiet run (Random Action, Key Logic) whose one action failed.
pub(crate) const FAILED: &str = "Failed";
/// A momentary Mute holding its target.
pub(crate) const MUTED_HELD: &str = "Muted (held)";
/// A reading that cannot be taken (System information).
pub(crate) const UNAVAILABLE: &str = "Unavailable";
/// CPU use before its second sample.
pub(crate) const SAMPLING: &str = "Sampling…";
/// Close found nothing to close.
pub(crate) const NOT_RUNNING: &str = "Not running";
/// Toggle Virtual Deck could not inspect or change the chosen surface.
pub(crate) const VIRTUAL_DECK_UNAVAILABLE: &str = "Virtual deck unavailable";
/// Hotkeys without the Wayland input tool.
pub(crate) const WAYLAND_INPUT_UNAVAILABLE: &str = "Wayland input unavailable";
/// Text without its Wayland tools.
pub(crate) const WAYLAND_TEXT_UNAVAILABLE: &str = "Wayland text entry unavailable";
/// Open Application for an application that is not installed.
pub(crate) const APPLICATION_UNAVAILABLE: &str = "Application unavailable";
/// Open for a path that cannot be opened.
pub(crate) const NO_FILE: &str = "No file";
/// Run Command for a missing executable.
pub(crate) const NO_PROGRAM: &str = "No program";
/// Run Command for a path that is not executable.
pub(crate) const NOT_A_PROGRAM: &str = "Not a program";
/// Run Command for an unusable working directory.
pub(crate) const NO_START_FOLDER: &str = "No start folder";
/// A sound whose chosen Input Channel is gone.
pub(crate) const SOUND_CHANNEL_UNAVAILABLE: &str = "Input channel unavailable";
/// A sound with no soundboard Input Channel to play into.
pub(crate) const NO_SOUND_CHANNEL: &str = "Set up an SFX input in Audio Desk";

/// The short band text of a failure report. The full report remains the
/// status for notices and container run records.
pub(super) fn failure_band(report: &str) -> String {
    for (prefix, band) in STEP_FAILURES {
        if let Some(step) = report.strip_prefix(prefix)
            && step.parse::<usize>().is_ok()
        {
            return format!("{band} {step}");
        }
    }
    failure_texts(report).1.to_owned()
}

const STEP_FAILURES: [(&str, &str); 3] = [
    ("Stopped at ", "Stopped"),
    ("Timed out at ", "Timeout"),
    ("Condition not met at ", "Unmet"),
];

const EXACT_FAILURES: &[(&str, &str)] = &[
    ("The web request failed", "No reply"),
    ("The web address could not be opened", "Open failed"),
    ("Sound file not found", "No sound"),
    ("Built-in sound asset is unavailable", "No sound"),
    ("Sound file cannot be read", "Bad sound"),
    ("Sound file is not a regular file", "Bad sound"),
    ("Sound file path must be absolute", "Bad sound"),
    ("Unsupported sound file type", "Bad sound"),
    ("Sound file is larger than 1 GiB", "Too large"),
    (
        "URL must be an HTTP(S) address without credentials",
        "Bad URL",
    ),
    ("URL is invalid", "Bad URL"),
    ("The local file is unavailable or executable", NO_FILE),
    (NO_FILE, NO_FILE),
    ("Application is no longer installed", "No app"),
    (APPLICATION_UNAVAILABLE, "No app"),
    (NOT_RUNNING, NOT_RUNNING),
    ("Cannot find its window", "No window"),
    ("Desktop session unavailable", "No desktop"),
    (WAYLAND_INPUT_UNAVAILABLE, "No input"),
    (WAYLAND_TEXT_UNAVAILABLE, "No input"),
    ("desktop binding query failed", "No input"),
    (SOUND_CHANNEL_UNAVAILABLE, "No input"),
    (NO_SOUND_CHANNEL, "No input"),
    ("Hotkey unavailable", "No input"),
    (AUDIO_DISCONNECTED, "No audio"),
    ("The desktop uses that key", "Key in use"),
    ("The desktop refused that hotkey", "Refused"),
    ("Text entry was refused", "Refused"),
    ("The clipboard could not be set", "No paste"),
    (NO_PROGRAM, NO_PROGRAM),
    (NOT_A_PROGRAM, "Bad program"),
    (NO_START_FOLDER, "No folder"),
    (UNSUPPORTED, "Unsupported"),
    (CONFIGURE_ACTION, "Set up"),
    (INVALID_SETTINGS, "Invalid"),
    ("The command is unavailable or unsafe", "Bad command"),
    ("The agents panel could not be opened", "No panel"),
    ("Desktop tool returned too much output", "Too large"),
    ("Desktop command is empty", "No command"),
    ("Built-in sound cache is unavailable", "No cache"),
    ("Sound request admission failed", "Refused"),
    ("Soundboard is closed", "Closed"),
    ("Playback could not start", "No playback"),
    (ACTION_FAILED, FAILED),
    (FAILED, FAILED),
];

const PREFIX_FAILURES: &[(&str, &str)] = &[
    ("Required desktop tool is unavailable", "No tool"),
    ("Desktop tool refused input", "Refused"),
    ("Desktop tool timed out", "Timed out"),
    ("Desktop tool failed", FAILED),
    ("Unknown built-in sound", "No sound"),
];

/// The complete fixed sentence (when log-safe) and the short band text.
pub(super) fn failure_texts(report: &str) -> (&str, &str) {
    if let Some(band) = IntegrationState::failure_band(report) {
        return (report, band);
    }
    if let Some((_, band)) = EXACT_FAILURES.iter().find(|(text, _)| *text == report) {
        return (report, band);
    }
    if let Some(&(text, band)) = PREFIX_FAILURES.iter().find(|(text, _)| {
        report
            .strip_prefix(text)
            .is_some_and(|suffix| suffix.starts_with(": "))
    }) {
        return (text, band);
    }
    if is_http_error_report(report) {
        return (report, report);
    }
    (ACTION_FAILED, FAILED)
}

fn is_http_error_report(text: &str) -> bool {
    text.len() == 8
        && text
            .strip_prefix("HTTP ")
            .and_then(|code| code.parse::<u16>().ok())
            .is_some_and(|code| (400..=599).contains(&code))
}

/// What a handler reports for one edge: the slot report
/// (`None` clears it) and the new state.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Outcome {
    pub(crate) status: Option<String>,
    pub(crate) state: Option<u16>,
}

impl Outcome {
    /// An outcome that reports `text`.
    pub(crate) fn report(text: impl Into<String>) -> Self {
        Self {
            status: Some(text.into()),
            state: None,
        }
    }

    /// An outcome that moves the state and clears the report.
    pub(crate) fn state(state: u16) -> Self {
        Self {
            status: None,
            state: Some(state),
        }
    }
}

/// A handler run: its outcome, `Ok(None)` when the handler has no hook for
/// the edge (the slot's earlier report stands), or the text a failure
/// reports.
pub(crate) type HandlerResult = Result<Option<Outcome>, String>;

#[cfg(test)]
mod tests;
