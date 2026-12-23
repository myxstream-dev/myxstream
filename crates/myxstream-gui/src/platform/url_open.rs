//! Desktop URL opener seam.

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use iced::futures::future::BoxFuture;
use myxstream_ipc::types::HttpUrl;

/// The bound on waiting for one open.
pub const OPEN_TIMEOUT: Duration = Duration::from_secs(5);

/// Why a URL was not opened.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum UrlOpenError {
    #[error("the URL opener could not start")]
    Spawn(#[source] std::io::Error),
    #[error("the URL opener failed")]
    Failed,
}

/// The URL opener seam.
pub trait UrlOpener: Send + Sync + fmt::Debug {
    /// Opens `url` with the desktop's handler.
    fn open(&self, url: &HttpUrl) -> BoxFuture<'static, Result<(), UrlOpenError>>;

    /// Opens an absolute text file in a visible desktop editor.
    fn open_file(&self, path: &Path) -> BoxFuture<'static, Result<(), UrlOpenError>>;
}

/// `xdg-open <url>`.
#[derive(Clone, Debug)]
pub struct XdgOpen {
    program: String,
    /// Arguments before the URL (tests only; empty for `xdg-open`).
    leading: Vec<String>,
}

impl Default for XdgOpen {
    fn default() -> Self {
        Self {
            program: "xdg-open".to_owned(),
            leading: Vec::new(),
        }
    }
}

impl XdgOpen {
    /// An opener running `program <url>` instead of `xdg-open` (tests).
    #[must_use]
    pub fn with_program(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            leading: Vec::new(),
        }
    }

    /// An opener running `program <leading…> <url>` (tests).
    #[must_use]
    pub fn with_command(program: impl Into<String>, leading: Vec<String>) -> Self {
        Self {
            program: program.into(),
            leading,
        }
    }
}

impl XdgOpen {
    fn open_target(&self, target: PathBuf) -> BoxFuture<'static, Result<(), UrlOpenError>> {
        // clone: the future owns its command past this borrow.
        let program = self.program.clone();
        // clone: as above.
        let leading = self.leading.clone();
        Box::pin(async move {
            let mut child = tokio::process::Command::new(&program)
                .args(&leading)
                .arg(target)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                // Its own group: a signal to the GUI's group (a terminal's
                // Ctrl+C) does not reach the browser it started.
                .process_group(0)
                .kill_on_drop(false)
                .spawn()
                .map_err(UrlOpenError::Spawn)?;
            match tokio::time::timeout(OPEN_TIMEOUT, child.wait()).await {
                Ok(Ok(status)) if status.success() => Ok(()),
                Ok(Ok(_)) => Err(UrlOpenError::Failed),
                Ok(Err(error)) => Err(UrlOpenError::Spawn(error)),
                Err(_) => {
                    tracing::debug!("URL opener still running after 5 s; treated as opened");
                    // Not killed on drop; tokio reaps a dropped child in the
                    // background when it exits (no detached task).
                    drop(child);
                    Ok(())
                }
            }
        })
    }
}

impl XdgOpen {
    pub(super) fn open(&self, url: &HttpUrl) -> BoxFuture<'static, Result<(), UrlOpenError>> {
        self.open_target(PathBuf::from(url.as_str()))
    }
}

/// No URL opener: every open fails (headless runs).
#[derive(Clone, Copy, Debug, Default)]
pub struct NoUrlOpener;

impl UrlOpener for NoUrlOpener {
    fn open(&self, _url: &HttpUrl) -> BoxFuture<'static, Result<(), UrlOpenError>> {
        Box::pin(async { Err(UrlOpenError::Failed) })
    }

    fn open_file(&self, _path: &Path) -> BoxFuture<'static, Result<(), UrlOpenError>> {
        Box::pin(async { Err(UrlOpenError::Failed) })
    }
}

#[cfg(test)]
mod tests;
