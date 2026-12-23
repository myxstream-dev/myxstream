//! `deck page appearance …`, `deck unplaced …` and `deck history …`.

use myxstream_ipc::dto::deck::asset;
use myxstream_ipc::dto::deck::authoring::{self, Edit};
use serde_json::{Map, Value};

use super::request::{device as device_value, int_arg, object, params, str_arg};
use super::{json_only, named, render};
use crate::arguments::Parsed;
use crate::commands::wire::path_value;
use crate::commands::{Context, Done, not_built};
use crate::connect::Link;
use crate::errors::CliError;
use crate::local::paths::Access;

pub(super) async fn run(
    context: &Context<'_>,
    words: &[&str],
    link: Link,
) -> Result<Done, CliError> {
    let parsed = context.parsed;
    match words {
        ["deck", "page", "appearance", "set"] => appearance_set(context, link).await,
        ["deck", "page", "appearance", "clear"] => {
            let op = object([
                ("op", Value::from("page.clear_appearance")),
                ("profileId", Value::from(str_arg(parsed, "profile")?)),
                ("pageId", Value::from(str_arg(parsed, "page")?)),
                ("target", surface(parsed)?),
            ]);
            edit(parsed, link, op).await
        }
        ["deck", "unplaced", "list"] => {
            let profile = str_arg(parsed, "profile")?;
            let state = read_profile(parsed, &link).await;
            link.close();
            named(&state?, |value| render::unplaced(value, profile))
        }
        ["deck", "unplaced", "place"] => {
            let op = object([
                ("op", Value::from("control.move")),
                ("profileId", Value::from(str_arg(parsed, "profile")?)),
                ("controlId", Value::from(str_arg(parsed, "control")?)),
                ("pageId", Value::from(str_arg(parsed, "page")?)),
                ("kind", Value::from(str_arg(parsed, "kind")?)),
                ("index", int_arg(parsed, "index")?),
            ]);
            edit(parsed, link, op).await
        }
        ["deck", "unplaced", "remove"] => {
            let op = object([
                ("op", Value::from("unplaced.remove")),
                ("profileId", Value::from(str_arg(parsed, "profile")?)),
                ("controlId", Value::from(str_arg(parsed, "control")?)),
                ("confirm", Value::from(parsed.flag("confirm"))),
            ]);
            edit(parsed, link, op).await
        }
        ["deck", "history", "list"] => {
            let state = read_profile(parsed, &link).await;
            link.close();
            named(&state?, render::history)
        }
        ["deck", "history", "restore"] => {
            let op = object([
                ("op", Value::from("draft.restore")),
                ("profileId", Value::from(str_arg(parsed, "profile")?)),
                ("historyId", Value::from(str_arg(parsed, "history_id")?)),
                ("confirm", Value::from(parsed.flag("confirm"))),
            ]);
            let result = submit_edit(parsed, link, op).await?;
            if result.changed {
                json_only(&result)
            } else {
                crate::output::Rendered::new(&result, "No change.".to_owned())
                    .map(Done::Always)
                    .map_err(CliError::Internal)
            }
        }
        _ => {
            link.close();
            Err(not_built(words))
        }
    }
}

/// The page surface: the CLI choice `touchStrip` is the wire value
/// `touch_strip`; `keys` is unchanged.
fn surface(parsed: &Parsed) -> Result<Value, CliError> {
    Ok(Value::from(match str_arg(parsed, "target")? {
        "touchStrip" => "touch_strip",
        other => other,
    }))
}

/// `deck.authoring.get {deviceId, profileIds: [profile]}`.
async fn read_profile(parsed: &Parsed, link: &Link) -> Result<authoring::AuthoringState, CliError> {
    let request = params::<authoring::Get>(object([
        ("deviceId", device_value(str_arg(parsed, "serial")?)?),
        (
            "profileIds",
            Value::Array(vec![Value::from(str_arg(parsed, "profile")?)]),
        ),
    ]))?;
    link.call::<authoring::Get>(&request).await
}

/// Sends `deck.authoring.edit {deviceId, expectedRevision: --revision, op}`.
async fn edit(parsed: &Parsed, link: Link, op: Map<String, Value>) -> Result<Done, CliError> {
    json_only(&submit_edit(parsed, link, op).await?)
}

async fn submit_edit(
    parsed: &Parsed,
    link: Link,
    op: Map<String, Value>,
) -> Result<myxstream_ipc::dto::deck::authoring::AuthoringResult, CliError> {
    let request = params::<Edit>(object([
        ("deviceId", device_value(str_arg(parsed, "serial")?)?),
        ("expectedRevision", int_arg(parsed, "revision")?),
        ("op", Value::Object(op)),
    ]))?;
    let result = link.call::<Edit>(&request).await;
    link.close();
    result
}

/// `deck page appearance set`: `--source` (touch strip only) is the
/// whole appearance; otherwise `{fit, background[, asset]}`, the asset from
/// `--image` (imported first with `deck.asset.import`) or `--asset` when
/// truthy.
async fn appearance_set(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let parsed = context.parsed;
    let source = parsed.str("source");
    if source.is_some() && parsed.str("target") == Some("keys") {
        return Err(CliError::Local(String::from(
            "--source only applies to the touchStrip target",
        )));
    }
    let appearance = if let Some(source) = source {
        object([("sourceId", Value::from(source))])
    } else {
        let asset = if let Some(image) = parsed.str("image") {
            let path = path_value(image, Access::Read, context).await?;
            let request = params::<asset::Import>(object([("path", path)]))?;
            let imported = link.call::<asset::Import>(&request).await?;
            Some(imported.asset.parts().asset.as_str().to_owned())
        } else {
            parsed.str("asset").map(str::to_owned)
        };
        let mut appearance = object([
            ("fit", Value::from(parsed.str("fit").unwrap_or("fill"))),
            (
                "background",
                page_colour_value(str_arg(parsed, "background")?)?,
            ),
        ]);
        if let Some(asset) = asset.filter(|asset| !asset.is_empty()) {
            appearance.insert(String::from("asset"), Value::from(asset));
        }
        appearance
    };
    let op = object([
        ("op", Value::from("page.set_appearance")),
        ("profileId", Value::from(str_arg(parsed, "profile")?)),
        ("pageId", Value::from(str_arg(parsed, "page")?)),
        ("target", surface(parsed)?),
        ("appearance", Value::Object(appearance)),
    ]);
    edit(parsed, link, op).await
}

fn page_colour_value(value: &str) -> Result<Value, CliError> {
    if let Some(role) = myxstream_core::values::DeckColourRole::parse(value) {
        return Ok(Value::Object(object([(
            "role",
            Value::from(role.as_str()),
        )])));
    }
    myxstream_core::values::HexColor::parse(value)
        .map(|colour| Value::from(colour.to_string()))
        .map_err(|_| {
            CliError::InvalidValue(String::from(
                "--background must be #RRGGBB or a deck colour role name",
            ))
        })
}
