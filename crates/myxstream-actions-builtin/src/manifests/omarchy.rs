use myxstream_actions::ActionUuid;

use super::ActionKind;

/// Omarchy desktop integration.
pub const SYSTEM_OMARCHY: &str = "app.myxstream.system.omarchy";

impl ActionKind {
    pub(super) fn platform_classify(action: &ActionUuid) -> Option<Self> {
        match action.as_str() {
            SYSTEM_OMARCHY => Some(Self::DesktopIntegration),
            _ => None,
        }
    }

    pub(crate) const fn desktop_integration_error() -> &'static str {
        "Omarchy operation is invalid"
    }

    /// The client-facing sentence of [`Self::desktop_integration_error`].
    pub(crate) const fn desktop_integration_sentence() -> &'static str {
        "Omarchy operation is invalid."
    }
}
