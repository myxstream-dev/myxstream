//! Named renderers of the deck authoring leaves.
//!
//! Each renderer reads a [`PlainValue`] from the DTO or projection. Daemon
//! strings are already sanitised.

use myxstream_ipc::dto::deck::backup::{
    BackupPluginIds, InspectionResult, PLUGIN_SETTINGS_RESTORE_WARNING, RestoreDeviceResult,
};
use myxstream_ipc::types::PackageId;

use crate::output::PlainValue;

/// A member's plain value, or the default for a missing member.
fn get_or(value: &PlainValue, name: &str, default: &str) -> String {
    value
        .get(name)
        .map_or_else(|| default.to_owned(), PlainValue::display)
}

/// A truthy member's plain value, or the default.
fn or_else(value: &PlainValue, name: &str, default: &str) -> String {
    value
        .get(name)
        .filter(|member| member.is_truthy())
        .map_or_else(|| default.to_owned(), PlainValue::display)
}

/// `d.get(name) is True`.
fn is_true(value: &PlainValue, name: &str) -> bool {
    matches!(value.get(name), Some(PlainValue::Bool(true)))
}

/// `d.get(name)` truthy.
fn truthy(value: &PlainValue, name: &str) -> bool {
    value.get(name).is_some_and(PlainValue::is_truthy)
}

/// `d.get(name, {})` when it is a dict, else `{}`.
fn dict<'a>(value: &'a PlainValue, name: &str) -> &'a PlainValue {
    static EMPTY: PlainValue = PlainValue::Dict(Vec::new());
    match value.get(name) {
        Some(member @ PlainValue::Dict(_)) => member,
        _ => &EMPTY,
    }
}

/// `d.get(name)` when it is a list, else `[]`.
fn list<'a>(value: &'a PlainValue, name: &str) -> &'a [PlainValue] {
    match value.get(name) {
        Some(PlainValue::List(items)) => items,
        _ => &[],
    }
}

/// The inventory text over the `deck.snapshot` result: `revision` ←
/// `catalogRevision`; per `devices[]` row `id` ← `deviceId`, `name`,
/// `serial`, `connected`, `descriptor.id` ← `descriptorId`. The
/// `Inventory error:` line has no source on the wire.
pub(super) fn inventory(snapshot: &PlainValue) -> String {
    let mut lines = vec![format!(
        "Catalogue revision: {}",
        get_or(snapshot, "catalogRevision", "unknown")
    )];
    let devices = list(snapshot, "devices");
    if devices.is_empty() {
        lines.push(String::from("No remembered Control Desk devices."));
    }
    for device in devices {
        if !matches!(device, PlainValue::Dict(_)) {
            continue;
        }
        let connected = if is_true(device, "connected") {
            "connected"
        } else {
            "disconnected"
        };
        lines.push(format!(
            "{}  {}  serial={}  {connected}  descriptor={}",
            get_or(device, "deviceId", ""),
            get_or(device, "name", ""),
            get_or(device, "serial", ""),
            get_or(device, "descriptorId", "unknown"),
        ));
    }
    lines.join("\n")
}

/// The device status text over one `deck.snapshot` `devices[]` row (`DeviceState`)
/// and the snapshot's `status.sessionLock` (`lock`): `vid`, `pid` ←
/// `usb.*` (0 when `usb` is null); `displayState` ← `display.state`;
/// `brightness`, `sleepOnLock`, `sleepAfterMinutes`, `swipeChangesPage` ←
/// `settings.*`; `lockDetection` ← `lock`.
pub(super) fn device_status(row: &PlainValue, lock: &PlainValue) -> String {
    let settings = dict(row, "settings");
    let usb = dict(row, "usb");
    let hex = |name: &str| match usb.get(name) {
        Some(PlainValue::Int(value)) => format!("{value:04x}"),
        _ => String::from("0000"),
    };
    let sleep_text = if is_true(settings, "sleepOnLock") {
        if is_true(lock, "available") {
            String::from("when the desktop locks")
        } else {
            format!(
                "when the desktop locks (lock detection unavailable: {})",
                get_or(lock, "reason", "")
            )
        }
    } else {
        match settings.get("sleepAfterMinutes") {
            None | Some(PlainValue::Int(0)) => String::from("never"),
            Some(minutes) => format!("after {} minute(s)", minutes.display()),
        }
    };
    let model = match row.get("model") {
        Some(model) if model.is_truthy() => model.display(),
        _ => get_or(row, "descriptorId", "unknown"),
    };
    let mut lines = vec![
        format!("Device: {}", get_or(row, "name", "")),
        format!(
            "Connection: {}",
            if truthy(row, "connected") {
                "connected"
            } else {
                "offline"
            }
        ),
        format!("Model: {model}"),
        format!("Serial: {}", get_or(row, "serial", "")),
        format!("USB: {}:{}", hex("vid"), hex("pid")),
        format!("Firmware: {}", or_else(row, "firmware", "unavailable")),
        format!(
            "Display: {} · brightness {}%",
            get_or(dict(row, "display"), "state", "unknown"),
            get_or(settings, "brightness", "unknown")
        ),
    ];
    if settings.get("colourTrim").is_some() {
        let trim = dict(settings, "colourTrim");
        let gamma = match trim.get("gamma") {
            Some(PlainValue::Int(value)) => format!("{}.{:02}", value / 100, value.abs() % 100),
            _ => String::from("unknown"),
        };
        lines.push(format!(
            "Colour trim: red {}% · green {}% · blue {}% · gamma {gamma}",
            get_or(trim, "red", "unknown"),
            get_or(trim, "green", "unknown"),
            get_or(trim, "blue", "unknown")
        ));
    }
    lines.extend([
        format!("Idle sleep: {sleep_text}"),
        format!(
            "Swipe changes page: {}",
            if truthy(settings, "swipeChangesPage") {
                "on"
            } else {
                "off"
            }
        ),
        format!("Render: {}", or_else(row, "renderError", "ready")),
    ]);
    lines.join("\n")
}

/// The screensaver text over the object `deck device screensaver show` builds.
/// The `background` member is always present in `ScreensaverSettings`, so
/// no default colour is needed.
pub(super) fn screensaver(view: &PlainValue) -> String {
    let policy = dict(view, "screensaver");
    [
        format!("Device: {}", get_or(view, "serial", "")),
        format!(
            "Screensaver: {}",
            if is_true(policy, "enabled") {
                "enabled"
            } else {
                "disabled"
            }
        ),
        format!(
            "Idle timeout: {} minute(s)",
            get_or(policy, "timeoutMinutes", "5")
        ),
        format!(
            "Source: {}",
            or_else(policy, "asset", "built-in myXstream branding")
        ),
        format!(
            "Placement: {} · background {}",
            get_or(policy, "fit", "fit"),
            get_or(policy, "background", "")
        ),
        format!("Display: {}", get_or(view, "displayState", "unknown")),
    ]
    .join("\n")
}

/// The display text of `BackupInspection.compatibility`.
fn compatibility_text(value: Option<&PlainValue>) -> String {
    match value {
        Some(PlainValue::Str(token)) if token == "identical_type" => {
            String::from("Identical device type")
        }
        Some(PlainValue::Str(token)) if token == "different_type" => {
            String::from("Device type or capabilities differ")
        }
        Some(other) => other.display(),
        None => String::new(),
    }
}

/// The device backup text: `fields` is the `summary` (create) or `inspection`
/// (inspect, restore); `name` ← `deviceName`; `revision` is the inspection's
/// `catalogRevision` (inspect) or the restore result's (restore).
pub(super) fn device_backup(
    fields: &PlainValue,
    operation: &str,
    revision: Option<&PlainValue>,
) -> String {
    let heading = match operation {
        "create" => "Device backup created",
        "inspect" => "Device backup inspected",
        _ => "Device backup restored",
    };
    let field = |name: &str| get_or(fields, name, "");
    let mut lines = vec![
        format!("{heading}: {}", field("deviceName")),
        format!("Model: {} ({})", field("model"), field("descriptorId")),
        format!(
            "Profiles: {} · pages {} · controls {}",
            field("profileCount"),
            field("pageCount"),
            field("controlCount")
        ),
        format!("Unplaced controls: {}", field("unplacedCount")),
        format!(
            "Resources: {} · archive bytes {}",
            field("resourceCount"),
            field("bytes")
        ),
    ];
    if operation != "create" {
        lines.push(format!(
            "Compatibility: {} · {}",
            if truthy(fields, "compatible") {
                "compatible"
            } else {
                "incompatible"
            },
            compatibility_text(fields.get("compatibility"))
        ));
        lines.push(format!(
            "Source: {} · target: {}",
            field("sourceModel"),
            field("targetModel")
        ));
    }
    let revision = revision.map_or_else(String::new, PlainValue::display);
    match operation {
        "inspect" => lines.push(format!("Target catalogue revision: {revision}")),
        "restore" => lines.push(format!("Catalogue revision: {revision}")),
        _ => {}
    }
    lines.join("\n")
}

/// The plugin contents lines of the device backup text.
pub(super) fn backup_plugin_contents(text: &mut String, packages: &BackupPluginIds, created: bool) {
    push_package_ids(text, "Plugin settings", packages);
    if created && !packages.as_slice().is_empty() {
        text.push_str("\nThis backup contains plugin settings that can include sign-in details for the plugins listed, so keep the file private.");
    }
}

pub(super) fn backup_restore_warning(inspection: &InspectionResult) -> Option<String> {
    inspection
        .plugin_settings_disclosure()
        .map(|plugins| format!("{PLUGIN_SETTINGS_RESTORE_WARNING}\n{plugins}"))
}

pub(super) fn backup_plugin_outcomes(text: &mut String, result: &RestoreDeviceResult) {
    push_package_ids(
        text,
        "Plugin settings newly written",
        &result.plugin_settings_restored,
    );
    push_package_ids(
        text,
        "Plugin settings replaced",
        &result.plugin_settings_replaced,
    );
    push_package_ids(
        text,
        "Plugin settings failed",
        &result.plugin_settings_failed,
    );
}

fn push_package_ids(text: &mut String, label: &str, packages: &BackupPluginIds) {
    let packages = packages.as_slice();
    text.push('\n');
    text.push_str(label);
    text.push_str(": ");
    if packages.is_empty() {
        text.push_str("none");
    } else {
        text.push_str(
            &packages
                .iter()
                .map(PackageId::as_str)
                .collect::<Vec<_>>()
                .join(", "),
        );
    }
}

/// The authoring text over the authoring projection.
pub(super) fn authoring(projection: &PlainValue) -> String {
    let yes_no = |value: &PlainValue, name: &str| if is_true(value, name) { "yes" } else { "no" };
    let mut lines = vec![
        format!(
            "Device: {} (serial={})",
            get_or(projection, "deviceId", ""),
            get_or(projection, "serial", "")
        ),
        format!(
            "Catalogue revision: {}",
            get_or(projection, "revision", "unknown")
        ),
        format!("Active: {}", yes_no(projection, "active")),
        format!(
            "Live profile: {}",
            or_else(projection, "liveProfileId", "none")
        ),
        format!("Live page: {}", or_else(projection, "livePageId", "none")),
    ];
    let profiles = list(projection, "profiles");
    if profiles.is_empty() {
        lines.push(String::from("Profiles: none"));
    } else {
        lines.push(format!("Profiles: {}", profiles.len()));
        for profile in profiles {
            if !matches!(profile, PlainValue::Dict(_)) {
                continue;
            }
            lines.push(format!(
                "{}  {}  published={}  draft={}  base={}  pages={}  controls={}  unplaced={}  undo={}  redo={}  dirty={}",
                get_or(profile, "id", ""),
                get_or(profile, "name", ""),
                get_or(profile, "publishedRevision", ""),
                get_or(profile, "draftRevision", ""),
                get_or(profile, "basePublishedRevision", ""),
                get_or(profile, "pageCount", "0"),
                get_or(profile, "controlCount", "0"),
                get_or(profile, "unplacedCount", "0"),
                yes_no(profile, "canUndo"),
                yes_no(profile, "canRedo"),
                yes_no(profile, "dirty"),
            ));
        }
    }
    match projection.get("deployment") {
        Some(PlainValue::Dict(members)) if !members.is_empty() => lines.push(format!(
            "Deployment: {}",
            members
                .iter()
                .map(|(key, value)| format!("{key}={}", value.display()))
                .collect::<Vec<_>>()
                .join("  ")
        )),
        _ => match projection.get("deploymentStatus") {
            None | Some(PlainValue::Null) => {}
            Some(status) => lines.push(format!("Deployment: {}", status.display())),
        },
    }
    if truthy(projection, "error") {
        lines.push(format!(
            "Authoring error: {}",
            get_or(projection, "error", "")
        ));
    }
    lines.join("\n")
}

/// The context text over the context projection. A non-dict input
/// falls back to the generic renderer.
pub(super) fn context(projection: &PlainValue) -> String {
    if !matches!(projection, PlainValue::Dict(_)) {
        return crate::output::render_generic(projection);
    }
    let policy = dict(projection, "policy");
    let decision = dict(projection, "decision");
    let rules = list(policy, "rules");
    let mut lines = vec![
        format!("Device: {}", get_or(projection, "serial", "")),
        format!(
            "Catalogue revision: {}",
            get_or(projection, "revision", "unknown")
        ),
        format!(
            "Automatic profiles: {}",
            if truthy(policy, "enabled") {
                "enabled"
            } else {
                "disabled"
            }
        ),
        format!(
            "Default profile: {}",
            or_else(policy, "defaultProfileId", "ordinary live profile")
        ),
        format!(
            "Decision: {} · {}",
            get_or(decision, "mode", "unknown"),
            get_or(decision, "reason", "")
        ),
        format!(
            "Effective profile: {}",
            match decision.get("effectiveProfileName") {
                Some(name) if name.is_truthy() => name.display(),
                _ => or_else(decision, "effectiveProfileId", "none"),
            }
        ),
        format!(
            "Desktop context: {} · workspace {}",
            or_else(decision, "applicationClass", "none"),
            or_else(decision, "workspace", "none")
        ),
        format!("Rules: {}", rules.len()),
    ];
    for rule in rules {
        lines.push(format!(
            "{}  {}  priority={}  class={}  workspace={}  profile={}  {}",
            get_or(rule, "id", ""),
            get_or(rule, "name", ""),
            get_or(rule, "priority", ""),
            get_or(rule, "applicationClass", ""),
            or_else(rule, "workspace", "*"),
            get_or(rule, "profileId", ""),
            if truthy(rule, "enabled") {
                "enabled"
            } else {
                "disabled"
            }
        ));
    }
    if let Some(latest) = list(projection, "transitions").last() {
        lines.push(format!(
            "Latest transition: {} · {} · {}",
            get_or(latest, "at", ""),
            get_or(latest, "mode", ""),
            get_or(latest, "reason", "")
        ));
    }
    if truthy(projection, "addedRuleId") {
        lines.push(format!(
            "Added rule: {}",
            get_or(projection, "addedRuleId", "")
        ));
    }
    lines.join("\n")
}

/// The asset text over `AssetInfo`: `reference` ← `asset`; `format` ←
/// `mediaType`; `sha256` ← the digest after `asset:`.
pub(super) fn asset(info: &PlainValue) -> String {
    let reference = get_or(info, "asset", "");
    let sha256 = reference.strip_prefix("asset:").unwrap_or("");
    [
        format!("Reference: {reference}"),
        format!("Format: {}", get_or(info, "mediaType", "")),
        format!(
            "Dimensions: {} x {}",
            get_or(info, "width", "0"),
            get_or(info, "height", "0")
        ),
        format!("Bytes: {}", get_or(info, "bytes", "0")),
        format!("SHA-256: {sha256}"),
    ]
    .join("\n")
}

/// The icons text over every icon of every page and the `deck.iconPack.list`
/// rows: a `{packName} ({source})` header whenever it changes, then
/// `  {name}  {reference}` plus `  [{tags}]` when tags are non-empty. An
/// icon whose pack is not listed shows its `packId` and source `unknown`.
pub(super) fn icons(icons: &[PlainValue], packs: &[PlainValue]) -> String {
    if icons.is_empty() {
        return String::from("Icons: none");
    }
    let mut lines = vec![format!("Icons: {}", icons.len())];
    let mut current: Option<String> = None;
    for icon in icons {
        let pack_id = icon.get("packId");
        let pack = packs.iter().find(|pack| pack.get("id") == pack_id);
        let header = match pack {
            Some(pack) => format!(
                "{} ({})",
                get_or(pack, "name", ""),
                get_or(pack, "source", "")
            ),
            None => format!("{} (unknown)", get_or(icon, "packId", "")),
        };
        if current.as_deref() != Some(header.as_str()) {
            // clone: the header is both printed and remembered.
            lines.push(header.clone());
            current = Some(header);
        }
        let tags: Vec<String> = list(icon, "tags").iter().map(PlainValue::display).collect();
        let tags = if tags.is_empty() {
            String::new()
        } else {
            format!("  [{}]", tags.join(", "))
        };
        lines.push(format!(
            "  {}  {}{tags}",
            get_or(icon, "name", ""),
            get_or(icon, "asset", "")
        ));
    }
    lines.join("\n")
}

/// The icon pack text over `IconPackSummary`.
pub(super) fn icon_pack(pack: &PlainValue) -> String {
    [
        format!("Imported icon pack: {}", get_or(pack, "name", "")),
        format!("Identifier: {}", get_or(pack, "id", "")),
        format!("Author: {}", get_or(pack, "author", "")),
        format!("Version: {}", get_or(pack, "version", "")),
        format!("Icons: {}", get_or(pack, "iconCount", "")),
    ]
    .join("\n")
}

/// The icon packs text over `deck.iconPack.list` `packs`.
pub(super) fn icon_packs(packs: &[PlainValue]) -> String {
    if packs.is_empty() {
        return String::from("Icon packs: none");
    }
    let mut lines = vec![format!("Icon packs: {}", packs.len())];
    for pack in packs {
        let noun = if matches!(pack.get("iconCount"), Some(PlainValue::Int(1))) {
            "icon"
        } else {
            "icons"
        };
        let kind = if truthy(pack, "removable") {
            "imported, removable"
        } else {
            "bundled"
        };
        lines.push(format!(
            "  {}  {}  {} {noun}  ({kind}; {} {})",
            get_or(pack, "name", ""),
            get_or(pack, "id", ""),
            get_or(pack, "iconCount", ""),
            get_or(pack, "author", ""),
            get_or(pack, "version", ""),
        ));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests;
