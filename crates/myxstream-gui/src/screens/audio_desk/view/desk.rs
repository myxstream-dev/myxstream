//! Audio Desk toolbar, selectors and matrix area.

use super::{
    ADD_INPUT_FOCUS, ADD_OUTPUT_FOCUS, APPLICATIONS_FOCUS, Alignment, AudioDesk, AudioDeskVm,
    AudioModel, ButtonVariant, DELETE_PROFILE_FOCUS, DESK_FOCUS, Element, FRAME_INSET,
    INSPECTOR_RAIL_WIDTH, Length, MATRIX_MARGIN, MenuKind, Message, OmButton, OmSectionLabel,
    OmSelect, OmText, PROFILE_FOCUS, PROFILE_LABEL_MIN_WIDTH, Padding, PromptIntent, Role, Row,
    SAVE_AS_FOCUS, SAVE_FOCUS, SelectOption, SemanticWidget, Semantics, Space, TOOLBAR_INSET_X,
    TOOLBAR_INSET_Y, TOOLBAR_ONE_ROW_MIN_WIDTH, ViewCtx, container, focus, inspector, lookup,
    matrix, mouse, mouse_area, space, stack,
};
use iced::widget::{column, row};
use myxstream_widgets::om::OmSurface;
use myxstream_widgets::theme::Skin;

fn surface<'a>(content: impl Into<Element<'a, Message>>, skin: &Skin) -> Element<'a, Message> {
    OmSurface::new(content, skin).into()
}

fn toolbar_surface<'a>(bar: Element<'a, Message>, skin: &Skin) -> Element<'a, Message> {
    surface(
        semantic(
            "XAudioToolbar",
            "audioToolbar",
            Role::Group,
            container(bar).padding(
                Padding::ZERO
                    .top(TOOLBAR_INSET_Y)
                    .bottom(TOOLBAR_INSET_Y)
                    .left(TOOLBAR_INSET_X)
                    .right(TOOLBAR_INSET_X),
            ),
        ),
        skin,
    )
}

/// The desk body: its root is the `audioDesk` focus anchor whose Return
/// selects what the cursor is on. It has no visible focus treatment, so it
/// is a programmatic anchor and not a Tab stop, which would put an
/// invisible stop after Settings.
pub(in super::super) fn desk<'a>(desk: &'a AudioDesk, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
    // Keep the framed matrix and inspector out of the footer gutter. Without
    // this shared bottom inset their side borders leave two vertical stubs
    // touching the footer rule.
    let workbench = surface(
        container(area(desk, ctx))
            .padding(Padding::ZERO.bottom(MATRIX_MARGIN))
            .width(Length::Fill)
            .height(Length::Fill),
        ctx.skin,
    );
    let content = column![toolbar(desk, ctx), workbench]
        .width(Length::Fill)
        .height(Length::Fill);
    let id = focus(DESK_FOCUS);
    let mut semantics = Semantics::new("XAudioDesk", Role::Group);
    semantics.object_name = Some(DESK_FOCUS.to_owned());
    semantics.state.active_focus = ctx.focus.is_focused(&id);
    semantics.focus = Some(id);
    semantics.actions.focus = false;
    SemanticWidget::new(semantics, content).into()
}

/// The desk's width: the window less the 2 px frame on each side.
fn desk_width(ctx: &ViewCtx<'_>) -> f32 {
    (ctx.window_size.width - 2.0 * FRAME_INSET).max(0.0)
}

pub(super) fn button<'a>(
    label: &'a str,
    id: &str,
    message: Message,
    enabled: bool,
    variant: ButtonVariant,
    ctx: &ViewCtx<'a>,
) -> OmButton<'a, Message> {
    let focus_id = focus(id);
    OmButton::new(label, ctx.skin)
        .variant(variant)
        .app(true)
        .enabled_action(enabled)
        .accessible_name(label)
        .object_name(id)
        .focus(focus_id.clone(), ctx.focus.is_focused(&focus_id)) // clone: the widget owns the id still used for the ring.
        .ring_visible(ctx.focus.shows_ring(&focus_id))
        .on_press(message)
}

pub(super) fn semantic<'a>(
    component_type: &'static str,
    object: &str,
    role: Role,
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    let mut semantics = Semantics::new(component_type, role);
    semantics.object_name = Some(object.to_owned());
    SemanticWidget::new(semantics, content).into()
}

/// The toolbar: Mixer profile, Save, Save As,
/// Delete and the busy label; Applications, + Input and + Output at the
/// right. Variants: outline, outline, danger; outline, primary, primary.
fn toolbar<'a>(desk: &'a AudioDesk, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
    let vm = desk.vm();
    let skin = ctx.skin;
    let has_active = !vm.active_profile.is_empty();
    let select = profile_select(desk, ctx);
    // The profile group (spacing 12), the profile actions (6) and
    // the channel actions (8) with 8 between groups.
    let mut group = Row::new()
        .spacing(skin.metrics().space(12.0))
        .align_y(Alignment::Center);
    if desk_width(ctx) >= PROFILE_LABEL_MIN_WIDTH {
        group = group.push(OmSectionLabel::new("Mixer profile", skin));
    }
    group = group.push(select);
    let mut actions = Row::new()
        .spacing(skin.metrics().space(6.0))
        .align_y(Alignment::Center)
        .push(button(
            "Save",
            SAVE_FOCUS,
            Message::SaveProfile,
            has_active,
            ButtonVariant::Outline,
            ctx,
        ))
        .push(button(
            "Save As",
            SAVE_AS_FOCUS,
            Message::OpenPrompt(PromptIntent::Profile),
            true,
            ButtonVariant::Outline,
            ctx,
        ))
        .push(button(
            "Delete",
            DELETE_PROFILE_FOCUS,
            Message::DeleteProfile,
            has_active && vm.profiles.len() > 1,
            ButtonVariant::Danger,
            ctx,
        ));
    if let Some(busy) = desk.busy {
        actions = actions.push(
            OmText::new(busy.label(), skin)
                .color(skin.roles().text_secondary)
                .object_name("mixerProfileOperation"),
        );
    }
    let channels = Row::new()
        .spacing(skin.metrics().space(8.0))
        .align_y(Alignment::Center)
        .push(button(
            "Applications",
            APPLICATIONS_FOCUS,
            Message::OpenApplications,
            true,
            ButtonVariant::Outline,
            ctx,
        ))
        .push(button(
            "+ Input",
            ADD_INPUT_FOCUS,
            Message::OpenPrompt(PromptIntent::Input),
            true,
            ButtonVariant::Primary,
            ctx,
        ))
        .push(button(
            "+ Output",
            ADD_OUTPUT_FOCUS,
            Message::OpenPrompt(PromptIntent::Output),
            true,
            ButtonVariant::Primary,
            ctx,
        ));
    let gap = skin.metrics().space(8.0);
    let bar: Element<'_, Message> = if desk_width(ctx) < TOOLBAR_ONE_ROW_MIN_WIDTH {
        column![
            row![group, actions].spacing(gap).align_y(Alignment::Center),
            row![space().width(Length::Fill), channels].align_y(Alignment::Center),
        ]
        .spacing(gap)
        .into()
    } else {
        row![group, actions, space().width(Length::Fill), channels]
            .spacing(gap)
            .align_y(Alignment::Center)
            .into()
    };
    toolbar_surface(bar, skin)
}

/// The "Mixer profile" select: its menu is the desk's `OmMenu`.
fn profile_select<'a>(desk: &'a AudioDesk, ctx: &ViewCtx<'a>) -> OmSelect<'a, Message> {
    let vm = desk.vm();
    let profile_id = focus(PROFILE_FOCUS);
    OmSelect::new(profile_options(vm), vm.active_profile.as_str(), ctx.skin)
        .app(true)
        .accessible_name("Mixer profile")
        .object_name(PROFILE_FOCUS)
        .open(
            desk.menu
                .as_ref()
                .is_some_and(|menu| menu.kind == MenuKind::Profile),
        )
        .focus(profile_id.clone(), ctx.focus.is_focused(&profile_id)) // clone: the widget and the ring query each take the id.
        .ring_visible(ctx.focus.shows_ring(&profile_id))
        .on_focus(Message::Focus(profile_id))
        .on_open(Message::OpenProfiles)
        .on_close(Message::Menu(myxstream_widgets::om::MenuEvent::Close))
}

/// The profile select's options (`mixerProfiles`).
pub(in super::super) fn profile_options(vm: &AudioDeskVm) -> Vec<SelectOption<'_>> {
    vm.profiles
        .iter()
        .map(|profile| SelectOption::new(profile.value.as_str(), profile.label.as_str()))
        .collect()
}

/// The channel options: "System ·
/// unpinned", then every non-System input without a device source, or
/// the provisional one.
pub(in super::super) fn application_options(
    model: &AudioModel,
    provisional: Option<&str>,
) -> Vec<SelectOption<'static>> {
    let mut options = vec![SelectOption::new(
        String::new(),
        "System · unpinned".to_owned(),
    )];
    options.extend(
        lookup::inputs(model)
            .filter(|channel| {
                channel.id.as_str() != "system"
                    && (channel.source_node.as_str().is_empty()
                        || provisional == Some(channel.id.as_str()))
            })
            .map(|channel| {
                SelectOption::new(
                    channel.id.as_str().to_owned(),
                    channel.name.as_str().to_owned(),
                )
            }),
    );
    options
}

/// The input sources plus the unavailable current node. The empty value is the provisional
/// application-assignment flow.
pub(in super::super) fn input_source_options(
    model: &AudioModel,
    current: &str,
) -> Vec<SelectOption<'static>> {
    let mut options = vec![SelectOption::new(String::new(), "Application assignment")];
    options.extend(model.inputs.iter().map(|source| {
        SelectOption::new(
            source.name.as_str().to_owned(),
            source.description.as_str().to_owned(),
        )
    }));
    if !current.is_empty()
        && !model
            .inputs
            .iter()
            .any(|source| source.name.as_str() == current)
    {
        options.push(SelectOption::new(
            current.to_owned(),
            format!("Unavailable · {current}"),
        ));
    }
    options
}

/// The virtual output followed by every physical output. The explicit empty
/// value of the virtual row establishes the unbind contract.
pub(in super::super) fn output_device_options(model: &AudioModel) -> Vec<SelectOption<'static>> {
    std::iter::once(SelectOption::new("", "Virtual only"))
        .chain(model.outputs.iter().map(|device| {
            SelectOption::new(
                device.name.as_str().to_owned(),
                device.description.as_str().to_owned(),
            )
        }))
        .collect()
}

/// The unused effect kinds, in the fixed insertion order.
pub(in super::super) fn effect_add_options(
    rows: &[crate::vm::effects::EffectRow],
) -> Vec<SelectOption<'static>> {
    crate::vm::effects::KINDS
        .into_iter()
        .filter(|kind| !rows.iter().any(|row| row.kind == *kind))
        .map(|kind| {
            SelectOption::new(
                kind.as_str().to_owned(),
                crate::vm::effects::name(kind).to_owned(),
            )
        })
        .collect()
}

pub(in super::super) fn ducking_trigger_options(
    model: &AudioModel,
    selected: &str,
) -> Vec<SelectOption<'static>> {
    model
        .channels
        .iter()
        .filter(|channel| channel.id.as_str() != selected)
        .map(|channel| {
            SelectOption::new(
                channel.id.as_str().to_owned(),
                channel.name.as_str().to_owned(),
            )
        })
        .collect()
}

/// The mixer column and the inspector. The
/// matrix keeps its 16 px left margin. The wide desk permanently reserves
/// the collapsed 52 px rail plus one 16 px gutter; an opened inspector then
/// expands left over the unchanged matrix as a floating panel.
fn area<'a>(desk: &'a AudioDesk, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
    let column_width =
        Length::Fixed((desk_width(ctx) - INSPECTOR_RAIL_WIDTH - MATRIX_MARGIN).max(0.0));
    // A press that no control in the column takes clears the selection.
    let column: Element<'_, Message> = mouse_area(
        container(matrix(desk, ctx))
            .padding(Padding::ZERO.left(MATRIX_MARGIN))
            .width(column_width)
            .height(Length::Fill),
    )
    .on_press(Message::ClearSelection)
    .into();
    // Keep this wrapper present before and after selection: changing the
    // widget shape while handling the selecting press would replace iced's
    // event tree before the following release.
    let mut column_semantics = Semantics::new("Item", Role::Group);
    column_semantics.state.enabled = true;
    let column: Element<'_, Message> = SemanticWidget::new(column_semantics, column).into();
    let (rail, panel): (Element<'_, Message>, Element<'_, Message>) =
        if desk.selection.is_none() && desk.closing_selection.is_none() {
            (inspector(desk, ctx), space().into())
        } else {
            // A closing inspector is drawing only while it slides back: its
            // channel may already be gone.
            let panel = if desk.selection.is_none() {
                crate::app::overlay_host::Disabled::new(inspector(desk, ctx)).into()
            } else {
                inspector(desk, ctx)
            };
            (Space::new().width(INSPECTOR_RAIL_WIDTH).into(), panel)
        };
    let base: Element<'_, Message> = row![column, rail]
        .spacing(MATRIX_MARGIN)
        .width(Length::Fill)
        .height(Length::Fill)
        .into();
    // Keep the mixer row in the same stack slot so iced retains each cell's effect state.
    stack![base, panel]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// A surface that takes every press and wheel over it and does nothing
/// (every mouse button is taken).
pub(super) fn swallow<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    mouse_area(content)
        .on_press(Message::Swallow)
        .on_right_press(Message::Swallow)
        .on_middle_press(Message::Swallow)
        .on_scroll(|_| Message::Swallow)
        .interaction(mouse::Interaction::Idle)
        .into()
}
