//! Measured Elgato Format-3 profile export.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use myxstream_core::nfc::is_nfc;
use myxstream_core::values::{Asset, ColorOrTheme, Digest, HexColor, Id, PackageId};
use myxstream_deck_model::codec::deck_state::{
    Alignment, BundleSource, Control, FontFamily, Profile, State,
};
use myxstream_deck_model::codec::values::ActionUuid;
use myxstream_deck_model::containers::Controller;
use myxstream_deck_model::interchange::{
    MAX_PROFILE_ARCHIVE_BYTES, MAX_PROFILE_EXPANDED_BYTES, MAX_PROFILE_MANIFEST_BYTES,
    MAX_PROFILE_MEMBER_BYTES, MAX_PROFILE_MEMBERS,
};
use myxstream_plugins::package::archive::{FlatLimits, write_flat_deflated};
use myxstream_plugins::package::manifest::{Member, project};
use myxstream_plugins::stores::installed::Store;
use myxstream_store::atomic::read_regular_file;

use crate::plugin_host::{installed::installation_id, profile_import::read_archive};
use serde_json::{Map, Value, json};
use tokio::sync::watch;
use uuid::Uuid;

use crate::error::DeckError;

const MAX_PAGES: usize = 128;
const MAX_RESOURCE_KEY_CHARS: usize = 128;
const MAX_RESOURCE_NAME_BYTES: usize = 255;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Format3Device {
    model: &'static str,
    descriptor_id: &'static str,
}

// Elgato's HID model pages publish these USB revisions and HID model numbers.
// Reusing those values as Format-3 DeviceModel codes is an inference, anchored
// by the real Plus exported-profile fixture retained by the action vectors.
// Sources:
// https://docs.elgato.com/streamdeck/hid/stream-deck-neo/
// https://docs.elgato.com/streamdeck/hid/stream-deck-plus/
// https://docs.elgato.com/streamdeck/hid/stream-deck-plus-xl/
// https://docs.elgato.com/streamdeck/hid/stream-deck-xl/
// https://docs.elgato.com/streamdeck/hid/mini/
// https://docs.elgato.com/streamdeck/hid/stream-deck-classic/
const fn format3_device(product_id: u16) -> Option<Format3Device> {
    let (model, descriptor_id) = match product_id {
        // External Format-3 archive fixture retained by
        // `plugin_host::domain::tests::profile_archive`.
        0x0060 => ("20GAA9901", "streamdeck-original"),
        0x006d => ("20GAA9902", "streamdeck-mk2"),
        0x0080 | 0x00b9 => ("20GBA9901", "streamdeck-mk2"),
        0x00a5 => ("20GBL9901", "streamdeck-mk2"),
        0x0063 | 0x00b3 | 0x00b8 => ("20GAI9901", "streamdeck-mini"),
        0x0090 => ("20GAI9902", "streamdeck-mini"),
        0x006c => ("20GAT9901", "streamdeck-xl"),
        0x008f | 0x00ba => ("20GAT9902", "streamdeck-xl"),
        // The projection recorded in
        // `myxstream-actions-builtin/tests/vectors/manifests_format3/case.json`.
        0x0084 => ("20GBD9901", "streamdeck-plus"),
        0x009a => ("20GBJ9901", "streamdeck-neo"),
        0x00c6 => ("20GBD9901", "streamdeck-plus-xl"),
        _ => return None,
    };
    Some(Format3Device {
        model,
        descriptor_id,
    })
}

#[must_use]
pub(crate) const fn model_for_product_id(product_id: u16) -> Option<&'static str> {
    match format3_device(product_id) {
        Some(device) => Some(device.model),
        None => None,
    }
}

/// The canonical PID for a stored Format-3 device type whose model code has
/// no revision-dependent variants. Virtual decks retain only this stored
/// type, so other types cannot be exported without inventing a revision.
#[must_use]
pub(crate) const fn single_product_id_for_device_type(device_type: i64) -> Option<u16> {
    match device_type {
        0 => Some(0x0060),
        7 => Some(0x0084),
        9 => Some(0x009a),
        13 => Some(0x00c6),
        _ => None,
    }
}

/// One installed public-plugin action needed by the export projection.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Format3Action {
    pub(crate) uuid: ActionUuid,
    pub(crate) name: String,
    pub(crate) controllers: Vec<Controller>,
}

/// The verified installed-package facts retained by a Format-3 export.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Format3Package {
    pub(crate) installation_id: Id,
    pub(crate) archive_sha256: Digest,
    pub(crate) uuid: PackageId,
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) actions: Vec<Format3Action>,
}

/// One arbitrary public-plugin action resource, already read and verified.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Format3Resource {
    pub(crate) basename: String,
    pub(crate) bytes: Vec<u8>,
}

/// All non-profile inputs, read through the package/theme seam.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Format3Inputs {
    pub(crate) package: Format3Package,
    pub(crate) action_resources: BTreeMap<Id, BTreeMap<String, Format3Resource>>,
    pub(crate) theme_colour: Option<HexColor>,
    pub(crate) export_palette: myxstream_artwork::KeyPalette,
}

/// The package/action-resource/theme boundary. Daemon startup constructs its
/// implementation in `main`; tests inject a pure fake.
pub(crate) trait Format3Dependencies: Send + Sync + std::fmt::Debug {
    fn prepare(
        &self,
        source: &BundleSource,
        controls: &[Id],
        follows_theme: Option<bool>,
    ) -> Result<Format3Inputs, DeckError>;
}

pub(crate) type Dependencies = Arc<dyn Format3Dependencies>;

/// Production package/action-resource/theme implementation. Daemon startup
/// constructs this value in `main`; all conversion logic remains owned and
/// tested here.
#[derive(Debug)]
pub(crate) struct ProductionDependencies {
    roots: myxstream_core::roots::Roots,
    assets: crate::assets::Library,
    theme: ThemeColourSource,
    desktop_theme: bool,
}

#[derive(Debug)]
enum ThemeColourSource {
    Current {
        keys: watch::Receiver<myxstream_artwork::KeyPalette>,
    },
    #[cfg(test)]
    Fixed(HexColor),
}

impl ProductionDependencies {
    #[must_use]
    pub(crate) fn new(
        roots: myxstream_core::roots::Roots,
        assets: crate::assets::Library,
        keys: watch::Receiver<myxstream_artwork::KeyPalette>,
        desktop_theme: bool,
    ) -> Self {
        Self {
            roots,
            assets,
            theme: ThemeColourSource::Current { keys },
            desktop_theme,
        }
    }
}

impl Format3Dependencies for ProductionDependencies {
    fn prepare(
        &self,
        source: &BundleSource,
        controls: &[Id],
        follows_theme: Option<bool>,
    ) -> Result<Format3Inputs, DeckError> {
        let installations =
            Store::read_index(&self.roots).map_err(|_| DeckError::NotBundledProfile)?;
        let installation = installations
            .values()
            .find(|row| installation_id(&row.id).is_ok_and(|id| id == source.installation_id))
            .ok_or(DeckError::PackageMissing)?;
        let folder = self
            .roots
            .installed_plugins_dir()
            .join(format!("{}.sdPlugin", installation.id));
        let installed = self.roots.installed_plugins_dir();
        let manifest = |name: &str| {
            read_regular_file(&installed, &folder.join(name), MAX_PROFILE_MANIFEST_BYTES)
                .map_err(|_| DeckError::PackageMissing)
        };
        let raw = manifest("manifest.json")?.ok_or(DeckError::PackageMissing)?;
        let overlay = manifest("manifest.linux.json")?;
        let effective = project(&raw, overlay.as_deref(), installation.id.as_str())
            .map_err(|_| DeckError::NotBundledProfile)?;
        if effective.overlay_changed_identity {
            return Err(DeckError::NotBundledProfile);
        }
        let archive = read_archive(&folder, source.profile_name.as_str())?;
        if Digest::of(&archive) != source.archive_sha256 {
            return Err(DeckError::PackageMissing);
        }
        let document = &effective.document;
        let name = value_string(Member::PluginName.member(document))?;
        let uuid = value_string(Member::PluginUuid.member(document))?;
        if uuid != installation.id.as_str() {
            return Err(DeckError::NotBundledProfile);
        }
        let actions = match Member::Actions.member(document) {
            Some(myxstream_ipc::codec::Value::Array(rows)) => rows
                .iter()
                .map(format3_action)
                .collect::<Result<Vec<_>, _>>()?,
            _ => return Err(DeckError::NotBundledProfile),
        };
        let resources = self
            .assets
            .format3_resources(&source.installation_id, controls)?;
        let export_palette = self.palette(follows_theme);
        Ok(Format3Inputs {
            package: Format3Package {
                installation_id: source.installation_id.clone(), // clone: the prepared export owns its provenance.
                archive_sha256: source.archive_sha256.clone(), // clone: the prepared export owns its source digest.
                uuid: installation.id.clone(), // clone: the projected export owns its identity.
                name,
                version: installation.version.clone(), // clone: the projected export owns its version.
                actions,
            },
            action_resources: resources,
            theme_colour: Some(HexColor::from_skin(export_palette.foreground_bright)),
            export_palette,
        })
    }
}

impl ProductionDependencies {
    fn palette(&self, follows_theme: Option<bool>) -> myxstream_artwork::KeyPalette {
        match &self.theme {
            ThemeColourSource::Current { keys } => {
                // Unset key titles take the theme's bright foreground, read
                // at export time. A deck which does not effectively follow
                // the desktop exports the neutral palette; a conversion
                // without deck context retains the historical current-theme
                // behaviour.
                if follows_theme == Some(false)
                    || (follows_theme == Some(true) && !self.desktop_theme)
                {
                    myxstream_artwork::DeckTheme::neutral().keys
                } else {
                    *keys.borrow()
                }
            }
            #[cfg(test)]
            ThemeColourSource::Fixed(colour) => {
                let mut keys = myxstream_artwork::DeckTheme::neutral().keys;
                keys.foreground_bright = colour.rgb();
                keys
            }
        }
    }
}

fn value_string(value: Option<&myxstream_ipc::codec::Value>) -> Result<String, DeckError> {
    match value {
        Some(myxstream_ipc::codec::Value::String(value)) if !value.is_empty() => {
            Ok(value.clone()) // clone: the verified package projection owns its manifest text.
        }
        _ => Err(DeckError::NotBundledProfile),
    }
}

fn format3_action(value: &myxstream_ipc::codec::Value) -> Result<Format3Action, DeckError> {
    let uuid = ActionUuid::new(value_string(Member::ActionUuid.member(value))?)
        .ok_or(DeckError::NotBundledProfile)?;
    let name = value_string(Member::ActionName.member(value))?;
    let mut controllers = Vec::new();
    if let Some(myxstream_ipc::codec::Value::Array(values)) = Member::Controllers.member(value) {
        for value in values {
            match value {
                myxstream_ipc::codec::Value::String(value) if value == "Keypad" => {
                    controllers.push(Controller::Keypad);
                }
                myxstream_ipc::codec::Value::String(value) if value == "Encoder" => {
                    controllers.push(Controller::Encoder);
                }
                _ => return Err(DeckError::NotBundledProfile),
            }
        }
    }
    if controllers.is_empty() {
        controllers.push(Controller::Keypad);
    }
    Ok(Format3Action {
        uuid,
        name,
        controllers,
    })
}

#[derive(Debug)]
pub(super) struct Encoded {
    pub(super) bytes: Vec<u8>,
    pub(super) resource_count: usize,
    pub(super) redactions: super::profile_sharing::Redactions,
}

pub(super) fn image_digests(profile: &Profile) -> Result<BTreeSet<Digest>, DeckError> {
    let mut digests = BTreeSet::new();
    for page in &profile.layout.pages {
        for control in page.keys.iter().chain(&page.dials).flatten() {
            for state in &control.states {
                if state.show_image && !state.image.as_str().is_empty() {
                    let asset = Asset::new(state.image.as_str())
                        .map_err(|_| DeckError::NotBundledProfile)?;
                    digests.insert(
                        Digest::new(asset.digest()).map_err(|_| DeckError::NotBundledProfile)?,
                    );
                }
            }
        }
    }
    Ok(digests)
}

pub(super) fn control_ids(profile: &Profile) -> Vec<Id> {
    profile
        .layout
        .pages
        .iter()
        .flat_map(|page| page.keys.iter().chain(&page.dials))
        .flatten()
        // clone: the dependency seam receives an owned, bounded identity inventory.
        .map(|control| control.id.clone())
        .collect()
}

#[expect(
    clippy::too_many_lines,
    reason = "the external Format-3 projection is kept in one auditable order"
)]
pub(super) fn encode(
    profile: &Profile,
    source: &BundleSource,
    product_id: u16,
    inputs: &Format3Inputs,
    assets: &BTreeMap<Digest, Vec<u8>>,
) -> Result<Encoded, DeckError> {
    let package = &inputs.package;
    let device = format3_device(product_id).ok_or(DeckError::NotBundledProfile)?;
    let descriptor = myxstream_deck_model::device::by_id(device.descriptor_id)
        .ok_or(DeckError::NotBundledProfile)?;
    if package.installation_id != source.installation_id
        || package.archive_sha256 != source.archive_sha256
        || !valid_text(&package.name, false, 256)
        || !valid_text(&package.version, false, 64)
        || profile.layout.pages.is_empty()
        || profile.layout.pages.len() > MAX_PAGES
        || !profile.layout.unplaced.is_empty()
    {
        return Err(DeckError::NotBundledProfile);
    }

    let root_id = Uuid::new_v5(
        &Uuid::NAMESPACE_URL,
        format!(
            "myxstream:format3:{}:{}",
            package.uuid.as_str(),
            profile.name.as_str()
        )
        .as_bytes(),
    );
    let profile_prefix = format!("Profiles/{}.sdProfile", root_id.to_string().to_uppercase());
    let mut members = BTreeMap::new();
    let mut page_ids = Vec::with_capacity(profile.layout.pages.len());
    let mut resource_count = 0_usize;
    let mut redactions = super::profile_sharing::Redactions::default();

    for (page_index, page) in profile.layout.pages.iter().enumerate() {
        if page.keys.len() != descriptor.key_count()
            || page.dials.len() != usize::from(descriptor.dials)
        {
            return Err(DeckError::NotBundledProfile);
        }
        let page_id = Uuid::new_v5(
            &root_id,
            format!("page:{page_index}:{}", page.id.as_str()).as_bytes(),
        );
        let page_text = page_id.to_string();
        page_ids.push(page_text.clone()); // clone: the manifest array and member prefix share this id.
        let page_prefix = format!("{profile_prefix}/Profiles/{}", page_text.to_uppercase());
        let mut controllers = Vec::new();
        for (controller, slots) in [
            (Controller::Keypad, page.keys.as_slice()),
            (Controller::Encoder, page.dials.as_slice()),
        ] {
            let mut actions = Map::new();
            for (index, control) in slots.iter().enumerate() {
                let Some(control) = control.as_deref() else {
                    continue;
                };
                let coordinate = match controller {
                    Controller::Keypad => {
                        format!(
                            "{},{}",
                            index % usize::from(descriptor.key_cols),
                            index / usize::from(descriptor.key_cols)
                        )
                    }
                    Controller::Encoder | Controller::Neo => format!("{index},0"),
                };
                let coordinate_prefix = format!("{page_prefix}/{coordinate}");
                let (exported, resources, replaced) = export_control(
                    control,
                    controller,
                    &coordinate_prefix,
                    inputs,
                    assets,
                    &mut members,
                )?;
                if replaced != 0 {
                    use myxstream_ipc::dto::plugin::installed::RemovalKind;
                    let kind = match controller {
                        Controller::Keypad => RemovalKind::Key,
                        Controller::Encoder => RemovalKind::Dial,
                        Controller::Neo => RemovalKind::Touch,
                    };
                    let site = super::profile_sharing::Site {
                        page_number: Some(page_index + 1),
                        kind,
                        position: index + 1,
                    };
                    redactions.record(site, &[], replaced)?;
                }
                resource_count = resource_count
                    .checked_add(resources)
                    .ok_or(DeckError::NotBundledProfile)?;
                actions.insert(coordinate, exported);
            }
            if !actions.is_empty() {
                controllers.push(json!({
                    "Actions": Value::Object(actions),
                    "Type": controller_name(controller),
                }));
            }
        }
        if controllers.is_empty() {
            return Err(DeckError::NotBundledProfile);
        }
        members.insert(
            format!("{page_prefix}/manifest.json"),
            format3_json(json!({
                "Controllers": controllers,
                "Icon": "",
                // An unnamed page exports Elgato's empty name.
                "Name": page.name.as_ref().map_or("", |name| name.as_str()),
            }))?,
        );
    }

    let first_page = page_ids.first().ok_or(DeckError::NotBundledProfile)?;
    members.insert(
        format!("{profile_prefix}/manifest.json"),
        format3_json(json!({
            "Device": {"Model": device.model, "UUID": ""},
            "Name": profile.name.as_str(),
            "Pages": {
                "Current": first_page,
                "Default": first_page,
                "Pages": page_ids,
            },
            "Version": "3.0",
        }))?,
    );
    members.insert(
        String::from("package.json"),
        format3_json(json!({
            "AppVersion": env!("CARGO_PKG_VERSION"),
            "DeviceModel": device.model,
            "Name": profile.name.as_str(),
            "Version": "1.0",
        }))?,
    );

    let bytes = write_flat_deflated(&members, limits(), member_limit)
        .map_err(|_| DeckError::NotBundledProfile)?;
    Ok(Encoded {
        bytes,
        resource_count,
        redactions,
    })
}

fn export_control(
    control: &Control,
    controller: Controller,
    coordinate_prefix: &str,
    inputs: &Format3Inputs,
    assets: &BTreeMap<Digest, Vec<u8>>,
    members: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(Value, usize, usize), DeckError> {
    if control.controller != controller
        || !control.children.is_empty()
        || !control.gestures.is_empty()
        || control.dial_bank.is_some()
        || control.container.is_some()
    {
        return Err(DeckError::NotBundledProfile);
    }
    let package = &inputs.package;
    if control.action.plugin != package.uuid {
        return Err(DeckError::NotBundledProfile);
    }
    let action = package
        .actions
        .iter()
        .find(|action| action.uuid == control.action.uuid)
        .filter(|action| action.controllers.contains(&controller))
        .ok_or(DeckError::NotBundledProfile)?;
    if !valid_text(&action.name, true, 256) {
        return Err(DeckError::NotBundledProfile);
    }

    let mut exported_resources = Map::new();
    for (key, resource) in inputs
        .action_resources
        .get(&control.id)
        .into_iter()
        .flatten()
    {
        validate_resource(key, resource)?;
        let digest = Digest::of(key.as_bytes());
        let token = digest
            .as_str()
            .get(..24)
            .ok_or(DeckError::NotBundledProfile)?;
        let relative = format!("Resources/{token}/{}", resource.basename);
        members.insert(
            format!("{coordinate_prefix}/{relative}"),
            resource.bytes.clone(), // clone: the prepared seam result remains reusable for the full projection.
        );
        // clone: the exported Resources object owns the source resource key.
        exported_resources.insert(key.clone(), Value::String(relative));
    }

    let states = control
        .states
        .iter()
        .enumerate()
        .map(|(index, state)| {
            export_state(
                state,
                index,
                coordinate_prefix,
                inputs.theme_colour,
                &inputs.export_palette,
                assets,
                members,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    let action_id = Uuid::new_v5(
        &Uuid::NAMESPACE_URL,
        format!("{coordinate_prefix}:{}", action.uuid.as_str()).as_bytes(),
    );
    let mut settings = control.settings.clone(); // clone: the export projection substitutes values in its own settings.
    let replaced = super::profile_sharing::redact_settings(&mut settings);
    let mut exported = json!({
        "ActionID": action_id.to_string(),
        "LinkedTitle": false,
        "Name": action.name,
        "Plugin": {
            "Name": package.name,
            "UUID": package.uuid.as_str(),
            "Version": package.version,
        },
        "Settings": Value::Object(settings),
        "State": control.initial_state.get(),
        "States": states,
        "UUID": action.uuid.as_str(),
    });
    let resource_count = exported_resources.len();
    if resource_count != 0 {
        exported
            .as_object_mut()
            .ok_or(DeckError::NotBundledProfile)?
            .insert(String::from("Resources"), Value::Object(exported_resources));
    }
    Ok((exported, resource_count, replaced))
}

fn export_state(
    state: &State,
    index: usize,
    coordinate_prefix: &str,
    theme_colour: Option<HexColor>,
    export_palette: &myxstream_artwork::KeyPalette,
    assets: &BTreeMap<Digest, Vec<u8>>,
    members: &mut BTreeMap<String, Vec<u8>>,
) -> Result<Value, DeckError> {
    if state.title.as_str().chars().nth(1024).is_some() {
        return Err(DeckError::NotBundledProfile);
    }
    if state.show_image && !state.image.as_str().is_empty() {
        let asset = Asset::new(state.image.as_str()).map_err(|_| DeckError::NotBundledProfile)?;
        let digest = Digest::new(asset.digest()).map_err(|_| DeckError::NotBundledProfile)?;
        let bytes = assets.get(&digest).ok_or(DeckError::NotBundledProfile)?;
        let extension = image_extension(bytes).ok_or(DeckError::NotBundledProfile)?;
        members.insert(
            format!("{coordinate_prefix}/CustomImages/state{index}.{extension}"),
            bytes.clone(), // clone: one asset may be referenced by several states.
        );
    }
    let style = match (state.bold, state.italic) {
        (false, false) => "",
        (true, false) => "Bold",
        (false, true) => "Italic",
        (true, true) => "Bold Italic",
    };
    let colour = match state.colour {
        ColorOrTheme::Theme => {
            theme_colour.map_or_else(default_title_colour, |colour| colour.to_string())
        }
        ColorOrTheme::Hex(colour) => colour.to_string(),
        ColorOrTheme::Role(role) => {
            HexColor::from_skin(myxstream_artwork::deck_colour(role, export_palette)).to_string()
        }
    };
    Ok(json!({
        "FontFamily": font_family(state.font_family),
        "FontSize": state.font_size.get(),
        "FontStyle": style,
        "FontUnderline": false,
        "OutlineThickness": 0,
        "ShowTitle": state.show_title,
        "Title": state.title.as_str(),
        "TitleAlignment": alignment(state.alignment),
        "TitleColor": colour,
    }))
}

fn default_title_colour() -> String {
    format!("#{:06X}", 0xFF_FFFF_u32)
}

fn validate_resource(key: &str, resource: &Format3Resource) -> Result<(), DeckError> {
    if key.is_empty()
        || key.chars().nth(MAX_RESOURCE_KEY_CHARS).is_some()
        || !is_nfc(key)
        || key.chars().any(myxstream_ipc::types::is_forbidden_external)
        || resource.basename.is_empty()
        || resource.basename.len() > MAX_RESOURCE_NAME_BYTES
        || !is_nfc(&resource.basename)
        || resource.basename.contains(['/', '\\', '\0'])
        || matches!(resource.basename.as_str(), "." | "..")
        || resource.bytes.len() > usize::try_from(MAX_PROFILE_MEMBER_BYTES).unwrap_or(usize::MAX)
    {
        return Err(DeckError::NotBundledProfile);
    }
    Ok(())
}

fn valid_text(value: &str, empty: bool, maximum: usize) -> bool {
    (empty || !value.is_empty())
        && value.chars().nth(maximum).is_none()
        && !value
            .chars()
            .any(myxstream_ipc::types::is_forbidden_external)
}

fn image_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("jpg")
    } else if bytes.len() >= 12
        && bytes.get(..4) == Some(b"RIFF")
        && bytes.get(8..12) == Some(b"WEBP")
    {
        Some("webp")
    } else {
        None
    }
}

const fn controller_name(value: Controller) -> &'static str {
    match value {
        Controller::Keypad => "Keypad",
        Controller::Encoder => "Encoder",
        Controller::Neo => "Neo",
    }
}

const fn font_family(value: FontFamily) -> &'static str {
    match value {
        FontFamily::Sans => "Sans",
        FontFamily::Serif => "Serif",
        FontFamily::Mono => "Mono",
    }
}

const fn alignment(value: Alignment) -> &'static str {
    match value {
        Alignment::Top => "top",
        Alignment::Middle => "middle",
        Alignment::Bottom => "bottom",
    }
}

fn format3_json(value: Value) -> Result<Vec<u8>, DeckError> {
    serde_json::to_vec(&sort_json(value)).map_err(|_| DeckError::NotBundledProfile)
}

fn sort_json(value: Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.into_iter().map(sort_json).collect()),
        Value::Object(items) => Value::Object(
            items
                .into_iter()
                .map(|(key, value)| (key, sort_json(value)))
                .collect::<BTreeMap<_, _>>()
                .into_iter()
                .collect(),
        ),
        scalar => scalar,
    }
}

const fn limits() -> FlatLimits {
    FlatLimits {
        archive_bytes: MAX_PROFILE_ARCHIVE_BYTES,
        expanded_bytes: MAX_PROFILE_EXPANDED_BYTES,
        members: MAX_PROFILE_MEMBERS as u64,
        member_bytes: MAX_PROFILE_MEMBER_BYTES,
    }
}

fn member_limit(name: &str) -> u64 {
    if name == "package.json" || name.ends_with("/manifest.json") {
        MAX_PROFILE_MANIFEST_BYTES
    } else {
        MAX_PROFILE_MEMBER_BYTES
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod impl_tests;
