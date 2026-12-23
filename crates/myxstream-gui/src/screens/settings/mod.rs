//! Settings sheet and its shared Devices and Plugins surfaces.
//!
//! The screen composes only public, Skin-based primitives.
//! `view` holds settings sheet layout, navigation and preference panes.
//! `legacy` routes keyboard, overlay and file events for settings sheets hosted by the Control Desk.

mod legacy;
mod view;

pub(crate) mod devices;
mod diagnostics;
pub(crate) mod plugins;
mod profiles;

#[cfg(test)]
pub(crate) mod tests;

use std::sync::Arc;
use std::time::Instant;

use iced::keyboard::{Key, key::Named};
use iced::widget::{Column, Space, column, container, hover, mouse_area, row, stack};
use iced::{Alignment, Element, Length, Padding, Point, Rectangle, Task};
use myxstream_ipc::dto::audio::model::HiddenDeviceNames;
use myxstream_ipc::dto::audio::notifications::AudioNotification;
use myxstream_ipc::dto::audio::settings::{
    AudioPatch, BarPatch, SettingsResult, Update, UpdateParams,
};
use myxstream_ipc::dto::audio::values::{AtLeastOne, NodeName};
use myxstream_ipc::dto::deck::common::DeviceId;
use myxstream_ipc::dto::deck::settings::{
    Update as UpdateDeckSettings, UpdateParams as DeckSettingsUpdateParams, UpdateResult,
};
use myxstream_ipc::types::Id;
use myxstream_store::app_settings::EnhancedEffect;
use myxstream_widgets::focus::FocusId;
use myxstream_widgets::om::{
    BadgeStatus, ButtonVariant, MenuEvent, MenuState, OmButton, OmChip, OmDialog, OmDivider,
    OmMenu, OmScrim, OmScrollView, OmSelect, OmSwitchRow, SelectOption,
};
use myxstream_widgets::semantics::{Role, SemanticWidget, Semantics};
use myxstream_widgets::style::{ChipKind, ChipState};
use myxstream_widgets::text::{OmSectionLabel, OmText, TextRole, Wrap};

use crate::app::{RootCtx, ViewCtx};
use crate::model::deck::DeckModel;
use crate::models::overlay::{DismissReason, EntryId, OverlayEntry, OverlayKind, OverlayStack};
use crate::models::shortcuts::LiveAction;
use crate::models::toasts::Severity;
use crate::platform::files::FileDialogKind;
use crate::platform::prefs::PresentationChange;
use crate::platform::virtual_deck::SurfaceStatus;
use crate::screens::shell::ids as shell_ids;
use crate::screens::{
    KeyRoute, OverlayContent, Placement, RouteSheet, Screen, ScreenDue, ScreenKey,
};
use crate::vm::settings::{Section, audio_device_rows};

/// The Control Desk settings sheet.
pub const DIALOG_WIDTH: f32 = 1100.0;
pub const DIALOG_HEIGHT: f32 = 760.0;
/// Navigation rail widths.
pub const NAV_WIDTH: f32 = 196.0;
pub const NAV_WIDTH_NARROW: f32 = 164.0;

const fn adoption_chip_type(kind: ChipKind) -> &'static str {
    match kind {
        ChipKind::Callout(_) => "OmCallout",
        ChipKind::NavItem => "OmNavigationItem",
        _ => "OmChip",
    }
}
/// Body breakpoints for compact navigation and profile drill-in.
pub const COMPACT_NAV_BELOW: f32 = 560.0;
pub const PROFILE_DRILL_BELOW: f32 = 500.0;
/// Header row and footer row.
pub const HEADER_HEIGHT: f32 = 52.0;
pub const FOOTER_HEIGHT: f32 = 46.0;
/// The dialogue stays 12 px inside every window edge.
pub const WINDOW_INSET: f32 = 24.0;

/// Whether the sheet body is compact (`compactNavigation: width < 560`)
/// in a window `window_width` wide: the
/// section drop-down replaces the navigation, and Deck Devices stacks its
/// columns and cards.
pub(crate) fn body_is_compact(window_width: f32) -> bool {
    DIALOG_WIDTH.min((window_width - WINDOW_INSET).max(0.0)) < COMPACT_NAV_BELOW
}

/// Each AUDIO DEVICES switch's label.
const AVAILABLE_LABEL: &str = "Available in myXstream";

/// AUDIO DEVICES' help, the row help.
const AUDIO_DEVICES_HELP: &str = "Off: hidden from myXstream. An Output Channel bound to it plays as a virtual source until it is available again.";

pub const SETTINGS_ENTRY: &str = shell_ids::SETTINGS_SHEET;
pub const DIAGNOSTICS_ENTRY: &str = "applicationDiagnosticsDialog";
pub const PROMPT_ENTRY: &str = "deckProfileManagementPrompt";
pub const PROFILE_DELETE_ENTRY: &str = "deckProfilesDeleteDialog";
pub const PROFILE_MAPPING_REMOVE_ENTRY: &str = "deckProfilesMappingRemoveDialog";
pub const PROFILE_DEFAULT_ENTRY: &str = "deckProfilesMakeDefaultDialog";
pub const PROFILE_IMPORT_ENTRY: &str = "deckProfilesImportDialog";
pub const DEVICE_IMPORT_ENTRY: &str = "controlDeviceRestoreDialog";
pub const DEVICE_REMOVE_ENTRY: &str = "controlDeviceRemoveDialog";
pub const ADD_VIRTUAL_ENTRY: &str = "controlDeviceAddVirtualDialog";
pub const PLUGIN_CONFIRM_ENTRY: &str = "deckPackageConfirmation";
pub const SECTION_MENU_ENTRY: &str = "settingsCompactSectionMenu";
pub const EFFECT_MENU_ENTRY: &str = "settingsEnhancedEffectMenu";

/// Object names of the settings sheet's controls.
pub mod ids {
    /// The sheet body.
    pub const ROOT: &str = "settingsSheet";
    /// The shared scroll viewport for General, Audio Controls, Bar, Advanced
    /// and Developer Mode.
    pub const PANE_SCROLL: &str = "settingsPaneScroll";
    /// The sheet's Close button.
    pub const CLOSE: &str = "settingsClose";
    /// The compact section drop-down.
    pub const COMPACT_SECTION: &str = "settingsCompactSection";
    /// `"settingsNav_" + value`.
    pub const NAV_PREFIX: &str = "settingsNav_";
    /// The keyboard guidance line.
    pub const GUIDANCE: &str = "settingsKeyboardGuidance";
    /// The versions text.
    pub const VERSION: &str = "settingsVersion";
    /// The Follow default output switch.
    pub const FOLLOW_DEFAULT: &str = "settingFollowDefault";
    /// The Pause on removal switch.
    pub const PAUSE_REMOVAL: &str = "settingPauseOnRemoval";
    /// Process-wide deck palette setting.
    pub const FOLLOW_THEME: &str = "settingDeckFollowTheme";
    /// GUI-local control-removal confirmation.
    pub const CONFIRM_CONTROL_REMOVAL: &str = "settingConfirmControlRemoval";
    /// USB audio key routing.
    pub const DEVICE_VOLUME_KEYS: &str = "settingDeviceVolumeKeys";
    pub const ENHANCED_EFFECTS: &str = "settingEnhancedEffects";
    pub const ENHANCED_EFFECT: &str = "settingEnhancedEffect";
    /// The Bar icon switch.
    pub const BAR_ICON: &str = "settingBarIcon";
    /// The Bar mix name switch.
    pub const BAR_MIX: &str = "settingBarMixName";
    /// The Bar level meter switch.
    pub const BAR_METER: &str = "settingBarLevelMeter";
    /// Audio Controls → AUDIO DEVICES: the section, its
    /// help and one row per device, `+ node.name`.
    pub const AUDIO_DEVICES: &str = "settingsAudioDevices";
    pub const AUDIO_DEVICES_HELP: &str = "settingsAudioDevicesHelp";
    pub const AUDIO_DEVICE_PREFIX: &str = "settingAudioDevice_";
    /// The Reduce motion switch.
    pub const REDUCE_MOTION: &str = "settingReducedMotion";
    pub const DEVELOPER_MODE: &str = "settingDeveloperMode";
    /// The Export diagnostics button.
    pub const EXPORT_DIAGNOSTICS: &str = "settingsExportDiagnostics";
    /// Feedback line under the action row.
    pub const EXPORT_STATUS: &str = "settingsDiagnosticsExportStatus";
    /// The *Reset application settings…* button.
    pub const RESET: &str = "settingsResetConfirm";
    /// The inline confirmation box.
    pub const RESET_BOX: &str = "settingsDangerConfirmation";
    /// The confirmation's Cancel button.
    pub const RESET_CANCEL: &str = "settingsDangerCancel";
    /// The confirmation's apply button.
    pub const RESET_APPLY: &str = "settingsDangerConfirm";
    /// Stateless sample-notification buttons.
    pub const DEVELOPER_INFO: &str = "settingsDeveloperInfoToast";
    pub const DEVELOPER_WARNING: &str = "settingsDeveloperWarningToast";
    pub const DEVELOPER_ERROR: &str = "settingsDeveloperErrorToast";
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AudioSetting {
    FollowDefault,
    PauseOnRemoval,
    DeviceVolumeKeys,
    BarIcon,
    BarMixName,
    BarMeter,
}

impl AudioSetting {
    const fn object_name(self) -> &'static str {
        match self {
            Self::FollowDefault => ids::FOLLOW_DEFAULT,
            Self::PauseOnRemoval => ids::PAUSE_REMOVAL,
            Self::DeviceVolumeKeys => ids::DEVICE_VOLUME_KEYS,
            Self::BarIcon => ids::BAR_ICON,
            Self::BarMixName => ids::BAR_MIX,
            Self::BarMeter => ids::BAR_METER,
        }
    }

    fn from_object_name(name: &str) -> Option<Self> {
        [
            Self::FollowDefault,
            Self::PauseOnRemoval,
            Self::DeviceVolumeKeys,
            Self::BarIcon,
            Self::BarMixName,
            Self::BarMeter,
        ]
        .into_iter()
        .find(|setting| setting.object_name() == name)
    }

    /// Every value but Pause defaults to on when audiod
    /// has not reported settings.
    const fn fallback(self) -> bool {
        !matches!(self, Self::PauseOnRemoval)
    }
}

/// How Settings was opened.
#[derive(Clone, Debug, Default)]
pub struct OpenRequest {
    /// Open on Deck Profiles for this device and profile.
    pub deck_profiles: Option<(Option<DeviceId>, Option<Id>)>,
}

#[derive(Clone, Debug)]
pub enum Message {
    SelectSection(Section),
    OpenSectionMenu(Rectangle),
    SectionMenu(MenuEvent),
    OpenEffectMenu(Rectangle),
    EffectMenu(MenuEvent),
    Close,
    ToggleAudio(AudioSetting, bool),
    AudioWriteFinished(AudioSetting, Result<SettingsResult, Arc<str>>),
    ToggleDeckTheme(bool),
    ToggleConfirmControlRemoval(bool),
    DeckThemeWritten(Result<UpdateResult, Arc<str>>),
    /// An AUDIO DEVICES switch: the device's `node.name` and
    /// whether it is available.
    ToggleDevice(String, bool),
    HiddenWriteFinished(Result<SettingsResult, Arc<str>>),
    ToggleReducedMotion(bool),
    ToggleDeveloperMode(bool),
    ToggleEnhancedEffects(bool),
    ExportDiagnostics,
    ResetOpen,
    ResetCancel,
    ResetConfirm,
    ShowTestToast(Severity),
    Devices(devices::Event),
    Diagnostics(diagnostics::Event),
    Profiles(profiles::Event),
    Plugins(plugins::Event),
    /// The Device settings sheet shared with the Control Desk.
    LegacyDevices(devices::Event),
    /// The plugins route sheet shared with the Control Desk.
    LegacyPlugins(plugins::Event),
}

#[derive(Debug, Default)]
pub struct Settings {
    section: Section,
    reset_open: bool,
    optimistic: OptimisticAudio,
    /// The hidden device list being written: the switches show
    /// it until audiod answers, then follow audiod's settings.
    hidden_write: Option<Vec<String>>,
    /// The last failed audio write (`audio.error`, cleared by the next
    /// success).
    audio_error: Option<String>,
    devices: devices::State,
    diagnostics: diagnostics::State,
    profiles: profiles::State,
    profiles_initial_focus_pending: bool,
    plugins: plugins::State,
    section_menu: Option<(Rectangle, MenuState)>,
    effect_menu: Option<(Rectangle, MenuState)>,
    /// Each press is a distinct notification source, so identical sample
    /// copy still creates a new toast and a new Error cue when applicable.
    developer_toast_generation: u64,
    legacy: Legacy,
}

/// The shared components mounted in the Control Desk sheet.
#[derive(Debug, Default)]
struct Legacy {
    devices: Option<devices::State>,
    plugins: Option<plugins::State>,
}

impl Settings {
    fn write_deck_theme(value: bool, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some(handle) = ctx.deck().handle().cloned() else {
            return Task::none();
        };
        Task::perform(
            handle.call::<UpdateDeckSettings>(DeckSettingsUpdateParams {
                follow_theme: value,
            }),
            |result| {
                Message::DeckThemeWritten(result.map_err(|error| Arc::from(error.to_string())))
            },
        )
    }

    fn mount_legacy_devices_for(
        &mut self,
        device: DeviceId,
        owner: ScreenKey,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let entry = EntryId::new(devices::ids::ROUTE);
        let mut state = devices::State::legacy(device, owner, entry.clone()); // clone: the state and the overlay name the entry.
        let task = state.entered(ctx).map(Message::LegacyDevices);
        self.legacy.devices = Some(state);
        self.legacy.plugins = None;
        let _opened = ctx.try_open_overlay(
            OverlayEntry::new(entry, owner, OverlayKind::Dialog).route("device.settings"),
        );
        task
    }

    fn mount_legacy_plugins_for(
        &mut self,
        owner: ScreenKey,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let entry = EntryId::new(plugins::ids::ROUTE);
        let state = plugins::State::legacy(owner, entry.clone()); // clone: the state and the overlay name the entry.
        self.legacy.plugins = Some(state);
        self.legacy.devices = None;
        let _opened = ctx.try_open_overlay(
            OverlayEntry::new(entry, owner, OverlayKind::Dialog).route("packages"),
        );
        Task::none()
    }

    /// Mounts the Control Desk's route using the shared Settings
    /// component and the Control screen's root context.
    pub(crate) fn mount_control_route(
        &mut self,
        route: RouteSheet,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        match route {
            RouteSheet::DeviceSettings(device) => {
                self.mount_legacy_devices_for(device, ScreenKey::Control, ctx)
            }
            RouteSheet::Plugins => self.mount_legacy_plugins_for(ScreenKey::Control, ctx),
        }
    }

    /// Whether a shared Control Desk route is mounted.
    pub(crate) const fn control_route_open(&self) -> bool {
        self.legacy.devices.is_some() || self.legacy.plugins.is_some()
    }

    /// Delivers a typed deadline to the shared Devices form mounted by the
    /// Control Desk. Other typed deadlines do not belong to that host.
    pub(crate) fn control_due(&mut self, due: ScreenDue, ctx: &mut RootCtx<'_>) -> Task<Message> {
        self.legacy
            .devices
            .as_mut()
            .and_then(|state| state.due(due, ctx))
            .map_or_else(Task::none, |task| task.map(Message::LegacyDevices))
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct OptimisticAudio {
    follow_default: Option<bool>,
    pause_removal: Option<bool>,
    device_volume_keys: Option<bool>,
    bar_icon: Option<bool>,
    bar_mix: Option<bool>,
    bar_meter: Option<bool>,
}

impl OptimisticAudio {
    fn slot(&mut self, setting: AudioSetting) -> &mut Option<bool> {
        match setting {
            AudioSetting::FollowDefault => &mut self.follow_default,
            AudioSetting::PauseOnRemoval => &mut self.pause_removal,
            AudioSetting::DeviceVolumeKeys => &mut self.device_volume_keys,
            AudioSetting::BarIcon => &mut self.bar_icon,
            AudioSetting::BarMixName => &mut self.bar_mix,
            AudioSetting::BarMeter => &mut self.bar_meter,
        }
    }

    const fn get(self, setting: AudioSetting) -> Option<bool> {
        match setting {
            AudioSetting::FollowDefault => self.follow_default,
            AudioSetting::PauseOnRemoval => self.pause_removal,
            AudioSetting::DeviceVolumeKeys => self.device_volume_keys,
            AudioSetting::BarIcon => self.bar_icon,
            AudioSetting::BarMixName => self.bar_mix,
            AudioSetting::BarMeter => self.bar_meter,
        }
    }
}

/// The value a switch shows: the optimistic write, else audiod's settings,
/// else the switch default.
fn shown_audio(
    optimistic: OptimisticAudio,
    settings: Option<&myxstream_ipc::dto::audio::model::Settings>,
    setting: AudioSetting,
) -> bool {
    if let Some(value) = optimistic.get(setting) {
        return value;
    }
    let Some(settings) = settings else {
        return setting.fallback();
    };
    match setting {
        AudioSetting::FollowDefault => settings.audio.follow_default_output,
        AudioSetting::PauseOnRemoval => settings.audio.pause_playback_on_device_removal,
        AudioSetting::DeviceVolumeKeys => settings.audio.device_volume_keys,
        AudioSetting::BarIcon => settings.bar.show_icon,
        AudioSetting::BarMixName => settings.bar.show_mix_name,
        AudioSetting::BarMeter => settings.bar.show_level_meter,
    }
}

impl Settings {
    /// The sheet opened (header Settings, or the Control Desk
    /// **Profiles** route). The section is sticky
    /// and entering it loads what it shows (authoring on every Deck Profiles
    /// entry).
    pub fn opened(&mut self, request: OpenRequest, ctx: &mut RootCtx<'_>) -> Task<Message> {
        self.reset_open = false;
        if let Some((device, profile)) = request.deck_profiles {
            self.profiles.inspect(device, profile);
            self.section = Section::DeckProfiles;
        }
        let task = self.enter(self.section, ctx);
        self.profiles_initial_focus_pending = self.section == Section::DeckProfiles;
        task
    }

    /// Opens Settings with both deck sections preselected to the workbench
    /// deck.
    ///
    /// The Settings call site passes the Control Desk's shown device.
    /// Unknown ids retain the existing
    /// first-device fallback during `entered`.
    pub fn opened_for_device(
        &mut self,
        request: OpenRequest,
        device: Option<DeviceId>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        self.devices.inspect(device.clone()); // clone: both Settings deck sections own the requested id.
        self.profiles.inspect(device, None);
        self.opened(request, ctx)
    }

    /// Opens Settings → Devices and the shared Add virtual deck dialog.
    pub fn open_add_virtual(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        self.section = Section::Devices;
        Task::batch([
            self.enter(Section::Devices, ctx),
            self.devices.open_add_virtual(ctx).map(Message::Devices),
        ])
    }

    /// The virtual decks whose surface status a Devices form shows now:
    /// the Settings pane's while its Devices section is open, and the
    /// Control Desk sheet's.
    pub(crate) fn watched_virtual_surfaces(
        &self,
        overlays: &OverlayStack,
        deck: &DeckModel,
    ) -> Vec<DeviceId> {
        let pane = (self.section == Section::Devices)
            .then(|| self.devices.watched_virtual_surface(overlays, deck))
            .flatten();
        let legacy = self
            .legacy
            .devices
            .as_ref()
            .and_then(|state| state.watched_virtual_surface(overlays, deck));
        pane.into_iter().chain(legacy).collect()
    }

    /// The root's shared surface status poll answered for `device`, its
    /// observation started at `started`: every Devices form keeps it for
    /// its own selection unless it queried or acted since. Nothing
    /// is selected or asked as a result.
    pub fn virtual_surface_observed(
        &mut self,
        device: &DeviceId,
        started: Instant,
        status: &SurfaceStatus,
    ) {
        self.devices
            .virtual_status_observed(device, started, status);
        if let Some(state) = self.legacy.devices.as_mut() {
            state.virtual_status_observed(device, started, status);
        }
    }

    /// A deck link event was applied: follow the inspected device's
    /// authoring head and deckd's reported brightness.
    pub fn deck_changed(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let devices = self.devices.deck_changed(ctx).map(Message::Devices);
        let profiles = self.profiles.deck_changed(ctx).map(Message::Profiles);
        if let Some(state) = self.legacy.devices.as_mut() {
            let legacy = state.deck_changed(ctx).map(Message::LegacyDevices);
            return Task::batch([devices, profiles, legacy]);
        }
        Task::batch([devices, profiles])
    }

    /// The skin's deck projection changed: the Devices posters follow the
    /// new deck theme (`safeTheme()`).
    pub fn deck_art_changed(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let settings = self.devices.deck_art_changed(ctx).map(Message::Devices);
        if let Some(state) = self.legacy.devices.as_mut() {
            let legacy = state.deck_art_changed(ctx).map(Message::LegacyDevices);
            return Task::batch([settings, legacy]);
        }
        settings
    }

    /// The Diagnostics dialogue for a Devices form of either host (`RootCtx::open_diagnostics`).
    pub fn open_diagnostics(&mut self, owner: EntryId, ctx: &mut RootCtx<'_>) -> Task<Message> {
        self.diagnostics
            .open_for(owner, ctx)
            .map(Message::Diagnostics)
    }

    /// Delivers a root-owned typed deadline back to the owning sub-surface:
    /// a Devices deadline to the form of its host.
    fn settings_due(&mut self, due: ScreenDue, ctx: &mut RootCtx<'_>) -> Task<Message> {
        if let Some(task) = self.devices.due(due, ctx) {
            return task.map(Message::Devices);
        }
        if let Some(task) = self
            .legacy
            .devices
            .as_mut()
            .and_then(|state| state.due(due, ctx))
        {
            return task.map(Message::LegacyDevices);
        }
        match due {
            ScreenDue::DevicesBrightnessSend(_)
            | ScreenDue::DevicesBrightnessSettle(_)
            | ScreenDue::DevicesColourTrimSend(_)
            | ScreenDue::DevicesColourTrimSettle(_)
            | ScreenDue::DevicesTouchBrightnessSettle(_)
            | ScreenDue::DevicesVirtualKeySizeSend(_)
            | ScreenDue::DevicesVirtualKeySizeSettle(_)
            | ScreenDue::DevicesVirtualOpacitySend(_)
            | ScreenDue::DevicesVirtualOpacitySettle(_)
            | ScreenDue::EditorLiveWaitBound => Task::none(),
            ScreenDue::SettingsDiagnosticsMinimum => self
                .diagnostics
                .update(diagnostics::Event::MinimumElapsed, ctx)
                .map(Message::Diagnostics),
            ScreenDue::SettingsProfileDefaultFocus => {
                self.profiles.focus_default(ctx);
                Task::none()
            }
            ScreenDue::SettingsProfilesInitialFocus => {
                if self.section == Section::DeckProfiles
                    && ctx.overlays().contains(&EntryId::new(SETTINGS_ENTRY))
                {
                    ctx.focus_control(FocusId(self.profiles.initial_focus().to_owned()));
                }
                Task::none()
            }
        }
    }

    fn close(&mut self, ctx: &mut RootCtx<'_>) {
        self.profiles_initial_focus_pending = false;
        ctx.close_overlay(EntryId::new(SETTINGS_ENTRY));
    }

    fn write_audio(
        &mut self,
        setting: AudioSetting,
        value: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        *self.optimistic.slot(setting) = Some(value);
        let audio = matches!(
            setting,
            AudioSetting::FollowDefault
                | AudioSetting::PauseOnRemoval
                | AudioSetting::DeviceVolumeKeys
        )
        .then(|| {
            AtLeastOne::new(AudioPatch {
                follow_default_output: (setting == AudioSetting::FollowDefault).then_some(value),
                pause_playback_on_device_removal: (setting == AudioSetting::PauseOnRemoval)
                    .then_some(value),
                device_volume_keys: (setting == AudioSetting::DeviceVolumeKeys).then_some(value),
                hidden_devices: None,
            })
            .ok()
        })
        .flatten();
        let bar = matches!(
            setting,
            AudioSetting::BarIcon | AudioSetting::BarMixName | AudioSetting::BarMeter
        )
        .then(|| {
            AtLeastOne::new(BarPatch {
                show_icon: (setting == AudioSetting::BarIcon).then_some(value),
                show_mix_name: (setting == AudioSetting::BarMixName).then_some(value),
                show_level_meter: (setting == AudioSetting::BarMeter).then_some(value),
            })
            .ok()
        })
        .flatten();
        let Ok(params) = AtLeastOne::new(UpdateParams { audio, bar }) else {
            return Task::done(Message::AudioWriteFinished(
                setting,
                Err(Arc::from("settings patch is empty")),
            ));
        };
        let Some(handle) = ctx.audio().handle().cloned() else {
            return Task::done(Message::AudioWriteFinished(
                setting,
                Err(Arc::from(ctx.audio().error())),
            ));
        };
        Task::perform(handle.call::<Update>(params), move |result| {
            Message::AudioWriteFinished(
                setting,
                result.map_err(|error| Arc::from(error.to_string())),
            )
        })
    }

    /// The hidden device list the switches show: the one being written,
    /// else audiod's.
    fn shown_hidden(&self, audio: &crate::model::audio::AudioModel) -> Vec<String> {
        // clone: the view reads its own copy of the list being written.
        self.hidden_write.clone().unwrap_or_else(|| {
            audio.settings.as_ref().map_or_else(Vec::new, |settings| {
                settings
                    .audio
                    .hidden_devices
                    .as_slice()
                    .iter()
                    .map(|name| name.as_str().to_owned())
                    .collect()
            })
        })
    }

    /// `settings.update {audio: {hiddenDevices}}` with the
    /// complete list after the change; the switch moves at once and rolls
    /// back on an error, as the other switches do.
    fn write_hidden(
        &mut self,
        name: &str,
        available: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.hidden_write.is_some() {
            return Task::none();
        }
        let mut hidden = self.shown_hidden(ctx.audio().model());
        hidden.retain(|hidden| hidden != name);
        if !available {
            hidden.push(name.to_owned());
        }
        let Ok(names) = hidden
            .iter()
            .map(|name| NodeName::new(name.as_str()))
            .collect::<Result<Vec<_>, _>>()
        else {
            return Task::none();
        };
        let (Ok(names), Some(handle)) =
            (HiddenDeviceNames::new(names), ctx.audio().handle().cloned())
        else {
            return Task::done(Message::HiddenWriteFinished(Err(Arc::from(
                ctx.audio().error(),
            ))));
        };
        let Ok(audio) = AtLeastOne::new(AudioPatch {
            follow_default_output: None,
            pause_playback_on_device_removal: None,
            device_volume_keys: None,
            hidden_devices: Some(names),
        }) else {
            return Task::none();
        };
        let Ok(params) = AtLeastOne::new(UpdateParams {
            audio: Some(audio),
            bar: None,
        }) else {
            return Task::none();
        };
        self.hidden_write = Some(hidden);
        Task::perform(handle.call::<Update>(params), |result| {
            Message::HiddenWriteFinished(result.map_err(|error| Arc::from(error.to_string())))
        })
    }

    /// The hidden list's reply: its settings reconcile the mirror and the
    /// switches follow them; an error rolls the switch back with the red
    /// footer text.
    fn hidden_written(&mut self, result: Result<SettingsResult, Arc<str>>, ctx: &mut RootCtx<'_>) {
        self.hidden_write = None;
        match result {
            Ok(reply) => {
                self.audio_error = None;
                if let Some(generation) = ctx
                    .audio()
                    .handle()
                    .map(crate::links::audio::Handle::generation)
                {
                    let _applied = ctx
                        .audio()
                        .model_mut()
                        .apply_reply(generation, AudioNotification::SettingsChanged(reply));
                }
            }
            Err(error) => self.audio_error = Some(error.to_string()),
        }
        if let Some(error) = self.audio_error.as_deref() {
            ctx.notify("settings-audio", "Settings", error, Severity::Error, false);
        } else {
            ctx.notify("settings-audio", "Settings", "", Severity::Info, false);
        }
    }

    /// Applies an audio write's reply: the reply's settings reconcile the
    /// mirror, the optimistic value is dropped, and a
    /// failure rolls the switch back with the red footer text.
    fn audio_written(
        &mut self,
        setting: AudioSetting,
        result: Result<SettingsResult, Arc<str>>,
        ctx: &mut RootCtx<'_>,
    ) {
        *self.optimistic.slot(setting) = None;
        match result {
            Ok(reply) => {
                self.audio_error = None;
                if let Some(generation) = ctx
                    .audio()
                    .handle()
                    .map(crate::links::audio::Handle::generation)
                {
                    let _applied = ctx
                        .audio()
                        .model_mut()
                        .apply_reply(generation, AudioNotification::SettingsChanged(reply));
                }
            }
            Err(error) => self.audio_error = Some(error.to_string()),
        }
        if let Some(error) = self.audio_error.as_deref() {
            ctx.notify("settings-audio", "Settings", error, Severity::Error, false);
        } else {
            ctx.notify("settings-audio", "Settings", "", Severity::Info, false);
        }
    }

    fn toggle_shown(&mut self, setting: AudioSetting, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let shown = shown_audio(
            self.optimistic,
            ctx.audio().model().settings.as_ref(),
            setting,
        );
        self.write_audio(setting, !shown, ctx)
    }

    fn update_profiles(&mut self, event: profiles::Event, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let can_complete_initial_focus = matches!(
            &event,
            profiles::Event::Loaded(..) | profiles::Event::AppsLoaded(..)
        );
        let before = self.profiles.error().map(str::to_owned);
        let task = self.profiles.update(event, ctx).map(Message::Profiles);
        if self.profiles.error() != before.as_deref()
            && let Some(error) = self.profiles.error()
        {
            ctx.notify(
                "settings-profiles",
                "Settings",
                error,
                Severity::Error,
                false,
            );
        }
        if self.profiles_initial_focus_pending
            && can_complete_initial_focus
            && self.profiles.initial_focus_ready()
        {
            self.profiles_initial_focus_pending = false;
            ctx.schedule(ctx.now(), ScreenDue::SettingsProfilesInitialFocus);
        }
        task
    }

    /// Enters `section`: the loads it needs on every entry.
    fn enter(&mut self, section: Section, ctx: &mut RootCtx<'_>) -> Task<Message> {
        match section {
            Section::DeckProfiles => self.profiles.entered(ctx).map(Message::Profiles),
            Section::Devices => self.devices.entered(ctx).map(Message::Devices),
            Section::Plugins
            | Section::General
            | Section::Audio
            | Section::Bar
            | Section::Advanced
            | Section::Developer => Task::none(),
        }
    }

    /// `chooseSection`.
    fn choose_section(&mut self, section: Section, ctx: &mut RootCtx<'_>) -> Task<Message> {
        if section == Section::Developer && !ctx.prefs().developer_mode {
            return Task::none();
        }
        self.section = section;
        self.reset_open = false;
        let task = self.enter(section, ctx);
        self.profiles_initial_focus_pending = section == Section::DeckProfiles;
        task
    }

    fn open_section_menu(&mut self, anchor: Rectangle, ctx: &mut RootCtx<'_>) {
        let options = section_options(ctx.prefs().developer_mode);
        let rows = OmSelect::<Message>::menu_rows(&options);
        self.section_menu = Some((anchor, MenuState::shown(&rows, Some(self.section.key()))));
        let _opened = ctx.try_open_overlay(
            OverlayEntry::new(
                EntryId::new(SECTION_MENU_ENTRY),
                ScreenKey::Settings,
                OverlayKind::Popup,
            )
            .route("settings.section-menu")
            .owner_entry(EntryId::new(SETTINGS_ENTRY)),
        );
    }

    fn section_menu_event(&mut self, event: MenuEvent, ctx: &mut RootCtx<'_>) -> Task<Message> {
        match event {
            MenuEvent::State(state) => {
                if let Some((_, current)) = self.section_menu.as_mut() {
                    *current = state;
                }
                Task::none()
            }
            MenuEvent::Close => {
                self.section_menu = None;
                ctx.close_overlay(EntryId::new(SECTION_MENU_ENTRY));
                Task::none()
            }
            MenuEvent::Triggered { value, .. } => {
                self.section_menu = None;
                ctx.close_overlay(EntryId::new(SECTION_MENU_ENTRY));
                Section::from_key(&value)
                    .map_or_else(Task::none, |section| self.choose_section(section, ctx))
            }
        }
    }

    fn open_effect_menu(&mut self, anchor: Rectangle, ctx: &mut RootCtx<'_>) {
        if ctx.prefs().reduced_motion || !ctx.prefs().enhanced_effects {
            return;
        }
        let options = effect_options();
        let rows = OmSelect::<Message>::menu_rows(&options);
        self.effect_menu = Some((
            anchor,
            MenuState::shown(&rows, Some(ctx.prefs().enhanced_effect.as_str())),
        ));
        let _opened = ctx.try_open_overlay(
            OverlayEntry::new(
                EntryId::new(EFFECT_MENU_ENTRY),
                ScreenKey::Settings,
                OverlayKind::Popup,
            )
            .route("settings.enhanced-effect-menu")
            .owner_entry(EntryId::new(SETTINGS_ENTRY)),
        );
    }

    fn effect_menu_event(&mut self, event: MenuEvent, ctx: &mut RootCtx<'_>) -> Task<Message> {
        match event {
            MenuEvent::State(state) => {
                if let Some((_, current)) = self.effect_menu.as_mut() {
                    *current = state;
                }
            }
            MenuEvent::Close => {
                self.effect_menu = None;
                ctx.close_overlay(EntryId::new(EFFECT_MENU_ENTRY));
            }
            MenuEvent::Triggered { value, .. } => {
                self.effect_menu = None;
                ctx.close_overlay(EntryId::new(EFFECT_MENU_ENTRY));
                if let Some(effect) = effect_from_key(&value) {
                    ctx.set_preference(PresentationChange::EnhancedEffect(effect));
                }
            }
        }
        Task::none()
    }

    fn set_developer_mode(&mut self, value: bool, ctx: &mut RootCtx<'_>) {
        ctx.set_preference(PresentationChange::DeveloperMode(value));
        if !value {
            self.section = Section::Advanced;
            self.section_menu = None;
            ctx.close_overlay(EntryId::new(SECTION_MENU_ENTRY));
        }
    }
}

fn section_options(developer_mode: bool) -> Vec<SelectOption<'static>> {
    Section::visible(developer_mode)
        .iter()
        .copied()
        .map(|section| SelectOption::new(section.key(), section.label()))
        .collect()
}

fn effect_options() -> [SelectOption<'static>; 5] {
    [
        SelectOption::new("embers", "Embers"),
        SelectOption::new("aurora", "Aurora"),
        SelectOption::new("scope", "Scope"),
        SelectOption::new("tide", "Tide"),
        SelectOption::new("dots", "Dot field"),
    ]
}

fn effect_from_key(key: &str) -> Option<EnhancedEffect> {
    Some(match key {
        "embers" => EnhancedEffect::Embers,
        "aurora" => EnhancedEffect::Aurora,
        "scope" => EnhancedEffect::Scope,
        "tide" => EnhancedEffect::Tide,
        "dots" => EnhancedEffect::Dots,
        _ => return None,
    })
}

impl Screen for Settings {
    type Message = Message;

    fn due(&mut self, due: ScreenDue, ctx: &mut RootCtx<'_>) -> Task<Message> {
        self.settings_due(due, ctx)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the settings reducer routes one exhaustive message enum while specialised handlers own each operation"
    )]
    fn update(&mut self, message: Message, ctx: &mut RootCtx<'_>) -> Task<Message> {
        match message {
            Message::SelectSection(section) => return self.choose_section(section, ctx),
            Message::OpenSectionMenu(anchor) => self.open_section_menu(anchor, ctx),
            Message::SectionMenu(event) => return self.section_menu_event(event, ctx),
            Message::OpenEffectMenu(anchor) => self.open_effect_menu(anchor, ctx),
            Message::EffectMenu(event) => return self.effect_menu_event(event, ctx),
            Message::Close => self.close(ctx),
            Message::ToggleAudio(setting, value) => return self.write_audio(setting, value, ctx),
            Message::ToggleDevice(name, available) => {
                return self.write_hidden(&name, available, ctx);
            }
            Message::HiddenWriteFinished(result) => self.hidden_written(result, ctx),
            Message::AudioWriteFinished(setting, result) => {
                self.audio_written(setting, result, ctx);
            }
            Message::ToggleDeckTheme(value) => return Self::write_deck_theme(value, ctx),
            Message::ToggleConfirmControlRemoval(value) => {
                ctx.set_preference(PresentationChange::ConfirmControlRemoval(value));
            }
            Message::DeckThemeWritten(result) => {
                if let Err(error) = result {
                    ctx.notify(
                        "settings-deck-theme",
                        "Settings",
                        error.as_ref(),
                        Severity::Error,
                        false,
                    );
                }
            }
            Message::ToggleReducedMotion(value) => {
                ctx.set_preference(PresentationChange::ReducedMotion(value));
            }
            Message::ToggleDeveloperMode(value) => self.set_developer_mode(value, ctx),
            Message::ToggleEnhancedEffects(value) => {
                if !ctx.prefs().reduced_motion {
                    ctx.set_preference(PresentationChange::EnhancedEffects(value));
                }
            }
            Message::ExportDiagnostics => {
                ctx.choose_file(
                    FileDialogKind::ExportDiagnostics,
                    Some(EntryId::new(SETTINGS_ENTRY)),
                );
            }
            // The action is inert; only the box closes.
            Message::ResetOpen => self.reset_open = true,
            Message::ResetCancel | Message::ResetConfirm => self.reset_open = false,
            Message::ShowTestToast(severity) => {
                self.developer_toast_generation = self.developer_toast_generation.wrapping_add(1);
                let title = match severity {
                    Severity::Info => "Test info",
                    Severity::Warning => "Test warning",
                    Severity::Error => "Test error",
                };
                ctx.notify(
                    format!("settings-developer-{}", self.developer_toast_generation),
                    title,
                    "Raised from Settings · Developer Mode",
                    severity,
                    false,
                );
            }
            Message::Devices(event) => {
                let before = self.devices.error().map(str::to_owned);
                let task = self.devices.update(event, ctx).map(Message::Devices);
                if self.devices.error() != before.as_deref()
                    && let Some(error) = self.devices.error()
                {
                    ctx.notify(
                        "settings-devices",
                        "Settings",
                        error,
                        Severity::Error,
                        false,
                    );
                }
                return task;
            }
            Message::Diagnostics(event) => {
                return self
                    .diagnostics
                    .update(event, ctx)
                    .map(Message::Diagnostics);
            }
            Message::Profiles(event) => {
                return self.update_profiles(event, ctx);
            }
            Message::Plugins(event) => {
                let before = self.plugins.error().map(str::to_owned);
                let task = self.plugins.update(event, ctx).map(Message::Plugins);
                if self.plugins.error() != before.as_deref()
                    && let Some(error) = self.plugins.error()
                {
                    ctx.notify(
                        "settings-plugins",
                        "Settings",
                        error,
                        Severity::Error,
                        false,
                    );
                }
                return task;
            }
            Message::LegacyDevices(event) => {
                if let Some(state) = self.legacy.devices.as_mut() {
                    return state.update(event, ctx).map(Message::LegacyDevices);
                }
            }
            Message::LegacyPlugins(event) => {
                if let Some(state) = self.legacy.plugins.as_mut() {
                    return state.update(event, ctx).map(Message::LegacyPlugins);
                }
            }
        }
        Task::none()
    }

    fn view<'a>(&'a self, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
        let mut semantics = Semantics::new("XApplicationSettings", Role::Group);
        semantics.object_name = Some(ids::ROOT.to_owned());
        SemanticWidget::new(semantics, self.sheet_body(ctx)).into()
    }

    fn semantics_root(&self) -> &'static str {
        ids::ROOT
    }

    fn key(&mut self, route: KeyRoute, ctx: &mut RootCtx<'_>) -> Task<Message> {
        if let Some(task) = self.legacy_key(&route, ctx) {
            return task;
        }
        match route {
            KeyRoute::Activate { target, .. } => self.activate(&target.0, ctx),
            KeyRoute::SetValue { target, text } => self.set_value(&target.0, text, ctx),
            KeyRoute::Key { chord, focused } => {
                let top = ctx
                    .overlays()
                    .top_id()
                    .map(|entry| entry.as_str().to_owned());
                if top.as_deref() == Some(DIAGNOSTICS_ENTRY) {
                    return bare_letter(&chord)
                        .and_then(|letter| self.diagnostics.bare_key(letter, ctx))
                        .map_or_else(Task::none, |task| task.map(Message::Diagnostics));
                }
                if chord.modifiers.is_empty()
                    && let Key::Named(named @ (Named::ArrowLeft | Named::ArrowRight)) = &chord.key
                    && let Some(target) = match (top.as_deref(), named) {
                        (Some(PROFILE_DELETE_ENTRY), Named::ArrowLeft) => {
                            Some(profiles::ids::DELETE_CANCEL)
                        }
                        (Some(PROFILE_DELETE_ENTRY), Named::ArrowRight) => {
                            Some(profiles::ids::DELETE_CONFIRM)
                        }
                        (Some(PROFILE_MAPPING_REMOVE_ENTRY), Named::ArrowLeft) => {
                            Some(profiles::ids::MAPPING_REMOVE_CANCEL)
                        }
                        (Some(PROFILE_MAPPING_REMOVE_ENTRY), Named::ArrowRight) => {
                            Some(profiles::ids::MAPPING_REMOVE_CONFIRM)
                        }
                        (Some(PROFILE_DEFAULT_ENTRY), Named::ArrowLeft) => {
                            Some(profiles::ids::DEFAULT_CANCEL)
                        }
                        (Some(PROFILE_DEFAULT_ENTRY), Named::ArrowRight) => {
                            Some(profiles::ids::DEFAULT_CONFIRM)
                        }
                        (Some(PROFILE_IMPORT_ENTRY), Named::ArrowLeft) => {
                            Some(profiles::ids::IMPORT_CANCEL)
                        }
                        (Some(PROFILE_IMPORT_ENTRY), Named::ArrowRight) => {
                            Some(profiles::ids::IMPORT_CONFIRM)
                        }
                        (Some(DEVICE_IMPORT_ENTRY | DEVICE_REMOVE_ENTRY), Named::ArrowLeft) => {
                            Some(devices::ids::CONFIRM_CANCEL)
                        }
                        (Some(DEVICE_IMPORT_ENTRY), Named::ArrowRight) => {
                            Some(devices::ids::RESTORE_CONFIRM)
                        }
                        (Some(DEVICE_REMOVE_ENTRY), Named::ArrowRight) => {
                            Some(devices::ids::REMOVE_CONFIRM)
                        }
                        (Some(PLUGIN_CONFIRM_ENTRY), Named::ArrowLeft) => {
                            Some(plugins::ids::CONFIRM_CANCEL)
                        }
                        (Some(PLUGIN_CONFIRM_ENTRY), Named::ArrowRight) => {
                            Some(plugins::ids::CONFIRM)
                        }
                        _ => None,
                    }
                {
                    ctx.focus_control(FocusId(target.to_owned()));
                    return Task::none();
                }
                if top.as_deref() != Some(SETTINGS_ENTRY) {
                    return Task::none();
                }
                let Some(focused) = focused else {
                    return Task::none();
                };
                match self.section {
                    Section::DeckProfiles => self
                        .profiles
                        .key(&focused.0, &chord, ctx)
                        .map_or_else(Task::none, |task| task.map(Message::Profiles)),
                    _ => Task::none(),
                }
            }
            KeyRoute::Mnemonic { letter, scope } => {
                if let Some(task) = self.plugins.mnemonic(letter, scope.as_ref(), ctx) {
                    return task.map(Message::Plugins);
                }
                if let Some(task) = self.devices.mnemonic(letter, scope.as_ref(), ctx) {
                    return task.map(Message::Devices);
                }
                Task::none()
            }
            KeyRoute::Escape | KeyRoute::Roved { .. } => Task::none(),
        }
    }

    fn shortcut(&mut self, _action: LiveAction, _ctx: &mut RootCtx<'_>) -> Task<Message> {
        Task::none()
    }

    fn overlay<'a>(
        &'a self,
        entry: &OverlayEntry,
        ctx: &ViewCtx<'a>,
    ) -> Option<OverlayContent<'a, Message>> {
        if let Some(content) = self.legacy_overlay(entry, ctx) {
            return Some(content);
        }
        match entry.id.as_str() {
            SETTINGS_ENTRY => Some(self.sheet(ctx)),
            DIAGNOSTICS_ENTRY => Some(self.diagnostics.view(ctx).map(Message::Diagnostics)),
            PROMPT_ENTRY
            | PROFILE_DELETE_ENTRY
            | PROFILE_MAPPING_REMOVE_ENTRY
            | PROFILE_DEFAULT_ENTRY
            | PROFILE_IMPORT_ENTRY
            | profiles::DEVICE_MENU_ENTRY
            | profiles::ADD_APP_MENU_ENTRY => self
                .profiles
                .overlay(entry, ctx)
                .map(|content| content.map(Message::Profiles)),
            ADD_VIRTUAL_ENTRY | DEVICE_IMPORT_ENTRY | DEVICE_REMOVE_ENTRY | devices::MENU_ENTRY => {
                self.devices
                    .overlay(entry, ctx)
                    .map(|content| content.map(Message::Devices))
            }
            PLUGIN_CONFIRM_ENTRY => self
                .plugins
                .overlay(entry, ctx)
                .map(|content| content.map(Message::Plugins)),
            SECTION_MENU_ENTRY => self.section_menu.as_ref().map(|(anchor, state)| {
                let rows =
                    OmSelect::<Message>::menu_rows(&section_options(ctx.prefs.developer_mode));
                OverlayContent::new(
                    OmMenu::new(
                        rows,
                        state,
                        ctx.skin,
                        Rectangle::new(Point::ORIGIN, ctx.window_size),
                    )
                    .anchor(*anchor)
                    .width(OmSelect::<Message>::menu_width(*anchor))
                    .selected_value(self.section.key())
                    .object_name(SECTION_MENU_ENTRY)
                    .accessible_name("Settings section")
                    .on_event(Message::SectionMenu),
                    Placement::At(Point::ORIGIN),
                )
            }),
            EFFECT_MENU_ENTRY => self.effect_menu.as_ref().map(|(anchor, state)| {
                let rows = OmSelect::<Message>::menu_rows(&effect_options());
                OverlayContent::new(
                    OmMenu::new(
                        rows,
                        state,
                        ctx.skin,
                        Rectangle::new(Point::ORIGIN, ctx.window_size),
                    )
                    .anchor(*anchor)
                    .width(OmSelect::<Message>::menu_width(*anchor))
                    .selected_value(ctx.prefs.enhanced_effect.as_str())
                    .object_name(EFFECT_MENU_ENTRY)
                    .accessible_name("Enhanced effect")
                    .on_event(Message::EffectMenu),
                    Placement::At(Point::ORIGIN),
                )
            }),
            _ => None,
        }
    }

    fn overlay_dismissed(
        &mut self,
        entry: &EntryId,
        reason: DismissReason,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if let Some(task) = self.legacy_dismissed(entry, reason, ctx) {
            return task;
        }
        match entry.as_str() {
            SETTINGS_ENTRY => {
                self.reset_open = false;
                self.profiles_initial_focus_pending = false;
                self.plugins
                    .dismissed(entry, reason, ctx)
                    .map(Message::Plugins)
            }
            SECTION_MENU_ENTRY => {
                self.section_menu = None;
                Task::none()
            }
            EFFECT_MENU_ENTRY => {
                self.effect_menu = None;
                Task::none()
            }
            ADD_VIRTUAL_ENTRY | DEVICE_IMPORT_ENTRY | DEVICE_REMOVE_ENTRY | devices::MENU_ENTRY => {
                self.devices
                    .dismissed(entry, reason, ctx)
                    .map(Message::Devices)
            }
            PROMPT_ENTRY
            | PROFILE_DELETE_ENTRY
            | PROFILE_MAPPING_REMOVE_ENTRY
            | PROFILE_DEFAULT_ENTRY
            | PROFILE_IMPORT_ENTRY
            | profiles::DEVICE_MENU_ENTRY
            | profiles::ADD_APP_MENU_ENTRY => self
                .profiles
                .dismissed(entry, reason, ctx)
                .map(Message::Profiles),
            PLUGIN_CONFIRM_ENTRY => self
                .plugins
                .dismissed(entry, reason, ctx)
                .map(Message::Plugins),
            _ => Task::none(),
        }
    }

    /// The chooser failed ("the save request was
    /// refused"); other choosers stay silent.
    fn file_refused(&mut self, kind: FileDialogKind, ctx: &mut RootCtx<'_>) -> Task<Message> {
        if kind == FileDialogKind::PluginPackage {
            if let Some(task) = self.legacy_file(kind, None, true, ctx) {
                return task;
            }
            return self
                .plugins
                .file_chosen(None, true, ctx)
                .map(Message::Plugins);
        }
        match kind {
            FileDialogKind::ExportDiagnostics => self
                .diagnostics
                .update(
                    diagnostics::Event::Exported(Err(std::sync::Arc::from(
                        diagnostics::SAVE_REFUSED,
                    ))),
                    ctx,
                )
                .map(Message::Diagnostics),
            _ => Task::none(),
        }
    }

    fn file_chosen(
        &mut self,
        kind: FileDialogKind,
        path: Option<std::path::PathBuf>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        // clone: the result remembers its path.
        if let Some(task) = self.legacy_file(kind, path.clone(), false, ctx) {
            // clone: the Settings hosts may take the path.
            return task;
        }
        match kind {
            FileDialogKind::PluginPackage => self
                .plugins
                .file_chosen(path, false, ctx)
                .map(Message::Plugins),
            FileDialogKind::ExportDiagnostics => {
                diagnostics::State::export_path(path, ctx).map(Message::Diagnostics)
            }
            FileDialogKind::ExportDeviceSettings
            | FileDialogKind::ImportDeviceSettings
            | FileDialogKind::ScreensaverImage
            | FileDialogKind::BackUpDevice
            | FileDialogKind::RestoreDeviceBackup => self
                .devices
                .file_chosen(kind, path, ctx)
                .map(Message::Devices),
            FileDialogKind::ExportProfile | FileDialogKind::ImportProfile => self
                .profiles
                .file_chosen(kind, path, ctx)
                .map(Message::Profiles),
            FileDialogKind::ControlImage
            | FileDialogKind::PageBackgroundImage
            | FileDialogKind::IconPack
            | FileDialogKind::LocalFile
            | FileDialogKind::Folder
            | FileDialogKind::SoundFile
            | FileDialogKind::ExecutableCommand => Task::none(),
        }
    }
}

/// A plain letter key (no modifier), lower-cased.
fn bare_letter(chord: &crate::models::shortcuts::KeyChord) -> Option<char> {
    if !chord.modifiers.is_empty() {
        return None;
    }
    match &chord.key {
        Key::Character(text) => text
            .chars()
            .next()
            .map(|letter| letter.to_ascii_lowercase()),
        Key::Named(_) | Key::Unidentified => None,
    }
}

impl Settings {
    /// Return/Enter/Space or an accessibility Click on a control this
    /// screen draws (every pressable control answers).
    fn activate(&mut self, key: &str, ctx: &mut RootCtx<'_>) -> Task<Message> {
        if let Some(section) = key
            .strip_prefix(ids::NAV_PREFIX)
            .and_then(Section::from_key)
        {
            return self.choose_section(section, ctx);
        }
        if let Some(setting) = AudioSetting::from_object_name(key) {
            return self.toggle_shown(setting, ctx);
        }
        match key {
            ids::CLOSE => self.close(ctx),
            ids::COMPACT_SECTION => self.open_section_menu(Rectangle::default(), ctx),
            ids::ENHANCED_EFFECTS if !ctx.prefs().reduced_motion => {
                ctx.set_preference(PresentationChange::EnhancedEffects(
                    !ctx.prefs().enhanced_effects,
                ));
            }
            ids::CONFIRM_CONTROL_REMOVAL => ctx.set_preference(
                PresentationChange::ConfirmControlRemoval(!ctx.prefs().confirm_control_removal),
            ),
            ids::ENHANCED_EFFECT if !ctx.prefs().reduced_motion && ctx.prefs().enhanced_effects => {
                self.open_effect_menu(Rectangle::default(), ctx);
            }
            ids::REDUCE_MOTION => ctx.set_preference(PresentationChange::ReducedMotion(
                !ctx.prefs().reduced_motion,
            )),
            ids::DEVELOPER_MODE => {
                let enabled = !ctx.prefs().developer_mode;
                return self.update(Message::ToggleDeveloperMode(enabled), ctx);
            }
            ids::EXPORT_DIAGNOSTICS => return self.update(Message::ExportDiagnostics, ctx),
            ids::RESET => self.reset_open = true,
            ids::RESET_CANCEL | ids::RESET_APPLY => self.reset_open = false,
            ids::DEVELOPER_INFO => {
                return self.update(Message::ShowTestToast(Severity::Info), ctx);
            }
            ids::DEVELOPER_WARNING => {
                return self.update(Message::ShowTestToast(Severity::Warning), ctx);
            }
            ids::DEVELOPER_ERROR => {
                return self.update(Message::ShowTestToast(Severity::Error), ctx);
            }
            _ => {
                if let Some(task) = self.diagnostics.activate(key, ctx) {
                    return task.map(Message::Diagnostics);
                }
                if let Some(task) = self.devices.activate(key, ctx) {
                    return task.map(Message::Devices);
                }
                if let Some(task) = self.profiles.activate(key, ctx) {
                    return task.map(Message::Profiles);
                }
                if let Some(task) = self.plugins.activate(key, ctx) {
                    return task.map(Message::Plugins);
                }
            }
        }
        Task::none()
    }

    fn set_value(&mut self, target: &str, text: String, ctx: &mut RootCtx<'_>) -> Task<Message> {
        if devices::accepts_value(target) {
            return self
                .devices
                .set_value(target, text, ctx)
                .map_or_else(Task::none, |task| task.map(Message::Devices));
        }
        if profiles::accepts_value(target) {
            return self
                .profiles
                .set_value(target, text, ctx)
                .map_or_else(Task::none, |task| task.map(Message::Profiles));
        }
        Task::none()
    }
}

#[cfg(test)]
mod impl_tests;
