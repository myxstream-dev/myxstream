//! Namespaces `deck.asset`, `deck.icon` and `deck.iconPack`:
//! image assets (blobs), the icon library and icon packs, with `AssetInfo`, `IconPackSummary` and `Icon`.

use serde::{Deserialize, Serialize};

use super::backup::PathParams;
use super::layout::StateImage;
use super::values::{IconPreview, True, checked, ensure, violation};
use crate::dto::audio::method;
use crate::error::Reason;
use crate::types::{
    Asset, BoundedVec, Count, ExternalText, Int, PackageId, Revision, ValueError, non_null,
    nullable,
};

/// An admitted image's format.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaType {
    /// PNG.
    Png,
    /// JPEG.
    Jpeg,
    /// WebP.
    Webp,
}

/// An image side, 1…4096 pixels.
pub type ImageSide = Int<1, 4096>;

/// The members of an [`AssetInfo`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetInfoParts {
    /// The content address.
    pub asset: Asset,
    /// The decoded format.
    pub media_type: MediaType,
    /// Width in pixels.
    pub width: ImageSide,
    /// Height in pixels.
    pub height: ImageSide,
    /// File bytes, 1…8 MiB.
    pub bytes: Int<1, 8_388_608>,
}

/// The most pixels an admitted image may have.
pub const MAX_IMAGE_PIXELS: i64 = 8_000_000;

fn check_asset(parts: &AssetInfoParts) -> Result<(), ValueError> {
    if parts.width.get().saturating_mul(parts.height.get()) <= MAX_IMAGE_PIXELS {
        Ok(())
    } else {
        Err(violation(Reason::OutOfRange))
    }
}

checked! {
    /// An imported image (`AssetInfo`): at most 8,000,000
    /// pixels.
    #[derive(Eq)]
    pub struct AssetInfo(AssetInfoParts) = check_asset;
}

/// `deck.asset.import` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct AssetResult {
    /// The stream revision.
    pub revision: Revision,
    /// The stored asset.
    pub asset: AssetInfo,
}

/// Where an icon pack came from.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PackSource {
    /// Shipped with myXstream.
    Bundled,
    /// Imported by the user.
    Imported,
}

/// The members of an [`IconPackSummary`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IconPackSummaryParts {
    /// The reverse-DNS pack id.
    pub id: PackageId,
    /// The pack name.
    pub name: ExternalText<128>,
    /// The pack author.
    pub author: ExternalText<128>,
    /// The pack version.
    pub version: ExternalText<32>,
    /// Bundled or imported.
    pub source: PackSource,
    /// Icons, 0…512.
    pub icon_count: Int<0, 512>,
    /// Whether it can be removed.
    pub removable: bool,
}

fn check_pack(parts: &IconPackSummaryParts) -> Result<(), ValueError> {
    ensure(parts.removable == (parts.source == PackSource::Imported))
}

checked! {
    /// One icon pack (`IconPackSummary`): removable exactly when
    /// imported.
    #[derive(Eq)]
    pub struct IconPackSummary(IconPackSummaryParts) = check_pack;
}

/// One icon (`Icon`).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Icon {
    /// Its pack.
    pub pack_id: PackageId,
    /// Its name.
    pub name: ExternalText<256>,
    /// Its tags (≤ 32).
    pub tags: BoundedVec<ExternalText<64>, 0, 32>,
    /// Its image.
    pub asset: Asset,
    /// The theme glyph a bundled icon stands for, `glyph:<id>:<role>`: the
    /// reference a client stores when the icon is chosen, in place of
    /// `asset`. `null` for an imported icon, which is fixed art.
    #[serde(deserialize_with = "nullable")]
    pub glyph: Option<StateImage>,
    /// A 72 px preview, or `null` (not requested, or not previewable). A
    /// bundled icon's preview is its glyph composed in the active theme.
    #[serde(deserialize_with = "nullable")]
    pub preview: Option<IconPreview>,
}

/// The most icons per page without previews.
pub const MAX_ICONS: i64 = 512;
/// The most icons per page with previews.
pub const MAX_PREVIEW_ICONS: i64 = 128;

/// The members of an [`IconListParams`].
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IconListParts {
    /// One pack; absent is every pack in pack order.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub pack_id: Option<PackageId>,
    /// The first icon; absent is 0.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub offset: Option<Count>,
    /// The page size, 1…512 (≤ 128 with previews); absent is the most
    /// allowed.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub limit: Option<Int<1, 512>>,
    /// 72 px PNG previews; absent is false.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub include_previews: Option<bool>,
}

impl IconListParts {
    /// Whether previews are requested.
    #[must_use]
    pub fn previews(&self) -> bool {
        self.include_previews == Some(true)
    }

    /// The page size: `limit`, else 512, or 128 with previews.
    #[must_use]
    pub fn effective_limit(&self) -> i64 {
        let most = if self.previews() {
            MAX_PREVIEW_ICONS
        } else {
            MAX_ICONS
        };
        self.limit.map_or(most, Int::get)
    }
}

fn check_icon_list(parts: &IconListParts) -> Result<(), ValueError> {
    if !parts.previews() || parts.effective_limit() <= MAX_PREVIEW_ICONS {
        Ok(())
    } else {
        Err(violation(Reason::OutOfRange))
    }
}

checked! {
    /// `deck.icon.list` params: a `limit` above 128 with previews is
    /// `-32602 out_of_range` at the params' path.
    #[derive(Eq)]
    pub struct IconListParams(IconListParts) = check_icon_list;
}

/// The members of an [`IconListResult`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IconListResultParts {
    /// The stream revision.
    pub revision: Revision,
    /// The pack listed, or `null` for every pack.
    #[serde(deserialize_with = "nullable")]
    pub pack_id: Option<PackageId>,
    /// Icons in the listing.
    pub total: Count,
    /// The first icon of this page.
    pub offset: Count,
    /// The next page's offset, or `null` at the end.
    #[serde(deserialize_with = "nullable")]
    pub next_offset: Option<Count>,
    /// This page (≤ 512; ≤ 128 when any carries a preview).
    pub icons: BoundedVec<Icon, 0, 512>,
}

fn check_icon_page(parts: &IconListResultParts) -> Result<(), ValueError> {
    let icons = parts.icons.as_slice();
    let previews = icons.iter().any(|icon| icon.preview.is_some());
    ensure(!previews || icons.len() <= 128)
}

checked! {
    /// `deck.icon.list` result: a page with previews holds at most 128
    /// icons (≤ 3 MiB decoded), so every page fits the 8 MiB
    /// inline cap and the frame.
    #[derive(Eq)]
    pub struct IconListResult(IconListResultParts) = check_icon_page;
}

/// `deck.iconPack.list` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PackListResult {
    /// The stream revision.
    pub revision: Revision,
    /// The two bundled packs, then imported packs in pack order (≤ 514).
    pub packs: BoundedVec<IconPackSummary, 0, 514>,
}

/// `deck.iconPack.import` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PackResult {
    /// The stream revision.
    pub revision: Revision,
    /// The imported pack.
    pub pack: IconPackSummary,
}

/// `deck.iconPack.remove` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackIdParams {
    /// The pack.
    pub pack_id: PackageId,
}

/// `deck.iconPack.remove` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackRemovedResult {
    /// The stream revision.
    pub revision: Revision,
    /// The removed pack.
    pub pack_id: PackageId,
    /// Always `true`.
    pub removed: True,
}

method!(
    /// `deck.asset.import`.
    Import,
    "deck.asset.import",
    PathParams,
    AssetResult
);
method!(
    /// `deck.icon.list`.
    IconList,
    "deck.icon.list",
    IconListParams,
    IconListResult
);
method!(
    /// `deck.iconPack.list`.
    PackList,
    "deck.iconPack.list",
    NoParams,
    PackListResult
);
method!(
    /// `deck.iconPack.import`.
    PackImport,
    "deck.iconPack.import",
    PathParams,
    PackResult
);
method!(
    /// `deck.iconPack.remove`.
    PackRemove,
    "deck.iconPack.remove",
    PackIdParams,
    PackRemovedResult
);
