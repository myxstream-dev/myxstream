//! Offline deckd store tools and SDK support inventory.
//!
//! Tool dispatch happens before serve-only seams. No HID, socket or plugin
//! process is constructed in these modes.

pub(crate) mod check;
mod output;
mod restore;

use std::process::ExitCode;

use myxstream_ipc::dto::deck::store::BackupStore;
use myxstream_store::roots::Roots;
use tracing_subscriber::EnvFilter;

/// Why a tool could not produce its one report (exit 1).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum NoReport {
    MissingHome,
    UnreportablePath,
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

/// Runs `myxstream-deckd check-config --json`.
#[must_use]
pub fn check_config() -> ExitCode {
    init_logging();
    match env_roots().and_then(|roots| check::run(&roots)) {
        Ok(report) => output::emit(output::Report::Check(&report)),
        Err(reason) => no_report(reason),
    }
}

/// Runs `myxstream-deckd restore-backup --json -- <store> [item]`.
#[must_use]
pub fn restore_backup(store: BackupStore, item: Option<&str>) -> ExitCode {
    init_logging();
    match env_roots().and_then(|roots| restore::run(&roots, store, item)) {
        Ok(report) => output::emit(output::Report::Restore(&report)),
        Err(reason) => no_report(reason),
    }
}

fn env_roots() -> Result<Roots, NoReport> {
    Roots::from_env().map_err(|_| NoReport::MissingHome)
}

fn no_report(reason: NoReport) -> ExitCode {
    tracing::error!(reason = reason.as_str(), "no report could be produced");
    ExitCode::FAILURE
}

fn init_logging() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    let _already_set = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_env_filter(filter)
        .try_init();
}

/// Print the generated SDK documentation without initialising service seams.
#[must_use]
pub fn plugin_support() -> ExitCode {
    use std::io::Write as _;
    let mut stdout = std::io::stdout().lock();
    match stdout
        .write_all(myxstream_plugins::capabilities::markdown().as_bytes())
        .and_then(|()| stdout.flush())
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}
