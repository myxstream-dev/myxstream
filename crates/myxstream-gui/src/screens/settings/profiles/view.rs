//! Device, profile list and profile detail views.

use super::{
    Alignment, BadgeStatus, ButtonVariant, ChipKind, ChipState, Column, DEVICE_SELECT_WIDTH,
    Element, Event, FocusId, LIST_WIDTH, Length, MenuEvent, OmBadge, OmButton, OmChip, OmDivider,
    OmScrollView, OmSectionLabel, OmSelect, OmText, OmTextInput, PROFILE_DRILL_BELOW, PROMPT_ADD,
    PROMPT_DUPLICATE, PROMPT_RENAME, ProfileState, SelectOption, Space, State, TextRole, ViewCtx,
    Wrap, action, action_owned, auto_switched, column, container, deck_display_name,
    decorated_name, delete_reason, device_selector_description, export_result, ids, is_default,
    mappings_of, profile_meta, read_only, row, stored_issues,
};

impl State {
    #[expect(
        clippy::too_many_lines,
        reason = "the pane's top bar, note, panes and status stay in one projection"
    )]
    pub fn view<'a>(&'a self, ctx: &ViewCtx<'a>) -> Element<'a, Event> {
        let skin = ctx.skin;
        let view = self
            .device
            .as_ref()
            .and_then(|device| ctx.deck.model().authoring.get(device));
        let collection = view.and_then(|view| view.collection.as_ref());
        let autoswitch =
            collection.is_some_and(|collection| collection.parts().context.parts().enabled);
        let options: Vec<SelectOption<'a>> = Self::enabled_options(&ctx.deck.model().devices)
            .into_iter()
            .map(|device| {
                SelectOption::new(
                    device.parts().device_id.to_string(),
                    deck_display_name(device),
                )
                .description(device_selector_description(
                    device,
                    &ctx.deck.model().devices,
                    false,
                ))
            })
            .collect();
        let has_options = !Self::device_options(&ctx.deck.model().devices).is_empty();
        let has_enabled = !options.is_empty();
        let device_id = FocusId(ids::DEVICE.to_owned());
        let autoswitch_id = FocusId(ids::AUTOSWITCH.to_owned());
        let mut body = column![
            row![
                OmSelect::new(
                    options,
                    self.device
                        .as_ref()
                        .map_or_else(String::new, ToString::to_string),
                    skin
                )
                .app(true)
                .open(self.device_menu.is_some())
                .placeholder(if has_enabled {
                    "Choose device"
                } else if has_options {
                    // No deck set up.
                    "No deck set up"
                } else {
                    "No connected devices"
                })
                .enabled_action(!self.loading && has_enabled)
                .accessible_name("Deck Profiles device")
                .object_name(ids::DEVICE)
                .width(Length::Fixed(DEVICE_SELECT_WIDTH))
                .focus(device_id.clone(), ctx.focus.is_focused(&device_id)) // clone: the selector owns its focus id.
                .ring_visible(ctx.focus.shows_ring(&device_id))
                .on_open(Event::OpenDeviceMenu)
                .on_close(Event::DeviceMenu(MenuEvent::Close)),
                Space::new().width(Length::Fill),
                OmButton::new(
                    if autoswitch {
                        "Disable Profile Autoswitch"
                    } else {
                        "Enable Profile Autoswitch"
                    },
                    skin,
                )
                .compact(true)
                .variant(ButtonVariant::Outline)
                .enabled_action(self.device.is_some())
                .object_name(ids::AUTOSWITCH)
                .focus(autoswitch_id.clone(), ctx.focus.is_focused(&autoswitch_id)) // clone: the button owns its focus id.
                .ring_visible(ctx.focus.shows_ring(&autoswitch_id))
                .on_press(Event::ToggleAutoswitch),
            ]
            .align_y(Alignment::Center),
        ]
        .spacing(skin.metrics().space(10.0))
        .width(Length::Fill)
        .height(Length::Fill);
        if autoswitch {
            body = body.push(
                OmText::new(
                    "While myXstream is focused the deck shows the profile you choose. Profile Autoswitch takes over when you switch to another app.",
                    skin,
                )
                .color(skin.roles().text_secondary)
                .object_name(ids::AUTOSWITCH_NOTE)
                .wrap(Wrap::Word),
            );
        }
        body = body.push(OmDivider::new(skin));
        let available = super::super::DIALOG_WIDTH
            .min((ctx.window_size.width - super::super::WINDOW_INSET).max(0.0));
        let pane_width = if available < super::super::COMPACT_NAV_BELOW {
            available
        } else if available < super::super::DIALOG_WIDTH {
            available - super::super::NAV_WIDTH_NARROW
        } else {
            available - super::super::NAV_WIDTH
        };
        let drill = pane_width < PROFILE_DRILL_BELOW;
        let panes: Element<'a, Event> = if drill {
            if self.detail_page {
                self.detail(ctx, view, true)
            } else {
                self.list(ctx, view)
            }
        } else {
            row![
                container(self.list(ctx, view)).width(Length::Fixed(LIST_WIDTH)),
                OmDivider::new(skin).vertical(true),
                self.detail(ctx, view, false),
            ]
            .height(Length::Fill)
            .into()
        };
        body = body.push(panes);
        if let Some(error) = &self.error {
            body = body.push(
                OmText::new(error.as_str(), skin)
                    .role(TextRole::BodySmall)
                    .color(skin.roles().red)
                    .object_name(ids::STATUS),
            );
        } else if self.loading {
            body = body.push(
                OmText::new("Loading profiles…", skin)
                    .role(TextRole::BodySmall)
                    .color(skin.roles().text_secondary)
                    .object_name(ids::STATUS),
            );
        } else if let Some(result) = &self.export {
            body = body.push(export_result::view(&result.summary, skin));
        }
        container(body)
            .padding(u16::try_from(skin.metrics().panel_padding).unwrap_or(u16::MAX))
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    /// The list pane.
    fn list<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        view: Option<&'a crate::model::deck::AuthoringView>,
    ) -> Element<'a, Event> {
        let skin = ctx.skin;
        let filter_id = FocusId(ids::FILTER.to_owned());
        let collection = view.and_then(|view| view.collection.as_ref());
        let mut rows = Column::new().spacing(skin.metrics().space(2.0)).push(
            OmSectionLabel::new("YOUR PROFILES", skin)
                .caption()
                .object_name(ids::USER_HEADING),
        );
        let (user, bundled) = view.map_or_else(|| (Vec::new(), Vec::new()), |view| self.rows(view));
        let all = view.map_or(&[][..], |view| view.profiles.as_slice());
        for profile in &user {
            rows = rows.push(self.profile_row(ctx, profile, all, collection));
        }
        if !bundled.is_empty() {
            rows = rows.push(
                OmSectionLabel::new("BUNDLED · READ-ONLY", skin)
                    .caption()
                    .object_name(ids::BUNDLED_HEADING),
            );
            for profile in &bundled {
                rows = rows.push(self.profile_row(ctx, profile, all, collection));
            }
        }
        if !self.loading && user.is_empty() && bundled.is_empty() {
            let devices = &ctx.deck.model().devices;
            let none_set_up = self.device.is_none()
                && !Self::device_options(devices).is_empty()
                && Self::enabled_options(devices).is_empty();
            rows = rows.push(
                OmText::new(
                    if none_set_up {
                        "Set up a deck in the Control Desk to manage its profiles."
                    } else if all.is_empty() {
                        "No profiles for this device."
                    } else {
                        "No profiles match this filter."
                    },
                    skin,
                )
                .role(TextRole::BodySmall)
                .color(skin.roles().text_secondary)
                .object_name(ids::EMPTY)
                .wrap(Wrap::Word),
            );
        }
        let has_device = self.device.is_some();
        column![
            OmTextInput::new(&self.filter, skin)
                .placeholder("Filter")
                .accessible_name("Filter profiles")
                .object_name(ids::FILTER)
                .width(Length::Fill)
                .focus(filter_id.clone(), ctx.focus.is_focused(&filter_id)) // clone: the field owns its focus id.
                .ring_visible(ctx.focus.shows_ring(&filter_id))
                .on_focus(Event::FieldFocused(ids::FILTER))
                .on_edit(Event::Filter)
                .on_accept(|_| Event::FilterAccepted),
            OmScrollView::new(rows, skin).focus_reveal_id("settingsProfilesListScroll"),
            OmDivider::new(skin),
            row![
                action(
                    ctx,
                    "New profile",
                    ids::NEW,
                    ButtonVariant::Outline,
                    has_device,
                    Event::OpenPrompt(PROMPT_ADD)
                ),
                action(
                    ctx,
                    "Import…",
                    ids::IMPORT,
                    ButtonVariant::Outline,
                    has_device,
                    Event::Import
                ),
            ]
            .spacing(skin.metrics().space(8.0)),
        ]
        .spacing(skin.metrics().space(10.0))
        .height(Length::Fill)
        .into()
    }

    /// One row (`profileRowComponent`): the live dot, the
    /// decorated name, the "default" label.
    fn profile_row<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        profile: &'a ProfileState,
        all: &'a [ProfileState],
        collection: Option<&'a myxstream_ipc::dto::deck::authoring::CollectionHeader>,
    ) -> Element<'a, Event> {
        let skin = ctx.skin;
        let parts = profile.parts();
        let object = format!("{}{}", ids::ROW_PREFIX, parts.id);
        let focus = FocusId(object.clone()); // clone: object and focus ids share the stable key.
        let selected = self.selected.as_ref() == Some(&parts.id);
        let name = decorated_name(all, profile);
        let live = collection.and_then(|collection| collection.parts().live_profile_id.as_ref())
            == Some(&parts.id);
        let default = is_default(profile, collection);
        // The profile Profile Autoswitch last showed through a rule.
        let auto = self
            .device
            .as_ref()
            .and_then(|device| ctx.deck.model().device(device))
            .and_then(|device| {
                let rules = collection.map_or(&[][..], |collection| {
                    collection.parts().context.parts().rules.as_slice()
                });
                auto_switched(&device.parts().context, rules)
            })
            .is_some_and(|auto| *auto.profile_id == parts.id);
        let badges: Vec<&str> = [(live, "Live"), (auto, "Auto"), (default, "Default")]
            .into_iter()
            .filter_map(|(shown, badge)| shown.then_some(badge))
            .collect();
        let button = OmButton::new(name, skin)
            .block(true)
            .selected(selected)
            .accessible_name(parts.name.to_string())
            .accessible_description(badges.join(" · "))
            .object_name(object)
            .focus(focus.clone(), ctx.focus.is_focused(&focus)) // clone: the widget owns its focus id.
            .ring_visible(ctx.focus.shows_ring(&focus))
            .width(Length::Fill)
            .on_press(Event::RowPressed(parts.id.clone())); // clone: the event owns the profile id.
        let mut profile_row = row![button]
            .spacing(skin.metrics().space(4.0))
            .align_y(Alignment::Center)
            .width(Length::Fill);
        if live {
            profile_row = profile_row.push(OmBadge::new("Live", skin).status(BadgeStatus::Success));
        }
        if auto {
            profile_row = profile_row.push(OmBadge::new("Auto", skin).object_name(format!(
                "{}{}",
                ids::AUTO_PREFIX,
                parts.id
            )));
        }
        if default {
            profile_row = profile_row.push(OmBadge::new("Default", skin));
        }
        OmChip::new(
            container(stored_issues::badge(profile_row, profile, skin))
                .padding(skin.metrics().space(4.0))
                .width(Length::Fill),
            ChipKind::NavItem,
            skin,
        )
        .state(ChipState {
            selected,
            hovered: selected,
            ..ChipState::default()
        })
        .into()
    }

    /// The detail pane.
    #[expect(
        clippy::too_many_lines,
        reason = "the Tier A detail order stays in one projection"
    )]
    fn detail<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        view: Option<&'a crate::model::deck::AuthoringView>,
        back: bool,
    ) -> Element<'a, Event> {
        let skin = ctx.skin;
        let collection = view.and_then(|view| view.collection.as_ref());
        let profile = view.and_then(|view| view.profile(self.selected.as_ref()?));
        let all = view.map_or(&[][..], |view| view.profiles.as_slice());
        let mut detail = Column::new().spacing(skin.metrics().space(14.0));
        if back {
            detail = detail.push(action(
                ctx,
                "Back to profiles",
                ids::BACK,
                ButtonVariant::Outline,
                true,
                Event::Back,
            ));
        }
        let Some(profile) = profile else {
            return OmScrollView::new(container(detail).padding(skin.metrics().space(20.0)), skin)
                .focus_reveal_id("settingsProfilesDetailScroll")
                .into();
        };
        let parts = profile.parts();
        let readonly = read_only(profile);
        let default = is_default(profile, collection);
        let live = collection.and_then(|collection| collection.parts().live_profile_id.as_ref())
            == Some(&parts.id);
        let has_dials = self
            .device
            .as_ref()
            .and_then(|device| ctx.deck.model().device(device))
            .is_some_and(|device| device.parts().capabilities.dial_count.get() > 0);
        let mut title = row![
            OmText::new(decorated_name(all, profile), skin)
                .role(TextRole::Heading)
                .bold()
                .object_name(ids::TITLE)
                .width(Length::Fill),
        ]
        .spacing(skin.metrics().space(4.0))
        .align_y(Alignment::Center);
        if live {
            title = title.push(OmBadge::new("Live", skin).status(BadgeStatus::Success));
        }
        if default {
            title = title.push(OmBadge::new("Default", skin));
        }
        detail = detail.push(title).push(
            OmText::new(profile_meta(profile, false, false, has_dials), skin)
                .role(TextRole::BodySmall)
                .color(skin.roles().text_secondary)
                .object_name(ids::META),
        );
        let mut actions = row![action(
            ctx,
            "Use",
            ids::USE,
            ButtonVariant::Outline,
            !live,
            Event::Use
        )]
        .spacing(skin.metrics().space(8.0));
        actions = actions.push(action(
            ctx,
            "Duplicate",
            ids::DUPLICATE,
            ButtonVariant::Outline,
            true,
            Event::OpenPrompt(PROMPT_DUPLICATE),
        ));
        if !readonly {
            actions = actions
                .push(action(
                    ctx,
                    "Rename",
                    ids::RENAME,
                    ButtonVariant::Outline,
                    true,
                    Event::OpenPrompt(PROMPT_RENAME),
                ))
                .push(action(
                    ctx,
                    "Export…",
                    ids::EXPORT,
                    ButtonVariant::Outline,
                    true,
                    Event::Export,
                ));
            if !default {
                actions = actions.push(action(
                    ctx,
                    "Make default",
                    ids::MAKE_DEFAULT,
                    ButtonVariant::Outline,
                    true,
                    Event::MakeDefault,
                ));
            }
        }
        detail = stored_issues::detail(ctx, detail.push(actions), profile, collection);
        if !default {
            detail = detail
                .push(
                    OmText::new("OPENS WITH APPS", skin)
                        .role(TextRole::BodySmall)
                        .color(skin.roles().text_secondary)
                        .object_name(ids::APPS_HEADING),
                )
                .push(
                    OmText::new(
                        "Focusing one of these apps makes this profile live while auto-switch is on.",
                        skin,
                    )
                    .color(skin.roles().text_secondary)
                    .object_name(ids::APPS_HELPER)
                    .wrap(Wrap::Word),
                );
            let mappings = mappings_of(collection, &parts.id);
            if mappings.is_empty() {
                detail = detail.push(
                    OmText::new(
                        "No apps. This profile only goes live when you pick it.",
                        skin,
                    )
                    .color(skin.roles().text_secondary)
                    .object_name(ids::MAPPINGS_EMPTY)
                    .wrap(Wrap::Word),
                );
            }
            for rule in mappings {
                let mut mapping = row![
                    OmText::new(format!("◆ {}", self.app_name(rule)), skin)
                        .object_name(format!("{}{}", ids::MAPPING_PREFIX, rule.id))
                        .width(Length::Fill),
                ]
                .align_y(Alignment::Center);
                if !readonly {
                    mapping = mapping.push(action_owned(
                        ctx,
                        "Remove",
                        format!("{}{}", ids::MAPPING_REMOVE_PREFIX, rule.id),
                        ButtonVariant::Secondary,
                        true,
                        Event::RemoveRule(rule.id.clone()), // clone: the event owns the rule id.
                    ));
                }
                detail = detail.push(mapping);
            }
            if !readonly {
                let add_id = FocusId(ids::ADD_APP.to_owned());
                detail = detail.push(
                    OmButton::new("Add app…", skin)
                        .compact(true)
                        .variant(ButtonVariant::Outline)
                        .enabled_action(!self.app_options().is_empty())
                        .object_name(ids::ADD_APP)
                        .focus(add_id.clone(), ctx.focus.is_focused(&add_id)) // clone: the button owns its focus id.
                        .ring_visible(ctx.focus.shows_ring(&add_id))
                        .on_press_with(Event::OpenAddApp),
                );
            }
        }
        let reason = delete_reason(profile, collection, all.len());
        let mut footer = row![]
            .spacing(skin.metrics().space(12.0))
            .align_y(Alignment::Center);
        footer = footer.push(match reason {
            Some(reason) => Element::from(
                OmText::new(reason, skin)
                    .role(TextRole::BodySmall)
                    .color(skin.roles().text_secondary)
                    .object_name(ids::DELETE_REASON)
                    .wrap(Wrap::Word)
                    .width(Length::Fill),
            ),
            None => Space::new().width(Length::Fill).into(),
        });
        footer = footer.push(action(
            ctx,
            "Delete",
            ids::DELETE,
            ButtonVariant::Danger,
            reason.is_none(),
            Event::PreviewDelete,
        ));
        column![
            OmScrollView::new(container(detail).padding(skin.metrics().space(20.0)), skin)
                .focus_reveal_id("settingsProfilesDetailScroll"),
            OmDivider::new(skin),
            container(footer).padding(skin.metrics().space(12.0)),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }
}
