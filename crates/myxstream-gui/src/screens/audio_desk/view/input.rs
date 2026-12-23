//! Audio input identity and effects editor views.

use super::{
    Alignment, AudioDesk, BoostDbRange, ButtonVariant, CHANNEL_COLOURS, ChannelIconSpec, ChipKind,
    ChipState, Column, EFFECT_ADD_SELECT_WIDTH, EFFECT_ROW_HEIGHT, EffectCardHeader,
    EffectReorderHandle, Element, FloatRange, IconSet, IconTarget, Length, LevelTarget,
    MAX_EFFECTS, MenuKind, Message, MinusSign, NAME_SAVE_FOCUS, NumberRules, OmChip, OmSelect,
    OmText, OmTextInput, Padding, Role, Row, SemanticWidget, Semantics, Space, Swatch, SwatchEvent,
    TextRole, UnitRange, ViewCtx, Wrap, XChannelIcon, XEffectGraph, XSwatchRow, button, container,
    effect_add_options, effect_card, effect_list, effect_switch, focus, form_field,
    format_db_compact, hover, input_source_options, mouse_area, number, parameter_specs, section,
    slider_number, stack, swatch_name, swatch_value, switch,
};
use iced::widget::{column, row};

pub(super) fn identity_fields<'a>(
    desk: &'a AudioDesk,
    colour: Swatch,
    icon: ChannelIconSpec<'a>,
    icon_message: Message,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let field_id = focus("audioInspectorName");
    let field = OmTextInput::new(desk.name_draft(), ctx.skin)
        .accessible_name("Name")
        .object_name("audioInspectorName")
        .focus(field_id.clone(), ctx.focus.is_focused(&field_id)) // clone: the input owns its focus id while the ring query still borrows it.
        .ring_visible(ctx.focus.shows_ring(&field_id))
        .width(Length::Fill)
        .on_edit(Message::NameEdited)
        .on_accept(|_| Message::CommitName);
    // Save commits as Return does, at the
    // shell control height beside the field rather than the desk's 28 px
    // app scale.
    let save = button(
        "Save",
        NAME_SAVE_FOCUS,
        Message::CommitName,
        desk.name_savable(ctx.audio.model()),
        ButtonVariant::Outline,
        ctx,
    )
    .app(false);
    let name = row![field, save]
        .spacing(ctx.skin.metrics().space(8.0))
        .align_y(Alignment::Center);
    let swatches = Element::from(
        XSwatchRow::new(&CHANNEL_COLOURS, swatch_name(colour), ctx.skin)
            .focus_scope("audioInspectorColour")
            .focus(ctx.focus.is_focused(&focus("audioInspectorColour")), 0)
            .object_name("audioInspectorColour"),
    )
    .map(|event| match event {
        SwatchEvent::Picked(index) => Message::PickColour(swatch_value(index)),
        SwatchEvent::Focus(_) => Message::Swallow,
    });
    let icon_label = if icon.icon == "letter" || icon.icon.is_empty() {
        "Letter"
    } else {
        icon.icon
    };
    let icon_id = focus("audioInspectorIcon");
    let icon_focused = ctx.focus.is_focused(&icon_id);
    let icon_preview = XChannelIcon::new(icon, ctx.skin, &desk.icons)
        .interactive(false)
        .object_name("audioInspectorIconGlyph")
        .into_element()
        .map(|_| Message::Swallow);
    let mut icon_semantics = Semantics::new("QQuickRectangle", Role::Button);
    icon_semantics.object_name = Some("audioInspectorIcon".to_owned());
    icon_semantics.name = Some("Choose icon".to_owned());
    icon_semantics.focus = Some(icon_id);
    icon_semantics.actions.focus = true;
    icon_semantics.actions.press = true;
    icon_semantics.state.active_focus = icon_focused;
    let icon_background = |hovered| {
        OmChip::<Message>::new(
            Space::new()
                .width(Length::Fill)
                .height(Length::Fixed(ctx.skin.metrics().space(36.0))),
            ChipKind::FieldBox,
            ctx.skin,
        )
        .state(ChipState {
            focused: icon_focused,
            hovered,
            ..ChipState::default()
        })
    };
    let icon_content = container(
        row![
            icon_preview,
            OmText::new(icon_label, ctx.skin)
                .color(ctx.skin.roles().text_secondary)
                .width(Length::Fill),
        ]
        .spacing(ctx.skin.metrics().space(8.0))
        .align_y(Alignment::Center),
    )
    .padding(
        Padding::default()
            .left(ctx.skin.metrics().space(8.0))
            .right(ctx.skin.metrics().space(8.0)),
    )
    .height(Length::Fixed(ctx.skin.metrics().space(36.0)))
    .center_y(Length::Fixed(ctx.skin.metrics().space(36.0)));
    let icon_picker = SemanticWidget::new(
        icon_semantics,
        mouse_area(stack![
            hover(icon_background(false), icon_background(true)),
            icon_content,
        ])
        .on_press(icon_message),
    );
    column![
        form_field("Name", name, ctx),
        form_field("Icon", icon_picker, ctx),
        form_field("Colour", swatches, ctx),
    ]
    .spacing(ctx.skin.metrics().space(8.0))
    .into()
}

#[expect(
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    reason = "the percent field is bounded to 0..=100 before conversion to the fader's f32"
)]
pub(super) fn input_details<'a>(
    desk: &'a AudioDesk,
    id: &'a str,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let model = ctx.audio.model();
    let Some(channel) = model.channels.iter().find(|row| row.id.as_str() == id) else {
        return Space::new().into();
    };
    match desk.input_tab() {
        super::super::InputTab::Deck => section(
            "Deck",
            OmText::new(
                "Assign this input to a Deck control from the Control Desk.",
                ctx.skin,
            )
            .wrap(Wrap::Word)
            .color(ctx.skin.roles().text_secondary),
            ctx,
        ),
        super::super::InputTab::Effects => effects_view(desk, channel, ctx),
        super::super::InputTab::General => {
            let vm = desk.vm().inputs.iter().find(|row| row.id == id);
            let target = LevelTarget::Input(id.to_owned());
            let shown_level = desk
                .shown_level(model, &target)
                .map_or_else(|| channel.volume.get() * 100.0, f64::from);
            let slider_target = target.clone(); // clone: the paired slider and field each own their input target.
            let mut body =
                Column::new()
                    .spacing(ctx.skin.metrics().space(12.0))
                    .push(identity_fields(
                        desk,
                        channel.colour,
                        ChannelIconSpec {
                            set: IconSet::Channel,
                            icon: vm.map_or("letter", |row| row.icon.as_str()),
                            role: vm.map_or("textBody", |row| row.colour.as_str()),
                            letter: vm.map_or("?", |row| row.letter.as_str()),
                        },
                        Message::OpenIcon(IconTarget::Input(id.to_owned())),
                        ctx,
                    ));
            let source_id = focus("audioInputSource");
            let mut source = OmSelect::new(
                input_source_options(model, channel.source_node.as_str()),
                channel.source_node.as_str(),
                ctx.skin,
            )
            .app(true)
            .width(Length::Fill)
            .enabled_action(id != "system")
            .accessible_name("Source")
            .object_name("audioInputSource")
            .open(
                desk.menu
                    .as_ref()
                    .is_some_and(|menu| menu.kind == MenuKind::InputSource),
            )
            .focus(source_id.clone(), ctx.focus.is_focused(&source_id)) // clone: the select and focus query share its stable id.
            .ring_visible(ctx.focus.shows_ring(&source_id))
            .on_focus(Message::Focus(source_id))
            .on_close(Message::Menu(myxstream_widgets::om::MenuEvent::Close));
            if id != "system" {
                source = source.on_open(Message::OpenInputSources);
            }
            body = body.push(form_field("Source", source, ctx));
            body = body
                .push(slider_number(
                    "Level",
                    "audioInputLevelSlider",
                    "audioInputLevel",
                    shown_level,
                    NumberRules {
                        minimum: UnitRange::MIN * 100.0,
                        maximum: UnitRange::MAX * 100.0,
                        step: 2.0,
                        decimals: Some(0),
                    },
                    " %",
                    None,
                    move |value| Message::Level(slider_target.clone(), value as f32), // clone: each slider move owns its input target.
                    move |value| Message::Level(target.clone(), value as f32), // clone: each field edit owns its input target.
                    ctx,
                ))
                .push(slider_number(
                    "Boost · pre-effects",
                    "audioInputBoostSlider",
                    "audioInputBoost",
                    desk.shown_boost(channel),
                    NumberRules {
                        minimum: BoostDbRange::MIN,
                        maximum: BoostDbRange::MAX,
                        step: 0.5,
                        decimals: Some(1),
                    },
                    " dB",
                    None,
                    Message::Boost,
                    Message::Boost,
                    ctx,
                ))
                .push(switch(
                    "Muted",
                    "audioInputMuted",
                    channel.muted,
                    move |_| Message::ToggleMute(LevelTarget::Input(id.to_owned())),
                    ctx,
                ));
            let mut apps = Column::new().spacing(ctx.skin.metrics().space(6.0));
            for app in channel.pins.as_slice() {
                let key = app.as_str().to_owned();
                let object = format!("audioInputUnpin:{}", app.as_str());
                apps = apps.push(
                    row![
                        OmText::new(app.as_str(), ctx.skin).width(Length::Fill),
                        button(
                            "Unpin",
                            &object,
                            Message::Unpin(key),
                            true,
                            ButtonVariant::Outline,
                            ctx
                        )
                    ]
                    .align_y(Alignment::Center),
                );
            }
            for stream in model
                .streams
                .iter()
                .filter(|stream| stream.channel_id.is_none())
            {
                let key = stream.app.as_str().to_owned();
                if id == "system" {
                    apps = apps.push(OmText::new(stream.name.as_str(), ctx.skin));
                } else {
                    let object = format!("audioInputPin:{}", stream.app.as_str());
                    apps = apps.push(
                        row![
                            OmText::new(stream.name.as_str(), ctx.skin).width(Length::Fill),
                            button(
                                "Pin",
                                &object,
                                Message::Pin(key),
                                true,
                                ButtonVariant::Outline,
                                ctx
                            )
                        ]
                        .align_y(Alignment::Center),
                    );
                }
            }
            if id == "system" {
                let count = model
                    .streams
                    .iter()
                    .filter(|stream| stream.channel_id.is_none())
                    .count();
                apps = apps.push(
                    OmText::new(
                        "Every unpinned application plays here. Pin one elsewhere and it leaves this channel.",
                        ctx.skin,
                    )
                    .wrap(Wrap::Word)
                    .color(ctx.skin.roles().text_secondary),
                );
                if count == 0 {
                    apps = apps.push(
                        OmText::new("No unpinned applications are playing.", ctx.skin)
                            .color(ctx.skin.roles().text_secondary),
                    );
                }
            } else if channel.pins.as_slice().is_empty() {
                apps = apps.push(
                    OmText::new("No applications pinned to this channel.", ctx.skin)
                        .wrap(Wrap::Word)
                        .color(ctx.skin.roles().text_secondary),
                );
            }
            body.push(section("Applications", apps, ctx)).into()
        }
    }
}

#[expect(
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the generated effect form keeps the signal-order row and editor together"
)]
fn effects_view<'a>(
    desk: &'a AudioDesk,
    channel: &'a myxstream_ipc::dto::audio::model::Channel,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let rows = desk.effect_rows(channel);
    let channel_signal = desk
        .vm()
        .inputs
        .iter()
        .find(|row| row.id == channel.id.as_str())
        .map_or_else(Default::default, |row| row.meter);
    let mut body = Column::new().spacing(ctx.skin.metrics().space(8.0));
    body = body.push(
        row![
            OmText::new(format!("{} effects in signal order", rows.len()), ctx.skin)
                .color(ctx.skin.roles().text_secondary)
                .width(Length::Fill),
            button(
                "Undo",
                "audioEffectUndo",
                Message::EffectUndo(false),
                channel.can_undo,
                ButtonVariant::Outline,
                ctx
            ),
            button(
                "Redo",
                "audioEffectRedo",
                Message::EffectUndo(true),
                channel.can_redo,
                ButtonVariant::Outline,
                ctx
            ),
        ]
        .spacing(ctx.skin.metrics().space(6.0))
        .align_y(Alignment::Center),
    );
    for (index, effect) in rows.iter().enumerate() {
        let effect_name = crate::vm::effects::name(effect.kind);
        let selected = desk.open_effect() == Some(effect.id.as_str());
        let up_id = format!("audioEffectUp:{index}");
        let down_id = format!("audioEffectDown:{index}");
        let open_id = format!("audioEffectOpen:{index}");
        let toggle_id = format!("audioEffectToggle:{index}");
        let mut editor_body = Column::new().spacing(ctx.skin.metrics().space(8.0));
        let thumbnail = desk.effect_graph(effect.id.as_str()).map(|values| {
            XEffectGraph::new(
                crate::vm::effects::graph_kind(effect.kind),
                values,
                &[],
                ctx.skin,
            )
            .thumbnail(true)
            .accessible_name(effect_name)
            .object_name(format!("audioEffectThumbnail:{index}"))
            .into_element()
            .map(|_| Message::Swallow)
        });
        let drag_id = format!("audioEffectDrag:{index}");
        let row_count = rows.len();
        let drag_handle = button(
            "⋮⋮",
            &drag_id,
            Message::Swallow,
            true,
            ButtonVariant::Outline,
            ctx,
        );
        if let Some((reduction, available)) =
            desk.effect_reduction(channel.id.as_str(), effect.id.as_str())
        {
            editor_body = editor_body.push(
                OmText::new(
                    if available {
                        format!(
                            "Gain reduction · {}",
                            format_db_compact(-reduction, 1, "dB", MinusSign::Unicode,)
                        )
                    } else {
                        "Gain reduction · Unavailable".to_owned()
                    },
                    ctx.skin,
                )
                .color(ctx.skin.roles().text_secondary),
            );
        }
        if selected {
            if let Some(values) = desk.effect_graph(effect.id.as_str()) {
                let selected_band = desk.selected_eq_band(effect.id.as_str());
                let mut graph = XEffectGraph::new(
                    crate::vm::effects::graph_kind(effect.kind),
                    values,
                    parameter_specs(effect.kind),
                    ctx.skin,
                )
                .signal(channel_signal)
                .selected_band(selected_band)
                .accessible_name(effect_name)
                .object_name(format!("audioEffectGraph:{index}"));
                if effect.kind == myxstream_mixer::model::EffectKind::NoiseGate
                    && let Some(history) = desk.channel_history(channel.id.as_str())
                {
                    graph = graph.history(history);
                }
                editor_body = editor_body.push(graph.into_element().map({
                    let effect_id = effect.id.clone(); // clone: graph gestures retain stable identity through a drag.
                    move |event| Message::EffectGraph {
                        effect_id: effect_id.clone(), // clone: each graph event owns its press-time identity.
                        event,
                    }
                }));
            }
            for spec in crate::vm::effects::fields(effect.kind) {
                let value = effect.parameter(spec.name).unwrap_or(spec.default);
                let object = format!("audioEffectParameter:{index}:{}", spec.name);
                let parameter_effect_id = effect.id.clone(); // clone: the field callback owns stable identity.
                editor_body = editor_body.push(number(
                    spec.label,
                    &object,
                    value,
                    NumberRules {
                        minimum: spec.minimum,
                        maximum: spec.maximum,
                        step: spec.step,
                        decimals: Some(2),
                    },
                    spec.unit,
                    move |value| Message::EffectParameter {
                        effect_id: parameter_effect_id.clone(), // clone: the reusable field callback owns each message id.
                        name: spec.name,
                        value,
                        coalesced: false,
                    },
                    ctx,
                ));
            }
            if effect.kind == myxstream_mixer::model::EffectKind::Compressor {
                editor_body = editor_body.push(
                    row![
                        button(
                            "Voice gentle",
                            "audioEffectVoice",
                            Message::EffectPreset {
                                effect_id: effect.id.clone(), // clone: each control owns its stable row identity.
                                preset: "voice_gentle"
                            },
                            true,
                            ButtonVariant::Outline,
                            ctx
                        ),
                        button(
                            "Stream punch",
                            "audioEffectBroadcast",
                            Message::EffectPreset {
                                effect_id: effect.id.clone(), // clone: each control owns its stable row identity.
                                preset: "stream_punch"
                            },
                            true,
                            ButtonVariant::Outline,
                            ctx
                        ),
                    ]
                    .spacing(ctx.skin.metrics().space(4.0)),
                );
            }
            if effect.kind == myxstream_mixer::model::EffectKind::Equalizer {
                let (minimum_bands, maximum_bands, default_bands) =
                    crate::vm::effects::eq_band_count_spec();
                let count = effect.parameter("bandCount").unwrap_or(default_bands);
                let selected_band = desk.selected_eq_band(effect.id.as_str());
                let type_key = match selected_band {
                    0 => "lowType",
                    1 => "midType",
                    2 => "highType",
                    3 => "band4Type",
                    4 => "band5Type",
                    _ => "band6Type",
                };
                let current_type = effect.parameter(type_key).unwrap_or(1.0).round() as i64;
                editor_body = editor_body.push(
                    row![
                        button(
                            "Low",
                            "audioEffectEqBandLow",
                            Message::EffectEqSelect {
                                effect_id: effect.id.clone(), // clone: each control owns its stable row identity.
                                band: 0
                            },
                            selected_band != 0,
                            ButtonVariant::Outline,
                            ctx
                        ),
                        button(
                            "Mid",
                            "audioEffectEqBandMid",
                            Message::EffectEqSelect {
                                effect_id: effect.id.clone(), // clone: each control owns its stable row identity.
                                band: 1
                            },
                            selected_band != 1,
                            ButtonVariant::Outline,
                            ctx
                        ),
                        button(
                            "High",
                            "audioEffectEqBandHigh",
                            Message::EffectEqSelect {
                                effect_id: effect.id.clone(), // clone: each control owns its stable row identity.
                                band: 2
                            },
                            selected_band != 2,
                            ButtonVariant::Outline,
                            ctx
                        ),
                    ]
                    .spacing(ctx.skin.metrics().space(6.0)),
                );
                editor_body = editor_body.push(
                    row![
                        button(
                            "Add band",
                            "audioEffectEqAdd",
                            Message::EffectEqAdd(effect.id.clone()), // clone: the button owns its stable row identity.
                            count < maximum_bands,
                            ButtonVariant::Outline,
                            ctx
                        ),
                        button(
                            "Remove band",
                            "audioEffectEqRemove",
                            Message::EffectEqRemove(effect.id.clone()), // clone: the button owns its stable row identity.
                            count > minimum_bands && selected_band >= minimum_bands as usize,
                            ButtonVariant::Danger,
                            ctx
                        ),
                    ]
                    .spacing(ctx.skin.metrics().space(8.0)),
                );
                editor_body = editor_body.push(
                    row![
                        button(
                            "Low shelf",
                            "audioEffectEqTypeLowShelf",
                            Message::EffectParameter {
                                effect_id: effect.id.clone(), // clone: each control owns its stable row identity.
                                name: type_key,
                                value: 0.0,
                                coalesced: false
                            },
                            current_type != 0,
                            ButtonVariant::Outline,
                            ctx
                        ),
                        button(
                            "Bell",
                            "audioEffectEqTypeBell",
                            Message::EffectParameter {
                                effect_id: effect.id.clone(), // clone: each control owns its stable row identity.
                                name: type_key,
                                value: 1.0,
                                coalesced: false
                            },
                            current_type != 1,
                            ButtonVariant::Outline,
                            ctx
                        ),
                        button(
                            "High shelf",
                            "audioEffectEqTypeHighShelf",
                            Message::EffectParameter {
                                effect_id: effect.id.clone(), // clone: each control owns its stable row identity.
                                name: type_key,
                                value: 2.0,
                                coalesced: false
                            },
                            current_type != 2,
                            ButtonVariant::Outline,
                            ctx
                        ),
                    ]
                    .spacing(ctx.skin.metrics().space(4.0)),
                );
                if matches!(current_type, 3 | 4) {
                    let (label, object) = if current_type == 3 {
                        ("High-pass", "audioEffectEqTypeHighPassExisting")
                    } else {
                        ("Low-pass", "audioEffectEqTypeLowPassExisting")
                    };
                    editor_body = editor_body.push(
                        row![
                            button(
                                label,
                                object,
                                Message::Swallow,
                                false,
                                ButtonVariant::Outline,
                                ctx
                            ),
                            OmText::new("Existing type · not offered for new bands", ctx.skin)
                                .role(TextRole::BodySmall)
                                .wrap(Wrap::Word)
                                .color(ctx.skin.roles().text_secondary)
                                .width(Length::Fill),
                        ]
                        .spacing(ctx.skin.metrics().space(8.0))
                        .align_y(Alignment::Center),
                    );
                }
            }
            if matches!(
                effect.kind,
                myxstream_mixer::model::EffectKind::HighPass
                    | myxstream_mixer::model::EffectKind::LowPass
            ) {
                editor_body = editor_body.push(
                    column![
                        row![
                            button(
                                "High-pass",
                                "audioEffectHighPass",
                                Message::EffectKind {
                                    effect_id: effect.id.clone(), // clone: each control owns its stable row identity.
                                    kind: myxstream_mixer::model::EffectKind::HighPass
                                },
                                effect.kind != myxstream_mixer::model::EffectKind::HighPass,
                                ButtonVariant::Outline,
                                ctx
                            ),
                            button(
                                "Low-pass",
                                "audioEffectLowPass",
                                Message::EffectKind {
                                    effect_id: effect.id.clone(), // clone: each control owns its stable row identity.
                                    kind: myxstream_mixer::model::EffectKind::LowPass
                                },
                                effect.kind != myxstream_mixer::model::EffectKind::LowPass,
                                ButtonVariant::Outline,
                                ctx
                            ),
                        ]
                        .spacing(ctx.skin.metrics().space(6.0)),
                        row![
                            button(
                                "6",
                                "audioEffectSlope6",
                                Message::EffectParameter {
                                    effect_id: effect.id.clone(), // clone: each control owns its stable row identity.
                                    name: "slopeDbOct",
                                    value: 6.0,
                                    coalesced: false
                                },
                                effect.parameter("slopeDbOct") != Some(6.0),
                                ButtonVariant::Outline,
                                ctx
                            ),
                            button(
                                "12",
                                "audioEffectSlope12",
                                Message::EffectParameter {
                                    effect_id: effect.id.clone(), // clone: each control owns its stable row identity.
                                    name: "slopeDbOct",
                                    value: 12.0,
                                    coalesced: false
                                },
                                effect.parameter("slopeDbOct") != Some(12.0),
                                ButtonVariant::Outline,
                                ctx
                            ),
                            button(
                                "24",
                                "audioEffectSlope24",
                                Message::EffectParameter {
                                    effect_id: effect.id.clone(), // clone: each control owns its stable row identity.
                                    name: "slopeDbOct",
                                    value: 24.0,
                                    coalesced: false
                                },
                                effect.parameter("slopeDbOct") != Some(24.0),
                                ButtonVariant::Outline,
                                ctx
                            ),
                        ]
                        .spacing(ctx.skin.metrics().space(6.0)),
                    ]
                    .spacing(ctx.skin.metrics().space(6.0)),
                );
            }
            editor_body = editor_body.push(
                row![
                    button(
                        "↑",
                        &up_id,
                        Message::EffectMove {
                            effect_id: effect.id.clone(), // clone: each control owns its stable row identity.
                            direction: -1,
                        },
                        index > 0,
                        ButtonVariant::Outline,
                        ctx,
                    ),
                    button(
                        "↓",
                        &down_id,
                        Message::EffectMove {
                            effect_id: effect.id.clone(), // clone: each control owns its stable row identity.
                            direction: 1,
                        },
                        index + 1 < rows.len(),
                        ButtonVariant::Outline,
                        ctx,
                    ),
                    button(
                        "Reset",
                        "audioEffectReset",
                        Message::EffectReset(effect.id.clone()), // clone: the button owns its stable row identity.
                        true,
                        ButtonVariant::Outline,
                        ctx
                    ),
                    button(
                        "Remove",
                        "audioEffectRemove",
                        Message::EffectRemove(effect.id.clone()), // clone: the button owns its stable row identity.
                        true,
                        ButtonVariant::Danger,
                        ctx
                    ),
                ]
                .spacing(ctx.skin.metrics().space(8.0)),
            );
        }
        let toggle_effect_id = effect.id.clone(); // clone: the switch callback owns stable row identity.
        let leading = Row::new()
            .push(drag_handle)
            .push(thumbnail.unwrap_or_else(|| Space::new().into()))
            .spacing(ctx.skin.metrics().space(6.0));
        let trailing = Row::new()
            .push(effect_switch(
                &toggle_id,
                effect_name,
                effect.enabled,
                move |_| Message::EffectToggle(toggle_effect_id.clone()), // clone: each toggle message owns its id.
                ctx,
            ))
            .push(button(
                if selected { "⌃" } else { "⌄" },
                &open_id,
                Message::EffectOpen(if selected {
                    None
                } else {
                    Some(effect.id.clone()) // clone: opening the editor owns the stable effect id.
                }),
                true,
                ButtonVariant::Outline,
                ctx,
            ))
            .spacing(ctx.skin.metrics().space(6.0));
        let card = effect_card(
            &format!("audioEffectCard:{index}"),
            EffectCardHeader {
                title: effect_name.into(),
                subtitle: effect.summary().into(),
                title_object: format!("audioEffectTitle:{index}"),
                subtitle_object: format!("audioEffectSubtitle:{index}"),
                leading: leading.into(),
                trailing: trailing.into(),
            },
            selected.then(|| editor_body.into()),
            ctx,
        );
        body = body.push(EffectReorderHandle::new(
            card,
            effect.id.clone(), // clone: the drag state snapshots the stable row identity.
            index,
            row_count,
            EFFECT_ROW_HEIGHT,
            ctx.skin,
            |effect_id, to| Message::EffectReorder { effect_id, to },
        ));
    }
    let add_options = effect_add_options(&rows);
    if rows.len() < MAX_EFFECTS && !add_options.is_empty() {
        let selected = desk
            .add_effect_kind(&rows)
            .map_or("", myxstream_mixer::model::EffectKind::as_str);
        let add_id = focus("audioEffectAdd");
        body = body.push(
            row![
                OmSelect::new(add_options, selected, ctx.skin)
                    .app(true)
                    .width(Length::Fixed(EFFECT_ADD_SELECT_WIDTH))
                    .accessible_name("Effect type")
                    .object_name("audioEffectAdd")
                    .open(
                        desk.menu
                            .as_ref()
                            .is_some_and(|menu| menu.kind == MenuKind::EffectAdd),
                    )
                    .focus(add_id.clone(), ctx.focus.is_focused(&add_id)) // clone: the select and focus query share its stable id.
                    .ring_visible(ctx.focus.shows_ring(&add_id))
                    .on_focus(Message::Focus(add_id))
                    .on_open(Message::OpenEffectKinds)
                    .on_close(Message::Menu(myxstream_widgets::om::MenuEvent::Close)),
                button(
                    "Add effect",
                    "audioEffectAddButton",
                    Message::EffectAddSelected,
                    true,
                    ButtonVariant::Primary,
                    ctx
                ),
            ]
            .spacing(ctx.skin.metrics().space(8.0)),
        );
    }
    effect_list("audioInputEffectsList", "Effects · pre-fader", body, ctx)
}
