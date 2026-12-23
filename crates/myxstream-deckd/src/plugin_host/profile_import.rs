//! Bounded conversion of an Elgato bundled profile archive.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::path::Path;

use data_encoding::BASE32HEX_NOPAD;
use myxstream_core::values::{Digest, PackageId};
use myxstream_deck_model::codec::deck_state::Profile;
use myxstream_deck_model::codec::{ARCHIVE_MEMBER_PARSE_BUDGET, parse_member};
use myxstream_plugins::package::archive::{FlatLimits, admit_flat};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::engine::ActionContract;
use crate::error::DeckError;

const MAX_ARCHIVE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_EXPANDED_BYTES: u64 = 128 * 1024 * 1024;
const MAX_MEMBER_BYTES: u64 = 32 * 1024 * 1024;
const MAX_MANIFEST_BYTES: usize = 8 * 1024 * 1024;
const MAX_MEMBERS: u64 = 2048;
const MAX_PAGES: usize = 128;
const MAX_ACTIONS: usize = 256;
const IMAGE_EXTENSIONS: [&str; 4] = ["png", "jpg", "jpeg", "webp"];

#[derive(Debug)]
pub(crate) struct ParsedProfile {
    pub(crate) profile: Profile,
    pub(crate) assets: BTreeMap<Digest, Vec<u8>>,
    pub(crate) action_resources: BTreeMap<myxstream_core::values::Id, EmbeddedResources>,
    pub(crate) archive_sha256: Digest,
}

pub(super) type EmbeddedResources = BTreeMap<String, (String, Vec<u8>)>;

#[derive(Clone, Debug)]
pub(crate) struct ProfileTarget {
    pub(crate) descriptor_id: String,
    pub(crate) key_columns: usize,
    pub(crate) key_count: usize,
    pub(crate) dial_count: usize,
}

/// Read a bounded profile from the installed package and convert it into the stored model.
pub(super) fn read_bundled_profile(
    package: &PackageId,
    package_actions: &BTreeSet<&str>,
    name: &str,
    package_root: &Path,
    target: &ProfileTarget,
    actions: &dyn ActionContract,
) -> Result<ParsedProfile, DeckError> {
    let raw = read_archive(package_root, name)?;
    let digest = Digest::of(&raw);
    parse_bundled_profile(raw, digest, target, actions, package, package_actions)
}

pub(crate) fn read_archive(package_root: &Path, name: &str) -> Result<Vec<u8>, DeckError> {
    let relative = format!("{name}.streamDeckProfile");
    let path = myxstream_plugins::package::archive::normalise_package_path(&relative)
        .filter(|normalised| normalised == &relative)
        .map(|path| package_root.join(path))
        .ok_or(DeckError::PackageMissing)?;
    myxstream_store::atomic::read_regular_file(package_root, &path, MAX_ARCHIVE_BYTES)
        .map_err(|_| DeckError::PackageMissing)?
        .filter(|raw| !raw.is_empty())
        .ok_or(DeckError::PackageMissing)
}

fn parse_bundled_profile(
    raw: Vec<u8>,
    archive_sha256: Digest,
    target: &ProfileTarget,
    actions: &dyn ActionContract,
    package_uuid: &PackageId,
    package_actions: &BTreeSet<&str>,
) -> Result<ParsedProfile, DeckError> {
    let archive = admit_flat(
        &mut Cursor::new(raw),
        FlatLimits {
            archive_bytes: MAX_ARCHIVE_BYTES,
            expanded_bytes: MAX_EXPANDED_BYTES,
            members: MAX_MEMBERS,
            member_bytes: MAX_MEMBER_BYTES,
        },
        |_| MAX_MEMBER_BYTES,
    )
    .map_err(|_| DeckError::PackageMissing)?;

    let (profile_prefix, version) = archive_root(&archive.files)?;
    let top = object_json(
        archive
            .files
            .get(&format!("{profile_prefix}/manifest.json"))
            .map(Vec::as_slice),
    )?;
    exact_fields(&top, &["Device", "Name", "Pages", "Version"])?;
    if top.get("Version").and_then(Value::as_str) != Some(version) {
        return Err(DeckError::PackageMissing);
    }
    let device = object(top.get("Device"))?;
    exact_fields(device, &["Model", "UUID"])?;
    checked_text(device.get("Model"), false, 128)?;
    checked_text(device.get("UUID"), true, 128)?;
    let name = checked_text(top.get("Name"), false, 256)?;
    let pages = object(top.get("Pages"))?;
    exact_fields(pages, &["Current", "Default", "Pages"])?;
    let page_ids = pages
        .get("Pages")
        .and_then(Value::as_array)
        .filter(|pages| (1..=MAX_PAGES).contains(&pages.len()))
        .ok_or(DeckError::PackageMissing)?;
    let strings = page_ids
        .iter()
        .map(|value| value.as_str().ok_or(DeckError::PackageMissing))
        .collect::<Result<Vec<_>, _>>()?;
    if strings.iter().collect::<BTreeSet<_>>().len() != strings.len()
        || !pages
            .get("Current")
            .and_then(Value::as_str)
            .is_some_and(|current| strings.contains(&current))
    {
        return Err(DeckError::PackageMissing);
    }
    page_directory(
        pages
            .get("Default")
            .and_then(Value::as_str)
            .ok_or(DeckError::PackageMissing)?,
        version,
    )?;

    let mut ids = Ids::default();
    let mut assets = BTreeMap::new();
    let mut action_resources = BTreeMap::new();
    let mut projected_pages = Vec::with_capacity(strings.len());
    for page_id in strings {
        let directory = page_directory(page_id, version)?;
        let prefix = format!("{profile_prefix}/Profiles/{directory}");
        let manifest = object_json(
            archive
                .files
                .get(&format!("{prefix}/manifest.json"))
                .map(Vec::as_slice),
        )?;
        projected_pages.push(project_page(
            &manifest,
            &prefix,
            target,
            &archive.files,
            package_uuid,
            package_actions,
            version,
            &mut ids,
            &mut assets,
            &mut action_resources,
        )?);
    }
    let profile_id = ids.next();
    let value = json!({
        "id": profile_id,
        "name": name,
        "layout": {"pages": projected_pages, "unplaced": []}
    });
    let profile =
        crate::interchange::admit_bundled_profile_value(&value, &target.descriptor_id, actions)?;
    Ok(ParsedProfile {
        profile,
        assets,
        action_resources,
        archive_sha256,
    })
}

fn archive_root(files: &BTreeMap<String, Vec<u8>>) -> Result<(String, &'static str), DeckError> {
    if let Some(package) = files.get("package.json") {
        let document = object_json(Some(package))?;
        exact_fields(&document, &["AppVersion", "DeviceModel", "Name", "Version"])?;
        for value in document.values() {
            checked_text(Some(value), false, 256)?;
        }
        let roots = files
            .keys()
            .filter_map(|name| name.strip_prefix("Profiles/"))
            .filter_map(|name| name.split_once('/').map(|(root, _)| root))
            .collect::<BTreeSet<_>>();
        let root = roots
            .iter()
            .copied()
            .next()
            .filter(|_| roots.len() == 1)
            .ok_or(DeckError::PackageMissing)?;
        validate_root(root)?;
        return Ok((format!("Profiles/{root}"), "3.0"));
    }
    let roots = files
        .keys()
        .filter(|name| !name.starts_with("Profiles/"))
        .filter_map(|name| name.split_once('/').map(|(root, _)| root))
        .collect::<BTreeSet<_>>();
    let root = roots
        .iter()
        .copied()
        .next()
        .filter(|_| roots.len() == 1)
        .ok_or(DeckError::PackageMissing)?;
    validate_root(root)?;
    Ok((root.to_owned(), "2.0"))
}

fn validate_root(root: &str) -> Result<(), DeckError> {
    let uuid = root
        .strip_suffix(".sdProfile")
        .ok_or(DeckError::PackageMissing)?;
    let parsed = Uuid::parse_str(uuid).map_err(|_| DeckError::PackageMissing)?;
    if parsed.hyphenated().to_string().to_uppercase() != uuid || root.len() != 46 {
        return Err(DeckError::PackageMissing);
    }
    Ok(())
}

fn page_directory(page_id: &str, version: &str) -> Result<String, DeckError> {
    let uuid = Uuid::parse_str(page_id).map_err(|_| DeckError::PackageMissing)?;
    if version == "3.0" {
        return Ok(uuid.hyphenated().to_string().to_uppercase());
    }
    let encoded = BASE32HEX_NOPAD.encode(uuid.as_bytes());
    let translated = encoded
        .chars()
        .map(|character| match character {
            'U' => 'V',
            'V' => 'W',
            other => other,
        })
        .collect::<String>();
    Ok(format!("{translated}Z"))
}

#[expect(
    clippy::too_many_arguments,
    reason = "the frozen profile page conversion keeps its explicit bounded inputs together"
)]
fn project_page(
    page: &Map<String, Value>,
    prefix: &str,
    target: &ProfileTarget,
    files: &BTreeMap<String, Vec<u8>>,
    package: &PackageId,
    package_actions: &BTreeSet<&str>,
    version: &str,
    ids: &mut Ids,
    assets: &mut BTreeMap<Digest, Vec<u8>>,
    action_resources: &mut BTreeMap<myxstream_core::values::Id, EmbeddedResources>,
) -> Result<Value, DeckError> {
    if version == "2.0" {
        exact_fields(page, &["Controllers", "Icon", "Name"])?;
    } else {
        allowed_fields(page, &["Controllers", "Icon", "Name"])?;
        if !page.contains_key("Controllers") {
            return Err(DeckError::PackageMissing);
        }
    }
    let controllers = page
        .get("Controllers")
        .and_then(Value::as_array)
        .filter(|rows| (1..=2).contains(&rows.len()))
        .ok_or(DeckError::PackageMissing)?;
    let columns = target.key_columns;
    let mut keys = vec![Value::Null; target.key_count];
    let mut dials = vec![Value::Null; target.dial_count];
    let mut seen = BTreeSet::new();
    for controller in controllers {
        let controller = object(Some(controller))?;
        exact_fields(controller, &["Actions", "Type"])?;
        let kind = controller
            .get("Type")
            .and_then(Value::as_str)
            .filter(|kind| matches!(*kind, "Keypad" | "Encoder"))
            .ok_or(DeckError::PackageMissing)?;
        if !seen.insert(kind) {
            return Err(DeckError::PackageMissing);
        }
        let actions = object(controller.get("Actions"))?;
        if actions.len() > MAX_ACTIONS {
            return Err(DeckError::PackageMissing);
        }
        for (coordinate, action) in actions {
            let (column, row) = coordinate_pair(coordinate)?;
            let slot = if kind == "Encoder" {
                if row != 0 || column >= dials.len() {
                    return Err(DeckError::PackageMissing);
                }
                dials.get_mut(column).ok_or(DeckError::PackageMissing)?
            } else {
                let position = row.saturating_mul(columns).saturating_add(column);
                if column >= columns || position >= keys.len() {
                    return Err(DeckError::PackageMissing);
                }
                keys.get_mut(position).ok_or(DeckError::PackageMissing)?
            };
            if !slot.is_null() {
                return Err(DeckError::PackageMissing);
            }
            *slot = project_control(
                action,
                kind,
                coordinate,
                prefix,
                files,
                package,
                package_actions,
                version,
                ids,
                assets,
                action_resources,
            )?;
        }
    }
    let name = checked_text(page.get("Name"), true, 256)?;
    let mut projected = json!({
        "id": ids.next(),
        "keys": keys,
        "dials": dials,
    });
    // An unnamed Elgato page stays unnamed: it shows "Page N" by its
    // position.
    if !name.is_empty()
        && let Some(object) = projected.as_object_mut()
    {
        object.insert(String::from("name"), Value::String(name));
    }
    Ok(projected)
}

#[expect(
    clippy::too_many_arguments,
    reason = "one action conversion uses the archive, owner and id/resource accumulators"
)]
#[expect(
    clippy::too_many_lines,
    reason = "the frozen format-2/3 action projection is kept in auditable source order"
)]
fn project_control(
    value: &Value,
    controller: &str,
    coordinate: &str,
    prefix: &str,
    files: &BTreeMap<String, Vec<u8>>,
    package: &PackageId,
    package_actions: &BTreeSet<&str>,
    version: &str,
    ids: &mut Ids,
    assets: &mut BTreeMap<Digest, Vec<u8>>,
    action_resources: &mut BTreeMap<myxstream_core::values::Id, EmbeddedResources>,
) -> Result<Value, DeckError> {
    let action = object(Some(value))?;
    let allowed = if version == "3.0" {
        [
            "ActionID",
            "LinkedTitle",
            "Name",
            "Plugin",
            "Resources",
            "Settings",
            "State",
            "States",
            "UUID",
        ]
        .as_slice()
    } else {
        [
            "ActionID",
            "LinkedTitle",
            "Name",
            "Settings",
            "State",
            "States",
            "UUID",
        ]
        .as_slice()
    };
    allowed_fields(action, allowed)?;
    let uuid = checked_text(action.get("UUID"), false, 255)?;
    let action_name = checked_text(action.get("Name"), true, 256)?;
    let linked = boolean(action.get("LinkedTitle"), false)?;
    let settings = action.get("Settings").cloned().unwrap_or_else(|| json!({}));
    if !settings.is_object() {
        return Err(DeckError::PackageMissing);
    }
    let states = action
        .get("States")
        .and_then(Value::as_array)
        .filter(|states| (1..=32).contains(&states.len()))
        .ok_or(DeckError::PackageMissing)?;
    let current = action
        .get("State")
        .map_or(Some(0), Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
        .filter(|value| *value < states.len())
        .ok_or(DeckError::PackageMissing)?;
    let mut provider = if package_actions.contains(uuid.as_str()) {
        package.as_str()
    } else {
        "unknown"
    };
    let control_id = ids.next();
    if version == "3.0" {
        if let Some(plugin) = action.get("Plugin") {
            let plugin = object(Some(plugin))?;
            allowed_fields(plugin, &["Name", "UUID", "Version"])?;
            let owner = checked_text(plugin.get("UUID"), false, 255)?;
            if let Some(value) = plugin.get("Name") {
                checked_text(Some(value), true, 256)?;
            }
            if let Some(value) = plugin.get("Version") {
                checked_text(Some(value), true, 64)?;
            }
            if owner != package.as_str() || !package_actions.contains(uuid.as_str()) {
                provider = "unknown";
            }
        }
        if let Some(resources) = action.get("Resources") {
            if provider != package.as_str() {
                return Err(DeckError::PackageMissing);
            }
            let resources = object(Some(resources))?;
            let mut embedded = BTreeMap::new();
            for (key, value) in resources {
                if key.is_empty()
                    || key.chars().nth(128).is_some()
                    || key.chars().any(char::is_control)
                {
                    return Err(DeckError::PackageMissing);
                }
                let path = value.as_str().ok_or(DeckError::PackageMissing)?;
                let relative = strict_resource_path(path)?;
                let candidate = format!("{prefix}/{coordinate}/{relative}");
                let bytes = files.get(&candidate).ok_or(DeckError::PackageMissing)?;
                let basename = Path::new(relative)
                    .file_name()
                    .and_then(std::ffi::OsStr::to_str)
                    .ok_or(DeckError::PackageMissing)?
                    .to_owned();
                // clone: the retained batch owns both the JSON key and admitted archive bytes.
                embedded.insert(key.clone(), (basename, bytes.clone()));
            }
            // clone: the stored control and pending resource map share the source identity.
            let id = myxstream_core::values::Id::new(control_id.clone())
                .map_err(|_| DeckError::PackageMissing)?;
            action_resources.insert(id, embedded);
        }
    }
    let mut projected = Vec::with_capacity(states.len());
    for (index, state) in states.iter().enumerate() {
        let state = object(Some(state))?;
        let image = image_reference(files, prefix, coordinate, index, assets)?;
        projected.push(project_state(state, &action_name, linked, &image)?);
    }
    Ok(json!({
        "id": control_id,
        "action": {"plugin": provider, "uuid": uuid},
        "controller": controller,
        "settings": settings,
        "states": projected,
        "initial_state": current,
    }))
}

fn strict_resource_path(path: &str) -> Result<&str, DeckError> {
    let candidate = Path::new(path);
    if path.is_empty()
        || path.starts_with('/')
        || path.contains(['\\', '\0'])
        || candidate
            .components()
            .any(|component| !matches!(component, std::path::Component::Normal(_)))
    {
        return Err(DeckError::PackageMissing);
    }
    Ok(path)
}

fn project_state(
    source: &Map<String, Value>,
    action_name: &str,
    linked: bool,
    image: &str,
) -> Result<Value, DeckError> {
    allowed_fields(
        source,
        &[
            "FontFamily",
            "FontSize",
            "FontStyle",
            "FontUnderline",
            "OutlineThickness",
            "ShowTitle",
            "Title",
            "TitleAlignment",
            "TitleColor",
        ],
    )?;
    let size = source
        .get("FontSize")
        .map_or(Some(18), Value::as_u64)
        .filter(|size| (1..=96).contains(size))
        .ok_or(DeckError::PackageMissing)?;
    let style = checked_text(source.get("FontStyle"), true, 64)?;
    let title = if let Some(value) = source.get("Title") {
        checked_text(Some(value), true, 1024)?
    } else if linked {
        action_name.to_owned()
    } else {
        String::new()
    };
    let colour = source.get("TitleColor").map_or_else(
        || Ok(rgb_hex(255, 255, 255)),
        |value| checked_text(Some(value), false, 32),
    )?;
    let alignment = source
        .get("TitleAlignment")
        .and_then(Value::as_str)
        .unwrap_or("middle");
    if !matches!(alignment, "top" | "middle" | "bottom") {
        return Err(DeckError::PackageMissing);
    }
    let family = checked_text(source.get("FontFamily"), true, 128)?;
    let family = match family.as_str() {
        "Serif" => "Serif",
        "Mono" => "Mono",
        _ => "Sans",
    };
    let show_title = boolean(source.get("ShowTitle"), true)?;
    let lowered = style.to_lowercase();
    Ok(json!({
        "title": title,
        "show_title": show_title,
        "text": "",
        "colour": colour,
        "background_colour": rgb_hex(0, 0, 0),
        "font_family": family,
        "font_size": size,
        "bold": lowered.contains("bold"),
        "italic": lowered.contains("italic"),
        "alignment": alignment,
        "image": image,
        "image_scale": 100,
        "image_offset_x": 0,
        "image_offset_y": 0,
    }))
}

fn rgb_hex(red: u8, green: u8, blue: u8) -> String {
    format!("#{red:02X}{green:02X}{blue:02X}")
}

fn image_reference(
    files: &BTreeMap<String, Vec<u8>>,
    prefix: &str,
    coordinate: &str,
    state: usize,
    assets: &mut BTreeMap<Digest, Vec<u8>>,
) -> Result<String, DeckError> {
    let candidates = IMAGE_EXTENSIONS
        .iter()
        .map(|extension| format!("{prefix}/{coordinate}/CustomImages/state{state}.{extension}"))
        .filter_map(|name| files.get(&name))
        .collect::<Vec<_>>();
    match candidates.as_slice() {
        [] => Ok(String::new()),
        [bytes] => {
            let digest = Digest::of(bytes);
            // clone: the state reference and staged archive asset independently own the digest and bytes.
            assets.insert(digest.clone(), (*bytes).clone());
            Ok(format!("asset:{}", digest.as_str()))
        }
        _ => Err(DeckError::PackageMissing),
    }
}

fn object_json(bytes: Option<&[u8]>) -> Result<Map<String, Value>, DeckError> {
    let bytes = bytes
        .filter(|bytes| !bytes.is_empty() && bytes.len() <= MAX_MANIFEST_BYTES)
        .ok_or(DeckError::PackageMissing)?;
    parse_member(bytes, ARCHIVE_MEMBER_PARSE_BUDGET)
        .map_err(|_| DeckError::PackageMissing)?
        .as_object()
        .cloned()
        .ok_or(DeckError::PackageMissing)
}

fn object(value: Option<&Value>) -> Result<&Map<String, Value>, DeckError> {
    value
        .and_then(Value::as_object)
        .ok_or(DeckError::PackageMissing)
}

fn exact_fields(object: &Map<String, Value>, fields: &[&str]) -> Result<(), DeckError> {
    if object.len() == fields.len() && fields.iter().all(|field| object.contains_key(*field)) {
        Ok(())
    } else {
        Err(DeckError::PackageMissing)
    }
}

fn allowed_fields(object: &Map<String, Value>, fields: &[&str]) -> Result<(), DeckError> {
    if object.keys().all(|field| fields.contains(&field.as_str())) {
        Ok(())
    } else {
        Err(DeckError::PackageMissing)
    }
}

fn checked_text(value: Option<&Value>, empty: bool, maximum: usize) -> Result<String, DeckError> {
    let value = match value {
        Some(value) => value.as_str().ok_or(DeckError::PackageMissing)?,
        None if empty => "",
        None => return Err(DeckError::PackageMissing),
    };
    if (!empty && value.is_empty())
        || value.chars().nth(maximum).is_some()
        || value.chars().any(char::is_control)
    {
        return Err(DeckError::PackageMissing);
    }
    Ok(value.to_owned())
}

fn boolean(value: Option<&Value>, default: bool) -> Result<bool, DeckError> {
    value.map_or(Ok(default), |value| {
        value.as_bool().ok_or(DeckError::PackageMissing)
    })
}

fn coordinate_pair(value: &str) -> Result<(usize, usize), DeckError> {
    let (column, row) = value.split_once(',').ok_or(DeckError::PackageMissing)?;
    let canonical = |value: &str| {
        (!value.is_empty()
            && value.len() <= 3
            && value.bytes().all(|byte| byte.is_ascii_digit())
            && (value == "0" || !value.starts_with('0')))
        .then(|| value.parse::<usize>().ok())
        .flatten()
    };
    Ok((
        canonical(column).ok_or(DeckError::PackageMissing)?,
        canonical(row).ok_or(DeckError::PackageMissing)?,
    ))
}

#[derive(Debug, Default)]
struct Ids(u64);

impl Ids {
    fn next(&mut self) -> String {
        self.0 = self.0.saturating_add(1);
        format!("{:032x}", self.0)
    }
}

#[cfg(test)]
#[path = "profile_import/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "profile_import/fixture_tests.rs"]
mod fixture_tests;
#[cfg(test)]
pub(crate) use fixture_tests::import_format3_for_test;
