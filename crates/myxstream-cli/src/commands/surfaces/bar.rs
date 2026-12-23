//! The bar panel lifecycle.
//!
//! The bar host is a desktop seam: [`BarHost`] states what
//! the CLI needs from it, and [`Desktop::bar_host`] returns the one
//! implementation. This module holds only the host-neutral composition:
//! `start` registers then enables, `stop` disables, `restart` is stop then
//! start, and `status` reports `{surface, installed, enabled, active}`.

use serde::Serialize;

use super::{Context, Desktop, Done, action, blocking, finish_action, finish_status};
use crate::errors::CliError;

/// The `bar status` object.
#[derive(Clone, Debug, Serialize)]
pub(super) struct BarStatus {
    pub(super) surface: &'static str,
    pub(super) installed: bool,
    pub(super) enabled: bool,
    pub(super) active: bool,
}

/// What the CLI needs from the desktop's bar host. Every failure is the
/// host's own text, reported as `myxstream: {text}`.
pub(super) trait BarHost {
    /// Makes the bar panel known to the host without replacing anything the
    /// user owns.
    fn ensure_registered(&self) -> Result<(), String>;
    /// Enables the panel; the host's own confirmation text, if any.
    fn enable(&self) -> Result<String, String>;
    /// Disables the panel; the host's own confirmation text, if any.
    fn disable(&self) -> Result<String, String>;
    /// Opens the panel instance on the focused output.
    fn open(&self) -> Result<String, String>;
    /// Toggles the panel instance on the focused output.
    fn toggle(&self) -> Result<String, String>;
    /// The panel's state.
    fn status(&self) -> Result<BarStatus, String>;
}

pub(super) async fn run(context: &Context<'_>) -> Result<Done, CliError> {
    let host = Desktop::bar_host(context.programs, &context.env.roots);
    match action(context) {
        "status" => finish_status(blocking(move || host.status()).await?),
        "stop" => finish_action(context, blocking(move || stop(&host)).await?),
        "restart" => finish_action(context, blocking(move || restart(&host)).await?),
        "open" => finish_action(context, blocking(move || open(&host)).await?),
        "toggle" => finish_action(context, blocking(move || toggle(&host)).await?),
        _ => finish_action(context, blocking(move || start(&host)).await?),
    }
}

/// `bar start`: the host's text, or `Desktop bar panel enabled`.
fn start(host: &dyn BarHost) -> Result<String, String> {
    host.ensure_registered()?;
    let detail = host.enable()?;
    Ok(or_default(detail, "Desktop bar panel enabled"))
}

/// `bar stop`: the host's text, or `Desktop bar panel disabled`.
fn stop(host: &dyn BarHost) -> Result<String, String> {
    let detail = host.disable()?;
    Ok(or_default(detail, "Desktop bar panel disabled"))
}

/// `bar restart`: stop; if it fails, that failure; else start.
fn restart(host: &dyn BarHost) -> Result<String, String> {
    stop(host)?;
    start(host)
}

/// `bar open`: ask the shell for the instance on the focused output.
fn open(host: &dyn BarHost) -> Result<String, String> {
    let detail = host.open()?;
    Ok(or_default(detail, "Desktop bar panel opened"))
}

/// `bar toggle`: toggle the instance on the focused output.
fn toggle(host: &dyn BarHost) -> Result<String, String> {
    if !host.status()?.enabled {
        return Err(String::from("Desktop bar panel is not enabled"));
    }
    let detail = host.toggle()?;
    Ok(or_default(detail, "Desktop bar panel toggled"))
}

fn or_default(detail: String, default: &str) -> String {
    if detail.is_empty() {
        default.to_owned()
    } else {
        detail
    }
}
