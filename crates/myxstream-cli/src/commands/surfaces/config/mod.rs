//! `myxstream config`: `check` and
//! `restore-backup`, plus the settings-file part of `doctor`.
//!
//! The CLI reads and writes no store: [`check`] runs both daemon programs'
//! offline `check-config` concurrently, and [`restore_backup`] restores
//! through the owning daemon's socket or, when it is not running, its
//! offline `restore-backup` ([`tools`]).

mod check;
mod restore;
mod tools;

pub(super) use check::{Settings, check_settings};
pub(super) use restore::restore_backup;

use myxstream_ipc::client::sanitise_for_display;
use myxstream_ipc::types::StoreFailure;

use super::{Context, Done};
use crate::errors::CliError;
use crate::output::Rendered;

/// The 11-space indent of hint lines (the `fix:` indent of the doctor report).
const INDENT: &str = "           ";

/// `config check`: a failing report is reported as an error
/// (stderr), as `doctor` does.
pub(super) async fn check(context: &Context<'_>) -> Result<Done, CliError> {
    let settings = check_settings().await?;
    let rendered = Rendered::new(&settings, settings.render_check()).map_err(CliError::Internal)?;
    let failed = !settings.valid();
    let text = if context.json() {
        &rendered.json
    } else {
        &rendered.human
    };
    context.reporter.report(text, failed);
    Ok(Done::Reported(u8::from(failed)))
}

/// A `StoreStatus.reason` as words (the GUI
/// header uses the same table).
pub(super) const fn reason_words(reason: StoreFailure) -> &'static str {
    match reason {
        StoreFailure::Syntax => "invalid syntax",
        StoreFailure::Version => "unsupported version",
        StoreFailure::Size => "file too large",
        StoreFailure::Bounds => "value out of range",
        StoreFailure::Identity => "identity mismatch",
        StoreFailure::Reference => "broken reference",
        StoreFailure::Permissions => "permissions",
        StoreFailure::Ownership => "wrong owner",
        StoreFailure::Io => "read error",
        StoreFailure::Conflict => "file changed",
        StoreFailure::RecoveryNeeded => "recovery needed",
    }
}

/// A path as human output prints it: sanitised.
pub(super) fn shown(path: &str) -> String {
    sanitise_for_display(path).into_owned()
}

/// A path inside a suggested command: sanitised, then POSIX-quoted when it
/// holds anything outside `[A-Za-z0-9_./-]` (each `'` as `'\''`); the one
/// rule every surface shares (`myxstream_ipc::client::quote_path_for_command`).
pub(super) fn quoted(path: &str) -> String {
    myxstream_ipc::client::quote_path_for_command(path)
}

#[cfg(test)]
mod tests;
