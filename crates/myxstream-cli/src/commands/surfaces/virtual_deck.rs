//! Lifecycle of one packaged virtual-deck template unit.
//! All external calls use the program seam; `stop` never connects
//! to deckd.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::future::Future;

use myxstream_ipc::client::Daemon;
use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::deck::common::DeviceId;
use myxstream_ipc::dto::deck::{device, general};
use myxstream_store::virtual_deck::{Surface, UnitLoadState, unit_load_state, unit_name};
use serde::Serialize;
use serde_json::Value;

use super::{Context, Done, blocking, stripped};
use crate::connect::Link;
use crate::errors::CliError;
use crate::exec::Programs;
use crate::local::device::unknown_virtual_deck;
use crate::output::Rendered;

const TEMPLATE: &str = "myxstream-virtual-deck@";

#[derive(Clone, Debug)]
struct Deck {
    id: String,
    name: String,
    visible: bool,
}

fn unit(id: &str) -> String {
    unit_name(id)
}

fn systemctl(programs: &dyn Programs, args: &[&str]) -> (bool, String) {
    let mut command = vec!["--user"];
    command.extend_from_slice(args);
    match programs.capture("systemctl", &command) {
        Err(error) => (
            false,
            format!("could not contact the systemd user manager: {error}"),
        ),
        Ok(captured) => {
            let detail = if captured.stderr.is_empty() {
                &captured.stdout
            } else {
                &captured.stderr
            };
            (captured.code == Some(0), stripped(detail))
        }
    }
}

fn status(programs: &dyn Programs, id: &str) -> Result<Option<i64>, String> {
    let unit = unit(id);
    let (ok, payload) = systemctl(
        programs,
        &[
            "show",
            &unit,
            "--property=LoadState",
            "--property=ActiveState",
            "--property=MainPID",
        ],
    );
    if !ok {
        return Err(if payload.is_empty() {
            String::from("could not inspect the virtual deck service")
        } else {
            payload
        });
    }
    match unit_load_state(true, &payload, "") {
        UnitLoadState::Loaded => {}
        UnitLoadState::NotFound | UnitLoadState::Blocked(_) => {
            return Err(String::from("virtual deck service is not installed"));
        }
        UnitLoadState::Unavailable(reason) => return Err(reason),
    }
    let properties: HashMap<&str, &str> = payload
        .lines()
        .filter_map(|line| line.split_once('='))
        .collect();
    let pid = properties
        .get("MainPID")
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|value| *value != 0);
    Ok((properties.get("ActiveState") == Some(&"active"))
        .then_some(pid)
        .flatten())
}

fn start(programs: &dyn Programs, id: &str) -> Result<i64, String> {
    let unit = unit(id);
    let (ok, detail) = systemctl(programs, &["start", &unit]);
    if !ok {
        return Err(if detail.is_empty() {
            String::from("systemd could not start the virtual deck")
        } else {
            detail
        });
    }
    status(programs, id)?.ok_or_else(|| String::from("virtual deck service did not start"))
}

fn stop(programs: &dyn Programs, id: &str) -> Result<Option<i64>, String> {
    let Some(pid) = status(programs, id)? else {
        return Ok(None);
    };
    let unit = unit(id);
    let (ok, detail) = systemctl(programs, &["stop", &unit]);
    if !ok {
        return Err(if detail.is_empty() {
            String::from("systemd could not stop the virtual deck")
        } else {
            detail
        });
    }
    Ok(Some(pid))
}

fn loaded_instances(programs: &dyn Programs) -> Result<Vec<String>, String> {
    let (ok, payload) = systemctl(
        programs,
        &[
            "list-units",
            "--all",
            "--plain",
            "--no-legend",
            "myxstream-virtual-deck@*.service",
        ],
    );
    if !ok {
        return Err(if payload.is_empty() {
            String::from("could not inspect virtual deck services")
        } else {
            payload
        });
    }
    Ok(payload
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter_map(|name| {
            name.strip_prefix(TEMPLATE)
                .and_then(|name| name.strip_suffix(".service"))
                .map(str::to_owned)
        })
        .collect())
}

fn several(decks: &[Deck]) -> CliError {
    let mut text = String::from("Several virtual decks; pass an id");
    for deck in decks {
        let _ = write!(text, "\n{}\t{}", deck.id, deck.name);
    }
    CliError::Local(text)
}

fn select(snapshot: &general::DeckSnapshot, requested: Option<&str>) -> Result<Deck, CliError> {
    let decks: Vec<Deck> = snapshot
        .parts()
        .devices
        .as_slice()
        .iter()
        .filter(|device| device.parts().is_virtual)
        .filter_map(|device| {
            let device = device.parts();
            let surface = device.settings.parts().virtual_surface.as_ref()?;
            Some(Deck {
                id: device.device_id.as_str().to_owned(),
                name: device.name.as_str().to_owned(),
                visible: surface.visible,
            })
        })
        .collect();
    if let Some(id) = requested {
        return decks
            .into_iter()
            .find(|deck| deck.id == id)
            .ok_or_else(|| unknown_virtual_deck(id));
    }
    match decks.as_slice() {
        [deck] => Ok(deck.clone()), // clone: selection outlives the temporary list.
        [] => Err(CliError::Local(String::from("No virtual decks"))),
        _ => Err(several(&decks)),
    }
}

/// Asks a running
/// surface to show itself here. True only when it was stored visible but
/// not drawn, off its home workspace, and has now shown itself on the
/// workspace its output shows. No surface, a slow one or any other answer
/// is false, and the toggle hides as before.
fn surface_shown_here(surface: &Surface) -> bool {
    surface.show_here()
}

async fn set_visible(link: &Link, id: &str, visible: bool) -> Result<(), CliError> {
    let params =
        crate::commands::wire::admit::<device::UpdateSettings>(crate::commands::wire::object([
            ("deviceId", Value::from(id)),
            (
                "virtual",
                Value::Object(crate::commands::wire::object([(
                    "visible",
                    Value::from(visible),
                )])),
            ),
        ]))?;
    link.call::<device::UpdateSettings>(&params)
        .await
        .map(|_| ())
}

async fn show_sequence(
    start: impl Future<Output = Result<i64, CliError>>,
    visible: impl Future<Output = Result<(), CliError>>,
) -> Result<i64, CliError> {
    let pid = start.await?;
    visible.await?;
    Ok(pid)
}

async fn connected(context: &Context<'_>, action: &str) -> Result<Done, CliError> {
    let link = context.connect(Daemon::Deck).await?;
    let snapshot = link.call::<general::Snapshot>(&NoParams {}).await?;
    let deck = select(&snapshot, context.parsed.str("device_id"))?;
    let show = match action {
        // The toggle acts on what the user sees. A deck stored
        // visible but off its home workspace shows itself here instead of
        // being hidden; the show sequence then runs as for show.
        "toggle" if deck.visible => {
            let surface = Surface::new(context.env.roots.runtime_dir(), &deck.id);
            blocking(move || surface_shown_here(&surface)).await?
        }
        "show" | "toggle" => true,
        "hide" => false,
        _ => {
            return Err(CliError::Internal(format!(
                "unknown virtual deck action: {action}"
            )));
        }
    };
    let (message, pid) = if show {
        let programs = context.programs;
        // The unit must exist before visible becomes true.
        let id = deck.id.clone(); // clone: the blocking job owns the device id.
        let start = async move {
            blocking(move || super::virtual_deck::start(programs, &id))
                .await?
                .map_err(CliError::Local)
        };
        let pid = show_sequence(start, set_visible(&link, &deck.id, true)).await?;
        (format!("virtual deck shown (pid {pid})"), Some(pid))
    } else {
        set_visible(&link, &deck.id, false).await?;
        (String::from("virtual deck hidden"), None)
    };
    link.close();
    report_action(&message, Some(&deck.id), pid)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ActionResult<'a> {
    message: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    device_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pid: Option<i64>,
}

fn report_action(
    message: &str,
    device_id: Option<&str>,
    pid: Option<i64>,
) -> Result<Done, CliError> {
    Rendered::new(
        &ActionResult {
            message,
            device_id,
            pid,
        },
        message.to_owned(),
    )
    .map(Done::Always)
    .map_err(CliError::Internal)
}

async fn stopped(context: &Context<'_>) -> Result<Done, CliError> {
    let programs = context.programs;
    let requested = context.parsed.str("device_id").map(str::to_owned);
    blocking(move || {
        let id = if let Some(id) = requested {
            DeviceId::parse(id.as_str())
                .map_err(|_| CliError::Local(String::from("invalid virtual deck id")))?;
            id
        } else {
            let instances = loaded_instances(programs).map_err(CliError::Local)?;
            match instances.as_slice() {
                [id] => id.clone(), // clone: stop owns the selected instance id.
                [] => return report_action("virtual deck is not running", None, None),
                _ => {
                    return Err(CliError::Local(format!(
                        "Several virtual decks; pass an id\n{}",
                        instances.join("\n")
                    )));
                }
            }
        };
        let pid = stop(programs, &id).map_err(CliError::Local)?;
        let message = if pid.is_some() {
            "virtual deck stopped"
        } else {
            "virtual deck is not running"
        };
        report_action(message, Some(&id), pid)
    })
    .await?
}

pub(super) async fn run(context: &Context<'_>, action: &str) -> Result<Done, CliError> {
    if action == "stop" {
        stopped(context).await
    } else {
        connected(context, action).await
    }
}

#[cfg(test)]
mod tests;
