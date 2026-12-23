//! Compact rows, menus and Audio Desk overlays.

use super::{
    APPLICATION_SELECT_PREFIX, APPLICATION_SELECT_WIDTH, APPLICATIONS_WIDTH,
    APPLICATIONS_WINDOW_MARGIN, Alignment, AudioDesk, ButtonVariant, COMPACT_EMPTY_HEIGHT,
    COMPACT_INPUT_ROW_PREFIX, COMPACT_NAME_WIDTH, COMPACT_ROW_HEIGHT, COMPACT_ROW_PREFIX,
    ChannelIconSpec, Column, DELETE_PROFILE_CANCEL_FOCUS, DELETE_PROFILE_CONFIRM_FOCUS,
    DIALOG_CLOSE_FOCUS, DIALOG_PADDING, Dialog, Element, Elide, FaderEvent, FocusId,
    ICON_DIALOG_HEIGHT, ICON_DIALOG_WIDTH, ICON_FOOTER_HEIGHT, ICON_HEADER_HEIGHT,
    ICON_LETTER_FOCUS, ICON_PICKER_FOCUS_SCOPE, ICON_SEARCH_FOCUS, ICON_USE_FOCUS, IconPickerGrid,
    IconSet, IconTarget, InputVm, LOAD_PROFILE_CANCEL_FOCUS, LOAD_PROFILE_DISCARD_FOCUS,
    LOAD_PROFILE_SAVE_FOCUS, Length, LevelTarget, MenuKind, Message, OmBadge, OmDialog, OmDivider,
    OmEmptyState, OmMenu, OmScrollView, OmSectionLabel, OmSelect, OmText, OmTextInput, OpenMenu,
    OutputVm, OverlayContent, OverlayEntry, PROFILE_FOCUS, PROMPT_ACCEPT_FOCUS,
    PROMPT_CANCEL_FOCUS, PROMPT_FIELD_FOCUS, PROMPT_WIDTH, Padding, Placement, Point, PromptIntent,
    Rectangle, Role, Row, SOURCE_CANCEL_FOCUS, SOURCE_CONFIRM_FOCUS, SOURCE_SWITCH_WIDTH,
    Selection, SemanticWidget, Semantics, SendPoint, Space, TextRole, ViewCtx, Wrap, XChannelIcon,
    XFaderRow, application_options, button, container, ducking_trigger_options, effect_add_options,
    focus, input_source_options, lookup, output_device_options, output_effect_options,
    profile_options, send_point_options, stack,
};
use iced::widget::{column, row};

/// The compact rows.
pub(in super::super) fn compact_rows<'a>(
    desk: &'a AudioDesk,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let vm = desk.vm();
    let gap = ctx.skin.metrics().space(10.0);
    let mut rows = Column::new()
        .width(Length::Fill)
        .push(OmSectionLabel::new("Output channels", ctx.skin).object_name("compactOutputsLabel"))
        .push(Space::new().height(gap));
    for output in &vm.outputs {
        rows = rows.push(compact_output_row(output, ctx));
    }
    if vm.outputs.is_empty() {
        rows = rows.push(
            container(
                OmText::new("No output channels", ctx.skin)
                    .color(ctx.skin.roles().text_secondary)
                    .object_name("compactEmpty"),
            )
            .width(Length::Fill)
            .center_y(COMPACT_EMPTY_HEIGHT),
        );
    }
    rows = rows
        .push(Space::new().height(gap))
        .push(OmSectionLabel::new("Input channels", ctx.skin).object_name("compactInputsLabel"))
        .push(Space::new().height(gap));
    for input in &vm.inputs {
        rows = rows.push(compact_input_row(input, ctx));
    }
    if vm.inputs.is_empty() {
        rows = rows.push(
            container(
                OmText::new("No input channels", ctx.skin)
                    .color(ctx.skin.roles().text_secondary)
                    .object_name("compactInputsEmpty"),
            )
            .width(Length::Fill)
            .center_y(COMPACT_EMPTY_HEIGHT),
        );
    }
    rows.into()
}

/// One 48 px row: the bold name (≤ 110 px) and the output's fader. The
/// row is a Tab stop without a visible ring; while it
/// has focus its fader takes ←/→ (±2 from the shown level) and Return
/// (mute) itself.
fn compact_output_row<'a>(output: &'a OutputVm, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
    compact_row(
        &output.id,
        &output.name,
        output.level,
        output.meter,
        output.muted,
        COMPACT_ROW_PREFIX,
        // clone: the message target must own the id borrowed by this row projection.
        LevelTarget::Output(output.id.clone()),
        ctx,
    )
}

fn compact_input_row<'a>(input: &'a InputVm, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
    compact_row(
        &input.id,
        &input.name,
        input.level,
        input.meter,
        input.muted,
        COMPACT_INPUT_ROW_PREFIX,
        // clone: the message target must own the id borrowed by this row projection.
        LevelTarget::Input(input.id.clone()),
        ctx,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "one projection helper shared by input and output compact rows"
)]
fn compact_row<'a>(
    id: &str,
    name: &'a str,
    level: f32,
    meter: myxstream_widgets::audio::MeterPacket,
    muted: bool,
    prefix: &str,
    target: LevelTarget,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let skin = ctx.skin;
    let row_id = FocusId(format!("{prefix}{id}"));
    let focused = ctx.focus.is_focused(&row_id);
    let object_name = match &target {
        LevelTarget::Input(_) => format!("compactInput_{id}"),
        LevelTarget::Output(_) => format!("compactOutput_{id}"),
        LevelTarget::Cell { .. } => unreachable!("compact rows are channels"),
    };
    let fader = Element::from(
        XFaderRow::new(level, meter.rms * 100.0, muted, skin)
            .meter_packet(meter)
            .focus_ids(
                FocusId(format!("{prefix}{id}/fader")),
                FocusId(format!("{prefix}{id}/mute")),
            )
            .focused(focused),
    )
    .map(move |event| match event {
        FaderEvent::Level(level) => Message::Level(target.clone(), level), // clone: every event owns its target.
        FaderEvent::MuteToggled => Message::ToggleMute(target.clone()), // clone: every event owns its target.
    });
    let line = row![
        OmText::new(name, skin)
            .bold()
            .color(skin.roles().text_heading)
            .elide(Elide::Right)
            .width(COMPACT_NAME_WIDTH),
        fader
    ]
    .spacing(skin.metrics().space(8.0))
    .height(Length::Fill)
    .align_y(Alignment::Center);
    let content = stack![
        line,
        column![Space::new().height(Length::Fill), OmDivider::new(skin)]
    ]
    .width(Length::Fill)
    .height(COMPACT_ROW_HEIGHT);
    let mut semantics = Semantics::new("Item", Role::Group);
    semantics.object_name = Some(object_name);
    semantics.name = Some(name.to_owned());
    semantics.state.active_focus = focused;
    semantics.focus = Some(row_id);
    semantics.actions.focus = true;
    semantics.actions.press = true;
    SemanticWidget::new(semantics, content).into()
}

/// An open overlay's content: a menu at its anchor, or a dialogue (an
/// `OmDialog`, which draws its own scrim) centred in the window.
pub(in super::super) fn overlay<'a>(
    desk: &'a AudioDesk,
    entry: &OverlayEntry,
    ctx: &ViewCtx<'a>,
) -> Option<OverlayContent<'a, Message>> {
    if let Some(menu) = desk.menu.as_ref().filter(|menu| menu.entry == entry.id) {
        return Some(OverlayContent::new(
            menu_view(desk, menu, ctx),
            Placement::At(Point::ORIGIN),
        ));
    }
    let open = desk.dialog.as_ref().filter(|open| open.entry == entry.id)?;
    let frame = match &open.dialog {
        Dialog::Prompt { intent, text } => prompt_view(*intent, text, ctx),
        Dialog::Applications { provisional } => applications_view(provisional.as_deref(), ctx),
        Dialog::ProfileDelete { name, .. } => profile_delete_view(name, ctx),
        Dialog::ProfileLoad(load) => profile_load_view(load, ctx),
        Dialog::Destructive(action) => destructive_view(action, ctx),
        Dialog::SourceSwitch {
            channel_name, apps, ..
        } => source_switch_view(channel_name, apps, ctx),
        Dialog::Icon { target, picker } => icon_view(desk, target, picker, ctx),
    };
    Some(OverlayContent::new(frame, Placement::Centered))
}

/// `OmMenu` for a select: arrows, Home/End,
/// type-ahead and the selected marker are the menu's own.
#[expect(
    clippy::too_many_lines,
    reason = "the closed select-kind table keeps each menu's rows and owner together"
)]
fn menu_view<'a>(
    desk: &'a AudioDesk,
    menu: &'a OpenMenu,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let model = ctx.audio.model();
    let (rows, selected, owner, name, object) = match &menu.kind {
        MenuKind::Profile => (
            OmSelect::<Message>::menu_rows(&profile_options(desk.vm()))
                .into_iter()
                .map(|row| {
                    let object = format!("audioProfileChoice:{}", row.value);
                    row.object_name(object)
                })
                .collect::<Vec<_>>(),
            desk.vm().active_profile.clone(), // clone: the popup owns its selected profile value.
            focus(PROFILE_FOCUS),
            "Mixer profile",
            "audioProfileMenu",
        ),
        MenuKind::Application(app) => (
            OmSelect::<Message>::menu_rows(&application_options(model, desk.provisional())),
            lookup::channel_for(model, app).to_owned(),
            FocusId(format!("{APPLICATION_SELECT_PREFIX}{app}")),
            "Application channel",
            "audioApplicationMenu",
        ),
        MenuKind::InputSource => {
            let current = match desk.selection() {
                Some(Selection::Input(id)) => model
                    .channels
                    .iter()
                    .find(|row| row.id.as_str() == id)
                    .map_or("", |row| row.source_node.as_str()),
                _ => "",
            };
            (
                OmSelect::<Message>::menu_rows(&input_source_options(model, current)),
                current.to_owned(),
                focus("audioInputSource"),
                "Source",
                "audioInputSourceMenu",
            )
        }
        MenuKind::OutputDevice => {
            let current = match desk.selection() {
                Some(Selection::Output(id)) => model
                    .mixes
                    .iter()
                    .find(|row| row.id.as_str() == id)
                    .map_or("", |row| row.desired_output.as_str()),
                _ => "",
            };
            (
                OmSelect::<Message>::menu_rows(&output_device_options(model)),
                current.to_owned(),
                focus("audioOutputDevice"),
                "Device",
                "audioOutputDeviceMenu",
            )
        }
        MenuKind::CellSendPoint => {
            let current = match desk.selection() {
                Some(Selection::Cell { input, output }) => model
                    .routes
                    .iter()
                    .find(|row| row.channel_id.as_str() == input && row.mix_id.as_str() == output)
                    .map_or("post", |row| match row.send_point {
                        SendPoint::Pre => "pre",
                        SendPoint::Post => "post",
                    }),
                _ => "post",
            };
            (
                OmSelect::<Message>::menu_rows(&send_point_options()),
                current.to_owned(),
                focus("audioCellSendPoint"),
                "Send point",
                "audioCellSendPointMenu",
            )
        }
        MenuKind::EffectAdd => {
            let rows = match desk.selection() {
                Some(Selection::Input(id)) => model
                    .channels
                    .iter()
                    .find(|row| row.id.as_str() == id)
                    .map_or_else(Vec::new, |channel| desk.effect_rows(channel)),
                _ => Vec::new(),
            };
            (
                OmSelect::<Message>::menu_rows(&effect_add_options(&rows)),
                desk.add_effect_kind(&rows)
                    .map_or_else(String::new, |kind| kind.as_str().to_owned()),
                focus("audioEffectAdd"),
                "Effect type",
                "audioEffectAddMenu",
            )
        }
        MenuKind::OutputEffectAdd => {
            let output = desk.selection().and_then(|selection| match selection {
                Selection::Output(id) => model.mixes.iter().find(|row| row.id.as_str() == id),
                Selection::Input(_) | Selection::Cell { .. } => None,
            });
            let limiter = output.is_some_and(|row| row.limiter.is_some());
            let loudness = output.is_some_and(|row| row.loudness.is_some());
            (
                OmSelect::<Message>::menu_rows(&output_effect_options(limiter, loudness)),
                desk.add_output_effect(limiter, loudness)
                    .map_or_else(String::new, |kind| kind.as_str().to_owned()),
                focus("audioOutputEffectAdd"),
                "Effect type",
                "audioOutputEffectAddMenu",
            )
        }
        MenuKind::DuckingTrigger => {
            let (selected_input, current) = match desk.selection() {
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
                OmSelect::<Message>::menu_rows(&ducking_trigger_options(model, selected_input)),
                current.to_owned(),
                focus("audioDuckingTrigger"),
                "Trigger",
                "audioDuckingTriggerMenu",
            )
        }
    };
    OmMenu::new(
        rows,
        &menu.state,
        ctx.skin,
        Rectangle::new(Point::ORIGIN, ctx.window_size),
    )
    .owner(owner)
    .anchor(menu.anchor)
    .width(OmSelect::<Message>::menu_width(menu.anchor))
    .selected_value(selected)
    .accessible_name(name)
    .object_name(object)
    .on_event(Message::Menu)
    .into()
}

/// A sheet: an `OmDialog` whose body is the sheet's column 18 px in
/// with 14 px spacing: the `XPanelHeading` (14 px bold
/// title, meta on the right), the body, and the right-aligned buttons.
/// Its height is its content's plus the padding,
/// capped at `max_height`. `OmDialog.title`, the accessible name, stays
/// "Dialog": none of these sheets sets one.
struct Sheet<'a> {
    component_type: &'static str,
    object: &'static str,
    title: &'a str,
    meta: Option<String>,
    body: Element<'a, Message>,
    buttons: Element<'a, Message>,
    width: f32,
    max_height: Option<f32>,
}

fn sheet<'a>(sheet: Sheet<'a>, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
    let skin = ctx.skin;
    let content = Column::new()
        .spacing(skin.metrics().space(14.0))
        .width(Length::Fill)
        .push(panel_heading(sheet.title, sheet.meta, ctx))
        .push(sheet.body)
        .push(container(sheet.buttons).align_right(Length::Fill));
    let content: Element<'a, Message> = match sheet.max_height {
        Some(max_height) => container(content)
            .max_height((max_height - 2.0 * DIALOG_PADDING).max(0.0))
            .into(),
        None => content.into(),
    };
    OmDialog::new(content, skin)
        .component_type(sheet.component_type)
        .object_name(sheet.object)
        .width(sheet.width)
        .padding(DIALOG_PADDING)
        // Escape is the overlay host's (the entry dismisses on Escape and
        // the root returns focus to the opener); the sheet keeps the
        // scrim click.
        .dismiss_on_escape(false)
        .on_dismiss(|_| Message::CloseDialog)
        .into()
}

/// `XPanelHeading`: the title and, on the right, its meta line.
fn panel_heading<'a>(
    title: &'a str,
    meta: Option<String>,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let skin = ctx.skin;
    let roles = skin.roles();
    let mut line = Row::new()
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .push(
            OmText::new(title, skin)
                .role(TextRole::Title)
                .bold()
                .color(roles.text_heading)
                .object_name("panelTitle")
                .width(Length::Fill),
        );
    if let Some(meta) = meta {
        line = line.push(
            OmText::new(meta, skin)
                .color(roles.text_secondary)
                .object_name("panelMeta"),
        );
    }
    let mut semantics = Semantics::new("XPanelHeading", Role::Group);
    semantics.name = Some(title.to_owned());
    semantics.state.title = Some(title.to_owned());
    SemanticWidget::new(semantics, line).into()
}

/// The name prompt: the field takes the
/// initial focus; Return or the affirmative accepts a trimmed, non-empty
/// name; the affirmative is disabled while the field is blank.
fn prompt_view<'a>(intent: PromptIntent, text: &'a str, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
    let skin = ctx.skin;
    let (title, explanation, placeholder, affirmative) = match intent {
        PromptIntent::Input => (
            "New input channel",
            "An input channel is a fader with its own sends to every output.",
            "Music",
            "Create",
        ),
        PromptIntent::Output => (
            "New output channel",
            "An output channel is a virtual sink other applications can capture, optionally attached to a real device.",
            "Stream",
            "Create",
        ),
        PromptIntent::Profile => (
            "Save mixer profile as",
            "Stores the whole mixer - channels, sends, routing and effects - under a name.",
            "Streaming",
            "Save",
        ),
    };
    let field_id = focus(PROMPT_FIELD_FOCUS);
    let field = OmTextInput::new(text, skin)
        .placeholder(placeholder)
        .accessible_name(title)
        .object_name("audioPromptName")
        .focus(field_id.clone(), ctx.focus.is_focused(&field_id)) // clone: the field owns the id still used for the ring.
        .ring_visible(ctx.focus.shows_ring(&field_id))
        .width(Length::Fill)
        .on_edit(Message::PromptEdited)
        .on_accept(|_| Message::PromptAccept);
    sheet(
        Sheet {
            component_type: "XPromptDialog",
            object: "audioNamePrompt",
            title,
            meta: None,
            body: column![
                OmText::new(explanation, skin)
                    .wrap(Wrap::Word)
                    .color(skin.roles().text_secondary)
                    .width(Length::Fill),
                field
            ]
            .spacing(skin.metrics().space(14.0))
            .into(),
            buttons: row![
                button(
                    "Cancel",
                    PROMPT_CANCEL_FOCUS,
                    Message::CloseDialog,
                    true,
                    ButtonVariant::Outline,
                    ctx
                ),
                button(
                    affirmative,
                    PROMPT_ACCEPT_FOCUS,
                    Message::PromptAccept,
                    !text.trim().is_empty(),
                    ButtonVariant::Primary,
                    ctx
                )
            ]
            .spacing(skin.metrics().space(8.0))
            .into(),
            width: PROMPT_WIDTH,
            max_height: None,
        },
        ctx,
    )
}

/// Profile deletion is destructive and always
/// passes through this confirmation; the toolbar button and accelerator
/// share the same message path.
fn profile_delete_view<'a>(name: &'a str, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
    let skin = ctx.skin;
    sheet(
        Sheet {
            component_type: "OmDialog",
            object: "audioProfileDeleteDialog",
            title: "Delete mixer profile?",
            meta: None,
            body: OmText::new(format!("Delete “{name}”? This cannot be undone."), skin)
                .wrap(Wrap::Word)
                .color(skin.roles().text_secondary)
                .width(Length::Fill)
                .into(),
            buttons: row![
                button(
                    "Cancel",
                    DELETE_PROFILE_CANCEL_FOCUS,
                    Message::CloseDialog,
                    true,
                    ButtonVariant::Outline,
                    ctx
                ),
                button(
                    "Delete",
                    DELETE_PROFILE_CONFIRM_FOCUS,
                    Message::ConfirmDeleteProfile,
                    true,
                    ButtonVariant::Danger,
                    ctx
                )
            ]
            .spacing(skin.metrics().space(8.0))
            .into(),
            width: PROMPT_WIDTH,
            max_height: None,
        },
        ctx,
    )
}

/// A dirty active profile asks before another
/// profile replaces the mixer. Save is primary and initially focused;
/// Discard is separated on the leading side of the footer.
fn profile_load_view<'a>(
    load: &'a super::super::ProfileLoad,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let skin = ctx.skin;
    let model = ctx.audio.model();
    let active_name = model
        .profiles
        .iter()
        .find(|profile| profile.id == load.active_id)
        .map_or(load.active_id.as_str(), |profile| profile.name.as_str());
    let chosen_name = model
        .profiles
        .iter()
        .find(|profile| profile.id == load.chosen_id)
        .map_or(load.chosen_id.as_str(), |profile| profile.name.as_str());
    let leading = Some(
        button(
            "Discard",
            LOAD_PROFILE_DISCARD_FOCUS,
            Message::ConfirmProfileLoadDiscard,
            true,
            ButtonVariant::Outline,
            ctx,
        )
        .into(),
    );
    let actions = [
        button(
            "Cancel",
            LOAD_PROFILE_CANCEL_FOCUS,
            Message::CloseDialog,
            true,
            ButtonVariant::Outline,
            ctx,
        )
        .into(),
        button(
            "Save",
            LOAD_PROFILE_SAVE_FOCUS,
            Message::ConfirmProfileLoadSave,
            true,
            ButtonVariant::Primary,
            ctx,
        )
        .into(),
    ];
    let title = format!("Save changes to “{active_name}”?");
    let body = format!(
        "“{active_name}” has changes that are not saved. Loading “{chosen_name}” replaces the whole mixer."
    );
    let footer = OmDialog::standard_footer_split(leading, actions, skin);
    let content = Column::new()
        .spacing(skin.metrics().space(14.0))
        .width(Length::Fill)
        .push(panel_heading_owned(title, ctx))
        .push(
            OmText::new(body, skin)
                .wrap(Wrap::Word)
                .color(skin.roles().text_secondary)
                .width(Length::Fill)
                .object_name("audioProfileLoadBody"),
        );
    OmDialog::new(content, skin)
        .component_type("OmDialog")
        .object_name("audioProfileLoadDialog")
        .width(PROMPT_WIDTH)
        .padding(DIALOG_PADDING)
        .footer(footer)
        .dismiss_on_escape(false)
        .on_dismiss(|_| Message::CloseDialog)
        .into()
}

fn panel_heading_owned<'a>(title: String, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
    let skin = ctx.skin;
    let roles = skin.roles();
    let mut semantics = Semantics::new("XPanelHeading", Role::Group);
    semantics.name = Some(title.clone()); // clone: the heading and its semantics each own the generated title.
    semantics.state.title = Some(title.clone()); // clone: the title state is independent of the accessible name.
    let line = Row::new()
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .push(
            OmText::new(title, skin)
                .role(TextRole::Title)
                .bold()
                .color(roles.text_heading)
                .object_name("panelTitle")
                .width(Length::Fill),
        );
    SemanticWidget::new(semantics, line).into()
}

/// Non-undoable Audio Desk removals use the
/// profile-delete confirmation primitive, with Cancel as the safe focus.
fn destructive_view<'a>(
    action: &'a super::super::DestructiveAction,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let skin = ctx.skin;
    let (title, body, affirmative) = match action {
        super::super::DestructiveAction::Unroute {
            input_name,
            output_name,
            ..
        } => (
            "Unroute mix channel?",
            format!(
                "Unroute “{input_name} → {output_name}”? This discards its send level, balance, send point, and ducking. This cannot be undone."
            ),
            "Unroute",
        ),
        super::super::DestructiveAction::DeleteInput { name, .. } => (
            "Delete input channel?",
            format!(
                "Delete “{name}”? Its routes, sends, effects, and application pins will also be deleted. This cannot be undone."
            ),
            "Delete input",
        ),
        super::super::DestructiveAction::DeleteOutput { name, .. } => (
            "Delete output channel?",
            format!(
                "Delete “{name}”? Its routes and sends will also be deleted. This cannot be undone."
            ),
            "Delete output",
        ),
        super::super::DestructiveAction::UnbindDucking {
            input_name,
            output_name,
            ..
        } => (
            "Unbind ducking?",
            format!(
                "Unbind ducking from “{input_name} → {output_name}”? Its trigger and envelope settings will be deleted. This cannot be undone."
            ),
            "Unbind",
        ),
        super::super::DestructiveAction::UnpinApplication {
            app, input_name, ..
        } => (
            "Unpin application?",
            format!(
                "Unpin “{app}” from “{input_name}”? Its audio will return to the System channel."
            ),
            "Unpin",
        ),
        super::super::DestructiveAction::RemoveLimiter { output_name, .. } => (
            "Remove peak limiter?",
            format!(
                "Remove the peak limiter from “{output_name}”? Its settings will be deleted. This cannot be undone."
            ),
            "Remove limiter",
        ),
        super::super::DestructiveAction::RemoveLoudness { output_name, .. } => (
            "Remove loudness processing?",
            format!(
                "Remove loudness processing from “{output_name}”? Its settings will be deleted. This cannot be undone."
            ),
            "Remove loudness",
        ),
    };
    sheet(
        Sheet {
            component_type: "OmDialog",
            object: action.object_name(),
            title,
            meta: None,
            body: OmText::new(body, skin)
                .wrap(Wrap::Word)
                .color(skin.roles().text_secondary)
                .width(Length::Fill)
                .into(),
            buttons: row![
                button(
                    "Cancel",
                    super::super::DESTRUCTIVE_CANCEL_FOCUS,
                    Message::CloseDialog,
                    true,
                    ButtonVariant::Outline,
                    ctx
                ),
                button(
                    affirmative,
                    super::super::DESTRUCTIVE_CONFIRM_FOCUS,
                    Message::ConfirmDestructive,
                    true,
                    ButtonVariant::Danger,
                    ctx
                )
            ]
            .spacing(skin.metrics().space(8.0))
            .into(),
            width: PROMPT_WIDTH,
            max_height: None,
        },
        ctx,
    )
}

/// Applications: a select per playing
/// stream, assigning at once; "Nothing is playing" when none. The
/// provisional input is offered in every select while the sheet is open;
/// a row pinned to it carries the non-interactive
/// **Switching source** badge.
fn applications_view<'a>(provisional: Option<&'a str>, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
    let skin = ctx.skin;
    let model = ctx.audio.model();
    let mut rows = Column::new().spacing(skin.metrics().space(8.0));
    if model.streams.is_empty() {
        rows = rows.push(
            OmEmptyState::new("Nothing is playing", skin)
                .description("Start an application that plays audio and it appears here.")
                .object_name("applicationsEmpty"),
        );
    }
    for stream in &model.streams {
        let app = stream.app.as_str();
        let value = lookup::channel_for(model, app);
        let select_id = FocusId(format!("{APPLICATION_SELECT_PREFIX}{app}"));
        let open_app = app.to_owned();
        let select = OmSelect::new(application_options(model, provisional), value, skin)
            .app(true)
            .width(APPLICATION_SELECT_WIDTH)
            // The stream name labels the select for assistive technology.
            .accessible_name(stream.name.as_str())
            .object_name(select_id.0.clone()) // clone: the node reports the id it also focuses.
            .focus(select_id.clone(), ctx.focus.is_focused(&select_id)) // clone: the widget and the ring query each take the id.
            .ring_visible(ctx.focus.shows_ring(&select_id))
            .on_focus(Message::Focus(select_id))
            .on_open(move |bounds| Message::OpenApplicationSelect {
                app: open_app.clone(), // clone: each open event owns the stream key.
                bounds,
            })
            .on_close(Message::Menu(myxstream_widgets::om::MenuEvent::Close));
        let name = if stream.name.as_str().is_empty() {
            app
        } else {
            stream.name.as_str()
        };
        let mut line = Row::new()
            .spacing(skin.metrics().space(12.0))
            .align_y(Alignment::Center)
            .push(
                OmText::new(name, skin)
                    .elide(Elide::Right)
                    .width(Length::Fill),
            );
        if provisional.is_some_and(|input| !value.is_empty() && input == value) {
            line = line.push(OmBadge::new("Switching source", skin));
        }
        rows = rows.push(line.push(select));
    }
    let count = model.streams.len();
    let playing = if count == 1 {
        "1 playing".to_owned()
    } else {
        format!("{count} playing")
    };
    sheet(
        Sheet {
            component_type: "XApplicationsDialog",
            object: "audioApplicationsDialog",
            title: "Applications",
            meta: Some(playing),
            body: column![
                OmText::new(
                    "Assign a playing application to an input channel. The pin persists across launches.",
                    skin
                )
                .wrap(Wrap::Word)
                .color(skin.roles().text_secondary)
                .width(Length::Fill),
                OmScrollView::new(rows, skin)
                    .focus_reveal_id("audioApplicationsScroll")
                    .height(Length::Shrink)
            ]
            .spacing(skin.metrics().space(14.0))
            .into(),
            buttons: button(
                "Close",
                DIALOG_CLOSE_FOCUS,
                Message::CloseDialog,
                true,
                ButtonVariant::Outline,
                ctx,
            )
            .into(),
            width: APPLICATIONS_WIDTH,
            max_height: Some((ctx.window_size.height - APPLICATIONS_WINDOW_MARGIN).max(0.0)),
        },
        ctx,
    )
}

/// "Switch to device?": Cancel first and focused.
fn source_switch_view<'a>(
    channel: &'a str,
    apps: &'a [String],
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let skin = ctx.skin;
    let count = apps.len();
    let noun = if count == 1 {
        "application"
    } else {
        "applications"
    };
    let body = format!(
        "Switching {channel} to a device unassigns {count} {noun} ({}). Their audio returns to the System channel.",
        apps.join(", ")
    );
    sheet(
        Sheet {
            component_type: "OmDialog",
            object: "audioSourceSwitchDialog",
            title: "Switch to device?",
            meta: None,
            body: OmText::new(body, skin)
                .wrap(Wrap::Word)
                .color(skin.roles().text_secondary)
                .width(Length::Fill)
                .into(),
            buttons: row![
                button(
                    "Cancel",
                    SOURCE_CANCEL_FOCUS,
                    Message::CloseDialog,
                    true,
                    ButtonVariant::Outline,
                    ctx
                ),
                button(
                    "Switch to device",
                    SOURCE_CONFIRM_FOCUS,
                    Message::ConfirmSource,
                    true,
                    ButtonVariant::Primary,
                    ctx
                )
            ]
            .spacing(skin.metrics().space(8.0))
            .into(),
            width: SOURCE_SWITCH_WIDTH,
            max_height: None,
        },
        ctx,
    )
}

/// The icon library: header with the channel's
/// name and "Escape closes", the search field (initial focus; Return
/// applies or keeps the letter), the grid, and the footer preview square,
/// the "Current · … Selected · …" line and Use letter / Use icon.
fn icon_view<'a>(
    desk: &'a AudioDesk,
    target: &'a IconTarget,
    picker: &'a myxstream_widgets::audio::IconPickerState,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let skin = ctx.skin;
    let vm = desk.vm();
    let (set, name, role, letter) = match target {
        IconTarget::Input(id) => vm.inputs.iter().find(|row| row.id == *id).map_or(
            (IconSet::Channel, "", "textBody", "?"),
            |row| {
                (
                    IconSet::Channel,
                    row.name.as_str(),
                    row.colour.as_str(),
                    row.letter.as_str(),
                )
            },
        ),
        IconTarget::Output(id) => vm.outputs.iter().find(|row| row.id == *id).map_or(
            (IconSet::Device, "", "textBody", "?"),
            |row| {
                (
                    IconSet::Device,
                    row.name.as_str(),
                    row.icon_colour.as_str(),
                    row.letter.as_str(),
                )
            },
        ),
    };
    let field_id = focus(ICON_SEARCH_FOCUS);
    let search = OmTextInput::new(picker.query(), skin)
        .placeholder("Search icons…")
        .quiet(true)
        .app_inset()
        .accessible_name("Search icons")
        .object_name("audioIconSearch")
        .focus(field_id.clone(), ctx.focus.is_focused(&field_id)) // clone: the field owns the id still used for the ring.
        .ring_visible(ctx.focus.shows_ring(&field_id))
        .width(Length::Fill)
        .on_edit(Message::IconSearch)
        .on_accept(|_| Message::IconReturn);
    // A tile focused by Tab or assistive technology takes Return/Space and
    // the arrows itself.
    let focused_tile = ctx
        .focus
        .focused()
        .and_then(|id| picker.tile_for_focus(ICON_PICKER_FOCUS_SCOPE, id));
    let grid = IconPickerGrid::new(picker, role, skin, &desk.icons)
        .focus_scope(ICON_PICKER_FOCUS_SCOPE)
        .focused_tile(focused_tile)
        .into_element()
        .map(Message::IconGrid);
    // The header region (89 px): the title, the
    // channel's name and "Escape closes" on one line, the search below.
    let roles = skin.roles();
    let header = column![
        row![
            OmText::new("Icon library", skin)
                .role(TextRole::Title)
                .bold()
                .color(roles.text_heading),
            OmText::new(name, skin)
                .color(roles.text_secondary)
                .elide(Elide::Right)
                .width(Length::Fill),
            OmText::new("Escape closes", skin).color(roles.text_secondary),
        ]
        .spacing(skin.metrics().space(16.0))
        .align_y(Alignment::Center),
        search,
    ]
    .spacing(skin.metrics().space(12.0));
    let header = container(header)
        .padding(
            Padding::ZERO
                .top(skin.metrics().space(12.0))
                .left(DIALOG_PADDING)
                .right(DIALOG_PADDING),
        )
        .height(ICON_HEADER_HEIGHT)
        .width(Length::Fill);
    let footer = container(icon_footer(desk, picker, (set, role, letter), ctx))
        .padding(
            Padding::ZERO
                .left(DIALOG_PADDING)
                .right(skin.metrics().space(12.0)),
        )
        .center_y(ICON_FOOTER_HEIGHT)
        .width(Length::Fill);
    OmDialog::new(
        OmScrollView::new(grid, skin)
            .persistent_bars(true)
            .focus_reveal_id("audioIconScroller")
            .height(Length::Fill),
        skin,
    )
    .component_type("XIconPicker")
    .object_name("audioIconPicker")
    .title("Icon library")
    .width(ICON_DIALOG_WIDTH)
    .height(ICON_DIALOG_HEIGHT)
    .header(header)
    .footer(footer)
    // No dismissal on an outside click; Escape is the overlay host's.
    .dismiss_on_outside(false)
    .dismiss_on_escape(false)
    .on_dismiss(|_| Message::CloseDialog)
    .into()
}

/// The icon library's footer: the preview
/// square of the highlighted icon (else the current one), the
/// "Current · … Selected · …" line, Use letter and Use icon.
fn icon_footer<'a>(
    desk: &'a AudioDesk,
    picker: &'a myxstream_widgets::audio::IconPickerState,
    (set, role, letter): (IconSet, &'a str, &'a str),
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let skin = ctx.skin;
    let preview = XChannelIcon::new(
        ChannelIconSpec {
            set,
            icon: picker.preview_icon(),
            role,
            letter,
        },
        skin,
        &desk.icons,
    )
    .interactive(false)
    .object_name("audioIconPreview")
    .into_element()
    .map(|_| Message::Swallow);
    row![
        preview,
        OmText::new(picker.footer(), skin)
            .color(skin.roles().text_secondary)
            .elide(Elide::Right)
            .width(Length::Fill)
            .object_name("audioIconSelected"),
        button(
            "Use letter",
            ICON_LETTER_FOCUS,
            Message::IconUseLetter,
            true,
            ButtonVariant::Secondary,
            ctx
        )
        .compact(true),
        button(
            "Use icon",
            ICON_USE_FOCUS,
            Message::IconUseSelected,
            picker.can_use_icon(),
            ButtonVariant::Primary,
            ctx
        )
        .compact(true)
    ]
    .spacing(skin.metrics().space(8.0))
    .align_y(Alignment::Center)
    .width(Length::Fill)
    .into()
}
