//! The effective manifest of a package: strict JSON after a leading BOM
//! is stripped, the `manifest.linux.json` RFC 7396 merge patch applied to
//! **every** manifest. An unreadable overlay is ignored and changes to
//! identity are refused.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use super::RESERVED_NAMESPACE;
use super::archive::{MAX_MANIFEST_BYTES, ROOT_SUFFIX, normalise_package_path};
use super::links::Links;
use super::unpack::{
    InspectedAction, InspectionSummary, RuntimeKind, UnpackError, UnsupportedRuntime,
};

use myxstream_core::json::{
    Budget, Limits, NumberPolicy, RootRule, UnsafeIntegerPolicy, parse_preserving_charged,
};
use myxstream_ipc::codec::{Value, parse};
use serde_json::Value as ManifestValue;

/// The manifest is not one strict UTF-8 JSON object: the package's report
/// is the unreadable one, not an error.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("package manifest is not strict UTF-8 JSON")]
pub struct UnreadableManifest;

/// A manifest after applying the Linux overlay.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectiveManifest {
    /// The package root without `.sdPlugin`.
    pub plugin_id: String,
    /// The original `manifest.json` (identity is checked against it).
    pub original: Value,
    /// The merged document.
    pub document: Value,
    /// Whether a readable overlay was applied.
    pub overlay_applied: bool,
    /// The overlay replaced or deleted package identity (`UUID`,
    /// `Version` or the action UUID list): a gate refusal.
    pub overlay_changed_identity: bool,
}

const BOM: &[u8] = b"\xEF\xBB\xBF";

/// Parses manifest bytes: one strict JSON object (duplicate members and
/// non-finite numbers refused) after one leading U+FEFF is stripped.
///
/// # Errors
///
/// [`UnreadableManifest`] for anything else.
pub fn parse_manifest(bytes: &[u8]) -> Result<Value, UnreadableManifest> {
    let bytes = bytes.strip_prefix(BOM).unwrap_or(bytes);
    match parse(bytes) {
        Ok(value @ Value::Object(_)) => Ok(value),
        _ => Err(UnreadableManifest),
    }
}

/// Projects the effective manifest of the package rooted at `root`.
///
/// # Errors
///
/// [`UnreadableManifest`] when `manifest.json` is unreadable; an unreadable
/// overlay is ignored.
pub fn project(
    manifest: &[u8],
    linux_overlay: Option<&[u8]>,
    root: &str,
) -> Result<EffectiveManifest, UnreadableManifest> {
    let original = parse_manifest(manifest)?;
    let plugin_id = root
        .strip_suffix(super::archive::ROOT_SUFFIX)
        .unwrap_or(root)
        .to_owned();
    let overlay = linux_overlay.and_then(|bytes| parse_manifest(bytes).ok());
    let overlay_applied = overlay.is_some();
    let document = match overlay {
        Some(patch) => merge_patch(&original, patch),
        // clone: the original stays the identity reference.
        None => original.clone(),
    };
    let overlay_changed_identity = overlay_applied
        && (Member::PluginUuid.member(&document) != Member::PluginUuid.member(&original)
            || Member::Version.member(&document) != Member::Version.member(&original)
            || action_ids(&document) != action_ids(&original));
    Ok(EffectiveManifest {
        plugin_id,
        original,
        document,
        overlay_applied,
        overlay_changed_identity,
    })
}

// This lists the fields interpreted explicitly outside the typed action schema.
macro_rules! members {
    ($( $member:ident, $key:literal, $kind:ident $(, $parent:literal)?; )*) => {
        /// Fields interpreted by the SDK manifest parser and its consumers.
        #[derive(Clone, Copy, Debug)]
        pub enum Member {
            $(#[doc = concat!($($parent,)? $key)] $member,)*
        }

        impl Member {
            /// The member's key in its containing object.
            #[must_use]
            pub const fn key(self) -> &'static str {
                match self { $(Self::$member => $key,)* }
            }

            #[cfg(test)]
            pub(crate) const INVENTORY: &[(crate::capabilities::Kind, &str)] = &[
                $((crate::capabilities::Kind::$kind, concat!($($parent,)? $key)),)*
            ];
        }
    };
}

members! {
    Actions, "Actions", PluginManifest;
    Applications, "ApplicationsToMonitor", PluginManifest;
    Author, "Author", PluginManifest;
    CodePath, "CodePath", PluginManifest;
    CodePathLin, "CodePathLin", PluginManifest;
    CodePaths, "CodePaths", PluginManifest;
    DeviceNamespace, "DeviceNamespace", PluginManifest;
    PluginExtension, "x-myxstream", PluginManifest;
    PluginIcon, "Icon", PluginManifest;
    PluginName, "Name", PluginManifest;
    PluginPage, "PropertyInspectorPath", PluginManifest;
    PluginUuid, "UUID", PluginManifest;
    Profiles, "Profiles", PluginManifest;
    ProfileAutoInstall, "AutoInstall", PluginManifest, "Profiles[].";
    ProfileDeviceType, "DeviceType", PluginManifest, "Profiles[].";
    ProfileName, "Name", PluginManifest, "Profiles[].";
    ProfileReadonly, "Readonly", PluginManifest, "Profiles[].";
    ProfileSwitchPreference, "DontAutoSwitchWhenInstalled", PluginManifest, "Profiles[].";
    SettingsWindow, "HasSettingsInterface", PluginManifest;
    Software, "Software", PluginManifest;
    SoftwareMinimum, "MinimumVersion", PluginManifest, "Software.";
    Version, "Version", PluginManifest;
    ActionExtension, "x-myxstream", ActionManifest;
    ActionIcon, "Icon", ActionManifest;
    ActionName, "Name", ActionManifest;
    ActionPage, "PropertyInspectorPath", ActionManifest;
    ActionUuid, "UUID", ActionManifest;
    Controllers, "Controllers", ActionManifest;
    Encoder, "Encoder", ActionManifest;
    KeyLogic, "SupportedInKeyLogicActions", ActionManifest;
    States, "States", ActionManifest;
    StateFontSize, "FontSize", ActionManifest, "States[].";
    StateFontStyle, "FontStyle", ActionManifest, "States[].";
    StateImage, "Image", ActionManifest, "States[].";
    StateShowTitle, "ShowTitle", ActionManifest, "States[].";
    StateTitle, "Title", ActionManifest, "States[].";
    StateTitleAlignment, "TitleAlignment", ActionManifest, "States[].";
    StateTitleColor, "TitleColor", ActionManifest, "States[].";
}

impl Member {
    /// Looks up this field in the number-preserving manifest.
    #[must_use]
    pub fn get(self, value: &ManifestValue) -> Option<&ManifestValue> {
        value.get(self.key())
    }

    /// Looks up this field in the strict manifest value.
    #[must_use]
    pub fn member(self, value: &Value) -> Option<&Value> {
        value.member(self.key())
    }
}

/// Whether a bundled profile requests automatic installation.
#[must_use]
pub fn profile_auto_install(profile: &ManifestValue) -> bool {
    Member::ProfileAutoInstall
        .get(profile)
        .and_then(ManifestValue::as_bool)
        .unwrap_or(true)
}

fn action_ids(manifest: &Value) -> Option<Vec<Option<&Value>>> {
    match Member::Actions.member(manifest) {
        Some(Value::Array(actions)) => Some(
            actions
                .iter()
                .map(|action| match action {
                    Value::Object(_) => Member::ActionUuid.member(action),
                    _ => None,
                })
                .collect(),
        ),
        _ => None,
    }
}

/// RFC 7396 JSON Merge Patch: an object patch merges member by member
/// (`null` deletes), anything else replaces. Member order: existing members
/// keep their place, new ones follow in patch order.
///
/// Linear in the size of both documents: the
/// target's members are indexed by name (the strict codec refuses duplicate
/// names, so the index is exact), deletions leave a hole that one final pass
/// compacts, and each target member is moved into the result, not cloned.
#[must_use]
pub fn merge_patch(target: &Value, patch: Value) -> Value {
    // clone: the merge builds a new document; the target is kept.
    merge_owned(target.clone(), patch)
}

fn merge_owned(target: Value, patch: Value) -> Value {
    let Value::Object(patch_members) = patch else {
        return patch;
    };
    let mut slots: Vec<Option<(String, Value)>> = match target {
        Value::Object(members) => members.into_iter().map(Some).collect(),
        _ => Vec::new(),
    };
    let mut index: HashMap<String, usize> = slots
        .iter()
        .enumerate()
        // clone: the index owns each name beside the member list.
        .filter_map(|(position, slot)| slot.as_ref().map(|(name, _)| (name.clone(), position)))
        .collect();
    for (name, value) in patch_members {
        match (value, index.get(&name).copied()) {
            (Value::Null, Some(position)) => {
                if let Some(slot) = slots.get_mut(position) {
                    *slot = None;
                }
                index.remove(&name);
            }
            (Value::Null, None) => {}
            (value, Some(position)) => {
                if let Some(Some((_, existing))) = slots.get_mut(position) {
                    let current = std::mem::replace(existing, Value::Null);
                    *existing = merge_owned(current, value);
                }
            }
            (value, None) => {
                let merged = merge_owned(Value::Null, value);
                // clone: the index and the member list both own the name.
                index.insert(name.clone(), slots.len());
                slots.push(Some((name, merged)));
            }
        }
    }
    Value::Object(slots.into_iter().flatten().collect())
}

/// Selects the build target's `CodePaths` entry, then `CodePathLin`,
/// then `CodePath`.
#[must_use]
pub fn selected_linux_entrypoint(document: &Value) -> Option<&Value> {
    selected_entrypoint_for(document, env!("MYXSTREAM_PLUGIN_TARGET"))
}

fn selected_entrypoint_for<'a>(document: &'a Value, target: &str) -> Option<&'a Value> {
    match Member::CodePaths.member(document) {
        Some(Value::Object(_)) => {
            if let Some(candidate) = Member::CodePaths
                .member(document)
                .and_then(|paths| paths.member(target))
                .filter(|value| !matches!(value, Value::Null))
            {
                return Some(candidate);
            }
        }
        Some(Value::Null) | None => {}
        Some(other) => return Some(other),
    }
    Member::CodePathLin
        .member(document)
        .filter(|value| !matches!(value, Value::Null))
        .or_else(|| {
            Member::CodePath
                .member(document)
                .filter(|value| !matches!(value, Value::Null))
        })
}

pub(super) fn package_folder_id(basename: &str) -> Result<String, UnpackError> {
    let id = basename
        .strip_suffix(ROOT_SUFFIX)
        .ok_or(UnpackError::PluginId)?;
    if !id.split('.').all(|label| {
        !label.is_empty()
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    }) {
        return Err(UnpackError::PluginId);
    }
    if reserved_id(id) {
        return Err(UnpackError::ReservedIdentity);
    }
    Ok(id.to_owned())
}

fn reserved_id(id: &str) -> bool {
    let Some(prefix) = id.get(..RESERVED_NAMESPACE.len()) else {
        return false;
    };
    prefix.eq_ignore_ascii_case(RESERVED_NAMESPACE)
        && matches!(
            id.as_bytes().get(RESERVED_NAMESPACE.len()),
            None | Some(b'.')
        )
}

pub(super) fn inspect_staged_manifest(
    folder: &Path,
    id: String,
    links: &Links,
) -> Result<InspectionSummary, UnpackError> {
    let bytes = manifest_bytes(folder, "manifest.json")?.ok_or(UnpackError::Manifest)?;
    let original = parse_inspection_manifest(&bytes).ok_or(UnpackError::Manifest)?;
    let document = if let Some(patch) = manifest_bytes(folder, "manifest.linux.json")?
        .and_then(|bytes| parse_inspection_manifest(&bytes))
    {
        // clone: compare the merged identity against the original manifest.
        let mut merged = original.clone();
        merge_inspection_manifest(&mut merged, patch);
        if Member::PluginUuid.get(&original) != Member::PluginUuid.get(&merged)
            || Member::Version.get(&original) != Member::Version.get(&merged)
            || inspection_action_ids(&original) != inspection_action_ids(&merged)
        {
            return Err(UnpackError::OverlayIdentity);
        }
        merged
    } else {
        original
    };

    let has_page = |field: Member, value: &ManifestValue| {
        field
            .get(value)
            .and_then(ManifestValue::as_str)
            .and_then(normalise_package_path)
            .and_then(|path| links.resolve(&path))
            .is_some_and(|path| folder.join(path).is_file())
    };
    let (runtime, entry_point) = inspect_entry(folder, &document, links)?;
    let mut has_settings_page = has_page(Member::PluginPage, &document);
    let mut actions = Vec::new();
    if let Some(entries) = Member::Actions
        .get(&document)
        .and_then(ManifestValue::as_array)
    {
        for entry in entries {
            let uuid = Member::ActionUuid
                .get(entry)
                .and_then(ManifestValue::as_str);
            if uuid.is_some_and(reserved_id) {
                return Err(UnpackError::ReservedIdentity);
            }
            has_settings_page |= has_page(Member::ActionPage, entry);
            if !matches!(runtime, RuntimeKind::Unsupported(_)) {
                validate_inspected_controllers(entry)?;
            }
            let controllers = match Member::Controllers.get(entry) {
                None => vec!["Keypad".to_owned()],
                Some(ManifestValue::Array(controllers)) => controllers
                    .iter()
                    .filter_map(ManifestValue::as_str)
                    .map(str::to_owned)
                    .collect(),
                _ => Vec::new(),
            };
            actions.push(InspectedAction {
                uuid: uuid.map(str::to_owned),
                name: display_scalar(Member::ActionName.get(entry)),
                controllers,
            });
        }
    }

    Ok(InspectionSummary {
        id,
        name: display_scalar(Member::PluginName.get(&document)),
        author: display_scalar(Member::Author.get(&document)),
        version: display_scalar(Member::Version.get(&document)),
        runtime,
        entry_point: entry_point.map(PathBuf::from),
        actions,
        has_settings_page,
        unprovided_capabilities: if matches!(runtime, RuntimeKind::Unsupported(_)) {
            Vec::new()
        } else {
            crate::capabilities::declared(&document)
        },
        warnings: Vec::new(),
        skipped_links: Vec::new(),
    })
}

fn validate_inspected_controllers(entry: &ManifestValue) -> Result<(), UnpackError> {
    use myxstream_actions::{Controller, manifest::ActionManifest};

    let controllers = match Member::Controllers.get(entry) {
        None => vec![Controller::Keypad],
        Some(value) => {
            // clone: the typed controller decoder consumes its input.
            serde_json::from_value(value.clone()).map_err(|_| UnpackError::Controllers)?
        }
    };
    let has_encoder = Member::Encoder
        .get(entry)
        .is_some_and(|value| !value.is_null());
    ActionManifest::validate_controllers(&controllers, has_encoder)
        .map_err(|_| UnpackError::Controllers)
}

/// The installed action manifest, selected runtime and advisory disclosures.
#[derive(Debug)]
pub struct InstalledManifest {
    /// Admitted actions and their settings pages.
    pub manifest: myxstream_actions::manifest::Manifest,
    /// Entry classification for the current host.
    pub runtime: RuntimeKind,
    /// Selected path relative to the package.
    pub entry: Option<PathBuf>,
    /// Stable ids of relevant unprovided SDK declarations.
    pub unprovided_capabilities: Vec<&'static str>,
}

/// Re-read a directly installed package's manifest and classify its Linux entry.
///
/// # Errors
/// The folder identity, manifest or entry could not be read safely.
pub fn load_installed(folder: &Path) -> Result<InstalledManifest, UnpackError> {
    let name = folder
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .ok_or(UnpackError::PluginId)?;
    package_folder_id(name)?;
    let original =
        installed_manifest_bytes(folder, "manifest.json")?.ok_or(UnpackError::Manifest)?;
    let overlay = installed_manifest_bytes(folder, "manifest.linux.json")?;
    let effective =
        project(&original, overlay.as_deref(), name).map_err(|_| UnpackError::Manifest)?;
    if effective.overlay_changed_identity {
        return Err(UnpackError::OverlayIdentity);
    }
    let selected = selected_linux_entrypoint(&effective.document);
    let mut entry_path = selected.and_then(|value| match value {
        Value::String(value) => normalise_package_path(value),
        _ => None,
    });
    let entry = if Member::DeviceNamespace
        .member(&effective.document)
        .is_some_and(|value| !matches!(value, Value::Null))
    {
        entry_path = None;
        RuntimeKind::Unsupported(UnsupportedRuntime::DeviceDriver)
    } else {
        match &entry_path {
            None if selected.is_none() => RuntimeKind::Unsupported(UnsupportedRuntime::NoEntry),
            None => RuntimeKind::Unsupported(UnsupportedRuntime::InvalidEntry),
            Some(path) => match installed_resource_path(folder, path) {
                Some(resolved) => classify_entry(path, &resolved)?,
                None => RuntimeKind::Unsupported(UnsupportedRuntime::MissingEntry),
            },
        }
    };
    let document = serde_json::to_value(effective.document).map_err(|_| UnpackError::Manifest)?;
    let unprovided_capabilities = if matches!(entry, RuntimeKind::Unsupported(_)) {
        Vec::new()
    } else {
        crate::capabilities::declared(&document)
    };
    let mut manifest = crate::launch::decode_native_action_manifest(document)
        .map_err(|_| UnpackError::Manifest)?;
    if manifest
        .actions
        .iter()
        .any(|action| reserved_id(action.uuid.as_str()))
    {
        return Err(UnpackError::ReservedIdentity);
    }
    manifest.extension = None;
    for action in &mut manifest.actions {
        action.extension = None;
        action
            .controllers
            .retain(|controller| *controller != myxstream_actions::Controller::Neo);
    }
    manifest
        .actions
        .retain(|action| !action.controllers.is_empty());
    Ok(InstalledManifest {
        manifest,
        runtime: entry,
        entry: entry_path.map(PathBuf::from),
        unprovided_capabilities,
    })
}

fn installed_manifest_bytes(folder: &Path, file: &str) -> Result<Option<Vec<u8>>, UnpackError> {
    myxstream_store::atomic::read_regular_file(folder, &folder.join(file), MAX_MANIFEST_BYTES)
        .map_err(|_| UnpackError::Manifest)
}

/// Resolve a packaged regular file, following only links that stay inside the package.
#[must_use]
pub fn installed_resource_path(folder: &Path, reference: &str) -> Option<PathBuf> {
    let name = normalise_package_path(reference)?;
    let root = folder.canonicalize().ok()?;
    let path = root.join(name).canonicalize().ok()?;
    (path.starts_with(root) && path.is_file()).then_some(path)
}

fn parse_inspection_manifest(bytes: &[u8]) -> Option<ManifestValue> {
    let limits = Limits {
        root: RootRule::Object,
        numbers: NumberPolicy {
            unsafe_integers: UnsafeIntegerPolicy::Preserve,
        },
        ..Limits::IPC
    };
    parse_preserving_charged(
        bytes.strip_prefix(BOM).unwrap_or(bytes),
        limits,
        &mut Budget::new(limits.max_heap_bytes),
    )
    .ok()
}

// RFC 7396 as in merge_patch above, using the shared parser's number-preserving tree.
fn merge_inspection_manifest(target: &mut ManifestValue, patch: ManifestValue) {
    let ManifestValue::Object(patch) = patch else {
        *target = patch;
        return;
    };
    if !target.is_object() {
        *target = ManifestValue::Object(serde_json::Map::new());
    }
    if let Some(object) = target.as_object_mut() {
        for (key, value) in patch {
            if value.is_null() {
                object.remove(&key);
            } else {
                merge_inspection_manifest(object.entry(key).or_insert(ManifestValue::Null), value);
            }
        }
    }
}

fn inspection_action_ids(document: &ManifestValue) -> Option<Vec<Option<&ManifestValue>>> {
    Some(
        Member::Actions
            .get(document)?
            .as_array()?
            .iter()
            .map(|entry| Member::ActionUuid.get(entry))
            .collect(),
    )
}

fn display_scalar(value: Option<&ManifestValue>) -> Option<String> {
    match value? {
        ManifestValue::String(value) => Some(value.to_owned()),
        ManifestValue::Number(value) => Some(value.to_string()),
        _ => None,
    }
}

fn manifest_bytes(folder: &Path, name: &str) -> Result<Option<Vec<u8>>, UnpackError> {
    let file = match File::open(folder.join(name)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(UnpackError::Staging),
    };
    if !file.metadata().map_err(|_| UnpackError::Staging)?.is_file() {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    let count = file
        .take(MAX_MANIFEST_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| UnpackError::Staging)?;
    if u64::try_from(count).map_or(true, |count| count > MAX_MANIFEST_BYTES) {
        return Err(UnpackError::ManifestSize);
    }
    Ok(Some(bytes))
}

fn inspect_entry(
    folder: &Path,
    document: &ManifestValue,
    links: &Links,
) -> Result<(RuntimeKind, Option<String>), UnpackError> {
    use UnsupportedRuntime::{DeviceDriver, InvalidEntry, MissingEntry, NoEntry};

    if Member::DeviceNamespace
        .get(document)
        .is_some_and(|value| !value.is_null())
    {
        return Ok((RuntimeKind::Unsupported(DeviceDriver), None));
    }

    let target = Member::CodePaths
        .get(document)
        .and_then(|paths| match paths {
            ManifestValue::Object(paths) => paths.get(env!("MYXSTREAM_PLUGIN_TARGET")),
            other => Some(other),
        });
    let selected = [
        target,
        Member::CodePathLin.get(document),
        Member::CodePath.get(document),
    ]
    .into_iter()
    .flatten()
    .find(|value| !value.is_null());
    let path = match selected {
        None => return Ok((RuntimeKind::Unsupported(NoEntry), None)),
        Some(ManifestValue::String(path)) => normalise_package_path(path),
        Some(_) => None,
    };
    let Some(path) = path else {
        return Ok((RuntimeKind::Unsupported(InvalidEntry), None));
    };

    let Some(resolved) = links.resolve(&path) else {
        return Ok((RuntimeKind::Unsupported(MissingEntry), Some(path)));
    };
    let absolute = folder.join(resolved);
    if !absolute.is_file() {
        return Ok((RuntimeKind::Unsupported(MissingEntry), Some(path)));
    }
    Ok((classify_entry(&path, &absolute)?, Some(path)))
}

fn classify_entry(path: &str, absolute: &Path) -> Result<RuntimeKind, UnpackError> {
    let suffix = Path::new(path).extension().and_then(|ext| ext.to_str());
    match suffix.map(str::to_ascii_lowercase).as_deref() {
        Some("html" | "htm") => return Ok(RuntimeKind::Unsupported(UnsupportedRuntime::Html)),
        Some("exe") => return Ok(RuntimeKind::Unsupported(UnsupportedRuntime::WindowsPe)),
        Some("js" | "mjs" | "cjs") => return Ok(RuntimeKind::Node),
        _ => {}
    }
    let reader = File::open(absolute).map_err(|_| UnpackError::Staging)?;
    let mut header = Vec::with_capacity(64);
    reader
        .take(64)
        .read_to_end(&mut header)
        .map_err(|_| UnpackError::Staging)?;
    Ok(classify_binary(&header))
}

fn classify_binary(header: &[u8]) -> RuntimeKind {
    use UnsupportedRuntime::{ElfMismatch, Format, MachO, WindowsPe};
    if header.starts_with(b"#!") || native_elf(header) {
        return RuntimeKind::Native;
    }
    let format = match header {
        [0x7f, b'E', b'L', b'F', ..] => ElfMismatch,
        [b'M', b'Z', ..] => WindowsPe,
        [0xfe, 0xed, 0xfa, 0xce | 0xcf, ..] | [0xce | 0xcf, 0xfa, 0xed, 0xfe, ..] => MachO,
        _ => Format,
    };
    RuntimeKind::Unsupported(format)
}

// ELF identification and the shared beginning of 32/64-bit ELF headers.
// Check the header and entry address. The launcher reports loader, library
// and executable errors.
fn native_elf(header: &[u8]) -> bool {
    let (class, header_size, entry_end) = if usize::BITS == 64 {
        (2, 64, 32)
    } else {
        (1, 52, 28)
    };
    let order = if u16::from_ne_bytes([1, 0]) == 1 {
        1
    } else {
        2
    };
    let machine: u16 = match std::env::consts::ARCH {
        "x86_64" => 62,
        "x86" => 3,
        "aarch64" => 183,
        "arm" => 40,
        "riscv32" | "riscv64" => 243,
        "powerpc" => 20,
        "powerpc64" => 21,
        "s390x" => 22,
        "loongarch64" => 258,
        "mips" | "mips64" => 8,
        "sparc" => 2,
        "sparc64" => 43,
        _ => return false,
    };
    header.len() >= header_size
        && matches!(header, [0x7f, b'E', b'L', b'F', bits, endian, 1, 0 | 3, ..]
            if *bits == class && *endian == order)
        && matches!(header.get(16..20), Some([kind_lo, kind_hi, machine_lo, machine_hi])
            if matches!(u16::from_ne_bytes([*kind_lo, *kind_hi]), 2 | 3)
                && u16::from_ne_bytes([*machine_lo, *machine_hi]) == machine)
        && header
            .get(24..entry_end)
            .is_some_and(|bytes| bytes.iter().any(|byte| *byte != 0))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod runtime_tests;
