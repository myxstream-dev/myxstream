//! Virtual-deck authoring and input, using the shared DTOs.

use std::time::Duration;

use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::deck::{device, general};
use myxstream_ipc::types::Count;
use serde_json::{Map, Value};

use super::wire::{admit, object, required_int, required_str};
use super::{Context, Done, silent};
use crate::connect::Link;
use crate::errors::CliError;
use crate::output::Rendered;

pub(super) async fn run(context: &Context<'_>, op: &[&str], link: Link) -> Result<Done, CliError> {
    match op {
        ["create"] => create(context, link).await,
        ["list"] => list(link).await,
        ["update"] => update(context, link).await,
        ["reshape"] => reshape(context, link).await,
        ["remove"] => remove(context, link).await,
        _ => {
            link.close();
            Err(super::unknown_leaf(op))
        }
    }
}

fn surface_members(context: &Context<'_>) -> Map<String, Value> {
    let mut members = Map::new();
    for (dest, wire) in [
        ("key_size", "keySize"),
        ("opacity", "opacity"),
        ("x", "x"),
        ("y", "y"),
    ] {
        if let Some(value) = context.parsed.int(dest) {
            members.insert(wire.to_owned(), super::wire::int(value));
        }
    }
    for (dest, wire) in [
        ("placement", "placement"),
        ("edge", "edge"),
        ("monitor", "monitor"),
        ("workspace", "workspace"),
    ] {
        if let Some(value) = context.parsed.str(dest) {
            members.insert(wire.to_owned(), Value::from(value));
        }
    }
    members
}

fn grid_shape(grid: &str) -> Result<Value, CliError> {
    let Some((columns, rows)) = grid.split_once('x') else {
        return Err(CliError::InvalidValue(String::from(
            "grid must be CxR with columns and rows from 1 to 8",
        )));
    };
    let columns = columns.parse::<serde_json::Number>().map_err(|_| {
        CliError::InvalidValue(String::from(
            "grid must be CxR with columns and rows from 1 to 8",
        ))
    })?;
    let rows = rows.parse::<serde_json::Number>().map_err(|_| {
        CliError::InvalidValue(String::from(
            "grid must be CxR with columns and rows from 1 to 8",
        ))
    })?;
    Ok(Value::Object(object([
        ("columns", Value::Number(columns)),
        ("rows", Value::Number(rows)),
    ])))
}

async fn create(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    // A grid is the only shape. deckd requires the monitor (and a
    // floating deck's workspace) in the surface patch.
    let shape = grid_shape(required_str(context, "grid")?)?;
    let surface = surface_members(context);
    let mut members = object([
        ("name", Value::from(required_str(context, "name")?)),
        ("shape", shape),
        ("expectedRevision", required_int(context, "revision")?),
    ]);
    if !surface.is_empty() {
        members.insert(String::from("virtual"), Value::Object(surface));
    }
    let params = admit::<device::CreateVirtual>(members)?;
    silent(link.call::<device::CreateVirtual>(&params).await, link)
}

async fn list(link: Link) -> Result<Done, CliError> {
    let snapshot = link.call::<general::Snapshot>(&NoParams {}).await;
    link.close();
    let snapshot = snapshot?;
    let rows: Vec<&device::DeviceState> = snapshot
        .parts()
        .devices
        .as_slice()
        .iter()
        .filter(|device| device.parts().is_virtual)
        .collect();
    let human = rows
        .iter()
        .map(|row| {
            let row = row.parts();
            format!("{}\t{}", row.device_id.as_str(), row.name.as_str())
        })
        .collect::<Vec<_>>()
        .join("\n");
    Rendered::new(&rows, human)
        .map(Done::Always)
        .map_err(CliError::Internal)
}

async fn update(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let surface = surface_members(context);
    if surface.is_empty() {
        link.close();
        return Err(CliError::Local(String::from(
            "provide at least one virtual deck setting",
        )));
    }
    let params = admit::<device::UpdateSettings>(object([
        ("deviceId", Value::from(required_str(context, "device_id")?)),
        ("virtual", Value::Object(surface)),
    ]))?;
    silent(link.call::<device::UpdateSettings>(&params).await, link)
}

/// `deck device virtual reshape`: the grid is admitted
/// locally first, so a refused one sends nothing; then the fresh
/// `catalogRevision` from `deck.snapshot`, then one reshape call.
async fn reshape(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let mut params = admit::<device::ReshapeVirtual>(object([
        ("deviceId", Value::from(required_str(context, "device_id")?)),
        ("columns", required_int(context, "columns")?),
        ("rows", required_int(context, "rows")?),
        // Replaced by the snapshot's revision before the call.
        ("expectedRevision", Value::from(0)),
    ]))?;
    let snapshot = link.call::<general::Snapshot>(&NoParams {}).await?;
    params.expected_revision = snapshot.parts().catalog_revision;
    silent(link.call::<device::ReshapeVirtual>(&params).await, link)
}

async fn remove(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let params = admit::<myxstream_ipc::dto::deck::device::Remove>(object([
        ("deviceId", Value::from(required_str(context, "device_id")?)),
        ("expectedRevision", required_int(context, "revision")?),
        ("confirm", Value::from(context.parsed.flag("confirm"))),
    ]))?;
    silent(
        link.call::<myxstream_ipc::dto::deck::device::Remove>(&params)
            .await,
        link,
    )
}

fn generation(snapshot: &general::DeckSnapshot, device_id: &str) -> Result<Count, CliError> {
    snapshot
        .parts()
        .devices
        .as_slice()
        .iter()
        .find(|device| device.parts().device_id.as_str() == device_id && device.parts().is_virtual)
        .map(|device| device.parts().generation)
        .ok_or_else(|| crate::local::device::unknown_virtual_deck(device_id))
}

fn inputs(context: &Context<'_>, pressed: &[bool]) -> Result<Value, CliError> {
    let index = required_int(context, "index")?;
    Ok(Value::Array(
        pressed
            .iter()
            .map(|pressed| {
                Value::Object(object([
                    ("kind", Value::from("key")),
                    // clone: each event in a tap owns the same admitted index.
                    ("index", index.clone()),
                    ("pressed", Value::from(*pressed)),
                ]))
            })
            .collect(),
    ))
}

async fn send(
    link: &Link,
    device_id: &str,
    generation: Count,
    inputs: Value,
) -> Result<device::VirtualInputResult, CliError> {
    let params = admit::<device::VirtualInputMethod>(object([
        ("deviceId", Value::from(device_id)),
        ("generation", Value::from(generation.get())),
        ("inputs", inputs),
    ]))?;
    link.call::<device::VirtualInputMethod>(&params).await
}

pub(super) async fn input(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let device_id = required_str(context, "device_id")?;
    let snapshot = link.call::<general::Snapshot>(&NoParams {}).await?;
    let generation = generation(&snapshot, device_id)?;
    let hold = context.parsed.int("hold");
    if hold.is_some() && !context.parsed.flag("tap") {
        link.close();
        return Err(CliError::Local(String::from(
            "--hold is valid only with --tap",
        )));
    }
    let result = if context.parsed.flag("press") {
        send(&link, device_id, generation, inputs(context, &[true])?).await
    } else if context.parsed.flag("release") {
        send(&link, device_id, generation, inputs(context, &[false])?).await
    } else if let Some(milliseconds) = hold {
        let milliseconds = milliseconds
            .as_i64()
            .and_then(|value| u64::try_from(value).ok())
            .ok_or_else(|| CliError::InvalidValue(String::from("--hold must be non-negative")))?;
        send(&link, device_id, generation, inputs(context, &[true])?).await?;
        tokio::time::sleep(Duration::from_millis(milliseconds)).await;
        send(&link, device_id, generation, inputs(context, &[false])?).await
    } else {
        send(
            &link,
            device_id,
            generation,
            inputs(context, &[true, false])?,
        )
        .await
    };
    silent(result, link)
}
