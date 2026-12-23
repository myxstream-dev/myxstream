//! `deck authoring …`, `deck draft …`, `deck live edit`, `deck published …`
//! and `deck context …`.

use myxstream_ipc::client::Method;
use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::deck::authoring::{
    self, AuthoringState, Edit, GetParams, Initialize, LiveEdit, Publish,
};
use myxstream_ipc::dto::deck::common::DeviceId;
use myxstream_ipc::dto::deck::device::{DeviceParams, GetContext};
use myxstream_ipc::dto::deck::general::{self, DeckSnapshot};
use myxstream_ipc::dto::deck::profile::{
    Activate, AddContextRule, Create, CreateAudioStarter, Delete, Duplicate, Move, Navigate,
    PreviewDelete, RemoveContextRule, Rename, SetContextEnabled, SetDefault, UpdateContextRule,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use super::projection::{AuthoringProjection, ContextProjection};
use super::wire::{admit, object, required_int, required_str};
use super::{Context, Done, render, rendered, serial_device_id, silent};
use crate::connect::Link;
use crate::errors::CliError;
use crate::local::params;
use crate::output::PlainValue;

pub(super) async fn run(
    context: &Context<'_>,
    words: &[&str],
    link: Link,
) -> Result<Done, CliError> {
    match words {
        ["authoring", "init"] => authoring_init(context, link).await,
        ["authoring", "show"] => authoring_show(context, link).await,
        ["draft", "edit"] => draft_edit(context, link).await,
        ["draft", "undo"] => draft_history(context, link, "draft.undo").await,
        ["draft", "redo"] => draft_history(context, link, "draft.redo").await,
        ["draft", "discard"] => draft_history(context, link, "draft.discard").await,
        ["draft", "reflow"] => draft_history(context, link, "draft.reflow").await,
        ["draft", "publish"] => draft_publish(context, link).await,
        ["live", "edit"] => live_edit(context, link).await,
        ["published", "select"] => published_select(context, link).await,
        ["published", "page"] => published_page(context, link).await,
        ["context", "show"] => context_show(context, link).await,
        ["context", "enable"] => context_enabled(context, link, true).await,
        ["context", "disable"] => context_enabled(context, link, false).await,
        ["context", "default"] => context_default(context, link).await,
        ["context", "rule", "add"] => rule_add(context, link).await,
        ["context", "rule", "update"] => rule_update(context, link).await,
        ["context", "rule", "remove"] => rule_remove(context, link).await,
        _ => {
            link.close();
            Err(super::unknown_leaf(words))
        }
    }
}

/// The CLI's `serial` and its derived `deviceId`.
fn device<'a>(context: &'a Context<'_>) -> Result<(&'a str, DeviceId), CliError> {
    let serial = required_str(context, "serial")?;
    Ok((serial, serial_device_id(serial)?))
}

/// `{deviceId, expectedRevision: --revision}` plus `members`.
fn revisioned<const N: usize>(
    context: &Context<'_>,
    members: [(&str, Value); N],
) -> Result<Map<String, Value>, CliError> {
    let (_, device_id) = device(context)?;
    let mut params = object([
        ("deviceId", Value::from(device_id.as_str())),
        ("expectedRevision", required_int(context, "revision")?),
    ]);
    params.extend(object(members));
    Ok(params)
}

/// Sends one SILENT request built from `params`.
async fn send_silent<M: Method>(link: Link, params: Map<String, Value>) -> Result<Done, CliError>
where
    M::Params: DeserializeOwned,
    M::Result: Serialize,
{
    let params = admit::<M>(params)?;
    silent(link.call::<M>(&params).await, link)
}

/// `deck.authoring.get {deviceId}` ‖ `deck.snapshot`, pipelined.
pub(in crate::commands) async fn read_authoring(
    link: &Link,
    device_id: DeviceId,
) -> Result<(AuthoringState, DeckSnapshot), CliError> {
    let get = link
        .send::<authoring::Get>(&GetParams {
            device_id,
            profile_ids: None,
        })
        .await?;
    let snapshot = link.send::<general::Snapshot>(&NoParams {}).await?;
    // Drive both pipelined calls to completion before propagating either
    // error. Otherwise an early `authoring.get` error can close the link
    // before the queued snapshot has reached deckd.
    let (state, snapshot) = tokio::join!(link.reply(get), link.reply(snapshot));
    let state = state?;
    let snapshot = snapshot?;
    Ok((state, snapshot))
}

/// The authoring text over the authoring projection of `state` and `snapshot`.
pub(in crate::commands) fn authoring_text(
    serial: &str,
    state: &AuthoringState,
    snapshot: &DeckSnapshot,
) -> Result<String, CliError> {
    let projection = AuthoringProjection::new(serial, state, snapshot);
    let value = PlainValue::from_daemon_dto(&projection).map_err(CliError::Internal)?;
    let mut shown = render::authoring(&value);
    if let Some(device) = snapshot
        .parts()
        .devices
        .as_slice()
        .iter()
        .find(|device| device.parts().device_id == state.parts().device_id)
    {
        for issue in device.parts().stored_issues.as_slice() {
            stored_issue_line(&mut shown, issue);
        }
        let more = device.parts().more_stored_issues.get();
        if more > 0 {
            use std::fmt::Write as _;
            let _ = write!(shown, "\n{more} more invalid records");
        }
    }
    Ok(shown)
}

fn stored_issue_line(text: &mut String, issue: &myxstream_ipc::dto::deck::common::StoredIssue) {
    use std::fmt::Write as _;
    let _ = write!(
        text,
        "\nInvalid {} at {} ({})",
        issue.level.label(),
        issue.path.as_str(),
        issue.reason.token()
    );
}

/// `deck authoring init`: `deck.authoring.initialize {deviceId,
/// expectedRevision}`, then the authoring projection's reads; the authoring text;
/// `--json` prints the `AuthoringResult`.
async fn authoring_init(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let (serial, device_id) = device(context)?;
    let params = admit::<Initialize>(revisioned(context, [])?)?;
    let result = link.call::<Initialize>(&params).await?;
    let reads = read_authoring(&link, device_id).await;
    link.close();
    let (state, snapshot) = reads?;
    rendered(&result, authoring_text(serial, &state, &snapshot)?)
}

/// `deck authoring show`: `deck.authoring.get {deviceId}` ‖
/// `deck.snapshot`; the authoring text; `--json` prints the `AuthoringState`.
async fn authoring_show(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let (serial, device_id) = device(context)?;
    let reads = read_authoring(&link, device_id).await;
    link.close();
    let (state, snapshot) = reads?;
    rendered(&state, authoring_text(serial, &state, &snapshot)?)
}

/// `deck draft publish`: `deck.authoring.publish {deviceId,
/// expectedRevision, profileId[, activate: true]}`, then the authoring
/// projection's reads; the authoring text; `--json` prints the `AuthoringResult`.
async fn draft_publish(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let (serial, device_id) = device(context)?;
    let mut members = revisioned(
        context,
        [("profileId", Value::from(required_str(context, "profile")?))],
    )?;
    if context.parsed.flag("activate") {
        members.insert(String::from("activate"), Value::from(true));
    }
    let params = admit::<Publish>(members)?;
    let result = link.call::<Publish>(&params).await?;
    let reads = read_authoring(&link, device_id).await;
    link.close();
    let (state, snapshot) = reads?;
    rendered(&result, authoring_text(serial, &state, &snapshot)?)
}

/// `deck draft undo|redo|discard|reflow`: `deck.authoring.edit {deviceId,
/// expectedRevision, op: {op, profileId}}`; SILENT.
async fn draft_history(context: &Context<'_>, link: Link, op: &str) -> Result<Done, CliError> {
    let operation = object([
        ("op", Value::from(op)),
        ("profileId", Value::from(required_str(context, "profile")?)),
    ]);
    send_silent::<Edit>(
        link,
        revisioned(context, [("op", Value::Object(operation))])?,
    )
    .await
}

/// The `--params` / `--params-file` object (read after connecting;
/// the file is read off the async thread).
async fn draft_params(context: &Context<'_>) -> Result<Map<String, Value>, CliError> {
    if let Some(text) = context.parsed.str("params") {
        return params::from_text(text);
    }
    let file = required_str(context, "params_file")?.to_owned();
    tokio::task::spawn_blocking(move || params::from_file(&file))
        .await
        .map_err(|error| CliError::Internal(format!("params file reader: {error}")))?
}

/// The operation renames; every other name is kept.
fn op_name(operation: &str) -> &str {
    match operation {
        "page.appearance.set" => "page.set_appearance",
        "page.appearance.clear" => "page.clear_appearance",
        "control.background.inherit" => "control.set_inherit_background",
        other => other,
    }
}

/// The `op` object: `params` with its `op` member set to `name` (a `--params`
/// member called `op` is replaced).
fn op_object(name: &str, params: Map<String, Value>) -> Value {
    let mut op = object([("op", Value::from(name))]);
    op.extend(params.into_iter().filter(|(key, _)| key != "op"));
    Value::Object(op)
}

/// `params` plus `deviceId` and `expectedRevision`, the params of a mapped
/// `deck.profile.*` method. The CLI's own members replace
/// `--params` members of the same name.
fn mapped(
    context: &Context<'_>,
    mut params: Map<String, Value>,
) -> Result<Map<String, Value>, CliError> {
    params.extend(revisioned(context, [])?);
    Ok(params)
}

/// `deck draft edit`: the renamed operation as the
/// `op` of `deck.authoring.edit`, or the mapped `deck.profile.*` method;
/// SILENT.
async fn draft_edit(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let operation = required_str(context, "operation")?;
    let params = draft_params(context).await?;
    match operation {
        "profile.create" => send_silent::<Create>(link, mapped(context, params)?).await,
        "profile.create_activate" => {
            let mut params = mapped(context, params)?;
            params.insert(String::from("activate"), Value::from(true));
            send_silent::<Create>(link, params).await
        }
        "profile.audio_starter" => {
            send_silent::<CreateAudioStarter>(link, mapped(context, params)?).await
        }
        "profile.duplicate" => send_silent::<Duplicate>(link, mapped(context, params)?).await,
        "profile.rename" => send_silent::<Rename>(link, mapped(context, params)?).await,
        "profile.move" => send_silent::<Move>(link, mapped(context, params)?).await,
        "profile.remove" => profile_remove(context, link, &params).await,
        "context.enable" => send_silent::<SetContextEnabled>(link, mapped(context, params)?).await,
        "context.default" => send_silent::<SetDefault>(link, mapped(context, params)?).await,
        "context.rule.add" => send_silent::<AddContextRule>(link, mapped(context, params)?).await,
        "context.rule.update" => {
            send_silent::<UpdateContextRule>(link, mapped(context, params)?).await
        }
        "context.rule.remove" => {
            send_silent::<RemoveContextRule>(link, mapped(context, params)?).await
        }
        other => {
            let op = op_object(op_name(other), params);
            send_silent::<Edit>(link, revisioned(context, [("op", op)])?).await
        }
    }
}

/// `profile.remove`: `deck.profile.previewDelete {deviceId,
/// profileId}`, then `deck.profile.delete {deviceId, expectedRevision,
/// profileId, impactToken: <the preview's>, confirm}`; `confirm` is the
/// `--params` member (absent is `false`); a `--params` `impactToken` is
/// ignored.
async fn profile_remove(
    context: &Context<'_>,
    link: Link,
    params: &Map<String, Value>,
) -> Result<Done, CliError> {
    let (_, device_id) = device(context)?;
    let mut preview = object([("deviceId", Value::from(device_id.as_str()))]);
    if let Some(profile_id) = params.get("profileId") {
        // clone: the same profile id goes into both requests.
        preview.insert(String::from("profileId"), profile_id.clone());
    }
    let preview_params = admit::<PreviewDelete>(preview)?;
    // Both requests are admitted before the first is sent; the preview's
    // profile id and impact token replace the placeholders.
    let mut delete = admit::<Delete>(revisioned(
        context,
        [
            ("profileId", Value::from(preview_params.profile_id.as_str())),
            ("impactToken", Value::from("0".repeat(64))),
            // clone: the member is copied into the request.
            (
                "confirm",
                params.get("confirm").cloned().unwrap_or(Value::from(false)),
            ),
        ],
    )?)?;
    let previewed = link
        .call::<PreviewDelete>(&preview_params)
        .await?
        .into_parts();
    delete.profile_id = previewed.profile_id;
    delete.impact_token = previewed.impact_token;
    silent(link.call::<Delete>(&delete).await, link)
}

/// `deck live edit`: `deck.authoring.liveEdit {deviceId,
/// expectedRevision, op}`, the `op` built as for `deck draft edit` but only
/// with the renames (no method mapping: a live edit never becomes
/// a profile or context mutation); deckd's union admits only its Live rows.
/// SILENT.
async fn live_edit(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let operation = required_str(context, "operation")?;
    let params = draft_params(context).await?;
    let op = op_object(op_name(operation), params);
    send_silent::<LiveEdit>(link, revisioned(context, [("op", op)])?).await
}

/// `deck published select`: `deck.profile.activate {deviceId, profileId,
/// expectedRevision[, pageId]}`; SILENT.
async fn published_select(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let mut members = revisioned(
        context,
        [("profileId", Value::from(required_str(context, "profile")?))],
    )?;
    if let Some(page) = context.parsed.str("page") {
        members.insert(String::from("pageId"), Value::from(page));
    }
    send_silent::<Activate>(link, members).await
}

/// `deck published page`: `deck.profile.navigate {deviceId, pageId,
/// expectedRevision}`; SILENT.
async fn published_page(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let members = revisioned(
        context,
        [("pageId", Value::from(required_str(context, "page")?))],
    )?;
    send_silent::<Navigate>(link, members).await
}

/// `deck context show`: `deck.authoring.get` ‖ `deck.context.get`;
/// the context text in plain mode and the context projection with `--json`.
async fn context_show(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let (serial, device_id) = device(context)?;
    let get = link
        .send::<authoring::Get>(&GetParams {
            device_id: device_id.clone(), // clone: both pipelined requests own the device id.
            profile_ids: None,
        })
        .await?;
    let observe = link.send::<GetContext>(&DeviceParams { device_id }).await?;
    let (state, observation) = tokio::join!(link.reply(get), link.reply(observe));
    link.close();
    let state = state?;
    let observation = observation?;
    let projection = ContextProjection::new(serial, &state, &observation);
    let value = PlainValue::from_daemon_dto(&projection).map_err(CliError::Internal)?;
    let mut shown = render::context(&value);
    if let Some(collection) = &state.parts().collection {
        let policy = collection.parts().context.parts();
        for issue in policy.invalid_default.iter().chain(
            policy
                .rules
                .as_slice()
                .iter()
                .filter_map(|rule| rule.invalid.as_ref()),
        ) {
            stored_issue_line(&mut shown, issue);
        }
    }
    rendered(&projection, shown)
}

/// `deck context enable|disable`: `deck.profile.setContextEnabled
/// {deviceId, expectedRevision, enabled}`; SILENT.
async fn context_enabled(
    context: &Context<'_>,
    link: Link,
    enabled: bool,
) -> Result<Done, CliError> {
    let members = revisioned(context, [("enabled", Value::from(enabled))])?;
    send_silent::<SetContextEnabled>(link, members).await
}

/// `deck context default`: `deck.profile.setDefault {deviceId,
/// expectedRevision, profileId}`. `none` (any case) is refused locally after
/// connecting: a deck with profiles always has a default. SILENT.
async fn context_default(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let profile = required_str(context, "profile")?;
    // The comparison is a case-folded match of `none`. Only ASCII letters
    // case-fold to `n`, `o` and `e`, so an ASCII case-insensitive comparison
    // is the same test.
    if profile.eq_ignore_ascii_case("none") {
        link.close();
        return Err(CliError::Local(String::from(
            "A deck with profiles needs a default profile.",
        )));
    }
    let members = revisioned(context, [("profileId", Value::from(profile))])?;
    send_silent::<SetDefault>(link, members).await
}

/// The members a context rule takes from the CLI: `name`, `enabled` (not
/// `--disabled`), `priority`, `applicationClass`, `workspace` (`null`
/// without `--workspace`), `profileId`.
fn rule_members(
    context: &Context<'_>,
    name: &str,
    profile: &str,
) -> Result<Map<String, Value>, CliError> {
    Ok(object([
        ("name", Value::from(name)),
        ("enabled", Value::from(!context.parsed.flag("disabled"))),
        ("priority", required_int(context, "priority")?),
        (
            "applicationClass",
            Value::from(required_str(context, "application_class")?),
        ),
        (
            "workspace",
            context
                .parsed
                .str("workspace")
                .map_or(Value::Null, Value::from),
        ),
        ("profileId", Value::from(profile)),
    ]))
}

/// `deck context rule add`: `deck.profile.addContextRule {deviceId,
/// expectedRevision, rule}`; SILENT; `--json` carries `created.ruleId`.
async fn rule_add(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let rule = rule_members(
        context,
        required_str(context, "name")?,
        required_str(context, "profile")?,
    )?;
    let members = revisioned(context, [("rule", Value::Object(rule))])?;
    send_silent::<AddContextRule>(link, members).await
}

/// `deck context rule update`: `deck.profile.updateContextRule {deviceId,
/// expectedRevision, rule: {id, …}}`; SILENT.
async fn rule_update(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let mut rule = object([("id", Value::from(required_str(context, "rule")?))]);
    rule.extend(rule_members(
        context,
        required_str(context, "name")?,
        required_str(context, "profile")?,
    )?);
    let members = revisioned(context, [("rule", Value::Object(rule))])?;
    send_silent::<UpdateContextRule>(link, members).await
}

/// `deck context rule remove`: `deck.profile.removeContextRule {deviceId,
/// expectedRevision, ruleId}`; SILENT.
async fn rule_remove(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let members = revisioned(
        context,
        [("ruleId", Value::from(required_str(context, "rule")?))],
    )?;
    send_silent::<RemoveContextRule>(link, members).await
}
