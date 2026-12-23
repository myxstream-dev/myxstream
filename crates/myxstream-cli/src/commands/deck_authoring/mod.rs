//! Deck authoring and device leaves:
//! `device`, `authoring`, `draft`, `live`, `published`, `context`, `asset`,
//! `icon`.
//!
//! - [`device`]: `deck device …` (backup, screensaver, swipe,
//!   sleep, wake included).
//! - [`virtual`]: virtual-deck creation, settings, removal and input.
//! - [`authoring`]: `deck authoring|draft|live|published|context …`.
//! - [`library`]: `deck asset import`, `deck icon …`.
//! - [`wire`]: requests built with the daemon's own decoder.
//! - [`projection`]: the authoring and context projections.
//! - [`render`]: the named renderers.
//!
//! The dispatcher has connected to deckd already: every local
//! check here runs after the connection, and every handler closes the link
//! before rendering.

mod authoring;
mod device;
mod library;
mod projection;
mod render;
mod r#virtual;
mod wire;

// `deck profile import` renders the authoring text too.
pub(super) use authoring::{authoring_text, read_authoring};

use myxstream_ipc::dto::deck::common::DeviceId;
use serde::Serialize;
use serde_json::Value;

use super::{Context, Done, not_built};
use crate::connect::Link;
use crate::errors::CliError;
use crate::local::device::device_id;
use crate::output::Rendered;

pub(super) async fn run(
    context: &Context<'_>,
    words: &[&str],
    link: Link,
) -> Result<Done, CliError> {
    match words {
        ["deck", "device", "virtual", op @ ..] => r#virtual::run(context, op, link).await,
        ["deck", "device", "input"] => r#virtual::input(context, link).await,
        ["deck", "device", op @ ..] => device::run(context, op, link).await,
        ["deck", rest @ ..] if matches!(rest, ["asset" | "icon", ..]) => {
            library::run(context, rest, link).await
        }
        ["deck", rest @ ..] => authoring::run(context, rest, link).await,
        _ => {
            link.close();
            Err(not_built(words))
        }
    }
}

/// A leaf the dispatcher routed here that this module does not know (a
/// tree defect): exit 1, logged.
fn unknown_leaf(words: &[&str]) -> CliError {
    CliError::Internal(format!("no handler for `deck … {}`", words.join(" ")))
}

/// The `deviceId` of `serial`.
fn serial_device_id(serial: &str) -> Result<DeviceId, CliError> {
    device_id(serial)
}

/// The `deviceId` derived from the leaf's `serial` argument, as JSON.
fn device_id_value(context: &Context<'_>) -> Result<Value, CliError> {
    let id = serial_device_id(wire::required_str(context, "serial")?)?;
    Ok(Value::from(id.as_str()))
}

/// A result whose `--json` is `object`
/// and whose human text is `human`.
fn rendered<T: Serialize + ?Sized>(object: &T, human: String) -> Result<Done, CliError> {
    Rendered::new(object, human)
        .map(Done::Result)
        .map_err(CliError::Internal)
}

/// A SILENT leaf: closes the link; `--json` prints the result object, and
/// nothing else is ever rendered, so the human text is empty.
fn silent<T: Serialize>(result: Result<T, CliError>, link: Link) -> Result<Done, CliError> {
    link.close();
    rendered(&result?, String::new())
}

#[cfg(test)]
pub(super) mod fixture_tests;
