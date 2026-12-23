//! Built-in action catalogue assembled from frozen provider manifests and forms.

use myxstream_actions::{
    ActionUuid, Controller, PluginUuid, Settings,
    manifest::{ActionManifest, Catalogue, Manifest},
};
use serde_json::{Map, Value};

use crate::Error;

const PROVIDER: &str = ids::PROVIDER;
const RAW: [(&str, &str); 6] = [
    ("audio", include_str!("audio.json")),
    ("clocks", include_str!("clocks.json")),
    ("device", include_str!("device.json")),
    ("multiaction", include_str!("multiaction.json")),
    ("navigation", include_str!("navigation.json")),
    ("system", include_str!("system.json")),
];
/// Built-in manifests that are this product's own, outside the base
/// resources: the Neo Infobar's "Clock and pages".
const NATIVE: [(&str, &str); 1] = [("infobar", include_str!("infobar.json"))];
const FORMS: &str = include_str!("forms.json");

pub mod ids;
pub mod omarchy;

pub mod policy;

/// Returns the persisted package identity used by all built-in actions.
#[must_use]
pub fn plugin_uuid() -> PluginUuid {
    PluginUuid::new(PROVIDER)
}

/// The image reference each state of a new built-in action instance is
/// seeded with, in state order: `glyph:<image>:<role>`, or `None` for a
/// state with no image. Encoder actions have one state drawn from the action
/// icon; key states come from the effective state list.
#[must_use]
pub fn seeded_images(
    catalogue: &Catalogue,
    action: &ActionUuid,
    controller: Controller,
    settings: &Settings,
) -> Option<Vec<Option<String>>> {
    // Built-in category manifests intentionally omit a package UUID; their
    // provider owns the package identity for every contained action.
    let (manifest, action) = catalogue.manifests.iter().find_map(|manifest| {
        manifest
            .actions
            .iter()
            .find(|candidate| candidate.uuid == *action)
            .map(|action| (manifest, action))
    })?;
    let role = manifest.extension.as_ref()?.role.as_str();
    let glyph = |image: &str| (!image.is_empty()).then(|| format!("glyph:{image}:{role}"));
    action.controllers.contains(&controller).then(|| {
        if controller == Controller::Encoder {
            return vec![glyph(&action.icon)];
        }
        action
            .effective_states(controller, settings)
            .iter()
            .map(|state| glyph(&state.image))
            .collect()
    })
}

/// Whether the frozen native-profile exporter treats this built-in action
/// as directly portable. Registry actions are accepted except the two
/// sequence-only validators; Navigation is admitted separately and is
/// therefore included.
#[must_use]
pub fn native_profile_export_supported(action: &str) -> bool {
    !matches!(
        classify(&ActionUuid::new(action)),
        None | Some(ActionKind::Wait | ActionKind::Condition)
    )
}

/// Returns the six built-in manifest resources in category order.
#[must_use]
pub fn raw() -> &'static [(&'static str, &'static str)] {
    &RAW
}

/// Returns the product's own built-in manifest resources, which are not
/// base resources: the Neo Infobar's.
#[must_use]
pub fn native() -> &'static [(&'static str, &'static str)] {
    &NATIVE
}

/// Decodes the complete built-in action catalog.
///
/// # Errors
///
/// Returns `Error::Manifest` if an embedded resource is malformed.
pub fn catalog() -> Result<Catalogue, Error> {
    let mut additions = forms()?;
    let mut manifests = Vec::with_capacity(RAW.len() + NATIVE.len());
    for (_, source) in RAW.iter().chain(&NATIVE) {
        let mut raw: Value = serde_json::from_str(source)?;
        let actions = raw
            .get_mut("Actions")
            .and_then(Value::as_array_mut)
            .ok_or_else(|| Error::Manifest("manifest Actions is not a list".into()))?;
        for action in actions {
            let uuid = action
                .get("UUID")
                .and_then(Value::as_str)
                .ok_or_else(|| Error::Manifest("manifest action UUID is missing".into()))?
                .to_owned();
            if let Some(addition) = additions.remove(&uuid) {
                merge_extension(action, &addition)?;
            }
        }
        manifests.push(serde_json::from_value(raw)?);
    }
    if !additions.is_empty() {
        return Err(Error::Manifest(
            "forms name an unknown built-in action".into(),
        ));
    }
    let catalogue = Catalogue { manifests };
    catalogue.validate()?;
    Ok(catalogue)
}

pub(crate) fn validation_manifests() -> Result<Catalogue, Error> {
    let manifests = RAW
        .iter()
        .chain(&NATIVE)
        .map(|(_, source)| serde_json::from_str(source).map_err(Error::from))
        .collect::<Result<Vec<Manifest>, _>>()?;
    let catalog = Catalogue { manifests };
    catalog.validate()?;
    Ok(catalog)
}

fn forms() -> Result<Map<String, Value>, Error> {
    serde_json::from_str(FORMS).map_err(Error::from)
}

/// Looks up an action in a decoded built-in catalogue.
#[must_use]
pub fn find_action<'a>(
    catalogue: &'a Catalogue,
    action: &ActionUuid,
) -> Option<&'a ActionManifest> {
    catalogue
        .manifests
        .iter()
        .flat_map(|manifest| &manifest.actions)
        .find(|candidate| candidate.uuid == *action)
}

fn merge_extension(action: &mut Value, addition: &Value) -> Result<(), Error> {
    let object = action
        .as_object_mut()
        .ok_or_else(|| Error::Manifest("manifest action is not an object".into()))?;
    let extension = object
        .entry("x-myxstream")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| Error::Manifest("x-myxstream is not an object".into()))?;
    let fields = addition
        .as_object()
        .ok_or_else(|| Error::Manifest("forms addition is not an object".into()))?;
    for (key, value) in fields {
        if key == SETTINGS_PATCH {
            patch_settings(extension, value)?;
            continue;
        }
        if key == "settings"
            && extension
                .get(key)
                .and_then(Value::as_array)
                .is_some_and(Vec::is_empty)
        {
            // clone: the immutable overlay remains available while its fields are merged.
            extension.insert(key.to_owned(), value.clone());
            continue;
        }
        // clone: the immutable overlay remains available while its fields are merged.
        if extension.insert(key.to_owned(), value.clone()).is_some() {
            return Err(Error::Manifest(
                "forms replace an existing manifest field".into(),
            ));
        }
    }
    Ok(())
}

/// A forms overlay key that adds attributes to existing manifest settings
/// fields, by stored key, without replacing any (`fillsTitle`,
/// presets `writes`). The base manifests stay byte-exact.
const SETTINGS_PATCH: &str = "settingsPatch";

/// The only attributes the overlay may add: presentation side effects that
/// never change what a field stores or how it validates.
const PATCHABLE: [&str; 2] = ["fillsTitle", "writes"];

fn patch_settings(extension: &mut Map<String, Value>, patch: &Value) -> Result<(), Error> {
    let patch = patch
        .as_object()
        .ok_or_else(|| Error::Manifest("forms settingsPatch is not an object".into()))?;
    let settings = extension
        .get_mut("settings")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| Error::Manifest("forms settingsPatch names no settings".into()))?;
    for (field_key, attributes) in patch {
        let attributes = attributes
            .as_object()
            .ok_or_else(|| Error::Manifest("forms settingsPatch entry is not an object".into()))?;
        let field = settings
            .iter_mut()
            .filter_map(Value::as_object_mut)
            .find(|field| field.get("key").and_then(Value::as_str) == Some(field_key.as_str()))
            .ok_or_else(|| Error::Manifest("forms settingsPatch names an unknown field".into()))?;
        for (name, value) in attributes {
            if !PATCHABLE.contains(&name.as_str()) {
                return Err(Error::Manifest(
                    "forms settingsPatch may add only fillsTitle or writes".into(),
                ));
            }
            // clone: the immutable overlay remains available while its fields are merged.
            if field.insert(name.to_owned(), value.clone()).is_some() {
                return Err(Error::Manifest(
                    "forms replace an existing manifest field".into(),
                ));
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ActionKind {
    AudioMute,
    AudioVolume,
    Clock,
    WorldClock,
    Timer,
    Brightness,
    BrightnessDial,
    Display,
    VirtualToggle,
    Sequence,
    Switch,
    Random,
    KeyLogic,
    DialBank,
    DialSelector,
    DialTrigger,
    Wait,
    Condition,
    Profile,
    PagePrevious,
    PageNext,
    PageGoto,
    PageIndicator,
    Navigate,
    Url,
    HotkeySwitch,
    Shortcut,
    File,
    Application,
    Close,
    Text,
    Media,
    Command,
    DesktopIntegration,
    SystemInfo,
    AiUsage,
    InfobarClock,
}

pub(crate) fn classify(action: &ActionUuid) -> Option<ActionKind> {
    Some(match action.as_str() {
        ids::AUDIO_MUTE => ActionKind::AudioMute,
        "app.myxstream.audio.volume" => ActionKind::AudioVolume,
        "app.myxstream.clocks.clock" => ActionKind::Clock,
        "app.myxstream.clocks.world" => ActionKind::WorldClock,
        "app.myxstream.deck.timer" => ActionKind::Timer,
        "app.myxstream.deck.brightness" => ActionKind::Brightness,
        ids::DECK_BRIGHTNESS_DIAL => ActionKind::BrightnessDial,
        "app.myxstream.deck.display" => ActionKind::Display,
        ids::DECK_VIRTUAL_TOGGLE => ActionKind::VirtualToggle,
        ids::WORKFLOW_SEQUENCE => ActionKind::Sequence,
        "app.myxstream.workflow.switch" => ActionKind::Switch,
        "app.myxstream.workflow.random" => ActionKind::Random,
        "app.myxstream.workflow.key-logic" => ActionKind::KeyLogic,
        "app.myxstream.dial.bank" => ActionKind::DialBank,
        "app.myxstream.dial.selector" => ActionKind::DialSelector,
        "app.myxstream.dial.trigger" => ActionKind::DialTrigger,
        ids::WORKFLOW_WAIT => ActionKind::Wait,
        "app.myxstream.workflow.condition" => ActionKind::Condition,
        ids::DECK_PROFILE => ActionKind::Profile,
        "app.myxstream.deck.page-previous" => ActionKind::PagePrevious,
        "app.myxstream.deck.page-next" => ActionKind::PageNext,
        "app.myxstream.deck.page-goto" => ActionKind::PageGoto,
        ids::DECK_PAGE_INDICATOR => ActionKind::PageIndicator,
        "app.myxstream.deck.navigate" => ActionKind::Navigate,
        ids::DESKTOP_URL => ActionKind::Url,
        "app.myxstream.system.hotkey-switch" => ActionKind::HotkeySwitch,
        ids::DESKTOP_SHORTCUT => ActionKind::Shortcut,
        ids::DESKTOP_FILE => ActionKind::File,
        ids::DESKTOP_APPLICATION => ActionKind::Application,
        "app.myxstream.system.close" => ActionKind::Close,
        ids::DESKTOP_TEXT => ActionKind::Text,
        ids::DESKTOP_MEDIA => ActionKind::Media,
        ids::DESKTOP_COMMAND => ActionKind::Command,
        ids::SYSTEM_INFO => ActionKind::SystemInfo,
        ids::SYSTEM_AI_USAGE => ActionKind::AiUsage,
        ids::INFOBAR_CLOCK => ActionKind::InfobarClock,
        _ => return ActionKind::platform_classify(action),
    })
}

#[cfg(test)]
mod settings_patch_tests;
