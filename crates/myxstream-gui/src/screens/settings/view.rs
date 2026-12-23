//! Settings sheet layout, navigation and preference panes.

use super::{
    AUDIO_DEVICES_HELP, AVAILABLE_LABEL, Alignment, AudioSetting, BadgeStatus, ButtonVariant,
    ChipKind, ChipState, Column, DIALOG_HEIGHT, DIALOG_WIDTH, Element, FOOTER_HEIGHT, FocusId,
    HEADER_HEIGHT, Length, MenuEvent, Message, NAV_WIDTH, NAV_WIDTH_NARROW, OmButton, OmChip,
    OmDialog, OmDivider, OmScrim, OmScrollView, OmSectionLabel, OmSelect, OmSwitchRow, OmText,
    OverlayContent, Padding, Placement, Role, SETTINGS_ENTRY, Section, SemanticWidget, Semantics,
    Settings, Severity, Space, TextRole, ViewCtx, WINDOW_INSET, Wrap, adoption_chip_type,
    audio_device_rows, body_is_compact, column, container, effect_options, hover, ids, mouse_area,
    row, section_options, shown_audio, stack,
};

impl Settings {
    pub(super) fn sheet<'a>(&'a self, ctx: &ViewCtx<'a>) -> OverlayContent<'a, Message> {
        let width = DIALOG_WIDTH.min((ctx.window_size.width - WINDOW_INSET).max(0.0));
        let height = DIALOG_HEIGHT.min((ctx.window_size.height - WINDOW_INSET).max(0.0));
        let mut application = Semantics::new("XApplicationSettings", Role::Group);
        application.object_name = Some("applicationSettings".to_owned());
        let body = SemanticWidget::new(application, self.sheet_body(ctx));
        let dialog = OmDialog::new(body, ctx.skin)
            .object_name(SETTINGS_ENTRY)
            .title("Settings")
            .width(width)
            .height(height)
            .dismiss_on_outside(true)
            .native_child(ctx.overlays.swallows_keys())
            .header(Self::header(ctx))
            .footer(self.footer(ctx))
            .on_dismiss(|_| Message::Close);
        OverlayContent::new(dialog, Placement::Centered).backdrop(OmScrim::new(ctx.skin))
    }

    /// The sheet's title row.
    fn header<'a>(ctx: &ViewCtx<'a>) -> Element<'a, Message> {
        let skin = ctx.skin;
        column![
            row![
                Space::new().width(Length::Fixed(skin.metrics().space(14.0))),
                OmText::new("Settings", skin)
                    .role(TextRole::Title)
                    .bold()
                    .object_name("settingsTitle"),
                Space::new().width(Length::Fill),
                OmText::new("", skin).object_name(ids::VERSION),
                Space::new().width(Length::Fixed(skin.metrics().space(10.0))),
            ]
            .align_y(Alignment::Center)
            .height(Length::Fill),
            OmDivider::new(skin),
        ]
        .height(Length::Fixed(HEADER_HEIGHT))
        .into()
    }

    /// Guidance (or the red error), version, **Close**.
    fn footer<'a>(&'a self, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
        let skin = ctx.skin;
        let close_id = FocusId(ids::CLOSE.to_owned());
        let text = self.section.guidance();
        column![
            OmDivider::new(skin),
            row![
                Space::new().width(Length::Fixed(skin.metrics().space(14.0))),
                OmText::new(text, skin)
                    .role(TextRole::BodySmall)
                    .color(skin.roles().text_secondary)
                    .object_name(ids::GUIDANCE)
                    .wrap(Wrap::Word)
                    .width(Length::Fill),
                OmButton::new("Close", skin)
                    .compact(true)
                    .variant(ButtonVariant::Outline)
                    .object_name(ids::CLOSE)
                    .focus(close_id.clone(), ctx.focus.is_focused(&close_id)) // clone: the button owns its focus id.
                    .ring_visible(ctx.focus.shows_ring(&close_id))
                    .on_press(Message::Close),
                Space::new().width(Length::Fixed(skin.metrics().space(10.0))),
            ]
            .align_y(Alignment::Center)
            .height(Length::Fill),
        ]
        .height(Length::Fixed(FOOTER_HEIGHT))
        .into()
    }

    pub(super) fn sheet_body<'a>(&'a self, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
        let available = DIALOG_WIDTH.min((ctx.window_size.width - WINDOW_INSET).max(0.0));
        // `compactNavigation: width < 560` is the sheet body's width.
        if body_is_compact(ctx.window_size.width) {
            return column![self.compact_sections(ctx), self.section_body(ctx)]
                .width(Length::Fill)
                .height(Length::Fill)
                .into();
        }
        let nav_width = if available < DIALOG_WIDTH {
            NAV_WIDTH_NARROW
        } else {
            NAV_WIDTH
        };
        row![
            self.navigation(ctx).width(Length::Fixed(nav_width)),
            OmDivider::new(ctx.skin).vertical(true),
            self.section_body(ctx),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn compact_sections<'a>(&'a self, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
        let focus = FocusId(ids::COMPACT_SECTION.to_owned());
        container(
            OmSelect::new(
                section_options(ctx.prefs.developer_mode),
                self.section.key(),
                ctx.skin,
            )
            .app(true)
            .open(self.section_menu.is_some())
            .accessible_name("Settings section")
            .object_name(ids::COMPACT_SECTION)
            .width(Length::Fill)
            .focus(focus.clone(), ctx.focus.is_focused(&focus)) // clone: the selector owns its focus id.
            .ring_visible(ctx.focus.shows_ring(&focus))
            .on_open(Message::OpenSectionMenu)
            .on_close(Message::SectionMenu(MenuEvent::Close)),
        )
        .width(Length::Fill)
        .padding(ctx.skin.metrics().space(12.0))
        .into()
    }

    fn navigation<'a>(&'a self, ctx: &ViewCtx<'a>) -> Column<'a, Message> {
        let mut nav = Column::new()
            .padding(ctx.skin.metrics().space(12.0))
            .width(Length::Fill);
        for (index, section) in Section::visible(ctx.prefs.developer_mode)
            .iter()
            .copied()
            .enumerate()
        {
            let object = format!("{}{}", ids::NAV_PREFIX, section.key());
            let focus = FocusId(object.clone()); // clone: object and focus ids share the stable key.
            let selected = self.section == section;
            let kind = ChipKind::NavItem;
            let focused = ctx.focus.shows_ring(&focus);
            let mut semantics = Semantics::new("QQuickRectangle", Role::Button);
            semantics.object_name = Some(object.clone()); // clone: the semantic wrapper and focus id share the key.
            semantics.name = Some(format!("Settings section {}", section.label()));
            semantics.accessible.selected = Some(selected);
            semantics.focus = Some(focus.clone()); // clone: the semantic node and visual chip share its stable focus id.
            semantics.actions.focus = true;
            semantics.actions.press = true;
            semantics.state.active_focus = focused;
            let digit = OmText::new((index + 1).to_string(), ctx.skin)
                .role(TextRole::BodySmall)
                .color(if selected {
                    ctx.skin.roles().accent
                } else {
                    ctx.skin.roles().text_secondary
                })
                .object_name(format!("settingsNavDigit_{}", section.key()));
            let label = OmText::new(section.label(), ctx.skin)
                .color(if selected {
                    ctx.skin.roles().accent
                } else {
                    ctx.skin.roles().text_body
                })
                .object_name(format!("settingsNavLabel_{}", section.key()))
                .width(Length::Fill);
            let label = if selected { label.bold() } else { label };
            let content = container(
                row![digit, label]
                    .spacing(ctx.skin.metrics().space(10.0))
                    .align_y(Alignment::Center),
            )
            .padding(
                Padding::default()
                    .left(ctx.skin.metrics().space(14.0))
                    .right(ctx.skin.metrics().space(12.0)),
            )
            .height(Length::Fixed(ctx.skin.metrics().space(34.0)))
            .center_y(Length::Fixed(ctx.skin.metrics().space(34.0)));
            let background = |hovered| {
                OmChip::<Message>::new(
                    Space::new()
                        .width(Length::Fill)
                        .height(Length::Fixed(ctx.skin.metrics().space(34.0))),
                    kind,
                    ctx.skin,
                )
                .state(ChipState {
                    selected,
                    focused,
                    hovered,
                    ..ChipState::default()
                })
            };
            nav = nav.push(SemanticWidget::new(
                semantics,
                mouse_area(stack![hover(background(false), background(true)), content])
                    .on_press(Message::SelectSection(section)),
            ));
        }
        nav
    }

    fn section_body<'a>(&'a self, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
        match self.section {
            Section::General => Self::general(ctx),
            Section::Audio => self.audio_controls(ctx),
            Section::Bar => self.bar(ctx),
            Section::Devices => self.devices.view(ctx).map(Message::Devices),
            Section::DeckProfiles => self.profiles.view(ctx).map(Message::Profiles),
            Section::Plugins => self.plugins.view(ctx).map(Message::Plugins),
            Section::Developer if ctx.prefs.developer_mode => Self::developer(ctx),
            Section::Advanced | Section::Developer => self.advanced(ctx),
        }
    }

    /// The scrolled column of General, Audio Controls, Bar, Advanced and
    /// Developer Mode.
    fn pane<'a>(ctx: &ViewCtx<'a>, body: Column<'a, Message>) -> Element<'a, Message> {
        let skin = ctx.skin;
        OmScrollView::new(
            container(body.spacing(skin.metrics().space(14.0)).width(Length::Fill))
                .padding(skin.metrics().space(20.0))
                .width(Length::Fill),
            skin,
        )
        .focus_reveal_id(ids::PANE_SCROLL)
        .into()
    }

    fn switch<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        title: &'static str,
        description: Option<&'static str>,
        setting: AudioSetting,
    ) -> Element<'a, Message> {
        let id = setting.object_name();
        let focus = FocusId(id.to_owned());
        let value = shown_audio(
            self.optimistic,
            ctx.audio.model().settings.as_ref(),
            setting,
        );
        let mut row = OmSwitchRow::new(title, value, ctx.skin)
            .enabled_action(ctx.audio_connected)
            .object_name(id)
            .focus(focus.clone(), ctx.focus.is_focused(&focus)) // clone: the widget owns its focus id.
            .ring_visible(ctx.focus.shows_ring(&focus))
            .on_toggle(move |value| Message::ToggleAudio(setting, value));
        if let Some(description) = description {
            row = row.description(description);
        }
        row.into()
    }

    /// General holds the
    /// process-wide deck theme setting and GUI-local removal confirmation.
    fn general<'a>(ctx: &ViewCtx<'a>) -> Element<'a, Message> {
        let mut body = column![OmSectionLabel::new("General settings", ctx.skin)];
        if ctx
            .deck
            .model()
            .status
            .as_ref()
            .is_none_or(|status| status.parts().desktop_theme)
        {
            let focus = FocusId(ids::FOLLOW_THEME.to_owned());
            body = body.push(
                OmSwitchRow::new(
                    ctx.platform.deck_art.follow_label(),
                    ctx.deck
                        .model()
                        .status
                        .as_ref()
                        .is_some_and(|status| status.parts().follow_theme),
                    ctx.skin,
                )
                .enabled_action(ctx.deck.handle().is_some())
                .description("On: every deck takes the desktop theme's colours. Off: every deck uses myXstream's standard colours.")
                .object_name(ids::FOLLOW_THEME)
                .focus(
                    focus.clone(), // clone: the widget owns its focus id while the ring query borrows it.
                    ctx.focus.is_focused(&focus),
                )
                .ring_visible(ctx.focus.shows_ring(&focus))
                .on_toggle(Message::ToggleDeckTheme),
            );
        }
        let focus = FocusId(ids::CONFIRM_CONTROL_REMOVAL.to_owned());
        body = body.push(
            OmSwitchRow::new(
                "Confirm before removing a key or dial",
                ctx.prefs.confirm_control_removal,
                ctx.skin,
            )
            .description(
                "On: removing a key or dial from a deck asks first. Off: it is removed at once.",
            )
            .object_name(ids::CONFIRM_CONTROL_REMOVAL)
            .focus(
                focus.clone(), // clone: the widget owns its focus id while the ring query borrows it.
                ctx.focus.is_focused(&focus),
            )
            .ring_visible(ctx.focus.shows_ring(&focus))
            .on_toggle(Message::ToggleConfirmControlRemoval),
        );
        Self::pane(ctx, body)
    }

    /// The Audio Controls section. The Audio devices sub-section is not offered.
    fn audio_controls<'a>(&'a self, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
        let skin = ctx.skin;
        let effects_enabled = ctx.prefs.enhanced_effects && !ctx.prefs.reduced_motion;
        let switch_focus = FocusId(ids::ENHANCED_EFFECTS.to_owned());
        let select_focus = FocusId(ids::ENHANCED_EFFECT.to_owned());
        let description = if ctx.prefs.reduced_motion {
            "Turned off while Reduce motion is on"
        } else {
            "Animated visuals behind each mix cell. Aurora is the default."
        };
        let effects_row = OmSwitchRow::new("Enhanced effects", effects_enabled, skin)
            .description(description)
            .switch_object_name(ids::ENHANCED_EFFECTS)
            // clone: the switch and focus-ring lookup share this stable id.
            .focus(switch_focus.clone(), ctx.focus.is_focused(&switch_focus))
            .ring_visible(ctx.focus.shows_ring(&switch_focus))
            .enabled_action(!ctx.prefs.reduced_motion)
            .on_toggle(Message::ToggleEnhancedEffects)
            .trailing(
                OmSelect::new(effect_options(), ctx.prefs.enhanced_effect.as_str(), skin)
                    .accessible_name("Enhanced effect")
                    .object_name(ids::ENHANCED_EFFECT)
                    // clone: the select and focus-ring lookup share this stable id.
                    .focus(select_focus.clone(), ctx.focus.is_focused(&select_focus))
                    .ring_visible(ctx.focus.shows_ring(&select_focus))
                    .enabled_action(effects_enabled)
                    .open(self.effect_menu.is_some())
                    .on_open(Message::OpenEffectMenu),
            );
        let mut body = column![
            OmSectionLabel::new("Audio Controls", skin),
            effects_row,
            self.switch(
                ctx,
                "USB device volume buttons change their own device",
                Some("On: a USB headset's or speaker's own buttons change that device. Off: they change the desktop's default output, as keyboard volume keys always do."),
                AudioSetting::DeviceVolumeKeys,
            ),
            self.switch(
                ctx,
                "Follow the desktop's default output",
                Some("When the desktop changes its default output, for example when headphones connect, the Output Channel on the old default moves to the new one. A removed device leaves its Output Channel as a safe virtual source."),
                AudioSetting::FollowDefault,
            ),
            self.switch(
                ctx,
                "Pause media when an output device disconnects",
                Some("Off by default. Pinned playback keeps running while audio moves back to the previous device."),
                AudioSetting::PauseOnRemoval,
            ),
        ];
        // AUDIO DEVICES: every physical output
        // and input, and every hidden device, with its Available in
        // myXstream switch.
        let audio = ctx.audio.model();
        let hidden = self.shown_hidden(ctx.audio.model());
        let rows = audio_device_rows(
            &audio.outputs,
            &audio.inputs,
            &audio.hidden_devices,
            &hidden,
        );
        if !rows.is_empty() {
            body = body
                .push(OmSectionLabel::new("AUDIO DEVICES", skin).object_name(ids::AUDIO_DEVICES))
                .push(
                    OmText::new(AUDIO_DEVICES_HELP, skin)
                        .role(TextRole::BodySmall)
                        .color(skin.roles().text_secondary)
                        .object_name(ids::AUDIO_DEVICES_HELP)
                        .wrap(Wrap::Word),
                );
            for device in rows {
                let object = format!("{}{}", ids::AUDIO_DEVICE_PREFIX, device.name);
                let focus = FocusId(object.clone()); // clone: the row and its focus id share the key.
                let name = device.name.to_owned();
                let title = device.title.to_owned();
                let accessible_name = format!("{title}, {AVAILABLE_LABEL}");
                body = body.push(
                    OmSwitchRow::new(title, device.available, skin)
                        .description(device.detail)
                        // The visible label is the shared wording; the spoken
                        // name also identifies the device.
                        .switch_accessible_name(accessible_name)
                        .trailing(
                            OmText::new(AVAILABLE_LABEL, skin)
                                .role(TextRole::BodySmall)
                                .color(skin.roles().text_secondary),
                        )
                        .enabled_action(ctx.audio_connected)
                        .object_name(object)
                        .focus(focus.clone(), ctx.focus.is_focused(&focus)) // clone: the widget owns its focus id.
                        .ring_visible(ctx.focus.shows_ring(&focus))
                        .on_toggle(move |available| {
                            // clone: each toggle message owns the device name.
                            Message::ToggleDevice(name.clone(), available)
                        }),
                );
            }
        }
        Self::pane(ctx, body)
    }

    /// The Bar section; the bar is named "Desktop bar" everywhere.
    fn bar<'a>(&'a self, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
        Self::pane(
            ctx,
            column![
                OmSectionLabel::new("Desktop bar", ctx.skin),
                self.switch(
                    ctx,
                    "Show myXstream in the desktop bar",
                    Some("The widget shows the selected Output Channel and a peak indicator that stays still when nothing plays."),
                    AudioSetting::BarIcon,
                ),
                self.switch(ctx, "Show selected Output Channel name", None, AudioSetting::BarMixName),
                self.switch(ctx, "Show level meter", None, AudioSetting::BarMeter),
            ],
        )
    }

    /// The Advanced section, with its persisted
    /// Developer Mode gate.
    fn advanced<'a>(&'a self, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
        let skin = ctx.skin;
        let developer = FocusId(ids::DEVELOPER_MODE.to_owned());
        let reduce = FocusId(ids::REDUCE_MOTION.to_owned());
        let export = FocusId(ids::EXPORT_DIAGNOSTICS.to_owned());
        let reset = FocusId(ids::RESET.to_owned());
        let mut body = column![
            OmSectionLabel::new("Advanced", skin),
            OmSwitchRow::new("Enable Developer Mode", ctx.prefs.developer_mode, skin)
                .enabled_action(true)
                .description("Shows section 8, Developer Mode.")
                .object_name(ids::DEVELOPER_MODE)
                .focus(developer.clone(), ctx.focus.is_focused(&developer)) // clone: the switch owns its focus id.
                .ring_visible(ctx.focus.shows_ring(&developer))
                .on_toggle(Message::ToggleDeveloperMode),
            OmSwitchRow::new("Reduce motion", ctx.prefs.reduced_motion, skin)
                .enabled_action(true)
                .description("State changes appear immediately. Meters stay live.")
                .object_name(ids::REDUCE_MOTION)
                .focus(reduce.clone(), ctx.focus.is_focused(&reduce)) // clone: the switch owns its focus id.
                .ring_visible(ctx.focus.shows_ring(&reduce))
                .on_toggle(Message::ToggleReducedMotion),
            row![
                OmButton::new("Export diagnostics…", skin)
                    .variant(ButtonVariant::Outline)
                    .object_name(ids::EXPORT_DIAGNOSTICS)
                    .focus(export.clone(), ctx.focus.is_focused(&export)) // clone: the button owns its focus id.
                    .ring_visible(ctx.focus.shows_ring(&export))
                    .on_press(Message::ExportDiagnostics),
                OmButton::new("Reset application settings…", skin)
                    .variant(ButtonVariant::Danger)
                    .object_name(ids::RESET)
                    .focus(reset.clone(), ctx.focus.is_focused(&reset)) // clone: the button owns its focus id.
                    .ring_visible(ctx.focus.shows_ring(&reset))
                    .on_press(Message::ResetOpen),
            ]
            .spacing(skin.metrics().space(8.0)),
        ];
        if let Some(feedback) = self.diagnostics.export_feedback() {
            body = body.push(
                OmText::new(feedback, skin)
                    .role(TextRole::BodySmall)
                    .object_name(ids::EXPORT_STATUS)
                    .wrap(Wrap::Word),
            );
        }
        if self.reset_open {
            let cancel = FocusId(ids::RESET_CANCEL.to_owned());
            let apply = FocusId(ids::RESET_APPLY.to_owned());
            let kind = ChipKind::Callout(BadgeStatus::Danger);
            let mut semantics = Semantics::new(adoption_chip_type(kind), Role::Group);
            semantics.object_name = Some(ids::RESET_BOX.to_owned());
            body = body.push(SemanticWidget::new(
                semantics,
                OmChip::new(
                    column![
                    OmText::new(
                        "Reset local presentation preferences? Audio and Control daemon data is not changed.",
                        skin,
                    )
                    .wrap(Wrap::Word),
                    row![
                        OmButton::new("Cancel", skin)
                            .variant(ButtonVariant::Outline)
                            .object_name(ids::RESET_CANCEL)
                            .focus(cancel.clone(), ctx.focus.is_focused(&cancel)) // clone: the button owns its focus id.
                            .ring_visible(ctx.focus.shows_ring(&cancel))
                            .on_press(Message::ResetCancel),
                        OmButton::new("Confirm reset", skin)
                            .variant(ButtonVariant::Danger)
                            .object_name(ids::RESET_APPLY)
                            .focus(apply.clone(), ctx.focus.is_focused(&apply)) // clone: the button owns its focus id.
                            .ring_visible(ctx.focus.shows_ring(&apply))
                            .on_press(Message::ResetConfirm),
                    ]
                    .spacing(skin.metrics().space(8.0)),
                    ]
                    .spacing(skin.metrics().space(8.0)),
                    kind,
                    skin,
                ),
            ));
        }
        Self::pane(ctx, body)
    }

    /// Three stateless sample notifications. They
    /// use the shared shell stack, so it alone owns severity styling and the
    /// Error toast's System-channel `pop` cue.
    fn developer<'a>(ctx: &ViewCtx<'a>) -> Element<'a, Message> {
        let skin = ctx.skin;
        let info = FocusId(ids::DEVELOPER_INFO.to_owned());
        let warning = FocusId(ids::DEVELOPER_WARNING.to_owned());
        let error = FocusId(ids::DEVELOPER_ERROR.to_owned());
        Self::pane(
            ctx,
            column![
                OmSectionLabel::new("Developer Mode", skin),
                column![
                    OmButton::new("Show Info toast", skin)
                        .variant(ButtonVariant::Outline)
                        .object_name(ids::DEVELOPER_INFO)
                        .focus(info.clone(), ctx.focus.is_focused(&info)) // clone: the button owns its focus id.
                        .ring_visible(ctx.focus.shows_ring(&info))
                        .on_press(Message::ShowTestToast(Severity::Info)),
                    OmButton::new("Show Warning toast", skin)
                        .variant(ButtonVariant::Outline)
                        .object_name(ids::DEVELOPER_WARNING)
                        .focus(warning.clone(), ctx.focus.is_focused(&warning)) // clone: the button owns its focus id.
                        .ring_visible(ctx.focus.shows_ring(&warning))
                        .on_press(Message::ShowTestToast(Severity::Warning)),
                    OmButton::new("Show Error toast", skin)
                        .variant(ButtonVariant::Outline)
                        .object_name(ids::DEVELOPER_ERROR)
                        .focus(error.clone(), ctx.focus.is_focused(&error)) // clone: the button owns its focus id.
                        .ring_visible(ctx.focus.shows_ring(&error))
                        .on_press(Message::ShowTestToast(Severity::Error)),
                ]
                .spacing(skin.metrics().space(8.0)),
            ],
        )
    }
}
