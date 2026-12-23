//! Workbench, dialogues, menus and picker overlays.

use super::{
    APPEARANCE_DIALOG_WIDTH, APPEARANCE_SWATCH_EDGE, ChipKind, Cow, Elide, OmChip, OmSectionLabel,
    STANDARD_DIALOG_WIDTH, TouchPickerRowState, Wrap, deck_face_geometry, dialog_metadata, row,
    stack,
};
use crate::screens::control_desk::*;

impl ControlDesk {
    #[expect(
        clippy::too_many_lines,
        reason = "the workbench assembles one cohesive, state-dependent deck front"
    )]
    pub(in crate::screens::control_desk) fn view_workbench<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        if let Some(switch) = &self.deck_switch {
            return self.view_deck_switch(switch, ctx);
        }
        let root_ctx = ctx;
        let plate_ctx = ViewCtx {
            skin: self
                .theme_frame_hold
                .as_ref()
                .filter(|hold| hold.skin_ready || hold.table_waiting)
                .map_or(ctx.skin, |hold| hold.previous_skin.as_ref()),
            ..*ctx
        };
        let ctx = &plate_ctx;
        let landing = self.workbench_landing_state(ctx.deck);
        let workbench_front = landing.front;
        let raster_landing = matches!(workbench_front, WorkbenchFront::Raster(_));
        let front_hidden = landing.front_hidden;
        let chrome_alpha = landing.chrome_alpha;
        let setup_affordances_alpha = landing.affordances_alpha;
        let page_controls_alpha = landing.page_controls_alpha;
        let chrome_ctx = ViewCtx {
            skin: self.chrome_skin.as_ref().unwrap_or(root_ctx.skin),
            ..*root_ctx
        };
        let Some(kind) = ctx
            .deck
            .shown()
            .and_then(|shown| ctx.deck.model().device(shown))
            .and_then(Self::setup_kind)
        else {
            return Space::new().into();
        };
        let face = self.displayed_workbench_face_size(kind, ctx.window_size, ctx.layout, ctx.skin);
        let area = Self::workbench_body_rect(ctx.window_size, ctx.layout);
        let chassis = self.workbench_chassis_rect(kind, ctx);
        let chassis_corner_radius = deck_face_geometry(kind, chassis.width)
            .map_or(0.0, |geometry| geometry.chassis_corner_radius);
        let front = Rectangle::new(
            Point::new(chassis.x - area.x, chassis.y - area.y),
            chassis.size(),
        );
        let device_colors = shown_device_face_colors(ctx.deck, ctx.skin);
        let projection = self.current_projection(ctx);
        let projection_ready = projection.is_some();
        let fallback_dials = projection
            .as_ref()
            .filter(|projection| !projection.virtual_device)
            .and_then(|_| deck_face_geometry(kind, face.width))
            .map_or_else(Vec::new, |geometry| geometry.dials);
        let canvas: Element<'a, Message> = projection.as_ref().map_or_else(
            || {
                Space::new()
                    .width(Length::Fixed(face.width))
                    .height(Length::Fixed(face.height))
                    .into()
            },
            |projection| self.view_canvas(projection, ctx, setup_affordances_alpha, device_colors),
        );
        let focused_stop = focused_carousel_stop(ctx.focus.focused(), &self.slots);
        let profile_name = projection.as_ref().map_or("", |value| value.profile_name);
        let current_outline = projection.as_ref().and_then(|projection| {
            if ctx.focus.is_focused(&FocusId(TOUCH_STRIP_FOCUS.to_owned())) {
                return Some(CurrentOutline::TouchStrip);
            }
            self.current_slot(ctx, projection.page.keys.as_slice().len())
                .map(|selection| match selection {
                    Selection::Key(index) => CurrentOutline::Key(index),
                    Selection::Dial(index) => CurrentOutline::Dial(index),
                    Selection::Infobar => CurrentOutline::Infobar,
                })
        });
        let raster_drops = projection.as_ref().map_or_else(Vec::new, |projection| {
            self.raster_drop_affordances(projection, ctx)
        });
        let landing_morph = self.raster_landing_morph(setup_affordances_alpha);
        // At every full width the deck glides between its places beside the
        // tray and is drawn above the editor and actions panel for the whole
        // motion, so no column hides part of it.
        let page_chrome = self.page_chrome_alpha();
        let lifted = self.drawn_container_tray().is_some()
            && self.container_motion.animating
            && !self.setup_reduced;
        let owned_rasters = self
            .theme_frame_hold
            .as_ref()
            .filter(|hold| hold.skin_ready || hold.table_waiting)
            .and_then(|hold| {
                hold.previous_raster.as_ref().map(|previous| {
                    // clone: a held frame overrides one page without mutating the live raster map.
                    let mut rasters = self.carousel_rasters.as_ref().clone();
                    rasters.insert(
                        hold.page.clone(),    // clone: the held map owns its page identity.
                        Arc::clone(previous), // clone: the held map shares the immutable prior raster.
                    );
                    Arc::new(rasters)
                })
            })
            .unwrap_or_else(|| {
                Arc::clone(&self.carousel_rasters) // clone: the element owns the live raster map.
            });
        let canvas_band = self.carousel_side_band(ctx.window_size, ctx.layout, ctx.skin);
        let side_clip = Rectangle::new(
            Point::new(canvas_band.x - area.x, canvas_band.y - area.y),
            canvas_band.size(),
        );
        let carousel = XPageCarousel::new(
            &self.carousel,
            &self.slots,
            face,
            self.now,
            ctx.skin,
            Message::Carousel,
        )
        .current_face(canvas)
        .face_ready(matches!(workbench_front, WorkbenchFront::Live))
        .current_outline(current_outline)
        .drop_affordances(raster_drops)
        .landing_morph(landing_morph)
        .front_rect(front)
        .chassis_corner_radius(chassis_corner_radius)
        .device_ring(true)
        .side_pages(page_chrome.is_some())
        .page_chrome(page_chrome.is_some())
        .side_alpha(page_chrome.unwrap_or(0.0))
        .front_hidden(front_hidden)
        .external_front_edges(
            raster_landing
                && matches!(
                    &self.setup_transition,
                    Some(SetupTransition {
                        route: SetupTransitionRoute::Chooser { .. },
                        ..
                    })
                ),
        )
        .chrome_alpha(chrome_alpha)
        .affordances_alpha(setup_affordances_alpha)
        .page_controls_alpha(page_controls_alpha * page_chrome.unwrap_or(0.0))
        .page_controls_if(projection_ready && page_chrome.is_some(), !self.busy)
        .pager_in_label_row(false)
        .paint_beyond(lifted)
        .side_clip(side_clip)
        .device_colors(device_colors)
        .fallback_dials(fallback_dials)
        .owned_rasters(
            owned_rasters,
            self.new_page_raster.clone(), // clone: the returned element owns the cached New-page raster.
        )
        .scale(ctx.scale_factor)
        .drag_active(ctx.drag.is_dragging())
        .drag_continuation(self.action_drag.is_some() && self.action_tab == ActionTab::Closed)
        .profile(profile_name)
        .focus(focused_stop, &carousel_stop_id, ctx.focus.ring().show(true))
        .into_element();
        let mut chrome_semantics = Semantics::new("PageChromeAlpha", Role::Generic);
        chrome_semantics.object_name = Some("pageChromeAlpha".to_owned());
        chrome_semantics.state.value = Some(myxstream_widgets::semantics::SemanticValue::Number(
            f64::from(page_chrome.unwrap_or(0.0)),
        ));
        let carousel: Element<'a, Message> = SemanticWidget::new(chrome_semantics, carousel).into();
        let front: Element<'a, Message> = if self.drawn_container_tray().is_some() {
            let tray = projection.as_ref().map_or_else(
                || Space::new().into(),
                |projection| self.view_container_tray(projection, root_ctx),
            );
            // The deck stays live above the tray band at every width. It
            // comes first in focus order and is drawn over the band, so the
            // fading tray never hides it while it glides out.
            let band = iced::widget::column![Space::new().height(Length::Fill), tray]
                .width(Length::Fill)
                .height(Length::Fill);
            crate::app::overlay_host::FrontOver::new(
                crate::app::overlay_host::Lifted::new(
                    container(carousel).width(Length::Fill).height(Length::Fill),
                    lifted,
                ),
                band,
            )
            .into()
        } else {
            carousel
        };
        let body = self.workbench_body(front, face, root_ctx, &chrome_ctx, None);
        Self::workbench_loader(body)
    }

    /// Keeps the preceding deck's complete front until the selected deck has
    /// supplied both fresh state and a composed target raster.
    pub(super) fn view_deck_switch<'a>(
        &'a self,
        switch: &'a DeckSwitchFront,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let face = Self::workbench_face_size(switch.kind, ctx.window_size, ctx.layout);
        let area = Self::workbench_body_rect(ctx.window_size, ctx.layout);
        let chassis = geometry::workbench_chassis_rect(ctx.window_size, ctx.layout, switch.kind);
        let front = Rectangle::new(
            Point::new(chassis.x - area.x, chassis.y - area.y),
            chassis.size(),
        );
        let corner = deck_face_geometry(switch.kind, chassis.width)
            .map_or(0.0, |geometry| geometry.chassis_corner_radius);
        let held_ctx = ViewCtx {
            skin: &switch.skin,
            ..*ctx
        };
        let canvas: Element<'a, Message> = Space::new()
            .width(Length::Fixed(face.width))
            .height(Length::Fixed(face.height))
            .into();
        let carousel = XPageCarousel::new(
            &switch.carousel,
            &switch.slots,
            face,
            self.now,
            &switch.skin,
            Message::Carousel,
        )
        .current_face(canvas)
        .face_ready(false)
        .current_outline(switch.current_outline)
        .front_rect(front)
        .chassis_corner_radius(corner)
        .device_ring(true)
        .page_controls_if(true, true)
        .device_colors(switch.device_colors)
        .owned_rasters(
            Arc::clone(&switch.rasters), // clone: the held element shares the captured raster map.
            switch.new_page_raster.clone(), // clone: the held element owns the captured New-page raster.
        )
        .scale(ctx.scale_factor)
        .profile(&switch.profile)
        .focus(
            switch.focused_stop.clone(), // clone: the held element owns its captured focus stop.
            &carousel_stop_id,
            ctx.focus.ring().show(true),
        )
        .into_element();
        let chrome_ctx = ViewCtx {
            skin: self.chrome_skin.as_ref().unwrap_or(ctx.skin),
            ..*ctx
        };
        let body = self.workbench_body(carousel, face, &held_ctx, &chrome_ctx, Some(switch));
        Self::workbench_loader(body)
    }

    pub(super) fn workbench_loader(body: Element<'_, Message>) -> Element<'_, Message> {
        let mut presentation = Semantics::new("XControlDeskPresentation", Role::Group);
        presentation.object_name = Some("controlDeskPresentation".to_owned());
        presentation.name = Some("Control Desk".to_owned());
        let body = SemanticWidget::new(presentation, body);

        // The presentation is owned through this
        // Loader.  It is observable in the frozen dump and is also the
        // readiness boundary used while the desk is preparing.
        let mut loader = Semantics::new("Loader", Role::Group);
        loader.object_name = Some("liveControlDeskPresentation".to_owned());
        loader.state.source = Some("x/XControlDeskPresentation.qml".to_owned());
        SemanticWidget::new(loader, body).into()
    }

    /// One overlay frame per dialogue.
    pub(in crate::screens::control_desk) fn dialog_view<'a>(
        &'a self,
        dialog: Dialog,
        entry: &OverlayEntry,
        ctx: &ViewCtx<'a>,
    ) -> OverlayContent<'a, Message> {
        let (root, _) = dialog_metadata(dialog);
        let frame = match dialog {
            Dialog::PageBackground => self.appearance_dialog(ctx),
            Dialog::SaveAs => self.save_as_dialog(ctx),
            Dialog::DeleteProfile
            | Dialog::RemoveControl
            | Dialog::RemovePage
            | Dialog::CopyInfobar
            | Dialog::CopyTouchStrip => self.confirm_dialog(dialog, ctx),
        };
        let frame = frame
            .object_name(root)
            .focus(FocusId(entry.semantics_root.clone())) // clone: the dialog frame owns its entry root id.
            .on_dismiss(|_| Message::CloseDialog);
        let backdrop = OmScrim::new(ctx.skin)
            .kind(ScrimKind::Dialog)
            .object_name("controlDialogScrim");
        OverlayContent::new(frame, Placement::Centered).backdrop(backdrop)
    }

    /// Cancel then the accepting button; the standard footer
    /// spaces them.
    pub(super) fn dialog_footer<'a>(
        cancel: &'static str,
        accept: &'static str,
        accept_variant: ButtonVariant,
        accept_enabled: bool,
        accept_message: Message,
        ctx: &ViewCtx<'a>,
    ) -> [Element<'a, Message>; 2] {
        let cancel = desk_button(cancel, DIALOG_CANCEL_FOCUS, Message::CloseDialog, ctx)
            .variant(ButtonVariant::Outline);
        [
            cancel.into(),
            desk_button(accept, DIALOG_ACCEPT_FOCUS, accept_message, ctx)
                .variant(accept_variant)
                .enabled_action(accept_enabled)
                .into(),
        ]
    }

    /// The heading and body. The app footer owns key hints.
    pub(super) fn confirm_dialog<'a>(
        &'a self,
        dialog: Dialog,
        ctx: &ViewCtx<'a>,
    ) -> OmDialog<'a, Message> {
        let mut accept_variant = ButtonVariant::Danger;
        let (eyebrow, title, body, accept) = match dialog {
            // Not destructive, one undo step; as the Infobar copy.
            Dialog::CopyTouchStrip => {
                accept_variant = ButtonVariant::Primary;
                (
                    "TOUCH STRIP",
                    "Copy to all other pages?".to_owned(),
                    self.touch_strip_copy_body.clone(), // clone: the dialog text owns the summary taken at open.
                    "Copy",
                )
            }
            Dialog::CopyInfobar => {
                accept_variant = ButtonVariant::Primary;
                (
                    "INFOBAR",
                    "Copy to all other pages?".to_owned(),
                    self.infobar_copy_body.clone(), // clone: the dialog text owns the summary taken at open.
                    "Copy",
                )
            }
            Dialog::RemoveControl => {
                let target = self.remove_target.unwrap_or(self.selection);
                let container = self.current_projection(ctx).and_then(|projection| {
                    let control = page_control(projection.page, target)?;
                    let context =
                        container_context_of(control, ctx.deck.plugins().catalog.as_ref()?)?;
                    Some((context.name, container_children(control).len()))
                });
                let title = container.map_or_else(
                    || format!("Remove {}?", target.slot_name()),
                    |(name, count)| {
                        format!(
                            "Remove {name} and its {count} {} from {}?",
                            if count == 1 { "action" } else { "actions" },
                            target.slot_name()
                        )
                    },
                );
                (
                    "CONTROL",
                    title,
                    "Remove this control from the live layout? The GUI and device update together."
                        .to_owned(),
                    "Remove",
                )
            }
            Dialog::RemovePage => (
                "PAGE",
                "Remove page?".to_owned(),
                "Remove this page and its controls from the deck.".to_owned(),
                "Remove",
            ),
            _ => (
                "PROFILE",
                "Delete profile?".to_owned(),
                self.delete_summary(),
                "Delete",
            ),
        };
        let can_accept = dialog != Dialog::DeleteProfile
            || self
                .delete_preview
                .as_ref()
                .is_some_and(|preview| preview.parts().can_delete);
        let content = OmText::new(body, ctx.skin)
            .wrap(Wrap::Word)
            .width(Length::Fill)
            .object_name("controlDialogBody");
        let actions = Self::dialog_footer(
            "Cancel",
            accept,
            accept_variant,
            can_accept,
            Message::ConfirmDialog,
            ctx,
        );
        let frame = if dialog == Dialog::RemoveControl {
            OmDialog::standard_wrapped(content, Some(eyebrow), title, ctx.skin)
        } else {
            OmDialog::standard(content, Some(eyebrow), title, ctx.skin)
        };
        frame
            .footer(OmDialog::standard_footer_named(
                None::<&'static str>,
                "controlDialogHint",
                actions,
                ctx.skin,
            ))
            .width(STANDARD_DIALOG_WIDTH)
    }

    /// The deletion impact.
    pub(super) fn delete_summary(&self) -> String {
        let Some(preview) = self.delete_preview.as_ref() else {
            return String::new();
        };
        let parts = preview.parts();
        let replacement = if parts.live {
            format!(
                " The configured default “{}” becomes active atomically.",
                parts
                    .default_profile_name
                    .as_ref()
                    .map_or("profile", Name::as_str)
            )
        } else {
            String::new()
        };
        format!(
            "Delete “{}”?{replacement} {} page(s) and {} control(s) are deleted; {} app mapping(s) will be removed.",
            parts.profile_name.as_str(),
            parts.page_count.get(),
            parts.control_count.get(),
            parts.rule_ids.as_slice().len()
        )
    }

    /// "Save profile as".
    pub(super) fn save_as_dialog<'a>(&'a self, ctx: &ViewCtx<'a>) -> OmDialog<'a, Message> {
        let id = FocusId(SAVE_AS_NAME_FOCUS.to_owned());
        let body = iced::widget::column![
            OmText::new(
                "Creates a new profile from the published layout and makes it active.",
                ctx.skin
            )
            .wrap(Wrap::Word)
            .width(Length::Fill)
            .object_name("controlDialogBody"),
            OmTextInput::new(self.save_as_name.as_str(), ctx.skin)
                .placeholder("Profile name")
                .accessible_name("Profile name")
                .object_name(SAVE_AS_NAME_FOCUS)
                .width(Length::Fill)
                .focus(id.clone(), ctx.focus.is_focused(&id)) // clone: the input owns the id while the focus model is queried.
                .ring_visible(ctx.focus.shows_ring(&id))
                .on_edit(Message::SaveAsName)
                .on_accept(Message::SaveAsAccepted),
        ]
        .spacing(ctx.skin.metrics().space(2.0));
        let actions = Self::dialog_footer(
            "Cancel",
            "Save",
            ButtonVariant::Primary,
            Name::new(self.save_as_name.trim().to_owned()).is_ok(),
            Message::ConfirmDialog,
            ctx,
        );
        OmDialog::standard(body, Some("PROFILE"), "Save profile as", ctx.skin)
            .footer(OmDialog::standard_footer(
                None::<&'static str>,
                actions,
                ctx.skin,
            ))
            .width(STANDARD_DIALOG_WIDTH)
    }

    /// The page background dialog: placement, background colour, image,
    /// then Clear · Cancel · Apply.
    pub(super) fn appearance_dialog<'a>(&'a self, ctx: &ViewCtx<'a>) -> OmDialog<'a, Message> {
        let section_gap = ctx.skin.metrics().space(16.0);
        let label_gap = ctx.skin.metrics().space(8.0);
        let strip = self.appearance.target == AppearanceTarget::TouchStrip;
        let fit_value = fit_value(self.appearance.fit);
        let fits = [
            ("fit", "Fit"),
            ("fill", "Fill"),
            ("stretch", "Stretch"),
            ("tile", "Tile"),
            ("center", "Centre"),
        ]
        .into_iter()
        .map(|(value, label)| TabItem::new(value, label))
        .collect::<Vec<_>>();
        let fit_id = FocusId(APPEARANCE_FIT_FOCUS.to_owned());
        let intro = OmText::new(
            if strip {
                "One image across the whole touch strip on this page."
            } else {
                "One background across every key on this page."
            },
            ctx.skin,
        )
        .wrap(Wrap::Word)
        .width(Length::Fill)
        .object_name("pageBackgroundDescription");
        let placement = iced::widget::column![
            OmSectionLabel::new("Placement", ctx.skin).object_name("pageBackgroundPlacementLabel"),
            OmTabs::new(fits, fit_value, ctx.skin)
                .variant(TabsVariant::Joined)
                .object_name(APPEARANCE_FIT_FOCUS)
                .focus(fit_id.clone(), ctx.focus.is_focused(&fit_id)) // clone: the tabs and the focus query share the id.
                .ring_visible(ctx.focus.shows_ring(&fit_id))
                .on_activate(Message::AppearanceFit),
        ]
        .spacing(label_gap);
        let background = self.appearance_background(label_gap, ctx);
        let body = iced::widget::column![intro, placement, background, self.appearance_image(ctx),]
            .spacing(section_gap);
        let clear: Element<'a, Message> = desk_button(
            "Clear",
            APPEARANCE_CLEAR_FOCUS,
            Message::ClearAppearance,
            ctx,
        )
        .variant(ButtonVariant::Danger)
        .enabled_action(self.appearance.surface_set)
        .into();
        let footer_actions = Self::dialog_footer(
            "Cancel",
            "Apply",
            ButtonVariant::Primary,
            self.appearance_can_save(),
            Message::ApplyAppearance,
            ctx,
        );
        let title = if strip {
            "Touch strip image"
        } else {
            "Key background"
        };
        OmDialog::standard(
            body,
            Some(self.appearance.context.as_str()),
            title,
            ctx.skin,
        )
        .accent(true)
        .footer(OmDialog::standard_footer_split(
            Some(clear),
            footer_actions,
            ctx.skin,
        ))
        .width(APPEARANCE_DIALOG_WIDTH)
    }

    pub(super) fn appearance_background<'a>(
        &'a self,
        label_gap: f32,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let neutral = shown_palette_choice(ctx.deck) == PaletteChoice::Neutral;
        let palette = if neutral {
            &myxstream_artwork::DeckTheme::neutral_ref().keys
        } else {
            ctx.skin.device_key_palette()
        };
        let (swatch, colour_text) = match self.appearance.colour {
            ColorOrTheme::Hex(hex) => (
                myxstream_widgets::theme::iced_color(hex.rgb()),
                hex.to_string().to_uppercase(),
            ),
            ColorOrTheme::Role(role) => {
                let colour = myxstream_artwork::deck_colour(role, palette);
                (
                    myxstream_widgets::theme::iced_color(colour),
                    format!(
                        "{} · #{:02X}{:02X}{:02X}",
                        if neutral {
                            role.neutral_label()
                        } else {
                            role.label()
                        },
                        colour.red,
                        colour.green,
                        colour.blue
                    ),
                )
            }
            ColorOrTheme::Theme => (
                myxstream_widgets::theme::iced_color(palette.key_surface),
                "Theme".to_owned(),
            ),
        };
        iced::widget::column![
            OmSectionLabel::new("Background colour", ctx.skin)
                .object_name("pageBackgroundColourLabel"),
            row![
                OmChip::new(
                    Space::new()
                        .width(APPEARANCE_SWATCH_EDGE)
                        .height(APPEARANCE_SWATCH_EDGE),
                    ChipKind::Swatch(swatch),
                    ctx.skin,
                ),
                OmText::new(colour_text, ctx.skin).object_name("pageBackgroundHex"),
                desk_button(
                    "Choose colour…",
                    APPEARANCE_COLOUR_FOCUS,
                    Message::OpenColourPicker,
                    ctx
                )
                .variant(ButtonVariant::Outline)
                .compact(true),
            ]
            .spacing(ctx.skin.metrics().space(10.0))
            .align_y(iced::Alignment::Center),
        ]
        .spacing(label_gap)
        .into()
    }

    /// The dialogue's Image section: status, Choose image…, Clear image and
    /// the resource-store hint.
    pub(super) fn appearance_image<'a>(&'a self, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
        let spacing = ctx.skin.metrics().space(8.0);
        // A colour alone is a whole surface, the touch strip's too.
        let status = if self.appearance.asset.is_some() {
            "Imported image ready"
        } else {
            "Solid colour only"
        };
        iced::widget::column![
            OmSectionLabel::new("Image", ctx.skin).object_name("pageBackgroundImageLabel"),
            OmText::new(status, ctx.skin)
                .role(TextRole::BodySmall)
                .object_name("pageBackgroundImageStatus"),
            row![
                desk_button(
                    "Choose image…",
                    APPEARANCE_IMAGE_FOCUS,
                    Message::ChooseAppearanceImage,
                    ctx
                )
                .variant(ButtonVariant::Outline)
                .compact(true),
                desk_button(
                    "Clear image",
                    APPEARANCE_CLEAR_IMAGE_FOCUS,
                    Message::ClearAppearanceImage,
                    ctx
                )
                .variant(ButtonVariant::Outline)
                .compact(true)
                .enabled_action(self.appearance.asset.is_some()),
            ]
            .spacing(spacing),
            OmText::new(
                "Images are imported into the profile's resource store; host paths are never saved.",
                ctx.skin
            )
            .role(TextRole::Caption)
            .wrap(Wrap::Word)
            .width(Length::Fill)
            .object_name("pageBackgroundHint"),
        ]
        .spacing(spacing)
        .into()
    }

    pub(in crate::screens::control_desk) fn select_menu_view<'a>(
        menu: &'a SelectMenu,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let rows = Self::menu_rows(menu.kind, ctx.deck);
        let selected = Self::menu_selected(menu.kind, ctx.deck);
        let (name, object, width) = match menu.kind {
            SelectKind::Device => (
                device_selector_name(ctx.deck),
                "controlDeviceMenu",
                OmSelect::<Message>::menu_width(menu.anchor),
            ),
            SelectKind::Profile => (
                "Deck profile",
                "controlProfileMenu",
                OmSelect::<Message>::menu_width(menu.anchor),
            ),
        };
        OmMenu::new(
            rows,
            &menu.state,
            ctx.skin,
            Rectangle::new(Point::ORIGIN, ctx.window_size),
        )
        .anchor(menu.anchor)
        .width(width)
        .selected_value(selected.unwrap_or_default())
        .accessible_name(name)
        .object_name(object)
        .owner(FocusId(select_trigger(menu.kind).to_owned()))
        .on_event(Message::SelectMenu)
        .into()
    }

    /// Contextual key/dial editing, replacing the permanent edit row.
    pub(in crate::screens::control_desk) fn edit_menu_view<'a>(
        menu: &'a EditMenu,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let rows = menu.enablement.rows();
        OmMenu::new(
            rows,
            &menu.state,
            ctx.skin,
            Rectangle::new(Point::ORIGIN, ctx.window_size),
        )
        .anchor(menu.anchor)
        .width(180.0)
        // "Copy to all other pages…" and "Touch strip
        // background…" are wider than the 180 px the shorter rows need.
        .fit_rows()
        .accessible_name("Edit control")
        .object_name(EDIT_MENU_FOCUS)
        .owner(FocusId(EDIT_MENU_FOCUS.to_owned()))
        .on_event(Message::EditMenu)
        .into()
    }

    pub(super) fn touch_picker_row<'a>(
        &'a self,
        choice: TouchChoice,
        state: TouchPickerRowState,
        native_size: (u32, u32),
        device_colors: DeviceFaceColors,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let value = choice.value();
        let label_text = match choice {
            TouchChoice::Source(TouchSource::Follow) => self.follow_label,
            _ => touch_label(choice),
        };
        let id = touch_option_id(choice);
        let focused = ctx.focus.is_focused(&id);
        let face = match choice {
            TouchChoice::Source(_) => self.touch_previews.get(value),
            TouchChoice::None | TouchChoice::Custom | TouchChoice::CopyToPages => None,
        };
        let mut frame = XTouchStrip::new(
            vec![ZoneSpec {
                occupied: face.is_some(),
                title: Cow::Borrowed(""),
                face,
            }],
            native_size.0,
            native_size.1,
            ctx.skin,
        )
        .interactive(false)
        .display_only(true)
        .display_width(TOUCH_PREVIEW_WIDTH)
        // A swatch's empty ground is the device's, as on the plate.
        .device_colors(device_colors)
        .object_name(format!("touchStripPreview_{value}"));
        if choice == TouchChoice::Custom {
            frame = frame.display_glyph("camera", "touchStripImageGlyph_custom", &self.icons);
        }
        // The copy row is an action: no preview cell, so its label
        // follows the mark column, as an om menu row without previews.
        let preview: Option<Element<'a, Message>> =
            (choice != TouchChoice::CopyToPages).then(|| frame.into_element().map(Message::Strip));
        // The om menu's cell metrics, as
        // `OmMenu::item` lays out every other row: the mark cell at its
        // inset, the swatch after the icon gap, and the label after the
        // icon gap and the text column's left padding.
        let cells = myxstream_widgets::om::menu_row_cells(ctx.skin);
        let mark = OmText::new(if state.checked { "✓" } else { "" }, ctx.skin)
            .align(myxstream_widgets::text::Align::Center)
            .width(Length::Fixed(cells.cell_width))
            .object_name(format!("touchStripMark_{value}"));
        let label = OmText::new(label_text, ctx.skin)
            .width(Length::Fill)
            .elide(Elide::Right)
            .object_name(format!("touchStripLabel_{value}"));
        let mut content = row![Space::new().width(Length::Fixed(cells.mark_inset)), mark];
        if let Some(preview) = preview {
            content = content
                .push(Space::new().width(Length::Fixed(cells.icon_gap)))
                .push(preview);
        }
        let content = content
            .push(Space::new().width(Length::Fixed(cells.label_gap)))
            .push(label)
            .align_y(iced::Alignment::Center)
            .height(Length::Fill)
            .width(Length::Fill);
        let row_button = OmButton::new("", ctx.skin)
            .block(true)
            .width(Length::Fill)
            .selected(state.selected)
            .object_name(id.0.clone()) // clone: semantics and the focus model share the row id.
            .accessible_name(label_text)
            .focus(id.clone(), focused) // clone: the row widget owns its focus id.
            .ring_visible(ctx.focus.shows_ring(&id))
            .enabled_action(state.enabled)
            .on_press(Message::TouchStripChosen(choice));
        // The full-width
        // button owns hover/selection behind fixed check and preview columns.
        container(
            stack![row_button, content]
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .height(Length::Fixed(TOUCH_PICKER_ROW_HEIGHT))
        .clip(true)
        .into()
    }

    /// The touch strip picker: ✓ on the page's choice, an 8:1 preview and
    /// the label per row, 320 px wide.
    pub(in crate::screens::control_desk) fn touch_picker_view<'a>(
        &'a self,
        picker: &'a TouchPicker,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let Some(model) = ctx
            .deck
            .shown()
            .and_then(|shown| ctx.deck.model().device(shown))
            .and_then(|device| {
                DeckModel::from_descriptor_id(device.parts().descriptor_id.as_str())
            })
        else {
            return Space::new().into();
        };
        let Some(native_display) = deck_geometry::geometry(model).display else {
            return Space::new().into();
        };
        let device_colors = shown_device_face_colors(ctx.deck, ctx.skin);
        let current = self.touch_value.as_str();
        let mut list = iced::widget::column![];
        for (index, choice) in TOUCH_CHOICES.iter().enumerate() {
            let value = choice.value();
            list = list.push(self.touch_picker_row(
                *choice,
                TouchPickerRowState {
                    checked: value == current,
                    selected: picker.current == index,
                    enabled: true,
                },
                (
                    u32::from(native_display.size.width),
                    u32::from(native_display.size.height),
                ),
                device_colors,
                ctx,
            ));
        }
        // A divider, then Copy to all other pages…, enabled only
        // while the page has a background and the profile another page.
        list = list
            .push(myxstream_widgets::om::menu_divider(ctx.skin))
            .push(self.touch_picker_row(
                TouchChoice::CopyToPages,
                TouchPickerRowState {
                    checked: false,
                    selected: picker.current == TOUCH_CHOICES.len(),
                    enabled: picker.copy_enabled,
                },
                (
                    u32::from(native_display.size.width),
                    u32::from(native_display.size.height),
                ),
                device_colors,
                ctx,
            ));
        #[expect(clippy::cast_precision_loss, reason = "fourteen rows")]
        let height = TOUCH_PICKER_ROW_HEIGHT * TOUCH_ROWS.len() as f32
            + myxstream_widgets::om::menu_divider_extent(ctx.skin)
            + 2.0 * TOUCH_PICKER_ROW_PADDING;
        let mut semantics = Semantics::new("XTouchStripPicker", Role::List);
        semantics.object_name = Some("touchStripPickerList".to_owned());
        semantics.name = Some("Touch strip background".to_owned());
        let list = SemanticWidget::new(semantics, list);
        OmPopupSurface::new(
            list,
            ctx.skin,
            Rectangle::new(Point::ORIGIN, ctx.window_size),
            height,
        )
        .anchor(self.touch_anchor)
        .width(TOUCH_PICKER_WIDTH)
        .object_name("touchStripPicker")
        .on_dismiss(|_| Message::CloseTouchPicker)
        .into()
    }

    /// The colour picker over the page background dialogue.
    pub(in crate::screens::control_desk) fn colour_view<'a>(
        state: &'a ColourPickerState,
        ctx: &ViewCtx<'a>,
    ) -> OverlayContent<'a, Message> {
        let focused = ctx.focus.focused();
        let ring = focused.is_some_and(|id| ctx.focus.shows_ring(id));
        let neutral = shown_palette_choice(ctx.deck) == PaletteChoice::Neutral;
        let palette = if neutral {
            &myxstream_artwork::DeckTheme::neutral_ref().keys
        } else {
            ctx.skin.device_key_palette()
        };
        let frame: Element<'a, ColourEvent> = XColourPicker::new(state, ctx.skin, palette, neutral)
            .focused(focused, ring)
            .into_dialog()
            .into();
        let frame = frame.map(Message::ColourPicker);
        OverlayContent::new(frame, Placement::Centered)
    }
}
