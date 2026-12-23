//! Audio inspector shell, cell details and ducking editor.

use super::{
    Alignment, AudioDesk, BALANCE_MAX, BALANCE_MIN, ButtonVariant, ChipKind, Column, Cow,
    DUCKING_ATTACK_MS_MAX, DUCKING_ATTACK_MS_MIN, DUCKING_HOLD_MS_MAX, DUCKING_HOLD_MS_MIN,
    DUCKING_RELEASE_MS_MAX, DUCKING_RELEASE_MS_MIN, DuckingDbRange, DuckingGrBar, Element,
    FloatRange, INSPECTOR_RAIL_WIDTH, INSPECTOR_WIDTH, Length, LevelTarget, MATRIX_FOCUS_SCOPE,
    MatrixCursor, MatrixEffect, MenuKind, Message, MinusSign, NOT_ROUTED, NumberRules, OmChip,
    OmDivider, OmEmptyState, OmKeyValueList, OmNumberField, OmScrollView, OmSectionLabel, OmSelect,
    OmSlider, OmSwitchRow, OmTabs, OmText, Padding, Role, Row, SelectOption, Selection,
    SemanticWidget, Semantics, SendLevelRange, SendPoint, Space, Swatch, TabItem, TabsVariant,
    TextOrientation, TextRole, ThresholdDbfsRange, ViewCtx, XMatrix, button, container,
    ducking_trigger_options, focus, format_db_compact, input_details, inspector_footer, lookup,
    output_details, semantic, swallow,
};
use iced::widget::{column, row};
use myxstream_widgets::audio::ducking::reduction_text;

use crate::vm::audio::DuckingVm;

pub(super) fn matrix<'a>(desk: &'a AudioDesk, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
    let vm = desk.vm();
    let adapter = desk.matrix.borrow_dependent();
    let position = |input: &str, output: &str| {
        vm.inputs
            .iter()
            .position(|row| row.id == input)
            .zip(vm.outputs.iter().position(|row| row.id == output))
    };
    let (selected_input, selected_output, selected_cell) = match &desk.selection {
        Some(Selection::Input(id)) => (vm.inputs.iter().position(|row| row.id == *id), None, None),
        Some(Selection::Output(id)) => {
            (None, vm.outputs.iter().position(|row| row.id == *id), None)
        }
        Some(Selection::Cell { input, output }) => (None, None, position(input, output)),
        None => (None, None, None),
    };
    XMatrix::new(
        ctx.skin,
        &desk.icons,
        &desk.matrix_ids,
        &adapter.inputs,
        &adapter.outputs,
        &vm.matrix_counts,
    )
    .selected_input(selected_input)
    .selected_output(selected_output)
    .selected_cell(selected_cell)
    .focus_scope(MATRIX_FOCUS_SCOPE)
    .enhanced_effect(
        (ctx.prefs.enhanced_effects && !ctx.prefs.reduced_motion).then_some(
            match ctx.prefs.enhanced_effect {
                myxstream_store::app_settings::EnhancedEffect::Embers => MatrixEffect::Embers,
                myxstream_store::app_settings::EnhancedEffect::Aurora => MatrixEffect::Aurora,
                myxstream_store::app_settings::EnhancedEffect::Scope => MatrixEffect::Scope,
                myxstream_store::app_settings::EnhancedEffect::Tide => MatrixEffect::Tide,
                myxstream_store::app_settings::EnhancedEffect::Dots => MatrixEffect::Dots,
            },
        ),
    )
    .cursor(
        desk.cursor
            .map(|(row, column)| MatrixCursor { row, column }),
    )
    .into_element()
    .map(Message::Matrix)
}

/// The inspector: the rail with its prompt
/// until something is selected, then the 400 px panel.
/// Its width animates from the rail; its ground takes every
/// click.
pub(super) fn inspector<'a>(desk: &'a AudioDesk, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
    let panel_ctx = ViewCtx {
        skin: desk.inspector_skin(ctx.skin),
        ..*ctx
    };
    let skin = panel_ctx.skin;
    let panel_visible = desk.selection.is_some() || desk.closing_selection.is_some();
    let progress = if ctx.skin.motion().reduced {
        1.0
    } else {
        desk.inspector.progress.clamp(0.0, 1.0)
    };
    let content: Element<'a, Message> = match desk
        .selection
        .as_ref()
        .or(desk.closing_selection.as_deref())
    {
        None => inspector_rail(&panel_ctx),
        Some(selection) => inspector_frame(desk, selection, &panel_ctx),
    };
    let ground = OmChip::new(
        container(content).width(Length::Fill).height(Length::Fill),
        ChipKind::OverlayPanel,
        skin,
    );
    let mut semantics = Semantics::new("XLiveInspector", Role::Group);
    semantics.object_name = Some("audioInspector".to_owned());
    semantics.state.opacity = f64::from(skin.paint_opacity());
    let panel = SemanticWidget::new(semantics, swallow(ground));
    if !panel_visible {
        return container(panel)
            .width(Length::Fixed(INSPECTOR_RAIL_WIDTH))
            .height(Length::Fill)
            .into();
    }
    let visible = INSPECTOR_RAIL_WIDTH + (INSPECTOR_WIDTH - INSPECTOR_RAIL_WIDTH) * progress;
    crate::app::overlay_host::Slide::from_right(
        container(panel)
            .width(Length::Fixed(INSPECTOR_WIDTH))
            .height(Length::Fill),
        INSPECTOR_WIDTH,
        visible,
    )
    .into()
}

fn inspector_rail<'a>(ctx: &ViewCtx<'a>) -> Element<'a, Message> {
    let skin = ctx.skin;
    semantic(
        "Item",
        "inspectorRail",
        Role::Group,
        container(
            OmText::new(
                "Select a mix cell, an input channel or an output channel.",
                skin,
            )
            .role(TextRole::Body)
            .orientation(TextOrientation::Clockwise)
            .color(skin.roles().text_secondary)
            .object_name("inspectorRailPrompt"),
        )
        .padding(
            Padding::ZERO
                .top(skin.metrics().space(16.0))
                .bottom(skin.metrics().space(16.0)),
        )
        .align_x(Alignment::Center)
        .width(Length::Fill)
        .height(Length::Fill),
    )
}

/// The selected entity's frame: the mode title, its name, and for an
/// unrouted cell the "Not routed" empty state. The tabs, fields,
/// Route and the rest of the panel follow it.
#[expect(
    clippy::too_many_lines,
    reason = "the three frozen inspector modes share one title, tabs, scroll and footer frame"
)]
fn inspector_frame<'a>(
    desk: &'a AudioDesk,
    selection: &'a Selection,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let skin = ctx.skin;
    let model = ctx.audio.model();
    let (title, name, unrouted) = match selection {
        Selection::Cell { input, output } => (
            "Mix channel",
            format!(
                "{} → {}",
                lookup::input_name(model, input),
                lookup::output_name(model, output)
            ),
            !lookup::is_routed(model, input, output),
        ),
        Selection::Input(id) => {
            let count = desk
                .vm()
                .inputs
                .iter()
                .find(|row| row.id == *id)
                .map_or(0, |row| row.mix_count);
            (
                "Input channel",
                format!(
                    "{} · {count} mix channel{}",
                    lookup::input_name(model, id),
                    if count == 1 { "" } else { "s" }
                ),
                false,
            )
        }
        Selection::Output(id) => {
            let count = desk
                .vm()
                .outputs
                .iter()
                .find(|row| row.id == *id)
                .map_or(0, |row| row.mix_count);
            (
                "Output channel",
                format!(
                    "{} · {count} mix channel{}",
                    lookup::output_name(model, id),
                    if count == 1 { "" } else { "s" }
                ),
                false,
            )
        }
    };
    let heading = Row::new().align_y(Alignment::Center).push(
        OmText::new(title, skin)
            .role(TextRole::Heading)
            .bold()
            .width(Length::Fill),
    );
    let mut body = Column::new()
        .spacing(skin.metrics().space(12.0))
        .push(heading)
        .push(
            OmText::new(name, skin)
                .color(skin.roles().text_secondary)
                .object_name("inspectorMeta"),
        );
    if let Selection::Cell { input, output } = selection
        && desk.cell_tab() == super::super::CellTab::General
        && let Some(ducking) = cell_ducking(desk, input, output).filter(|ducking| ducking.bound)
    {
        let metadata = if ducking.enabled {
            let value = reduction_text(live_reduction(ducking));
            format!("active · {value} now")
        } else {
            "bound · off".to_owned()
        };
        body = body.push(
            OmText::new(metadata, skin)
                .color(skin.roles().text_secondary)
                .object_name("inspectorDuckingMeta"),
        );
    }
    body = body
        .push(OmDivider::new(skin))
        .push(inspector_tabs(desk, selection, ctx));
    let details = if unrouted {
        column![
            OmEmptyState::new("Not routed", skin)
                .description(NOT_ROUTED)
                .object_name("notRoutedState"),
            button(
                "Route",
                "audioCellRoute",
                Message::RouteCell,
                true,
                ButtonVariant::Primary,
                ctx,
            )
            .mnemonic("o")
        ]
        .spacing(skin.metrics().space(12.0))
        .into()
    } else {
        inspector_details(desk, selection, ctx)
    };
    body = body.push(details);
    let (object, _) = match selection {
        Selection::Cell { .. } => ("liveMixInspector", "cell"),
        Selection::Input(_) => ("liveInputInspector", "input"),
        Selection::Output(_) => ("liveOutputInspector", "output"),
    };
    let mut semantics = Semantics::new("XInspector", Role::Group);
    semantics.object_name = Some(object.to_owned());
    semantics.state.title = Some(title.to_owned());
    SemanticWidget::new(
        semantics,
        column![
            OmScrollView::new(container(body).padding(skin.metrics().space(16.0)), skin)
                .focus_reveal_id("audioInspectorScroll")
                .height(Length::Fill),
            container(inspector_footer(desk, selection, ctx))
                .padding(skin.metrics().space(16.0))
                .width(Length::Fill)
                .height(Length::Shrink),
        ]
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .into()
}

fn inspector_tabs<'a>(
    desk: &'a AudioDesk,
    selection: &Selection,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let (items, value): (Vec<TabItem<'a>>, &'static str) = match selection {
        Selection::Cell { .. } => (
            vec![
                TabItem::new("routing", "General").mnemonic("G"),
                TabItem::new("ducking", "Ducking").mnemonic("D"),
            ],
            match desk.cell_tab() {
                super::super::CellTab::General => "routing",
                super::super::CellTab::Ducking => "ducking",
            },
        ),
        Selection::Input(_) => (
            vec![
                TabItem::new("identity", "General").mnemonic("G"),
                TabItem::new("effects", "Effects").mnemonic("E"),
                TabItem::new("deck", "Deck").mnemonic("D"),
            ],
            match desk.input_tab() {
                super::super::InputTab::General => "identity",
                super::super::InputTab::Effects => "effects",
                super::super::InputTab::Deck => "deck",
            },
        ),
        Selection::Output(_) => (
            vec![
                TabItem::new("identity", "General").mnemonic("G"),
                TabItem::new("timing", "Timing").mnemonic("T"),
                TabItem::new("effects", "Effects").mnemonic("E"),
                TabItem::new("deck", "Deck").mnemonic("D"),
            ],
            match desk.output_tab() {
                super::super::OutputTab::General => "identity",
                super::super::OutputTab::Timing => "timing",
                super::super::OutputTab::Effects => "effects",
                super::super::OutputTab::Deck => "deck",
            },
        ),
    };
    let mode = selection.clone(); // clone: tab callbacks own the selection mode.
    let tabs_id = focus("audioInspectorTabs");
    OmTabs::new(items, value, ctx.skin)
        .variant(TabsVariant::Segmented)
        .app(true)
        .compact(true)
        .mnemonic_labels(true)
        .object_name("audioInspectorTabs")
        .focus(tabs_id.clone(), ctx.focus.is_focused(&tabs_id)) // clone: the tabs own the id still used for the ring.
        .ring_visible(ctx.focus.shows_ring(&tabs_id))
        .on_activate(move |value| match &mode {
            Selection::Cell { .. } => Message::CellTab(if value == "ducking" {
                super::super::CellTab::Ducking
            } else {
                super::super::CellTab::General
            }),
            Selection::Input(_) => Message::InputTab(match value.as_str() {
                "effects" => super::super::InputTab::Effects,
                "deck" => super::super::InputTab::Deck,
                _ => super::super::InputTab::General,
            }),
            Selection::Output(_) => Message::OutputTab(match value.as_str() {
                "timing" => super::super::OutputTab::Timing,
                "effects" => super::super::OutputTab::Effects,
                "deck" => super::super::OutputTab::Deck,
                _ => super::super::OutputTab::General,
            }),
        })
        .into()
}

fn inspector_details<'a>(
    desk: &'a AudioDesk,
    selection: &'a Selection,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    match selection {
        Selection::Cell { input, output } => cell_details(desk, input, output, ctx),
        Selection::Input(id) => input_details(desk, id, ctx),
        Selection::Output(id) => output_details(desk, id, ctx),
    }
}

pub(super) fn section<'a>(
    title: &'a str,
    content: impl Into<Element<'a, Message>>,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let mut semantics = Semantics::new("XSectionHeading", Role::Group);
    semantics.state.label = Some(title.to_owned());
    SemanticWidget::new(
        semantics,
        column![OmSectionLabel::new(title, ctx.skin), content.into(),]
            .spacing(ctx.skin.metrics().space(8.0))
            .width(Length::Fill),
    )
    .into()
}

pub(super) fn form_field<'a>(
    label: &'a str,
    content: impl Into<Element<'a, Message>>,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let mut semantics = Semantics::new("XFormField", Role::Group);
    semantics.state.label = Some(label.to_owned());
    SemanticWidget::new(
        semantics,
        column![OmSectionLabel::new(label, ctx.skin), content.into()]
            .spacing(ctx.skin.metrics().space(6.0))
            .width(Length::Fill),
    )
    .into()
}

pub(super) fn number<'a>(
    label: &'a str,
    object: &str,
    value: f64,
    rules: NumberRules,
    suffix: &'a str,
    change: impl Fn(f64) -> Message + 'a,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let id = focus(object);
    form_field(
        label,
        OmNumberField::new(value, ctx.skin)
            .rules(rules)
            .suffix(suffix)
            .app(true)
            .accessible_name(label)
            .object_name(object)
            .focus(id.clone(), ctx.focus.is_focused(&id)) // clone: the field owns its focus id while the ring query still borrows it.
            .ring_visible(ctx.focus.shows_ring(&id))
            .width(Length::Fill)
            .on_change(change),
        ctx,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "the paired slider and field share one bounded value"
)]
pub(super) fn slider_number<'a>(
    label: &'a str,
    slider_object: &str,
    field_object: &str,
    value: f64,
    rules: NumberRules,
    suffix: &'a str,
    mark: Option<f64>,
    slide: impl Fn(f64) -> Message + 'a,
    change: impl Fn(f64) -> Message + 'a,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let slider_id = focus(slider_object);
    let field_id = focus(field_object);
    form_field(
        label,
        row![
            OmSlider::new(value, ctx.skin)
                .range(rules.minimum, rules.maximum)
                .mark_optional(mark)
                .step(rules.step)
                .keyboard(rules.step)
                .show_value(false)
                .width(Length::Fill)
                .object_name(slider_object)
                .focus(slider_id.clone(), ctx.focus.is_focused(&slider_id)) // clone: the slider owns the id still used for its ring.
                .ring_visible(ctx.focus.shows_ring(&slider_id))
                .on_move(slide),
            OmNumberField::new(value, ctx.skin)
                .rules(rules)
                .suffix(suffix)
                .app(true)
                .accessible_name(label)
                .object_name(field_object)
                .focus(field_id.clone(), ctx.focus.is_focused(&field_id)) // clone: the field owns the id still used for its ring.
                .ring_visible(ctx.focus.shows_ring(&field_id))
                .on_change(change),
        ]
        .spacing(ctx.skin.metrics().space(8.0))
        .align_y(Alignment::Center),
        ctx,
    )
}

pub(in super::super) fn send_point_options() -> Vec<SelectOption<'static>> {
    vec![
        SelectOption::new("post", "Post-fader"),
        SelectOption::new("pre", "Pre-fader"),
    ]
}

pub(in super::super) fn output_effect_options(
    limiter: bool,
    loudness: bool,
) -> Vec<SelectOption<'static>> {
    let mut options = Vec::new();
    if !limiter {
        options.push(SelectOption::new("limiter", "Peak limiter"));
    }
    if !loudness {
        options.push(SelectOption::new("loudness", "Loudness"));
    }
    options
}

pub(super) fn switch<'a>(
    title: &'a str,
    object: &str,
    checked: bool,
    change: impl Fn(bool) -> Message + 'a,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let id = focus(object);
    OmSwitchRow::new(title, checked, ctx.skin)
        .object_name(object)
        .focus(id.clone(), ctx.focus.is_focused(&id)) // clone: the switch owns its focus id while the ring query still borrows it.
        .ring_visible(ctx.focus.shows_ring(&id))
        .on_toggle(change)
        .into()
}

fn cell_ducking<'a>(desk: &'a AudioDesk, input: &str, output: &str) -> Option<&'a DuckingVm> {
    desk.vm()
        .inputs
        .iter()
        .find(|row| row.id == input)
        .and_then(|row| row.cells.iter().find(|cell| cell.output_id == output))
        .map(|cell| &cell.ducking)
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "live ducking is bounded to the bar's 0…36 dB range"
)]
fn live_reduction(ducking: &DuckingVm) -> f32 {
    ducking.gain_reduction_db as f32
}

#[expect(
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "bounded audio controls translate between their exact wire integers and iced scalar types"
)]
fn cell_details<'a>(
    desk: &'a AudioDesk,
    input: &'a str,
    output: &'a str,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let model = ctx.audio.model();
    let Some(route) = model
        .routes
        .iter()
        .find(|row| row.channel_id.as_str() == input && row.mix_id.as_str() == output)
    else {
        return Space::new().into();
    };
    if desk.cell_tab() == super::super::CellTab::Ducking {
        let fallback = route.ducking.as_ref().map_or_else(
            || {
                super::super::DuckingDraft::with_trigger(
                    model
                        .channels
                        .iter()
                        .find(|row| row.id.as_str() != input)
                        .map_or_else(String::new, |row| row.id.as_str().to_owned()),
                )
            },
            |value| super::super::DuckingDraft {
                trigger_id: value.trigger_channel_id.as_str().to_owned(),
                enabled: value.enabled,
                threshold_dbfs: value.threshold_dbfs.get(),
                attenuation_db: value.attenuation_db.get(),
                attack_ms: value.attack_ms.get(),
                hold_ms: value.hold_ms.get(),
                release_ms: value.release_ms.get(),
            },
        );
        let reduction = cell_ducking(desk, input, output).map_or(0.0, live_reduction);
        return ducking_editor(
            desk,
            desk.shown_ducking(fallback),
            input,
            reduction,
            route.ducking.is_some(),
            ctx,
        );
    }
    let target = LevelTarget::Cell {
        input: input.to_owned(),
        output: output.to_owned(),
    };
    let balance = route.balance.get();
    let send_point = route.send_point;
    let send_point_id = focus("audioCellSendPoint");
    let shown_level = desk
        .shown_level(model, &target)
        .map_or_else(|| route.volume.get() * 100.0, f64::from);
    let ducking_summary: Element<'a, Message> = route.ducking.as_ref().map_or_else(
        || {
            OmText::new("Nothing ducks this send yet.", ctx.skin)
                .color(ctx.skin.roles().text_secondary)
                .into()
        },
        |duck| {
            OmKeyValueList::new(
                [
                    (
                        Cow::Borrowed("Trigger"),
                        Cow::Owned(
                            lookup::input_name(model, duck.trigger_channel_id.as_str()).to_owned(),
                        ),
                    ),
                    (
                        Cow::Borrowed("Threshold"),
                        Cow::Owned(format_db_compact(
                            duck.threshold_dbfs.get(),
                            1,
                            "dBFS",
                            MinusSign::Ascii,
                        )),
                    ),
                    (
                        Cow::Borrowed("Attenuation"),
                        Cow::Owned(format_db_compact(
                            -duck.attenuation_db.get(),
                            1,
                            "dB",
                            MinusSign::Unicode,
                        )),
                    ),
                    (
                        Cow::Borrowed("Envelope"),
                        Cow::Owned(format!(
                            "{} · {} · {} ms",
                            duck.attack_ms.get(),
                            duck.hold_ms.get(),
                            duck.release_ms.get()
                        )),
                    ),
                ],
                ctx.skin,
            )
            .label_width(130.0)
            .object_name("cellDuckingSummary")
            .into()
        },
    );
    let mut body = Column::new().spacing(ctx.skin.metrics().space(8.0));
    let slider_target = target.clone(); // clone: the paired slider and field each own their route target.
    body = body
        .push(slider_number(
            "Send level",
            "audioCellLevelSlider",
            "audioCellLevel",
            shown_level,
            NumberRules {
                minimum: SendLevelRange::MIN * 100.0,
                maximum: SendLevelRange::MAX * 100.0,
                step: 2.0,
                decimals: Some(0),
            },
            " %",
            None,
            move |value| Message::Level(slider_target.clone(), value as f32), // clone: each slider move owns its cell target.
            move |value| Message::Level(target.clone(), value as f32), // clone: each field edit owns its cell target.
            ctx,
        ))
        .push(number(
            "Balance",
            "audioCellBalance",
            balance as f64,
            NumberRules {
                minimum: BALANCE_MIN as f64,
                maximum: BALANCE_MAX as f64,
                step: 1.0,
                decimals: Some(0),
            },
            "",
            |value| Message::CellBalance(value.round() as i64),
            ctx,
        ))
        .push(form_field(
            "Send point",
            OmSelect::new(
                send_point_options(),
                match send_point {
                    SendPoint::Pre => "pre",
                    SendPoint::Post => "post",
                },
                ctx.skin,
            )
            .app(true)
            .width(Length::Fill)
            .accessible_name("Send point")
            .object_name("audioCellSendPoint")
            // clone: the select keeps its focus id while the focus message owns a copy.
            .focus(send_point_id.clone(), ctx.focus.is_focused(&send_point_id))
            .ring_visible(ctx.focus.shows_ring(&send_point_id))
            .on_focus(Message::Focus(send_point_id))
            .open(
                desk.menu
                    .as_ref()
                    .is_some_and(|menu| menu.kind == MenuKind::CellSendPoint),
            )
            .on_open(Message::OpenCellSendPoints)
            .on_close(Message::Menu(myxstream_widgets::om::MenuEvent::Close)),
            ctx,
        ))
        .push(switch(
            "Muted",
            "audioCellMuted",
            route.muted,
            move |_| {
                Message::ToggleMute(LevelTarget::Cell {
                    input: input.to_owned(),
                    output: output.to_owned(),
                })
            },
            ctx,
        ))
        .push(OmDivider::new(ctx.skin))
        .push(section("Ducking", ducking_summary, ctx));
    let duck_label = if route.ducking.is_some() {
        "Edit ducking…"
    } else {
        "Add ducking…"
    };
    body = body.push(
        button(
            duck_label,
            "audioCellDucking",
            Message::OpenDucking,
            true,
            ButtonVariant::Outline,
            ctx,
        )
        .mnemonic(if route.ducking.is_some() { "e" } else { "a" }),
    );
    body.into()
}

#[expect(
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    reason = "the complete owned envelope is cloned into independent whole-envelope field callbacks"
)]
fn ducking_editor<'a>(
    desk: &'a AudioDesk,
    draft: super::super::DuckingDraft,
    selected: &str,
    reduction: f32,
    bound: bool,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let mut triggers = ctx
        .audio
        .model()
        .channels
        .iter()
        .filter(|row| row.id.as_str() != selected);
    let enabled = draft.clone(); // clone: each control publishes an independent complete envelope.
    let threshold = draft.clone(); // clone: each control publishes an independent complete envelope.
    let attenuation = draft.clone(); // clone: each control publishes an independent complete envelope.
    let attack = draft.clone(); // clone: each control publishes an independent complete envelope.
    let hold = draft.clone(); // clone: each control publishes an independent complete envelope.
    let release = draft.clone(); // clone: each control publishes an independent complete envelope.
    let trigger_id = focus("audioDuckingTrigger");
    let mut footer = Row::new().spacing(ctx.skin.metrics().space(8.0));
    if bound {
        footer = footer.push(
            button(
                "Unbind",
                "audioDuckingUnbind",
                Message::ClearDucking,
                true,
                ButtonVariant::Danger,
                ctx,
            )
            .mnemonic("u"),
        );
    }
    footer = footer.push(
        button(
            "Done",
            "audioDuckingDone",
            Message::CellTab(super::super::CellTab::General),
            true,
            ButtonVariant::Primary,
            ctx,
        )
        .mnemonic("n"),
    );
    if triggers.next().is_none() {
        return column![
            OmEmptyState::new("No other input", ctx.skin)
                .description("Add another input channel to use it as a ducking trigger.")
                .object_name("duckingNoTrigger"),
            footer,
        ]
        .spacing(ctx.skin.metrics().space(8.0))
        .into();
    }
    column![
        section(
            "Ducking",
            column![
                switch(
                    "Enabled",
                    "audioDuckingEnabled",
                    draft.enabled,
                    move |value| {
                        let mut next = enabled.clone(); // clone: toggling retains every other envelope field.
                        next.enabled = value;
                        Message::Ducking(next)
                    },
                    ctx
                ),
                form_field(
                    "Channel",
                    OmSelect::new(
                        ducking_trigger_options(ctx.audio.model(), selected),
                        draft.trigger_id,
                        ctx.skin
                    )
                    .app(true)
                    .width(Length::Fill)
                    .accessible_name("Trigger")
                    .object_name("audioDuckingTrigger")
                    .open(
                        desk.menu
                            .as_ref()
                            .is_some_and(|menu| menu.kind == MenuKind::DuckingTrigger),
                    )
                    .focus(trigger_id.clone(), ctx.focus.is_focused(&trigger_id)) // clone: the select and focus query share its stable id.
                    .ring_visible(ctx.focus.shows_ring(&trigger_id))
                    .on_focus(Message::Focus(trigger_id))
                    .on_open(Message::OpenDuckingTriggers)
                    .on_close(Message::Menu(myxstream_widgets::om::MenuEvent::Close)),
                    ctx
                ),
                DuckingGrBar::new(reduction, ctx.skin).into_element(),
                number(
                    "Threshold",
                    "audioDuckingThreshold",
                    draft.threshold_dbfs,
                    NumberRules {
                        minimum: ThresholdDbfsRange::MIN,
                        maximum: ThresholdDbfsRange::MAX,
                        step: 0.5,
                        decimals: Some(1)
                    },
                    "dBFS",
                    move |v| ducking_change(&threshold, "threshold", v),
                    ctx
                ),
                number(
                    "Attenuation",
                    "audioDuckingAttenuation",
                    draft.attenuation_db,
                    NumberRules {
                        minimum: DuckingDbRange::MIN,
                        maximum: DuckingDbRange::MAX,
                        step: 0.5,
                        decimals: Some(1)
                    },
                    "dB",
                    move |v| ducking_change(&attenuation, "attenuation", v),
                    ctx
                ),
                number(
                    "Attack",
                    "audioDuckingAttack",
                    draft.attack_ms as f64,
                    NumberRules {
                        minimum: DUCKING_ATTACK_MS_MIN as f64,
                        maximum: DUCKING_ATTACK_MS_MAX as f64,
                        step: 10.0,
                        decimals: Some(0)
                    },
                    "ms",
                    move |v| ducking_change(&attack, "attack", v),
                    ctx
                ),
                number(
                    "Hold",
                    "audioDuckingHold",
                    draft.hold_ms as f64,
                    NumberRules {
                        minimum: DUCKING_HOLD_MS_MIN as f64,
                        maximum: DUCKING_HOLD_MS_MAX as f64,
                        step: 100.0,
                        decimals: Some(0)
                    },
                    "ms",
                    move |v| ducking_change(&hold, "hold", v),
                    ctx
                ),
                number(
                    "Release",
                    "audioDuckingRelease",
                    draft.release_ms as f64,
                    NumberRules {
                        minimum: DUCKING_RELEASE_MS_MIN as f64,
                        maximum: DUCKING_RELEASE_MS_MAX as f64,
                        step: 100.0,
                        decimals: Some(0)
                    },
                    "ms",
                    move |v| ducking_change(&release, "release", v),
                    ctx
                ),
            ]
            .spacing(ctx.skin.metrics().space(8.0)),
            ctx
        ),
        footer
    ]
    .spacing(ctx.skin.metrics().space(12.0))
    .into()
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "OmNumberField clamps every value to the small integral protocol bounds"
)]
fn ducking_change(draft: &super::super::DuckingDraft, field: &str, value: f64) -> Message {
    let mut next = draft.clone(); // clone: a field edit publishes the complete envelope.
    match field {
        "threshold" => next.threshold_dbfs = value,
        "attenuation" => next.attenuation_db = value,
        "attack" => next.attack_ms = value.round() as i64,
        "hold" => next.hold_ms = value.round() as i64,
        _ => next.release_ms = value.round() as i64,
    }
    Message::Ducking(next)
}

pub(super) fn swatch_name(value: Swatch) -> &'static str {
    match value {
        Swatch::Default => "",
        Swatch::Red => "red",
        Swatch::Yellow => "yellow",
        Swatch::Green => "green",
        Swatch::Cyan => "cyan",
        Swatch::Blue => "blue",
        Swatch::Magenta => "magenta",
    }
}

pub(super) fn swatch_value(index: usize) -> Swatch {
    match index {
        0 => Swatch::Red,
        1 => Swatch::Yellow,
        2 => Swatch::Green,
        3 => Swatch::Cyan,
        4 => Swatch::Blue,
        _ => Swatch::Magenta,
    }
}
