//! Audio output identity, timing and processing views.

use super::{
    Alignment, AudioDesk, ButtonVariant, CeilingDbtpRange, ChannelIconSpec, Column, DELAY_MS_MAX,
    DELAY_MS_MIN, EFFECT_ADD_SELECT_WIDTH, EFFECT_THUMBNAIL_HEIGHT, EFFECT_THUMBNAIL_WIDTH,
    EffectCardHeader, Element, FloatRange, IconSet, IconTarget, Length, LevelTarget,
    LimiterReleaseMsRange, LoudnessBars, LoudnessMode, LoudnessReadings, MenuKind, Message,
    MinusSign, NumberRules, OmDivider, OmSelect, OmText, Row, Selection, Space, TargetLufsRange,
    TextRole, UnitRange, ViewCtx, Wrap, XEffectGraph, XGainReductionMeter, button, container,
    effect_card, effect_list, effect_switch, focus, format_db, identity_fields, lookup, number,
    output_device_options, output_effect_options, section, switch, unit_db,
};
use iced::widget::{column, row};

#[expect(
    clippy::cast_possible_truncation,
    reason = "the percent field is bounded to 0..=100 before conversion to the fader's f32"
)]
pub(super) fn output_details<'a>(
    desk: &'a AudioDesk,
    id: &'a str,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let model = ctx.audio.model();
    let Some(output) = model.mixes.iter().find(|row| row.id.as_str() == id) else {
        return Space::new().into();
    };
    match desk.output_tab() {
        super::super::OutputTab::Deck => section(
            "Deck",
            column![
                OmText::new(
                    "Build controls for this output in the Control Desk.",
                    ctx.skin
                )
                .wrap(Wrap::Word)
                .color(ctx.skin.roles().text_secondary),
                button(
                    "Open Control Desk…",
                    "audioOutputControlDesk",
                    Message::OpenControlDesk,
                    true,
                    ButtonVariant::Primary,
                    ctx
                )
                .mnemonic("c"),
            ]
            .spacing(ctx.skin.metrics().space(8.0)),
            ctx,
        ),
        super::super::OutputTab::Timing => output_timing(desk, output, ctx),
        super::super::OutputTab::Effects => output_processing(desk, output, ctx),
        super::super::OutputTab::General => {
            let vm = desk.vm().outputs.iter().find(|row| row.id == id);
            let target = LevelTarget::Output(id.to_owned());
            let level_target = target.clone(); // clone: the level closure and mute projection share this output target.
            let device_id = focus("audioOutputDevice");
            let devices = OmSelect::new(
                output_device_options(model),
                output.desired_output.as_str(),
                ctx.skin,
            )
            .app(true)
            .width(Length::Fill)
            // A desired device that is not listed (unplugged, or switched
            // off in Settings) leaves the channel virtual.
            .placeholder("Virtual only")
            .accessible_name("Device")
            .object_name("audioOutputDevice")
            .open(
                desk.menu
                    .as_ref()
                    .is_some_and(|menu| menu.kind == MenuKind::OutputDevice),
            )
            .focus(device_id.clone(), ctx.focus.is_focused(&device_id)) // clone: the select and focus query share its stable id.
            .ring_visible(ctx.focus.shows_ring(&device_id))
            .on_focus(Message::Focus(device_id))
            .on_open(Message::OpenOutputDevices)
            .on_close(Message::Menu(myxstream_widgets::om::MenuEvent::Close));
            section(
                "General",
                Column::new()
                    .spacing(ctx.skin.metrics().space(12.0))
                    .push(identity_fields(
                        desk,
                        output.colour,
                        ChannelIconSpec {
                            set: IconSet::Device,
                            icon: vm.map_or("letter", |row| row.icon.as_str()),
                            role: vm.map_or("textBody", |row| row.icon_colour.as_str()),
                            letter: vm.map_or("?", |row| row.letter.as_str()),
                        },
                        Message::OpenIcon(IconTarget::Output(id.to_owned())),
                        ctx,
                    ))
                    .push(section("Device", devices, ctx))
                    .push(number(
                        "Level",
                        "audioOutputLevel",
                        output.volume.get() * 100.0,
                        NumberRules {
                            minimum: UnitRange::MIN * 100.0,
                            maximum: UnitRange::MAX * 100.0,
                            step: 2.0,
                            decimals: Some(0),
                        },
                        "%",
                        move |value| Message::Level(level_target.clone(), value as f32), // clone: each field edit owns its output target.
                        ctx,
                    ))
                    .push(switch(
                        "Muted",
                        "audioOutputMuted",
                        desk.shown_muted(model, &target).unwrap_or(output.muted),
                        move |_| Message::ToggleMute(LevelTarget::Output(id.to_owned())),
                        ctx,
                    )),
                ctx,
            )
        }
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "the delay field is protocol-bounded to the small integral range 0..=500"
)]
fn output_timing<'a>(
    desk: &'a AudioDesk,
    output: &'a myxstream_ipc::dto::audio::model::Mix,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let report = if output.desired_output.as_str().is_empty() {
        None
    } else {
        desk.latencies().get(output.desired_output.as_str())
    };
    let reported = report.map_or_else(
        || "Unavailable".to_owned(),
        |value| {
            format!(
                "{}–{} ms",
                value.minimum_ms().get(),
                value.maximum_ms().get()
            )
        },
    );
    section(
        "Timing",
        column![
            number("Delay", "audioOutputDelay", output.output_delay_ms.get() as f64, NumberRules { minimum: DELAY_MS_MIN as f64, maximum: DELAY_MS_MAX as f64, step: 1.0, decimals: Some(0) }, "ms", |value| Message::OutputDelay(value.round() as i64), ctx),
            OmText::new(format!("Reported latency · {reported}"), ctx.skin),
            OmText::new("Delay compensates faster outputs so listeners hear them together. Reported latency comes from the current device.", ctx.skin)
                .wrap(Wrap::Word)
                .color(ctx.skin.roles().text_secondary),
            row![
                button("Align outputs", "audioOutputAlign", Message::AlignOutputs, desk.outputs_alignable(ctx.audio.model()), ButtonVariant::Outline, ctx).mnemonic("a"),
                button("Play test click", "audioOutputTestClick", Message::PlayTestClick, !output.desired_output.as_str().is_empty(), ButtonVariant::Primary, ctx).mnemonic("p"),
            ].spacing(ctx.skin.metrics().space(8.0)),
        ]
        .spacing(ctx.skin.metrics().space(10.0)),
        ctx,
    )
}

#[expect(
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    reason = "the limiter and loudness editors form one output-effects tab"
)]
fn output_processing<'a>(
    desk: &'a AudioDesk,
    output: &'a myxstream_ipc::dto::audio::model::Mix,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let limiter_label = "Peak limiter";
    let loudness_label = "Loudness";
    let output_signal = desk
        .vm()
        .outputs
        .iter()
        .find(|row| row.id == output.id.as_str())
        .map_or_else(Default::default, |row| row.meter);
    let limiter = desk.shown_limiter(output.id.as_str(), output.limiter.as_ref());
    let enabled = limiter.is_some();
    let current = limiter.unwrap_or_default();
    let ceiling = current;
    let release = current;
    let peak = current;
    let loudness = desk.shown_loudness(output.id.as_str(), output.loudness.as_ref());
    let readings = desk.loudness_reading(output.id.as_str());
    let live = LoudnessReadings {
        momentary_lufs: readings
            .and_then(|value| value.momentary_lufs.map(myxstream_ipc::types::Finite::get)),
        short_term_lufs: readings
            .and_then(|value| value.short_term_lufs.map(myxstream_ipc::types::Finite::get)),
        integrated_lufs: readings
            .and_then(|value| value.integrated_lufs.map(myxstream_ipc::types::Finite::get)),
        range_lu: readings.and_then(|value| value.range_lu.map(myxstream_ipc::types::Finite::get)),
        true_peak: readings.and_then(|value| value.true_peak.map(myxstream_ipc::types::Float::get)),
        normalization_gain_db: readings.map(|value| value.normalization_gain_db.get()),
    };
    let make_loudness =
        move |mode| Message::Loudness(super::super::LoudnessDraft { mode, ..loudness });
    let (_, limiter_reduction) = super::super::limiter_history_levels(
        unit_db(output_signal.peak),
        current.enabled.then_some(current.ceiling_dbtp as f32),
    );
    let limiter_reduction = limiter_reduction.unwrap_or_default();
    let limiter_graph = desk.limiter_graph().map(|values| {
        let mut graph = XEffectGraph::new(
            myxstream_widgets::audio::GraphKind::Limiter,
            values,
            &[],
            ctx.skin,
        )
        .signal(output_signal)
        .accessible_name(limiter_label)
        .object_name("audioLimiterGraph");
        if let Some(history) = desk.output_history(output.id.as_str()) {
            graph = graph.history(history);
        }
        graph.into_element().map(Message::LimiterGraph)
    });
    let limiter_thumbnail = desk.limiter_graph().map(|values| {
        XEffectGraph::new(
            myxstream_widgets::audio::GraphKind::Limiter,
            values,
            &[],
            ctx.skin,
        )
        .thumbnail(true)
        .accessible_name(limiter_label)
        .object_name("audioLimiterThumbnail")
        .into_element()
        .map(|_| Message::Swallow)
    });
    let limiter_open = desk.open_output_effect() == Some(super::super::OutputEffect::Limiter);
    let limiter_section: Element<'a, Message> = if enabled {
        let editor = column![
            limiter_graph.unwrap_or_else(|| Space::new().into()),
            row![
                OmText::new("Gain reduction", ctx.skin)
                    .role(TextRole::BodySmall)
                    .color(ctx.skin.roles().text_secondary),
                Element::from(
                    XGainReductionMeter::new(output_signal.sequence, limiter_reduction, ctx.skin,)
                        .object_name("audioLimiterGainReduction")
                ),
            ]
            .spacing(ctx.skin.metrics().space(8.0))
            .align_y(Alignment::Center),
            number(
                "Ceiling",
                "audioLimiterCeiling",
                current.ceiling_dbtp,
                NumberRules {
                    minimum: CeilingDbtpRange::MIN,
                    maximum: CeilingDbtpRange::MAX,
                    step: 0.1,
                    decimals: Some(1)
                },
                "dBTP",
                move |value| Message::Limiter(
                    Some(super::super::LimiterDraft {
                        ceiling_dbtp: value,
                        ..ceiling
                    }),
                    true
                ),
                ctx
            ),
            number(
                "Release",
                "audioLimiterRelease",
                current.release_ms,
                NumberRules {
                    minimum: LimiterReleaseMsRange::MIN,
                    maximum: LimiterReleaseMsRange::MAX,
                    step: 1.0,
                    decimals: Some(0)
                },
                "ms",
                move |value| Message::Limiter(
                    Some(super::super::LimiterDraft {
                        release_ms: value,
                        ..release
                    }),
                    true
                ),
                ctx
            ),
            switch(
                "True peak",
                "audioLimiterTruePeak",
                current.true_peak,
                move |value| Message::Limiter(
                    Some(super::super::LimiterDraft {
                        true_peak: value,
                        ..peak
                    }),
                    false
                ),
                ctx
            ),
            OmText::new(
                "Look-ahead prevents peaks before the signal reaches the physical output.",
                ctx.skin
            )
            .wrap(Wrap::Word)
            .color(ctx.skin.roles().text_secondary),
            row![
                button(
                    "Reset",
                    "audioLimiterReset",
                    Message::Limiter(Some(super::super::LimiterDraft::default()), false),
                    true,
                    ButtonVariant::Outline,
                    ctx
                ),
                button(
                    "Remove",
                    "audioLimiterRemove",
                    Message::RemoveLimiter,
                    loudness.mode == LoudnessMode::Off,
                    ButtonVariant::Danger,
                    ctx
                ),
            ]
            .spacing(ctx.skin.metrics().space(8.0)),
        ]
        .spacing(ctx.skin.metrics().space(8.0));
        let enabled_draft = current;
        let trailing = Row::new()
            .push(effect_switch(
                "audioLimiterEnabled",
                limiter_label,
                current.enabled,
                move |value| {
                    Message::Limiter(
                        Some(super::super::LimiterDraft {
                            enabled: value,
                            ..enabled_draft
                        }),
                        false,
                    )
                },
                ctx,
            ))
            .push(button(
                if limiter_open { "⌃" } else { "⌄" },
                "audioLimiterOpen",
                Message::OutputEffectOpen(if limiter_open {
                    None
                } else {
                    Some(super::super::OutputEffect::Limiter)
                }),
                true,
                ButtonVariant::Outline,
                ctx,
            ))
            .spacing(ctx.skin.metrics().space(6.0));
        effect_card(
            "audioOutputEffectCard:limiter",
            EffectCardHeader {
                title: limiter_label.into(),
                subtitle: format!(
                    "{} · {:.0} ms",
                    format_db(current.ceiling_dbtp, 1, "dBTP", MinusSign::Unicode,),
                    current.release_ms
                )
                .into(),
                title_object: "audioLimiterTitle".to_owned(),
                subtitle_object: "audioLimiterSubtitle".to_owned(),
                leading: limiter_thumbnail.unwrap_or_else(|| {
                    Space::new()
                        .width(Length::Fixed(EFFECT_THUMBNAIL_WIDTH))
                        .height(Length::Fixed(EFFECT_THUMBNAIL_HEIGHT))
                        .into()
                }),
                trailing: trailing.into(),
            },
            limiter_open.then(|| editor.into()),
            ctx,
        )
    } else {
        Space::new().into()
    };
    let loudness_open = desk.open_output_effect() == Some(super::super::OutputEffect::Loudness);
    let loudness_section: Element<'a, Message> = if output.loudness.is_some() {
        let editor = column![
            LoudnessBars::new(live, loudness.target_lufs, ctx.skin).into_element(),
            number(
                "Target",
                "audioLoudnessTarget",
                loudness.target_lufs,
                NumberRules {
                    minimum: TargetLufsRange::MIN,
                    maximum: TargetLufsRange::MAX,
                    step: 1.0,
                    decimals: Some(0)
                },
                "LUFS",
                move |value| Message::Loudness(super::super::LoudnessDraft {
                    target_lufs: value,
                    ..loudness
                }),
                ctx
            ),
            row![
                button(
                    "Off",
                    "audioLoudnessOff",
                    make_loudness(LoudnessMode::Off),
                    loudness.mode != LoudnessMode::Off,
                    ButtonVariant::Outline,
                    ctx
                ),
                button(
                    "Gentle",
                    "audioLoudnessGentle",
                    make_loudness(LoudnessMode::Gentle),
                    loudness.mode != LoudnessMode::Gentle,
                    ButtonVariant::Outline,
                    ctx
                ),
                button(
                    "Strict",
                    "audioLoudnessStrict",
                    make_loudness(LoudnessMode::Strict),
                    loudness.mode != LoudnessMode::Strict,
                    ButtonVariant::Outline,
                    ctx
                ),
            ]
            .spacing(ctx.skin.metrics().space(6.0)),
            row![
                button(
                    "Reset integrated",
                    "audioLoudnessReset",
                    Message::ResetLoudness,
                    readings.is_some(),
                    ButtonVariant::Outline,
                    ctx
                )
                .mnemonic("r"),
                button(
                    "Remove",
                    "audioLoudnessRemove",
                    Message::RemoveLoudness,
                    true,
                    ButtonVariant::Danger,
                    ctx
                ),
            ]
            .spacing(ctx.skin.metrics().space(8.0)),
        ]
        .spacing(ctx.skin.metrics().space(8.0));
        let toggle_loudness = loudness;
        let loudness_thumbnail: Element<'a, Message> = container(
            OmText::new("▂▄▆", ctx.skin)
                .role(TextRole::Subtitle)
                .color(ctx.skin.roles().accent)
                .accessible_name("Integrated loudness meter")
                .object_name("audioLoudnessThumbnail"),
        )
        .center_x(Length::Fixed(EFFECT_THUMBNAIL_WIDTH))
        .center_y(Length::Fixed(EFFECT_THUMBNAIL_HEIGHT))
        .into();
        let trailing = Row::new()
            .push(effect_switch(
                "audioLoudnessEnabled",
                loudness_label,
                loudness.mode != LoudnessMode::Off,
                move |value| {
                    Message::Loudness(super::super::LoudnessDraft {
                        mode: if value {
                            LoudnessMode::Gentle
                        } else {
                            LoudnessMode::Off
                        },
                        ..toggle_loudness
                    })
                },
                ctx,
            ))
            .push(button(
                if loudness_open { "⌃" } else { "⌄" },
                "audioLoudnessOpen",
                Message::OutputEffectOpen(if loudness_open {
                    None
                } else {
                    Some(super::super::OutputEffect::Loudness)
                }),
                true,
                ButtonVariant::Outline,
                ctx,
            ))
            .spacing(ctx.skin.metrics().space(6.0));
        effect_card(
            "audioOutputEffectCard:loudness",
            EffectCardHeader {
                title: loudness_label.into(),
                subtitle: format!(
                    "{:.0} LUFS · {}",
                    loudness.target_lufs,
                    loudness_mode_name(loudness.mode)
                )
                .into(),
                title_object: "audioLoudnessTitle".to_owned(),
                subtitle_object: "audioLoudnessSubtitle".to_owned(),
                leading: loudness_thumbnail,
                trailing: trailing.into(),
            },
            loudness_open.then(|| editor.into()),
            ctx,
        )
    } else {
        Space::new().into()
    };
    let add_options = output_effect_options(enabled, output.loudness.is_some());
    let add_controls: Element<'a, Message> = if add_options.is_empty() {
        Space::new().into()
    } else {
        let selected = desk
            .add_output_effect(enabled, output.loudness.is_some())
            .map_or("", super::super::OutputEffect::as_str);
        let add_id = focus("audioOutputEffectAdd");
        row![
            OmSelect::new(add_options, selected, ctx.skin)
                .app(true)
                .width(Length::Fixed(EFFECT_ADD_SELECT_WIDTH))
                .accessible_name("Effect type")
                .object_name("audioOutputEffectAdd")
                .open(
                    desk.menu
                        .as_ref()
                        .is_some_and(|menu| menu.kind == MenuKind::OutputEffectAdd),
                )
                .focus(add_id.clone(), ctx.focus.is_focused(&add_id)) // clone: the select and focus query share its stable id.
                .ring_visible(ctx.focus.shows_ring(&add_id))
                .on_focus(Message::Focus(add_id))
                .on_open(Message::OpenOutputEffectKinds)
                .on_close(Message::Menu(myxstream_widgets::om::MenuEvent::Close)),
            button(
                "Add effect",
                "audioOutputEffectAddButton",
                Message::OutputEffectAddSelected,
                true,
                ButtonVariant::Primary,
                ctx
            ),
        ]
        .spacing(ctx.skin.metrics().space(8.0))
        .into()
    };
    effect_list(
        "audioOutputEffectsList",
        "Output effects",
        column![limiter_section, loudness_section, add_controls]
            .spacing(ctx.skin.metrics().space(8.0)),
        ctx,
    )
}

const fn loudness_mode_name(mode: LoudnessMode) -> &'static str {
    match mode {
        LoudnessMode::Off => "Off",
        LoudnessMode::Gentle => "Gentle",
        LoudnessMode::Strict => "Strict",
    }
}

pub(super) fn inspector_footer<'a>(
    desk: &AudioDesk,
    selection: &Selection,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let action = match selection {
        Selection::Cell { input, output }
            if desk.cell_tab() == super::super::CellTab::General
                && lookup::is_routed(ctx.audio.model(), input, output) =>
        {
            Some(("Unroute", "audioCellUnroute", "u", Message::UnrouteCell))
        }
        Selection::Input(id) if id != "system" => Some((
            "Delete input channel",
            "audioInputDelete",
            "l",
            Message::RemoveInput,
        )),
        Selection::Output(_) => Some((
            "Delete output channel",
            "audioOutputDelete",
            "l",
            Message::RemoveOutput,
        )),
        Selection::Cell { .. } | Selection::Input(_) => None,
    };
    action.map_or_else(
        || Space::new().into(),
        |(label, id, mnemonic, message)| {
            column![
                OmDivider::new(ctx.skin),
                button(label, id, message, true, ButtonVariant::Danger, ctx).mnemonic(mnemonic),
            ]
            .spacing(ctx.skin.metrics().space(12.0))
            .into()
        },
    )
}
