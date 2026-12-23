# Plugin support

This table was checked against [Stream Deck SDK 3.0.1](https://docs.elgato.com/streamdeck/sdk/) and the [OpenAction API](https://github.com/OpenActionAPI/docs/tree/372ceca) at source revision `372ceca`.

- **provided** - works within the documented host limits.
- **ignored** - accepted without an effect.
- **not provided** - a plugin that relies on this capability can lose function.

To regenerate from the repository root, run the built `myxstream-deckd plugin-support` command and write stdout to `docs/plugin-support.md`.

## Plugin manifest

| Wire name | Capability id | Status | Label | Effect |
|---|---|---|---|---|
| `ApplicationsToMonitor` | `application-monitoring` | not provided | application monitoring | Declaring processes does not subscribe the plugin to launch or exit events. |
| `Name` | `plugin-name` | provided | plugin name | Names the package in its installed and inspection rows. |
| `Author` | `plugin-author` | provided | plugin author | Shows the publisher in the installed and inspection rows. |
| `Version` | `plugin-version` | provided | plugin version | Reports the version in launch information and on install or replacement. |
| `Icon` | `plugin-icon` | provided | plugin icon | Resolves a package picture for the icon and category fallback. |
| `Description` | `plugin-description` | ignored | plugin description | The package description has no host effect. |
| `Category` | `plugin-category` | provided | action category | Groups the package's actions. |
| `CategoryIcon` | `plugin-category-icon` | provided | category icon | Resolves category artwork with the package icon as fallback. |
| `UUID` | `plugin-uuid` | provided | plugin identifier | Reports the UUID at launch when supplied. The directory identifies the installation. |
| `SDKVersion` | `sdk-version` | ignored | SDK version declaration | The selected entry and system runtime determine launch eligibility. |
| `Software.MinimumVersion` | `minimum-host-version` | not provided | newer SDK host version | Warns when a package requests a version higher than the reported SDK level. |
| `Software` | `software` | provided | software requirements | Reads the minimum host version for inspection. |
| `OS` | `plugin-os` | ignored | plugin OS declaration | The Linux or Node.js entry determines launch eligibility. |
| `OS[].Platform` | `plugin-os-platform` | ignored | OS platform declaration | The OS list does not restrict a usable entry. |
| `OS[].MinimumVersion` | `plugin-os-minimum` | ignored | OS minimum version | The OS list does not restrict a usable entry. |
| `OS[].Version` | `plugin-os-version` | ignored | OS version declaration | The OS list does not restrict a usable entry. |
| `CodePath` | `common-entry` | provided | common entry point | Uses the common entry when there is no Linux override. |
| `CodePathWin` | `windows-entry` | ignored | Windows entry point | Selects a Linux or common entry when one exists. |
| `CodePathMac` | `mac-entry` | ignored | macOS entry point | Selects a Linux or common entry when one exists. |
| `CodePathLin` | `linux-entry` | provided | Linux entry point | Uses the Linux entry when no target entry is selected. |
| `CodePaths` | `target-entry` | provided | entry by build target | Prefers an entry for the build target triple. |
| `Nodejs` | `node-options` | ignored | Node.js launch options | The selected script determines whether to use system Node.js. |
| `Nodejs.Version` | `node-version` | ignored | Node.js version declaration | Uses system Node.js 20 or newer. |
| `Nodejs.Debug` | `node-debug` | ignored | Node.js debugging options | Launches Node.js without an SDK debug switch. |
| `Nodejs.GenerateProfilerOutput` | `node-profiler` | ignored | Node.js profiling options | Launches Node.js without an SDK profiling switch. |
| `PropertyInspectorPath` | `plugin-inspector` | provided | default action settings page | Uses the package page when the action supplies no page. |
| `Profiles` | `bundled-profiles` | provided | bundled profiles | Lists bundled profiles for explicit install on matching decks. |
| `Profiles[].Name` | `profile-name` | provided | bundled profile name | Identifies the package-relative profile for import and switching. |
| `Profiles[].DeviceType` | `profile-device` | provided | bundled profile device type | Matches a bundled profile to the physical deck type. |
| `Profiles[].Readonly` | `profile-readonly` | provided | read-only bundled profiles | Applies the read-only flag when importing a profile. |
| `Profiles[].DontAutoSwitchWhenInstalled` | `profile-auto-switch` | ignored | bundled profile switch preference | Explicit import leaves the live profile selected. |
| `Profiles[].AutoInstall` | `profile-auto-install` | not provided | automatic bundled profile installation | Missing or true requests automatic installation. Bundled profiles are installed explicitly. |
| `DefaultWindowSize` | `default-window-size` | ignored | default window size | Settings pages use host-managed window dimensions. |
| `SupportURL` | `plugin-support-url` | ignored | plugin support link | The manifest support link has no host effect. |
| `URL` | `plugin-url` | ignored | plugin website | The manifest website has no host effect. |
| `HasSettingsInterface` | `plugin-settings-window` | not provided | plugin settings window | Action settings pages are available. A separate plugin window is unavailable. |
| `DeviceNamespace` | `device-namespace` | not provided | device-driver packages | Device-driver packages retain their existing install refusal. |
| `<locale>.json` | `localised-manifest` | ignored | localised manifest text | Uses the labels in the effective manifest. |
| `manifest.linux.json` | `linux-manifest` | provided | Linux manifest overlay | Applies the Linux overlay without changing package identity. |
| `manifest.json (BOM)` | `manifest-bom` | provided | manifest UTF-8 marker | Accepts one leading UTF-8 byte order mark. |
| `.sdPlugin` | `package-folder` | provided | package folder identity | Uses the folder basename as the install id. |
| `Actions` | `actions` | provided | plugin actions | Projects the package's actions into the host action provider. |
| `x-myxstream` | `plugin-extension` | ignored | host-only plugin metadata | Drops package-supplied host metadata. |

## Action manifest

| Wire name | Capability id | Status | Label | Effect |
|---|---|---|---|---|
| `UUID` | `action-uuid` | provided | action identifier | Identifies the action in stored assignments and events. |
| `Name` | `action-name` | provided | action name | Labels the action in the catalogue. |
| `Icon` | `action-icon` | provided | action icon | Supplies library artwork and a fallback state image. |
| `Tooltip` | `action-tooltip` | provided | action tooltip | Supplies the action's catalogue description. |
| `Controllers` | `action-controllers` | provided | action controllers | Places actions on Keypad and Encoder, defaulting to Keypad. |
| `Controllers[] (Neo)` | `unavailable-controller` | not provided | unavailable controller kinds | Accepts Neo declarations but does not offer Neo plugin actions. |
| `States` | `action-states` | provided | action states | Copies state defaults into new assignments within the authoring limit. |
| `DisableAutomaticStates` | `automatic-states` | provided | automatic state switching | Suppresses two-state key-up toggling when true. |
| `VisibleInActionsList` | `visible-in-actions-list` | provided | action library visibility | Hides the action from the library when false. |
| `SupportedInMultiActions` | `multi-action-placement` | provided | multi-action placement | Applies the action's container eligibility flag. |
| `SupportedInKeyLogicActions` | `key-logic-placement` | ignored | key logic placement flag | Container eligibility follows SupportedInMultiActions. |
| `UserTitleEnabled` | `user-title-enabled` | provided | user title editing | Locks user title edits when false. |
| `PropertyInspectorPath` | `action-inspector` | provided | action settings page | Uses the action-specific page ahead of the package default. |
| `Encoder` | `encoder` | provided | encoder configuration | Supplies the initial dial layout and trigger descriptions. |
| `OS` | `action-os` | ignored | action OS declaration | Placement follows the controller and package runtime. |
| `DisableCaching` | `disable-caching` | ignored | display caching flag | The host manages its display cache. |
| `SupportURL` | `action-support-url` | ignored | action support link | The manifest support link has no host effect. |
| `x-myxstream` | `action-extension` | ignored | host-only action metadata | Drops action-supplied host metadata. |
| `States[].Image` | `state-image` | provided | state picture | Uses package artwork and falls back to the action icon. |
| `States[].Name` | `state-name` | provided | state name | Labels authoring states. |
| `States[].Title` | `state-title` | provided | default state title | Supplies the manifest title layer. |
| `States[].ShowTitle` | `state-show-title` | provided | default title visibility | Supplies the manifest title visibility. |
| `States[].TitleColor` | `state-title-colour` | provided | default title colour | Supplies the manifest title colour. |
| `States[].TitleAlignment` | `state-title-alignment` | provided | default title alignment | Supplies the manifest title alignment. |
| `States[].FontFamily` | `state-font-family` | ignored | default font family | Uses a host font. |
| `States[].FontStyle` | `state-font-style` | provided | default font style | Maps bold and italic to the title model. |
| `States[].FontSize` | `state-font-size` | provided | default font size | Uses a supported integer title size. |
| `States[].FontUnderline` | `state-font-underline` | ignored | underlined titles | The host title model has no underline. |
| `States[].MultiActionImage` | `state-multi-action-image` | ignored | multi-action picture | Uses the regular state artwork. |
| `Encoder.layout` | `encoder-layout` | provided | encoder layout | Loads the feedback layout and falls back to the default layout. |
| `Encoder.TriggerDescription` | `encoder-trigger-description` | provided | encoder trigger descriptions | Initialises live gesture labels. |
| `Encoder.TriggerDescription.LongTouch` | `encoder-long-touch-description` | provided | long-touch description | Labels the long-touch gesture. |
| `Encoder.TriggerDescription.Push` | `encoder-push-description` | provided | push description | Labels the push gesture. |
| `Encoder.TriggerDescription.Rotate` | `encoder-rotate-description` | provided | rotation description | Labels the rotate gesture. |
| `Encoder.TriggerDescription.Touch` | `encoder-touch-description` | provided | touch description | Labels the touch gesture. |
| `Encoder.StackColor` | `encoder-stack-colour` | ignored | dial stack colour | Leaves the host's stack presentation in effect. |
| `Encoder.Icon` | `encoder-icon` | ignored | encoder disc icon | The editor has no separate dial disc image. |
| `Encoder.background` | `encoder-background` | provided | encoder background | Draws a package image under strip feedback. |

## Events sent to plugins

| Wire name | Capability id | Status | Label | Effect |
|---|---|---|---|---|
| `deviceDidConnect` | `device-connected` | provided | device connection | Announces a device after launch. |
| `deviceDidChange` | `device-changed` | not provided | device changes | The host sends device connection and disconnection events. |
| `deviceDidDisconnect` | `device-disconnected` | provided | device disconnection | Reports a device removal after its controls disappear. |
| `willAppear` | `action-appeared` | provided | action appearance | Announces a visible action instance. |
| `willDisappear` | `action-disappeared` | provided | action disappearance | Retires an action instance. |
| `keyDown` | `key-down` | provided | key press | Delivers the key press to its action. |
| `keyUp` | `key-up` | provided | key release | Delivers the key release with the resulting state. |
| `dialDown` | `dial-down` | provided | dial press | Delivers the dial press to its action. |
| `dialUp` | `dial-up` | provided | dial release | Delivers the dial release to its action. |
| `dialRotate` | `dial-rotate` | provided | dial rotation | Delivers rotation and the current press state. |
| `touchTap` | `touch-tap` | provided | strip touch | Delivers the touch position and long-press state. |
| `titleParametersDidChange` | `title-parameters` | provided | title parameters | Reports the current title style after appearance and on edits. |
| `didReceiveSettings` | `action-settings-event` | provided | action settings event | Reports action settings to the requesting or receiving plugin. |
| `didReceiveGlobalSettings` | `global-settings-event` | provided | global settings event | Reports settings scoped to the installed package. |
| `didReceiveResources` | `action-resources-event` | provided | action resources event | Returns the action's package resource references. |
| `propertyInspectorDidAppear` | `settings-page-appeared` | provided | settings page opened | Reports the action whose settings page opened. |
| `propertyInspectorDidDisappear` | `settings-page-disappeared` | provided | settings page closed | Reports an ordinary settings-page close. |
| `sendToPlugin` | `page-message-to-plugin` | provided | message from settings page | Delivers the associated page's message. |
| `systemDidWakeUp` | `system-wake` | provided | system wake | Notifies running plugins without replaying appearances. |
| `applicationDidLaunch` | `application-launched` | not provided | application launch events | Application monitoring is unavailable. |
| `applicationDidTerminate` | `application-terminated` | not provided | application exit events | Application monitoring is unavailable. |
| `didReceiveDeepLink` | `deep-link` | not provided | plugin deep links | Does not route desktop deep links to plugins. |
| `showSettingsInterface` | `show-settings-interface` | not provided | show plugin settings window | Only action settings pages are available. |
| `didReceiveSecrets` | `plugin-secrets-event` | not provided | stored secrets reply | The host does not supply stored secrets. |

## Commands from plugins

| Wire name | Capability id | Status | Label | Effect |
|---|---|---|---|---|
| `registerPlugin` | `register-plugin` | provided | plugin registration | Redeems a launch value and binds the connection. |
| `setTitle` | `set-title` | provided | runtime title | Changes or clears the runtime title layer. |
| `setImage` | `set-image` | provided | runtime image | Changes or clears the runtime picture layer. |
| `setState` | `set-state` | provided | action state | Selects a valid state for the action. |
| `showOk` | `show-ok` | provided | success feedback | Shows a temporary success mark. |
| `showAlert` | `show-alert` | provided | alert feedback | Shows a temporary alert mark. |
| `setFeedback` | `set-feedback` | provided | dial feedback | Updates items in the live strip layout. |
| `setFeedbackLayout` | `set-feedback-layout` | provided | dial feedback layout | Replaces the strip layout when it loads. |
| `setTriggerDescription` | `set-trigger-description` | provided | runtime trigger descriptions | Patches the dial gesture labels. |
| `setSettings` | `set-settings` | provided | write action settings | Writes settings and notifies an open page. |
| `getSettings` | `get-settings` | provided | read action settings | Replies to the requesting plugin. |
| `setGlobalSettings` | `set-global-settings` | provided | write package settings | Writes settings scoped to the package. |
| `getGlobalSettings` | `get-global-settings` | provided | read package settings | Replies with the package's settings. |
| `sendToPropertyInspector` | `send-to-property-inspector` | provided | message to settings page | Delivers to an open and registered settings page. |
| `sendToPlugin` | `plugin-send-to-plugin` | ignored | plugin-originated message to plugin | Only a settings page can originate this message. |
| `openUrl` | `open-url` | provided | open a link | Passes an absolute URL to the desktop opener. |
| `logMessage` | `log-message` | provided | plugin log message | Appends to the bounded plugin log. |
| `switchToProfile` | `switch-to-profile` | provided | switch bundled profiles | Switches profiles scoped to the sending plugin and deck. |
| `getResources` | `get-resources` | provided | read action resources | Returns the action's package resource references. |
| `setResources` | `set-resources` | provided | write action resources | Replaces the action's package resource references. |
| `getSecrets` | `stored-secrets` | not provided | stored secrets | Drops the request without a reply. |
| `registerDevice` | `register-device` | not provided | plugin device registration | The host manages its own devices. |
| `deregisterDevice` | `deregister-device` | not provided | plugin device removal | The host manages its own devices. |
| `rerenderImages` | `rerender-images` | not provided | device image refresh | The host manages its own device rendering. |

## Events sent to settings pages

| Wire name | Capability id | Status | Label | Effect |
|---|---|---|---|---|
| `didReceiveSettings` | `page-action-settings-event` | provided | settings-page action settings event | Reports the associated action's settings. |
| `didReceiveGlobalSettings` | `page-global-settings-event` | provided | settings-page package settings event | Reports package settings to the page. |
| `sendToPropertyInspector` | `page-message-from-plugin` | provided | message from plugin | Delivers a plugin message while the page is registered. |
| `didReceiveResources` | `page-action-resources-event` | not provided | settings-page action resources event | Only the plugin receives its action resource references. |
| `didReceiveSecrets` | `page-secrets-event` | not provided | settings-page stored secrets reply | The host does not supply stored secrets. |

## Commands from settings pages

| Wire name | Capability id | Status | Label | Effect |
|---|---|---|---|---|
| `registerPropertyInspector` | `register-property-inspector` | provided | settings page registration | Binds the page socket to its action context. |
| `setSettings` | `page-set-settings` | provided | settings-page action settings write | Writes the associated action's settings and notifies the plugin. |
| `getSettings` | `page-get-settings` | provided | settings-page action settings read | Replies to the requesting page. |
| `setGlobalSettings` | `page-set-global-settings` | provided | settings-page package settings write | Writes package settings and notifies the plugin. |
| `getGlobalSettings` | `page-get-global-settings` | provided | settings-page package settings read | Replies to the requesting page with package settings. |
| `sendToPlugin` | `page-send-to-plugin` | provided | settings page message to plugin | Forwards the message under the page's bound action. |
| `openUrl` | `page-open-url` | provided | settings-page link | Passes an absolute URL to the desktop opener. |
| `logMessage` | `page-log-message` | provided | settings page log message | Appends to the bounded plugin log. |
| `getSecrets` | `stored-secrets` | not provided | stored secrets | Drops the request without a reply. |
| `getResources` | `page-get-resources` | not provided | read action resources from settings pages | Only the plugin can request action resources. |
| `setResources` | `page-set-resources` | not provided | write action resources from settings pages | Only the plugin can replace action resources. |

## Settings-page host

| Wire name | Capability id | Status | Label | Effect |
|---|---|---|---|---|
| `connectElgatoStreamDeckSocket / connectOpenActionSocket` | `page-sdk-connect` | provided | settings-page SDK connection | Calls the SDK entry with page registration and context information. |
| `inInfo` | `page-info` | provided | settings-page host information | Supplies the launch SDK information and the current deck. |
| `inActionInfo` | `page-action-info` | provided | settings-page action information | Supplies settings, deck coordinates, controller and state. |
| `window.open` | `page-browser-popup` | provided | browser pop-ups | Opens external links in the desktop browser. |
| `fetch / WebSocket` | `page-network` | provided | settings-page network access | Allows package and cross-origin requests. |
