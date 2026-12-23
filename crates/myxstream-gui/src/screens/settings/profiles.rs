//! Deck Profiles settings and their dialogs.
//! `tests` holds focused tests of this module.
//! `view` holds device, profile list and profile detail views.
//! `dialogs` holds profile prompts, confirmations and their overlays.

mod dialogs;
mod view;

mod export_result;
mod stored_issues;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use iced::keyboard::{Key, key::Named};
use iced::widget::{Column, Space, column, container, row};
use iced::{Alignment, Element, Length, Point, Rectangle, Task};
use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::deck::authoring::{
    ApplicationClass, AuthoringResult, AuthoringState, ContextRuleSpec, Get as AuthoringGet,
    GetParams, Priority, ProfileState,
};
use myxstream_ipc::dto::deck::backup::{
    ImportProfile, ImportProfileParams, InspectProfile, PathParams, ProfileSummaryResult,
};
use myxstream_ipc::dto::deck::common::{AuthoringHead, DeviceId};
use myxstream_ipc::dto::deck::general::{ApplicationsResult, ListDesktopApplications};
use myxstream_ipc::dto::deck::profile::{
    Activate, ActivateParams, AddContextRule, AddRuleParams, ContextEnabledParams, Create,
    CreateParams, Delete, DeleteParams, Duplicate, DuplicateParams, PreviewDelete,
    PreviewDeleteParams, ProfileParams, ProtectedReasonKind, RemovalPreview, RemoveContextRule,
    RemoveRuleParams, Rename, RenameParams, SetContextEnabled, SetDefault,
};
use myxstream_ipc::dto::deck::values::View;
use myxstream_ipc::types::{ClientPath, Id, Name, Patch, Trimmed, UniqueVec};
use myxstream_widgets::focus::FocusId;
use myxstream_widgets::om::{
    BadgeStatus, ButtonVariant, MenuEvent, MenuRow, MenuState, OmBadge, OmButton, OmChip, OmDialog,
    OmDivider, OmMenu, OmScrim, OmScrollView, OmSelect, OmTextInput, SelectOption,
};
use myxstream_widgets::style::{ChipKind, ChipState};
use myxstream_widgets::text::{OmSectionLabel, OmText, TextRole, Wrap};

use super::{
    PROFILE_DEFAULT_ENTRY, PROFILE_DELETE_ENTRY, PROFILE_DRILL_BELOW, PROFILE_IMPORT_ENTRY,
    PROFILE_MAPPING_REMOVE_ENTRY, PROMPT_ENTRY, SETTINGS_ENTRY,
};
use crate::app::{RootCtx, ViewCtx};
use crate::links::deck::{Scope, changed_scope};
use crate::models::deck_display_name::{deck_display_name, device_selector_description};
use crate::models::overlay::{DismissReason, EntryId, OverlayEntry, OverlayKind};
use crate::models::shortcuts::KeyChord;
use crate::platform::files::FileDialogKind;
use crate::screens::{OverlayContent, Placement, ScreenDue, ScreenKey};
use crate::vm::settings::auto_switched;

/// Device select width.
const DEVICE_SELECT_WIDTH: f32 = 240.0;

/// The list pane's width in the two-pane layout.
const LIST_WIDTH: f32 = 280.0;
/// The name prompt's width.
const PROMPT_WIDTH: f32 = 420.0;
/// Delete and Make default `min(470, window − 24)`.
const CONFIRM_WIDTH: f32 = 470.0;
/// Import `min(460, window − 24)`.
const IMPORT_WIDTH: f32 = 460.0;
/// The Add app… menu's `requestedWidth`.
const ADD_APP_MENU_WIDTH: f32 = 280.0;
/// Focus moves to the default profile's row 20 ms after a delete.
const DEFAULT_FOCUS_DELAY: Duration = Duration::from_millis(20);
/// myXstream itself can never be mapped.
const SELF_APPLICATION: &str = "app.myxstream";

pub mod ids {
    pub const DEVICE: &str = "deckProfilesDeviceSelector";
    pub const AUTOSWITCH: &str = "deckProfilesAutoSwitchAction";
    pub const AUTOSWITCH_NOTE: &str = "deckProfilesAutoSwitchNote";
    pub const FILTER: &str = "deckProfilesFilter";
    pub const USER_HEADING: &str = "deckProfilesUserHeading";
    pub const BUNDLED_HEADING: &str = "deckProfilesBundledHeading";
    pub const EMPTY: &str = "deckProfilesEmpty";
    pub const ROW_PREFIX: &str = "deckProfileRow_";
    /// The **Auto** badge of a row, `+ profile id`.
    pub const AUTO_PREFIX: &str = "deckProfileAuto_";
    pub const NEW: &str = "deckProfilesAdd";
    pub const IMPORT: &str = "deckProfilesImport";
    pub const BACK: &str = "deckProfilesBack";
    pub const TITLE: &str = "deckProfilesDetailTitle";
    pub const META: &str = "deckProfilesMeta";
    pub const USE: &str = "deckProfilesUseAction";
    pub const DUPLICATE: &str = "deckProfilesDuplicate";
    pub const RENAME: &str = "deckProfilesRename";
    pub const EXPORT: &str = "deckProfilesExport";
    pub const MAKE_DEFAULT: &str = "deckProfilesMakeDefault";
    pub const APPS_HEADING: &str = "deckProfilesAppsHeading";
    pub const APPS_HELPER: &str = "deckProfilesAppsHelper";
    pub const MAPPINGS_EMPTY: &str = "deckProfilesMappingsEmpty";
    pub const MAPPING_PREFIX: &str = "deckProfilesMapping_";
    pub const MAPPING_REMOVE_PREFIX: &str = "deckProfilesMappingRemove_";
    pub const ADD_APP: &str = "deckProfilesAddApp";
    pub const DELETE_REASON: &str = "deckProfilesDeleteReason";
    pub const DELETE: &str = "deckProfilesDelete";
    pub const STATUS: &str = "deckProfilesStatus";
    pub const PROMPT_FIELD: &str = "promptField";
    pub const PROMPT_EXPLANATION: &str = "promptExplanation";
    pub const PROMPT_CANCEL: &str = "promptCancel";
    pub const PROMPT_CONFIRM: &str = "promptConfirm";
    pub const DELETE_SUMMARY: &str = "deckProfilesDeleteSummary";
    pub const DELETE_PROTECTED: &str = "deckProfilesDeleteProtected";
    pub const DELETE_CANCEL: &str = "deckProfilesDeleteCancel";
    pub const DELETE_CONFIRM: &str = "deckProfilesDeleteConfirm";
    pub const MAPPING_REMOVE_SUMMARY: &str = "deckProfilesMappingRemoveSummary";
    pub const MAPPING_REMOVE_CANCEL: &str = "deckProfilesMappingRemoveCancel";
    pub const MAPPING_REMOVE_CONFIRM: &str = "deckProfilesMappingRemoveConfirm";
    pub const DEFAULT_SUMMARY: &str = "deckProfilesMakeDefaultSummary";
    pub const DEFAULT_CANCEL: &str = "deckProfilesMakeDefaultCancel";
    pub const DEFAULT_CONFIRM: &str = "deckProfilesMakeDefaultConfirm";
    pub const IMPORT_SUMMARY: &str = "deckProfilesImportSummary";
    pub const IMPORT_CANCEL: &str = "deckProfilesImportCancel";
    pub const IMPORT_CONFIRM: &str = "deckProfilesImportConfirm";
}

pub const DEVICE_MENU_ENTRY: &str = "deckProfilesDeviceMenu";
pub const ADD_APP_MENU_ENTRY: &str = "deckProfilesAddAppMenu";

/// Whether `target` is a value control of this pane (AT `SetValue`).
pub fn accepts_value(target: &str) -> bool {
    matches!(target, ids::FILTER | ids::PROMPT_FIELD)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PromptMode {
    Add,
    Duplicate,
    Rename,
}

/// The shared name prompt's copy.
impl PromptMode {
    const fn heading(self) -> &'static str {
        match self {
            Self::Add => "Add profile",
            Self::Duplicate => "Duplicate profile",
            Self::Rename => "Rename profile",
        }
    }

    const fn action(self) -> &'static str {
        match self {
            Self::Add => "Add",
            Self::Duplicate => "Duplicate",
            Self::Rename => "Rename",
        }
    }

    const fn explanation(self) -> &'static str {
        match self {
            Self::Add => "Creates a new profile without changing the active profile.",
            Self::Duplicate => "Duplicates the published layout without activating it.",
            Self::Rename => "",
        }
    }
}

/// An open name prompt, bound to its device and (for Duplicate/Rename)
/// profile when it opened.
#[derive(Clone, Debug)]
struct Prompt {
    mode: PromptMode,
    device: DeviceId,
    profile: Option<Id>,
    text: String,
}

/// An open Make default disclosure.
#[derive(Clone, Debug)]
struct DefaultDisclosure {
    device: DeviceId,
    profile: Id,
    name: String,
    mappings: usize,
    /// The catalogue revision when the disclosure opened: Confirm sends this
    /// captured revision.
    revision: Option<myxstream_ipc::types::Revision>,
}

/// A profile import, bound to its device and inspected archive.
#[derive(Clone, Debug)]
struct PendingImport {
    device: DeviceId,
    path: ClientPath,
    summary: Option<ProfileSummaryResult>,
}

#[derive(Clone, Debug)]
struct PendingRuleRemoval {
    device: DeviceId,
    revision: myxstream_ipc::types::Revision,
    rule: Id,
    application: String,
}

/// One application the Add app… menu offers.
#[derive(Clone, Debug)]
struct AppOption {
    class: String,
    label: String,
}

#[derive(Clone, Debug)]
pub enum Event {
    /// A click gave a field iced's focus; the focus model follows
    /// (`OmTextInput::on_focus`).
    FieldFocused(&'static str),
    Loaded(Option<Scope>, Arc<Result<AuthoringState, String>>),
    AppsLoaded(Arc<Result<ApplicationsResult, String>>),
    OpenDeviceMenu(Rectangle),
    DeviceMenu(MenuEvent),
    RowPressed(Id),
    Filter(String),
    FilterAccepted,
    Back,
    ToggleAutoswitch,
    Use,
    OpenPrompt(u8),
    PromptEdited(String),
    PromptConfirm,
    PreviewDelete,
    DeletePreviewed(Arc<Result<RemovalPreview, String>>),
    DeleteConfirm,
    MakeDefault,
    DefaultConfirm,
    OpenAddApp(Rectangle),
    AddAppMenu(MenuEvent),
    RemoveRule(Id),
    RemoveRuleConfirm,
    Export,
    Import,
    ProfileInspected(Arc<Result<ProfileSummaryResult, String>>),
    ImportConfirm,
    Mutation(Arc<Result<AuthoringResult, String>>),
    ExportFinished(u64, Result<Arc<ProfileSummaryResult>, Arc<str>>),
    CloseDialog,
}

const PROMPT_ADD: u8 = 0;
const PROMPT_DUPLICATE: u8 = 1;
const PROMPT_RENAME: u8 = 2;

#[derive(Clone, Debug, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag controls a separate visible state in the profiles settings"
)]
pub struct State {
    device: Option<DeviceId>,
    selected: Option<Id>,
    /// The profile `inspect` asked for, adopted when its view arrives.
    requested: Option<Id>,
    /// The device head the held view reflects.
    head: Option<AuthoringHead>,
    filter: String,
    detail_page: bool,
    loading: bool,
    busy: bool,
    error: Option<String>,
    export: Option<Arc<ProfileSummaryResult>>,
    export_request: Option<u64>,
    export_generation: u64,
    device_menu: Option<(Rectangle, MenuState)>,
    add_app_menu: Option<(Rectangle, MenuState)>,
    prompt: Option<Prompt>,
    delete_preview: Option<RemovalPreview>,
    default_disclosure: Option<DefaultDisclosure>,
    applications: Option<ApplicationsResult>,
    import: Option<PendingImport>,
    rule_removal: Option<PendingRuleRemoval>,
    focus_default: bool,
}

impl State {
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The first Deck Profiles control once entry reconciliation has
    /// selected a prepared deck, or the creation affordance in the empty
    /// state.
    pub const fn initial_focus(&self) -> &'static str {
        if self.device.is_some() {
            ids::DEVICE
        } else {
            ids::NEW
        }
    }

    pub const fn initial_focus_ready(&self) -> bool {
        self.device.is_none() || !self.loading
    }

    /// `deckProfiles.inspect(serial, profileId)` from the Control Desk
    /// route.
    pub fn inspect(&mut self, device: Option<DeviceId>, profile: Option<Id>) {
        self.clear_export();
        if device.is_some() {
            self.device = device;
            self.head = None;
        }
        self.requested = profile;
        self.detail_page = false;
    }

    pub fn entered(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        self.reconcile_device(ctx);
        Task::batch([self.load(None, ctx), Self::load_apps(ctx)])
    }

    /// When the inspected device's authoring head moved, read
    /// what changed (`changed_scope`, as the link does for the shown deck).
    /// A reset or removal from outside while the pane is open can leave the
    /// inspected deck unprepared or gone: the selection is re-checked first
    /// and a changed device is read in full.
    pub fn deck_changed(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let before = self.device.clone(); // clone: detect whether reconciliation moved the selection.
        self.reconcile_device(ctx);
        if self.device != before {
            return self.load(None, ctx);
        }
        let Some(device) = self.device.as_ref() else {
            return Task::none();
        };
        if self.loading {
            return Task::none();
        }
        let Some(current) = ctx.deck().model().head(device).cloned() else {
            // clone: the head outlives the model borrow.
            return Task::none();
        };
        let scope = changed_scope(self.head.as_ref(), &current);
        if scope.is_none() {
            self.head = Some(current);
        }
        scope.map_or_else(Task::none, |scope| self.load(Some(scope), ctx))
    }

    /// The default row takes focus once the delete settled.
    pub fn focus_default(&mut self, ctx: &mut RootCtx<'_>) {
        if !std::mem::take(&mut self.focus_default) {
            return;
        }
        let default = self
            .device
            .as_ref()
            .and_then(|device| ctx.deck().model().authoring.get(device))
            .and_then(|view| view.collection.as_ref())
            .and_then(|collection| {
                collection
                    .parts()
                    .context
                    .parts()
                    .default_profile_id
                    // clone: the focus id names it.
                    .clone()
            });
        if let Some(default) = default {
            self.select_profile(Some(default.clone())); // clone: selection and focus both hold it.
            ctx.focus()
                .focus(FocusId(format!("{}{default}", ids::ROW_PREFIX)));
        }
    }

    /// Connected, supported devices (`deviceOptions()`), virtual
    /// decks included, set up or not: whether any is connected
    /// decides the empty state's wording.
    fn device_options(
        devices: &[myxstream_ipc::dto::deck::device::DeviceState],
    ) -> Vec<&myxstream_ipc::dto::deck::device::DeviceState> {
        devices
            .iter()
            .filter(|device| device.parts().connected && device.parts().supported)
            .collect()
    }

    /// The selector's rows: only the connected decks that are set up, since
    /// only those have profiles to manage.
    fn enabled_options(
        devices: &[myxstream_ipc::dto::deck::device::DeviceState],
    ) -> Vec<&myxstream_ipc::dto::deck::device::DeviceState> {
        Self::device_options(devices)
            .into_iter()
            .filter(|device| device.parts().prepared)
            .collect()
    }

    /// Keeps a known, set-up selection; a deck awaiting set-up (opened from
    /// the Control Desk on a waiting deck) falls back to the first enabled
    /// option, or to none.
    fn reconcile_device(&mut self, ctx: &mut RootCtx<'_>) {
        let model = ctx.deck().model();
        if self.device.as_ref().is_some_and(|device| {
            model
                .device(device)
                .is_some_and(|device| device.parts().prepared)
        }) {
            return;
        }
        self.device = Self::enabled_options(&model.devices)
            .first()
            // clone: the selection owns the device id.
            .map(|device| device.parts().device_id.clone());
        self.head = None;
        self.selected = None;
        self.detail_page = false;
    }

    /// `deck.authoring.get` for the inspected device (`scope` `None`: all).
    fn load(&mut self, scope: Option<Scope>, ctx: &mut RootCtx<'_>) -> Task<Event> {
        self.clear_export();
        // clone: the request owns the device id.
        let Some(device_id) = self.device.clone() else {
            return Task::none();
        };
        let Some(handle) = ctx.deck().handle().cloned() else {
            return Task::none();
        };
        let profile_ids = match &scope {
            Some(Scope::Profiles(ids)) => UniqueVec::new(ids.iter().cloned().collect()).ok(), // cloned: the request owns its ids.
            Some(Scope::All) | None => None,
        };
        self.loading = true;
        Task::perform(
            handle.call::<AuthoringGet>(GetParams {
                device_id,
                profile_ids,
            }),
            move |result| Event::Loaded(scope, Arc::new(result.map_err(|error| error.to_string()))),
        )
    }

    fn load_apps(ctx: &mut RootCtx<'_>) -> Task<Event> {
        let Some(handle) = ctx.deck().handle().cloned() else {
            return Task::none();
        };
        Task::perform(
            handle.call::<ListDesktopApplications>(NoParams {}),
            |result| Event::AppsLoaded(Arc::new(result.map_err(|error| error.to_string()))),
        )
    }

    fn view_of<'m>(
        &self,
        model: &'m crate::model::deck::DeckModel,
    ) -> Option<&'m crate::model::deck::AuthoringView> {
        model.authoring.get(self.device.as_ref()?)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the pane's closed event inventory stays in one dispatcher"
    )]
    pub fn update(&mut self, event: Event, ctx: &mut RootCtx<'_>) -> Task<Event> {
        match event {
            Event::FieldFocused(id) => ctx.focus().focus(FocusId(id.to_owned())),
            Event::Loaded(_scope, result) => {
                self.loading = false;
                // clone: another view may retain the shared reply.
                match Arc::try_unwrap(result).unwrap_or_else(|shared| (*shared).clone()) {
                    Ok(state) => {
                        let device = state.parts().device_id.clone(); // clone: the head lookup follows the move.
                        let _changed = ctx.deck().model_mut().apply_authoring(state);
                        self.head = ctx.deck().model().head(&device).cloned(); // cloned: the pane keeps the head it reflects.
                        self.adopt_selection(ctx);
                        self.error = None;
                    }
                    Err(error) => self.error = Some(error),
                }
            }
            Event::AppsLoaded(result) => self.apps_loaded(result),
            Event::OpenDeviceMenu(anchor) => self.open_device_menu(anchor, ctx),
            Event::DeviceMenu(event) => return self.device_menu_event(event, ctx),
            Event::RowPressed(id) => {
                // A click selects; Return on a focused row uses it. The ring
                // policy tells a keyboard press from a click.
                let focus = FocusId(format!("{}{id}", ids::ROW_PREFIX));
                let keyboard = ctx.focus().shows_ring(&focus);
                self.select_profile(Some(id));
                if keyboard {
                    return self.use_selected(ctx);
                }
                self.detail_page = true;
                ctx.focus().focus(focus);
            }
            Event::Filter(value) => self.filter = value,
            // Return in the filter reaches the pane's `Keys`.
            Event::FilterAccepted | Event::Use => return self.use_selected(ctx),
            Event::Back => self.detail_page = false,
            Event::ToggleAutoswitch => return self.toggle_autoswitch(ctx),
            Event::OpenPrompt(mode) => self.open_prompt(mode, ctx),
            Event::PromptEdited(text) => {
                if let Some(prompt) = self.prompt.as_mut() {
                    prompt.text = text;
                }
            }
            Event::PromptConfirm => return self.confirm_prompt(ctx),
            Event::PreviewDelete => return self.preview_delete(ctx),
            Event::DeletePreviewed(result) => {
                self.busy = false;
                // clone: another view may retain the shared reply.
                match Arc::try_unwrap(result).unwrap_or_else(|shared| (*shared).clone()) {
                    Ok(preview) => {
                        self.delete_preview = Some(preview);
                        Self::open_dialog(
                            PROFILE_DELETE_ENTRY,
                            "settings.deck-profiles.delete",
                            ids::DELETE_CANCEL,
                            ctx,
                        );
                    }
                    Err(error) => self.error = Some(error),
                }
            }
            Event::DeleteConfirm => return self.confirm_delete(ctx),
            Event::MakeDefault => return self.make_default(ctx),
            Event::DefaultConfirm => return self.confirm_default(ctx),
            Event::OpenAddApp(anchor) => self.open_add_app(anchor, ctx),
            Event::AddAppMenu(event) => return self.add_app_menu_event(event, ctx),
            Event::RemoveRule(id) => return self.remove_rule(id, ctx),
            Event::RemoveRuleConfirm => return self.confirm_remove_rule(ctx),
            Event::Export => {
                if !self.busy
                    && self
                        .selected_profile(ctx)
                        .is_some_and(|profile| !read_only(&profile))
                {
                    ctx.choose_file(
                        FileDialogKind::ExportProfile,
                        Some(EntryId::new(SETTINGS_ENTRY)),
                    );
                }
            }
            Event::Import => {
                if !self.busy && self.device.is_some() {
                    self.clear_export();
                    ctx.choose_file(
                        FileDialogKind::ImportProfile,
                        Some(EntryId::new(SETTINGS_ENTRY)),
                    );
                }
            }
            Event::ProfileInspected(result) => {
                self.busy = false;
                // clone: another view may retain the shared reply.
                match Arc::try_unwrap(result).unwrap_or_else(|shared| (*shared).clone()) {
                    // `onImportPreviewChanged`.
                    Ok(summary) => {
                        if let Some(import) = self.import.as_mut() {
                            import.summary = Some(summary);
                            Self::open_dialog(
                                PROFILE_IMPORT_ENTRY,
                                "settings.deck-profiles.import-confirm",
                                ids::IMPORT_CANCEL,
                                ctx,
                            );
                        }
                    }
                    Err(error) => {
                        self.import = None;
                        self.error = Some(error);
                    }
                }
            }
            Event::ImportConfirm => return self.confirm_import(ctx),
            Event::Mutation(result) => {
                self.clear_export();
                self.busy = false;
                // clone: another view may retain the shared reply.
                match Arc::try_unwrap(result).unwrap_or_else(|shared| (*shared).clone()) {
                    Ok(result) => {
                        let created = result.created.profile_id.clone(); // clone: the selection and the model both hold it.
                        let device = result.head.device_id.clone(); // clone: the head lookup follows the move.
                        let generation = ctx
                            .deck()
                            .handle()
                            .map_or_else(Default::default, crate::links::deck::Handle::generation);
                        let _changed = ctx
                            .deck()
                            .model_mut()
                            .apply_authoring_result(generation, result);
                        if self.device.as_ref() == Some(&device) {
                            self.head = ctx.deck().model().head(&device).cloned(); // cloned: the pane keeps the head it reflects.
                        }
                        if created.is_some() {
                            self.select_profile(created);
                        }
                        self.adopt_selection(ctx);
                        self.error = None;
                        if self.focus_default {
                            let now = ctx.now();
                            ctx.schedule(
                                now + DEFAULT_FOCUS_DELAY,
                                ScreenDue::SettingsProfileDefaultFocus,
                            );
                        }
                    }
                    Err(error) => {
                        self.focus_default = false;
                        self.error = Some(error);
                    }
                }
            }
            Event::ExportFinished(generation, result) => self.finish_export(generation, result),
            Event::CloseDialog => self.close_dialogs(ctx),
        }
        Task::none()
    }

    /// Keep the
    /// selection while the profile exists, else the requested profile, else
    /// the first in order.
    fn adopt_selection(&mut self, ctx: &mut RootCtx<'_>) {
        let Some(view) = self.view_of(ctx.deck().model()) else {
            return;
        };
        let exists = |id: &Id| view.profile(id).is_some();
        if let Some(requested) = self.requested.take()
            && exists(&requested)
        {
            self.select_profile(Some(requested));
            return;
        }
        if self.selected.as_ref().is_some_and(exists) {
            return;
        }
        let first = view.profiles.first();
        // clone: the selection owns the id.
        self.select_profile(first.map(|profile| profile.parts().id.clone()));
    }

    fn selected_profile(&self, ctx: &mut RootCtx<'_>) -> Option<ProfileState> {
        let view = self.view_of(ctx.deck().model())?;
        view.profile(self.selected.as_ref()?).cloned() // cloned: the caller reads it after reborrowing.
    }

    fn open_device_menu(&mut self, anchor: Rectangle, ctx: &mut RootCtx<'_>) {
        let rows = device_rows(&ctx.deck().model().devices);
        if rows.is_empty() || self.loading {
            return;
        }
        let selected = self.device.as_ref().map(ToString::to_string);
        self.device_menu = Some((anchor, MenuState::shown(&rows, selected.as_deref())));
        let _opened = ctx.try_open_overlay(
            OverlayEntry::new(
                EntryId::new(DEVICE_MENU_ENTRY),
                ScreenKey::Settings,
                OverlayKind::Popup,
            )
            .route("settings.deck-profiles.device")
            .owner_entry(EntryId::new(SETTINGS_ENTRY)),
        );
    }

    /// `deviceSelect.onChosen`: leave drill-detail and inspect
    /// the chosen device.
    fn device_menu_event(&mut self, event: MenuEvent, ctx: &mut RootCtx<'_>) -> Task<Event> {
        match event {
            MenuEvent::State(state) => {
                if let Some((_, current)) = self.device_menu.as_mut() {
                    *current = state;
                }
                Task::none()
            }
            MenuEvent::Close => {
                self.device_menu = None;
                ctx.close_overlay(EntryId::new(DEVICE_MENU_ENTRY));
                Task::none()
            }
            MenuEvent::Triggered { value, .. } => {
                self.device_menu = None;
                ctx.close_overlay(EntryId::new(DEVICE_MENU_ENTRY));
                let chosen = Self::enabled_options(&ctx.deck().model().devices)
                    .into_iter()
                    .find(|device| device.parts().device_id.to_string() == value)
                    .map(|device| device.parts().device_id.clone()); // clone: the selection owns the id.
                let Some(chosen) = chosen else {
                    return Task::none();
                };
                self.detail_page = false;
                self.device = Some(chosen);
                self.head = None;
                self.selected = None;
                self.load(None, ctx)
            }
        }
    }

    /// The profiles in order, user then bundled, filtered by name
    /// (`filteredProfiles`).
    fn rows<'v>(
        &self,
        view: &'v crate::model::deck::AuthoringView,
    ) -> (Vec<&'v ProfileState>, Vec<&'v ProfileState>) {
        let needle = self.filter.trim().to_lowercase();
        let matching = view.profiles.iter().filter(|profile| {
            needle.is_empty()
                || profile
                    .parts()
                    .name
                    .as_str()
                    .to_lowercase()
                    .contains(&needle)
        });
        matching.partition(|profile| !read_only(profile))
    }

    /// `moveSelection`: user rows, then bundled, clamped.
    fn move_selection(&mut self, delta: i32, ctx: &mut RootCtx<'_>) {
        let Some(view) = self.view_of(ctx.deck().model()) else {
            return;
        };
        let (user, bundled) = self.rows(view);
        let order: Vec<Id> = user
            .into_iter()
            .chain(bundled)
            .map(|profile| profile.parts().id.clone()) // clone: the navigation owns its id list.
            .collect();
        if order.is_empty() {
            return;
        }
        let at = self
            .selected
            .as_ref()
            .and_then(|selected| order.iter().position(|id| id == selected))
            .unwrap_or(0);
        let next = if delta < 0 {
            at.saturating_sub(1)
        } else {
            at.saturating_add(1).min(order.len() - 1)
        };
        if let Some(id) = order.get(next) {
            ctx.focus()
                .focus(FocusId(format!("{}{id}", ids::ROW_PREFIX)));
            self.select_profile(Some(id.clone())); // clone: the selection owns the id.
        }
    }

    /// **Use**: `deck.profile.activate`.
    fn use_selected(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        if self.busy {
            return Task::none();
        }
        let (Some(device_id), Some(profile_id), Some(handle)) = (
            self.device.clone(),   // clone: the request owns the device id.
            self.selected.clone(), // clone: the request owns the profile id.
            ctx.deck().handle().cloned(),
        ) else {
            return Task::none();
        };
        self.begin_mutation();
        mutation(handle.call::<Activate>(ActivateParams {
            device_id,
            profile_id,
            page_id: None,
            expected_revision: None,
        }))
    }

    /// `toggleAutoSwitch`.
    fn toggle_autoswitch(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        if self.busy {
            return Task::none();
        }
        let enabled = self
            .view_of(ctx.deck().model())
            .and_then(|view| view.collection.as_ref())
            .is_some_and(|collection| collection.parts().context.parts().enabled);
        let (Some(device_id), Some(revision), Some(handle)) = (
            self.device.clone(), // clone: the request owns the device id.
            ctx.deck().model().catalog_revision,
            ctx.deck().handle().cloned(),
        ) else {
            return Task::none();
        };
        self.begin_mutation();
        mutation(handle.call::<SetContextEnabled>(ContextEnabledParams {
            device_id,
            expected_revision: revision,
            enabled: !enabled,
        }))
    }

    /// `appOptions()`: desktop entries by window class (falling
    /// back to the executable and the desktop id), myXstream excluded,
    /// classes unique ignoring case.
    fn app_options(&self) -> Vec<AppOption> {
        let mut seen = BTreeSet::new();
        let mut rows = Vec::new();
        let Some(applications) = &self.applications else {
            return rows;
        };
        for app in applications.applications.as_slice() {
            let desktop = app.id.as_str();
            let class = [
                app.wm_class.as_str(),
                app.executable.as_str(),
                desktop.trim_end_matches(".desktop"),
            ]
            .into_iter()
            .find(|candidate| !candidate.is_empty())
            .unwrap_or_default();
            if class.is_empty()
                || class.trim().eq_ignore_ascii_case(SELF_APPLICATION)
                || !seen.insert(class.to_lowercase())
            {
                continue;
            }
            let label = [app.name.as_str(), desktop, class]
                .into_iter()
                .find(|candidate| !candidate.is_empty())
                .unwrap_or_default();
            rows.push(AppOption {
                class: class.to_owned(),
                label: label.to_owned(),
            });
        }
        rows
    }

    fn apps_loaded(&mut self, result: Arc<Result<ApplicationsResult, String>>) {
        // clone: another view may retain the shared reply.
        match Arc::try_unwrap(result).unwrap_or_else(|shared| (*shared).clone()) {
            Ok(apps) => self.applications = Some(apps),
            Err(error) => {
                self.applications = None;
                self.error = Some(error);
            }
        }
    }

    fn open_add_app(&mut self, anchor: Rectangle, ctx: &mut RootCtx<'_>) {
        if self.busy {
            return;
        }
        let options = self.app_options();
        let collection = self
            .view_of(ctx.deck().model())
            .and_then(|view| view.collection.clone()); // clone: read after reborrowing.
        let allowed = self.selected_profile(ctx).is_some_and(|profile| {
            !read_only(&profile) && !is_default(&profile, collection.as_ref())
        });
        if !allowed || options.is_empty() {
            return;
        }
        let rows: Vec<MenuRow<'static>> = options
            .iter()
            .map(|option| MenuRow::new(option.label.clone(), option.class.clone())) // clone: the menu owns its rows.
            .collect();
        self.add_app_menu = Some((anchor, MenuState::shown(&rows, None)));
        let _opened = ctx.try_open_overlay(
            OverlayEntry::new(
                EntryId::new(ADD_APP_MENU_ENTRY),
                ScreenKey::Settings,
                OverlayKind::Popup,
            )
            .route("settings.deck-profiles.add-app")
            .owner_entry(EntryId::new(SETTINGS_ENTRY)),
        );
    }

    fn add_app_menu_event(&mut self, event: MenuEvent, ctx: &mut RootCtx<'_>) -> Task<Event> {
        match event {
            MenuEvent::State(state) => {
                if let Some((_, current)) = self.add_app_menu.as_mut() {
                    *current = state;
                }
                Task::none()
            }
            MenuEvent::Close => {
                self.add_app_menu = None;
                ctx.close_overlay(EntryId::new(ADD_APP_MENU_ENTRY));
                Task::none()
            }
            MenuEvent::Triggered { value, .. } => {
                self.add_app_menu = None;
                ctx.close_overlay(EntryId::new(ADD_APP_MENU_ENTRY));
                self.add_mapping(&value, ctx)
            }
        }
    }

    /// `mapping-add`: `{name, enabled: true, priority:
    /// 100, applicationClass, workspace: null, profileId}`.
    fn add_mapping(&mut self, class: &str, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let Some(option) = self
            .app_options()
            .into_iter()
            .find(|option| option.class == class)
        else {
            return Task::none();
        };
        let (Some(device_id), Some(profile_id), Some(revision), Some(handle)) = (
            self.device.clone(),   // clone: the request owns the device id.
            self.selected.clone(), // clone: the request owns the profile id.
            ctx.deck().model().catalog_revision,
            ctx.deck().handle().cloned(),
        ) else {
            return Task::none();
        };
        let (Ok(name), Ok(application_class)) =
            (Name::new(option.label), ApplicationClass::new(option.class))
        else {
            return Task::none();
        };
        self.begin_mutation();
        mutation(handle.call::<AddContextRule>(AddRuleParams {
            device_id,
            expected_revision: revision,
            rule: ContextRuleSpec {
                name: Trimmed(name),
                application_class: Trimmed(application_class),
                profile_id,
                enabled: Some(true),
                priority: Priority::new(100),
                workspace: Patch::Clear,
            },
        }))
    }

    /// An app mapping removal first captures the
    /// exact rule and opens a safe-default confirmation.
    fn remove_rule(&mut self, rule_id: Id, ctx: &mut RootCtx<'_>) -> Task<Event> {
        if self.busy
            || self
                .selected_profile(ctx)
                .is_none_or(|profile| read_only(&profile))
        {
            return Task::none();
        }
        let (Some(device), Some(revision)) = (
            self.device.clone(), // clone: the request owns the device id.
            ctx.deck().model().catalog_revision,
        ) else {
            return Task::none();
        };
        let application = self
            .selected_profile(ctx)
            .and_then(|profile| {
                let collection = self.view_of(ctx.deck().model())?.collection.as_ref()?;
                mappings_of(Some(collection), &profile.parts().id)
                    .into_iter()
                    .find(|rule| rule.id == rule_id)
                    .map(|rule| self.app_name(rule))
            })
            .unwrap_or_else(|| "this application".to_owned());
        self.rule_removal = Some(PendingRuleRemoval {
            device,
            revision,
            rule: rule_id,
            application,
        });
        Self::open_dialog(
            PROFILE_MAPPING_REMOVE_ENTRY,
            "settings.deck-profiles.mapping-remove",
            ids::MAPPING_REMOVE_CANCEL,
            ctx,
        );
        Task::none()
    }

    fn confirm_remove_rule(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let (Some(removal), Some(handle)) =
            (self.rule_removal.take(), ctx.deck().handle().cloned())
        else {
            return Task::none();
        };
        self.begin_mutation();
        ctx.close_overlay_quietly(EntryId::new(PROFILE_MAPPING_REMOVE_ENTRY));
        ctx.focus_control(FocusId(ids::ADD_APP.to_owned()));
        mutation(handle.call::<RemoveContextRule>(RemoveRuleParams {
            device_id: removal.device,
            expected_revision: removal.revision,
            rule_id: removal.rule,
        }))
    }

    pub fn file_chosen(
        &mut self,
        kind: FileDialogKind,
        path: Option<PathBuf>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Event> {
        let Some(path) = path else {
            if kind == FileDialogKind::ImportProfile {
                self.import = None;
            }
            return Task::none();
        };
        let Some(path) = path
            .to_str()
            .and_then(|text| ClientPath::new(text.to_owned()).ok())
        else {
            return Task::none();
        };
        // clone: the request owns its id.
        let (Some(device_id), Some(handle)) = (self.device.clone(), ctx.deck().handle().cloned())
        else {
            return Task::none();
        };
        match kind {
            FileDialogKind::ExportProfile => self.export_profile(device_id, &handle, path),
            FileDialogKind::ImportProfile => {
                self.clear_export();
                self.import = Some(PendingImport {
                    device: device_id,
                    path: path.clone(), // clone: the import reuses the inspected path.
                    summary: None,
                });
                self.busy = true;
                Task::perform(
                    handle.call_long::<InspectProfile>(PathParams { path }),
                    |result| {
                        Event::ProfileInspected(Arc::new(result.map_err(|error| error.to_string())))
                    },
                )
            }
            _ => Task::none(),
        }
    }

    /// Return/Enter/Space or an AT Click on a control of this pane.
    pub fn activate(&mut self, id: &str, ctx: &mut RootCtx<'_>) -> Option<Task<Event>> {
        if let Some(profile) = id
            .strip_prefix(ids::ROW_PREFIX)
            .and_then(|id| Id::new(id.to_owned()).ok())
        {
            // Return on a row uses that profile.
            self.select_profile(Some(profile));
            return Some(self.use_selected(ctx));
        }
        if let Some(rule) = id
            .strip_prefix(ids::MAPPING_REMOVE_PREFIX)
            .and_then(|id| Id::new(id.to_owned()).ok())
        {
            return Some(self.update(Event::RemoveRule(rule), ctx));
        }
        let event = match id {
            ids::DEVICE => Event::OpenDeviceMenu(Rectangle::default()),
            ids::AUTOSWITCH => Event::ToggleAutoswitch,
            ids::BACK => Event::Back,
            ids::NEW => Event::OpenPrompt(PROMPT_ADD),
            ids::DUPLICATE => Event::OpenPrompt(PROMPT_DUPLICATE),
            ids::RENAME => Event::OpenPrompt(PROMPT_RENAME),
            ids::USE => Event::Use,
            ids::MAKE_DEFAULT => Event::MakeDefault,
            ids::ADD_APP => Event::OpenAddApp(Rectangle::default()),
            ids::EXPORT => Event::Export,
            ids::IMPORT => Event::Import,
            ids::DELETE => Event::PreviewDelete,
            ids::PROMPT_FIELD | ids::PROMPT_CONFIRM => Event::PromptConfirm,
            ids::PROMPT_CANCEL
            | ids::DELETE_CANCEL
            | ids::MAPPING_REMOVE_CANCEL
            | ids::DEFAULT_CANCEL
            | ids::IMPORT_CANCEL => Event::CloseDialog,
            ids::DELETE_CONFIRM => Event::DeleteConfirm,
            ids::MAPPING_REMOVE_CONFIRM => Event::RemoveRuleConfirm,
            ids::DEFAULT_CONFIRM => Event::DefaultConfirm,
            ids::IMPORT_CONFIRM => Event::ImportConfirm,
            _ => return None,
        };
        Some(self.update(event, ctx))
    }

    pub fn set_value(
        &mut self,
        id: &str,
        text: String,
        ctx: &mut RootCtx<'_>,
    ) -> Option<Task<Event>> {
        match id {
            ids::FILTER => Some(self.update(Event::Filter(text), ctx)),
            ids::PROMPT_FIELD => Some(self.update(Event::PromptEdited(text), ctx)),
            _ => None,
        }
    }

    /// The pane's keys: `/` focuses the filter, Up/Down
    /// move the selection, Delete deletes the selected profile (guarded).
    pub fn key(
        &mut self,
        focused: &str,
        chord: &KeyChord,
        ctx: &mut RootCtx<'_>,
    ) -> Option<Task<Event>> {
        let in_pane = focused == ids::FILTER || focused.starts_with(ids::ROW_PREFIX);
        if !chord.modifiers.is_empty() || !in_pane {
            return None;
        }
        match &chord.key {
            Key::Named(Named::ArrowUp) => {
                self.move_selection(-1, ctx);
                Some(Task::none())
            }
            Key::Named(Named::ArrowDown) => {
                self.move_selection(1, ctx);
                Some(Task::none())
            }
            Key::Named(Named::Delete) => Some(self.update(Event::PreviewDelete, ctx)),
            Key::Character(text) if text.as_str() == "/" => {
                ctx.focus_text_input(FocusId(ids::FILTER.to_owned()));
                Some(Task::none())
            }
            _ => None,
        }
    }

    pub fn dismissed(
        &mut self,
        entry: &EntryId,
        _reason: DismissReason,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Event> {
        match entry.as_str() {
            DEVICE_MENU_ENTRY => self.device_menu = None,
            ADD_APP_MENU_ENTRY => self.add_app_menu = None,
            _ => self.close_dialogs(ctx),
        }
        Task::none()
    }

    /// `appName(rule)`.
    fn app_name(&self, rule: &myxstream_ipc::dto::deck::authoring::ContextRule) -> String {
        let class = rule.application_class.as_str();
        self.app_options()
            .into_iter()
            .find(|option| option.class == class)
            .map_or_else(
                || {
                    if rule.name.as_str().is_empty() {
                        class.to_owned()
                    } else {
                        rule.name.to_string()
                    }
                },
                |option| option.label,
            )
    }
}

/// The device selector's menu rows: the connected decks that are set up.
fn device_rows(devices: &[myxstream_ipc::dto::deck::device::DeviceState]) -> Vec<MenuRow<'static>> {
    State::enabled_options(devices)
        .into_iter()
        .map(|device| {
            MenuRow::new(
                deck_display_name(device),
                device.parts().device_id.to_string(),
            )
            .description(device_selector_description(device, devices, false))
        })
        .collect()
}

/// `count` and `noun`, plural unless the count is exactly one.
fn counted(count: u64, noun: &str) -> String {
    if count == 1 {
        format!("{count} {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

fn read_only(profile: &ProfileState) -> bool {
    profile
        .parts()
        .bundle_source
        .as_ref()
        .is_some_and(|source| source.readonly)
}

fn is_default(
    profile: &ProfileState,
    collection: Option<&myxstream_ipc::dto::deck::authoring::CollectionHeader>,
) -> bool {
    collection.and_then(|collection| {
        collection
            .parts()
            .context
            .parts()
            .default_profile_id
            .as_ref()
    }) == Some(&profile.parts().id)
}

fn mappings_of<'c>(
    collection: Option<&'c myxstream_ipc::dto::deck::authoring::CollectionHeader>,
    profile: &Id,
) -> Vec<&'c myxstream_ipc::dto::deck::authoring::ContextRule> {
    collection.map_or_else(Vec::new, |collection| {
        collection
            .parts()
            .context
            .parts()
            .rules
            .as_slice()
            .iter()
            .filter(|rule| &rule.profile_id == profile)
            .collect()
    })
}

/// `deleteReason()` over the row reason; `None` when deletable.
fn delete_reason(
    profile: &ProfileState,
    collection: Option<&myxstream_ipc::dto::deck::authoring::CollectionHeader>,
    count: usize,
) -> Option<&'static str> {
    if profile.parts().invalid.is_some() {
        None
    } else if read_only(profile) {
        Some("Bundled profiles can't be deleted.")
    } else if is_default(profile, collection) {
        Some("Make another profile default to delete this one.")
    } else if count <= 1 {
        Some("Keep at least one profile for this device.")
    } else {
        None
    }
}

/// The daemon's protected reasons.
const fn protected_reason(kind: ProtectedReasonKind) -> &'static str {
    match kind {
        ProtectedReasonKind::LastProfile => "Keep at least one profile for this device.",
        ProtectedReasonKind::DefaultProfile => {
            "Default profile cannot be deleted. Choose another default in Deck Profiles first."
        }
        ProtectedReasonKind::ReadOnly => "Read-only bundled profile cannot be deleted.",
        ProtectedReasonKind::ReadOnlyReference => {
            "A read-only profile reference cannot be redirected."
        }
    }
}

/// `decoratedName`: the n-th profile of a repeated name reads
/// "<name> · n".
fn decorated_name(all: &[ProfileState], profile: &ProfileState) -> String {
    let name = profile.parts().name.as_str();
    let mut occurrence = 0;
    for row in all {
        if row.parts().name.as_str() != name {
            continue;
        }
        occurrence += 1;
        if row.parts().id == profile.parts().id {
            break;
        }
    }
    if occurrence > 1 {
        format!("{name} · {occurrence}")
    } else {
        name.to_owned()
    }
}

/// `profileMeta()`: "Live · Default · N pages · N keys · N
/// dials" (dials only on a deck with dials).
fn profile_meta(profile: &ProfileState, live: bool, default: bool, has_dials: bool) -> String {
    let pages = profile.parts().layout.parts().pages.as_slice();
    let keys: usize = pages
        .iter()
        .map(|page| {
            page.keys
                .as_slice()
                .iter()
                .filter(|slot| slot.is_some())
                .count()
        })
        .sum();
    let dials: usize = pages
        .iter()
        .map(|page| {
            page.dials
                .as_slice()
                .iter()
                .filter(|slot| slot.is_some())
                .count()
        })
        .sum();
    let plural = |count: usize, one: &str, many: &str| {
        format!("{count} {}", if count == 1 { one } else { many })
    };
    let mut parts = Vec::new();
    if live {
        parts.push("Live".to_owned());
    }
    if default {
        parts.push("Default".to_owned());
    }
    parts.push(plural(pages.len(), "page", "pages"));
    parts.push(plural(keys, "key", "keys"));
    if has_dials {
        parts.push(plural(dials, "dial", "dials"));
    }
    parts.join(" · ")
}

fn mutation<F>(future: F) -> Task<Event>
where
    F: std::future::Future<Output = Result<AuthoringResult, myxstream_ipc::client::ClientError>>
        + Send
        + 'static,
{
    Task::perform(future, |result| {
        Event::Mutation(Arc::new(result.map_err(|error| error.to_string())))
    })
}

fn action<'a>(
    ctx: &ViewCtx<'a>,
    label: &'static str,
    id: &'static str,
    variant: ButtonVariant,
    enabled: bool,
    event: Event,
) -> OmButton<'a, Event> {
    action_owned(ctx, label, id.to_owned(), variant, enabled, event)
}

fn action_owned<'a>(
    ctx: &ViewCtx<'a>,
    label: &'static str,
    id: String,
    variant: ButtonVariant,
    enabled: bool,
    event: Event,
) -> OmButton<'a, Event> {
    let focus = FocusId(id.clone()); // clone: object and focus ids share the stable key.
    OmButton::new(label, ctx.skin)
        .compact(true)
        .variant(variant)
        .enabled_action(enabled)
        .object_name(id)
        .focus(focus.clone(), ctx.focus.is_focused(&focus)) // clone: the widget owns its focus id.
        .ring_visible(ctx.focus.shows_ring(&focus))
        .on_press(event)
}

#[cfg(test)]
mod tests;
