//! Build-generated glyph masks and Deck-Key identities.
//!
//! One manifest-derived SVG corpus supplies every native key and face-box
//! size. Stored reference identities are recognised by current or retired
//! digest without retaining the old PNG payloads.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use myxstream_core::skin::Color;
use myxstream_core::values::Digest;
use myxstream_render::{GlyphMask, GlyphMasks, GlyphRole, GlyphStyle};
use serde_json::Value;

/// Library rows that intentionally share one generated picture. The first
/// id owns the current digest lookup; every row remains separately listed in
/// the catalogue, and retired digests retain their own aliases.
const SHARED_PICTURE_ROWS: [(&str, &str); 1] = [("mic-live", "ptt")];

macro_rules! generated_mask {
    ($id:literal) => {
        GlyphMasks {
            key: &[
                GlyphMask {
                    size: 72,
                    bytes: include_bytes!(concat!(
                        env!("OUT_DIR"),
                        "/glyph-masks/key/72/",
                        $id,
                        ".png"
                    )),
                },
                GlyphMask {
                    size: 80,
                    bytes: include_bytes!(concat!(
                        env!("OUT_DIR"),
                        "/glyph-masks/key/80/",
                        $id,
                        ".png"
                    )),
                },
                GlyphMask {
                    size: 96,
                    bytes: include_bytes!(concat!(
                        env!("OUT_DIR"),
                        "/glyph-masks/key/96/",
                        $id,
                        ".png"
                    )),
                },
                GlyphMask {
                    size: 112,
                    bytes: include_bytes!(concat!(
                        env!("OUT_DIR"),
                        "/glyph-masks/key/112/",
                        $id,
                        ".png"
                    )),
                },
                GlyphMask {
                    size: 120,
                    bytes: include_bytes!(concat!(
                        env!("OUT_DIR"),
                        "/glyph-masks/key/120/",
                        $id,
                        ".png"
                    )),
                },
                GlyphMask {
                    size: 144,
                    bytes: include_bytes!(concat!(
                        env!("OUT_DIR"),
                        "/glyph-masks/key/144/",
                        $id,
                        ".png"
                    )),
                },
                GlyphMask {
                    size: 288,
                    bytes: include_bytes!(concat!(
                        env!("OUT_DIR"),
                        "/glyph-masks/key/288/",
                        $id,
                        ".png"
                    )),
                },
            ],
            face: &[
                GlyphMask {
                    size: 11,
                    bytes: include_bytes!(concat!(
                        env!("OUT_DIR"),
                        "/glyph-masks/box/11/",
                        $id,
                        ".png"
                    )),
                },
                GlyphMask {
                    size: 12,
                    bytes: include_bytes!(concat!(
                        env!("OUT_DIR"),
                        "/glyph-masks/box/12/",
                        $id,
                        ".png"
                    )),
                },
                GlyphMask {
                    size: 13,
                    bytes: include_bytes!(concat!(
                        env!("OUT_DIR"),
                        "/glyph-masks/box/13/",
                        $id,
                        ".png"
                    )),
                },
                GlyphMask {
                    size: 14,
                    bytes: include_bytes!(concat!(
                        env!("OUT_DIR"),
                        "/glyph-masks/box/14/",
                        $id,
                        ".png"
                    )),
                },
                GlyphMask {
                    size: 16,
                    bytes: include_bytes!(concat!(
                        env!("OUT_DIR"),
                        "/glyph-masks/box/16/",
                        $id,
                        ".png"
                    )),
                },
                GlyphMask {
                    size: 20,
                    bytes: include_bytes!(concat!(
                        env!("OUT_DIR"),
                        "/glyph-masks/box/20/",
                        $id,
                        ".png"
                    )),
                },
                GlyphMask {
                    size: 22,
                    bytes: include_bytes!(concat!(
                        env!("OUT_DIR"),
                        "/glyph-masks/box/22/",
                        $id,
                        ".png"
                    )),
                },
                GlyphMask {
                    size: 24,
                    bytes: include_bytes!(concat!(
                        env!("OUT_DIR"),
                        "/glyph-masks/box/24/",
                        $id,
                        ".png"
                    )),
                },
                GlyphMask {
                    size: 28,
                    bytes: include_bytes!(concat!(
                        env!("OUT_DIR"),
                        "/glyph-masks/box/28/",
                        $id,
                        ".png"
                    )),
                },
                GlyphMask {
                    size: 32,
                    bytes: include_bytes!(concat!(
                        env!("OUT_DIR"),
                        "/glyph-masks/box/32/",
                        $id,
                        ".png"
                    )),
                },
            ],
        }
    };
}

/// The complete manifest-derived key, face and mixer glyph namespace.
#[must_use]
pub(crate) fn masks(id: &str) -> Option<GlyphMasks<'static>> {
    generated_masks(id)
}

include!(concat!(env!("OUT_DIR"), "/glyph_table.rs"));

#[cfg(test)]
pub(crate) mod test_ids;

/// A committed Deck-Key PNG recognised by the SHA-256 of its bytes, then
/// composed again in the current palette.
#[derive(Clone, Debug)]
pub(crate) struct StoredDeckKey {
    pub(crate) id: String,
    pub(crate) glyph: String,
    pub(crate) role: GlyphRole,
    pub(crate) style: GlyphStyle,
}

/// Recognise a stored Deck-Key reference without trusting its filename,
/// package membership, or caller-provided metadata.
#[must_use]
pub(crate) fn stored_deck_key(reference: &str) -> Option<&'static StoredDeckKey> {
    let digest = reference.strip_prefix("asset:")?;
    deck_key_index().get(digest)
}

fn deck_key_index() -> &'static BTreeMap<String, StoredDeckKey> {
    static INDEX: OnceLock<BTreeMap<String, StoredDeckKey>> = OnceLock::new();
    INDEX.get_or_init(|| build_deck_key_index().unwrap_or_default())
}

fn build_deck_key_index() -> Option<BTreeMap<String, StoredDeckKey>> {
    let manifest: Value =
        serde_json::from_str(include_str!("../assets/deck-keys-manifest.json")).ok()?;
    let actions: Value =
        serde_json::from_str(include_str!("../assets/action-glyph-library.json")).ok()?;
    let retired: Value =
        serde_json::from_str(include_str!("../assets/deck-key-retired-digests.json")).ok()?;
    let retired = retired.as_object()?;
    let supplied = manifest.pointer("/keys/builtin")?.as_array()?;
    let brand = manifest.pointer("/keys/brand")?.as_array()?;
    let actions = actions.get("keys")?.as_array()?;
    let mut result = BTreeMap::<String, StoredDeckKey>::new();
    for row in supplied.iter().chain(actions).chain(brand) {
        let id = row.get("id").or_else(|| row.get("glyph"))?.as_str()?;
        let glyph = row.get("glyph")?.as_str()?;
        let bytes = generated_reference(id)?;
        let style = match (row.get("bg"), row.get("ink")) {
            (Some(field), Some(ink)) => GlyphStyle::Fixed {
                field: color(field.as_str()?)?,
                ink: color(ink.as_str()?)?,
            },
            _ => GlyphStyle::Themed,
        };
        let key = StoredDeckKey {
            id: id.to_owned(),
            glyph: glyph.to_owned(),
            role: glyph_role(row.get("role").and_then(Value::as_str).unwrap_or("blue"))?,
            style,
        };
        let digest = Digest::of(bytes).to_string();
        if let Some(existing) = result.get(&digest) {
            if !SHARED_PICTURE_ROWS
                .iter()
                .any(|&(owner, alias)| existing.id == owner && id == alias)
            {
                return None;
            }
        } else {
            result.insert(
                digest,
                key.clone(), // clone: the current digest and any retired aliases own independent rows.
            );
        }
        if let Some(digests) = retired.get(id).and_then(Value::as_array) {
            for digest in digests {
                result
                    .entry(digest.as_str()?.to_owned())
                    .or_insert_with(|| key.clone()); // clone: every retired digest owns an independent lookup row.
            }
        }
    }
    Some(result)
}

/// The role name a `glyph:` reference carries: the inverse of
/// the manifest role names the index reads.
#[must_use]
pub(crate) const fn role_name(role: GlyphRole) -> &'static str {
    match role {
        GlyphRole::Red => "red",
        GlyphRole::Green => "green",
        GlyphRole::Blue => "blue",
        GlyphRole::Cyan => "cyan",
        GlyphRole::Magenta => "magenta",
        GlyphRole::Yellow => "yellow",
        GlyphRole::Orange => "orange",
        GlyphRole::Nav => "nav",
    }
}

/// The theme glyph a bundled library icon stands for: `glyph:<glyph>:<role>` for a themed Deck Key recognised by its
/// asset. `None` for any other asset, and for a Brand Key, whose fixed
/// manifest colours no role can carry.
#[must_use]
pub(crate) fn theme_glyph_reference(
    asset: &myxstream_core::values::Asset,
) -> Option<myxstream_deck_model::codec::deck_state::StateImage> {
    let key = stored_deck_key(asset.as_str())?;
    if key.style != GlyphStyle::Themed {
        return None;
    }
    myxstream_deck_model::codec::deck_state::StateImage::new(format!(
        "glyph:{}:{}",
        key.glyph,
        role_name(key.role)
    ))
}

fn glyph_role(role: &str) -> Option<GlyphRole> {
    Some(match role {
        "red" => GlyphRole::Red,
        "green" => GlyphRole::Green,
        "blue" => GlyphRole::Blue,
        "cyan" => GlyphRole::Cyan,
        "magenta" => GlyphRole::Magenta,
        "yellow" => GlyphRole::Yellow,
        "orange" => GlyphRole::Orange,
        "nav" => GlyphRole::Nav,
        _ => return None,
    })
}

fn color(value: &str) -> Option<Color> {
    let value = value.strip_prefix('#')?;
    if value.len() != 6 {
        return None;
    }
    Some(Color::from_channels(
        u8::from_str_radix(value.get(0..2)?, 16).ok()?,
        u8::from_str_radix(value.get(2..4)?, 16).ok()?,
        u8::from_str_radix(value.get(4..6)?, 16).ok()?,
    ))
}

#[cfg(test)]
mod review_shot_tests;

#[cfg(test)]
mod face_glyph_tests;

#[cfg(test)]
mod generated_tests;
