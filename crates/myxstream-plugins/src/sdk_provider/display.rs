//! Plugin display commands validate image and layout references against
//! the installed package and apply trigger text and title/image precedence.
//!
//! **Precedence.** Per state, three
//! layers: the user's title/image, the plugin's runtime value (`setTitle`/
//! `setImage`) and the manifest default. The user's value wins, then the
//! runtime one, then the manifest's (Stream Deck SDK). `setTitle` without a title
//! clears the runtime layer; `""` is an empty runtime title (shown only when
//! the user set none). `setImage` with no image, `""` or whitespace clears
//! the runtime layer. With `UserTitleEnabled: false` the user layer of the
//! title is never set. The provider forwards the runtime layer.
//!
//! `setImage` admits bounded data URLs and package-relative references.
//! The host image resolver validates the content before replacing a picture.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read as _;
use std::path::Path;

use base64::Engine as _;
use myxstream_actions::Settings;
use myxstream_core::limits::MAX_ASSET_BYTES;
use myxstream_ipc::codec::{Number, Value, parse};
use myxstream_ipc::types::{SafeRelPath, is_forbidden_external};
use rustix::fs::{FileType, Mode, OFlags, ResolveFlags};

/// A package layout file's byte bound.
pub const MAX_LAYOUT_BYTES: u64 = 16 * 1_024;
/// Characters kept of a trigger description.
pub const TRIGGER_CHARS: usize = 64;
/// Longest image or layout path (bytes).
const MAX_PATH_BYTES: usize = 4_096;
/// Items in one admitted layout.
const MAX_LAYOUT_ITEMS: usize = 32;
/// Keys or fields consumed from one `setFeedback` payload.
const MAX_FEEDBACK_KEYS: usize = 64;
const MAX_VALUE_CHARS: usize = 4_096;
const MAX_COLOUR_CHARS: usize = 256;
const MAX_RELATIVE_PATH_CHARS: usize = 512;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ItemKind {
    Text,
    Pixmap,
    Bar,
    GradientBar,
}

/// The validated layout shapes available to one installation. Package
/// lifecycle code admits every custom JSON layout while its package content
/// is open; the provider then needs only item keys and kinds to filter
/// runtime feedback without filesystem I/O.
#[derive(Clone, Debug, Eq, PartialEq)]
struct CustomLayout {
    schema: BTreeMap<String, ItemKind>,
    document: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FeedbackLayouts(BTreeMap<String, CustomLayout>);

impl FeedbackLayouts {
    /// Validate the one layout restored for an existing dial.
    #[must_use]
    pub fn retained(reference: &str, document: Option<&str>) -> Option<Self> {
        let mut layouts = Self::default();
        if let Some(document) = document {
            layouts.insert_json(reference, document.as_bytes()).ok()?;
        }
        layouts.contains(reference).then_some(layouts)
    }

    /// Admits one strict package layout document and records its addressable
    /// item schema. The document rules are
    /// strict JSON, an id, 1…32 unique keyed supported items and rectangles
    /// within the 200×100 authored canvas.
    ///
    /// # Errors
    ///
    /// [`DisplayRefusal::UnknownLayout`] for any malformed document or
    /// reference.
    pub fn insert_json(&mut self, reference: &str, bytes: &[u8]) -> Result<(), DisplayRefusal> {
        if bytes.len() > usize::try_from(MAX_LAYOUT_BYTES).unwrap_or(usize::MAX)
            || reference.starts_with('$')
            || Path::new(reference)
                .extension()
                .is_none_or(|extension| extension != "json")
        {
            return Err(DisplayRefusal::UnknownLayout);
        }
        package_path(reference)?;
        let Value::Object(document) = parse(bytes).map_err(|_| DisplayRefusal::UnknownLayout)?
        else {
            return Err(DisplayRefusal::UnknownLayout);
        };
        let id = member(&document, "id").and_then(string);
        if !id.is_some_and(valid_layout_id) {
            return Err(DisplayRefusal::UnknownLayout);
        }
        let Some(Value::Array(items)) = member(&document, "items") else {
            return Err(DisplayRefusal::UnknownLayout);
        };
        if items.is_empty() || items.len() > MAX_LAYOUT_ITEMS {
            return Err(DisplayRefusal::UnknownLayout);
        }
        let mut schema = BTreeMap::new();
        for item in items {
            let Value::Object(item) = item else {
                return Err(DisplayRefusal::UnknownLayout);
            };
            let Some(key) = member(item, "key").and_then(string) else {
                return Err(DisplayRefusal::UnknownLayout);
            };
            if !valid_item_key(key) || schema.contains_key(key) {
                return Err(DisplayRefusal::UnknownLayout);
            }
            let kind = match member(item, "type").and_then(string) {
                Some("text") => ItemKind::Text,
                Some("pixmap") => ItemKind::Pixmap,
                Some("bar") => ItemKind::Bar,
                Some("gbar") => ItemKind::GradientBar,
                _ => return Err(DisplayRefusal::UnknownLayout),
            };
            if !valid_rect(member(item, "rect")) {
                return Err(DisplayRefusal::UnknownLayout);
            }
            schema.insert(key.to_owned(), kind);
        }
        let document = std::str::from_utf8(bytes)
            .map_err(|_| DisplayRefusal::UnknownLayout)?
            .to_owned();
        self.0
            .insert(reference.to_owned(), CustomLayout { schema, document });
        Ok(())
    }

    /// Admit one bounded layout file from an installed package.
    pub(super) fn load_file(&mut self, root: &Path, reference: &str) {
        if self.contains(reference)
            || Path::new(reference)
                .extension()
                .is_none_or(|extension| extension != "json")
        {
            return;
        }
        if let Ok(file) = open_installed_file(root, reference) {
            let mut bytes = Vec::new();
            if file
                .take(MAX_LAYOUT_BYTES.saturating_add(1))
                .read_to_end(&mut bytes)
                .is_ok()
            {
                let _ = self.insert_json(reference, &bytes);
            }
        }
    }

    pub(super) fn extend(&mut self, other: Self) {
        self.0.extend(other.0);
    }

    /// Whether `reference` is a built-in or an admitted package layout.
    #[must_use]
    pub fn contains(&self, reference: &str) -> bool {
        builtin_schema(reference).is_some() || self.0.contains_key(reference)
    }

    /// The already validated custom document. Built-ins need no document.
    #[must_use]
    pub fn document(&self, reference: &str) -> Option<&str> {
        self.0.get(reference).map(|layout| layout.document.as_str())
    }

    /// Filters and normalises one `setFeedback` payload for `reference`.
    /// `None` means every payload key was ignored. The returned settings are
    /// only the valid updates; the render scheduler owns their accumulated
    /// values.
    #[must_use]
    pub fn filter(&self, reference: &str, payload: &[(String, Value)]) -> Option<Settings> {
        let builtin = builtin_schema(reference);
        let custom = if builtin.is_none() {
            Some(&self.0.get(reference)?.schema)
        } else {
            None
        };
        let mut updates = Settings::new();
        let mut accepted_key = false;
        for (key, value) in payload.iter().take(MAX_FEEDBACK_KEYS) {
            let kind = if let Some(items) = builtin {
                items
                    .iter()
                    .find_map(|(name, kind)| (*name == key).then_some(*kind))
            } else {
                custom.and_then(|items| items.get(key)).copied()
            };
            let Some(kind) = kind else {
                continue;
            };
            match value {
                Value::Object(fields) => {
                    let mut item = serde_json::Map::new();
                    let mut valid = true;
                    for (field, value) in fields.iter().take(MAX_FEEDBACK_KEYS) {
                        if !mutable_field(kind, field) {
                            continue;
                        }
                        let Some(value) = validate_field(kind, field, value) else {
                            valid = false;
                            break;
                        };
                        item.insert(field.clone(), value); // clone: the filtered update owns the admitted field name.
                    }
                    if valid {
                        accepted_key = true;
                        if !item.is_empty() {
                            updates.insert(key.clone(), serde_json::Value::Object(item)); // clone: the returned update owns the item key.
                        }
                    } else {
                        tracing::debug!(%key, reason = "invalid-field", "plugin feedback refused");
                    }
                }
                Value::String(_) | Value::Number(_) => {
                    if let Some(value) = validate_field(kind, "value", value) {
                        accepted_key = true;
                        updates.insert(
                            key.clone(), // clone: the returned update owns the item key.
                            serde_json::Value::Object(serde_json::Map::from_iter([(
                                String::from("value"),
                                value,
                            )])),
                        );
                    } else {
                        tracing::debug!(%key, reason = "invalid-value", "plugin feedback refused");
                    }
                }
                Value::Null | Value::Bool(_) | Value::Array(_) => {
                    tracing::debug!(%key, reason = "invalid-value", "plugin feedback refused");
                }
            }
        }
        accepted_key.then_some(updates)
    }
}

fn member<'a>(members: &'a [(String, Value)], name: &str) -> Option<&'a Value> {
    members
        .iter()
        .find_map(|(key, value)| (key == name).then_some(value))
}

fn string(value: &Value) -> Option<&str> {
    match value {
        Value::String(text) => Some(text),
        _ => None,
    }
}

fn valid_layout_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'$' | b'-'))
}

fn valid_item_key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
}

fn valid_rect(value: Option<&Value>) -> bool {
    let Some(Value::Array(parts)) = value else {
        return false;
    };
    let [x, y, width, height] = parts.as_slice() else {
        return false;
    };
    let integer = |value: &Value| match value {
        Value::Number(Number::Int(value)) => i32::try_from(*value).ok(),
        _ => None,
    };
    let (Some(x), Some(y), Some(width), Some(height)) =
        (integer(x), integer(y), integer(width), integer(height))
    else {
        return false;
    };
    x >= 0
        && y >= 0
        && width >= 1
        && height >= 1
        && x.checked_add(width).is_some_and(|right| right <= 200)
        && y.checked_add(height).is_some_and(|bottom| bottom <= 100)
}

fn builtin_schema(reference: &str) -> Option<&'static [(&'static str, ItemKind)]> {
    use ItemKind::{Bar, GradientBar, Pixmap, Text};
    Some(match reference {
        "$X1" => &[("title", Text), ("icon", Pixmap)],
        "$A0" => &[("full-canvas", Pixmap), ("title", Text), ("canvas", Pixmap)],
        "$A1" => &[("title", Text), ("icon", Pixmap), ("value", Text)],
        "$B1" => &[
            ("title", Text),
            ("icon", Pixmap),
            ("value", Text),
            ("indicator", Bar),
        ],
        "$B2" => &[
            ("title", Text),
            ("icon", Pixmap),
            ("value", Text),
            ("indicator", GradientBar),
        ],
        "$C1" => &[
            ("title", Text),
            ("icon1", Pixmap),
            ("icon2", Pixmap),
            ("indicator1", Bar),
            ("indicator2", Bar),
        ],
        _ => return None,
    })
}

fn mutable_field(kind: ItemKind, field: &str) -> bool {
    match field {
        "value" | "enabled" | "opacity" | "background" | "zOrder" => true,
        "color" | "font" | "alignment" | "text-overflow" => kind == ItemKind::Text,
        "bar_bg_c" | "bar_fill_c" | "bar_border_c" | "border_w" | "range" | "subtype" => {
            matches!(kind, ItemKind::Bar | ItemKind::GradientBar)
        }
        "bar_h" => kind == ItemKind::GradientBar,
        _ => false,
    }
}

fn validate_field(kind: ItemKind, field: &str, value: &Value) -> Option<serde_json::Value> {
    match field {
        "value" => value_field(kind, value),
        "enabled" => match value {
            Value::Bool(flag) => Some(serde_json::Value::Bool(*flag)),
            _ => None,
        },
        "opacity" => number(value)
            .filter(|number| (0.0..=1.0).contains(number))
            .and_then(json_number),
        "background" | "color" | "bar_bg_c" | "bar_fill_c" | "bar_border_c" => {
            safe_text(value, MAX_COLOUR_CHARS)
                .map(|text| serde_json::Value::String(text.to_owned()))
        }
        "alignment" => string(value)
            .filter(|text| matches!(*text, "left" | "center" | "right"))
            .map(serde_json::Value::from),
        "text-overflow" => string(value)
            .filter(|text| matches!(*text, "clip" | "ellipsis" | "fade"))
            .map(serde_json::Value::from),
        "zOrder" => match value {
            Value::Number(Number::Int(value)) => {
                Some(serde_json::Value::from((*value).clamp(0, 700)))
            }
            _ => None,
        },
        "font" => normalise_font(value),
        "range" => normalise_range(value),
        "border_w" | "subtype" | "bar_h" => match value {
            Value::Number(Number::Int(value)) if (0..=200).contains(value) => {
                Some(serde_json::Value::from(*value))
            }
            _ => None,
        },
        _ => None,
    }
}

fn value_field(kind: ItemKind, value: &Value) -> Option<serde_json::Value> {
    match kind {
        ItemKind::Pixmap => {
            let Value::String(text) = value else {
                return None;
            };
            let accepted = if is_image_data_uri(text) || inline_svg(text) {
                text.len() <= MAX_ASSET_BYTES
            } else {
                safe_string(text, MAX_RELATIVE_PATH_CHARS).is_some()
            };
            accepted.then(|| serde_json::Value::String(text.to_owned()))
        }
        ItemKind::Bar | ItemKind::GradientBar => {
            let number = number(value).or_else(|| match value {
                Value::String(text) if text.len() <= 64 => text
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|number| number.is_finite()),
                _ => None,
            })?;
            json_number(number)
        }
        ItemKind::Text => match value {
            Value::String(text) if text.chars().count() <= MAX_VALUE_CHARS => {
                Some(serde_json::Value::String(
                    text.chars()
                        .map(|c| if c.is_control() { ' ' } else { c })
                        .collect(),
                ))
            }
            Value::Number(Number::Int(number)) => {
                Some(serde_json::Value::String(number.to_string()))
            }
            Value::Number(Number::Float(number)) => {
                let text = layout_number_text(*number);
                (text.len() <= MAX_VALUE_CHARS).then_some(serde_json::Value::String(text))
            }
            Value::String(_)
            | Value::Number(Number::UnsafeInt)
            | Value::Null
            | Value::Bool(_)
            | Value::Array(_)
            | Value::Object(_) => None,
        },
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "the IPC parser admits integer literals only through the exact binary64 safe range"
)]
fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(Number::Int(number)) => Some(*number as f64),
        Value::Number(Number::Float(number)) if number.is_finite() => Some(*number),
        _ => None,
    }
}

fn json_number(value: f64) -> Option<serde_json::Value> {
    serde_json::Number::from_f64(value).map(serde_json::Value::Number)
}

fn safe_text(value: &Value, limit: usize) -> Option<&str> {
    match value {
        Value::String(text) => safe_string(text, limit),
        _ => None,
    }
}

fn safe_string(value: &str, limit: usize) -> Option<&str> {
    (value.chars().count() <= limit
        && !value
            .chars()
            .any(|character| character <= '\u{1f}' || character == '\u{7f}'))
    .then_some(value)
}

fn layout_number_text(number: f64) -> String {
    if number.fract() == 0.0 {
        return format!("{number:.0}");
    }
    if number != 0.0 && number.abs() < 1.0e-4 {
        let raw = format!("{number:e}");
        let (mantissa, exponent) = raw.split_once('e').unwrap_or((&raw, "0"));
        let mantissa = mantissa.trim_end_matches('0').trim_end_matches('.');
        let exponent = exponent.parse::<i32>().unwrap_or(0);
        return format!("{mantissa}e{exponent:+03}");
    }
    number.to_string()
}

fn inline_svg(value: &str) -> bool {
    let trimmed = value.trim_start();
    trimmed.starts_with("<svg")
        && trimmed
            .get(4..5)
            .is_some_and(|next| matches!(next, " " | "\t" | "\n" | "\r" | ">" | "/"))
        || trimmed.starts_with("<?xml")
            && trimmed
                .get(5..6)
                .is_some_and(|next| matches!(next, " " | "\t" | "\n" | "\r" | ">" | "/"))
}

fn normalise_font(value: &Value) -> Option<serde_json::Value> {
    let Value::Object(fields) = value else {
        return None;
    };
    let mut font = serde_json::Map::new();
    for (name, minimum, maximum) in [("size", 6, 64), ("weight", 100, 1_000)] {
        if let Some(Value::Number(Number::Int(value))) = member(fields, name) {
            font.insert(
                name.to_owned(),
                serde_json::Value::from((*value).clamp(minimum, maximum)),
            );
        }
    }
    Some(serde_json::Value::Object(font))
}

fn normalise_range(value: &Value) -> Option<serde_json::Value> {
    let Value::Object(fields) = value else {
        return None;
    };
    let bound = |name| member(fields, name).map_or(Some(None), |value| number(value).map(Some));
    let (minimum, maximum) = (bound("min")?, bound("max")?);
    if minimum.zip(maximum).is_some_and(|(min, max)| max <= min) {
        return None;
    }
    let mut range = serde_json::Map::new();
    for (name, value) in [("min", minimum), ("max", maximum)] {
        if let Some(value) = value.and_then(json_number) {
            range.insert(name.to_owned(), value);
        }
    }
    Some(serde_json::Value::Object(range))
}

/// Why a display reference is refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DisplayRefusal {
    /// A `data:` URI that is not an image.
    NotAnImage,
    /// An unsafe package path.
    UnknownPath,
    /// A layout that is neither built in nor a package `.json` ≤ 16 KiB.
    UnknownLayout,
}

/// Admits the envelope of a `setImage` value.
///
/// # Errors
///
/// [`DisplayRefusal::NotAnImage`] or [`DisplayRefusal::UnknownPath`].
pub(super) fn image_ref(image: Option<String>) -> Result<Option<String>, DisplayRefusal> {
    let Some(image) = image.filter(|image| !image.trim().is_empty()) else {
        return Ok(None);
    };
    if crate::protocol::json::is_data_uri(&image) {
        if image.len() > MAX_ASSET_BYTES || !is_image_data_uri(&image) {
            return Err(DisplayRefusal::NotAnImage);
        }
    } else {
        package_path(&image)?;
    }
    Ok(Some(image))
}

fn image_data_parts(value: &str) -> Option<(&str, bool, bool)> {
    if !crate::protocol::json::is_data_uri(value) {
        return None;
    }
    let (header, payload) = value.get(5..)?.split_once(',')?;
    let mut fields = header.split(';');
    let media = fields.next()?.trim();
    let svg = media.eq_ignore_ascii_case("image/svg+xml");
    let base64 = fields.any(|field| field.eq_ignore_ascii_case("base64"));
    let raster = ["image/png", "image/jpeg", "image/jpg", "image/webp"]
        .iter()
        .any(|format| media.eq_ignore_ascii_case(format));
    (svg || (raster && base64)).then_some((payload, svg, base64))
}

pub(crate) fn is_image_data_uri(value: &str) -> bool {
    image_data_parts(value).is_some()
}

/// Decode an SDK picture data URL. Raster content is validated by
/// the artwork decoder and SVG by the renderer.
#[must_use]
pub fn decode_image_data_uri(value: &str) -> Option<(Vec<u8>, bool)> {
    if value.len() > MAX_ASSET_BYTES {
        return None;
    }
    let (payload, svg, encoded) = image_data_parts(value)?;
    let bytes = if encoded {
        base64::engine::general_purpose::STANDARD
            .decode(payload.as_bytes())
            .ok()?
    } else if payload.trim_start().starts_with('<') {
        payload.as_bytes().to_vec()
    } else {
        percent_decoded(payload)?
    };
    (!bytes.is_empty()).then_some((bytes, svg))
}

fn percent_decoded(payload: &str) -> Option<Vec<u8>> {
    let mut bytes = payload.bytes();
    let mut decoded = Vec::with_capacity(payload.len());
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let digits = [bytes.next()?, bytes.next()?];
            let mut value = [0];
            hex::decode_to_slice(digits, &mut value).ok()?;
            decoded.extend(value);
        } else {
            decoded.push(byte);
        }
    }
    Some(decoded)
}

fn known_image_extension(reference: &str) -> Option<&str> {
    let extension = Path::new(reference).extension()?.to_str()?;
    ["svg", "png", "jpeg", "jpg", "webp"]
        .into_iter()
        .find(|known| extension.eq_ignore_ascii_case(known))
        .map(|_| extension)
}

/// Open an installed package picture and report whether the source is SVG.
/// Dots in extensionless SDK names are allowed.
#[must_use]
pub fn open_package_picture(root: &Path, reference: &str) -> Option<(File, bool)> {
    package_path(reference).ok()?;
    if let Some(extension) = known_image_extension(reference) {
        let file = open_installed_file(root, reference).ok()?;
        return Some((file, extension.eq_ignore_ascii_case("svg")));
    }
    [(".svg", true), ("@2x.png", false), (".png", false)]
        .into_iter()
        .find_map(|(suffix, svg)| {
            let name = format!("{reference}{suffix}");
            open_installed_file(root, &name)
                .ok()
                .map(|file| (file, svg))
        })
}

/// Open a regular file through a path confined to the installed package.
/// In-folder relative symbolic links are permitted.
///
/// # Errors
///
/// The I/O error, or `InvalidInput` for unsafe paths and non-regular files.
pub fn open_installed_file(root: &Path, relative: &str) -> std::io::Result<File> {
    open_package_file_with(root, relative, ResolveFlags::empty(), OFlags::empty())
}

/// A trigger description as stored: printable characters only, at most 64.
#[must_use]
pub fn trigger_text(text: &str) -> String {
    text.chars()
        .filter(|character| !character.is_control() && !is_forbidden_external(*character))
        .take(TRIGGER_CHARS)
        .collect()
}

fn package_path(path: &str) -> Result<(), DisplayRefusal> {
    let first = path.split('/').next().unwrap_or_default();
    if first.contains(':') || SafeRelPath::<MAX_PATH_BYTES>::new(path).is_err() {
        Err(DisplayRefusal::UnknownPath)
    } else {
        Ok(())
    }
}

/// Opens a package file for reading beneath `root`, without following a
/// symlink or crossing a mount anywhere on `relative`. The resolution and
/// open are one descriptor-relative operation, and the opened descriptor
/// must be a regular file. Blocking: call it from `spawn_blocking`.
///
/// # Errors
///
/// The I/O error; `InvalidInput` for an unsafe path, a symlink, a mount
/// crossing or a non-regular file.
pub fn open_package_file(root: &Path, relative: &str) -> std::io::Result<File> {
    open_package_file_with(
        root,
        relative,
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
        OFlags::NOFOLLOW,
    )
}

fn open_package_file_with(
    root: &Path,
    relative: &str,
    resolve: ResolveFlags,
    leaf: OFlags,
) -> std::io::Result<File> {
    let invalid = || std::io::Error::from(std::io::ErrorKind::InvalidInput);
    package_path(relative).map_err(|_| invalid())?;
    let root = rustix::fs::open(
        root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|error| match error {
        rustix::io::Errno::LOOP => invalid(),
        other => other.into(),
    })?;
    let descriptor = rustix::fs::openat2(
        root,
        relative,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | leaf,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS | resolve,
    )
    .map_err(|error| match error {
        rustix::io::Errno::LOOP | rustix::io::Errno::XDEV => invalid(),
        other => other.into(),
    })?;
    let opened = rustix::fs::fstat(&descriptor)?;
    if FileType::from_raw_mode(opened.st_mode) != FileType::RegularFile {
        return Err(invalid());
    }
    Ok(File::from(descriptor))
}

/// One layer stack (user > runtime > manifest).
#[cfg(test)]
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Layers {
    /// The user's value.
    pub user: Option<String>,
    /// The plugin's runtime value.
    pub runtime: Option<String>,
    /// The manifest default.
    pub manifest: Option<String>,
}

#[cfg(test)]
impl Layers {
    /// What is shown.
    #[must_use]
    pub fn effective(&self) -> Option<&str> {
        self.user
            .as_deref()
            .or(self.runtime.as_deref())
            .or(self.manifest.as_deref())
    }
}

/// One state's title and image layers.
#[cfg(test)]
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StateLayers {
    /// The title layers.
    pub title: Layers,
    /// The image layers.
    pub image: Layers,
}

/// A plugin slot's presentation model (per state).
#[cfg(test)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Presentation {
    states: Vec<StateLayers>,
    user_title_enabled: bool,
}

#[cfg(test)]
impl Presentation {
    /// The model of an action with these manifest defaults (title, image)
    /// per state and its `UserTitleEnabled` flag.
    #[must_use]
    pub fn new(defaults: Vec<(Option<String>, Option<String>)>, user_title_enabled: bool) -> Self {
        Self {
            states: defaults
                .into_iter()
                .map(|(title, image)| StateLayers {
                    title: Layers {
                        manifest: title,
                        ..Layers::default()
                    },
                    image: Layers {
                        manifest: image,
                        ..Layers::default()
                    },
                })
                .collect(),
            user_title_enabled,
        }
    }

    /// The user writes a state's title; refused (`false`) when
    /// `UserTitleEnabled` is `false` or the state does not exist.
    pub fn set_user_title(&mut self, state: u16, title: Option<String>) -> bool {
        if !self.user_title_enabled {
            return false;
        }
        self.state_mut(state)
            .map(|layers| layers.title.user = title)
            .is_some()
    }

    /// The user writes a state's image.
    pub fn set_user_image(&mut self, state: u16, image: Option<String>) -> bool {
        self.state_mut(state)
            .map(|layers| layers.image.user = image)
            .is_some()
    }

    /// The plugin's `setTitle` (`state: None` writes every state).
    pub fn set_runtime_title(&mut self, state: Option<u16>, title: Option<&str>) -> bool {
        self.each(state, |layers| {
            layers.title.runtime = title.map(str::to_owned);
        })
    }

    /// The plugin's `setImage` (`state: None` writes every state).
    pub fn set_runtime_image(&mut self, state: Option<u16>, image: Option<&str>) -> bool {
        self.each(state, |layers| {
            layers.image.runtime = image.map(str::to_owned);
        })
    }

    /// The shown title of `state`.
    #[must_use]
    pub fn title(&self, state: u16) -> Option<&str> {
        self.state(state)
            .and_then(|layers| layers.title.effective())
    }

    /// The shown image of `state`.
    #[must_use]
    pub fn image(&self, state: u16) -> Option<&str> {
        self.state(state)
            .and_then(|layers| layers.image.effective())
    }

    /// A state's layers.
    #[must_use]
    pub fn state(&self, state: u16) -> Option<&StateLayers> {
        self.states.get(usize::from(state))
    }

    fn state_mut(&mut self, state: u16) -> Option<&mut StateLayers> {
        self.states.get_mut(usize::from(state))
    }

    fn each(&mut self, state: Option<u16>, write: impl FnMut(&mut StateLayers)) -> bool {
        if let Some(state) = state {
            return self.state_mut(state).map(write).is_some();
        }
        self.states.iter_mut().for_each(write);
        true
    }
}

#[cfg(test)]
mod tests;
