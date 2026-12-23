//! Device settings form and action-card views.

use super::{
    Alignment, ArtworkClass, BackupCard, ButtonVariant, ChipKind, ColourTrimChannel, Column,
    DEVICE_SELECT_WIDTH, DeviceState, DevicesHost, DisplayState, Element, Event, FIT_CHOICES,
    FloatingWorkspace, FocusId, LEGACY_PREVIEW_HEIGHT, LEGACY_SHEET_HEIGHT, LEGACY_SHEET_WIDTH,
    Length, MAX_PAGE_KEYS, MenuEvent, MenuTarget, OmButton, OmChip, OmDialog, OmDivider,
    OmEmptyState, OmScrim, OmScrollView, OmSectionLabel, OmSelect, OmSlider, OmSwitchRow, OmTabs,
    OmText, OmTextInput, OverlayContent, PREVIEW_HEIGHT, PREVIEW_WIDTH, Placement, PowerState,
    Role, SAVER_CHOICES, SCOPE_COPY, SCREENSAVERS, SelectOption, SemanticWidget, Semantics, Space,
    State, SurfaceStatus, TOUCH_BRIGHTNESS_FLOOR, TabsVariant, TextRole, VISIBILITY_HELP, ViewCtx,
    VirtualPlacement, Wrap, awaiting_setup, backup_card, backup_card_copy, columns, container,
    content_image, coordinate_stepper, deck_display_name, deck_store_failure, device_count_label,
    device_selector_description, edge_key, edge_select_options, facts_line, fit_value,
    floating_workspace, focus_button, frame, grid_preview, ids, monitor_select_options, ordered,
    placement_key, placement_tabs, screensaver_key, sleep_options, sleep_value, stepper,
    surface_status_text, to_f64, valid_background, workspace_rows, workspace_select,
};
use iced::widget::{column, row};

impl State {
    pub fn view<'a>(&'a self, ctx: &ViewCtx<'a>) -> Element<'a, Event> {
        let skin = ctx.skin;
        let settings = self.host == DevicesHost::Settings;
        let compact = settings && super::super::body_is_compact(ctx.window_size.width);
        let mut content = Column::new().spacing(skin.metrics().space(14.0));
        if settings {
            content = content.push(self.top_bar(ctx));
        }
        let Some(device) = self.selected_device(ctx) else {
            content = content.push(
                OmEmptyState::new("", skin)
                    .description("No Stream Deck found. Plug one in and it appears here.")
                    .object_name(ids::EMPTY),
            );
            return container(content)
                .padding(skin.metrics().space(16.0))
                .width(Length::Fill)
                .height(Length::Fill)
                .into();
        };
        let parts = device.parts();
        content = content.push(self.identity(ctx, device));
        if awaiting_setup(device) {
            // The unprepared form:
            // identity, the set-up banner and, for a virtual
            // deck, its on-screen surface; no display, sleep, screensaver or
            // backup.
            content = content.push(self.unprepared_banner(ctx, device));
            if parts.is_virtual {
                content = content.push(self.virtual_surface(ctx, device));
            }
        } else {
            if !parts.connected {
                content = content.push(
                    OmText::new(
                        // A deck without a display has no display or sleep
                        // to change.
                        if parts.capabilities.visual {
                            "Offline. Changes to display and sleep apply when this deck reconnects."
                        } else {
                            "Offline. Changes apply when this deck reconnects."
                        },
                        skin,
                    )
                    .role(TextRole::BodySmall)
                    .color(skin.roles().text_secondary)
                    .object_name(ids::OFFLINE),
                );
            }
            if parts.is_virtual {
                content = content.push(self.virtual_surface(ctx, device));
            } else if parts.capabilities.visual {
                // A deck without a display (the Pedal) has no brightness,
                // sleep or screensaver to set, as a virtual deck has none.
                // Display and Device protection sit in two aligned columns;
                // compact width stacks them.
                content = content.push(columns(
                    skin,
                    compact,
                    self.display(ctx, device),
                    self.protection(ctx, device),
                ));
            }
            content = content.push(if settings {
                self.backup_cards(ctx, device, compact)
            } else {
                self.backup(ctx, device)
            });
        }
        let form = OmScrollView::new(
            container(content)
                .padding(u16::try_from(skin.metrics().panel_padding).unwrap_or(u16::MAX))
                .width(Length::Fill),
            skin,
        )
        .focus_reveal_id(ids::FORM_SCROLL);
        // The action bar is anchored to the bottom, not part of the
        // scrolling form.
        let body = column![
            form.height(Length::Fill),
            container(self.actions(ctx, device))
                .padding(
                    iced::Padding::ZERO
                        .right(skin.metrics().space(18.0))
                        .bottom(skin.metrics().space(18.0))
                        .left(skin.metrics().space(18.0)),
                )
                .width(Length::Fill),
        ]
        .height(Length::Fill);
        let mut semantics = Semantics::new("XControlDevicesSettings", Role::Group);
        semantics.object_name = Some("settingsControlSection".to_owned());
        SemanticWidget::new(semantics, body).into()
    }

    /// The Control Desk sheet: **Device settings · <device>**, the status line
    /// under it, the same form without the selector, and **Close** (Alt+O).
    #[must_use]
    pub fn route_sheet<'a>(&'a self, ctx: &ViewCtx<'a>) -> OverlayContent<'a, Event> {
        let skin = ctx.skin;
        let device = self.selected_device(ctx);
        let name = device.map_or("device", |device| device.parts().name.as_str());
        let close = FocusId(ids::ROUTE_CLOSE.to_owned());
        let header = column![
            OmText::new(format!("Device settings · {name}"), skin)
                .role(TextRole::Title)
                .bold(),
            OmText::new(
                device.map_or_else(String::new, |device| self.status_line(device)),
                skin,
            )
            .role(TextRole::BodySmall)
            .color(skin.roles().text_secondary)
            .object_name(ids::STATUS),
        ]
        .spacing(skin.metrics().space(2.0))
        .padding(skin.metrics().space(16.0));
        let footer = row![
            OmText::new("Alt+O / Esc: Close", skin)
                .role(TextRole::BodySmall)
                .color(skin.roles().text_secondary)
                .width(Length::Fill),
            OmButton::new("Close", skin)
                .variant(ButtonVariant::Outline)
                .mnemonic("o")
                .object_name(ids::ROUTE_CLOSE)
                .focus(close.clone(), ctx.focus.is_focused(&close)) // clone: the button owns its focus id.
                .ring_visible(ctx.focus.shows_ring(&close))
                .on_press(Event::CloseRoute),
        ]
        .align_y(Alignment::Center)
        .padding(skin.metrics().space(16.0));
        let dialog = OmDialog::new(self.view(ctx), skin)
            .object_name(ids::ROUTE)
            .title(format!("Device settings · {name}"))
            .width(LEGACY_SHEET_WIDTH.min((ctx.window_size.width - 40.0).max(0.0)))
            .height(LEGACY_SHEET_HEIGHT.min((ctx.window_size.height - 40.0).max(0.0)))
            .header(header)
            .footer(footer)
            .dismiss_on_outside(false)
            .native_child(ctx.overlays.swallows_keys())
            .on_dismiss(|_| Event::CloseRoute);
        OverlayContent::new(dialog, Placement::Centered).backdrop(OmScrim::new(skin))
    }

    /// `controlDevicesTopBar`: the device selector at the left, the
    /// count, and **Add virtual deck…** at the right edge.
    fn top_bar<'a>(&'a self, ctx: &ViewCtx<'a>) -> Element<'a, Event> {
        let skin = ctx.skin;
        let rows = ordered(&ctx.deck.model().devices);
        let options: Vec<SelectOption<'a>> = rows
            .iter()
            .map(|device| {
                SelectOption::new(
                    device.parts().device_id.to_string(),
                    deck_display_name(device),
                )
                .description(device_selector_description(
                    device,
                    &ctx.deck.model().devices,
                    true,
                ))
            })
            .collect();
        let selected = self
            .selected
            .as_ref()
            .map_or_else(String::new, ToString::to_string);
        let id = FocusId(ids::SELECT.to_owned());
        let menu_open = self
            .menu
            .as_ref()
            .is_some_and(|open| open.target == MenuTarget::Device);
        row![
            OmSelect::new(options, selected, skin)
                .app(true)
                .open(menu_open)
                .placeholder("No known devices")
                .enabled_action(!rows.is_empty())
                .width(Length::Fixed(DEVICE_SELECT_WIDTH))
                .accessible_name("Device")
                .object_name(ids::SELECT)
                .focus(id.clone(), ctx.focus.is_focused(&id)) // clone: the selector owns its focus id.
                .ring_visible(ctx.focus.shows_ring(&id))
                .on_open(|anchor| Event::OpenMenu(MenuTarget::Device, anchor))
                .on_close(Event::Menu(MenuTarget::Device, MenuEvent::Close)),
            OmText::new(device_count_label(rows.len()), skin)
                .role(TextRole::BodySmall)
                .color(skin.roles().text_secondary)
                .object_name(ids::COUNT),
            Space::new().width(Length::Fill),
            focus_button(
                ctx,
                "Add virtual deck…",
                ids::ADD_VIRTUAL,
                ButtonVariant::Outline,
                !self.busy,
                Event::OpenAddVirtual,
            ),
        ]
        .spacing(skin.metrics().space(14.0))
        .align_y(Alignment::Center)
        .into()
    }

    /// Identity: NAME, the facts
    /// line and, in Settings, the status line with its dot under it
    /// (the Control Desk sheet carries the status in its header).
    fn identity<'a>(&'a self, ctx: &ViewCtx<'a>, device: &'a DeviceState) -> Element<'a, Event> {
        let skin = ctx.skin;
        let parts = device.parts();
        let name = self.name_draft.as_deref().unwrap_or(parts.name.as_str());
        let name_id = FocusId(ids::NAME.to_owned());
        let mut identity = column![
            OmSectionLabel::new("NAME", skin).caption(),
            OmTextInput::new(name, skin)
                .placeholder(parts.model.as_str())
                .accessible_name("Device name")
                .object_name(ids::NAME)
                .width(Length::Fill)
                .focus(name_id.clone(), ctx.focus.is_focused(&name_id)) // clone: the field owns its focus id.
                .ring_visible(ctx.focus.shows_ring(&name_id))
                .on_focus(Event::FieldFocused(ids::NAME))
                .on_edit(Event::NameEdited)
                .on_accept(Event::NameCommit)
                .on_editing_finished(Event::NameCommit),
            OmText::new(facts_line(device), skin)
                .role(TextRole::BodySmall)
                .color(skin.roles().text_secondary)
                .object_name(ids::IDENTITY),
        ]
        .spacing(skin.metrics().space(4.0));
        if self.host == DevicesHost::Settings {
            let dot = if parts.connected {
                skin.roles().green
            } else {
                skin.roles().text_secondary
            };
            let mut semantics = Semantics::new("XStatusDot", Role::Generic);
            semantics.object_name = Some(ids::STATUS_DOT.to_owned());
            identity = identity.push(
                row![
                    SemanticWidget::new(
                        semantics,
                        OmChip::new(Space::new(), ChipKind::StatusDot(dot), skin)
                    ),
                    OmText::new(self.status_line(device), skin)
                        .role(TextRole::BodySmall)
                        .color(skin.roles().text_secondary)
                        .object_name(ids::STATUS),
                ]
                .spacing(skin.metrics().space(6.0))
                .align_y(Alignment::Center),
            );
        }
        identity.into()
    }

    /// The unprepared banner: the persistence banner's chip with the
    /// informational accent.
    /// In Settings it reads "This deck is not set up yet." and offers
    /// **Restore from backup…** and
    /// the primary **Add as new deck**, connected only. The Control Desk sheet keeps its hint; a virtual deck and
    /// a deck without a display have no display, sleep or screensaver
    /// settings, so its wording names what set-up gives them. While deckd's
    /// `deck_state` store has failed, every attached deck is listed
    /// unprepared although nothing can set it up:
    /// the banner then carries that store's problem in the
    /// destructive role, worded as the shell's store banner words it
    /// with no actions.
    fn unprepared_banner<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        device: &'a DeviceState,
    ) -> Element<'a, Event> {
        const SETTINGS: &str = "This deck is not set up yet.";
        const PHYSICAL: &str = "Not set up yet. Set it up in the Control Desk to configure its display, sleep and screensaver.";
        // A virtual deck and a deck without a display (the Pedal) have no
        // display, sleep or screensaver to configure.
        const KEYS_ONLY: &str =
            "Not set up yet. Set it up in the Control Desk to choose what its keys do.";
        let skin = ctx.skin;
        let failure = deck_store_failure(ctx.deck.model());
        let (text, severity, object, component_type) = match failure {
            Some(status) => (
                crate::screens::shell::banner::entry_text(status),
                skin.roles().destructive,
                ids::STORE_PROBLEM,
                "XDeviceStoreProblem",
            ),
            None => (
                if self.host == DevicesHost::Settings {
                    SETTINGS
                } else if device.parts().is_virtual || !device.parts().capabilities.visual {
                    KEYS_ONLY
                } else {
                    PHYSICAL
                }
                .to_owned(),
                skin.roles().accent,
                ids::UNPREPARED_BANNER,
                "XDeviceUnpreparedBanner",
            ),
        };
        let mut semantics = Semantics::new(component_type, Role::Generic);
        semantics.object_name = Some(object.to_owned());
        semantics.name = Some(text.clone()); // clone: the node's name repeats the text.
        let mut line = row![SemanticWidget::new(
            semantics,
            OmText::new(text, skin)
                .role(TextRole::BodySmall)
                .wrap(Wrap::Word)
                .width(Length::Fill),
        )]
        .spacing(skin.metrics().space(8.0))
        .align_y(Alignment::Center);
        if self.host == DevicesHost::Settings && failure.is_none() {
            line = line
                .push(focus_button(
                    ctx,
                    "Restore from backup…",
                    ids::BANNER_RESTORE,
                    ButtonVariant::Outline,
                    device.parts().connected && !self.busy,
                    Event::RestoreFromBackup,
                ))
                .push(focus_button(
                    ctx,
                    "Add as new deck",
                    ids::ADD_AS_NEW,
                    ButtonVariant::Primary,
                    device.parts().connected && !self.busy,
                    Event::AddAsNewDeck,
                ));
        }
        let strip = OmChip::new(
            container(line)
                .width(Length::Fill)
                .padding([skin.metrics().space(6.0), skin.metrics().space(10.0)]),
            ChipKind::Banner(severity),
            skin,
        );
        container(strip).width(Length::Fill).into()
    }

    /// The on-screen deck panel: two
    /// columns, SHAPE (COLUMNS and ROWS with the live PREVIEW) and LOOK
    /// (KEY SIZE, OPACITY) on the left, PLACEMENT (Docked / Floating, EDGE
    /// and MONITOR or MONITOR, X and Y, then Show/Hide with its help and
    /// the surface status) on the right; then KEYBOARD SHORTCUT, the bind
    /// snippet with Copy. Compact width stacks the columns.
    #[expect(
        clippy::too_many_lines,
        reason = "the on-screen deck section keeps its related live controls in one projection"
    )]
    fn virtual_surface<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        device: &'a DeviceState,
    ) -> Element<'a, Event> {
        let skin = ctx.skin;
        let Some(surface) = device.parts().settings.parts().virtual_surface.as_ref() else {
            return Space::new().into();
        };
        let compact = self.host == DevicesHost::Settings
            && super::super::body_is_compact(ctx.window_size.width);
        let key_id = FocusId(ids::VIRTUAL_KEY_SIZE.to_owned());
        let opacity_id = FocusId(ids::VIRTUAL_OPACITY.to_owned());
        let placement_id = FocusId(ids::VIRTUAL_PLACEMENT.to_owned());
        let edge_id = FocusId(ids::VIRTUAL_EDGE.to_owned());
        let monitor_id = FocusId(ids::VIRTUAL_MONITOR.to_owned());
        let edge_open = self
            .menu
            .as_ref()
            .is_some_and(|menu| menu.target == MenuTarget::VirtualEdge);
        let monitor_open = self
            .menu
            .as_ref()
            .is_some_and(|menu| menu.target == MenuTarget::VirtualMonitor);
        let capabilities = &device.parts().capabilities;
        let grid_columns = i64::try_from(capabilities.key_columns.get()).unwrap_or(1);
        let grid_rows = i64::try_from(capabilities.key_rows.get()).unwrap_or(1);
        // SHAPE: the stored grid, reshaped through deckd's
        // `deck.device.reshapeVirtual`; each step is one
        // request, so the steppers wait while one is in flight.
        let cap = i64::try_from(MAX_PAGE_KEYS).unwrap_or(i64::MAX);
        let idle = !self.busy;
        let mut shape = column![
            OmSectionLabel::new("SHAPE", skin),
            row![
                stepper(
                    ctx,
                    "COLUMNS",
                    grid_columns,
                    (
                        ids::VIRTUAL_COLUMNS,
                        ids::VIRTUAL_COLUMNS_DOWN,
                        ids::VIRTUAL_COLUMNS_UP
                    ),
                    (
                        idle && grid_columns > 1,
                        idle && grid_columns < 8
                            && (grid_columns + 1).saturating_mul(grid_rows) <= cap
                    ),
                    Event::VirtualColumns,
                ),
                stepper(
                    ctx,
                    "ROWS",
                    grid_rows,
                    (
                        ids::VIRTUAL_ROWS,
                        ids::VIRTUAL_ROWS_DOWN,
                        ids::VIRTUAL_ROWS_UP
                    ),
                    (
                        idle && grid_rows > 1,
                        idle && grid_rows < 8 && grid_columns.saturating_mul(grid_rows + 1) <= cap
                    ),
                    Event::VirtualRows,
                ),
                column![
                    OmSectionLabel::new("PREVIEW", skin),
                    grid_preview(skin, grid_columns, grid_rows, ids::VIRTUAL_PREVIEW),
                ]
                .spacing(skin.metrics().space(4.0))
                .width(Length::Fill),
            ]
            .spacing(skin.metrics().space(10.0)),
        ]
        .spacing(skin.metrics().space(6.0));
        if let Some((_, refusal)) = self
            .shape_error
            .as_ref()
            .filter(|(id, _)| *id == device.parts().device_id)
        {
            shape = shape.push(
                OmText::new(refusal.as_str(), skin)
                    .role(TextRole::BodySmall)
                    .color(skin.roles().destructive)
                    .object_name(ids::VIRTUAL_SHAPE_ERROR)
                    .wrap(Wrap::Word),
            );
        }
        let look = column![
            OmSectionLabel::new("LOOK", skin),
            column![
                OmSectionLabel::new("KEY SIZE", skin),
                OmSlider::new(
                    to_f64(self.virtual_key_size.shown(surface.key_size.get())),
                    skin,
                )
                .range(48.0, 160.0)
                .step(1.0)
                .keyboard(1.0)
                .suffix(" px")
                .width(Length::Fill)
                .object_name(ids::VIRTUAL_KEY_SIZE)
                .focus(key_id.clone(), ctx.focus.is_focused(&key_id)) // clone: the slider owns its focus id.
                .ring_visible(ctx.focus.shows_ring(&key_id))
                .on_move(Event::VirtualKeySize),
            ]
            .spacing(skin.metrics().space(6.0)),
            column![
                OmSectionLabel::new("OPACITY", skin),
                OmSlider::new(
                    to_f64(self.virtual_opacity.shown(surface.opacity.get())),
                    skin,
                )
                .range(20.0, 100.0)
                .step(1.0)
                .keyboard(1.0)
                .suffix(" %")
                .width(Length::Fill)
                .object_name(ids::VIRTUAL_OPACITY)
                .focus(opacity_id.clone(), ctx.focus.is_focused(&opacity_id)) // clone: the slider owns its focus id.
                .ring_visible(ctx.focus.shows_ring(&opacity_id))
                .on_move(Event::VirtualOpacity),
            ]
            .spacing(skin.metrics().space(6.0)),
        ]
        .spacing(skin.metrics().space(10.0));
        // PLACEMENT: the segments on their own line, then EDGE and MONITOR
        // (Docked) or MONITOR (Floating), which always names an output.
        let monitor = column![
            OmSectionLabel::new("MONITOR", skin),
            OmSelect::new(
                monitor_select_options(&self.monitors, &self.outputs, surface.monitor.as_str()),
                surface.monitor.as_str(),
                skin
            )
            .width(Length::Fill)
            .open(monitor_open)
            .placeholder("Monitors unavailable")
            .accessible_name("Virtual deck monitor")
            .object_name(ids::VIRTUAL_MONITOR)
            .focus(monitor_id.clone(), ctx.focus.is_focused(&monitor_id)) // clone: the select owns its focus id.
            .ring_visible(ctx.focus.shows_ring(&monitor_id))
            .on_open(|anchor| Event::OpenMenu(MenuTarget::VirtualMonitor, anchor))
            .on_close(Event::Menu(MenuTarget::VirtualMonitor, MenuEvent::Close)),
        ]
        .spacing(skin.metrics().space(6.0))
        .width(Length::Fill);
        let floating = surface.placement == VirtualPlacement::Floating;
        let placement_fields: Element<'a, Event> = if floating {
            column![
                monitor,
                workspace_select(
                    ctx,
                    workspace_rows(
                        &self.outputs,
                        surface.monitor.as_str(),
                        surface.workspace.as_str()
                    ),
                    surface.workspace.as_str(),
                    ids::VIRTUAL_WORKSPACE,
                    MenuTarget::VirtualWorkspace,
                    self.menu
                        .as_ref()
                        .is_some_and(|menu| menu.target == MenuTarget::VirtualWorkspace),
                ),
            ]
            .spacing(skin.metrics().space(10.0))
            .into()
        } else {
            row![
                column![
                    OmSectionLabel::new("EDGE", skin),
                    OmSelect::new(edge_select_options(), edge_key(surface.edge), skin)
                        .width(Length::Fill)
                        .open(edge_open)
                        .accessible_name("Virtual deck edge")
                        .object_name(ids::VIRTUAL_EDGE)
                        .focus(edge_id.clone(), ctx.focus.is_focused(&edge_id)) // clone: the select owns its focus id.
                        .ring_visible(ctx.focus.shows_ring(&edge_id))
                        .on_open(|anchor| Event::OpenMenu(MenuTarget::VirtualEdge, anchor))
                        .on_close(Event::Menu(MenuTarget::VirtualEdge, MenuEvent::Close)),
                ]
                .spacing(skin.metrics().space(6.0))
                .width(Length::Fill),
                monitor,
            ]
            .spacing(skin.metrics().space(10.0))
            .into()
        };
        let status = self
            .virtual_status
            .as_ref()
            .filter(|(id, _)| id == &device.parts().device_id)
            .map(|(_, status)| status);
        let on_screen = surface.visible && status.is_some_and(SurfaceStatus::is_running);
        let status_text = surface_status_text(status, surface.visible, surface.monitor.as_str());
        // A docked deck whose monitor names no workspace, with none stored,
        // cannot go floating: Floating is disabled, and says why.
        let floating_unavailable = !floating
            && floating_workspace(&self.outputs, surface) == FloatingWorkspace::Unavailable;
        let mut placement = column![
            OmSectionLabel::new("PLACEMENT", skin),
            OmTabs::new(
                placement_tabs(floating_unavailable),
                placement_key(surface.placement),
                skin
            )
            .variant(TabsVariant::Segmented)
            .app(true)
            .object_name(ids::VIRTUAL_PLACEMENT)
            .focus(
                placement_id.clone(), // clone: the tabs own their focus id.
                ctx.focus.is_focused(&placement_id)
            )
            .ring_visible(ctx.focus.shows_ring(&placement_id))
            .on_activate(Event::VirtualPlacement),
        ]
        .spacing(skin.metrics().space(10.0));
        if floating_unavailable {
            placement = placement.push(
                OmText::new("Workspaces unavailable", skin)
                    .role(TextRole::BodySmall)
                    .color(skin.roles().text_secondary)
                    .object_name(ids::VIRTUAL_PLACEMENT_REASON)
                    .wrap(Wrap::Word)
                    .width(Length::Fill),
            );
        }
        placement = placement.push(placement_fields);
        if floating {
            placement = placement.push(
                row![
                    coordinate_stepper(
                        ctx,
                        "X",
                        self.virtual_x.shown(surface.x.get()),
                        ids::VIRTUAL_X,
                        ids::VIRTUAL_X_DOWN,
                        ids::VIRTUAL_X_UP,
                        Event::VirtualX,
                    ),
                    coordinate_stepper(
                        ctx,
                        "Y",
                        self.virtual_y.shown(surface.y.get()),
                        ids::VIRTUAL_Y,
                        ids::VIRTUAL_Y_DOWN,
                        ids::VIRTUAL_Y_UP,
                        Event::VirtualY,
                    ),
                ]
                .spacing(skin.metrics().space(10.0)),
            );
        }
        placement = placement
            .push(
                row![
                    focus_button(
                        ctx,
                        if on_screen { "Hide" } else { "Show" },
                        ids::VIRTUAL_VISIBILITY,
                        ButtonVariant::Outline,
                        !self.busy,
                        Event::VirtualVisibility(!on_screen),
                    ),
                    OmText::new(VISIBILITY_HELP, skin)
                        .role(TextRole::BodySmall)
                        .color(skin.roles().text_secondary)
                        .object_name(ids::VIRTUAL_VISIBILITY_HELP)
                        .wrap(Wrap::Word)
                        .width(Length::Fill),
                ]
                .spacing(skin.metrics().space(8.0))
                .align_y(Alignment::Center),
            )
            .push(
                OmText::new(status_text, skin)
                    .role(TextRole::BodySmall)
                    .color(skin.roles().text_secondary)
                    .object_name(ids::VIRTUAL_STATUS),
            );
        if let Some(error) = self.virtual_error.as_ref() {
            placement = placement.push(
                OmText::new(error, skin)
                    .role(TextRole::BodySmall)
                    .color(skin.roles().destructive)
                    .object_name(ids::VIRTUAL_ERROR)
                    .wrap(Wrap::Word),
            );
        }
        let bind = ctx
            .platform
            .virtual_deck
            .bind(device.parts().device_id.as_str());
        let shortcut = column![
            OmSectionLabel::new("KEYBOARD SHORTCUT", skin),
            row![
                OmText::new(bind, skin)
                    .role(TextRole::BodySmall)
                    .object_name(ids::VIRTUAL_BIND)
                    .wrap(Wrap::Word)
                    .width(Length::Fill),
                focus_button(
                    ctx,
                    "Copy",
                    ids::VIRTUAL_COPY,
                    ButtonVariant::Outline,
                    true,
                    Event::CopyVirtualBind,
                ),
            ]
            .spacing(skin.metrics().space(8.0))
            .align_y(Alignment::Center),
            OmText::new(ctx.platform.virtual_deck.bind_help(), skin)
                .role(TextRole::BodySmall)
                .color(skin.roles().text_secondary),
        ]
        .spacing(skin.metrics().space(6.0));
        let mut semantics = Semantics::new("XVirtualDeckPanel", Role::Group);
        semantics.object_name = Some(ids::VIRTUAL_SECTION.to_owned());
        semantics.name = Some("On-screen deck".to_owned());
        SemanticWidget::new(
            semantics,
            column![
                columns(
                    skin,
                    compact,
                    column![shape, look]
                        .spacing(skin.metrics().space(14.0))
                        .into(),
                    placement.into(),
                ),
                shortcut,
            ]
            .spacing(skin.metrics().space(14.0)),
        )
        .into()
    }

    /// DISPLAY.
    fn display<'a>(&'a self, ctx: &ViewCtx<'a>, device: &'a DeviceState) -> Element<'a, Event> {
        let skin = ctx.skin;
        let parts = device.parts();
        let daemon = u8::try_from(parts.settings.parts().brightness.get()).unwrap_or_default();
        let brightness_id = FocusId(ids::BRIGHTNESS.to_owned());
        // `enabled: view.connected`: without its move handler the slider
        // takes no input.
        let mut slider = OmSlider::new(f64::from(self.brightness.shown(daemon)), skin)
            .enabled_action(parts.connected)
            .range(0.0, 100.0)
            .step(5.0)
            .keyboard(5.0)
            .suffix(" %")
            .width(Length::Fill)
            .object_name(ids::BRIGHTNESS)
            .focus(brightness_id.clone(), ctx.focus.is_focused(&brightness_id)) // clone: the slider owns its focus id.
            .ring_visible(ctx.focus.shows_ring(&brightness_id));
        if parts.connected {
            slider = slider.on_move(Event::Brightness);
        }
        let mut display = column![
            OmSectionLabel::new("DISPLAY", skin),
            OmSectionLabel::new("BRIGHTNESS", skin),
            slider,
        ]
        .spacing(skin.metrics().space(10.0));
        if let Some(stored) = parts.settings.parts().touch_brightness {
            display = display.push(self.touch_brightness_row(ctx, stored.get(), parts.connected));
        }
        if let Some(trim) = parts.settings.parts().colour_trim {
            display = display.push(self.colour_trim_group(ctx, device, trim));
        }
        if parts.capabilities.touch_strip {
            let swipe_id = FocusId(ids::SWIPE.to_owned());
            let mut swipe = OmSwitchRow::new(
                "Swipe changes page",
                parts.settings.parts().swipe_changes_page,
                skin,
            )
            .enabled_action(parts.connected)
            .description("Swipe the touch strip left or right to change page.")
            .object_name(ids::SWIPE)
            .focus(swipe_id.clone(), ctx.focus.is_focused(&swipe_id)) // clone: the switch owns its focus id.
            .ring_visible(ctx.focus.shows_ring(&swipe_id));
            if parts.connected {
                swipe = swipe.on_toggle(Event::ToggleSwipe);
            }
            display = display.push(swipe);
        }
        display.into()
    }

    fn colour_trim_group<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        device: &'a DeviceState,
        trim: myxstream_ipc::dto::deck::device::ColourTrim,
    ) -> Element<'a, Event> {
        let skin = ctx.skin;
        let parts = device.parts();
        let values = [
            trim.red.get(),
            trim.green.get(),
            trim.blue.get(),
            trim.gamma.get(),
        ];
        let reset_enabled = parts.connected && values != [100; 4];
        let content = column![
            OmSectionLabel::new("COLOUR TRIM", skin),
            self.colour_trim_slider(ctx, ColourTrimChannel::Red, values[0]),
            self.colour_trim_slider(ctx, ColourTrimChannel::Green, values[1]),
            self.colour_trim_slider(ctx, ColourTrimChannel::Blue, values[2]),
            self.colour_trim_slider(ctx, ColourTrimChannel::Gamma, values[3]),
            focus_button(
                ctx,
                "Reset",
                ids::COLOUR_TRIM_RESET,
                ButtonVariant::Outline,
                reset_enabled,
                Event::ColourTrimReset,
            ),
            OmText::new(
                "Adjusts what this deck's display shows, to match another deck by eye. Colours stored in a profile do not change.",
                skin,
            )
            .role(TextRole::BodySmall)
            .color(skin.roles().text_secondary)
            .object_name(ids::COLOUR_TRIM_HELP)
            .wrap(Wrap::Word)
            .width(Length::Fill),
        ]
        .spacing(skin.metrics().space(3.0));
        let mut semantics = Semantics::new("ColourTrim", Role::Group);
        semantics.object_name = Some(ids::COLOUR_TRIM.to_owned());
        semantics.name = Some("Colour trim".to_owned());
        SemanticWidget::new(semantics, content).into()
    }

    fn colour_trim_slider<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        channel: ColourTrimChannel,
        daemon: i64,
    ) -> Element<'a, Event> {
        let (label, id) = match channel {
            ColourTrimChannel::Red => ("RED", ids::COLOUR_TRIM_RED),
            ColourTrimChannel::Green => ("GREEN", ids::COLOUR_TRIM_GREEN),
            ColourTrimChannel::Blue => ("BLUE", ids::COLOUR_TRIM_BLUE),
            ColourTrimChannel::Gamma => ("GAMMA", ids::COLOUR_TRIM_GAMMA),
        };
        let shown = self.colour_trim_shown(channel, daemon);
        let (minimum, maximum) = channel.range();
        let focus = FocusId(id.to_owned());
        #[expect(clippy::cast_precision_loss, reason = "small bounded display values")]
        let (shown_value, minimum, maximum, step) = if channel == ColourTrimChannel::Gamma {
            (shown as f64 / 100.0, 0.70, 1.30, 0.01)
        } else {
            (shown as f64, minimum as f64, maximum as f64, 1.0)
        };
        let mut slider = OmSlider::new(shown_value, ctx.skin)
            .enabled_action(
                self.selected_device(ctx)
                    .is_some_and(|device| device.parts().connected),
            )
            .range(minimum, maximum)
            .step(step)
            .keyboard(step)
            .width(Length::Fill)
            .object_name(id)
            .focus(focus.clone(), ctx.focus.is_focused(&focus)) // clone: the slider owns its focus id.
            .ring_visible(ctx.focus.shows_ring(&focus));
        if channel == ColourTrimChannel::Gamma {
            // Reserve the same five-character readout width as "100 %" so
            // every colour-trim track has exactly the same length.
            slider = slider
                .readout_characters(5)
                .readout(format!("{shown_value:.2}"));
        } else {
            slider = slider.suffix(" %");
        }
        if self
            .selected_device(ctx)
            .is_some_and(|device| device.parts().connected)
        {
            slider = slider.on_move(move |value| Event::ColourTrim(channel, value));
        }
        column![OmSectionLabel::new(label, ctx.skin), slider]
            .spacing(ctx.skin.metrics().space(4.0))
            .into()
    }

    /// TOUCH LIGHT BRIGHTNESS: only on a
    /// deck whose settings carry it (touch points: the Neo), directly under
    /// BRIGHTNESS. Whole percent while dragging, ←/→ by 5, "Off" below the
    /// floor; it stores on release and on each step.
    fn touch_brightness_row<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        stored: i64,
        connected: bool,
    ) -> Element<'a, Event> {
        let skin = ctx.skin;
        let id = FocusId(ids::TOUCH_BRIGHTNESS.to_owned());
        let shown = self.touch_brightness.shown(stored);
        #[expect(clippy::cast_precision_loss, reason = "a percentage, 0 to 100")]
        let mut slider = OmSlider::new(shown as f64, skin)
            .enabled_action(connected)
            .range(0.0, 100.0)
            .step(1.0)
            .keyboard(5.0)
            .suffix(" %")
            .width(Length::Fill)
            .object_name(ids::TOUCH_BRIGHTNESS)
            .focus(id.clone(), ctx.focus.is_focused(&id)) // clone: the slider owns its focus id.
            .ring_visible(ctx.focus.shows_ring(&id));
        if shown < TOUCH_BRIGHTNESS_FLOOR {
            slider = slider.readout("Off");
        }
        if connected {
            slider = slider
                .on_move(Event::TouchBrightness)
                .on_commit(Event::TouchBrightnessCommit);
        }
        column![
            OmSectionLabel::new("TOUCH LIGHT BRIGHTNESS", skin),
            slider,
            OmText::new(
                format!(
                    "The lights under the two touch points. Below {TOUCH_BRIGHTNESS_FLOOR} % they are off."
                ),
                skin
            )
            .role(TextRole::BodySmall)
            .color(skin.roles().text_secondary)
            .object_name(ids::TOUCH_BRIGHTNESS_HELP)
            .wrap(Wrap::Word),
        ]
        .spacing(skin.metrics().space(10.0))
        .into()
    }

    /// DEVICE PROTECTION.
    #[expect(
        clippy::too_many_lines,
        reason = "device protection controls are composed together in display order"
    )]
    fn protection<'a>(&'a self, ctx: &ViewCtx<'a>, device: &'a DeviceState) -> Element<'a, Event> {
        let skin = ctx.skin;
        let parts = device.parts();
        let saver = &parts.settings.parts().screensaver;
        let connected = parts.connected;
        let saver_key = screensaver_key(device);
        let sleeping = parts.display.parts().state == DisplayState::Sleeping;
        let open = |target| self.menu.as_ref().is_some_and(|menu| menu.target == target);
        let sleep_id = FocusId(ids::SLEEP.to_owned());
        let timeout_id = FocusId(ids::SAVER_TIMEOUT.to_owned());
        let saver_id = FocusId(ids::SAVER.to_owned());
        let sleep_value = sleep_value(device);
        let lock_unavailable = sleep_value == "lock"
            && ctx
                .deck
                .model()
                .status
                .as_ref()
                .is_some_and(|status| !status.parts().session_lock.available);
        let mut sleep_column = column![
            OmSectionLabel::new("SLEEP AFTER", skin),
            OmSelect::new(
                sleep_options(device)
                    .into_iter()
                    .map(|(value, label)| SelectOption::new(value, label)),
                sleep_value,
                skin,
            )
            .width(Length::Fill)
            .open(open(MenuTarget::Sleep))
            .enabled_action(connected)
            .accessible_name("Sleep after")
            .object_name(ids::SLEEP)
            .focus(sleep_id.clone(), ctx.focus.is_focused(&sleep_id)) // clone: the selector owns its focus id.
            .ring_visible(ctx.focus.shows_ring(&sleep_id))
            .on_open(|anchor| Event::OpenMenu(MenuTarget::Sleep, anchor))
            .on_close(Event::Menu(MenuTarget::Sleep, MenuEvent::Close)),
        ]
        .spacing(skin.metrics().space(10.0))
        .width(Length::Fill);
        if lock_unavailable {
            sleep_column = sleep_column.push(
                OmText::new(
                    "Lock detection is unavailable on this desktop; the deck will not sleep on lock.",
                    skin,
                )
                .role(TextRole::BodySmall)
                .color(skin.roles().text_secondary)
                .object_name(ids::LOCK_NOTICE)
                .wrap(Wrap::Word),
            );
        }
        let timeout_column = column![
            OmSectionLabel::new("SCREENSAVER AFTER", skin),
            OmSelect::new(
                SAVER_CHOICES
                    .iter()
                    .map(|(value, label, _)| SelectOption::new(*value, *label)),
                saver.timeout_minutes.minutes().to_string(),
                skin,
            )
            .width(Length::Fill)
            .open(open(MenuTarget::SaverTimeout))
            .enabled_action(connected && saver_key != "off")
            .accessible_name("Screensaver after")
            .object_name(ids::SAVER_TIMEOUT)
            .focus(timeout_id.clone(), ctx.focus.is_focused(&timeout_id)) // clone: the selector owns its focus id.
            .ring_visible(ctx.focus.shows_ring(&timeout_id))
            .on_open(|anchor| Event::OpenMenu(MenuTarget::SaverTimeout, anchor))
            .on_close(Event::Menu(MenuTarget::SaverTimeout, MenuEvent::Close)),
        ]
        .spacing(skin.metrics().space(10.0))
        .width(Length::Fill);
        let mut protection = column![
            OmSectionLabel::new("DEVICE PROTECTION", skin),
            row![sleep_column, timeout_column].spacing(skin.metrics().space(10.0)),
            row![
                OmText::new(
                    "Sleep only blanks the display. The first key, dial or touch wakes it and is not run as an action.",
                    skin,
                )
                .role(TextRole::BodySmall)
                .color(skin.roles().text_secondary)
                .object_name(ids::SLEEP_HELP)
                .wrap(Wrap::Word)
                .width(Length::Fill),
                focus_button(ctx, "Sleep now", ids::SLEEP_NOW, ButtonVariant::Outline, connected && !sleeping && !self.busy, Event::DisplayPower(PowerState::Sleeping)),
                focus_button(ctx, "Wake", ids::WAKE, ButtonVariant::Outline, connected && sleeping && !self.busy, Event::DisplayPower(PowerState::Awake)),
            ]
            .spacing(skin.metrics().space(8.0))
            .align_y(Alignment::Center),
            OmSectionLabel::new("SCREENSAVER", skin),
            row![
                OmSelect::new(
                    SCREENSAVERS
                        .iter()
                        .map(|(value, label)| SelectOption::new(*value, *label)),
                    saver_key.clone(), // clone: the preview below reads the same key.
                    skin,
                )
                .width(Length::Fill)
                .open(open(MenuTarget::Saver))
                .enabled_action(connected)
                .accessible_name("Screensaver")
                .object_name(ids::SAVER)
                .focus(saver_id.clone(), ctx.focus.is_focused(&saver_id)) // clone: the selector owns its focus id.
                .ring_visible(ctx.focus.shows_ring(&saver_id))
                .on_open(|anchor| Event::OpenMenu(MenuTarget::Saver, anchor))
                .on_close(Event::Menu(MenuTarget::Saver, MenuEvent::Close)),
                self.poster(ctx, parts.capabilities.artwork_class, parts.capabilities.touch_strip, &saver_key),
            ]
            .spacing(skin.metrics().space(10.0))
            .align_y(Alignment::Center),
        ]
        .spacing(skin.metrics().space(10.0));
        // There is no Wake on touch setting: the waking
        // gesture is always consumed.
        if matches!(saver_key.as_str(), "branding" | "custom") {
            protection = protection.push(self.custom_panel(ctx, device));
        }
        protection.into()
    }

    /// The 96 × 48 poster, the Stream Deck + strip poster beside it, or
    /// "00:00" for Clock only.
    fn poster<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        class: ArtworkClass,
        touch_strip: bool,
        saver_key: &str,
    ) -> Element<'a, Event> {
        let skin = ctx.skin;
        let images = self
            .posters
            .iter()
            .find(|((candidate, source), _)| *candidate == class && *source == saver_key)
            .map(|(_, images)| images);
        if saver_key != "clock" && images.is_none() {
            return Space::new().into();
        }
        let keys: Element<'a, Event> = if saver_key == "clock" {
            OmText::new("00:00", skin).into()
        } else {
            images.map_or_else(
                || Space::new().into(),
                |images| {
                    content_image(
                        &images.keys,
                        f32::from(PREVIEW_WIDTH),
                        f32::from(PREVIEW_HEIGHT),
                    )
                },
            )
        };
        let mut frames = row![frame(skin, keys, ids::PREVIEW)].spacing(skin.metrics().space(10.0));
        if touch_strip && let Some(strip) = images.and_then(|images| images.strip.as_ref()) {
            frames = frames.push(frame(
                skin,
                content_image(strip, f32::from(PREVIEW_WIDTH), f32::from(PREVIEW_HEIGHT)),
                "controlDeviceScreensaverStripPreview",
            ));
        }
        frames.into()
    }

    /// The Control Desk custom-image controls: preview, image
    /// status, Choose/Clear image, Fit, Background.
    #[expect(
        clippy::too_many_lines,
        reason = "one projection keeps the custom-image panel's controls in display order"
    )]
    fn custom_panel<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        device: &'a DeviceState,
    ) -> Element<'a, Event> {
        let skin = ctx.skin;
        let parts = device.parts();
        let saver = &parts.settings.parts().screensaver;
        let connected = parts.connected;
        let fit_id = FocusId(ids::FIT.to_owned());
        let background_id = FocusId(ids::BACKGROUND.to_owned());
        let background = self
            .background_draft
            .as_deref()
            .map_or_else(|| saver.background.to_string(), str::to_owned);
        let invalid = !valid_background(&background);
        let has_asset = saver.asset.is_some();
        let image = if has_asset {
            self.custom_preview.as_ref()
        } else {
            self.branding.as_ref()
        };
        let preview: Element<'a, Event> = image.map_or_else(
            || {
                Space::new()
                    .height(Length::Fixed(LEGACY_PREVIEW_HEIGHT))
                    .into()
            },
            |image| content_image(image, f32::INFINITY, LEGACY_PREVIEW_HEIGHT),
        );
        let fit_open = self
            .menu
            .as_ref()
            .is_some_and(|menu| menu.target == MenuTarget::Fit);
        column![
            frame(
                skin,
                column![
                    preview,
                    OmText::new(
                        if has_asset {
                            "Custom static image"
                        } else {
                            "myXstream"
                        },
                        skin
                    )
                    .role(TextRole::Title),
                ]
                .align_x(Alignment::Center),
                ids::CUSTOM_PREVIEW,
            ),
            row![
                OmText::new(
                    saver.asset.as_ref().map_or_else(
                        || "Built-in themed branding".to_owned(),
                        ToString::to_string
                    ),
                    skin,
                )
                .role(TextRole::BodySmall)
                .color(skin.roles().text_secondary)
                .object_name(ids::IMAGE_STATUS)
                .width(Length::Fill),
                focus_button(
                    ctx,
                    "Clear image",
                    ids::CLEAR_IMAGE,
                    ButtonVariant::Outline,
                    connected && has_asset && !self.busy,
                    Event::ClearImage
                ),
                focus_button(
                    ctx,
                    "Choose image…",
                    ids::CHOOSE_IMAGE,
                    ButtonVariant::Outline,
                    connected && !self.busy,
                    Event::ChooseImage
                ),
            ]
            .spacing(skin.metrics().space(8.0))
            .align_y(Alignment::Center),
            row![
                column![
                    OmSectionLabel::new("FIT", skin),
                    OmSelect::new(
                        FIT_CHOICES
                            .iter()
                            .map(|(value, label)| SelectOption::new(*value, *label)),
                        fit_value(saver.fit),
                        skin,
                    )
                    .width(Length::Fill)
                    .open(fit_open)
                    .enabled_action(connected)
                    .accessible_name("Screensaver fit")
                    .object_name(ids::FIT)
                    .focus(fit_id.clone(), ctx.focus.is_focused(&fit_id)) // clone: the selector owns its focus id.
                    .ring_visible(ctx.focus.shows_ring(&fit_id))
                    .on_open(|anchor| Event::OpenMenu(MenuTarget::Fit, anchor))
                    .on_close(Event::Menu(MenuTarget::Fit, MenuEvent::Close)),
                ]
                .spacing(skin.metrics().space(6.0))
                .width(Length::Fill),
                column![
                    OmSectionLabel::new("BACKGROUND", skin),
                    OmTextInput::new(background, skin)
                        .placeholder("#RRGGBB")
                        .invalid(invalid, "Use #RRGGBB.")
                        .enabled_action(connected)
                        .accessible_name("Screensaver background colour")
                        .object_name(ids::BACKGROUND)
                        .width(Length::Fill)
                        .focus(background_id.clone(), ctx.focus.is_focused(&background_id)) // clone: the field owns its focus id.
                        .ring_visible(ctx.focus.shows_ring(&background_id))
                        .on_focus(Event::FieldFocused(ids::BACKGROUND))
                        .on_edit(Event::BackgroundEdited)
                        .on_accept(Event::BackgroundCommit)
                        .on_editing_finished(Event::BackgroundCommit),
                ]
                .spacing(skin.metrics().space(6.0))
                .width(Length::Fill),
            ]
            .spacing(skin.metrics().space(10.0)),
        ]
        .spacing(skin.metrics().space(8.0))
        .into()
    }

    /// The Control Desk sheet's BACKUP section: the scope and the result.
    fn backup<'a>(&'a self, ctx: &ViewCtx<'a>, device: &'a DeviceState) -> Element<'a, Event> {
        let skin = ctx.skin;
        let mut backup = column![
            OmSectionLabel::new("BACKUP", skin),
            OmText::new(SCOPE_COPY, skin)
                .role(TextRole::BodySmall)
                .color(skin.roles().text_secondary)
                .object_name(ids::SCOPE)
                .wrap(Wrap::Word),
        ]
        .spacing(skin.metrics().space(4.0));
        if let Some(status) = self
            .status
            .as_ref()
            .filter(|status| status.device == device.parts().device_id)
        {
            backup = backup.push(
                OmText::new(status.text.as_str(), skin)
                    .role(TextRole::BodySmall)
                    .object_name(ids::RESULT)
                    .wrap(Wrap::Word),
            );
        }
        backup.into()
    }

    /// Settings' **BACKUP AND RESTORE** (mock-up
    /// `design/deck-devices.html`): two cards, each carrying its action and
    /// its own result line; no last-backup timestamp.
    /// Back up works offline (the stored configuration); Restore needs the
    /// deck connected.
    fn backup_cards<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        device: &'a DeviceState,
        compact: bool,
    ) -> Element<'a, Event> {
        let skin = ctx.skin;
        let parts = device.parts();
        let (backup_copy, restore_copy) = backup_card_copy(device);
        let result = |restore: bool| {
            self.status
                .as_ref()
                .filter(|status| status.device == parts.device_id && status.restore == restore)
                .map(|status| status.text.as_str())
        };
        let backup = backup_card(
            ctx,
            BackupCard {
                title: "Back up this deck",
                copy: backup_copy,
                copy_id: ids::SCOPE,
                card_id: ids::BACKUP_CARD,
                action: ("Back up…", ids::EXPORT, Event::Export),
                enabled: !self.busy,
                result: result(false).map(|text| (text, ids::RESULT)),
            },
        );
        let restore = backup_card(
            ctx,
            BackupCard {
                title: "Restore from a backup",
                copy: restore_copy,
                copy_id: ids::RESTORE_SCOPE,
                card_id: ids::RESTORE_CARD,
                action: ("Restore…", ids::IMPORT, Event::Import),
                enabled: parts.connected && !self.busy,
                result: result(true).map(|text| (text, ids::RESTORE_RESULT)),
            },
        );
        column![
            OmSectionLabel::new("BACKUP AND RESTORE", skin),
            columns(skin, compact, backup, restore),
        ]
        .spacing(skin.metrics().space(10.0))
        .into()
    }

    /// The pinned footer. In Settings: **Diagnostics…** at
    /// the left and the one destructive action **Forget device…** at the
    /// right: it removes an offline record, returns a connected set-up
    /// physical deck to set-up and deletes a
    /// virtual deck; a connected deck that is not set up cannot be
    /// forgotten. The Control Desk sheet has its own bar.
    fn actions<'a>(&'a self, ctx: &ViewCtx<'a>, device: &'a DeviceState) -> Element<'a, Event> {
        if self.host == DevicesHost::LegacySheet {
            return self.legacy_actions(ctx, device);
        }
        let skin = ctx.skin;
        let connected = device.parts().connected;
        let virtual_device = device.parts().is_virtual;
        let unprepared = awaiting_setup(device);
        let forget =
            if super::can_reset_invalid(device) || (!virtual_device && connected && !unprepared) {
                focus_button(
                    ctx,
                    "Forget device…",
                    ids::RESET,
                    ButtonVariant::Danger,
                    !self.busy,
                    Event::Reset,
                )
            } else {
                focus_button(
                    ctx,
                    "Forget device…",
                    ids::REMOVE,
                    ButtonVariant::Danger,
                    (virtual_device || !connected) && !self.busy,
                    Event::Remove,
                )
            };
        let mut footer = column![OmDivider::new(skin)].spacing(skin.metrics().space(12.0));
        if connected && !virtual_device && unprepared && !super::can_reset_invalid(device) {
            footer = footer.push(
                OmText::new("Disconnect the deck to forget it.", skin)
                    .role(TextRole::BodySmall)
                    .color(skin.roles().text_secondary)
                    .object_name(ids::REMOVE_HELP)
                    .wrap(Wrap::Word),
            );
        }
        footer
            .push(
                row![
                    focus_button(
                        ctx,
                        "Diagnostics…",
                        ids::DIAGNOSTICS,
                        ButtonVariant::Outline,
                        connected,
                        Event::Diagnostics,
                    ),
                    Space::new().width(Length::Fill),
                    forget,
                ]
                .spacing(skin.metrics().space(8.0))
                .align_y(Alignment::Center),
            )
            .into()
    }

    /// The Control Desk sheet's action bar: Export settings…, Import…, Diagnostics… and the removal
    /// guard.
    fn legacy_actions<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        device: &'a DeviceState,
    ) -> Element<'a, Event> {
        let skin = ctx.skin;
        let connected = device.parts().connected;
        let virtual_device = device.parts().is_virtual;
        let unprepared = awaiting_setup(device);
        let mut buttons = row![]
            .spacing(skin.metrics().space(8.0))
            .align_y(Alignment::Center);
        if !unprepared {
            buttons = buttons
                .push(focus_button(
                    ctx,
                    "Export settings…",
                    ids::EXPORT,
                    ButtonVariant::Outline,
                    !self.busy,
                    Event::Export,
                ))
                .push(focus_button(
                    ctx,
                    "Import…",
                    ids::IMPORT,
                    ButtonVariant::Outline,
                    connected && !self.busy,
                    Event::Import,
                ));
        }
        buttons = buttons
            .push(focus_button(
                ctx,
                "Diagnostics…",
                ids::DIAGNOSTICS,
                ButtonVariant::Outline,
                connected,
                Event::Diagnostics,
            ))
            .push(Space::new().width(Length::Fill))
            .push(if super::can_reset_invalid(device) {
                focus_button(
                    ctx,
                    "Reset deck…",
                    ids::RESET,
                    ButtonVariant::Danger,
                    !self.busy,
                    Event::Reset,
                )
            } else if virtual_device {
                focus_button(
                    ctx,
                    "Remove virtual deck…",
                    ids::REMOVE,
                    ButtonVariant::Danger,
                    !self.busy,
                    Event::Remove,
                )
            } else {
                focus_button(
                    ctx,
                    "Remove device…",
                    ids::REMOVE,
                    ButtonVariant::Danger,
                    !connected && !self.busy,
                    Event::Remove,
                )
            });
        column![
            OmDivider::new(skin),
            OmText::new(
                if connected && !virtual_device {
                    "Disconnect the deck to remove it."
                } else {
                    ""
                },
                skin,
            )
            .role(TextRole::BodySmall)
            .color(skin.roles().text_secondary)
            .object_name(ids::REMOVE_HELP)
            .wrap(Wrap::Word),
            buttons,
        ]
        .spacing(skin.metrics().space(12.0))
        .into()
    }
}
