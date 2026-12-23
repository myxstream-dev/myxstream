//! The registry row that names the Omarchy desktop, kept verbatim in this
//! desktop-specific file: the inspector's
//! "Omarchy operation" field.

use super::{Reference, Registration};

impl Registration {
    /// `control.inspector.omarchy` (`reference: false`).
    pub const DESKTOP_OPERATION: Self = Self {
        id: "control.inspector.omarchy",
        scope: "control.inspector",
        sequences: &["Ctrl+Shift+O"],
        keys: "Ctrl + Shift + O",
        mnemonic: Some("O"),
        action: "Focus Omarchy operation",
        group: None,
        workspaces: None,
        modes: None,
        reference: Reference::Hidden,
    };
}
