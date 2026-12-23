//! Surface, diagnostic and settings-file leaves (`doctor`, `gui`, `bar`,
//! `diagnostics`, `config`).
//!
//! - `gui`, `bar` and `doctor` never connect to a daemon.
//!   External programs go through the `crate::exec` seam;
//!   every desktop-platform coupling is reached through [`Desktop`] and the
//!   [`bar::BarHost`] seam, implemented in the platform module.
//! - `diagnostics` connects to both daemons concurrently per sample,
//!   after its argument checks.
//! - `config check` and `doctor` run the daemon programs' offline
//!   `check-config` ([`config`]); `config
//!   restore-backup` connects to the owning daemon or runs its offline tool.

mod bar;
mod certify;
mod config;
mod diagnostics;
mod doctor;
mod gui;
mod omarchy;
mod virtual_deck;
mod writer;

use serde::Serialize;

use super::{Context, Done, not_built};
use crate::errors::CliError;
use crate::output::Rendered;

/// The desktop platform seam: the bar host, the per-distro
/// prerequisite fix strings and the bar plugin source. Its functions are
/// declared in the platform module, so platform names stay inside it.
#[derive(Debug)]
pub(super) struct Desktop;

pub(super) async fn run(context: &Context<'_>, words: &[&str]) -> Result<Done, CliError> {
    match words {
        ["gui"] => gui::run(context).await,
        ["bar"] => bar::run(context).await,
        ["virtual-deck", action] => virtual_deck::run(context, action).await,
        ["doctor"] => doctor::run(context).await,
        ["diagnostics"] => diagnostics::run(context).await,
        ["config", "check"] => config::check(context).await,
        ["config", "restore-backup"] => config::restore_backup(context).await,
        _ => Err(not_built(words)),
    }
}

/// The surface action word (`start` by default).
fn action<'a>(context: &'a Context<'_>) -> &'a str {
    context.parsed.str("action").unwrap_or("start")
}

/// The common surface rules: a non-`status`
/// action reports `myxstream: {message}` (INFO on success, ERROR on failure;
/// `--json` changes nothing), exit 0 / 1.
fn finish_action(context: &Context<'_>, outcome: Result<String, String>) -> Result<Done, CliError> {
    match outcome {
        Ok(message) => {
            context
                .reporter
                .report(&format!("myxstream: {message}"), false);
            Ok(Done::Reported(0))
        }
        Err(message) => Err(CliError::Local(message)),
    }
}

/// `status`: the status object (generic dict renderer or JSON), always
/// printed; a failure is `myxstream: {reason}`, exit 1.
fn finish_status<T: Serialize>(outcome: Result<T, String>) -> Result<Done, CliError> {
    match outcome {
        Ok(status) => Rendered::generic(&status, &status)
            .map(Done::Always)
            .map_err(CliError::Internal),
        Err(reason) => Err(CliError::Local(reason)),
    }
}

/// Runs blocking work (external programs, file-system bursts) off the
/// runtime thread.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, CliError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| CliError::Internal(format!("a blocking task failed: {error}")))
}

/// Captured program output with surrounding whitespace removed.
fn stripped(text: &str) -> String {
    text.trim().to_owned()
}

#[cfg(test)]
pub(super) mod fixture_tests;
