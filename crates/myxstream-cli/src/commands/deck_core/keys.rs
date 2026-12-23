//! `deck key …` and `deck dial …`.
//!
//! - `key set|clear`, `dial set|clear` edit the **live** page of the live
//!   profile: `deck.snapshot`, then `deck.authoring.liveEdit`.
//! - The authoring forms (`key sequence|profile|application|
//!   info|media|url|file|shortcut|text|command`) validate their
//!   settings in the CLI and send `deck.authoring.edit`
//!   `control.set` with a built-in `ControlSpec`.

use std::collections::HashSet;

use myxstream_actions_builtin::{Settings, ids};
use myxstream_ipc::client::sanitise_for_display;
use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::deck::DeckText;
use myxstream_ipc::dto::deck::authoring::{self, Edit, LiveEdit};
use myxstream_ipc::dto::deck::general;
use myxstream_ipc::dto::deck::layout::NestedControlSpec;
use myxstream_ipc::types::is_forbidden_external;
use serde::Deserialize;
use serde_json::{Map, Value};

use super::request::{self, device as device_value, int_arg, object, params, str_arg};
use super::targets::{AudioTargets, input, mix, output};
use super::{device_row, json_only, native};
use crate::arguments::Parsed;
use crate::commands::{Context, Done, not_built};
use crate::connect::Link;
use crate::errors::CliError;
use crate::number_syntax::parse_int;

pub(super) async fn run(
    context: &Context<'_>,
    words: &[&str],
    link: Link,
) -> Result<Done, CliError> {
    match words {
        ["deck", kind @ ("key" | "dial"), "set"] => live_set(context, kind, link).await,
        ["deck", kind @ ("key" | "dial"), "clear"] => live_clear(context, kind, link).await,
        ["deck", "dial", "inherit-background"] => inherit_background(context, link).await,
        ["deck", "key", "sequence"] => sequence(context, link).await,
        ["deck", "key", form] => authored(context, form, link).await,
        _ => {
            link.close();
            Err(not_built(words))
        }
    }
}

/// The controller of a slot kind.
fn controller(kind: &str) -> &'static str {
    if kind == "dial" { "Encoder" } else { "Keypad" }
}

/// The live profile, live page and `catalogRevision` of `serial`'s device,
/// from `deck.snapshot`.
///
/// # Errors
///
/// The snapshot's failure; `unknown deck serial: <serial>` when the device
/// is unknown, or the no-live-profile message without sending a request.
async fn live_target(link: &Link, serial: &str) -> Result<(String, String, u64), CliError> {
    let snapshot = link.call::<general::Snapshot>(&NoParams {}).await?;
    let device = device_row(snapshot.parts(), serial)?.parts();
    match (&device.live_profile_id, &device.live_page_id) {
        (Some(profile), Some(page)) => Ok((
            profile.as_str().to_owned(),
            page.as_str().to_owned(),
            snapshot.parts().catalog_revision.get(),
        )),
        _ => Err(CliError::Local(DeckText::NothingLive.as_str().to_owned())),
    }
}

/// `deck key set` and `deck dial set`.
async fn live_set(context: &Context<'_>, kind: &str, link: Link) -> Result<Done, CliError> {
    let parsed = context.parsed;
    let step = parsed.float("step");
    if step.is_some_and(|step| !step.is_finite()) {
        return Err(CliError::InvalidValue(String::from(
            "--step must be a finite number.",
        )));
    }
    let serial = str_arg(parsed, "serial")?;
    let action = str_arg(parsed, "action")?;
    let plugin = str_arg(parsed, "plugin")?;
    let mut control = object([
        (
            "action",
            Value::Object(object([
                ("plugin", Value::from(plugin)),
                ("uuid", Value::from(action)),
            ])),
        ),
        ("controller", Value::from(controller(kind))),
    ]);
    if plugin == ids::PROVIDER {
        let title = parsed.str("title").unwrap_or(action);
        control.insert(
            "states".to_owned(),
            Value::Array(vec![Value::Object(object([("title", Value::from(title))]))]),
        );
    }
    let endpoints = [parsed.str("channel_id"), parsed.str("mix_id")];
    if parsed.str("target").is_some() || endpoints.iter().any(Option::is_some) || step.is_some() {
        let mut target = object([(
            "kind",
            parsed.str("target").map_or(Value::Null, Value::from),
        )]);
        for (name, value) in ["channelId", "mixId"].into_iter().zip(endpoints) {
            if let Some(value) = value {
                target.insert(name.to_owned(), Value::from(value));
            }
        }
        let step = step.map_or(0.01, |step| step / 100.0);
        control.insert(
            String::from("settings"),
            Value::Object(object([
                ("target", Value::Object(target)),
                ("step", Value::from(step)),
            ])),
        );
    }
    let (profile, page, revision) = live_target(&link, serial).await?;
    let request = params::<LiveEdit>(object([
        ("deviceId", device_value(serial)?),
        ("expectedRevision", Value::from(revision)),
        (
            "op",
            Value::Object(object([
                ("op", Value::from("control.set")),
                ("profileId", Value::from(profile)),
                ("pageId", Value::from(page)),
                ("kind", Value::from(kind)),
                ("index", int_arg(parsed, "index")?),
                ("control", Value::Object(control)),
            ])),
        ),
    ]))?;
    let result = link.call::<LiveEdit>(&request).await;
    link.close();
    json_only(&result?)
}

/// `deck key clear` and `deck dial clear`: `confirm` is always true.
async fn live_clear(context: &Context<'_>, kind: &str, link: Link) -> Result<Done, CliError> {
    let parsed = context.parsed;
    let serial = str_arg(parsed, "serial")?;
    let (profile, page, revision) = live_target(&link, serial).await?;
    let request = params::<LiveEdit>(object([
        ("deviceId", device_value(serial)?),
        ("expectedRevision", Value::from(revision)),
        (
            "op",
            Value::Object(object([
                ("op", Value::from("control.clear")),
                ("profileId", Value::from(profile)),
                ("pageId", Value::from(page)),
                ("kind", Value::from(kind)),
                ("index", int_arg(parsed, "index")?),
                ("confirm", Value::from(true)),
            ])),
        ),
    ]))?;
    let result = link.call::<LiveEdit>(&request).await;
    link.close();
    json_only(&result?)
}

/// Sends `deck.authoring.edit {deviceId, expectedRevision: --revision, op}`.
async fn edit(parsed: &Parsed, link: Link, op: Map<String, Value>) -> Result<Done, CliError> {
    let request = params::<Edit>(object([
        ("deviceId", device_value(str_arg(parsed, "serial")?)?),
        ("expectedRevision", int_arg(parsed, "revision")?),
        ("op", Value::Object(op)),
    ]))?;
    let result = link.call::<Edit>(&request).await;
    link.close();
    json_only(&result?)
}

/// `deck dial inherit-background`: `control.set_inherit_background`.
async fn inherit_background(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let parsed = context.parsed;
    let op = object([
        ("op", Value::from("control.set_inherit_background")),
        ("profileId", Value::from(str_arg(parsed, "profile")?)),
        ("pageId", Value::from(str_arg(parsed, "page")?)),
        ("kind", Value::from("dial")),
        ("index", int_arg(parsed, "index")?),
        ("inherit", Value::from(parsed.str("state") == Some("on"))),
    ]);
    edit(parsed, link, op).await
}

/// The `control.set` op of an authoring key form: a built-in Keypad
/// control on `profile`/`page` key `index`.
fn control_set(
    parsed: &Parsed,
    action: &str,
    settings: Settings,
    children: Option<Vec<Value>>,
    title: &str,
) -> Result<Map<String, Value>, CliError> {
    let mut control = object([
        (
            "action",
            Value::Object(object([
                ("plugin", Value::from(ids::PROVIDER)),
                ("uuid", Value::from(action)),
            ])),
        ),
        ("controller", Value::from("Keypad")),
        ("settings", Value::Object(settings)),
    ]);
    if let Some(children) = children {
        control.insert(String::from("children"), Value::Array(children));
    }
    control.insert(
        String::from("states"),
        Value::Array(vec![Value::Object(object([
            ("title", Value::from(title)),
            ("fontSize", Value::from(18)),
            ("showTitle", Value::from(true)),
        ]))]),
    );
    Ok(object([
        ("op", Value::from("control.set")),
        ("profileId", Value::from(str_arg(parsed, "profile")?)),
        ("pageId", Value::from(str_arg(parsed, "page")?)),
        ("kind", Value::from("key")),
        ("index", int_arg(parsed, "index")?),
        ("control", Value::Object(control)),
    ]))
}

/// `--title` when truthy (an empty `--title ""` counts as absent).
fn given_title(parsed: &Parsed) -> Option<&str> {
    parsed.str("title").filter(|title| !title.is_empty())
}

/// `value` when non-empty, else `fallback`.
fn or_else<'a>(value: Option<&'a str>, fallback: &'a str) -> &'a str {
    value.filter(|value| !value.is_empty()).unwrap_or(fallback)
}

/// The last component of a path (`pathlib.PurePath(path).name`).
fn path_name(path: &str) -> &str {
    path.split('/')
        .rev()
        .find(|part| !part.is_empty() && *part != ".")
        .unwrap_or("")
}

/// The lower-cased host of an HTTP(S) URL, as the `hostname` of a standard
/// URL split.
fn url_hostname(url: &str) -> Option<String> {
    let url = url.trim_start_matches(|c: char| c <= ' ');
    let (_, rest) = url.split_once(':')?;
    let netloc = rest.strip_prefix("//")?;
    let netloc = netloc.split(['/', '?', '#']).next().unwrap_or_default();
    let hostinfo = netloc.rsplit_once('@').map_or(netloc, |(_, host)| host);
    let hostname = match hostinfo.split_once('[') {
        Some((_, bracketed)) => bracketed.split(']').next().unwrap_or_default(),
        None => hostinfo.split(':').next().unwrap_or_default(),
    };
    if hostname.is_empty() {
        return None;
    }
    // A scoped IPv6 zone keeps its case.
    Some(match hostname.split_once('%') {
        Some((address, zone)) => format!("{}%{zone}", address.to_lowercase()),
        None => hostname.to_lowercase(),
    })
}

/// `operation.replace("-", " ").title()` over the fixed media choices.
fn media_title(operation: &str) -> String {
    operation
        .split('-')
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(chars).collect()
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `"+".join(hotkey.mods + [hotkey.key])` of the canonical shortcut
/// settings.
fn shortcut_title(canonical: &Settings) -> String {
    let hotkey = canonical.get("hotkey");
    let mut parts: Vec<String> = hotkey
        .and_then(|hotkey| hotkey.get("mods"))
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(|modifier| modifier.as_str().unwrap_or_default().to_owned())
        .collect();
    parts.push(
        hotkey
            .and_then(|hotkey| hotkey.get("key"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    );
    parts.join("+")
}

/// Settings as a JSON object.
fn settings<const N: usize>(members: [(&str, Value); N]) -> Settings {
    object(members)
}

/// What an authoring key form sends: the action, the title and the
/// canonical settings.
type Authored = (&'static str, String, Settings);

/// The authoring key forms other than `sequence` (`deck key profile` …
/// `deck key command`): pre-read, settings, native validation, title,
/// `deck.authoring.edit` `control.set`.
async fn authored(context: &Context<'_>, form: &str, link: Link) -> Result<Done, CliError> {
    let parsed = context.parsed;
    let authored = match form {
        "profile" | "application" => pre_read_form(context, form, &link).await?,
        _ => local_form(parsed, form)?,
    };
    let Some((action, title, canonical)) = authored else {
        link.close();
        return Err(not_built(&["deck", "key", form]));
    };
    let op = control_set(parsed, action, canonical, None, &title)?;
    edit(parsed, link, op).await
}

/// The forms that read deckd or audiod first (`profile`,
/// `application`).
async fn pre_read_form(
    context: &Context<'_>,
    form: &str,
    link: &Link,
) -> Result<Option<Authored>, CliError> {
    let parsed = context.parsed;
    let title_arg = given_title(parsed);
    Ok(Some(match form {
        "profile" => {
            let destination = str_arg(parsed, "destination")?;
            let request = params::<authoring::Get>(object([(
                "deviceId",
                device_value(str_arg(parsed, "serial")?)?,
            )]))?;
            let state = link.call::<authoring::Get>(&request).await?;
            let Some(profile) = state
                .parts()
                .profiles
                .as_slice()
                .iter()
                .find(|profile| profile.parts().id.as_str() == destination)
            else {
                let shown = sanitise_for_display(destination);
                return Err(CliError::not_found(
                    "profile",
                    destination,
                    format!("unknown deck profile: {shown}"),
                ));
            };
            let name = profile.parts().name.as_str().to_owned();
            let canonical = native::validate(
                ids::DECK_PROFILE,
                &settings([("profileId", Value::from(destination))]),
            )?;
            let title = title_arg
                .unwrap_or(or_else(Some(&name), destination))
                .to_owned();
            (ids::DECK_PROFILE, title, canonical)
        }
        "application" => application_form(parsed, link, title_arg).await?,
        _ => return Ok(None),
    }))
}

/// The forms without a pre-read (`info` … `command`).
fn local_form(parsed: &Parsed, form: &str) -> Result<Option<Authored>, CliError> {
    let title_arg = given_title(parsed);
    Ok(Some(match form {
        "info" => {
            let metric = str_arg(parsed, "metric")?;
            let input = if metric == "disk" {
                settings([("metric", Value::from(metric)), ("mount", Value::from("/"))])
            } else {
                settings([("metric", Value::from(metric))])
            };
            let canonical = native::validate(ids::SYSTEM_INFO, &input)?;
            let fallback = match metric {
                "cpu" => "CPU",
                "memory" => "Memory",
                "swap" => "Swap",
                "disk" => {
                    return Ok(Some((
                        ids::SYSTEM_INFO,
                        title_arg.map_or_else(|| String::from("Disk /"), str::to_owned),
                        canonical,
                    )));
                }
                "temperature" => "Temp",
                _ => "Battery",
            };
            (
                ids::SYSTEM_INFO,
                title_arg.unwrap_or(fallback).to_owned(),
                canonical,
            )
        }
        "media" => {
            let operation = str_arg(parsed, "operation")?;
            let canonical = native::validate(
                ids::DESKTOP_MEDIA,
                &settings([("operation", Value::from(operation))]),
            )?;
            let title = title_arg.map_or_else(|| media_title(operation), str::to_owned);
            (ids::DESKTOP_MEDIA, title, canonical)
        }
        "url" => url_form(parsed, title_arg)?,
        "file" => {
            let path = str_arg(parsed, "path")?;
            let canonical =
                native::validate(ids::DESKTOP_FILE, &settings([("path", Value::from(path))]))?;
            let title = title_arg.unwrap_or(or_else(Some(path_name(path)), "Open file"));
            (ids::DESKTOP_FILE, title.to_owned(), canonical)
        }
        "shortcut" => {
            let modifiers = parsed.strs("modifier");
            let key = str_arg(parsed, "key")?.to_uppercase();
            if key.is_empty() && modifiers.is_empty() {
                return Err(CliError::Local(String::from(
                    "a hotkey needs a key or a modifier",
                )));
            }
            if modifiers.iter().collect::<HashSet<_>>().len() != modifiers.len() {
                return Err(CliError::Local(String::from(
                    "hotkey modifiers are invalid",
                )));
            }
            let canonical = native::validate(
                ids::DESKTOP_SHORTCUT,
                &settings([
                    ("modifiers", Value::from(modifiers)),
                    ("key", Value::from(key)),
                ]),
            )?;
            let title = title_arg.map_or_else(|| shortcut_title(&canonical), str::to_owned);
            (ids::DESKTOP_SHORTCUT, title, canonical)
        }
        "text" => {
            let canonical = native::validate(
                ids::DESKTOP_TEXT,
                &settings([
                    ("text", Value::from(str_arg(parsed, "text")?)),
                    ("mode", Value::from(str_arg(parsed, "mode")?)),
                    ("pressEnter", Value::from(parsed.flag("press_enter"))),
                ]),
            )?;
            (
                ids::DESKTOP_TEXT,
                title_arg.unwrap_or("Type text").to_owned(),
                canonical,
            )
        }
        "command" => command_form(parsed, title_arg)?,
        _ => return Ok(None),
    }))
}

/// `deck key application`: `deck.listDesktopApplications` first.
async fn application_form(
    parsed: &Parsed,
    link: &Link,
    title_arg: Option<&str>,
) -> Result<Authored, CliError> {
    let desktop_id = str_arg(parsed, "desktop_id")?;
    let applications = link
        .call::<general::ListDesktopApplications>(&NoParams {})
        .await?;
    let Some(row) = applications
        .applications
        .as_slice()
        .iter()
        .find(|row| row.id.as_str() == desktop_id)
    else {
        let label = if desktop_id.chars().any(is_forbidden_external) {
            format!("{desktop_id:?}")
        } else {
            desktop_id.to_owned()
        };
        return Err(CliError::not_found(
            "desktop_application",
            desktop_id,
            format!("unknown desktop application: {label}"),
        ));
    };
    let name = row.name.as_str().to_owned();
    let canonical = native::validate(
        ids::DESKTOP_APPLICATION,
        &settings([("desktopId", Value::from(desktop_id))]),
    )?;
    let fallback = desktop_id.strip_suffix(".desktop").unwrap_or(desktop_id);
    let title = title_arg
        .unwrap_or(or_else(Some(&name), fallback))
        .to_owned();
    Ok((ids::DESKTOP_APPLICATION, title, canonical))
}

/// `deck key url`: the title is the host of the canonical URL.
fn url_form(parsed: &Parsed, title_arg: Option<&str>) -> Result<Authored, CliError> {
    let method = parsed.str("method");
    if (parsed.str("content_type").is_some() || parsed.str("body").is_some())
        && method != Some("post")
    {
        return Err(CliError::Local(String::from(
            "--content-type and --body require --method post",
        )));
    }
    let mut input = settings([("url", Value::from(str_arg(parsed, "url")?))]);
    if let Some(method) = method {
        input.insert("openWith".into(), Value::from("get"));
        input.insert("method".into(), Value::from(method));
        if method == "post" {
            input.insert(
                "contentType".into(),
                Value::from(parsed.str("content_type").unwrap_or("json")),
            );
            input.insert(
                "body".into(),
                Value::from(parsed.str("body").unwrap_or_default()),
            );
        }
    }
    let canonical = native::validate(ids::DESKTOP_URL, &input)?;
    let title = title_arg.map_or_else(
        || {
            canonical
                .get("url")
                .and_then(Value::as_str)
                .and_then(url_hostname)
                .unwrap_or_else(|| String::from("Open website"))
        },
        str::to_owned,
    );
    Ok((ids::DESKTOP_URL, title, canonical))
}

/// `deck key command`: the title is the executable's last component.
fn command_form(parsed: &Parsed, title_arg: Option<&str>) -> Result<Authored, CliError> {
    let executable = str_arg(parsed, "executable")?;
    let canonical = native::validate(
        ids::DESKTOP_COMMAND,
        &settings([
            ("executable", Value::from(executable)),
            (
                "startIn",
                Value::from(parsed.str("start_in").unwrap_or_default()),
            ),
            ("arguments", Value::from(parsed.strs("argument"))),
        ]),
    )?;
    let title = title_arg.unwrap_or(or_else(Some(path_name(executable)), "Run command"));
    Ok((ids::DESKTOP_COMMAND, title.to_owned(), canonical))
}

/// The bound on `--steps-json`.
const MAX_STEPS_JSON_BYTES: usize = 1024 * 1024;

const STEPS_JSON_INVALID: &str = "sequence JSON must be a bounded array of native Keypad steps";

/// `--steps-json` children in the wire `ControlSpec` child form.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StepsShape {
    #[expect(dead_code, reason = "decoded only to apply the wire shape rules")]
    steps: Vec<NestedControlSpec>,
}

/// `deck key sequence --steps-json`: the size bound, strict JSON, the
/// wire child form, then the Multi Action rules.
fn steps_json(text: &str) -> Result<Vec<Value>, CliError> {
    if text.len() > MAX_STEPS_JSON_BYTES {
        return Err(CliError::InvalidValue(String::from(
            "sequence JSON exceeds the bounded input limit",
        )));
    }
    let invalid = || CliError::InvalidValue(String::from(STEPS_JSON_INVALID));
    let Ok(Value::Array(children)) = serde_json::from_str::<Value>(text) else {
        return Err(invalid());
    };
    // The wire child form, admitted as deckd admits it (non-finite numbers
    // and unsafe integers included).
    // clone: the shape check consumes its own copy of the children.
    let shape = object([("steps", Value::Array(children.clone()))]);
    if request::decode::<StepsShape>("deck.authoring.edit", shape).is_err() {
        return Err(invalid());
    }
    if !native::sequence_children_valid(&children)? {
        return Err(invalid());
    }
    Ok(children)
}

/// One built child of a `--step` sequence.
fn step_child(action: &str, settings: Value, title: &str) -> Value {
    Value::Object(object([
        (
            "action",
            Value::Object(object([
                ("plugin", Value::from(ids::PROVIDER)),
                ("uuid", Value::from(action)),
            ])),
        ),
        ("controller", Value::from("Keypad")),
        ("settings", settings),
        (
            "states",
            Value::Array(vec![Value::Object(object([
                ("title", Value::from(title)),
                ("showTitle", Value::from(true)),
            ]))]),
        ),
    ]))
}

/// `deck key sequence --step` tokens, against audiod's rows.
fn step_children(rows: &AudioTargets, tokens: &[&str]) -> Result<Vec<Value>, CliError> {
    let mut children = Vec::new();
    for token in tokens {
        let parts: Vec<&str> = token.split(':').collect();
        let child = match parts.as_slice() {
            ["wait", milliseconds] => {
                let Some(milliseconds) = parse_int(milliseconds) else {
                    return Err(CliError::InvalidValue(String::from(
                        "sequence waits must use wait:MILLISECONDS",
                    )));
                };
                step_child(
                    ids::WORKFLOW_WAIT,
                    Value::Object(object([("milliseconds", request::int(&milliseconds))])),
                    "Wait",
                )
            }
            ["mute", rest @ ..] if matches!(rest.len(), 2 | 3) => {
                let target = match rest {
                    [kind @ ("input" | "output"), id] if !id.is_empty() => {
                        if *kind == "input" {
                            input(id)
                        } else {
                            output(id)
                        }
                    }
                    ["mix", channel, mix_id] if !channel.is_empty() && !mix_id.is_empty() => {
                        mix(channel, mix_id)
                    }
                    _ => {
                        return Err(CliError::InvalidValue(String::from(
                            "sequence mute steps must use mute:input:CHANNEL, mute:output:MIX, or mute:mix:CHANNEL:MIX",
                        )));
                    }
                };
                let reference = token.strip_prefix("mute:").unwrap_or(token);
                let name = rows.named(&target, reference)?.to_owned();
                step_child(
                    ids::AUDIO_MUTE,
                    Value::Object(object([
                        ("target", target),
                        ("step", Value::from(0.01)),
                        ("behaviour", Value::from("toggle")),
                    ])),
                    &name,
                )
            }
            _ => {
                return Err(CliError::InvalidValue(String::from(
                    "sequence steps must use mute:KIND:ID, mute:mix:CHANNEL:MIX, or wait:MILLISECONDS",
                )));
            }
        };
        children.push(child);
    }
    if !native::sequence_children_valid(&children)? {
        return Err(CliError::InvalidValue(String::from(
            "sequence must contain 1-32 valid steps and at most 30000 ms total wait",
        )));
    }
    Ok(children)
}

/// `deck key sequence`: children from `--steps-json` (no pre-read) or
/// `--step` (after `control.list` on the audio connection), the sequence
/// settings validated natively, then `deck.authoring.edit` `control.set`.
async fn sequence(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let parsed = context.parsed;
    let children = if let Some(text) = parsed.str("steps_json") {
        steps_json(text)?
    } else {
        let rows = AudioTargets::read(context).await?;
        step_children(&rows, &parsed.strs("step"))?
    };
    let canonical = native::validate(
        ids::WORKFLOW_SEQUENCE,
        &settings([
            (
                "failurePolicy",
                Value::from(parsed.str("failure").unwrap_or("stop")),
            ),
            ("stepTimeoutMs", int_arg(parsed, "timeout_ms")?),
            (
                "secondPress",
                Value::from(parsed.str("second_press").unwrap_or("ignore")),
            ),
        ]),
    )?;
    let title = str_arg(parsed, "title")?;
    let op = control_set(
        parsed,
        ids::WORKFLOW_SEQUENCE,
        canonical,
        Some(children),
        title,
    )?;
    edit(parsed, link, op).await
}

#[cfg(test)]
mod tests;
