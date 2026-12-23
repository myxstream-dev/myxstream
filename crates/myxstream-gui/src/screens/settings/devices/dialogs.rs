//! Device overlay routing and confirmation dialogs.

use super::{
    ADD_VIRTUAL_ENTRY, ADD_VIRTUAL_WIDTH, AddVirtualDraft, BadgeStatus, ButtonVariant, Column,
    Compatibility, Confirm, DEVICE_IMPORT_ENTRY, DEVICE_REMOVE_ENTRY, DevicesHost, Element, Event,
    FORGET_PHYSICAL, FORGET_VIRTUAL, FocusId, LEGACY_REMOVE_WIDTH, LEGACY_RESTORE_WIDTH, Length,
    MAX_PAGE_KEYS, MENU_ENTRY, MenuEvent, MenuTarget, OmBadge, OmDialog, OmMenu, OmSectionLabel,
    OmSelect, OmSlider, OmTabs, OmText, OmTextInput, OverlayContent, OverlayEntry, PLACEMENT_HELP,
    Placement, Point, REMOVE_WIDTH, RESTORE_WIDTH, Rectangle, State, TabsVariant, TextRole,
    ViewCtx, VirtualPlacement, Wrap, add_virtual_form_refusal, add_virtual_name_refusal,
    add_virtual_refusal, confirm_dialog, counted, edge_key, edge_select_options, focus_button,
    grid_preview, ids, monitor_select_options, placement_key, placement_tabs, stepper, to_f64,
    workspace_rows, workspace_select,
};
use iced::widget::{column, container, row};
use myxstream_ipc::dto::deck::backup::{InspectionResult, PLUGIN_SETTINGS_RESTORE_WARNING};
use myxstream_widgets::om::OmScrollView;

impl State {
    pub fn overlay<'a>(
        &'a self,
        entry: &OverlayEntry,
        ctx: &ViewCtx<'a>,
    ) -> Option<OverlayContent<'a, Event>> {
        match entry.id.as_str() {
            ADD_VIRTUAL_ENTRY => self
                .add_virtual
                .as_ref()
                .map(|draft| self.add_virtual_dialog(ctx, draft)),
            DEVICE_IMPORT_ENTRY => Some(self.import_dialog(ctx)),
            DEVICE_REMOVE_ENTRY => Some(if self.reset_target.is_some() {
                self.reset_dialog(ctx)
            } else {
                self.remove_dialog(ctx)
            }),
            MENU_ENTRY => self.menu.as_ref().map(|open| {
                let target = open.target;
                let rows = self.menu_rows(open.target, ctx);
                let selected = self.menu_value(open.target, self.selected_device(ctx));
                OverlayContent::new(
                    OmMenu::new(
                        rows,
                        &open.state,
                        ctx.skin,
                        Rectangle::new(Point::ORIGIN, ctx.window_size),
                    )
                    .anchor(open.anchor)
                    .width(OmSelect::<Event>::menu_width(open.anchor))
                    .selected_value(selected)
                    .object_name(MENU_ENTRY)
                    .accessible_name(match open.target {
                        MenuTarget::Device => "Device",
                        MenuTarget::Sleep => "Sleep after",
                        MenuTarget::SaverTimeout => "Screensaver after",
                        MenuTarget::Saver => "Screensaver",
                        MenuTarget::Fit => "Screensaver fit",
                        MenuTarget::AddEdge | MenuTarget::VirtualEdge => "Virtual deck edge",
                        MenuTarget::AddMonitor | MenuTarget::VirtualMonitor => {
                            "Virtual deck monitor"
                        }
                        MenuTarget::AddWorkspace | MenuTarget::VirtualWorkspace => {
                            "Virtual deck workspace"
                        }
                    })
                    .on_event(move |event| Event::Menu(target, event)),
                    Placement::At(Point::ORIGIN),
                )
            }),
            _ => None,
        }
    }

    /// The Add virtual deck dialogue: the
    /// standard chrome with eyebrow VIRTUAL DECK, a form 560 px wide
    /// (sections 16 apart, fields 12, label to control 4, columns 16): NAME;
    /// COLUMNS and ROWS with the live PREVIEW; KEY SIZE and OPACITY;
    /// PLACEMENT Docked / Floating with its help, then EDGE and MONITOR
    /// (Docked) or MONITOR. The standard footer: the status caption, then
    /// Cancel and Add.
    #[expect(
        clippy::too_many_lines,
        reason = "the modal's placement-dependent fields and surface defaults form one closed projection"
    )]
    fn add_virtual_dialog<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        draft: &'a AddVirtualDraft,
    ) -> OverlayContent<'a, Event> {
        let skin = ctx.skin;
        let section_gap = skin.metrics().space(16.0);
        let field_gap = skin.metrics().space(12.0);
        let column_gap = skin.metrics().space(16.0);
        let name_id = FocusId(ids::ADD_VIRTUAL_NAME.to_owned());
        let key_id = FocusId(ids::ADD_VIRTUAL_KEY_SIZE.to_owned());
        let opacity_id = FocusId(ids::ADD_VIRTUAL_OPACITY.to_owned());
        let placement_id = FocusId(ids::ADD_VIRTUAL_PLACEMENT.to_owned());
        let edge_id = FocusId(ids::ADD_VIRTUAL_EDGE.to_owned());
        let monitor_id = FocusId(ids::ADD_VIRTUAL_MONITOR.to_owned());
        let edge_open = self
            .menu
            .as_ref()
            .is_some_and(|menu| menu.target == MenuTarget::AddEdge);
        let monitor_open = self
            .menu
            .as_ref()
            .is_some_and(|menu| menu.target == MenuTarget::AddMonitor);
        let monitor_options = monitor_select_options(&self.monitors, &self.outputs, &draft.monitor);
        // NAME: a name refusal shows on the field only, once the
        // field was edited or Add attempted.
        let name_refusal = add_virtual_name_refusal(draft).filter(|_| draft.name_refusal_shown);
        let mut name = column![
            OmSectionLabel::new("NAME", skin),
            OmTextInput::new(draft.name.as_str(), skin)
                .placeholder("Virtual deck name")
                .invalid(name_refusal.is_some(), name_refusal.unwrap_or_default())
                .accessible_name("Virtual deck name")
                .object_name(ids::ADD_VIRTUAL_NAME)
                .width(Length::Fill)
                .focus(name_id.clone(), ctx.focus.is_focused(&name_id)) // clone: the field owns its focus id.
                .ring_visible(ctx.focus.shows_ring(&name_id))
                .on_focus(Event::FieldFocused(ids::ADD_VIRTUAL_NAME))
                .on_edit(Event::AddVirtualName),
        ]
        .spacing(skin.metrics().space(4.0));
        if let Some(refusal) = name_refusal {
            name = name.push(
                OmText::new(refusal, skin)
                    .role(TextRole::BodySmall)
                    .color(skin.roles().destructive)
                    .object_name(ids::ADD_VIRTUAL_NAME_ERROR)
                    .wrap(Wrap::Word),
            );
        }
        // COLUMNS and ROWS with the live grid preview beside them (grid
        // only, no model shape).
        let cap = i64::try_from(MAX_PAGE_KEYS).unwrap_or(i64::MAX);
        let shape = row![
            stepper(
                ctx,
                "COLUMNS",
                draft.columns,
                (
                    ids::ADD_VIRTUAL_COLUMNS,
                    ids::ADD_VIRTUAL_COLUMNS_DOWN,
                    ids::ADD_VIRTUAL_COLUMNS_UP
                ),
                (
                    draft.columns > 1,
                    draft.columns < 8 && (draft.columns + 1).saturating_mul(draft.rows) <= cap
                ),
                Event::AddVirtualColumns,
            ),
            stepper(
                ctx,
                "ROWS",
                draft.rows,
                (
                    ids::ADD_VIRTUAL_ROWS,
                    ids::ADD_VIRTUAL_ROWS_DOWN,
                    ids::ADD_VIRTUAL_ROWS_UP
                ),
                (
                    draft.rows > 1,
                    draft.rows < 8 && draft.columns.saturating_mul(draft.rows + 1) <= cap
                ),
                Event::AddVirtualRows,
            ),
            column![
                OmSectionLabel::new("PREVIEW", skin),
                grid_preview(skin, draft.columns, draft.rows, ids::ADD_VIRTUAL_PREVIEW),
            ]
            .spacing(skin.metrics().space(4.0))
            .width(Length::Fill),
        ]
        .spacing(column_gap);
        // KEY SIZE and OPACITY, two columns.
        let sizes = row![
            column![
                OmSectionLabel::new("KEY SIZE", skin),
                OmSlider::new(to_f64(draft.key_size), skin)
                    .range(48.0, 160.0)
                    .step(1.0)
                    .keyboard(1.0)
                    .suffix(" px")
                    .width(Length::Fill)
                    .object_name(ids::ADD_VIRTUAL_KEY_SIZE)
                    .focus(key_id.clone(), ctx.focus.is_focused(&key_id)) // clone: the slider owns its focus id.
                    .ring_visible(ctx.focus.shows_ring(&key_id))
                    .on_move(Event::AddVirtualKeySize),
            ]
            .spacing(skin.metrics().space(4.0))
            .width(Length::Fill),
            column![
                OmSectionLabel::new("OPACITY", skin),
                OmSlider::new(to_f64(draft.opacity), skin)
                    .range(20.0, 100.0)
                    .step(1.0)
                    .keyboard(1.0)
                    .suffix(" %")
                    .width(Length::Fill)
                    .object_name(ids::ADD_VIRTUAL_OPACITY)
                    .focus(opacity_id.clone(), ctx.focus.is_focused(&opacity_id)) // clone: the slider owns its focus id.
                    .ring_visible(ctx.focus.shows_ring(&opacity_id))
                    .on_move(Event::AddVirtualOpacity),
            ]
            .spacing(skin.metrics().space(4.0))
            .width(Length::Fill),
        ]
        .spacing(column_gap);
        // PLACEMENT and its help on their own lines; then EDGE and MONITOR
        // for a docked deck, MONITOR otherwise. MONITOR always names a
        // connected output (no "Any").
        let monitor = column![
            OmSectionLabel::new("MONITOR", skin),
            OmSelect::new(monitor_options, draft.monitor.as_str(), skin)
                .width(Length::Fill)
                .open(monitor_open)
                .placeholder("Monitors unavailable")
                .accessible_name("Virtual deck monitor")
                .object_name(ids::ADD_VIRTUAL_MONITOR)
                .focus(monitor_id.clone(), ctx.focus.is_focused(&monitor_id)) // clone: the select owns its focus id.
                .ring_visible(ctx.focus.shows_ring(&monitor_id))
                .on_open(|anchor| Event::OpenMenu(MenuTarget::AddMonitor, anchor))
                .on_close(Event::Menu(MenuTarget::AddMonitor, MenuEvent::Close)),
        ]
        .spacing(skin.metrics().space(4.0))
        .width(Length::Fill);
        let placement_detail: Element<'a, Event> = if draft.placement == VirtualPlacement::Floating
        {
            row![
                monitor,
                workspace_select(
                    ctx,
                    workspace_rows(&self.outputs, &draft.monitor, &draft.workspace),
                    draft.workspace.as_str(),
                    ids::ADD_VIRTUAL_WORKSPACE,
                    MenuTarget::AddWorkspace,
                    self.menu
                        .as_ref()
                        .is_some_and(|menu| menu.target == MenuTarget::AddWorkspace),
                ),
            ]
            .spacing(column_gap)
            .into()
        } else {
            row![
                column![
                    OmSectionLabel::new("EDGE", skin),
                    OmSelect::new(edge_select_options(), edge_key(draft.edge), skin)
                        .width(Length::Fill)
                        .open(edge_open)
                        .accessible_name("Virtual deck edge")
                        .object_name(ids::ADD_VIRTUAL_EDGE)
                        .focus(edge_id.clone(), ctx.focus.is_focused(&edge_id)) // clone: the select owns its focus id.
                        .ring_visible(ctx.focus.shows_ring(&edge_id))
                        .on_open(|anchor| Event::OpenMenu(MenuTarget::AddEdge, anchor))
                        .on_close(Event::Menu(MenuTarget::AddEdge, MenuEvent::Close)),
                ]
                .spacing(skin.metrics().space(4.0))
                .width(Length::Fill),
                monitor,
            ]
            .spacing(column_gap)
            .into()
        };
        let placement = column![
            column![
                OmSectionLabel::new("PLACEMENT", skin),
                OmTabs::new(placement_tabs(false), placement_key(draft.placement), skin)
                    .variant(TabsVariant::Segmented)
                    .app(true)
                    .object_name(ids::ADD_VIRTUAL_PLACEMENT)
                    .focus(
                        placement_id.clone(), // clone: the tabs own their focus id.
                        ctx.focus.is_focused(&placement_id)
                    )
                    .ring_visible(ctx.focus.shows_ring(&placement_id))
                    .on_activate(Event::AddVirtualPlacement),
                OmText::new(PLACEMENT_HELP, skin)
                    .role(TextRole::BodySmall)
                    .color(skin.roles().text_secondary)
                    .object_name(ids::ADD_VIRTUAL_PLACEMENT_HELP)
                    .wrap(Wrap::Word),
            ]
            .spacing(skin.metrics().space(4.0)),
            placement_detail,
        ]
        .spacing(field_gap);
        let body = column![name, shape, sizes, placement]
            .spacing(section_gap)
            .width(Length::Fill);
        // The footer caption: an RPC error in the destructive role, else a
        // refusal that is not the name's (it disables Add), else the key
        // cap, in the secondary role.
        let refusal = add_virtual_refusal(draft, ctx.deck.model().catalog_revision, &self.outputs);
        let caption =
            add_virtual_form_refusal(draft, ctx.deck.model().catalog_revision, &self.outputs)
                .unwrap_or_else(|| format!("Up to {MAX_PAGE_KEYS} keys"));
        let status: Element<'a, Event> = if let Some(error) = self.add_virtual_error.as_ref() {
            OmText::new(error, skin)
                .role(TextRole::BodySmall)
                .color(skin.roles().destructive)
                .object_name(ids::ADD_VIRTUAL_ERROR)
                .wrap(Wrap::Word)
                .width(Length::Fill)
                .into()
        } else {
            OmText::new(caption, skin)
                .role(TextRole::BodySmall)
                .color(skin.roles().text_secondary)
                .object_name(ids::ADD_VIRTUAL_REASON)
                .wrap(Wrap::Word)
                .width(Length::Fill)
                .into()
        };
        let add = focus_button(
            ctx,
            "Add",
            ids::ADD_VIRTUAL_CONFIRM,
            ButtonVariant::Primary,
            refusal.is_none() && !self.busy,
            Event::AddVirtualConfirm,
        );
        let add = if add_virtual_name_refusal(draft).is_some() {
            add.accessible_description("Enter a name to add the deck")
        } else {
            add
        };
        let actions: [Element<'a, Event>; 2] = [
            focus_button(
                ctx,
                "Cancel",
                ids::ADD_VIRTUAL_CANCEL,
                ButtonVariant::Outline,
                !self.adding(),
                Event::AddVirtualCancel,
            )
            .into(),
            add.into(),
        ];
        let dialog = OmDialog::standard(body, Some("VIRTUAL DECK"), "Add virtual deck", skin)
            .object_name(ADD_VIRTUAL_ENTRY)
            .width(ADD_VIRTUAL_WIDTH)
            .footer(OmDialog::standard_footer_status(status, actions, skin))
            .dismiss_on_outside(false)
            .native_child(ctx.overlays.swallows_keys())
            .on_dismiss(|_| Event::AddVirtualCancel);
        // The standard dialogue draws its own scrim (no second backdrop).
        OverlayContent::new(dialog, Placement::Centered)
    }

    /// **Import device settings?** in Settings and
    /// **Restore device backup?** in the Control Desk sheet.
    #[expect(
        clippy::too_many_lines,
        reason = "both hosts' restore copy variants stay in one projection"
    )]
    fn import_dialog<'a>(&'a self, ctx: &ViewCtx<'a>) -> OverlayContent<'a, Event> {
        let skin = ctx.skin;
        let report = self
            .inspection
            .as_ref()
            .map(|result| result.inspection.parts());
        let compatible = report.is_some_and(|report| report.compatible);
        // The daemon's reason sentence.
        let reason = report.map_or("", |report| match report.compatibility {
            Compatibility::IdenticalType => "Identical device type",
            Compatibility::DifferentType => "Device type or capabilities differ",
        });
        let name = report.map_or("backup", |report| report.device_name.as_str());
        let mut body = Column::new().spacing(skin.metrics().space(14.0));
        let (title, width, affirmative) = match self.host {
            DevicesHost::Settings => {
                body = body.push(
                    OmText::new(
                        if compatible {
                            format!("Replace this device's settings with “{name}”?")
                        } else {
                            format!(
                                "This backup cannot be applied to the selected device. {reason}"
                            )
                        },
                        skin,
                    )
                    .wrap(Wrap::Word),
                );
                ("Restore device settings?", RESTORE_WIDTH, "Restore")
            }
            DevicesHost::LegacySheet => {
                body = body.push(
                    OmText::new(
                        if compatible {
                            format!("Replace this device's saved configuration with “{name}”?")
                        } else {
                            "This backup cannot be restored to the selected device.".to_owned()
                        },
                        skin,
                    )
                    .bold()
                    .wrap(Wrap::Word),
                );
                if let Some(report) = report {
                    body = body
                        .push(
                            OmText::new(
                                format!(
                                    "{} to {} · {reason}",
                                    report.source_model, report.target_model
                                ),
                                skin,
                            )
                            .wrap(Wrap::Word),
                        )
                        .push(OmText::new(
                            // Each noun is singular for 1.
                            format!(
                                "{} · {} · {} · {}",
                                counted(report.profile_count.get(), "profile"),
                                counted(report.page_count.get(), "page"),
                                counted(report.control_count.get(), "control"),
                                counted(report.resource_count.get(), "image resource")
                            ),
                            skin,
                        ));
                }
                if compatible {
                    body = body.push(
                        OmText::new(
                            "This replaces the saved configuration and may change the live layout.",
                            skin,
                        )
                        .color(skin.roles().text_secondary)
                        .wrap(Wrap::Word),
                    );
                }
                ("Restore device backup?", LEGACY_RESTORE_WIDTH, "Restore")
            }
        };
        let badge = OmBadge::new(
            if compatible {
                "Compatible backup"
            } else {
                "Incompatible backup"
            },
            skin,
        )
        .status(if compatible {
            BadgeStatus::Success
        } else {
            BadgeStatus::Danger
        })
        .object_name(ids::BADGE);
        body = body.push(badge);
        if let Some(plugins) = self
            .inspection
            .as_ref()
            .and_then(InspectionResult::plugin_settings_disclosure)
        {
            body = body.push(OmText::new(PLUGIN_SETTINGS_RESTORE_WARNING, skin).wrap(Wrap::Word));
            let labels = OmText::new(plugins, skin).wrap(Wrap::WordOrGlyph);
            let list = OmScrollView::new(labels, skin).height(Length::Shrink);
            body = body.push(container(list).max_height(skin.metrics().space(120.0)));
        }
        confirm_dialog(
            ctx,
            Confirm {
                entry: DEVICE_IMPORT_ENTRY,
                width,
                title: title.into(),
                body,
                affirmative,
                affirmative_id: ids::RESTORE_CONFIRM,
                variant: ButtonVariant::Primary,
                enabled: compatible && !self.busy,
                event: Event::ConfirmImport,
                secondary: None,
                legacy_keys: (self.host == DevicesHost::LegacySheet)
                    .then_some("Tab/← → choose · Return activates · Esc cancels"),
            },
        )
    }

    /// **Remove <name>** in Settings and **Remove remembered
    /// device?** in the Control Desk sheet.
    fn remove_dialog<'a>(&'a self, ctx: &ViewCtx<'a>) -> OverlayContent<'a, Event> {
        let skin = ctx.skin;
        let name = self
            .remove_target
            .as_ref()
            .map_or("device", |target| target.name.as_str());
        let is_virtual = self
            .remove_target
            .as_ref()
            .is_some_and(|target| target.is_virtual);
        let (title, body, width, affirmative) = match self.host {
            // One Forget chrome.
            DevicesHost::Settings => (
                format!("Forget {name}"),
                column![
                    OmText::new(
                        if is_virtual {
                            FORGET_VIRTUAL
                        } else {
                            FORGET_PHYSICAL
                        },
                        skin,
                    )
                    .wrap(Wrap::Word)
                ]
                .spacing(skin.metrics().space(12.0)),
                REMOVE_WIDTH,
                "Forget device",
            ),
            DevicesHost::LegacySheet => (
                "Remove remembered device?".to_owned(),
                {
                    let mut body =
                        column![OmText::new(
                        format!("Remove “{name}” and all of its saved Control Desk configuration?"),
                        skin,
                    )
                    .wrap(Wrap::Word)]
                        .spacing(skin.metrics().space(16.0));
                    if !is_virtual {
                        body = body.push(
                            OmText::new(
                                "Reconnect will identify it as a new device. Create a backup first if you may need this configuration again.",
                                skin,
                            )
                            .color(skin.roles().text_secondary)
                            .wrap(Wrap::Word),
                        );
                    }
                    body
                },
                LEGACY_REMOVE_WIDTH,
                "Remove",
            ),
        };
        confirm_dialog(
            ctx,
            Confirm {
                entry: DEVICE_REMOVE_ENTRY,
                width,
                title: title.into(),
                body,
                affirmative,
                affirmative_id: ids::REMOVE_CONFIRM,
                variant: ButtonVariant::Danger,
                enabled: !self.busy,
                event: Event::ConfirmRemove,
                secondary: None,
                legacy_keys: (self.host == DevicesHost::LegacySheet)
                    .then_some("Tab/← → choose · Return activates · Esc cancels"),
            },
        )
    }

    /// Forget on a connected set-up physical deck: the Forget
    /// chrome with **Back up…** leading the split footer.
    fn reset_dialog<'a>(&'a self, ctx: &ViewCtx<'a>) -> OverlayContent<'a, Event> {
        let skin = ctx.skin;
        let name = self
            .reset_target
            .as_ref()
            .map_or("deck", |target| target.name.as_str());
        let body = column![
            OmText::new(FORGET_PHYSICAL, skin).wrap(Wrap::Word),
            OmText::new(
                "Back up first if you may need this configuration again.",
                skin,
            )
            .role(TextRole::BodySmall)
            .color(skin.roles().text_secondary)
            .wrap(Wrap::Word),
        ]
        .spacing(skin.metrics().space(12.0));
        confirm_dialog(
            ctx,
            Confirm {
                entry: DEVICE_REMOVE_ENTRY,
                width: REMOVE_WIDTH,
                title: format!("Forget {name}").into(),
                body,
                affirmative: "Forget device",
                affirmative_id: ids::RESET_CONFIRM,
                variant: ButtonVariant::Danger,
                enabled: !self.busy,
                event: Event::ConfirmReset,
                secondary: Some(("Back up…", ids::RESET_EXPORT, Event::ResetExport)),
                legacy_keys: None,
            },
        )
    }
}
