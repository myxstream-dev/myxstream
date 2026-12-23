//! Asset-index records projected into the deck asset DTOs.

use myxstream_core::values::{Asset, Digest, PackageId};
use myxstream_deck_model::codec::assets as stored;
use myxstream_ipc::dto::deck::asset as wire;
use myxstream_ipc::dto::deck::values::IconPreview;
use myxstream_ipc::types::{BoundedVec, ExternalText, Int};

use super::ConversionError;

fn fail(path: &'static str) -> ConversionError {
    ConversionError::at(path)
}

/// A stored imported-image blob in wire form.
///
/// SVG/BMP records and entries without decoded dimensions are valid index
/// records but are not `AssetInfo` values, so callers list them as missing
/// rather than inventing image facts.
///
/// # Errors
///
/// Returns the first field that is not an admitted imported raster image.
pub fn asset_info(
    digest: &Digest,
    value: &stored::BlobEntry,
) -> Result<wire::AssetInfo, ConversionError> {
    let media_type = match value.media_type {
        stored::MediaType::Png => wire::MediaType::Png,
        stored::MediaType::Jpeg => wire::MediaType::Jpeg,
        stored::MediaType::Webp => wire::MediaType::Webp,
        stored::MediaType::Svg | stored::MediaType::Bmp => return Err(fail("mediaType")),
    };
    let dimensions = value.dimensions.ok_or_else(|| fail("width"))?;
    wire::AssetInfo::new(wire::AssetInfoParts {
        asset: Asset::from_digest(digest),
        media_type,
        width: Int::new(dimensions.width().get()).ok_or_else(|| fail("width"))?,
        height: Int::new(dimensions.height().get()).ok_or_else(|| fail("height"))?,
        bytes: Int::new(value.size.get()).ok_or_else(|| fail("bytes"))?,
    })
    .map_err(|_| fail("asset"))
}

/// A stored icon-pack header in its equal-bounded summary form.
///
/// # Errors
///
/// Returns the first stored member outside its wire type.
pub fn icon_pack_summary(
    value: &stored::IconPack,
) -> Result<wire::IconPackSummary, ConversionError> {
    let source = match value.source {
        stored::IconPackSource::Bundled => wire::PackSource::Bundled,
        stored::IconPackSource::Imported => wire::PackSource::Imported,
    };
    wire::IconPackSummary::new(wire::IconPackSummaryParts {
        // clone: the wire summary owns the persisted pack identity.
        id: value.id.clone(),
        name: ExternalText::new(value.name.as_str()).map_err(|_| fail("name"))?,
        author: ExternalText::new(value.author.as_str()).map_err(|_| fail("author"))?,
        version: ExternalText::new(value.version.as_str()).map_err(|_| fail("version"))?,
        source,
        icon_count: Int::new(i64::try_from(value.icons.len()).map_err(|_| fail("iconCount"))?)
            .ok_or_else(|| fail("iconCount"))?,
        removable: source == wire::PackSource::Imported,
    })
    .map_err(|_| fail("iconPack"))
}

/// One stored icon in a listing. The preview is derived cache data supplied
/// by the caller and is never read from the asset index.
///
/// # Errors
///
/// Returns the first stored member outside its wire type.
pub fn icon(
    pack_id: &PackageId,
    value: &stored::Icon,
    glyph: Option<&myxstream_deck_model::codec::deck_state::StateImage>,
    preview: Option<IconPreview>,
) -> Result<wire::Icon, ConversionError> {
    let tags = value
        .tags
        .iter()
        .map(|tag| ExternalText::new(tag.as_str()).map_err(|_| fail("tags")))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(wire::Icon {
        // clone: the wire icon owns its pack identity.
        pack_id: pack_id.clone(),
        name: ExternalText::new(value.name.as_str()).map_err(|_| fail("name"))?,
        tags: BoundedVec::new(tags).map_err(|_| fail("tags"))?,
        // clone: the reply owns the stored asset digest.
        asset: value.asset.clone(),
        glyph: glyph
            .map(|glyph| {
                myxstream_ipc::dto::deck::layout::StateImage::new(glyph.as_str())
                    .map_err(|_| fail("glyph"))
            })
            .transpose()?,
        preview,
    })
}
