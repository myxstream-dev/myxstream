//! Audio leaves.
//!
//! The pattern every leaf follows: the dispatcher hands in the audio
//! [`Link`] (connected before any local validation); the leaf runs
//! its local steps and requests in the documented order and returns the
//! [`Rendered`] result of its **last** request (the `--json` object is that
//! result DTO), or the object the entry says it builds. [`run`]
//! closes the link before anything is printed.
//!
//! Raw request params go through [`wire::send`]. Replies are typed result
//! DTOs from `myxstream-ipc`.

mod apps;
mod channel;
mod controls;
mod device_key;
mod effects;
mod mix;
mod omarchy;
mod osd;
mod output_volume;
mod profiles;
mod route;
mod settings;
mod wire;

use serde::Serialize;

use super::{Context, Done, not_built};
use crate::arguments::Parsed;
use crate::connect::Link;
use crate::errors::CliError;
use crate::output::Rendered;

pub(super) async fn run(
    context: &Context<'_>,
    words: &[&str],
    link: Link,
) -> Result<Done, CliError> {
    if words == ["mix", "output-volume"] {
        let outcome = output_volume::run(context.parsed, &link).await;
        // The connection is closed before the OSD runs,
        // so overlapping key repeats do not hold audiod's connections.
        link.close();
        let (json, level) = outcome?;
        osd::show(context.programs, level).await;
        if let Some(json) = json {
            context.reporter.report(&json, false);
        }
        return Ok(Done::Reported(0));
    }
    if words == ["output", "device-key"] {
        let outcome = device_key::run(context.parsed, &link).await;
        // The compositor-launched CLI retains the real desktop
        // session environment and owns the OSD after releasing audiod.
        link.close();
        let (json, state) = outcome?;
        osd::show_state(context.programs, state).await;
        if let Some(json) = json {
            context.reporter.report(&json, false);
        }
        return Ok(Done::Reported(0));
    }
    let outcome = leaf(context, words, &link).await;
    // The connection is closed before anything is rendered.
    link.close();
    outcome.map(Done::Result)
}

async fn leaf(context: &Context<'_>, words: &[&str], link: &Link) -> Result<Rendered, CliError> {
    let parsed = context.parsed;
    match words {
        ["channel", "list"] => channel::list(link).await,
        ["channel", "add"] => channel::add(parsed, link).await,
        ["channel", "remove"] => channel::remove(parsed, link).await,
        ["channel", "set"] => channel::set(parsed, link).await,
        ["channel", "effects", "list"] => effects::list(parsed, link).await,
        ["channel", "effects", "reorder"] => effects::reorder(parsed, link).await,
        [
            "channel",
            "effects",
            op @ ("add" | "set" | "bypass" | "enable" | "remove"),
        ] => effects::edit(parsed, op, link).await,
        ["mix", "list"] => mix::list(link).await,
        ["mix", "create"] => mix::create(parsed, link).await,
        ["mix", "delete"] => mix::delete(parsed, link).await,
        ["mix", "set"] => mix::set(parsed, link).await,
        ["mix", "bind"] => mix::bind(parsed, link).await,
        ["mix", "unbind"] => mix::unbind(parsed, link).await,
        ["mix", "delay"] => mix::delay(parsed, link).await,
        ["route", "list"] => route::list(link).await,
        ["route", "set"] => route::set(parsed, link).await,
        ["route", "clear"] => route::clear(parsed, link).await,
        ["route", "mute"] => route::mute(parsed, link).await,
        ["route", "ducking", "get"] => route::ducking_get(parsed, link).await,
        ["route", "ducking", "set"] => route::ducking_set(parsed, link).await,
        ["route", "ducking", "off"] => route::ducking_off(parsed, link).await,
        ["app", "list"] => apps::list(link).await,
        ["app", "assign"] => apps::assign(parsed, link).await,
        ["app", "unassign"] => apps::unassign(parsed, link).await,
        ["profile", "list"] => profiles::list(link).await,
        ["profile", "save"] => profiles::save(parsed, link).await,
        ["profile", "load"] => profiles::load(parsed, link).await,
        ["profile", "rename"] => profiles::rename(parsed, link).await,
        ["profile", "delete"] => profiles::delete(parsed, link).await,
        ["output", "list"] => settings::output_list(link).await,
        ["level"] => controls::level(parsed, link).await,
        ["mute"] => controls::mute(parsed, link).await,
        ["status"] => settings::status(link).await,
        ["settings", "get"] => settings::get(link).await,
        ["settings", "set"] => settings::set(parsed, link).await,
        _ => Err(not_built(words)),
    }
}

/// A positional or option the grammar guarantees (a required positional, a
/// defaulted one, or a required option).
fn arg<'a>(parsed: &'a Parsed, dest: &str) -> Result<&'a str, CliError> {
    parsed
        .str(dest)
        .ok_or_else(|| CliError::Internal(format!("the parser left `{dest}` unset")))
}

/// The generic renderer of the whole result object: `key: value`
/// lines; `--json` prints the object.
fn rendered<T: Serialize>(result: &T) -> Result<Rendered, CliError> {
    Rendered::generic(result, result).map_err(CliError::Internal)
}

/// The generic list renderer of a list leaf's `rows` member (one
/// `key=value  key=value` line per row); `--json` prints the result object.
fn generic<T: Serialize, R: Serialize>(result: &T, rows: &R) -> Result<Rendered, CliError> {
    Rendered::generic(result, rows).map_err(CliError::Internal)
}

/// Audio list rows show the volume in the percentage units accepted by the CLI.
fn level_rows<T: Serialize, R: Serialize>(result: &T, rows: &R) -> Result<Rendered, CliError> {
    let mut plain =
        serde_json::to_value(rows).map_err(|error| CliError::Internal(error.to_string()))?;
    if let Some(rows) = plain.as_array_mut() {
        for row in rows {
            if let Some(volume) = row.get_mut("volume")
                && let Some(fraction) = volume.as_f64()
            {
                let percent = format!("{:.2}", fraction * 100.0);
                *volume =
                    serde_json::Value::from(percent.trim_end_matches('0').trim_end_matches('.'));
            }
        }
    }
    generic(result, &plain)
}

/// `on` → `true`, anything else (`off`) → `false` (the choice set is
/// `{on, off}`).
fn on(value: &str) -> bool {
    value == "on"
}

#[cfg(test)]
pub(super) mod fixture_tests;
