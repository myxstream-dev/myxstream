//! `deck profile …`.

use std::fmt::Write as _;

use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::deck::authoring::{self, AuthoringState, Publish};
use myxstream_ipc::dto::deck::{backup, general, profile};
use serde::Serialize;
use serde_json::Value;

use super::request::{device as device_value, int_arg, object, params, str_arg};
use super::targets::{AudioTargets, input, output};
use super::{json_only, named, render};
use crate::commands::deck_authoring::{authoring_text, read_authoring};
use crate::commands::wire::path_value;
use crate::commands::{Context, Done, not_built};
use crate::connect::Link;
use crate::errors::CliError;
use crate::local::device::device_id;
use crate::local::paths::Access;
use crate::output::PlainValue;
use crate::output::Rendered;

pub(super) async fn run(context: &Context<'_>, op: &str, link: Link) -> Result<Done, CliError> {
    match op {
        "list" => list(context, link).await,
        "create" => create(context, link).await,
        "create-activate" => create_activate(context, link).await,
        "audio-starter" => audio_starter(context, link).await,
        "load" => load(context, link).await,
        "export" => export(context, link).await,
        "inspect" => inspect(context, link).await,
        "import" => import(context, link).await,
        _ => {
            link.close();
            Err(not_built(&["deck", "profile", op]))
        }
    }
}

/// One row of `deck profile list`.
#[derive(Debug, Serialize)]
struct ProfileRow {
    serial: String,
    id: String,
    selected: bool,
    pages: usize,
}

/// The `--json` object of `deck profile list`.
#[derive(Debug, Serialize)]
struct ProfileList {
    profiles: Vec<ProfileRow>,
}

/// Appends the rows of one device's authoring state (none when the device
/// is not set up).
fn rows(serial: &str, state: &AuthoringState, out: &mut Vec<ProfileRow>) {
    let Some(collection) = &state.parts().collection else {
        return;
    };
    let selected = collection.parts().selected_profile_id.as_ref();
    for profile in state.parts().profiles.as_slice() {
        let parts = profile.parts();
        out.push(ProfileRow {
            serial: serial.to_owned(),
            id: parts.id.as_str().to_owned(),
            selected: selected == Some(&parts.id),
            pages: parts.layout.parts().pages.as_slice().len(),
        });
    }
}

/// `deck profile list`: with `serial`, `deck.authoring.get {deviceId}`;
/// without, `deck.snapshot` and then `deck.authoring.get {deviceId}` per
/// `supported` device in `devices` order. Rows `{serial, id, selected,
/// pages}` sorted by (`serial`, `id`), the generic list renderer; `--json`
/// prints `{profiles}`.
async fn list(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let mut out = Vec::new();
    if let Some(serial) = context.parsed.str("serial") {
        let request = params::<authoring::Get>(object([("deviceId", device_value(serial)?)]))?;
        let state = link.call::<authoring::Get>(&request).await?;
        rows(serial, &state, &mut out);
    } else {
        let snapshot = link.call::<general::Snapshot>(&NoParams {}).await?;
        for device in snapshot.parts().devices.as_slice() {
            let device = device.parts();
            if !device.supported {
                continue;
            }
            let request = params::<authoring::Get>(object([(
                "deviceId",
                Value::from(device.device_id.as_str()),
            )]))?;
            let state = link.call::<authoring::Get>(&request).await?;
            rows(device.serial.as_str(), &state, &mut out);
        }
    }
    link.close();
    out.sort_by(|first, second| {
        (first.serial.as_str(), first.id.as_str())
            .cmp(&(second.serial.as_str(), second.id.as_str()))
    });
    // The rows' `serial` may be the user's own argument and `id` is
    // daemon-sourced: the human rows sanitise daemon strings only.
    let human = out
        .iter()
        .map(|row| {
            PlainValue::Dict(vec![
                (String::from("serial"), PlainValue::Str(row.serial.clone())), // clone: the rendered row owns its text.
                (
                    String::from("id"),
                    PlainValue::Str(
                        myxstream_ipc::client::sanitise_for_display(&row.id).into_owned(),
                    ),
                ),
                (String::from("selected"), PlainValue::Bool(row.selected)),
                (
                    String::from("pages"),
                    PlainValue::Int(i64::try_from(row.pages).unwrap_or(i64::MAX)),
                ),
            ])
        })
        .collect();
    let human = crate::output::render_generic(&PlainValue::List(human));
    Rendered::new(&ProfileList { profiles: out }, human)
        .map(Done::Result)
        .map_err(CliError::Internal)
}

/// `deck profile create`: `deck.snapshot` (for `catalogRevision`), then
/// `deck.profile.create {deviceId, expectedRevision, name}`.
async fn create(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let parsed = context.parsed;
    let snapshot = link.call::<general::Snapshot>(&NoParams {}).await?;
    let request = params::<profile::Create>(object([
        ("deviceId", device_value(str_arg(parsed, "serial")?)?),
        (
            "expectedRevision",
            Value::from(snapshot.parts().catalog_revision.get()),
        ),
        ("name", Value::from(str_arg(parsed, "name")?)),
    ]))?;
    let result = link.call::<profile::Create>(&request).await;
    link.close();
    json_only(&result?)
}

/// `deck profile create-activate`: `deck.profile.create {deviceId,
/// expectedRevision, name, activate: true}`.
async fn create_activate(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let parsed = context.parsed;
    let request = params::<profile::Create>(object([
        ("deviceId", device_value(str_arg(parsed, "serial")?)?),
        ("expectedRevision", int_arg(parsed, "revision")?),
        ("name", Value::from(str_arg(parsed, "name")?)),
        ("activate", Value::from(true)),
    ]))?;
    let result = link.call::<profile::Create>(&request).await;
    link.close();
    json_only(&result?)
}

/// `deck profile audio-starter`: one `--target` reference.
fn starter_target(reference: &str) -> Result<(String, String, Value), CliError> {
    let parts: Vec<&str> = reference.split(':').collect();
    match parts.as_slice() {
        [kind @ ("input" | "output"), id] if !id.is_empty() => {
            let target = if *kind == "input" {
                input(id)
            } else {
                output(id)
            };
            Ok(((*kind).to_owned(), (*id).to_owned(), target))
        }
        _ => Err(CliError::InvalidValue(String::from(
            "audio starter targets must use input:CHANNEL or output:CHANNEL",
        ))),
    }
}

/// `deck profile audio-starter`: `control.list` on the audio connection,
/// the `--target` checks, then
/// `deck.profile.createAudioStarter {deviceId, expectedRevision, name,
/// targets, step}`, then publish and activate the created profile. The
/// endpoint only constructs the draft; this CLI leaf completes the
/// user-facing create operation.
async fn audio_starter(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let parsed = context.parsed;
    let rows = AudioTargets::read(context).await?;
    let mut seen: Vec<(String, String)> = Vec::new();
    let mut targets = Vec::new();
    for reference in parsed.strs("target") {
        let (kind, id, target) = starter_target(reference)?;
        if seen.iter().any(|(k, i)| *k == kind && *i == id) {
            return Err(CliError::Local(format!(
                "duplicate audio starter target: {reference}"
            )));
        }
        seen.push((kind, id));
        let name = rows.named(&target, reference)?;
        targets.push(Value::Object(object([
            ("name", Value::from(name)),
            ("target", target),
        ])));
    }
    let request = params::<profile::CreateAudioStarter>(object([
        ("deviceId", device_value(str_arg(parsed, "serial")?)?),
        ("expectedRevision", int_arg(parsed, "revision")?),
        ("name", Value::from(str_arg(parsed, "name")?)),
        ("targets", Value::Array(targets)),
        ("step", int_arg(parsed, "step")?),
    ]))?;
    let created = link.call::<profile::CreateAudioStarter>(&request).await?;
    let profile_id = created
        .created
        .profile_id
        .as_ref()
        .ok_or(CliError::Unavailable {
            daemon: myxstream_ipc::client::Daemon::Deck,
            reason: myxstream_ipc::client::Reason::InvalidReply,
        })?;
    let publish = params::<Publish>(object([
        ("deviceId", Value::from(created.head.device_id.as_str())),
        (
            "expectedRevision",
            Value::from(created.head.catalog_revision.get()),
        ),
        ("profileId", Value::from(profile_id.as_str())),
        ("activate", Value::from(true)),
    ]))?;
    let unpublished_profile_id = profile_id.as_str().to_owned();
    let result = link
        .call::<Publish>(&publish)
        .await
        .map_err(|error| match error {
            CliError::Daemon(error) => {
                CliError::Daemon(error.with("unpublishedProfileId", unpublished_profile_id))
            }
            other => other,
        });
    link.close();
    json_only(&result?)
}

/// `deck profile load`: `deck.profile.activate {deviceId, profileId}`.
async fn load(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let parsed = context.parsed;
    let request = params::<profile::Activate>(object([
        ("deviceId", device_value(str_arg(parsed, "serial")?)?),
        ("profileId", Value::from(str_arg(parsed, "profile")?)),
    ]))?;
    let result = link.call::<profile::Activate>(&request).await;
    link.close();
    json_only(&result?)
}

/// `deck profile export`: `deck.backup.exportProfile {deviceId,
/// profileId, path[, source: "committed"][, includeUnsupported: true][,
/// format: "stream_deck"]}`; the interchange export text.
async fn export(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let parsed = context.parsed;
    let mut request = object([
        ("deviceId", device_value(str_arg(parsed, "serial")?)?),
        ("profileId", Value::from(str_arg(parsed, "profile")?)),
        (
            "path",
            path_value(str_arg(parsed, "path")?, Access::Write, context).await?,
        ),
    ]);
    if parsed.flag("published") {
        request.insert(String::from("source"), Value::from("committed"));
    }
    if parsed.flag("include_unsupported") {
        request.insert(String::from("includeUnsupported"), Value::from(true));
    }
    if parsed.str("format") == Some("streamdeck") {
        request.insert(String::from("format"), Value::from("stream_deck"));
    }
    let request = params::<backup::ExportProfile>(request)?;
    let result = link.call::<backup::ExportProfile>(&request).await;
    link.close();
    let result = result?;
    Rendered::new(&result, render::interchange_export(&result.summary))
        .map(Done::Result)
        .map_err(CliError::Internal)
}

/// `deck profile inspect`: `deck.backup.inspectProfile {path}`;
/// the interchange inspect text.
async fn inspect(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let raw = str_arg(context.parsed, "path")?;
    let path = path_value(raw, Access::Read, context).await?;
    let request = params::<backup::InspectProfile>(object([("path", path)]))?;
    let result = link.call::<backup::InspectProfile>(&request).await;
    link.close();
    named(&result?, render::interchange_inspect)
}

/// `deck profile import`: `deck.backup.importProfile {deviceId,
/// expectedRevision, path}`; then, only when the human text is rendered,
/// `deck.authoring.get {deviceId}` ‖ `deck.snapshot` for the authoring
/// projection (the `deck_authoring` helpers). Human:
/// `Imported profile: {created.profileId}` and the authoring text; `--json`
/// prints the `AuthoringResult` and sends no reads (a committed import must
/// not report a failed follow-up read).
async fn import(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let parsed = context.parsed;
    let serial = str_arg(parsed, "serial")?;
    let request = params::<backup::ImportProfile>(object([
        ("deviceId", device_value(serial)?),
        ("expectedRevision", int_arg(parsed, "revision")?),
        (
            "path",
            path_value(str_arg(parsed, "path")?, Access::Read, context).await?,
        ),
    ]))?;
    let result = link.call::<backup::ImportProfile>(&request).await?;
    if context.json() {
        link.close();
        return json_only(&result);
    }
    let reads = read_authoring(&link, device_id(serial)?).await;
    link.close();
    let (state, snapshot) = reads?;
    let imported = result
        .created
        .profile_id
        .as_ref()
        .map_or_else(String::new, |id| {
            myxstream_ipc::client::sanitise_for_display(id.as_str()).into_owned()
        });
    let mut human = format!("Imported profile: {imported}\n");
    if !result.needs_setup_control_ids.is_empty() {
        let ids = result
            .needs_setup_control_ids
            .as_slice()
            .iter()
            .map(myxstream_ipc::types::Id::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(
            human,
            "Switch Profile keys needing a target (up to 500): {ids}"
        );
    }
    human.push_str(&authoring_text(serial, &state, &snapshot)?);
    Rendered::new(&result, human)
        .map(Done::Result)
        .map_err(CliError::Internal)
}
