//! `app list|assign|unassign`.

use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::audio::stream;
use serde_json::json;

use super::{arg, generic, rendered, wire};
use crate::arguments::Parsed;
use crate::connect::Link;
use crate::errors::CliError;
use crate::output::Rendered;

/// `app list`: `stream.list`; the generic list renderer over `streams`;
/// `--json` prints `{revision, streams, truncated}`.
pub(super) async fn list(link: &Link) -> Result<Rendered, CliError> {
    let result = link.call::<stream::List>(&NoParams {}).await?;
    generic(&result, &result.streams)
}

/// `app assign`: `stream.assign {app, channelId}`.
pub(super) async fn assign(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let params = json!({
        "app": arg(parsed, "app")?,
        "channelId": arg(parsed, "channel")?,
    });
    rendered(&wire::send::<stream::Assign>(link, params).await?)
}

/// `app unassign`: `stream.assign {app, channelId: null}`.
pub(super) async fn unassign(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let params = json!({ "app": arg(parsed, "app")?, "channelId": null });
    rendered(&wire::send::<stream::Assign>(link, params).await?)
}
