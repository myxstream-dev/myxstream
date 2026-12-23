//! Cover, canvas, strip, infobar and action-picker views.

use super::{
    ACTION_RAIL_BORDER_INSET, ChipKind, Cow, DialGeometry, DragState, OmChip, Projection,
    RasterDropAffordance, Wrap, action_count, container_action_room, deck_face_geometry,
    neo_info_bar_with, row, setup_positioned, stack, swallow,
};
use crate::screens::control_desk::*;
use myxstream_ipc::dto::deck::common::{StoredIssue, StoredIssueLevel};

fn cover_issue<'a>(ctx: &ViewCtx<'a>) -> Option<&'a StoredIssue> {
    let device = ctx.deck.model().device(ctx.deck.shown()?)?.parts();
    device
        .stored_issues
        .as_slice()
        .iter()
        .find(|issue| match issue.level {
            StoredIssueLevel::Device | StoredIssueLevel::Collection => true,
            StoredIssueLevel::Profile | StoredIssueLevel::Page => device.live_page_id.is_none(),
            _ => false,
        })
}

fn cover_issue_detail<'a>(issue: &StoredIssue, ctx: &ViewCtx<'a>) -> OmText<'a> {
    OmText::new(
        format!(
            "Needs attention · {} · {}",
            issue.reason.token(),
            issue.path.as_str()
        ),
        ctx.skin,
    )
    .object_name("controlCoverStoredIssue")
}

impl ControlDesk {
    /// One status card, input-opaque; below 960 px the **Devices** button
    /// and the drawer.
    pub(in crate::screens::control_desk) fn view_cover<'a>(
        &'a self,
        cover: Cover,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        if !matches!(self.setup, SetupFlow::Inactive) {
            return self.view_setup(ctx);
        }
        let spacing = ctx.skin.metrics().space(3.0);
        let (heading, sentence) = cover.copy();
        let issue = cover_issue(ctx);
        let mut card: Column<'a, Message> = iced::widget::column![]
            .spacing(spacing)
            .align_x(iced::Alignment::Center);
        if matches!(cover, Cover::Unprepared | Cover::SettingUp) {
            card = card.push(
                OmText::new(Self::shown_name(ctx), ctx.skin)
                    .role(TextRole::Caption)
                    .object_name("controlCoverDevice"),
            );
        } else if !heading.is_empty() {
            card = card.push(
                OmText::new(heading, ctx.skin)
                    .role(TextRole::Title)
                    .object_name("controlCoverTitle"),
            );
        }
        card = card.push(OmText::new(sentence, ctx.skin).object_name("controlCoverDetail"));
        if let Some(issue) = issue {
            card = card.push(cover_issue_detail(issue, ctx));
        }
        if cover == Cover::DeckdUnavailable {
            card =
                card.push(OmProgressMarker::error(ctx.skin).object_name("controlCoverErrorMarker"));
        } else if cover.in_progress() {
            // The authoring protocol reports no fractional setup progress;
            // a stable midpoint preserves the bounded marker until the
            // model transition removes the cover.
            card =
                card.push(OmProgressMarker::new(0.5, ctx.skin).object_name("controlCoverProgress"));
        }
        match cover {
            Cover::NoDevice => {
                card = card.push(
                    desk_button(
                        "Add a virtual deck…",
                        ADD_VIRTUAL_FOCUS,
                        Message::AddVirtual,
                        ctx,
                    )
                    .variant(ButtonVariant::Outline)
                    .enabled_action(!self.busy),
                );
            }
            Cover::Unprepared if issue.is_some() => {
                card = card.push(
                    desk_button(
                        "Device settings…",
                        SETUP_FOCUS,
                        Message::DrawerDeviceSettings,
                        ctx,
                    )
                    .variant(ButtonVariant::Primary)
                    .enabled_action(!self.busy),
                );
            }
            Cover::Unprepared => {
                card = card.push(
                    desk_button("Set up this deck", SETUP_FOCUS, Message::SetUp, ctx)
                        .variant(ButtonVariant::Primary)
                        .enabled_action(!self.busy),
                );
            }
            Cover::SettingUp => {
                card = card.push(
                    OmButton::new("Setting up…", ctx.skin)
                        .variant(ButtonVariant::Primary)
                        .enabled_action(false)
                        .object_name(SETUP_FOCUS),
                );
            }
            _ => {}
        }
        let mut semantics = Semantics::new("Item", Role::Group);
        semantics.object_name = Some("controlDeskCover".to_owned());
        semantics.name = Some(if heading.is_empty() {
            sentence.to_owned()
        } else {
            heading.to_owned()
        });
        let card: Element<'a, Message> =
            SemanticWidget::new(semantics, iced::widget::center(card)).into();
        if ctx.window_size.width >= COMPACT_DRAWER_WIDTH {
            return card;
        }
        if !self.device_drawer_open {
            let devices = desk_button("Devices", DRAWER_TOGGLE, Message::ToggleDeviceDrawer, ctx)
                .variant(ButtonVariant::Outline)
                .accessible_name("Open device rail");
            return iced::widget::column![row![devices], card]
                .spacing(spacing)
                .into();
        }
        row![self.view_drawer(cover, ctx), card]
            .spacing(spacing)
            .into()
    }

    /// Connected decks first, then the three routes.
    pub(super) fn view_drawer<'a>(
        &'a self,
        cover: Cover,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let spacing = ctx.skin.metrics().space(2.0);
        let mut devices: Vec<_> = ctx.deck.model().devices.iter().collect();
        devices.sort_by_key(|device| !device.parts().connected);
        let mut drawer = iced::widget::column![
            row![
                OmText::new("Devices", ctx.skin)
                    .role(TextRole::Title)
                    .object_name("controlDeviceDrawerTitle"),
                Space::new().width(Length::Fill),
                desk_button("‹ Back", DRAWER_BACK, Message::ToggleDeviceDrawer, ctx)
                    .accessible_name("Collapse device rail"),
            ]
            .align_y(iced::Alignment::Center),
        ]
        .spacing(spacing)
        .width(Length::FillPortion(1));
        let connected = ctx.deck.model().is_connected();
        for device in devices {
            let parts = device.parts();
            let display_name = deck_display_name(device);
            let state = if parts.connected {
                "Connected"
            } else {
                "Offline"
            };
            let focus = drawer_device_id(&parts.device_id);
            let selected = ctx.deck.shown() == Some(&parts.device_id);
            drawer = drawer.push(
                OmButton::new(format!("{display_name} · {state}"), ctx.skin)
                    .glyph("▦")
                    .selected(selected)
                    .block(true)
                    .object_name(focus.0.clone()) // clone: semantics and the focus model share the device row id.
                    .accessible_name(format!("{display_name}, {state}"))
                    .focus(focus.clone(), ctx.focus.is_focused(&focus)) // clone: the row widget owns its focus id.
                    .ring_visible(ctx.focus.shows_ring(&focus))
                    .enabled_action(!self.busy)
                    .on_press(Message::SelectDevice(parts.device_id.clone())), // clone: the selection message owns the device id.
            );
        }
        let routes = iced::widget::column![
            desk_button("Plugins…", DRAWER_PLUGINS, Message::DrawerPlugins, ctx)
                .variant(ButtonVariant::Outline)
                .mnemonic("k")
                .block(true)
                .enabled_action(connected && !self.busy),
            desk_button(
                "Device settings…",
                DRAWER_SETTINGS,
                Message::DrawerDeviceSettings,
                ctx
            )
            .variant(ButtonVariant::Outline)
            .block(true)
            .enabled_action(connected && ctx.deck.shown().is_some()),
            desk_button("Prepare editing", DRAWER_PREPARE, Message::SetUp, ctx)
                .variant(ButtonVariant::Primary)
                .mnemonic("e")
                .block(true)
                .enabled_action(matches!(cover, Cover::Unprepared) && !self.busy),
        ]
        .spacing(spacing);
        drawer = drawer.push(Space::new().height(Length::Fill)).push(routes);
        let mut semantics = Semantics::new("DeviceRail", Role::Group);
        semantics.object_name = Some("controlDeviceDrawer".to_owned());
        semantics.name = Some("Devices".to_owned());
        SemanticWidget::new(semantics, drawer).into()
    }

    pub(in crate::screens::control_desk) fn current_projection<'a>(
        &self,
        ctx: &ViewCtx<'a>,
    ) -> Option<Projection<'a>> {
        let device_id = ctx.deck.shown()?;
        self.current_projection_for_device(ctx.deck, device_id)
    }

    pub(in crate::screens::control_desk) fn current_projection_for_device<'a>(
        &self,
        deck: &'a DeckLinkState,
        device_id: &DeviceId,
    ) -> Option<Projection<'a>> {
        let model = deck.model();
        let device = model
            .devices
            .iter()
            .find(|device| &device.parts().device_id == device_id)?;
        let view = model.authoring.get(device_id)?;
        let collection = view.collection.as_ref()?;
        let profile_id = collection
            .parts()
            .selected_profile_id
            .as_ref()
            .or_else(|| collection.parts().profile_order.as_slice().first())?;
        let profile = view.profile(profile_id)?;
        let profile_parts = profile.parts();
        let layout = &profile_parts.layout;
        let settled = self.carousel.state().settled.as_str();
        let pages = layout.parts().pages.as_slice();
        let page = pages
            .iter()
            .find(|page| page.id.as_str() == settled)
            .or_else(|| pages.first())?;
        let page_number = pages
            .iter()
            .position(|candidate| candidate.id == page.id)
            .map_or(1, |index| index + 1);
        let kind = Self::setup_kind(device)?;
        let model = kind.model();
        let virtual_device = device.parts().is_virtual;
        let dials = if virtual_device {
            0
        } else {
            deck_face_geometry(kind, 1.0).map_or(0, |geometry| geometry.dials.len())
        };
        Some(Projection {
            profile_name: profile_parts.name.as_str(),
            page,
            drawn: DrawnSlots::from_capabilities(device.parts().capabilities),
            page_number,
            page_count: pages.len(),
            dials,
            kind,
            model,
            virtual_device,
        })
    }

    /// The set-up deck's wash while the forward landing glide hands the
    /// overlay to the live front (440…600 ms). The reverse
    /// glide's plate is the prepared workbench deck: it keeps the neutral
    /// edge, and the overlay hero's `chassis_blend` carries the edge over
    /// 160…520 ms. The plate, keys and strip all morph from it.
    pub(super) fn landing_wash(
        &self,
        ctx: &ViewCtx<'_>,
        affordances_alpha: f32,
    ) -> Option<iced::Color> {
        let landing_device = match (&self.setup_transition, &self.setup) {
            (
                Some(SetupTransition {
                    route: SetupTransitionRoute::Workbench { glide: true, .. },
                    ..
                }),
                SetupFlow::Ready { device, .. },
            ) => Some(device),
            _ => None,
        };
        landing_device
            .and_then(|device| Self::setup_device(ctx, device))
            .filter(|_| affordances_alpha < 1.0)
            .map(|device| self.setup_wash(device, ctx))
    }

    pub(super) fn dragged_nested_for_page(&self, page: &Page) -> Option<NestedControlSpec> {
        if let Some(source) = self.container_drag {
            let parent = self.container_tray.as_ref()?.parent;
            let control = page_control(page, parent)?;
            return NestedControlSpec::try_from(
                // clone: the drag payload must outlive the borrowed page model.
                (*container_children(control).get(source)?).clone(),
            )
            .ok();
        }
        let drag = self.control_drag.as_ref()?;
        let control = page_control(page, drag.source)?;
        // clone: conversion gives the drag payload independent ownership.
        NestedControlSpec::try_from(control.clone()).ok()
    }

    pub(super) fn page_container_candidate(
        &self,
        control: &Control,
        page: &Page,
        ctx: &ViewCtx<'_>,
    ) -> bool {
        let Some(catalog) = ctx.deck.plugins().catalog.as_ref() else {
            return false;
        };
        let Some(context) = container_context_of(control, catalog) else {
            return false;
        };
        let children = container_children(control);
        if let Some(drag) = &self.action_drag {
            return container_action_room(
                catalog.get(),
                &drag.action,
                &context.declaration,
                &children,
            ) == Some(true);
        }
        let Some(child) = self.dragged_nested_for_page(page) else {
            return false;
        };
        ControlDesk::copied_child_accepted(&child, &context.declaration, catalog)
            && children.len() < context.declaration.max
            && (context.declaration.slots.is_none()
                || ControlDesk::first_empty_container_slot(&context.declaration, &children)
                    .is_some())
    }

    pub(super) fn tray_accepts_drag(&self, ctx: &ViewCtx<'_>) -> bool {
        let Some(stage) = self.container_tray.as_ref() else {
            return false;
        };
        let Some(projection) = self.current_projection(ctx) else {
            return false;
        };
        let Some(control) = page_control(projection.page, stage.parent) else {
            return false;
        };
        if self.container_drag.is_some() {
            return true;
        }
        let Some(catalog) = ctx.deck.plugins().catalog.as_ref() else {
            return false;
        };
        let Some(context) = container_context_of(control, catalog) else {
            return false;
        };
        let children = container_children(control);
        if let Some(drag) = &self.action_drag {
            return container_action_room(
                catalog.get(),
                &drag.action,
                &context.declaration,
                &children,
            ) == Some(true);
        }
        if self.control_drag.is_some() {
            return self
                .dragged_nested_for_page(projection.page)
                .is_some_and(|child| {
                    ControlDesk::copied_child_accepted(&child, &context.declaration, catalog)
                        && children.len() < context.declaration.max
                });
        }
        false
    }

    /// The current page face: the key grid and the touch strip
    /// with the device's live faces.
    #[expect(
        clippy::too_many_lines,
        reason = "one ordered physical front plane keeps every interactive control above its shared chassis"
    )]
    pub(super) fn view_canvas<'a>(
        &'a self,
        projection: &Projection<'a>,
        ctx: &ViewCtx<'a>,
        affordances_alpha: f32,
        device_colors: DeviceFaceColors,
    ) -> Element<'a, Message> {
        let target_width = self
            .displayed_workbench_face_size(projection.kind, ctx.window_size, ctx.layout, ctx.skin)
            .width;
        let Some(mut geometry) = deck_face_geometry(projection.kind, target_width) else {
            return Space::new().into();
        };
        if projection.virtual_device {
            geometry.display = None;
            geometry.sensor_displays.clear();
            geometry.dials.clear();
        }
        let focus_id = FocusId(CANVAS_FOCUS.to_owned());
        let focused = ctx.focus.is_focused(&focus_id);
        let keys = projection.page.keys.as_slice();
        let key_roving_index = key_stop_index(self.selection, keys.len());
        let current = self.current_slot(ctx, keys.len());
        let control_kind = self
            .control_drag
            .as_ref()
            .map(|drag| drag.controller)
            .or_else(|| self.action_drag.as_ref().map(|drag| drag.controller))
            .or_else(|| {
                self.container_drag.and_then(|source| {
                    self.container_tiles
                        .iter()
                        .find(|tile| tile.stored_index == source)
                        .map(|tile| tile.controller)
                })
            });
        let mut plate = DeckPlate::new(projection.kind, target_width, ctx.skin, device_colors)
            .surface_controls(!projection.virtual_device)
            .landing_fraction(affordances_alpha);
        // The plate lights the touch points as the device does, once
        // the page's Infobar slot reports them. Until then
        // deckd wraps page navigation, so another page uses the
        // accent and one page uses that accent at 35 % per channel.
        let touch_points = self.live_touch_points_on_page(projection.page.id.as_str());
        let local_touch_colour = (touch_points.is_none() && projection.page_count <= 1)
            .then(|| one_page_touch_colour(device_colors.accent));
        plate = plate
            .touch_tint(
                touch_points.map_or([projection.page_count > 1; 2], |points| [points.lit; 2]),
            )
            .touch_colour(
                touch_points
                    .map(|points| myxstream_widgets::theme::iced_color(points.rgb.rgb()))
                    .or(local_touch_colour),
            );
        let landing_wash = self.landing_wash(ctx, affordances_alpha);
        if let Some(wash) = landing_wash {
            plate = plate.landing_wash(wash);
        }
        let mut layers: Vec<Element<'a, Message>> = vec![plate.into_element()];
        let mut landing_outlines = Vec::new();
        for (index, key_rect) in geometry.keys.iter().enumerate() {
            let control = keys.get(index).and_then(Option::as_ref);
            let occupied = control.is_some();
            let target = DropTargetId(format!("{}:key:{index}", projection.page.id));
            let own_open_container = self.container_drag.is_some()
                && self
                    .container_tray
                    .as_ref()
                    .is_some_and(|tray| tray.parent == Selection::Key(index));
            let candidate = ctx.drag.is_dragging()
                && !own_open_container
                && ((!occupied && control_kind == Some(Controller::Keypad))
                    || control.is_some_and(|control| {
                        self.page_container_candidate(control, projection.page, ctx)
                    }));
            let selected = self.selection_active && self.selection == Selection::Key(index);
            let title =
                control.map_or_else(String::new, |control| control_title(control).to_owned());
            let initial_state = control.and_then(|control| {
                let parts = control.parts();
                parts
                    .states
                    .as_slice()
                    .get(usize::from(parts.initial_state.get()))
            });
            let drag_source = matches!(
                ctx.drag.state(),
                DragState::Dragging {
                    payload: DragPayload {
                        source: DragSource::Slot(slot),
                        ..
                    },
                    ..
                } if slot.kind == "key" && usize::from(slot.index) == index
            ) && self
                .control_drag
                .as_ref()
                .is_some_and(|drag| drag.source_page == projection.page.id);
            let mut key = XDeckKey::new(index, ctx.skin)
                .dimensions(key_rect.width, key_rect.height)
                .device_colors(device_colors)
                .title(title)
                .glyph_reference(
                    initial_state.map_or("", |state| state.image.as_str()),
                    &self.icons,
                )
                .face(
                    projection
                        .drawn
                        .contains(SlotKey::Key(index))
                        .then(|| {
                            self.face_for_slot_on_page(&format!("key:{index}"), self.settled_page())
                        })
                        .flatten(),
                )
                .empty(!occupied)
                .selected(selected)
                .current(current == Some(Selection::Key(index)))
                .drag_source(drag_source)
                .affordances_alpha(affordances_alpha);
            if let Some(wash) = landing_wash {
                key = key.landing_wash(wash);
            }
            // One key-grid Tab stop: the selected key, or the corresponding
            // remembered key position while a dial owns selection, carries
            // the canvas focus id.
            if self.selection_active && index == key_roving_index && !self.setup_entry_focus_pending
            {
                key = key.focus(focus_id.clone(), focused); // clone: the roving key reports the app-owned focus id.
            }
            let key = key
                .copy(ctx.modifiers.control())
                .drop_hot(candidate && ctx.drag.hovered() == Some(&target))
                .drop_target(target.clone()) // clone: a refusal outline still needs the target after the key owns it.
                .drop_candidate(candidate)
                .object_name(format!("deckKey_{index}"));
            landing_outlines.extend(key.landing_outline(*key_rect));
            let key = key
                .into_element()
                .map(move |event| Message::Key(index, event));
            layers.push(setup_positioned(key, *key_rect));
        }
        // The landing morph's key outlines share one
        // layer above the keys rather than one layer per key.
        if !landing_outlines.is_empty() {
            layers.push(
                myxstream_widgets::deck::XLandingOutlines::new(
                    landing_outlines,
                    geometry.chassis.size(),
                )
                .into_element(),
            );
        }
        if let Some(display) = geometry.display
            && let Some(native_display) = projection
                .model
                .and_then(|model| deck_geometry::geometry(model).display)
        {
            if projection.dials > 0 {
                let strip = self.view_strip(
                    projection,
                    ctx,
                    display,
                    native_display.size,
                    &geometry.dials,
                    control_kind == Some(Controller::Encoder),
                    affordances_alpha,
                    true,
                    device_colors,
                );
                layers.push(setup_positioned(strip, display));
            } else if projection.model == Some(DeckModel::Neo) {
                // The window is the Infobar slot, a drop
                // target and a selectable stop showing the slot's live face.
                layers.push(setup_positioned(
                    self.view_infobar(
                        projection,
                        ctx,
                        display,
                        native_display.size,
                        affordances_alpha,
                        device_colors,
                    ),
                    display,
                ));
            }
        }
        if projection.dials > 0 && geometry.display.is_none() {
            let dial_layer = Rectangle::new(Point::ORIGIN, Size::new(1.0, 1.0));
            let dials = self.view_strip(
                projection,
                ctx,
                dial_layer,
                myxstream_core::deck_geometry::PhysicalSize {
                    width: 1,
                    height: 1,
                },
                &geometry.dials,
                control_kind == Some(Controller::Encoder),
                affordances_alpha,
                false,
                device_colors,
            );
            layers.push(setup_positioned(dials, dial_layer));
        }
        let canvas = stack(layers)
            .width(Length::Fixed(geometry.chassis.width))
            .height(Length::Fixed(geometry.chassis.height));
        let mut semantics = Semantics::new("Item", Role::Group);
        semantics.object_name = Some("controlCanvas".to_owned());
        semantics.name = Some("Stream Deck controls".to_owned());
        SemanticWidget::new(semantics, canvas).into()
    }

    /// The one current slot: the keyboard focus
    /// while it is on a canvas slot stop (with a docked editor Tab crosses
    /// the canvas without selecting), none while the touch
    /// display's own stop has it (the panel is marked whole), and the
    /// selection otherwise. `keys` is the shown page's key count.
    pub(super) fn current_slot(&self, ctx: &ViewCtx<'_>, keys: usize) -> Option<Selection> {
        if !self.selection_active {
            return None;
        }
        let focused = ctx.focus.focused();
        if let Some(index) = focused.and_then(strip_zone_index) {
            return Some(Selection::Dial(index));
        }
        match focused.map(|id| id.0.as_str()) {
            Some(CANVAS_FOCUS) => Some(Selection::Key(key_stop_index(self.selection, keys))),
            Some(INFOBAR_FOCUS) => Some(Selection::Infobar),
            // The touch display's own stop marks the whole panel instead.
            Some(TOUCH_STRIP_FOCUS) => None,
            _ => Some(self.selection),
        }
    }

    pub(super) fn raster_drop_affordances(
        &self,
        projection: &Projection<'_>,
        ctx: &ViewCtx<'_>,
    ) -> Vec<RasterDropAffordance> {
        let mut affordances = Vec::new();
        let control_kind = self
            .control_drag
            .as_ref()
            .map(|drag| drag.controller)
            .or_else(|| self.action_drag.as_ref().map(|drag| drag.controller));
        let hovered = ctx
            .drag
            .hovered()
            .and_then(parse_drop_target)
            .filter(|target| target.page == projection.page.id);
        if ctx.drag.is_dragging() && control_kind == Some(Controller::Keypad) {
            for (index, key) in projection.page.keys.as_slice().iter().enumerate() {
                if key.is_none() {
                    affordances.push(RasterDropAffordance {
                        control: CurrentOutline::Key(index),
                        hot: hovered.as_ref().is_some_and(|target| {
                            target.kind == SlotKind::Key && target.index == index
                        }),
                    });
                }
            }
        }
        if ctx.drag.is_dragging() && control_kind == Some(Controller::Encoder) {
            for (index, dial) in projection.page.dials.as_slice().iter().enumerate() {
                let hot = hovered
                    .as_ref()
                    .is_some_and(|target| target.kind == SlotKind::Dial && target.index == index);
                if dial.is_none() || hot {
                    affordances.push(RasterDropAffordance {
                        control: CurrentOutline::Dial(index),
                        hot,
                    });
                }
            }
        }
        let infobar_candidate = self
            .action_drag
            .as_ref()
            .is_some_and(|drag| drag.controller == Controller::Neo)
            && !matches!(projection.page.infobar, myxstream_ipc::types::Patch::Set(_));
        let infobar_hot = hovered
            .as_ref()
            .is_some_and(|target| target.kind == SlotKind::Infobar);
        if infobar_candidate || infobar_hot {
            affordances.push(RasterDropAffordance {
                control: CurrentOutline::Infobar,
                hot: infobar_hot,
            });
        }
        affordances
    }

    pub(super) fn raster_landing_morph(&self, affordances_alpha: f32) -> bool {
        affordances_alpha < 1.0
            && matches!(
                &self.setup_transition,
                Some(SetupTransition {
                    route: SetupTransitionRoute::Workbench { glide: true, .. },
                    ..
                })
            )
    }

    /// The touch strip: one zone per dial, the roving
    /// stop only on a selected dial.
    #[expect(
        clippy::too_many_arguments,
        reason = "the strip projection needs its page, physical geometry, drag state and landing alpha"
    )]
    #[expect(
        clippy::too_many_lines,
        reason = "the shared strip and dial projection keeps one interaction path"
    )]
    pub(super) fn view_strip<'a>(
        &'a self,
        projection: &Projection<'a>,
        ctx: &ViewCtx<'a>,
        display: Rectangle,
        native_display: myxstream_core::deck_geometry::PhysicalSize,
        dials: &[DialGeometry],
        dial_drag: bool,
        affordances_alpha: f32,
        display_visible: bool,
        device_colors: DeviceFaceColors,
    ) -> Element<'a, Message> {
        // A key-only action may still target an occupied dial when that dial
        // is a manifest-declared key container (Action Trigger). Project
        // those accepted containers as empty candidates for the strip wash;
        // the ordinary drop path remains the sole writer.
        let container_candidates: Vec<bool> = projection
            .page
            .dials
            .as_slice()
            .iter()
            .map(|dial| {
                let Some(control) = dial.as_ref() else {
                    return false;
                };
                if self.action_drag.is_none() {
                    return self.page_container_candidate(control, projection.page, ctx);
                }
                let Some(drag) = self.action_drag.as_ref() else {
                    return false;
                };
                let Some(catalog) = ctx.deck.plugins().catalog.as_ref() else {
                    return false;
                };
                let Some(context) = container_context_of(control, catalog) else {
                    return false;
                };
                let children = container_children(control);
                container_action_room(catalog.get(), &drag.action, &context.declaration, &children)
                    == Some(true)
            })
            .collect();
        let container_knobs: Vec<bool> = projection
            .page
            .dials
            .as_slice()
            .iter()
            .map(|dial| {
                dial.as_ref().is_some_and(|control| {
                    ctx.deck
                        .plugins()
                        .catalog
                        .as_ref()
                        .is_some_and(|catalog| container_context_of(control, catalog).is_some())
                })
            })
            .collect();
        let zones: Vec<ZoneSpec<'_>> = (0..projection.dials)
            .map(|index| {
                (
                    index,
                    projection
                        .page
                        .dials
                        .as_slice()
                        .get(index)
                        .and_then(Option::as_ref),
                )
            })
            .map(|(index, dial)| ZoneSpec {
                occupied: dial.is_some(),
                title: dial.map_or_else(
                    || Cow::Borrowed(""),
                    |control| Cow::Borrowed(control_title(control)),
                ),
                face: projection
                    .drawn
                    .contains(SlotKey::Dial(index))
                    .then(|| {
                        self.face_for_slot_on_page(&format!("dial:{index}"), self.settled_page())
                    })
                    .flatten(),
            })
            .collect();
        let trigger_feedback = (0..projection.dials)
            .map(|index| self.live_trigger_feedback_on_page(index, self.settled_page()))
            .collect();
        let selected = self
            .selection_active
            .then_some(self.selection)
            .and_then(|selection| match selection {
                Selection::Dial(index) => Some(index),
                Selection::Key(_) | Selection::Infobar => None,
            });
        let index = strip_stop_index(self.selection, self.selection_active);
        let focus_id = strip_zone_id(index);
        let focused = ctx.focus.is_focused(&focus_id);
        let background_id = FocusId(TOUCH_STRIP_FOCUS.to_owned());
        let background_focused = ctx.focus.is_focused(&background_id);
        let current = match self.current_slot(ctx, projection.page.keys.as_slice().len()) {
            Some(Selection::Dial(index)) => Some(index),
            Some(Selection::Key(_) | Selection::Infobar) | None => None,
        };
        let drop_hot = ctx
            .drag
            .hovered()
            .and_then(parse_drop_target)
            .and_then(|target| {
                (target.page == projection.page.id && target.kind == SlotKind::Dial)
                    .then_some(target.index)
            });
        let drag_source = match ctx.drag.state() {
            DragState::Dragging {
                payload:
                    DragPayload {
                        source: DragSource::Slot(slot),
                        ..
                    },
                ..
            } if slot.kind == "dial"
                && self
                    .control_drag
                    .as_ref()
                    .is_some_and(|drag| drag.source_page == projection.page.id) =>
            {
                Some(usize::from(slot.index))
            }
            _ => None,
        };
        let mut strip = XTouchStrip::new(
            zones,
            u32::from(native_display.width),
            u32::from(native_display.height),
            ctx.skin,
        )
        .display_width(display.width)
        .trigger_feedback(trigger_feedback)
        .device_colors(device_colors)
        .dial_targets(
            dials
                .iter()
                .map(|dial| {
                    Rectangle::new(
                        Point::new(
                            dial.centre.x - dial.radius - display.x,
                            dial.centre.y - dial.radius - display.y,
                        ),
                        Size::new(dial.radius * 2.0, dial.radius * 2.0),
                    )
                })
                .collect(),
        )
        .interactive_knobs(container_knobs)
        .interactive(true)
        .report_hover(!ctx.drag.is_dragging())
        .affordances_alpha(affordances_alpha)
        .background_focus(background_id, background_focused)
        .selected(selected)
        .current(current)
        // The plate draws the physical dials and their labels under
        // the panel, so the strip lays out no caption row of its own.
        .captions(false)
        .roving(index, focus_id, focused);
        if !display_visible {
            strip = strip.dials_only();
        }
        if let Some(wash) = self.landing_wash(ctx, affordances_alpha) {
            strip = strip.landing_wash(wash);
        }
        let drop_candidates: Vec<bool> = (0..projection.dials)
            .map(|index| {
                ctx.drag.is_dragging()
                    && ((dial_drag
                        && projection
                            .page
                            .dials
                            .as_slice()
                            .get(index)
                            .is_none_or(Option::is_none))
                        || container_candidates.get(index).copied().unwrap_or(false))
            })
            .collect();
        // Only an accepted candidate keeps the coupled hot mark. Refused
        // targets, including containers and wrong-kind slots, stay at rest
        // with no wash or outline.
        let drop_hot = drop_hot.filter(|index| {
            !self.drag_refused && drop_candidates.get(*index).copied().unwrap_or(false)
        });
        let strip: Element<'a, Message> = strip
            .zone_ids(&strip_zone_id)
            .copy(ctx.modifiers.control())
            .drop_candidates(drop_candidates)
            .drop_hot(drop_hot)
            .drag_source(drag_source)
            .drop_targets(projection.page.id.as_str())
            .object_name(if display_visible {
                "deckTouchStrip"
            } else {
                "deckDials"
            })
            .into_element()
            .map(Message::Strip);
        strip
    }

    /// The Neo Infobar slot: one display zone over the
    /// window, carrying the slot's live face, the 2 px selection edge, the
    /// keyboard stop and the `infobar` drop target. An empty slot is the
    /// window's ground, nothing else; while a control's live face
    /// has not arrived, its page name and count are drawn over it locally.
    pub(super) fn view_infobar<'a>(
        &'a self,
        projection: &Projection<'a>,
        ctx: &ViewCtx<'a>,
        display: Rectangle,
        native_display: myxstream_core::deck_geometry::PhysicalSize,
        affordances_alpha: f32,
        device_colors: DeviceFaceColors,
    ) -> Element<'a, Message> {
        let face = self.face_for_slot_on_page("infobar:0", self.settled_page());
        let focus_id = FocusId(INFOBAR_FOCUS.to_owned());
        let focused = ctx.focus.is_focused(&focus_id);
        let current = self.current_slot(ctx, projection.page.keys.as_slice().len())
            == Some(Selection::Infobar);
        let candidate = ctx.drag.is_dragging()
            && self
                .action_drag
                .as_ref()
                .is_some_and(|drag| drag.controller == Controller::Neo);
        let hot = ctx
            .drag
            .hovered()
            .and_then(parse_drop_target)
            .filter(|target| target.page == projection.page.id && target.kind == SlotKind::Infobar)
            .map(|_| 0);
        let selected = self.selection_active && self.selection == Selection::Infobar;
        let occupied = matches!(projection.page.infobar, myxstream_ipc::types::Patch::Set(_));
        let invalid = page_control(projection.page, Selection::Infobar)
            .is_some_and(|control| control.parts().invalid.is_some());
        let strip = XTouchStrip::new(
            vec![ZoneSpec {
                occupied,
                title: Cow::Borrowed(if invalid { "Invalid" } else { "" }),
                face,
            }],
            u32::from(native_display.width),
            u32::from(native_display.height),
            ctx.skin,
        )
        .display_width(display.width)
        .display_only(true)
        .device_colors(device_colors)
        .interactive(true)
        .drag_enabled(false)
        .affordances_alpha(affordances_alpha)
        .selected(selected.then_some(0))
        .current(current.then_some(0))
        .roving(0, focus_id, focused)
        .zone_ids(&infobar_zone_id)
        .drop_candidates(vec![candidate && !occupied])
        .drop_hot(hot)
        .drop_targets(projection.page.id.as_str())
        .drop_kind("infobar")
        .object_name("deckInfobar")
        .into_element()
        .map(Message::Infobar);
        if face.is_some() || !occupied || invalid {
            return strip;
        }
        let local = neo_info_bar_with(
            page_display_name(projection.page, projection.page_number).into(),
            projection.page_number,
            projection.page_count,
            native_display,
            display.width,
            ctx.skin,
            device_colors,
            false,
        )
        .map(Message::Infobar);
        stack![strip, local].into()
    }

    /// The actions dock: the rail and its panel.
    pub(super) fn view_actions<'a>(
        &'a self,
        tab: ActionTab,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let keys = action_count(ctx, Controller::Keypad);
        let dials = action_count(ctx, Controller::Encoder);
        // A Neo's second tab is the Infobar; it shares the second
        // focus stop, as no deck has both dials and an Infobar.
        let infobar = shown_deck_has_infobar(ctx.deck).then(|| action_count(ctx, Controller::Neo));
        let key_id = FocusId(RAIL_KEYS_FOCUS.to_owned());
        let dial_id = FocusId(RAIL_DIALS_FOCUS.to_owned());
        if tab == ActionTab::Closed {
            let focused = if ctx.focus.is_focused(&key_id) {
                Some(RailTab::Keys)
            } else if ctx.focus.is_focused(&dial_id) {
                Some(if infobar.is_some() {
                    RailTab::Infobar
                } else {
                    RailTab::Dials
                })
            } else {
                None
            };
            let rail = container(
                XActionsRail::new(
                    keys,
                    shown_deck_has_dials(ctx.deck).then_some(dials),
                    ctx.skin,
                )
                .infobar(infobar.is_some())
                .width(Self::actions_rail_width(ctx.window_size.width))
                .focus(key_id, dial_id, focused)
                .ring_visible(ctx.focus.ring().show(true))
                .into_element()
                .map(Message::Rail),
            )
            .padding(ACTION_RAIL_BORDER_INSET)
            .width(Length::Fixed(Self::actions_rail_width(
                ctx.window_size.width,
            )))
            .height(Length::Fill);
            return swallow(OmChip::new(rail, ChipKind::OverlayPanel, ctx.skin));
        }
        swallow(self.action_picker(
            self.settled_panel_width_for(ctx.window_size.width),
            tab,
            keys,
            infobar.unwrap_or(dials),
            ctx,
        ))
    }

    /// Width-parameterised action-picker content. Dock placement remains
    /// owned by the workbench layout; this method owns only the panel.
    #[expect(
        clippy::too_many_lines,
        reason = "one panel composition keeps header, body, enablement, and pinned footer together"
    )]
    pub(super) fn action_picker<'a>(
        &'a self,
        panel_width: f32,
        tab: ActionTab,
        keys: usize,
        dials: usize,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let stage_context = self.container_tray.as_ref().and_then(|stage| {
            let projection = self.current_projection(ctx)?;
            let control = page_control(projection.page, stage.parent)?;
            container_context_of(control, ctx.deck.plugins().catalog.as_ref()?)
        });
        let dials_tab = tab == ActionTab::Dials;
        let has_dials = shown_deck_has_dials(ctx.deck);
        let tabs_id = FocusId(PANEL_TABS_FOCUS.to_owned());
        // The stage's tab counts the actions the container accepts.
        let filtered_count = stage_context.as_ref().map_or(0, |stage| {
            ctx.deck.plugins().catalog.as_ref().map_or(0, |catalog| {
                catalog
                    .get()
                    .builtin
                    .get()
                    .actions
                    .as_slice()
                    .iter()
                    .filter(|action| {
                        action.controllers.contains(stage.declaration.controller)
                            && container_accepts(action, &stage.declaration)
                    })
                    .count()
            })
        });
        let (stage_tab, stage_label) = match stage_context
            .as_ref()
            .map(|stage| stage.declaration.controller)
        {
            Some(Controller::Encoder) => ("dials", "Dials"),
            Some(Controller::Neo) => ("infobar", "Infobar"),
            Some(Controller::Keypad) | None => ("keys", "Keys"),
        };
        let mut tabs = if let Some(stage) = &stage_context {
            vec![
                TabItem::new(
                    "keys",
                    format!(
                        "Keys {}",
                        if stage.declaration.controller == Controller::Keypad {
                            filtered_count
                        } else {
                            keys
                        }
                    ),
                )
                .disabled(stage.declaration.controller != Controller::Keypad),
                TabItem::new(
                    "dials",
                    format!(
                        "Dials {}",
                        if stage.declaration.controller == Controller::Encoder {
                            filtered_count
                        } else {
                            dials
                        }
                    ),
                )
                .disabled(stage.declaration.controller != Controller::Encoder),
            ]
        } else {
            vec![TabItem::new(stage_tab, format!("{stage_label} {keys}"))]
        };
        if stage_context.is_none() && has_dials {
            tabs.push(TabItem::new("dials", format!("Dials {dials}")));
        } else if stage_context.is_none() && shown_deck_has_infobar(ctx.deck) {
            // The Neo's Infobar tab, without a count: a page has one Infobar.
            tabs.push(TabItem::new("infobar", "Infobar"));
        }
        let current = if stage_context.is_some() {
            stage_tab
        } else {
            match tab {
                ActionTab::Dials => "dials",
                ActionTab::Infobar => "infobar",
                ActionTab::Keys | ActionTab::Closed => "keys",
            }
        };
        let header = OmTabs::new(tabs, current, ctx.skin)
            .object_name("actionsPanelTabs")
            .focus(tabs_id.clone(), ctx.focus.is_focused(&tabs_id)) // clone: the tabs and the focus query share the id.
            .ring_visible(ctx.focus.shows_ring(&tabs_id))
            .variant(TabsVariant::Segmented)
            .app(true)
            .on_activate(Message::ActionsTab);
        let search_id = FocusId(ACTION_SEARCH_FOCUS.to_owned());
        let rows = self.action_tree.borrow_dependent();
        let focused = ctx
            .focus
            .focused()
            .and_then(action_row_index)
            .filter(|index| *index < rows.0.len())
            .or_else(|| {
                self.action_focus
                    .filter(|index| ctx.focus.is_focused(&action_row_focus(*index)))
            });
        let mut header_column = Column::new().push(header);
        if let Some(stage) = &stage_context {
            let kind = ContainerKind::of(&stage.declaration);
            let slot = self
                .container_tray
                .as_ref()
                .map_or_else(String::new, |tray| tray.parent.slot_name());
            let caption = if kind == ContainerKind::DialStack {
                format!("Dial actions for {} · {slot}", stage.name)
            } else {
                format!("Actions for {} · {slot}", stage.name)
            };
            let selected = self
                .container_tray
                .as_ref()
                .is_some_and(|tray| tray.selected.is_some());
            let line = match kind {
                ContainerKind::DialStack => {
                    "A Dial Stack holds dial actions only. Key actions and containers are hidden."
                }
                ContainerKind::Wheel => "A Wheel runs key actions, so this is the Keys list.",
                ContainerKind::Trigger => {
                    "A Trigger runs key actions, one per gesture, so this is the Keys list."
                }
                _ if selected => "New actions go in after the selected one.",
                _ => "Containers are hidden: one cannot hold another.",
            };
            header_column = header_column.push(
                Column::new()
                    .spacing(ctx.skin.metrics().space(0.0))
                    .push(
                        OmText::new(caption, ctx.skin)
                            .role(TextRole::BodySmall)
                            .wrap(Wrap::Word)
                            .width(Length::Fill)
                            .object_name("actionsPanelContext"),
                    )
                    // The container's line wraps inside the panel.
                    .push(
                        OmText::new(line, ctx.skin)
                            .role(TextRole::Caption)
                            .wrap(Wrap::Word)
                            .width(Length::Fill)
                            .object_name("actionsPanelContainerHint"),
                    ),
            );
        }
        let header: Element<'a, Message> = header_column
            .push(
                OmTextInput::new(self.action_search.as_str(), ctx.skin)
                    .placeholder("Search · Ctrl + F")
                    .width(Length::Fill)
                    .accessible_name("Search actions")
                    .object_name(ACTION_SEARCH_FOCUS)
                    .focus(search_id.clone(), ctx.focus.is_focused(&search_id)) // clone: the input owns the shared search focus id.
                    .ring_visible(ctx.focus.shows_ring(&search_id))
                    .on_edit(Message::ActionSearch),
            )
            .spacing(ctx.skin.metrics().space(12.0))
            .into();
        let body: Element<'a, Message> =
            if rows.0.is_empty() && !self.action_search.trim().is_empty() {
                OmEmptyState::new("No compatible actions match this search.", ctx.skin)
                    .object_name("actionsPanelEmpty")
                    .into()
            } else {
                XActionTree::new(&rows.0, ctx.skin, &self.icons)
                    .focused(focused)
                    .ring_visible(
                        focused.is_some_and(|index| ctx.focus.shows_ring(&action_row_focus(index))),
                    )
                    .focus_ids(&action_row_focus)
                    .drag_enabled(!self.busy)
                    .object_name("controlActionTree")
                    .into_element()
                    .map(Message::ActionTree)
            };
        let projection = self
            .selection_active
            .then(|| self.current_projection(ctx))
            .flatten();
        let selected_empty = projection
            .as_ref()
            .is_some_and(|projection| !self.selection_has_control(projection));
        let selected_invalid = projection
            .and_then(|projection| page_control(projection.page, self.selection))
            .is_some_and(|control| control.parts().invalid.is_some());
        let matching_slot = matches!(
            (self.selection, tab),
            (Selection::Key(_), ActionTab::Keys)
                | (Selection::Dial(_), ActionTab::Dials)
                | (Selection::Infobar, ActionTab::Infobar)
        );
        let highlighted = focused
            .and_then(|index| rows.0.get(index))
            .is_some_and(myxstream_widgets::deck::TreeRow::actionable);
        let can_assign = (stage_context.is_some()
            || ((selected_empty || selected_invalid) && matching_slot))
            && highlighted
            && !self.busy;
        let unavailable = focused
            .and_then(|index| rows.0.get(index))
            .and_then(|row| self.stage_unavailable.get(row.key));
        let (hint, assign_label) = if let Some(stage) = &stage_context {
            (
                // clone: the footer text owns the unavailable row's reason.
                unavailable.map_or_else(|| "Drag in or double-click".to_owned(), Clone::clone),
                format!("Add to {}", stage.name),
            )
        } else if selected_invalid && matching_slot {
            (
                "Choose a new action".to_owned(),
                format!("Replace {}", self.selection.slot_name()),
            )
        } else if selected_empty && matching_slot {
            (
                "Drag onto the deck".to_owned(),
                format!("Assign to {}", self.selection.slot_name()),
            )
        } else {
            let hint = match tab {
                ActionTab::Infobar => "Drag onto the Infobar".to_owned(),
                _ => format!(
                    "Drag onto the deck · select an empty {}",
                    if dials_tab { "dial" } else { "key" }
                ),
            };
            (hint, "Assign".to_owned())
        };
        let hint = OmText::new(hint, ctx.skin)
            .role(TextRole::BodySmall)
            .object_name("actionsPanelFooter");
        let assign = OmButton::new(assign_label, ctx.skin)
            .variant(ButtonVariant::Outline)
            .enabled_action(can_assign)
            .object_name("actionsPanelAssign")
            .on_press(Message::AssignHighlighted);
        // The button beside its hint needs the full 400 px panel; a narrower
        // panel puts the hint on its own line, so the button keeps its whole
        // label (`Add to Multi Action Switch`, or `Assign` beside `Drag onto
        // the deck · select an empty key`, at 340 px).
        let footer: Element<'a, Message> = if panel_width + f32::EPSILON < ACTIONS_PANEL_WIDTH {
            iced::widget::column![
                hint,
                row![Space::new().width(Length::Fill), assign].align_y(iced::Alignment::Center)
            ]
            .spacing(ctx.skin.metrics().space(4.0))
            .into()
        } else {
            row![hint, Space::new().width(Length::Fill), assign]
                .spacing(ctx.skin.metrics().space(8.0))
                .align_y(iced::Alignment::Center)
                .into()
        };
        let mut semantics = Semantics::new("XActionsPanel", Role::Group);
        semantics.object_name = Some("actionsPanel".to_owned());
        semantics.name = Some(
            if dials_tab {
                "Dial actions"
            } else {
                "Key actions"
            }
            .to_owned(),
        );
        SemanticWidget::new(
            semantics,
            OmPanel::new(header, body, panel_width, ctx.skin)
                .body_id(ACTION_SCROLL_ID)
                .persistent_body_bar(true)
                .footer(footer),
        )
        .into()
    }
}
