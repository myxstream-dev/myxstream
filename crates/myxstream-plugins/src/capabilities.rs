//! SDK support inventory, shared by the protocol and installed package host.

use std::fmt::Write as _;

use serde_json::Value;

use crate::package::manifest::{Member, profile_auto_install};
use crate::protocol::outbound::APPLICATION_VERSION;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Kind {
    PluginManifest,
    ActionManifest,
    PluginEvent,
    PluginCommand,
    PageEvent,
    PageCommand,
    PageHost,
}

impl Kind {
    const fn heading(self) -> &'static str {
        match self {
            Self::PluginManifest => "Plugin manifest",
            Self::ActionManifest => "Action manifest",
            Self::PluginEvent => "Events sent to plugins",
            Self::PluginCommand => "Commands from plugins",
            Self::PageEvent => "Events sent to settings pages",
            Self::PageCommand => "Commands from settings pages",
            Self::PageHost => "Settings-page host",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Status {
    Provided,
    Ignored,
    NotProvided,
}

impl Status {
    const fn text(self) -> &'static str {
        match self {
            Self::Provided => "provided",
            Self::Ignored => "ignored",
            Self::NotProvided => "not provided",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Capability {
    pub(crate) id: &'static str,
    pub(crate) kind: Kind,
    pub(crate) wire: &'static str,
    pub(crate) status: Status,
    label: &'static str,
    effect: &'static str,
    declaration: Option<fn(&Value) -> bool>,
}

macro_rules! inventory {
    ($($kind:ident { $($id:literal, $wire:literal, $status:ident, $label:literal, $effect:literal $(=> $declares:ident)?;)* })*) => {
        pub(crate) const TABLE: &[Capability] = &[
            $($(Capability {
                id: $id,
                kind: Kind::$kind,
                wire: $wire,
                status: Status::$status,
                label: $label,
                effect: $effect,
                declaration: inventory!(@declaration $($declares)?),
            },)*)*
        ];
    };
    (@declaration $declares:ident) => { Some($declares) };
    (@declaration) => { None };
}

inventory! {
    PluginManifest {
        "application-monitoring", "ApplicationsToMonitor", NotProvided, "application monitoring", "Declaring processes does not subscribe the plugin to launch or exit events." => monitors_applications;
        "plugin-name", "Name", Provided, "plugin name", "Names the package in its installed and inspection rows.";
        "plugin-author", "Author", Provided, "plugin author", "Shows the publisher in the installed and inspection rows.";
        "plugin-version", "Version", Provided, "plugin version", "Reports the version in launch information and on install or replacement.";
        "plugin-icon", "Icon", Provided, "plugin icon", "Resolves a package picture for the icon and category fallback.";
        "plugin-description", "Description", Ignored, "plugin description", "The package description has no host effect.";
        "plugin-category", "Category", Provided, "action category", "Groups the package's actions.";
        "plugin-category-icon", "CategoryIcon", Provided, "category icon", "Resolves category artwork with the package icon as fallback.";
        "plugin-uuid", "UUID", Provided, "plugin identifier", "Reports the UUID at launch when supplied. The directory identifies the installation.";
        "sdk-version", "SDKVersion", Ignored, "SDK version declaration", "The selected entry and system runtime determine launch eligibility.";
        "minimum-host-version", "Software.MinimumVersion", NotProvided, "newer SDK host version", "Warns when a package requests a version higher than the reported SDK level." => requests_newer_host;
        "software", "Software", Provided, "software requirements", "Reads the minimum host version for inspection.";
        "plugin-os", "OS", Ignored, "plugin OS declaration", "The Linux or Node.js entry determines launch eligibility.";
        "plugin-os-platform", "OS[].Platform", Ignored, "OS platform declaration", "The OS list does not restrict a usable entry.";
        "plugin-os-minimum", "OS[].MinimumVersion", Ignored, "OS minimum version", "The OS list does not restrict a usable entry.";
        "plugin-os-version", "OS[].Version", Ignored, "OS version declaration", "The OS list does not restrict a usable entry.";
        "common-entry", "CodePath", Provided, "common entry point", "Uses the common entry when there is no Linux override.";
        "windows-entry", "CodePathWin", Ignored, "Windows entry point", "Selects a Linux or common entry when one exists.";
        "mac-entry", "CodePathMac", Ignored, "macOS entry point", "Selects a Linux or common entry when one exists.";
        "linux-entry", "CodePathLin", Provided, "Linux entry point", "Uses the Linux entry when no target entry is selected.";
        "target-entry", "CodePaths", Provided, "entry by build target", "Prefers an entry for the build target triple.";
        "node-options", "Nodejs", Ignored, "Node.js launch options", "The selected script determines whether to use system Node.js.";
        "node-version", "Nodejs.Version", Ignored, "Node.js version declaration", "Uses system Node.js 20 or newer.";
        "node-debug", "Nodejs.Debug", Ignored, "Node.js debugging options", "Launches Node.js without an SDK debug switch.";
        "node-profiler", "Nodejs.GenerateProfilerOutput", Ignored, "Node.js profiling options", "Launches Node.js without an SDK profiling switch.";
        "plugin-inspector", "PropertyInspectorPath", Provided, "default action settings page", "Uses the package page when the action supplies no page.";
        "bundled-profiles", "Profiles", Provided, "bundled profiles", "Lists bundled profiles for explicit install on matching decks.";
        "profile-name", "Profiles[].Name", Provided, "bundled profile name", "Identifies the package-relative profile for import and switching.";
        "profile-device", "Profiles[].DeviceType", Provided, "bundled profile device type", "Matches a bundled profile to the physical deck type.";
        "profile-readonly", "Profiles[].Readonly", Provided, "read-only bundled profiles", "Applies the read-only flag when importing a profile.";
        "profile-auto-switch", "Profiles[].DontAutoSwitchWhenInstalled", Ignored, "bundled profile switch preference", "Explicit import leaves the live profile selected.";
        "profile-auto-install", "Profiles[].AutoInstall", NotProvided, "automatic bundled profile installation", "Missing or true requests automatic installation. Bundled profiles are installed explicitly." => requests_auto_install;
        "default-window-size", "DefaultWindowSize", Ignored, "default window size", "Settings pages use host-managed window dimensions.";
        "plugin-support-url", "SupportURL", Ignored, "plugin support link", "The manifest support link has no host effect.";
        "plugin-url", "URL", Ignored, "plugin website", "The manifest website has no host effect.";
        "plugin-settings-window", "HasSettingsInterface", NotProvided, "plugin settings window", "Action settings pages are available. A separate plugin window is unavailable." => requests_settings_window;
        "device-namespace", "DeviceNamespace", NotProvided, "device-driver packages", "Device-driver packages retain their existing install refusal.";
        "localised-manifest", "<locale>.json", Ignored, "localised manifest text", "Uses the labels in the effective manifest.";
        "linux-manifest", "manifest.linux.json", Provided, "Linux manifest overlay", "Applies the Linux overlay without changing package identity.";
        "manifest-bom", "manifest.json (BOM)", Provided, "manifest UTF-8 marker", "Accepts one leading UTF-8 byte order mark.";
        "package-folder", ".sdPlugin", Provided, "package folder identity", "Uses the folder basename as the install id.";
        "actions", "Actions", Provided, "plugin actions", "Projects the package's actions into the host action provider.";
        "plugin-extension", "x-myxstream", Ignored, "host-only plugin metadata", "Drops package-supplied host metadata.";
    }
    ActionManifest {
        "action-uuid", "UUID", Provided, "action identifier", "Identifies the action in stored assignments and events.";
        "action-name", "Name", Provided, "action name", "Labels the action in the catalogue.";
        "action-icon", "Icon", Provided, "action icon", "Supplies library artwork and a fallback state image.";
        "action-tooltip", "Tooltip", Provided, "action tooltip", "Supplies the action's catalogue description.";
        "action-controllers", "Controllers", Provided, "action controllers", "Places actions on Keypad and Encoder, defaulting to Keypad.";
        "unavailable-controller", "Controllers[] (Neo)", NotProvided, "unavailable controller kinds", "Accepts Neo declarations but does not offer Neo plugin actions." => requests_unavailable_controller;
        "action-states", "States", Provided, "action states", "Copies state defaults into new assignments within the authoring limit.";
        "automatic-states", "DisableAutomaticStates", Provided, "automatic state switching", "Suppresses two-state key-up toggling when true.";
        "visible-in-actions-list", "VisibleInActionsList", Provided, "action library visibility", "Hides the action from the library when false.";
        "multi-action-placement", "SupportedInMultiActions", Provided, "multi-action placement", "Applies the action's container eligibility flag.";
        "key-logic-placement", "SupportedInKeyLogicActions", Ignored, "key logic placement flag", "Container eligibility follows SupportedInMultiActions.";
        "user-title-enabled", "UserTitleEnabled", Provided, "user title editing", "Locks user title edits when false.";
        "action-inspector", "PropertyInspectorPath", Provided, "action settings page", "Uses the action-specific page ahead of the package default.";
        "encoder", "Encoder", Provided, "encoder configuration", "Supplies the initial dial layout and trigger descriptions.";
        "action-os", "OS", Ignored, "action OS declaration", "Placement follows the controller and package runtime.";
        "disable-caching", "DisableCaching", Ignored, "display caching flag", "The host manages its display cache.";
        "action-support-url", "SupportURL", Ignored, "action support link", "The manifest support link has no host effect.";
        "action-extension", "x-myxstream", Ignored, "host-only action metadata", "Drops action-supplied host metadata.";
        "state-image", "States[].Image", Provided, "state picture", "Uses package artwork and falls back to the action icon.";
        "state-name", "States[].Name", Provided, "state name", "Labels authoring states.";
        "state-title", "States[].Title", Provided, "default state title", "Supplies the manifest title layer.";
        "state-show-title", "States[].ShowTitle", Provided, "default title visibility", "Supplies the manifest title visibility.";
        "state-title-colour", "States[].TitleColor", Provided, "default title colour", "Supplies the manifest title colour.";
        "state-title-alignment", "States[].TitleAlignment", Provided, "default title alignment", "Supplies the manifest title alignment.";
        "state-font-family", "States[].FontFamily", Ignored, "default font family", "Uses a host font.";
        "state-font-style", "States[].FontStyle", Provided, "default font style", "Maps bold and italic to the title model.";
        "state-font-size", "States[].FontSize", Provided, "default font size", "Uses a supported integer title size.";
        "state-font-underline", "States[].FontUnderline", Ignored, "underlined titles", "The host title model has no underline.";
        "state-multi-action-image", "States[].MultiActionImage", Ignored, "multi-action picture", "Uses the regular state artwork.";
        "encoder-layout", "Encoder.layout", Provided, "encoder layout", "Loads the feedback layout and falls back to the default layout.";
        "encoder-trigger-description", "Encoder.TriggerDescription", Provided, "encoder trigger descriptions", "Initialises live gesture labels.";
        "encoder-long-touch-description", "Encoder.TriggerDescription.LongTouch", Provided, "long-touch description", "Labels the long-touch gesture.";
        "encoder-push-description", "Encoder.TriggerDescription.Push", Provided, "push description", "Labels the push gesture.";
        "encoder-rotate-description", "Encoder.TriggerDescription.Rotate", Provided, "rotation description", "Labels the rotate gesture.";
        "encoder-touch-description", "Encoder.TriggerDescription.Touch", Provided, "touch description", "Labels the touch gesture.";
        "encoder-stack-colour", "Encoder.StackColor", Ignored, "dial stack colour", "Leaves the host's stack presentation in effect.";
        "encoder-icon", "Encoder.Icon", Ignored, "encoder disc icon", "The editor has no separate dial disc image.";
        "encoder-background", "Encoder.background", Provided, "encoder background", "Draws a package image under strip feedback.";
    }
    PluginEvent {
        "device-connected", "deviceDidConnect", Provided, "device connection", "Announces a device after launch.";
        "device-changed", "deviceDidChange", NotProvided, "device changes", "The host sends device connection and disconnection events.";
        "device-disconnected", "deviceDidDisconnect", Provided, "device disconnection", "Reports a device removal after its controls disappear.";
        "action-appeared", "willAppear", Provided, "action appearance", "Announces a visible action instance.";
        "action-disappeared", "willDisappear", Provided, "action disappearance", "Retires an action instance.";
        "key-down", "keyDown", Provided, "key press", "Delivers the key press to its action.";
        "key-up", "keyUp", Provided, "key release", "Delivers the key release with the resulting state.";
        "dial-down", "dialDown", Provided, "dial press", "Delivers the dial press to its action.";
        "dial-up", "dialUp", Provided, "dial release", "Delivers the dial release to its action.";
        "dial-rotate", "dialRotate", Provided, "dial rotation", "Delivers rotation and the current press state.";
        "touch-tap", "touchTap", Provided, "strip touch", "Delivers the touch position and long-press state.";
        "title-parameters", "titleParametersDidChange", Provided, "title parameters", "Reports the current title style after appearance and on edits.";
        "action-settings-event", "didReceiveSettings", Provided, "action settings event", "Reports action settings to the requesting or receiving plugin.";
        "global-settings-event", "didReceiveGlobalSettings", Provided, "global settings event", "Reports settings scoped to the installed package.";
        "action-resources-event", "didReceiveResources", Provided, "action resources event", "Returns the action's package resource references.";
        "settings-page-appeared", "propertyInspectorDidAppear", Provided, "settings page opened", "Reports the action whose settings page opened.";
        "settings-page-disappeared", "propertyInspectorDidDisappear", Provided, "settings page closed", "Reports an ordinary settings-page close.";
        "page-message-to-plugin", "sendToPlugin", Provided, "message from settings page", "Delivers the associated page's message.";
        "system-wake", "systemDidWakeUp", Provided, "system wake", "Notifies running plugins without replaying appearances.";
        "application-launched", "applicationDidLaunch", NotProvided, "application launch events", "Application monitoring is unavailable.";
        "application-terminated", "applicationDidTerminate", NotProvided, "application exit events", "Application monitoring is unavailable.";
        "deep-link", "didReceiveDeepLink", NotProvided, "plugin deep links", "Does not route desktop deep links to plugins.";
        "show-settings-interface", "showSettingsInterface", NotProvided, "show plugin settings window", "Only action settings pages are available.";
        "plugin-secrets-event", "didReceiveSecrets", NotProvided, "stored secrets reply", "The host does not supply stored secrets.";
    }
    PluginCommand {
        "register-plugin", "registerPlugin", Provided, "plugin registration", "Redeems a launch value and binds the connection.";
        "set-title", "setTitle", Provided, "runtime title", "Changes or clears the runtime title layer.";
        "set-image", "setImage", Provided, "runtime image", "Changes or clears the runtime picture layer.";
        "set-state", "setState", Provided, "action state", "Selects a valid state for the action.";
        "show-ok", "showOk", Provided, "success feedback", "Shows a temporary success mark.";
        "show-alert", "showAlert", Provided, "alert feedback", "Shows a temporary alert mark.";
        "set-feedback", "setFeedback", Provided, "dial feedback", "Updates items in the live strip layout.";
        "set-feedback-layout", "setFeedbackLayout", Provided, "dial feedback layout", "Replaces the strip layout when it loads.";
        "set-trigger-description", "setTriggerDescription", Provided, "runtime trigger descriptions", "Patches the dial gesture labels.";
        "set-settings", "setSettings", Provided, "write action settings", "Writes settings and notifies an open page.";
        "get-settings", "getSettings", Provided, "read action settings", "Replies to the requesting plugin.";
        "set-global-settings", "setGlobalSettings", Provided, "write package settings", "Writes settings scoped to the package.";
        "get-global-settings", "getGlobalSettings", Provided, "read package settings", "Replies with the package's settings.";
        "send-to-property-inspector", "sendToPropertyInspector", Provided, "message to settings page", "Delivers to an open and registered settings page.";
        "plugin-send-to-plugin", "sendToPlugin", Ignored, "plugin-originated message to plugin", "Only a settings page can originate this message.";
        "open-url", "openUrl", Provided, "open a link", "Passes an absolute URL to the desktop opener.";
        "log-message", "logMessage", Provided, "plugin log message", "Appends to the bounded plugin log.";
        "switch-to-profile", "switchToProfile", Provided, "switch bundled profiles", "Switches profiles scoped to the sending plugin and deck.";
        "get-resources", "getResources", Provided, "read action resources", "Returns the action's package resource references.";
        "set-resources", "setResources", Provided, "write action resources", "Replaces the action's package resource references.";
        "stored-secrets", "getSecrets", NotProvided, "stored secrets", "Drops the request without a reply.";
        "register-device", "registerDevice", NotProvided, "plugin device registration", "The host manages its own devices.";
        "deregister-device", "deregisterDevice", NotProvided, "plugin device removal", "The host manages its own devices.";
        "rerender-images", "rerenderImages", NotProvided, "device image refresh", "The host manages its own device rendering.";
    }
    PageEvent {
        "page-action-settings-event", "didReceiveSettings", Provided, "settings-page action settings event", "Reports the associated action's settings.";
        "page-global-settings-event", "didReceiveGlobalSettings", Provided, "settings-page package settings event", "Reports package settings to the page.";
        "page-message-from-plugin", "sendToPropertyInspector", Provided, "message from plugin", "Delivers a plugin message while the page is registered.";
        "page-action-resources-event", "didReceiveResources", NotProvided, "settings-page action resources event", "Only the plugin receives its action resource references.";
        "page-secrets-event", "didReceiveSecrets", NotProvided, "settings-page stored secrets reply", "The host does not supply stored secrets.";
    }
    PageCommand {
        "register-property-inspector", "registerPropertyInspector", Provided, "settings page registration", "Binds the page socket to its action context.";
        "page-set-settings", "setSettings", Provided, "settings-page action settings write", "Writes the associated action's settings and notifies the plugin.";
        "page-get-settings", "getSettings", Provided, "settings-page action settings read", "Replies to the requesting page.";
        "page-set-global-settings", "setGlobalSettings", Provided, "settings-page package settings write", "Writes package settings and notifies the plugin.";
        "page-get-global-settings", "getGlobalSettings", Provided, "settings-page package settings read", "Replies to the requesting page with package settings.";
        "page-send-to-plugin", "sendToPlugin", Provided, "settings page message to plugin", "Forwards the message under the page's bound action.";
        "page-open-url", "openUrl", Provided, "settings-page link", "Passes an absolute URL to the desktop opener.";
        "page-log-message", "logMessage", Provided, "settings page log message", "Appends to the bounded plugin log.";
        "stored-secrets", "getSecrets", NotProvided, "stored secrets", "Drops the request without a reply.";
        "page-get-resources", "getResources", NotProvided, "read action resources from settings pages", "Only the plugin can request action resources.";
        "page-set-resources", "setResources", NotProvided, "write action resources from settings pages", "Only the plugin can replace action resources.";
    }
    PageHost {
        "page-sdk-connect", "connectElgatoStreamDeckSocket / connectOpenActionSocket", Provided, "settings-page SDK connection", "Calls the SDK entry with page registration and context information.";
        "page-info", "inInfo", Provided, "settings-page host information", "Supplies the launch SDK information and the current deck.";
        "page-action-info", "inActionInfo", Provided, "settings-page action information", "Supplies settings, deck coordinates, controller and state.";
        "page-browser-popup", "window.open", Provided, "browser pop-ups", "Opens external links in the desktop browser.";
        "page-network", "fetch / WebSocket", Provided, "settings-page network access", "Allows package and cross-origin requests.";
    }
}

pub(crate) fn lookup(kind: Kind, wire: &str) -> Option<&'static Capability> {
    TABLE
        .iter()
        .find(|row| row.kind == kind && row.wire == wire)
}

pub(crate) fn command_id(id: &str) -> Option<&'static str> {
    TABLE.iter().find_map(|row| {
        (matches!(row.kind, Kind::PluginCommand | Kind::PageCommand)
            && row.status == Status::NotProvided
            && row.id == id)
            .then_some(row.id)
    })
}

/// Resolve the display label for a capability identifier.
#[must_use]
pub fn label(id: &str) -> Option<&'static str> {
    TABLE
        .iter()
        .find_map(|row| (row.id == id).then_some(row.label))
}

pub(crate) fn declared(document: &Value) -> Vec<&'static str> {
    TABLE
        .iter()
        .filter_map(|row| {
            (row.status == Status::NotProvided
                && row.declaration.is_some_and(|declares| declares(document)))
            .then_some(row.id)
        })
        .collect()
}

fn monitors_applications(document: &Value) -> bool {
    Member::Applications
        .get(document)
        .and_then(Value::as_object)
        .is_some_and(|platforms| {
            platforms
                .values()
                .any(|list| list.as_array().is_some_and(|list| !list.is_empty()))
        })
}

fn requests_settings_window(document: &Value) -> bool {
    Member::SettingsWindow
        .get(document)
        .and_then(Value::as_bool)
        == Some(true)
}

fn requests_auto_install(document: &Value) -> bool {
    Member::Profiles
        .get(document)
        .and_then(Value::as_array)
        .is_some_and(|profiles| profiles.iter().any(profile_auto_install))
}

fn requests_unavailable_controller(document: &Value) -> bool {
    Member::Actions
        .get(document)
        .and_then(Value::as_array)
        .is_some_and(|actions| {
            actions.iter().any(|action| {
                Member::Controllers
                    .get(action)
                    .and_then(Value::as_array)
                    .is_some_and(|controllers| {
                        controllers
                            .iter()
                            .any(|value| value.as_str() == Some("Neo"))
                    })
            })
        })
}

fn requests_newer_host(document: &Value) -> bool {
    let Some(minimum) = Member::Software
        .get(document)
        .and_then(|software| Member::SoftwareMinimum.get(software))
        .and_then(Value::as_str)
    else {
        return false;
    };
    if !minimum
        .split('.')
        .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return false;
    }
    let mut host = APPLICATION_VERSION.split('.');
    for part in minimum.split('.') {
        let left = part.trim_start_matches('0');
        let right = host.next().unwrap_or_default().trim_start_matches('0');
        let order = left.len().cmp(&right.len()).then_with(|| left.cmp(right));
        if order.is_ne() {
            return order.is_gt();
        }
    }
    false
}

const STREAM_DECK_SDK_VERSION: &str = "3.0.1";
const OPENACTION_REVISION: &str = "372ceca";

/// Generate the support document from the SDK inventory.
#[must_use]
pub fn markdown() -> String {
    let mut output = format!(
        "# Plugin support\n\nThis table was checked against [Stream Deck SDK {STREAM_DECK_SDK_VERSION}](https://docs.elgato.com/streamdeck/sdk/) and the [OpenAction API](https://github.com/OpenActionAPI/docs/tree/{OPENACTION_REVISION}) at source revision `{OPENACTION_REVISION}`.\n\n\
        - **provided** - works within the documented host limits.\n\
        - **ignored** - accepted without an effect.\n\
        - **not provided** - a plugin that relies on this capability can lose function.\n\n\
        To regenerate from the repository root, run the built `myxstream-deckd plugin-support` command and write stdout to `docs/plugin-support.md`.\n",
    );
    let mut current = None;
    for row in TABLE {
        if current != Some(row.kind) {
            current = Some(row.kind);
            let _ = write!(output, "\n## {}\n\n", row.kind.heading());
            output.push_str(
                "| Wire name | Capability id | Status | Label | Effect |\n|---|---|---|---|---|\n",
            );
        }
        let _ = writeln!(
            output,
            "| `{}` | `{}` | {} | {} | {} |",
            row.wire,
            row.id,
            row.status.text(),
            row.label,
            row.effect
        );
    }
    output
}

#[cfg(test)]
mod tests;
