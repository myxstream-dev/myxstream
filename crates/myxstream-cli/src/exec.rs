//! The external-command seam: every program the CLI runs
//! (`systemctl` and the desktop seam's plugin and OSD programs) goes through
//! [`Programs`].
//!
//! **How tests replace it.** The product has exactly one implementation,
//! [`SystemPrograms`], which resolves a program on `PATH` and runs it
//! without a shell. There is deliberately no
//! environment variable or build flag that redirects it: such an override
//! would also redirect a real user's CLI, and a `#[cfg(test)]` implementation
//! never reaches the binary that integration tests run. Instead:
//!
//! - unit tests of leaf logic pass their own `&'static dyn Programs`;
//! - integration tests (`tests/support`) run the built binary with `PATH`
//!   set to a temporary directory of fake executables and assert the recorded argv;
//! - the Node.js probe takes its search directories as an argument.
//!
//! The calls block; leaves run them with `tokio::task::spawn_blocking`,
//! which is why the seam is `Send + Sync + 'static`.

use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::{Command, Stdio};

use myxstream_core::prereqs::NodeVersion;
use rustix::fs::{Access, access};
use tokio::io::AsyncReadExt as _;

/// What a captured run produced (stdout and stderr captured as text).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Captured {
    /// The exit code, `None` when a signal ended the program.
    pub(crate) code: Option<i32>,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

/// Runs external programs.
pub(crate) trait Programs: Send + Sync + std::fmt::Debug {
    /// Runs `program` (resolved on `PATH`) with `args`, no shell, stdin
    /// inherited, stdout and stderr captured as (lossy UTF-8) text, waiting
    /// without a timeout.
    ///
    /// # Errors
    ///
    /// When the program cannot be started.
    fn capture(&self, program: &str, args: &[&str]) -> io::Result<Captured>;

    /// Runs `program` with stdout and stderr discarded and waits for it;
    /// its exit status is not reported (the OSD).
    ///
    /// # Errors
    ///
    /// When the program cannot be started.
    fn run_quiet(&self, program: &str, args: &[&str]) -> io::Result<()>;

    /// `shutil.which(program)`: its path on `PATH`, if any.
    fn locate(&self, program: &str) -> Option<PathBuf>;

    /// Checks the version of the first executable Node.js file in the search directories.
    fn node_version(
        &self,
        directories: [PathBuf; 3],
    ) -> Pin<Box<dyn Future<Output = Option<NodeVersion>> + Send + '_>>;
}

/// The product implementation: `PATH` lookup, no shell.
#[derive(Debug)]
pub(crate) struct SystemPrograms;

/// The one instance the dispatcher hands to leaves.
pub(crate) static SYSTEM: SystemPrograms = SystemPrograms;

impl Programs for SystemPrograms {
    fn capture(&self, program: &str, args: &[&str]) -> io::Result<Captured> {
        let output = Command::new(program)
            .args(args)
            .stdin(Stdio::inherit())
            .output()?;
        Ok(Captured {
            code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    fn run_quiet(&self, program: &str, args: &[&str]) -> io::Result<()> {
        Command::new(program)
            .args(args)
            .stdin(Stdio::inherit())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|_| ())
    }

    fn node_version(
        &self,
        directories: [PathBuf; 3],
    ) -> Pin<Box<dyn Future<Output = Option<NodeVersion>> + Send + '_>> {
        Box::pin(async {
            let probe = async {
                let executable = tokio::task::spawn_blocking(move || {
                    directories
                        .into_iter()
                        .map(|directory| directory.join("node"))
                        .find(|candidate| {
                            candidate.is_file() && access(candidate, Access::EXEC_OK).is_ok()
                        })
                })
                .await
                .ok()??;
                let mut child = tokio::process::Command::new(executable)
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
                NodeVersion::parse(&output)
            };
            tokio::time::timeout(NodeVersion::TIMEOUT, probe)
                .await
                .ok()
                .flatten()
        })
    }

    fn locate(&self, program: &str) -> Option<PathBuf> {
        use std::os::unix::fs::PermissionsExt as _;
        let path = std::env::var_os("PATH")?;
        std::env::split_paths(&path)
            .map(|directory| directory.join(program))
            .find(|candidate| {
                std::fs::metadata(candidate)
                    .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
            })
    }
}
