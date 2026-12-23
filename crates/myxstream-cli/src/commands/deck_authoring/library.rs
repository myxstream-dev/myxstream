//! `deck asset import` and `deck icon …`.

use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::deck::asset::{
    Icon, IconList, IconListParams, IconListParts, Import, PackImport, PackList, PackRemove,
};
use myxstream_ipc::types::{Count, Revision};
use serde::Serialize;
use serde_json::Value;

use super::wire::{admit, object, path, required_str};
use super::{Context, Done, render, rendered};
use crate::connect::Link;
use crate::errors::CliError;
use crate::local::paths::Access;
use crate::output::PlainValue;

pub(super) async fn run(
    context: &Context<'_>,
    words: &[&str],
    link: Link,
) -> Result<Done, CliError> {
    match words {
        ["asset", "import"] => asset_import(context, link).await,
        ["icon", "list"] => icon_list(link).await,
        ["icon", "import"] => icon_import(context, link).await,
        ["icon", "packs"] => icon_packs(link).await,
        ["icon", "remove"] => icon_remove(context, link).await,
        _ => {
            link.close();
            Err(super::unknown_leaf(words))
        }
    }
}

/// `deck asset import`: `deck.asset.import {path}`; the asset text; `--json`
/// prints `{revision, asset}`.
async fn asset_import(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let params = admit::<Import>(object([(
        "path",
        path(context, "path", Access::Read).await?,
    )]))?;
    let result = link.call::<Import>(&params).await;
    link.close();
    let result = result?;
    let info = PlainValue::from_daemon_dto(&result.asset).map_err(CliError::Internal)?;
    rendered(&result, render::asset(&info))
}

/// What `deck icon list --json` prints: every page's icons concatenated,
/// `revision` and `total` of the last page.
#[derive(Debug, Serialize)]
struct IconCatalogue {
    revision: Revision,
    total: Count,
    icons: Vec<Icon>,
}

/// `deck icon list`: `deck.iconPack.list`, then `deck.icon.list {offset}`
/// from 0 (default limit, no previews) until `nextOffset` is null;
/// the icons text. The walk is bounded by the pages' `total`:
/// a `nextOffset` that does not advance or lies past `total`,
/// or more icons than `total`, is an invalid reply.
async fn icon_list(link: Link) -> Result<Done, CliError> {
    let walk = async {
        let packs = link.call::<PackList>(&NoParams {}).await?;
        let mut offset = Count::default();
        let mut icons = Vec::new();
        loop {
            let params = IconListParams::new(IconListParts {
                offset: Some(offset),
                ..IconListParts::default()
            })
            .map_err(|error| CliError::Internal(error.to_string()))?;
            let page = link.call::<IconList>(&params).await?.into_parts();
            icons.extend(page.icons.into_vec());
            let within_total =
                u64::try_from(icons.len()).is_ok_and(|count| count <= page.total.get());
            match page.next_offset {
                _ if !within_total => return Err(invalid_reply()),
                None => {
                    let catalogue = IconCatalogue {
                        revision: page.revision,
                        total: page.total,
                        icons,
                    };
                    return Ok((packs, catalogue));
                }
                Some(next) if next > offset && next <= page.total => offset = next,
                Some(_) => return Err(invalid_reply()),
            }
        }
    };
    let walked = walk.await;
    link.close();
    let (packs, catalogue) = walked?;
    let icons = rows(&catalogue.icons)?;
    let packs = rows(&packs.packs)?;
    rendered(&catalogue, render::icons(&icons, &packs))
}

/// deckd's reply broke the paging contract.
const fn invalid_reply() -> CliError {
    CliError::Unavailable {
        daemon: myxstream_ipc::client::Daemon::Deck,
        reason: myxstream_ipc::client::Reason::InvalidReply,
    }
}

/// `deck icon import`: `deck.iconPack.import {path}` (60 s);
/// the icon pack text; `--json` prints `{revision, pack}`.
async fn icon_import(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let params = admit::<PackImport>(object([(
        "path",
        path(context, "path", Access::Read).await?,
    )]))?;
    let result = link.call::<PackImport>(&params).await;
    link.close();
    let result = result?;
    let pack = PlainValue::from_daemon_dto(&result.pack).map_err(CliError::Internal)?;
    rendered(&result, render::icon_pack(&pack))
}

/// `deck icon packs`: `deck.iconPack.list`; the icon packs text; `--json`
/// prints `{revision, packs}`.
async fn icon_packs(link: Link) -> Result<Done, CliError> {
    let result = link.call::<PackList>(&NoParams {}).await;
    link.close();
    let result = result?;
    let packs = rows(&result.packs)?;
    rendered(&result, render::icon_packs(&packs))
}

/// `deck icon remove`: `deck.iconPack.remove {packId: PACK_ID}`;
/// `Removed icon pack: {packId}`; `--json` prints `{revision, packId,
/// removed}`.
async fn icon_remove(context: &Context<'_>, link: Link) -> Result<Done, CliError> {
    let params = admit::<PackRemove>(object([(
        "packId",
        Value::from(required_str(context, "pack_id")?),
    )]))?;
    let result = link.call::<PackRemove>(&params).await;
    link.close();
    let result = result?;
    let pack_id = PlainValue::from_daemon_dto(&result.pack_id).map_err(CliError::Internal)?;
    rendered(&result, format!("Removed icon pack: {}", pack_id.display()))
}

/// The rows of a DTO list as plain values.
fn rows<T: Serialize + ?Sized>(list: &T) -> Result<Vec<PlainValue>, CliError> {
    match PlainValue::from_daemon_dto(list).map_err(CliError::Internal)? {
        PlainValue::List(items) => Ok(items),
        _ => Ok(Vec::new()),
    }
}
