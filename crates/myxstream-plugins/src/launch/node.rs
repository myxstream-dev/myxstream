//! System Node.js discovery for the direct plugin host.

use std::ffi::OsStr;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use myxstream_core::prereqs::NodeVersion;
use rustix::fs::{Access, access};
use tokio::io::AsyncReadExt as _;
use tokio::process::Command;

/// The result of a bounded version check, including the exact executable
/// selected before the plugin's working directory changes.
#[derive(Debug, Default)]
pub struct NodeRuntime {
    executable: Option<PathBuf>,
    version: Option<NodeVersion>,
}

impl NodeRuntime {
    /// Checks the first executable on the supplied `PATH` within 5 seconds.
    pub async fn probe(path: Option<&OsStr>) -> Self {
        Self::probe_with_timeout(path, NodeVersion::TIMEOUT).await
    }

    async fn probe_with_timeout(path: Option<&OsStr>, timeout: Duration) -> Self {
        let executable = path.map(OsStr::to_owned);
        let probe = async {
            let executable = tokio::task::spawn_blocking(move || {
                std::env::split_paths(&executable?)
                    .map(|directory| directory.join("node"))
                    .find(|candidate| {
                        candidate.is_file() && access(candidate, Access::EXEC_OK).is_ok()
                    })
                    .and_then(|candidate| std::path::absolute(candidate).ok())
            })
            .await
            .ok()??;
            let mut child = Command::new(&executable)
                .arg("--version")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .ok()?;
            let mut output = Vec::new();
            child
                .stdout
                .take()?
                .take(NodeVersion::OUTPUT_LIMIT)
                .read_to_end(&mut output)
                .await
                .ok()?;
            if u64::try_from(output.len()).ok()? == NodeVersion::OUTPUT_LIMIT
                || !child.wait().await.ok()?.success()
            {
                return None;
            }
            let version = NodeVersion::parse(&output)?;
            Some(Self {
                executable: Some(executable),
                version: Some(version),
            })
        };
        tokio::time::timeout(timeout, probe)
            .await
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    /// Path to the confirmed Node.js 20 or newer executable.
    #[must_use]
    pub fn executable(&self) -> Option<&std::path::Path> {
        self.version.filter(|version| version.is_supported())?;
        self.executable.as_deref()
    }

    /// The detected version, even when it is too old.
    #[must_use]
    pub const fn version(&self) -> Option<NodeVersion> {
        self.version
    }
}

#[cfg(test)]
mod tests;
