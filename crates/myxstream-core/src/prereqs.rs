//! Pure prerequisite manifest data shared by startup and diagnostic clients.

use std::path::{Path, PathBuf};

/// The executable search path set by the packaged user services.
#[must_use]
pub fn service_search_path(home: &Path) -> [PathBuf; 3] {
    [
        home.join(".local/bin"),
        PathBuf::from("/usr/local/bin"),
        PathBuf::from("/usr/bin"),
    ]
}

/// The mechanism an adapter uses to check a prerequisite.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PrerequisiteKind {
    /// An executable must be discoverable on the configured search path.
    Binary,
    /// A package or bundle provides optional runtime content.
    Package,
    /// Runtime capability assessed for this application's own processes.
    ScopedCapability,
}

/// One row in the Rust prerequisite manifest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PrerequisiteSpec {
    pub name: &'static str,
    pub kind: PrerequisiteKind,
    pub provided_by: Option<&'static str>,
    pub required: bool,
}

impl PrerequisiteSpec {
    #[must_use]
    pub const fn fix_package(self) -> Option<&'static str> {
        self.provided_by
    }
}

/// Required rows that gate audio-daemon startup in the Rust implementation.
pub const REQUIRED_AUDIO: &[PrerequisiteSpec] = &[
    PrerequisiteSpec {
        name: "pipewire",
        kind: PrerequisiteKind::Binary,
        provided_by: Some("pipewire"),
        required: true,
    },
    PrerequisiteSpec {
        name: "pw-loopback",
        kind: PrerequisiteKind::Binary,
        provided_by: Some("pipewire-audio"),
        required: true,
    },
    PrerequisiteSpec {
        name: "wpctl",
        kind: PrerequisiteKind::Binary,
        provided_by: Some("wireplumber"),
        required: true,
    },
];

/// Optional rows reported by diagnostics without gating daemon startup.
pub const OPTIONAL: &[PrerequisiteSpec] = &[
    PrerequisiteSpec {
        name: "lsp-plugins-lv2",
        kind: PrerequisiteKind::Package,
        provided_by: Some("lsp-plugins-lv2"),
        required: false,
    },
    PrerequisiteSpec {
        name: "cmt",
        kind: PrerequisiteKind::Package,
        provided_by: Some("cmt"),
        required: false,
    },
    PrerequisiteSpec {
        name: "x42-plugins-lv2",
        kind: PrerequisiteKind::Package,
        provided_by: Some("x42-plugins-lv2"),
        required: false,
    },
    PrerequisiteSpec {
        name: "systemd-run",
        kind: PrerequisiteKind::Binary,
        provided_by: Some("systemd"),
        required: false,
    },
    PrerequisiteSpec {
        name: "node",
        kind: PrerequisiteKind::Binary,
        provided_by: Some("nodejs"),
        required: false,
    },
    PrerequisiteSpec {
        name: "fc-match",
        kind: PrerequisiteKind::Binary,
        provided_by: Some("fontconfig"),
        required: false,
    },
    PrerequisiteSpec {
        name: "bar-plugin-source",
        kind: PrerequisiteKind::ScopedCapability,
        provided_by: None,
        required: false,
    },
    // Optional: without
    // RTKit audiod starts and degrades with a warning; it never refuses.
    PrerequisiteSpec {
        name: "realtime-for-myxstream",
        kind: PrerequisiteKind::ScopedCapability,
        provided_by: None,
        required: false,
    },
];

/// A version reported by `node --version`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NodeVersion {
    major: u32,
    minor: u32,
    patch: u32,
}

impl NodeVersion {
    /// The maximum byte count accepted from the version command.
    pub const OUTPUT_LIMIT: u64 = 128;
    /// The deadline for probing an executable.
    pub const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

    /// Parses the release version emitted by Node.js.
    #[must_use]
    pub fn parse(output: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(output).ok()?.trim().strip_prefix('v')?;
        let mut fields = text.split('.');
        let mut next = || {
            let field = fields.next()?;
            if field.len() > 1 && field.starts_with('0') {
                return None;
            }
            field
                .bytes()
                .all(|byte| byte.is_ascii_digit())
                .then(|| field.parse().ok())?
        };
        let version = Self {
            major: next()?,
            minor: next()?,
            patch: next()?,
        };
        fields.next().is_none().then_some(version)
    }

    /// Whether the system runtime meets the host's minimum version.
    #[must_use]
    pub const fn is_supported(self) -> bool {
        self.major >= 20
    }
}

impl std::fmt::Display for NodeVersion {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "v{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[cfg(test)]
mod tests;
