//! The Omarchy implementation of the desktop integration actions' readout
//! (the desktop seam, for `system.omarchy`).
//! The host publishes the integration's state; only the wording lives here.

use super::services::IntegrationState;

/// The integration operations that are toggles, with their readout label.
const TOGGLES: [(&str, &str); 2] = [("nightlight", "Night light"), ("stay-awake", "Stay awake")];

const MENU_GLYPH: &str = "omarchy-menu";

fn operation_glyph(operation: &str) -> &'static str {
    match operation {
        "terminal" => "command",
        "browser" => "website",
        "lock" => "omarchy-lock",
        "nightlight" => "omarchy-nightlight",
        "stay-awake" => "omarchy-stay-awake",
        _ => MENU_GLYPH,
    }
}

impl IntegrationState {
    /// The readout of the Omarchy action for `operation`: whether it can
    /// run, and its status line.
    pub(super) fn readout(&self, operation: &str) -> (bool, String) {
        feedback(operation, self)
    }

    #[expect(
        clippy::unused_self,
        reason = "the receiver keeps the platform-specific glyph seam out of the presenter"
    )]
    pub(super) fn key_glyphs(&self, operation: &str) -> (&'static str, &'static str) {
        (operation_glyph(operation), MENU_GLYPH)
    }

    /// Short, platform-independent ink for integration refusals.
    pub(super) fn failure_band(report: &str) -> Option<&'static str> {
        Self::FAILURE_BANDS
            .iter()
            .find_map(|(sentence, band)| (*sentence == report).then_some(*band))
    }

    pub(super) const FAILURE_BANDS: [(&'static str, &'static str); 3] = [
        ("Omarchy is unavailable in this session", "No desktop"),
        ("Omarchy refused that action", "Refused"),
        ("This Omarchy action is not supported", "Unsupported"),
    ];
}

fn feedback(operation: &str, state: &IntegrationState) -> (bool, String) {
    let operations = match state {
        IntegrationState::Unavailable => return (false, String::from("Omarchy unavailable")),
        IntegrationState::Checking => return (false, String::from("Checking Omarchy")),
        IntegrationState::Ready(operations) => operations,
    };
    let Some(entry) = operations.iter().find(|entry| entry.operation == operation) else {
        return (false, String::from("Omarchy action unavailable"));
    };
    match TOGGLES.iter().find(|(name, _)| *name == operation) {
        Some((_, label)) => match entry.enabled {
            Some(enabled) => (
                true,
                format!("{label} {}", if enabled { "on" } else { "off" }),
            ),
            None => (false, format!("{label} state unavailable")),
        },
        None => (true, String::new()),
    }
}

#[cfg(test)]
mod tests;
