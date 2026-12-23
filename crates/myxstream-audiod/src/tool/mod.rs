//! The offline tool mode: a short-lived process that is never the service.
//!
//! - `myxstream-audiod check-config --json` judges `mixer`, `mixer_profiles`
//!   and `app_settings` with the startup load's own code ([`crate::stores`])
//!   under shared, all-or-nothing store locks, and writes nothing.
//! - `myxstream-audiod restore-backup --json -- <store>` runs the
//!   restore under the instance lock and the store's exclusive lock.
//!
//! Tool mode skips the prerequisite gate, creates no socket, changes no
//! umask and touches no PipeWire. It prints one JSON report on stdout and
//! exits 0, or 1 when no report can be produced; clap's usage errors exit
//! 2 in `main`. It never exits 4 or 5.
//!
//! **Logging**: plain text on
//! stderr, no ANSI, never journald (even with `JOURNAL_STREAM` set), `warn`
//! unless `RUST_LOG` overrides. Records carry reason codes, store names,
//! paths and failing member paths only, never file contents: no codec
//! error's `Display` is logged.

mod check;
mod output;
mod restore;

#[cfg(test)]
mod tests;

use std::process::ExitCode;

use myxstream_ipc::dto::audio::model::AudioStore;
use myxstream_store::locks::SharedWait;
use myxstream_store::roots::Roots;
use tracing_subscriber::EnvFilter;

/// Why a tool could not produce its report (exit status 1).
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum NoReport {
    /// The process environment yields no home directory.
    MissingHome,
    /// A derived path is not UTF-8 or longer than 4096 bytes, so the report
    /// cannot name it.
    UnreportablePath,
    /// The report breaks a report invariant (a defect).
    Invariant,
}

impl NoReport {
    const fn as_str(self) -> &'static str {
        match self {
            Self::MissingHome => "missing_home",
            Self::UnreportablePath => "unreportable_path",
            Self::Invariant => "report_invariant",
        }
    }
}

/// `myxstream-audiod check-config --json`.
#[must_use]
pub fn check_config() -> ExitCode {
    init_logging();
    let report = env_roots().and_then(|roots| check::run(&roots, SharedWait::STANDARD));
    match report {
        Ok(report) => output::emit(output::Report::Check(&report)),
        Err(reason) => no_report(reason),
    }
}

/// `myxstream-audiod restore-backup --json -- <store>`.
#[must_use]
pub fn restore_backup(store: AudioStore) -> ExitCode {
    init_logging();
    let report = env_roots().and_then(|roots| restore::run(&roots, store));
    match report {
        Ok(report) => output::emit(output::Report::Restore(&report)),
        Err(reason) => no_report(reason),
    }
}

fn no_report(reason: NoReport) -> ExitCode {
    tracing::error!(reason = reason.as_str(), "no report could be produced");
    ExitCode::FAILURE
}

/// The invoking environment's roots, by the one `myxstream-core::roots`
/// computation the CLI also uses.
fn env_roots() -> Result<Roots, NoReport> {
    Roots::from_env().map_err(|_| NoReport::MissingHome)
}

/// Plain stderr logging at `warn` unless `RUST_LOG` says otherwise; the
/// subscriber never consults `JOURNAL_STREAM`.
fn init_logging() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    let _already_set = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_env_filter(filter)
        .try_init();
}
