//! `profile list|save|load|rename|delete`.

use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::audio::profile;
use serde_json::json;

use super::{arg, generic, rendered, wire};
use crate::arguments::Parsed;
use crate::connect::Link;
use crate::errors::CliError;
use crate::local::slug::id_or_slug;
use crate::output::Rendered;

/// `profile list`: `profile.list`; the generic list renderer over
/// `profiles`; `--json` prints `{revision, activeProfileId, profiles}`.
pub(super) async fn list(link: &Link) -> Result<Rendered, CliError> {
    let result = link.call::<profile::List>(&NoParams {}).await?;
    generic(&result, &result.profiles)
}

/// `profile save`: `profile.save {id, name}`, `id` = `--id` or the slug
/// of the name.
pub(super) async fn save(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let name = arg(parsed, "name")?;
    let params = json!({ "id": id_or_slug(parsed.str("id"), name), "name": name });
    rendered(&wire::send::<profile::Save>(link, params).await?)
}

/// `profile load`: `profile.load {id}`.
pub(super) async fn load(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let params = json!({ "id": arg(parsed, "id")? });
    rendered(&wire::send::<profile::Load>(link, params).await?)
}

/// `profile rename`: `profile.rename {id, name}`.
pub(super) async fn rename(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let params = json!({ "id": arg(parsed, "id")?, "name": arg(parsed, "name")? });
    rendered(&wire::send::<profile::Rename>(link, params).await?)
}

/// `profile delete`: `profile.remove {id}`.
pub(super) async fn delete(parsed: &Parsed, link: &Link) -> Result<Rendered, CliError> {
    let params = json!({ "id": arg(parsed, "id")? });
    rendered(&wire::send::<profile::Remove>(link, params).await?)
}
