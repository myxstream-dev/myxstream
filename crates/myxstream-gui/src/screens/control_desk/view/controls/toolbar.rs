//! Control Desk toolbar and selection affordances.

use super::{
    Alignment, ButtonVariant, ControlDesk, DELETE_FOCUS, DEVICE_SELECT_FOCUS, DeckSwitchFront,
    DeviceId, Element, FocusId, Id, Length, MenuEvent, Message, OmSectionLabel, OmSelect,
    PROFILE_SELECT_FOCUS, PROFILES_FOCUS, Projection, Role, SAVE_AS_FOCUS, SELECT_WIDTH,
    SelectKind, SelectOption, Selection, SemanticWidget, Semantics, Space, VIRTUAL_SURFACE_FOCUS,
    ViewCtx, desk_button, device_options, profile_options_for, profile_options_from_view, row,
};

impl ControlDesk {
    /// The title row: DECK, device and profile selects, Save
    /// As, Delete, and Profiles at the right end.
    #[expect(
        clippy::too_many_lines,
        reason = "the responsive toolbar keeps its shared controls and both accepted row arrangements together"
    )]
    pub(in super::super) fn toolbar<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        held_front: Option<&'a DeckSwitchFront>,
    ) -> Element<'a, Message> {
        let group_gap = ctx.skin.metrics().space(12.0);
        let action_gap = ctx.skin.metrics().space(6.0);
        let outer_gap = ctx.skin.metrics().space(8.0);
        let devices: Vec<SelectOption<'a>> = device_options(ctx.deck)
            .into_iter()
            .map(|(option, _)| option)
            .collect();
        let waiting = Self::waiting_device_count(ctx.deck);
        let device_placeholder = if devices.is_empty() && waiting == 0 {
            "No known devices"
        } else {
            "Choose device"
        };
        let device_enabled = (!devices.is_empty() || waiting > 0) && !self.busy;
        let device_id = FocusId(DEVICE_SELECT_FOCUS.to_owned());
        let device_select = OmSelect::new(
            devices,
            ctx.deck.shown().map_or("", DeviceId::as_str),
            ctx.skin,
        )
        .app(true)
        .placeholder(device_placeholder)
        .accessible_name(
            self.toolbar_name(DEVICE_SELECT_FOCUS, ctx.deck)
                .unwrap_or_default(),
        )
        .object_name(DEVICE_SELECT_FOCUS)
        .enabled_action(device_enabled)
        .open(
            self.select_menu
                .as_ref()
                .is_some_and(|menu| menu.kind == SelectKind::Device),
        )
        .focus(device_id.clone(), ctx.focus.is_focused(&device_id)) // clone: the select owns its focus id.
        .ring_visible(ctx.focus.shows_ring(&device_id))
        .on_open(Message::OpenDeviceSelect)
        .on_close(Message::SelectMenu(MenuEvent::Close));
        let toolbar_device = held_front
            .map(|front| &front.source)
            .or_else(|| ctx.deck.shown());
        let held_authoring = held_front.and_then(|front| front.authoring.as_ref());
        let profiles = if held_front.is_some() {
            profile_options_from_view(held_authoring)
        } else {
            profile_options_for(ctx.deck, toolbar_device)
        };
        let profile_placeholder = if profiles.is_empty() {
            "No profiles"
        } else {
            "Choose profile"
        };
        let profile_enabled = !profiles.is_empty() && !self.busy;
        let selected_profile = held_authoring
            .or_else(|| toolbar_device.and_then(|device| ctx.deck.model().authoring.get(device)))
            .and_then(|view| view.collection.as_ref())
            .and_then(|collection| collection.parts().selected_profile_id.as_ref())
            .map(Id::as_str);
        let profile_id = FocusId(PROFILE_SELECT_FOCUS.to_owned());
        let profile_select = OmSelect::new(profiles, selected_profile.unwrap_or(""), ctx.skin)
            .app(true)
            .placeholder(profile_placeholder)
            .accessible_name(
                self.toolbar_name_for(PROFILE_SELECT_FOCUS, ctx.deck, toolbar_device)
                    .unwrap_or_default(),
            )
            .object_name(PROFILE_SELECT_FOCUS)
            .enabled_action(profile_enabled)
            .open(
                self.select_menu
                    .as_ref()
                    .is_some_and(|menu| menu.kind == SelectKind::Profile),
            )
            .focus(profile_id.clone(), ctx.focus.is_focused(&profile_id)) // clone: the select owns its focus id.
            .ring_visible(ctx.focus.shows_ring(&profile_id))
            .on_open(Message::OpenProfileSelect)
            .on_close(Message::SelectMenu(MenuEvent::Close));
        let held_delete_reason = if held_front.is_some() {
            held_authoring.and_then(Self::delete_refusal_in)
        } else {
            toolbar_device.and_then(|device| Self::delete_refusal_for(ctx.deck, device))
        };
        let delete_enabled =
            selected_profile.is_some() && held_delete_reason.is_none() && !self.busy;
        let delete_reason = if selected_profile.is_none() {
            "Select a profile to delete."
        } else {
            held_delete_reason.unwrap_or("")
        };
        let deck_label = OmSectionLabel::new("DECK", ctx.skin)
            .caption()
            .object_name("controlDeckLabel");
        let profile_label = OmSectionLabel::new("PROFILE", ctx.skin)
            .caption()
            .object_name("controlProfileLabel");
        let save = desk_button("Save As", SAVE_AS_FOCUS, Message::OpenSaveAs, ctx)
            .variant(ButtonVariant::Outline)
            .accessible_name(
                self.toolbar_name_for(SAVE_AS_FOCUS, ctx.deck, toolbar_device)
                    .unwrap_or_default(),
            )
            .enabled_action(selected_profile.is_some());
        let delete = desk_button("Delete", DELETE_FOCUS, Message::RequestDeleteProfile, ctx)
            .variant(ButtonVariant::Danger)
            .accessible_name(
                self.toolbar_name_for(DELETE_FOCUS, ctx.deck, toolbar_device)
                    .unwrap_or_default(),
            )
            .accessible_description(delete_reason)
            .enabled_action(delete_enabled);
        let profiles = desk_button("Profiles", PROFILES_FOCUS, Message::OpenProfilesScreen, ctx)
            .variant(ButtonVariant::Outline)
            .accessible_name(
                self.toolbar_name_for(PROFILES_FOCUS, ctx.deck, toolbar_device)
                    .unwrap_or_default(),
            );
        let virtual_surface = toolbar_device.and_then(|shown| {
            ctx.deck
                .model()
                .device(shown)
                .filter(|device| device.parts().is_virtual)
                .and_then(|device| device.parts().settings.parts().virtual_surface.as_ref())
                .map(|_| shown)
        });
        let virtual_button = virtual_surface.map(|shown| {
            let on_screen = self.virtual_surface_on_screen_for(ctx.deck, shown);
            desk_button(
                if on_screen { "Hide" } else { "Show on screen" },
                VIRTUAL_SURFACE_FOCUS,
                Message::VirtualSurface(!on_screen),
                ctx,
            )
            .variant(ButtonVariant::Outline)
            .accessible_name(
                self.toolbar_name_for(VIRTUAL_SURFACE_FOCUS, ctx.deck, toolbar_device)
                    .unwrap_or_default(),
            )
            .enabled_action(!self.busy)
        });
        // The buttons always stay whole. The
        // two selects take what the labels, buttons and gaps leave, up to
        // their full width (the select keeps its own 160 px floor, which
        // fits from the working minimum).
        let trailing_width = virtual_button
            .as_ref()
            .map_or(0.0, |button| button.natural_width() + action_gap)
            + profiles.natural_width();
        let fixed = OmSectionLabel::line_width("DECK", ctx.skin)
            + OmSectionLabel::line_width("PROFILE", ctx.skin)
            + 3.0 * group_gap
            + save.natural_width()
            + action_gap
            + delete.natural_width()
            + 3.0 * outer_gap
            + trailing_width;
        let room = ctx.window_size.width - 2.0 * ctx.skin.metrics().space(16.0);
        let select_width = ((room - fixed) / 2.0).clamp(0.0, SELECT_WIDTH);
        let selectors = row![
            deck_label,
            device_select.width(Length::Fixed(select_width)),
            profile_label,
            profile_select.width(Length::Fixed(select_width))
        ]
        .spacing(group_gap)
        .align_y(Alignment::Center);
        let actions = row![save, delete]
            .spacing(action_gap)
            .align_y(Alignment::Center);
        // A physical deck keeps the base tree: Profiles alone, no wrapper.
        let trailing: Element<'a, Message> = match virtual_button {
            Some(button) => row![button, profiles]
                .spacing(action_gap)
                .align_y(Alignment::Center)
                .into(),
            None => profiles.into(),
        };
        let content: Element<'a, Message> = row![
            selectors,
            actions,
            Space::new().width(Length::Fill),
            trailing
        ]
        .spacing(outer_gap)
        .align_y(Alignment::Center)
        .into();
        let mut semantics = Semantics::new("ControlToolbar", Role::Group);
        semantics.object_name = Some("controlToolbar".to_owned());
        semantics.state.opacity = f64::from(ctx.skin.paint_opacity());
        SemanticWidget::new(semantics, content).into()
    }

    /// Whether the selected slot of the shown page holds a control
    /// (`selectionReady`).
    pub(in super::super) fn selection_has_control(&self, projection: &Projection<'_>) -> bool {
        if !self.selection_active {
            return false;
        }
        match self.selection {
            Selection::Key(index) => projection.page.keys.as_slice().get(index),
            Selection::Dial(index) => projection.page.dials.as_slice().get(index),
            Selection::Infobar => {
                return matches!(projection.page.infobar, myxstream_ipc::types::Patch::Set(_));
            }
        }
        .is_some_and(Option::is_some)
    }
}
