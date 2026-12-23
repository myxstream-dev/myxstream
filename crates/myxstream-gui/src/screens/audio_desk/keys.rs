//! The desk's keys and assistive-technology actions.
//!
//! While one of the desk's menus or dialogues is open only that overlay's
//! keys act (the topmost overlay scopes the keyboard); the desk's
//! own keys never reach a covered matrix.

use iced::Task;
use iced::keyboard::{Key, key::Named};
use myxstream_widgets::audio::matrix::{MatrixFocus, MatrixPart};
use myxstream_widgets::audio::{IconGridEvent, PickerKey};
use myxstream_widgets::focus::FocusId;
use myxstream_widgets::om::OmMenu;

use super::{
    ADD_INPUT_FOCUS, ADD_OUTPUT_FOCUS, APPLICATION_SELECT_PREFIX, APPLICATIONS_FOCUS, AudioDesk,
    COMPACT_ROW_PREFIX, DELETE_PROFILE_CANCEL_FOCUS, DELETE_PROFILE_CONFIRM_FOCUS,
    DELETE_PROFILE_FOCUS, DESK_FOCUS, DESTRUCTIVE_CANCEL_FOCUS, DESTRUCTIVE_CONFIRM_FOCUS,
    DIALOG_CLOSE_FOCUS, Dialog, ICON_LETTER_FOCUS, ICON_PICKER_FOCUS_SCOPE, ICON_USE_FOCUS,
    LOAD_PROFILE_CANCEL_FOCUS, LOAD_PROFILE_DISCARD_FOCUS, LOAD_PROFILE_SAVE_FOCUS, LevelTarget,
    MATRIX_FOCUS_SCOPE, MenuKind, Message, NAME_SAVE_FOCUS, OpenDialog, PROFILE_FOCUS,
    PROMPT_ACCEPT_FOCUS, PROMPT_CANCEL_FOCUS, PromptIntent, SAVE_AS_FOCUS, SAVE_FOCUS,
    SOURCE_CANCEL_FOCUS, SOURCE_CONFIRM_FOCUS, cursor_selection, cursor_target, lookup,
    measure_matrix,
};
use crate::app::RootCtx;
use crate::models::shortcuts::KeyChord;
use crate::screens::KeyRoute;

impl AudioDesk {
    /// One routed key or assistive action.
    pub(super) fn route(&mut self, route: KeyRoute, ctx: &mut RootCtx<'_>) -> Task<Message> {
        if self.menu.is_some() {
            return self.menu_route(&route, ctx);
        }
        if self.dialog.is_some() {
            return self.dialog_route(&route, ctx);
        }
        match route {
            KeyRoute::SetValue { target, text } => self.set_value(&target, &text, ctx),
            KeyRoute::Activate { target, .. } => self.activate(&target, ctx),
            // Escape clears the selection.
            KeyRoute::Escape => {
                self.clear_selection(ctx);
                Task::none()
            }
            KeyRoute::Key { chord, focused } => self.desk_key(&chord, focused.as_ref(), ctx),
            KeyRoute::Mnemonic { letter, .. } => self.inspector_mnemonic(letter, ctx),
            KeyRoute::Roved { .. } => Task::none(),
        }
    }

    fn inspector_mnemonic(&mut self, letter: char, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let letter = letter.to_ascii_lowercase();
        let message = match (&self.selection, letter) {
            (Some(super::Selection::Cell { input, output }), letter) => {
                let route =
                    ctx.audio().model().routes.iter().find(|row| {
                        row.channel_id.as_str() == input && row.mix_id.as_str() == output
                    });
                let routed = route.is_some();
                let bound = route.is_some_and(|row| row.ducking.is_some());
                match (self.inspector_state.cell_tab, letter) {
                    (_, 'g') | (super::CellTab::Ducking, 'n') => {
                        Message::CellTab(super::CellTab::General)
                    }
                    (_, 'd') if routed => Message::CellTab(super::CellTab::Ducking),
                    (super::CellTab::General, 'o') if !routed => Message::RouteCell,
                    (super::CellTab::General, 'a') if routed && !bound => Message::OpenDucking,
                    (super::CellTab::General, 'e') if routed && bound => Message::OpenDucking,
                    (super::CellTab::General, 'u') if routed => Message::UnrouteCell,
                    (super::CellTab::Ducking, 'u') if bound => Message::ClearDucking,
                    _ => return Task::none(),
                }
            }
            (Some(super::Selection::Input(_)), 'g') => Message::InputTab(super::InputTab::General),
            (Some(super::Selection::Input(_)), 'e') => Message::InputTab(super::InputTab::Effects),
            (Some(super::Selection::Input(_)), 'd') => Message::InputTab(super::InputTab::Deck),
            (Some(super::Selection::Input(id)), 'l') if id != "system" => Message::RemoveInput,
            (Some(super::Selection::Output(_)), 'g') => {
                Message::OutputTab(super::OutputTab::General)
            }
            (Some(super::Selection::Output(_)), 't') => {
                Message::OutputTab(super::OutputTab::Timing)
            }
            (Some(super::Selection::Output(_)), 'e') => {
                Message::OutputTab(super::OutputTab::Effects)
            }
            (Some(super::Selection::Output(_)), 'd') => Message::OutputTab(super::OutputTab::Deck),
            (Some(super::Selection::Output(_)), 'l') => Message::RemoveOutput,
            (Some(super::Selection::Output(_)), 'a')
                if self.inspector_state.output_tab == super::OutputTab::Timing
                    && self.outputs_alignable(ctx.audio().model()) =>
            {
                Message::AlignOutputs
            }
            (Some(super::Selection::Output(id)), 'p')
                if self.inspector_state.output_tab == super::OutputTab::Timing
                    && ctx
                        .audio()
                        .model()
                        .mixes
                        .iter()
                        .find(|row| row.id.as_str() == id)
                        .is_some_and(|row| !row.desired_output.as_str().is_empty()) =>
            {
                Message::PlayTestClick
            }
            (Some(super::Selection::Output(id)), 'r')
                if self.inspector_state.output_tab == super::OutputTab::Effects
                    && ctx
                        .audio()
                        .model()
                        .mixes
                        .iter()
                        .find(|row| row.id.as_str() == id)
                        .is_some_and(|row| row.loudness.is_some())
                    && self.loudness_reading(id).is_some() =>
            {
                Message::ResetLoudness
            }
            (Some(super::Selection::Output(_)), 'c')
                if self.inspector_state.output_tab == super::OutputTab::Deck =>
            {
                Message::OpenControlDesk
            }
            _ => return Task::none(),
        };
        self.dispatch(message, ctx)
    }

    /// The menu handles its own keys; an assistive Click on one of its
    /// rows chooses it as a click does (`OmMenu::row_value`).
    fn menu_route(&mut self, route: &KeyRoute, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let (KeyRoute::Activate { target, .. }, Some(menu)) = (route, &self.menu) else {
            return Task::none();
        };
        let owner = match &menu.kind {
            MenuKind::Profile => PROFILE_FOCUS.to_owned(),
            MenuKind::Application(app) => format!("{APPLICATION_SELECT_PREFIX}{app}"),
            MenuKind::InputSource => "audioInputSource".to_owned(),
            MenuKind::OutputDevice => "audioOutputDevice".to_owned(),
            MenuKind::CellSendPoint => "audioCellSendPoint".to_owned(),
            MenuKind::EffectAdd => "audioEffectAdd".to_owned(),
            MenuKind::OutputEffectAdd => "audioOutputEffectAdd".to_owned(),
            MenuKind::DuckingTrigger => "audioDuckingTrigger".to_owned(),
        };
        let Some(value) = OmMenu::<Message>::row_value(&owner, target) else {
            return Task::none();
        };
        let value = value.to_owned();
        self.menu_event(
            myxstream_widgets::om::MenuEvent::Triggered { index: 0, value },
            ctx,
        )
    }

    /// The open dialogue's controls only.
    #[expect(
        clippy::too_many_lines,
        reason = "dialog routing keeps modal precedence and every confirmation key path together"
    )]
    fn dialog_route(&mut self, route: &KeyRoute, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some(OpenDialog { dialog, .. }) = &self.dialog else {
            return Task::none();
        };
        let kind = match dialog {
            Dialog::Prompt { .. } => Open::Prompt,
            Dialog::Applications { .. } => Open::Applications,
            Dialog::ProfileDelete { .. } => Open::ProfileDelete,
            Dialog::ProfileLoad(_) => Open::ProfileLoad,
            Dialog::Destructive(_) => Open::Destructive,
            Dialog::SourceSwitch { .. } => Open::SourceSwitch,
            Dialog::Icon { picker, .. } => Open::Icon(match route {
                KeyRoute::Activate { target, .. } => {
                    picker.tile_for_focus(ICON_PICKER_FOCUS_SCOPE, target)
                }
                _ => None,
            }),
        };
        match (kind, route) {
            (Open::Prompt, KeyRoute::Activate { target, .. }) => match target.0.as_str() {
                PROMPT_ACCEPT_FOCUS => self.submit_prompt(ctx),
                PROMPT_CANCEL_FOCUS => {
                    self.close_dialog(ctx);
                    Task::none()
                }
                _ => Task::none(),
            },
            (Open::Applications, KeyRoute::Activate { target, .. }) => {
                if target.0 == DIALOG_CLOSE_FOCUS {
                    self.close_dialog(ctx);
                    return Task::none();
                }
                target
                    .0
                    .strip_prefix(APPLICATION_SELECT_PREFIX)
                    .map_or_else(Task::none, |app| {
                        Self::open_menu_at_trigger(
                            MenuKind::Application(app.to_owned()),
                            target.clone(), // clone: the lookup owns the trigger id.
                        )
                    })
            }
            (Open::ProfileDelete, KeyRoute::Activate { target, .. }) => match target.0.as_str() {
                DELETE_PROFILE_CANCEL_FOCUS => {
                    self.close_dialog(ctx);
                    Task::none()
                }
                DELETE_PROFILE_CONFIRM_FOCUS => self.dispatch(Message::ConfirmDeleteProfile, ctx),
                _ => Task::none(),
            },
            (Open::ProfileLoad, KeyRoute::Activate { target, .. }) => match target.0.as_str() {
                LOAD_PROFILE_DISCARD_FOCUS => {
                    self.dispatch(Message::ConfirmProfileLoadDiscard, ctx)
                }
                LOAD_PROFILE_CANCEL_FOCUS => {
                    self.close_dialog(ctx);
                    Task::none()
                }
                LOAD_PROFILE_SAVE_FOCUS => self.dispatch(Message::ConfirmProfileLoadSave, ctx),
                _ => Task::none(),
            },
            (Open::Destructive, KeyRoute::Activate { target, .. }) => match target.0.as_str() {
                DESTRUCTIVE_CANCEL_FOCUS => {
                    self.close_dialog(ctx);
                    Task::none()
                }
                DESTRUCTIVE_CONFIRM_FOCUS => self.dispatch(Message::ConfirmDestructive, ctx),
                _ => Task::none(),
            },
            (Open::SourceSwitch, KeyRoute::Activate { target, .. }) => match target.0.as_str() {
                SOURCE_CONFIRM_FOCUS => self.confirm_source(ctx),
                SOURCE_CANCEL_FOCUS => {
                    self.close_dialog(ctx);
                    Task::none()
                }
                _ => Task::none(),
            },
            (
                Open::ProfileDelete | Open::Destructive | Open::SourceSwitch,
                KeyRoute::Key { chord, .. },
            ) if chord.modifiers.is_empty()
                && matches!(chord.key, Key::Named(Named::ArrowLeft | Named::ArrowRight)) =>
            {
                let target = match (kind, &chord.key) {
                    (Open::ProfileDelete, Key::Named(Named::ArrowLeft)) => {
                        DELETE_PROFILE_CANCEL_FOCUS
                    }
                    (Open::ProfileDelete, Key::Named(Named::ArrowRight)) => {
                        DELETE_PROFILE_CONFIRM_FOCUS
                    }
                    (Open::Destructive, Key::Named(Named::ArrowLeft)) => DESTRUCTIVE_CANCEL_FOCUS,
                    (Open::Destructive, Key::Named(Named::ArrowRight)) => DESTRUCTIVE_CONFIRM_FOCUS,
                    (Open::SourceSwitch, Key::Named(Named::ArrowLeft)) => SOURCE_CANCEL_FOCUS,
                    (Open::SourceSwitch, Key::Named(Named::ArrowRight)) => SOURCE_CONFIRM_FOCUS,
                    _ => return Task::none(),
                };
                ctx.focus_control(FocusId(target.to_owned()));
                Task::none()
            }
            (Open::ProfileLoad, KeyRoute::Key { chord, focused })
                if chord.modifiers.is_empty()
                    && matches!(chord.key, Key::Named(Named::ArrowLeft | Named::ArrowRight)) =>
            {
                let choices = [
                    LOAD_PROFILE_DISCARD_FOCUS,
                    LOAD_PROFILE_CANCEL_FOCUS,
                    LOAD_PROFILE_SAVE_FOCUS,
                ];
                let current = focused
                    .as_ref()
                    .and_then(|focused| choices.iter().position(|choice| focused.0 == *choice))
                    .unwrap_or(2);
                let index = if chord.key == Key::Named(Named::ArrowLeft) {
                    current.saturating_sub(1)
                } else {
                    (current + 1).min(choices.len() - 1)
                };
                let target = choices
                    .get(index)
                    .copied()
                    .unwrap_or(LOAD_PROFILE_SAVE_FOCUS);
                ctx.focus_control(FocusId(target.to_owned()));
                Task::none()
            }
            (Open::Icon(Some(index)), KeyRoute::Activate { .. }) => {
                self.dispatch(Message::IconGrid(IconGridEvent::Apply(index)), ctx)
            }
            (Open::Icon(None), KeyRoute::Activate { target, .. }) => match target.0.as_str() {
                ICON_LETTER_FOCUS => self.dispatch(Message::IconUseLetter, ctx),
                ICON_USE_FOCUS => self.dispatch(Message::IconUseSelected, ctx),
                _ => Task::none(),
            },
            // The dialogue and the search field handle keys: arrows move the
            // highlight ±1 / ±6, Return applies or keeps the letter.
            (Open::Icon(_), KeyRoute::Key { chord, .. }) => {
                let key = match &chord.key {
                    Key::Named(Named::ArrowLeft) => PickerKey::Left,
                    Key::Named(Named::ArrowRight) => PickerKey::Right,
                    Key::Named(Named::ArrowUp) => PickerKey::Up,
                    Key::Named(Named::ArrowDown) => PickerKey::Down,
                    Key::Named(Named::Enter) => return self.dispatch(Message::IconReturn, ctx),
                    _ => return Task::none(),
                };
                self.dispatch(Message::IconGrid(IconGridEvent::Key(key)), ctx)
            }
            _ => Task::none(),
        }
    }

    /// An activation: Return/Enter/Space on a focused control, or an
    /// assistive Click (the `KeyRoute` contract).
    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive assistive activation table"
    )]
    pub(super) fn activate(&mut self, id: &FocusId, ctx: &mut RootCtx<'_>) -> Task<Message> {
        if let Some(matrix) = MatrixFocus::parse(MATRIX_FOCUS_SCOPE, id) {
            return matrix
                .activation()
                .map_or_else(Task::none, |event| self.matrix_event(event, ctx));
        }
        if let Some(target) = compact_target(id, "/mute").or_else(|| compact_target(id, "")) {
            // A narrow row's Return and its mute square both toggle that
            // input or output channel.
            return self.toggle_mute(target, ctx);
        }
        if let Some(app) = id.0.strip_prefix("audioInputUnpin:") {
            return self.dispatch(Message::Unpin(app.to_owned()), ctx);
        }
        if let Some(app) = id.0.strip_prefix("audioInputPin:") {
            return self.dispatch(Message::Pin(app.to_owned()), ctx);
        }
        if let Some(node) = id.0.strip_prefix("audioOutputDevice:") {
            return self.dispatch(Message::OutputDevice(node.to_owned()), ctx);
        }
        if let Some(colour) = id.0.strip_prefix("audioInspectorColour/") {
            let colour = match colour {
                "red" => myxstream_ipc::dto::audio::values::Swatch::Red,
                "yellow" => myxstream_ipc::dto::audio::values::Swatch::Yellow,
                "green" => myxstream_ipc::dto::audio::values::Swatch::Green,
                "cyan" => myxstream_ipc::dto::audio::values::Swatch::Cyan,
                "blue" => myxstream_ipc::dto::audio::values::Swatch::Blue,
                "magenta" => myxstream_ipc::dto::audio::values::Swatch::Magenta,
                _ => return Task::none(),
            };
            return self.dispatch(Message::PickColour(colour), ctx);
        }
        if let Some((action, index)) = effect_action(id.0.as_str()) {
            let effect = self
                .selection
                .as_ref()
                .and_then(|selection| match selection {
                    super::Selection::Input(channel_id) => ctx
                        .audio()
                        .model()
                        .channels
                        .iter()
                        .find(|row| row.id.as_str() == channel_id)
                        .and_then(|channel| self.effect_rows(channel).get(index).cloned()),
                    _ => None,
                });
            let Some(effect) = effect else {
                return Task::none();
            };
            let message = match action {
                "Up" => Message::EffectMove {
                    effect_id: effect.id,
                    direction: -1,
                },
                "Down" => Message::EffectMove {
                    effect_id: effect.id,
                    direction: 1,
                },
                "Toggle" => Message::EffectToggle(effect.id),
                "Reset" => Message::EffectReset(effect.id),
                "Remove" => Message::EffectRemove(effect.id),
                "Open" | "Chip" => Message::EffectOpen(Some(effect.id)),
                _ => return Task::none(),
            };
            return self.dispatch(message, ctx);
        }
        if let Some(kind) = id.0.strip_prefix("audioEffectAdd:") {
            let kind = match kind {
                "EQ" => myxstream_mixer::model::EffectKind::Equalizer,
                "HP" => myxstream_mixer::model::EffectKind::HighPass,
                "LP" => myxstream_mixer::model::EffectKind::LowPass,
                "Gate" => myxstream_mixer::model::EffectKind::NoiseGate,
                "Comp" => myxstream_mixer::model::EffectKind::Compressor,
                "DeEss" => myxstream_mixer::model::EffectKind::DeEsser,
                _ => return Task::none(),
            };
            return self.dispatch(Message::EffectAdd(kind), ctx);
        }
        if matches!(
            id.0.as_str(),
            "audioEffectReset"
                | "audioEffectRemove"
                | "audioEffectEqAdd"
                | "audioEffectEqRemove"
                | "audioEffectHighPass"
                | "audioEffectLowPass"
                | "audioEffectSlope6"
                | "audioEffectSlope12"
                | "audioEffectSlope24"
        ) {
            let Some(effect_id) = self.open_effect().map(str::to_owned) else {
                return Task::none();
            };
            let message = match id.0.as_str() {
                "audioEffectReset" => Message::EffectReset(effect_id),
                "audioEffectRemove" => Message::EffectRemove(effect_id),
                "audioEffectEqAdd" => Message::EffectEqAdd(effect_id),
                "audioEffectEqRemove" => Message::EffectEqRemove(effect_id),
                "audioEffectHighPass" => Message::EffectKind {
                    effect_id,
                    kind: myxstream_mixer::model::EffectKind::HighPass,
                },
                "audioEffectLowPass" => Message::EffectKind {
                    effect_id,
                    kind: myxstream_mixer::model::EffectKind::LowPass,
                },
                "audioEffectSlope6" => Message::EffectParameter {
                    effect_id,
                    name: "slopeDbOct",
                    value: 6.0,
                    coalesced: false,
                },
                "audioEffectSlope12" => Message::EffectParameter {
                    effect_id,
                    name: "slopeDbOct",
                    value: 12.0,
                    coalesced: false,
                },
                "audioEffectSlope24" => Message::EffectParameter {
                    effect_id,
                    name: "slopeDbOct",
                    value: 24.0,
                    coalesced: false,
                },
                _ => return Task::none(),
            };
            return self.dispatch(message, ctx);
        }
        match id.0.as_str() {
            // Return on the desk body selects the cursor's target.
            DESK_FOCUS => self.select_cursor(ctx),
            PROFILE_FOCUS => Self::open_menu_at_trigger(MenuKind::Profile, id.clone()), // clone: the lookup owns the trigger id.
            "audioInputSource" => Self::open_menu_at_trigger(MenuKind::InputSource, id.clone()), // clone: the popup owns its opener id.
            "audioOutputDevice" => Self::open_menu_at_trigger(MenuKind::OutputDevice, id.clone()), // clone: the popup owns its opener id.
            "audioCellSendPoint" => {
                Self::open_menu_at_trigger(MenuKind::CellSendPoint, id.clone()) // clone: the popup owns its opener id.
            }
            "audioEffectAdd" => Self::open_menu_at_trigger(MenuKind::EffectAdd, id.clone()), // clone: the popup owns its opener id.
            "audioOutputEffectAdd" => {
                Self::open_menu_at_trigger(MenuKind::OutputEffectAdd, id.clone()) // clone: the popup owns its opener id.
            }
            "audioDuckingTrigger" => {
                Self::open_menu_at_trigger(MenuKind::DuckingTrigger, id.clone()) // clone: the popup owns its opener id.
            }
            "audioEffectAddButton" => self.dispatch(Message::EffectAddSelected, ctx),
            "audioOutputEffectAddButton" => self.dispatch(Message::OutputEffectAddSelected, ctx),
            "audioEffectAll" => self.dispatch(Message::EffectOpen(None), ctx),
            SAVE_FOCUS => self.save_profile(ctx),
            NAME_SAVE_FOCUS => self.dispatch(Message::CommitName, ctx),
            SAVE_AS_FOCUS => self.dispatch(Message::OpenPrompt(PromptIntent::Profile), ctx),
            DELETE_PROFILE_FOCUS => self.request_delete_profile(ctx),
            APPLICATIONS_FOCUS => self.dispatch(Message::OpenApplications, ctx),
            ADD_INPUT_FOCUS => self.dispatch(Message::OpenPrompt(PromptIntent::Input), ctx),
            ADD_OUTPUT_FOCUS => self.dispatch(Message::OpenPrompt(PromptIntent::Output), ctx),
            "audioCellRoute" => self.dispatch(Message::RouteCell, ctx),
            "audioCellUnroute" => self.dispatch(Message::UnrouteCell, ctx),
            "audioCellDucking" => self.dispatch(Message::OpenDucking, ctx),
            "audioDuckingUnbind" => self.dispatch(Message::ClearDucking, ctx),
            "audioDuckingDone" => self.dispatch(Message::CellTab(super::CellTab::General), ctx),
            "audioInspectorIcon" => match &self.selection {
                Some(super::Selection::Input(id)) => {
                    // clone: the icon-picker target owns its selected input id.
                    self.dispatch(Message::OpenIcon(super::IconTarget::Input(id.clone())), ctx)
                }
                Some(super::Selection::Output(id)) => self.dispatch(
                    // clone: the icon-picker target owns its selected output id.
                    Message::OpenIcon(super::IconTarget::Output(id.clone())),
                    ctx,
                ),
                Some(super::Selection::Cell { .. }) | None => Task::none(),
            },
            "audioInputDelete" => self.dispatch(Message::RemoveInput, ctx),
            "audioOutputDelete" => self.dispatch(Message::RemoveOutput, ctx),
            "audioOutputAlign" => self.dispatch(Message::AlignOutputs, ctx),
            "audioOutputTestClick" => self.dispatch(Message::PlayTestClick, ctx),
            "audioOutputControlDesk" => self.dispatch(Message::OpenControlDesk, ctx),
            "audioLoudnessReset" => self.dispatch(Message::ResetLoudness, ctx),
            "audioEffectUndo" => self.dispatch(Message::EffectUndo(false), ctx),
            "audioEffectRedo" => self.dispatch(Message::EffectUndo(true), ctx),
            _ => Task::none(),
        }
    }

    /// An assistive `SetValue` on a fader: the typed level, refused when
    /// it is not a finite number.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "each parsed value is subsequently clamped by its typed field or fader"
    )]
    fn set_value(&mut self, target: &FocusId, text: &str, ctx: &mut RootCtx<'_>) -> Task<Message> {
        if target.0 == "audioInspectorName" {
            return self.dispatch(Message::NameEdited(text.to_owned()), ctx);
        }
        let Ok(level) = text.trim().parse::<f64>() else {
            return Task::none();
        };
        if !level.is_finite() {
            return Task::none();
        }
        if let Some((index, name)) = effect_parameter(target.0.as_str()) {
            let effect_id = match &self.selection {
                Some(super::Selection::Input(channel_id)) => ctx
                    .audio()
                    .model()
                    .channels
                    .iter()
                    .find(|row| row.id.as_str() == channel_id)
                    .and_then(|channel| self.effect_rows(channel).get(index).cloned())
                    .map(|row| row.id),
                _ => None,
            };
            let Some(effect_id) = effect_id else {
                return Task::none();
            };
            return self.dispatch(
                Message::EffectParameter {
                    effect_id,
                    name,
                    value: level,
                    coalesced: false,
                },
                ctx,
            );
        }
        let message = match target.0.as_str() {
            "audioInputBoost" => Some(Message::Boost(level)),
            "audioCellBalance" => Some(Message::CellBalance(level.round() as i64)),
            "audioOutputDelay" => Some(Message::OutputDelay(level.round() as i64)),
            _ => None,
        };
        if let Some(message) = message {
            return self.dispatch(message, ctx);
        }
        if matches!(
            target.0.as_str(),
            "audioInputLevel"
                | "audioInputLevelSlider"
                | "audioOutputLevel"
                | "audioOutputLevelSlider"
                | "audioCellLevel"
                | "audioCellLevelSlider"
        ) {
            let selected = self.selection.clone(); // clone: the write owns its selected target.
            let level_target = match selected {
                Some(super::Selection::Input(id)) => Some(LevelTarget::Input(id)),
                Some(super::Selection::Output(id)) => Some(LevelTarget::Output(id)),
                Some(super::Selection::Cell { input, output }) => {
                    Some(LevelTarget::Cell { input, output })
                }
                None => None,
            };
            return level_target.map_or_else(Task::none, |target| {
                self.request_level(target, level as f32, ctx)
            });
        }
        self.fader_target(target, ctx)
            .map_or_else(Task::none, |target| {
                self.request_level(target, level as f32, ctx)
            })
    }

    /// The level a fader's slider id addresses: a matrix fader (cells only
    /// while routed) or a compact output.
    fn fader_target(&self, id: &FocusId, ctx: &mut RootCtx<'_>) -> Option<LevelTarget> {
        if let Some(matrix) = MatrixFocus::parse(MATRIX_FOCUS_SCOPE, id) {
            if matrix.part != MatrixPart::Fader {
                return None;
            }
            let target = self.matrix_target(matrix.target)?;
            return lookup::target_level(ctx.audio().model(), &target).map(|_| target);
        }
        compact_target(id, "/fader")
    }

    /// The desk body's keys.
    fn desk_key(
        &mut self,
        chord: &KeyChord,
        focused: Option<&FocusId>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        // The shell and Audio Desk receive the same uncaptured key route.
        // A shell control such as the focused desk switcher owns its arrows;
        // do not also apply them to the matrix.
        if focused.is_some_and(crate::screens::shell::shell_owned) {
            return Task::none();
        }
        let modifiers = chord.modifiers;
        let plain = !modifiers.control() && !modifiers.alt() && !modifiers.logo();
        let effect_focus = focused.is_some_and(|id| id.0.starts_with("audioEffect"));
        if modifiers.control()
            && !modifiers.alt()
            && !modifiers.logo()
            && effect_focus
            && let Key::Character(character) = &chord.key
        {
            match character.to_ascii_lowercase().as_str() {
                "z" => return self.dispatch(Message::EffectUndo(modifiers.shift()), ctx),
                "y" if !modifiers.shift() => return self.dispatch(Message::EffectUndo(true), ctx),
                _ => {}
            }
        }
        let arrow = match &chord.key {
            Key::Named(Named::ArrowUp) => Some((-1, 0)),
            Key::Named(Named::ArrowDown) => Some((1, 0)),
            Key::Named(Named::ArrowLeft) => Some((0, -1)),
            Key::Named(Named::ArrowRight) => Some((0, 1)),
            _ => None,
        };
        if let Some((rows, columns)) = arrow {
            // An assistive Increment/Decrement arrives as Up/Down on the
            // slider it targets; keyboard focus never rests on a slider
            // id (its `actions.focus` is false).
            if rows != 0
                && let Some(target) = focused.and_then(|id| self.fader_target(id, ctx))
            {
                return self.nudge(target, -step(rows), ctx);
            }
            return self.arrow(rows, columns, modifiers.control(), plain, ctx);
        }
        let Key::Character(character) = &chord.key else {
            // Return/Enter with nothing focused (not Space); a
            // focused control's Return is its activation.
            if plain && focused.is_none() && chord.key == Key::Named(Named::Enter) {
                return self.select_cursor(ctx);
            }
            return Task::none();
        };
        if !plain {
            return Task::none();
        }
        match character.to_ascii_lowercase().as_str() {
            "d" if self.selection.is_some() => self.nudge_selection(-1.0, ctx),
            "u" if self.selection.is_some() => self.nudge_selection(1.0, ctx),
            // Mute: the cursor's target only.
            "m" => self
                .cursor
                .and_then(|cursor| cursor_target(ctx.audio().model(), cursor))
                .map_or_else(Task::none, |target| self.toggle_mute(target, ctx)),
            _ => Task::none(),
        }
    }

    /// An arrow on the desk body.
    fn arrow(
        &mut self,
        rows: i32,
        columns: i32,
        control: bool,
        plain: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if columns != 0 && control {
            // Ctrl + ←/→: the level under the cursor, selected or not, and
            // nothing without a cursor.
            return self
                .cursor
                .and_then(|cursor| cursor_target(ctx.audio().model(), cursor))
                .map_or_else(Task::none, |target| self.nudge(target, step(columns), ctx));
        }
        if !plain {
            return Task::none();
        }
        if self.selection.is_some() {
            // With a selection ↑/↓ are swallowed and ←/→ move its level.
            return if columns == 0 {
                Task::none()
            } else {
                self.nudge_selection(step(columns), ctx)
            };
        }
        self.move_cursor(rows, columns, ctx)
    }

    /// Selects what the cursor is on, routed or not;
    /// nothing without a cursor.
    fn select_cursor(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some(cursor) = self.cursor else {
            return Task::none();
        };
        cursor_selection(ctx.audio().model(), cursor)
            .map_or_else(Task::none, |selection| self.select(selection, ctx))
    }

    /// Nudges the level of the selected input, output or routed cell.
    fn nudge_selection(&mut self, direction: f32, ctx: &mut RootCtx<'_>) -> Task<Message> {
        // clone: the target outlives the selection borrow.
        let target = match self.selection.clone() {
            Some(super::Selection::Input(id)) => LevelTarget::Input(id),
            Some(super::Selection::Output(id)) => LevelTarget::Output(id),
            Some(super::Selection::Cell { input, output }) => LevelTarget::Cell { input, output },
            None => return Task::none(),
        };
        self.nudge(target, direction, ctx)
    }

    /// The first arrow places the cursor on the
    /// first input's header (0, −1) whatever its direction; later arrows
    /// move it, clamped, the corner moving to column 0. The matrix then
    /// scrolls it into view at its measured size.
    fn move_cursor(&mut self, rows: i32, columns: i32, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let next = match self.cursor {
            None => (0, -1),
            Some((row, column)) => (row + rows, column + columns),
        };
        let matrix_holds_focus = ctx
            .focus()
            .focused()
            .is_some_and(|id| MatrixFocus::parse(MATRIX_FOCUS_SCOPE, id).is_some());
        let next = super::clamp_cursor(ctx.audio().model(), next);
        self.cursor = Some(next);
        self.sync_selection(ctx);
        let focus = if matrix_holds_focus {
            super::cursor_focus(ctx.audio().model(), next)
        } else {
            None
        };
        if let Some(target) = focus {
            ctx.focus_control(target);
        }
        measure_matrix()
    }
}

fn effect_action(id: &str) -> Option<(&str, usize)> {
    let rest = id.strip_prefix("audioEffect")?;
    let (action, index) = rest.split_once(':')?;
    matches!(
        action,
        "Up" | "Down" | "Toggle" | "Reset" | "Remove" | "Open" | "Chip"
    )
    .then(|| index.parse().ok().map(|index| (action, index)))?
}

fn effect_parameter(id: &str) -> Option<(usize, &'static str)> {
    let rest = id.strip_prefix("audioEffectParameter:")?;
    let (index, name) = rest.split_once(':')?;
    let name = match name {
        "lowFreqHz" => "lowFreqHz",
        "lowGainDb" => "lowGainDb",
        "lowQ" => "lowQ",
        "midFreqHz" => "midFreqHz",
        "midGainDb" => "midGainDb",
        "midQ" => "midQ",
        "highFreqHz" => "highFreqHz",
        "highGainDb" => "highGainDb",
        "highQ" => "highQ",
        "band4FreqHz" => "band4FreqHz",
        "band4GainDb" => "band4GainDb",
        "band4Q" => "band4Q",
        "band4Type" => "band4Type",
        "band5FreqHz" => "band5FreqHz",
        "band5GainDb" => "band5GainDb",
        "band5Q" => "band5Q",
        "band5Type" => "band5Type",
        "band6FreqHz" => "band6FreqHz",
        "band6GainDb" => "band6GainDb",
        "band6Q" => "band6Q",
        "band6Type" => "band6Type",
        "lowType" => "lowType",
        "midType" => "midType",
        "highType" => "highType",
        "bandCount" => "bandCount",
        "frequencyHz" => "frequencyHz",
        "q" => "q",
        "slopeDbOct" => "slopeDbOct",
        "openThresholdDbfs" => "openThresholdDbfs",
        "closeThresholdDbfs" => "closeThresholdDbfs",
        "attackMs" => "attackMs",
        "holdMs" => "holdMs",
        "releaseMs" => "releaseMs",
        "thresholdDbfs" => "thresholdDbfs",
        "ratio" => "ratio",
        "kneeDb" => "kneeDb",
        "makeupDb" => "makeupDb",
        "splitHz" => "splitHz",
        "focusHz" => "focusHz",
        _ => return None,
    };
    Some((index.parse().ok()?, name))
}

/// A ±1 direction as the level step's sign.
fn step(direction: i32) -> f32 {
    if direction < 0 { -1.0 } else { 1.0 }
}

/// Which dialogue is open, without holding its borrow (an Icon carries the
/// tile an activation names).
#[derive(Clone, Copy)]
enum Open {
    Prompt,
    Applications,
    ProfileDelete,
    ProfileLoad,
    Destructive,
    SourceSwitch,
    Icon(Option<usize>),
}

/// The output id of a compact row's focus id (`<prefix><id><suffix>`).
fn compact_output<'i>(id: &'i FocusId, suffix: &str) -> Option<&'i str> {
    let rest = id.0.strip_prefix(COMPACT_ROW_PREFIX)?;
    let output = rest.strip_suffix(suffix)?;
    (!output.is_empty() && !output.contains('/')).then_some(output)
}

fn compact_input<'i>(id: &'i FocusId, suffix: &str) -> Option<&'i str> {
    let rest = id.0.strip_prefix(super::COMPACT_INPUT_ROW_PREFIX)?;
    let input = rest.strip_suffix(suffix)?;
    (!input.is_empty() && !input.contains('/')).then_some(input)
}

fn compact_target(id: &FocusId, suffix: &str) -> Option<LevelTarget> {
    compact_output(id, suffix)
        .map(|output| LevelTarget::Output(output.to_owned()))
        .or_else(|| compact_input(id, suffix).map(|input| LevelTarget::Input(input.to_owned())))
}

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(super) use fixture_tests::{compact_focus, matrix_focus};
