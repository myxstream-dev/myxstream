//! Menus, prompts, pickers and confirmation transitions.

use iced::{Rectangle, Size, Task};
use myxstream_core::skin::IconSet;
use myxstream_core::values::AudioId;
use myxstream_ipc::dto::audio::values::{ProfileName, SendPoint};
use myxstream_ipc::types::Name;
use myxstream_widgets::audio::{IconPickerState, PickerOutcome};
use myxstream_widgets::focus::FocusId;
use myxstream_widgets::om::{MenuEvent, MenuState, OmSelect};

use super::profiles::ProfileLoad;
use super::{
    AudioDesk, DELETE_PROFILE_CANCEL_FOCUS, DESK_FOCUS, DESTRUCTIVE_CANCEL_FOCUS,
    DIALOG_CLOSE_FOCUS, ICON_SEARCH_FOCUS, IconTarget, LOAD_PROFILE_SAVE_FOCUS, MenuKind, Message,
    OutputEffect, PROMPT_FIELD_FOCUS, ProfileBusy, PromptIntent, SOURCE_CANCEL_FOCUS, Selection,
    find_focus, focus, input_icon, lookup, output_icon, rpc, view,
};
use crate::app::{CollectSemantics, RootCtx};
use crate::models::overlay::{EntryId, OverlayEntry, OverlayKind};
use crate::screens::ScreenKey;
use crate::vm::audio;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Dialog {
    Prompt {
        intent: PromptIntent,
        text: String,
    },
    /// `provisional` is the pending application input: the
    /// input offered in every select for as long as the sheet is open.
    Applications {
        provisional: Option<String>,
    },
    ProfileDelete {
        id: AudioId,
        name: String,
    },
    ProfileLoad(Box<ProfileLoad>),
    Destructive(DestructiveAction),
    SourceSwitch {
        channel: String,
        channel_name: String,
        source: String,
        apps: Vec<String>,
    },
    Icon {
        target: IconTarget,
        picker: IconPickerState,
    },
}

/// A non-undoable Audio Desk removal captured when its confirmation opens.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum DestructiveAction {
    Unroute {
        input: String,
        input_name: String,
        output: String,
        output_name: String,
    },
    DeleteInput {
        id: String,
        name: String,
    },
    DeleteOutput {
        id: String,
        name: String,
    },
    UnbindDucking {
        input: String,
        input_name: String,
        output: String,
        output_name: String,
    },
    UnpinApplication {
        app: String,
        input_name: String,
    },
    RemoveLimiter {
        output: String,
        output_name: String,
    },
    RemoveLoudness {
        output: String,
        output_name: String,
    },
}

impl DestructiveAction {
    pub(super) const fn object_name(&self) -> &'static str {
        match self {
            Self::Unroute { .. } => "audioUnrouteDialog",
            Self::DeleteInput { .. } => "audioInputDeleteDialog",
            Self::DeleteOutput { .. } => "audioOutputDeleteDialog",
            Self::UnbindDucking { .. } => "audioDuckingUnbindDialog",
            Self::UnpinApplication { .. } => "audioInputUnpinDialog",
            Self::RemoveLimiter { .. } => "audioLimiterRemoveDialog",
            Self::RemoveLoudness { .. } => "audioLoudnessRemoveDialog",
        }
    }
}

#[derive(Debug)]
pub(super) struct OpenDialog {
    pub(super) entry: EntryId,
    pub(super) dialog: Dialog,
}

#[derive(Debug)]
pub(super) struct OpenMenu {
    pub(super) entry: EntryId,
    pub(super) kind: MenuKind,
    pub(super) anchor: Rectangle,
    pub(super) state: MenuState,
}

impl AudioDesk {
    /// Opens the destructive source warning: the inspector's Source select
    /// calls this when a device is chosen for an input that still has pinned
    /// applications.
    pub fn request_source_switch(
        &mut self,
        channel: String,
        source: String,
        apps: Vec<String>,
        ctx: &mut RootCtx<'_>,
    ) {
        let channel_name = lookup::input_name(ctx.audio().model(), &channel).to_owned();
        self.open_dialog(
            Dialog::SourceSwitch {
                channel,
                channel_name,
                source,
                apps,
            },
            ctx,
        );
    }

    // ---- overlays -----------------------------------------------------

    fn next_entry(&mut self, prefix: &str) -> EntryId {
        self.serial = self.serial.wrapping_add(1);
        EntryId::new(format!("{prefix}{}", self.serial))
    }

    pub(super) fn open_dialog(&mut self, dialog: Dialog, ctx: &mut RootCtx<'_>) {
        self.close_menu_quietly(ctx);
        if let Some(open) = self.dialog.take() {
            ctx.close_overlay_quietly(open.entry);
        }
        let id = self.next_entry("audioDialog");
        let (root, initial, outside) = match &dialog {
            Dialog::Prompt { .. } => ("audioNamePrompt", PROMPT_FIELD_FOCUS, true),
            Dialog::Applications { .. } => ("audioApplicationsDialog", DIALOG_CLOSE_FOCUS, true),
            Dialog::ProfileDelete { .. } => (
                "audioProfileDeleteDialog",
                DELETE_PROFILE_CANCEL_FOCUS,
                true,
            ),
            Dialog::ProfileLoad(_) => ("audioProfileLoadDialog", LOAD_PROFILE_SAVE_FOCUS, true),
            Dialog::Destructive(action) => (action.object_name(), DESTRUCTIVE_CANCEL_FOCUS, true),
            // The source-switch warning focuses its Cancel button.
            Dialog::SourceSwitch { .. } => ("audioSourceSwitchDialog", SOURCE_CANCEL_FOCUS, true),
            // The icon picker does not dismiss on an outside click.
            Dialog::Icon { .. } => ("audioIconPicker", ICON_SEARCH_FOCUS, false),
        };
        let mut entry = OverlayEntry::new(id, ScreenKey::Audio, OverlayKind::Dialog)
            .route(root)
            .semantics_root(root)
            .initial_focus(focus(initial))
            .dismiss_on_outside(outside);
        if matches!(dialog, Dialog::Applications { .. }) {
            // Closing the sheet restores focus to the desk body.
            entry = entry.opener(Some(focus(DESK_FOCUS)), None);
        }
        let entry = ctx.open_overlay(entry);
        self.dialog = Some(OpenDialog { entry, dialog });
    }

    pub(super) fn close_dialog(&mut self, ctx: &mut RootCtx<'_>) {
        self.close_menu_quietly(ctx);
        if let Some(open) = self.dialog.take() {
            ctx.close_overlay(open.entry);
        }
    }

    /// Closes a confirmation whose affirmative transition supplies its own
    /// post-action focus target; restoring its now-hidden opener would win
    /// the same request batch and strand focus.
    pub(super) fn close_dialog_quietly(&mut self, ctx: &mut RootCtx<'_>) {
        self.close_menu_quietly(ctx);
        if let Some(open) = self.dialog.take() {
            ctx.close_overlay_quietly(open.entry);
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the closed select-kind table keeps menu rows, selection and overlay ownership together"
    )]
    pub(super) fn open_menu(&mut self, kind: MenuKind, anchor: Rectangle, ctx: &mut RootCtx<'_>) {
        self.close_menu_quietly(ctx);
        self.closed_menu = None;
        let model = ctx.audio().model();
        let (rows, selected) = match &kind {
            MenuKind::Profile => (
                OmSelect::<Message>::menu_rows(&view::profile_options(self.vm())),
                self.vm().active_profile.clone(), // clone: the menu state starts on this value.
            ),
            MenuKind::Application(app) => (
                OmSelect::<Message>::menu_rows(&view::application_options(
                    model,
                    self.provisional(),
                )),
                lookup::channel_for(model, app).to_owned(),
            ),
            MenuKind::InputSource => {
                let current = match &self.selection {
                    Some(Selection::Input(id)) => model
                        .channels
                        .iter()
                        .find(|row| row.id.as_str() == id)
                        .map_or("", |row| row.source_node.as_str()),
                    _ => "",
                };
                (
                    OmSelect::<Message>::menu_rows(&view::input_source_options(model, current)),
                    current.to_owned(),
                )
            }
            MenuKind::OutputDevice => {
                let current = match &self.selection {
                    Some(Selection::Output(id)) => model
                        .mixes
                        .iter()
                        .find(|row| row.id.as_str() == id)
                        .map_or("", |row| row.desired_output.as_str()),
                    _ => "",
                };
                (
                    OmSelect::<Message>::menu_rows(&view::output_device_options(model)),
                    current.to_owned(),
                )
            }
            MenuKind::CellSendPoint => {
                let current = match &self.selection {
                    Some(Selection::Cell { input, output }) => model
                        .routes
                        .iter()
                        .find(|row| {
                            row.channel_id.as_str() == input && row.mix_id.as_str() == output
                        })
                        .map_or("post", |row| match row.send_point {
                            SendPoint::Pre => "pre",
                            SendPoint::Post => "post",
                        }),
                    _ => "post",
                };
                (
                    OmSelect::<Message>::menu_rows(&view::send_point_options()),
                    current.to_owned(),
                )
            }
            MenuKind::EffectAdd => {
                let rows = match &self.selection {
                    Some(Selection::Input(id)) => model
                        .channels
                        .iter()
                        .find(|row| row.id.as_str() == id)
                        .map_or_else(Vec::new, |channel| self.effect_rows(channel)),
                    _ => Vec::new(),
                };
                let selected = self
                    .add_effect_kind(&rows)
                    .map_or_else(String::new, |kind| kind.as_str().to_owned());
                (
                    OmSelect::<Message>::menu_rows(&view::effect_add_options(&rows)),
                    selected,
                )
            }
            MenuKind::OutputEffectAdd => {
                let output = match &self.selection {
                    Some(Selection::Output(id)) => {
                        model.mixes.iter().find(|row| row.id.as_str() == id)
                    }
                    Some(Selection::Input(_) | Selection::Cell { .. }) | None => None,
                };
                let limiter = output.is_some_and(|row| row.limiter.is_some());
                let loudness = output.is_some_and(|row| row.loudness.is_some());
                let selected = self
                    .add_output_effect(limiter, loudness)
                    .map_or_else(String::new, |kind| kind.as_str().to_owned());
                (
                    OmSelect::<Message>::menu_rows(&view::output_effect_options(limiter, loudness)),
                    selected,
                )
            }
            MenuKind::DuckingTrigger => {
                let (selected_input, current) = match &self.selection {
                    Some(Selection::Cell { input, output }) => {
                        let current = model
                            .routes
                            .iter()
                            .find(|row| {
                                row.channel_id.as_str() == input && row.mix_id.as_str() == output
                            })
                            .and_then(|row| row.ducking.as_ref())
                            .map_or("", |ducking| ducking.trigger_channel_id.as_str());
                        (input.as_str(), current)
                    }
                    _ => ("", ""),
                };
                (
                    OmSelect::<Message>::menu_rows(&view::ducking_trigger_options(
                        model,
                        selected_input,
                    )),
                    current.to_owned(),
                )
            }
        };
        let state = MenuState::shown(&rows, Some(&selected));
        let root = match kind {
            MenuKind::Profile => "audioProfileMenu",
            MenuKind::Application(_) => "audioApplicationMenu",
            MenuKind::InputSource => "audioInputSourceMenu",
            MenuKind::OutputDevice => "audioOutputDeviceMenu",
            MenuKind::CellSendPoint => "audioCellSendPointMenu",
            MenuKind::EffectAdd => "audioEffectAddMenu",
            MenuKind::OutputEffectAdd => "audioOutputEffectAddMenu",
            MenuKind::DuckingTrigger => "audioDuckingTriggerMenu",
        };
        let id = self.next_entry("audioMenu");
        let entry = ctx.open_overlay(
            OverlayEntry::new(id, ScreenKey::Audio, OverlayKind::Popup)
                .route(root)
                .semantics_root(root)
                .dismiss_on_outside(true),
        );
        self.menu = Some(OpenMenu {
            entry,
            kind,
            anchor,
            state,
        });
    }

    pub(super) fn close_menu(&mut self, ctx: &mut RootCtx<'_>) {
        if let Some(menu) = self.menu.take() {
            ctx.close_overlay(menu.entry);
        }
    }

    pub(super) fn close_menu_quietly(&mut self, ctx: &mut RootCtx<'_>) {
        if let Some(menu) = self.menu.take() {
            ctx.close_overlay_quietly(menu.entry);
        }
    }

    /// An assistive Click on a select opens its menu where the pointer
    /// would: at the trigger, found in the semantic tree.
    pub(super) fn open_menu_at_trigger(menu: MenuKind, trigger: FocusId) -> Task<Message> {
        CollectSemantics::task().map(move |tree| Message::AnchorFound {
            menu: menu.clone(), // clone: the message names the menu per yielded tree (once).
            bounds: find_focus(&tree.roots, &trigger).map(|node| {
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "window coordinates are bounded f32 values widened for the dump"
                )]
                let rectangle = Rectangle::new(
                    iced::Point::new(node.bounds.x as f32, node.bounds.y as f32),
                    Size::new(node.bounds.w as f32, node.bounds.h as f32),
                );
                rectangle
            }),
        })
    }

    pub(super) fn menu_event(&mut self, event: MenuEvent, ctx: &mut RootCtx<'_>) -> Task<Message> {
        match event {
            MenuEvent::State(state) => {
                if let Some(menu) = &mut self.menu {
                    menu.state = state;
                }
                Task::none()
            }
            MenuEvent::Close => {
                self.closed_menu = self.menu.as_ref().map(|menu| menu.kind.clone()); // clone: a trigger may follow the close.
                self.close_menu(ctx);
                Task::none()
            }
            MenuEvent::Triggered { value, .. } => {
                let kind = self
                    .menu
                    .as_ref()
                    .map(|menu| menu.kind.clone()) // clone: the choice outlives the closed menu.
                    .or_else(|| self.closed_menu.take());
                self.close_menu(ctx);
                match kind {
                    Some(MenuKind::Profile) => self.load_profile(&value, ctx),
                    Some(MenuKind::Application(app)) => {
                        Self::assign(&app, (!value.is_empty()).then_some(value.as_str()), ctx)
                    }
                    Some(MenuKind::InputSource) => self.dispatch(Message::InputSource(value), ctx),
                    Some(MenuKind::OutputDevice) => {
                        self.dispatch(Message::OutputDevice(value), ctx)
                    }
                    Some(MenuKind::CellSendPoint) => self.dispatch(
                        Message::CellSendPoint(if value == "pre" {
                            SendPoint::Pre
                        } else {
                            SendPoint::Post
                        }),
                        ctx,
                    ),
                    Some(MenuKind::EffectAdd) => crate::vm::effects::kind_from_str(&value)
                        .map_or_else(Task::none, |kind| {
                            self.dispatch(Message::EffectAddKind(kind), ctx)
                        }),
                    Some(MenuKind::OutputEffectAdd) => OutputEffect::from_str(&value)
                        .map_or_else(Task::none, |kind| {
                            self.dispatch(Message::OutputEffectAddKind(kind), ctx)
                        }),
                    Some(MenuKind::DuckingTrigger) => {
                        self.dispatch(Message::DuckingTrigger(value), ctx)
                    }
                    None => Task::none(),
                }
            }
        }
    }

    /// The Applications sheet's provisional input, if it is open.
    pub(super) fn provisional(&self) -> Option<&str> {
        match self.dialog.as_ref().map(|open| &open.dialog) {
            Some(Dialog::Applications { provisional }) => provisional.as_deref(),
            _ => None,
        }
    }

    // ---- name prompt --------------------------------------------------

    /// Accepts the prompt: a trimmed, non-empty name, with the
    /// collision-preserving id. A name the wire refuses closes the sheet
    /// with the error toast.
    pub(super) fn submit_prompt(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some(OpenDialog {
            dialog: Dialog::Prompt { intent, text },
            ..
        }) = &self.dialog
        else {
            return Task::none();
        };
        let intent = *intent;
        if intent == PromptIntent::Profile && self.busy.is_some() {
            return Task::none();
        }
        let name = text.trim().to_owned();
        if name.is_empty() {
            return Task::none();
        }
        let model = ctx.audio().model();
        let existing: Vec<&str> = match intent {
            PromptIntent::Input => model.channels.iter().map(|row| row.id.as_str()).collect(),
            PromptIntent::Output => model.mixes.iter().map(|row| row.id.as_str()).collect(),
            PromptIntent::Profile => model.profiles.iter().map(|row| row.id.as_str()).collect(),
        };
        let id = rpc::audio_id(&audio::new_id(&name, existing));
        self.close_dialog(ctx);
        let handle = ctx.audio().handle();
        match (intent, id) {
            (PromptIntent::Input, Some(id)) => Name::new(name).map_or_else(
                |_| rpc::refused(),
                |name| rpc::add_channel(handle, id, name),
            ),
            (PromptIntent::Output, Some(id)) => Name::new(name)
                .map_or_else(|_| rpc::refused(), |name| rpc::create_mix(handle, id, name)),
            (PromptIntent::Profile, Some(id)) => match ProfileName::new(name) {
                Ok(name) => {
                    let serial = self.start_profile_operation(ProfileBusy::Saving);
                    rpc::save_profile(ctx.audio().handle(), id, name, serial)
                }
                Err(_) => rpc::refused(),
            },
            (_, None) => rpc::refused(),
        }
    }

    // ---- Applications -------------------------------------------------

    /// `stream.assign {app, channelId}`; the provisional input stays
    /// offered.
    pub(super) fn assign(app: &str, channel: Option<&str>, ctx: &mut RootCtx<'_>) -> Task<Message> {
        rpc::assign(ctx.audio().handle(), app, channel)
    }

    // ---- icon library -------------------------------------------------

    pub(super) fn open_icon(&mut self, target: IconTarget, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let model = ctx.audio().model();
        let (set, current) = match &target {
            IconTarget::Input(id) => (
                IconSet::Channel,
                model
                    .channels
                    .iter()
                    .find(|row| row.id.as_str() == id)
                    .map_or("letter", |row| input_icon(row.icon)),
            ),
            IconTarget::Output(id) => (
                IconSet::Device,
                model
                    .mixes
                    .iter()
                    .find(|row| row.id.as_str() == id)
                    .map_or("letter", |row| output_icon(row.icon)),
            ),
        };
        let picker = IconPickerState::open(set, current);
        self.open_dialog(Dialog::Icon { target, picker }, ctx);
        Task::none()
    }

    /// Sets the channel's or output's icon, then closes.
    pub(super) fn icon_outcome(
        &mut self,
        outcome: PickerOutcome,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let target = match (&self.dialog, outcome) {
            (
                Some(OpenDialog {
                    dialog: Dialog::Icon { target, .. },
                    ..
                }),
                PickerOutcome::Use(_),
            ) => target.clone(), // clone: closing drops the dialog that holds it.
            (_, PickerOutcome::KeepLetter) => {
                self.close_dialog(ctx);
                return Task::none();
            }
            _ => return Task::none(),
        };
        let PickerOutcome::Use(icon) = outcome else {
            return Task::none();
        };
        self.close_dialog(ctx);
        let handle = ctx.audio().handle();
        match target {
            IconTarget::Input(id) => rpc::channel_icon_value(icon)
                .map_or_else(rpc::refused, |icon| rpc::channel_icon(handle, &id, icon)),
            IconTarget::Output(id) => rpc::device_icon_value(icon)
                .map_or_else(rpc::refused, |icon| rpc::mix_icon(handle, &id, icon)),
        }
    }

    pub(super) fn picker(&mut self) -> Option<&mut IconPickerState> {
        match self.dialog.as_mut().map(|open| &mut open.dialog) {
            Some(Dialog::Icon { picker, .. }) => Some(picker),
            _ => None,
        }
    }

    // ---- source switch ------------------------------------------------

    /// "Switch to device".
    pub(super) fn confirm_source(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some(OpenDialog {
            dialog: Dialog::SourceSwitch {
                channel, source, ..
            },
            ..
        }) = &self.dialog
        else {
            return Task::none();
        };
        let task = rpc::switch_source(ctx.audio().handle(), channel, source);
        self.close_dialog(ctx);
        task
    }
}
