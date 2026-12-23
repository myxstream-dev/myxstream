//! Set-up columns, transitions and landing views.
//! `transitions` holds animated set-up transitions between chooser, facts and workbench.

mod transitions;

use super::{
    CarouselDeck, DeckCarousel, Elide, HeroPreview, MinimumHeightBottom, OmSectionLabel, Padding,
    SetupChooserFrame, SetupStepState, SetupTone, WORKBENCH_MAIN_INSET, Wrap, button_fade,
    mouse_area, row, setup_actions_fit, setup_body, setup_chooser_ripple, setup_entry_focus_anchor,
    setup_error_box, setup_eyebrow, setup_positioned, setup_ready_detail, setup_soft, setup_step,
    setup_veil, stack,
};
use crate::screens::control_desk::setup::STARTER_CHANGED;
use crate::screens::control_desk::*;
use myxstream_ipc::dto::deck::backup::PLUGIN_SETTINGS_RESTORE_WARNING;

impl ControlDesk {
    #[expect(
        clippy::too_many_lines,
        reason = "the workbench composes the adaptive canvas, editor reservation and actions dock"
    )]
    pub(super) fn workbench_body<'a>(
        &'a self,
        carousel: Element<'a, Message>,
        face: Size,
        ctx: &ViewCtx<'a>,
        chrome_ctx: &ViewCtx<'a>,
        held_toolbar: Option<&'a DeckSwitchFront>,
    ) -> Element<'a, Message> {
        let area = Self::workbench_body_rect(ctx.window_size, ctx.layout);
        let block = self.workbench_block(face, ctx);
        let local_block =
            Rectangle::new(Point::new(block.x - area.x, block.y - area.y), block.size());
        let mut block_semantics = Semantics::new("WorkbenchBlock", Role::Group);
        block_semantics.object_name = Some("controlWorkbenchBlock".to_owned());
        let block_probe: Element<'a, Message> = container(SemanticWidget::new(
            block_semantics,
            Space::new()
                .width(Length::Fixed(local_block.width))
                .height(Length::Fixed(local_block.height)),
        ))
        .padding(Padding::default().top(local_block.y).left(local_block.x))
        .width(Length::Fill)
        .height(Length::Fill)
        .into();
        let compact = Self::workbench_compact(ctx.window_size);
        let main_height = (local_block.y + local_block.height).max(area.height);
        let main = stack![block_probe, carousel]
            .width(Length::Fill)
            .height(if compact {
                Length::Fixed(main_height)
            } else {
                Length::Fill
            });
        let main: Element<'a, Message> = mouse_area(main).on_press(Message::PressedMain).into();
        let main: Element<'a, Message> = if compact {
            OmScrollView::new(main, ctx.skin)
                .focus_reveal_id("controlWorkbenchScroll")
                .into()
        } else {
            main
        };
        let panel_width = self.workbench_panel_width_for(ctx.window_size.width);
        let settled_panel_width = self.settled_panel_width_for(ctx.window_size.width);
        let rail_width = Self::actions_rail_width(ctx.window_size.width);
        let (reserved_panel_width, editor_width) = self.workbench_right_insets(ctx.window_size);
        let spacing = ctx.skin.metrics().space(WORKBENCH_MAIN_INSET);
        let drawn_action_tab = self.drawn_action_tab();
        let sidebar_ctx = ViewCtx {
            skin: self.sidebar_skin(chrome_ctx.skin),
            ..*chrome_ctx
        };
        let rail: Element<'a, Message> = self.view_actions(ActionTab::Closed, &sidebar_ctx);
        let rail: Element<'a, Message> = if drawn_action_tab == ActionTab::Closed {
            rail
        } else {
            crate::app::overlay_host::Disabled::new(rail).into()
        };
        let mut dock_semantics = Semantics::new("ControlActionsDock", Role::Group);
        dock_semantics.object_name = Some("controlActionsDock".to_owned());
        dock_semantics.state.opacity = f64::from(sidebar_ctx.skin.paint_opacity());
        dock_semantics.accessible.hidden = drawn_action_tab != ActionTab::Closed;
        let rail = SemanticWidget::new(dock_semantics, rail);
        let rail = container(rail)
            .align_right(Length::Fill)
            .width(Length::Fixed(reserved_panel_width))
            .height(Length::Fill);
        let main = container(main).padding(
            Padding::default()
                .left(ctx.skin.metrics().space(WORKBENCH_MAIN_INSET))
                .right(editor_width),
        );
        let base = row![main, rail].spacing(spacing).height(Length::Fill);
        let area: Element<'a, Message> =
            if drawn_action_tab == ActionTab::Closed && panel_width <= rail_width + f32::EPSILON {
                base.into()
            } else {
                let panel = self.view_actions(drawn_action_tab, &sidebar_ctx);
                // A closing panel is drawing only while it leaves.
                let panel: Element<'a, Message> = if self.action_tab == ActionTab::Closed {
                    crate::app::overlay_host::Disabled::new(panel).into()
                } else {
                    panel
                };
                let mut semantics = Semantics::new("ControlActionsOverlay", Role::Group);
                semantics.object_name = Some("controlActionsOverlay".to_owned());
                let panel_x = (area.width + 2.0 * spacing
                    - self.drawn_panel_inset(ctx.window_size.width))
                .max(0.0);
                stack![
                    base,
                    crate::app::overlay_host::Slide::new(
                        container(SemanticWidget::new(semantics, panel))
                            .width(Length::Fixed(settled_panel_width))
                            .height(Length::Fill),
                        settled_panel_width,
                        panel_x,
                    )
                ]
                .into()
            };
        let area = container(area)
            .padding(Padding::default().bottom(ctx.skin.metrics().space(16.0)))
            .height(Length::Fill);
        let toolbar = container(self.toolbar(chrome_ctx, held_toolbar))
            .padding(
                Padding::default()
                    .top(ctx.skin.metrics().space(8.0))
                    .bottom(ctx.skin.metrics().space(8.0))
                    .left(ctx.skin.metrics().space(16.0))
                    .right(ctx.skin.metrics().space(16.0)),
            )
            .height(Length::Fixed(geometry::WORKBENCH_TOOLBAR_HEIGHT));
        let toolbar: Element<'a, Message> =
            mouse_area(toolbar).on_press(Message::PressedMain).into();
        iced::widget::column![toolbar, area]
            .height(Length::Fill)
            .into()
    }

    pub(super) fn setup_columns<'a>(
        left: Element<'a, Message>,
        right: Element<'a, Message>,
        kind: DeckHeroKind,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let content_width =
            (ctx.window_size.width - SETUP_STAGE_INSET).clamp(SETUP_STAGE_MIN, SETUP_STAGE_MAX);
        let stacked = geometry::stacked(ctx.window_size);
        let gap = ctx.skin.metrics().space(if stacked { 24.0 } else { 48.0 });
        if stacked {
            let stage: Element<'a, Message> = iced::widget::column![left, right]
                .spacing(gap)
                .align_x(iced::Alignment::Center)
                .into();
            OmScrollView::new(
                container(container(stage).width(Length::Fixed(content_width)))
                    .center_x(Length::Fill),
                ctx.skin,
            )
            .focus_reveal_id("controlSetupStageScroll")
            .into()
        } else {
            let layout = geometry::setup_layout(
                ctx.window_size,
                ctx.layout,
                kind,
                Self::setup_configure_height(ctx),
            );
            let hero_top = layout.hero.y - ctx.skin.metrics().space(8.0) - layout.stage.y;
            let column_top = layout.column.y - layout.stage.y;
            let stage = row![
                container(left)
                    .padding(iced::Padding::default().top(hero_top))
                    .width(Length::Fixed(SETUP_HERO_WIDTH))
                    .height(Length::Fixed(layout.stage.height)),
                container(right)
                    .padding(iced::Padding::default().top(column_top))
                    .width(Length::Fill)
                    .max_width(SETUP_COLUMN_MAX)
                    .height(Length::Fixed(layout.stage.height)),
            ]
            .spacing(gap)
            .align_y(iced::Alignment::Start)
            .width(Length::Fill)
            .height(Length::Fixed(layout.stage.height));
            let body_height = geometry::body(ctx.window_size, ctx.layout).height;
            let viewport = iced::widget::center(
                container(stage)
                    .width(Length::Fixed(layout.stage.width))
                    .height(Length::Fixed(layout.stage.height)),
            )
            .width(Length::Fill)
            .height(Length::Fixed(body_height));
            OmScrollView::new(viewport, ctx.skin)
                .focus_reveal_id("controlSetupStageScroll")
                .into()
        }
    }

    pub(super) fn setup_right_column<'a>(
        content: Element<'a, Message>,
        actions: Element<'a, Message>,
        action_height: f32,
        kind: DeckHeroKind,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let column: Element<'a, Message> = if geometry::stacked(ctx.window_size) {
            iced::widget::column![content, actions]
                .spacing(ctx.skin.metrics().space(24.0))
                .width(Length::Fill)
                .max_width(SETUP_COLUMN_MAX)
                .into()
        } else {
            let bounds = geometry::configure_column_rect(
                ctx.window_size,
                ctx.layout,
                kind,
                Self::setup_configure_height(ctx),
            );
            iced::widget::column![
                container(content).height(Length::Fill),
                container(actions).height(Length::Fixed(action_height)),
            ]
            .height(Length::Fixed(bounds.height))
            .width(Length::Fill)
            .max_width(SETUP_COLUMN_MAX)
            .into()
        };
        let mut semantics = Semantics::new("SetupRightColumn", Role::Group);
        semantics.object_name = Some("controlSetupRightColumn".to_owned());
        SemanticWidget::new(semantics, column).into()
    }

    pub(super) fn setup_configure_right_column<'a>(
        header: Element<'a, Message>,
        choices: Element<'a, Message>,
        actions: Element<'a, Message>,
        kind: DeckHeroKind,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let stacked = geometry::stacked(ctx.window_size);
        if stacked {
            let starting = iced::widget::column![
                OmSectionLabel::new("STARTING POINT", ctx.skin)
                    .object_name("controlSetupStartHeading"),
                choices
            ]
            .spacing(ctx.skin.metrics().space(8.0))
            .width(Length::Fill);
            let content = iced::widget::column![header, starting]
                .spacing(ctx.skin.metrics().space(20.0))
                .width(Length::Fill);
            return iced::widget::column![content, actions]
                .spacing(ctx.skin.metrics().space(24.0))
                .width(Length::Fill)
                .max_width(SETUP_COLUMN_MAX)
                .into();
        }
        let natural_height = Self::setup_configure_height(ctx);
        let maximum_height =
            geometry::configure_column_rect(ctx.window_size, ctx.layout, kind, natural_height)
                .height;
        // A body too short for the whole column shortens only the cards'
        // scroll lane, so the header and the action row keep their size.
        let overflow = natural_height - maximum_height;
        // The cards' lane always has the natural height of the tallest
        // starting point (Audio with its list), less any overflow of a short
        // body, and only it scrolls: changing the choice, a late mix list or
        // the Restore card's reason never moves the header or the
        // action row.
        let lane = Length::Fixed((Self::setup_choices_height(ctx) - overflow.max(0.0)).max(0.0));
        let choices: Element<'a, Message> = OmScrollView::new(choices, ctx.skin)
            .focus_reveal_id("controlSetupChoicesScroll")
            .persistent_bars(true)
            .height(lane)
            .into();
        let starting = iced::widget::column![
            OmSectionLabel::new("STARTING POINT", ctx.skin).object_name("controlSetupStartHeading"),
            choices
        ]
        .spacing(ctx.skin.metrics().space(8.0))
        .height(Length::Shrink);
        let content = iced::widget::column![header, starting]
            .spacing(ctx.skin.metrics().space(20.0))
            .height(Length::Shrink);
        let column: Element<'a, Message> = iced::widget::column![
            content,
            container(actions).height(Length::Fixed(CONTROL_HEIGHT))
        ]
        .spacing(ctx.skin.metrics().space(24.0))
        .height(Length::Shrink)
        .width(Length::Fill)
        .into();
        // Audio is the tallest starting-point card. Its details height stays
        // reserved inside the cards-only scroll lane for Blank and Import,
        // keeping the header and action row still without clipping Audio.
        container(Element::new(MinimumHeightBottom {
            content: column,
            minimum: maximum_height,
        }))
        .height(Length::Shrink)
        .max_height(maximum_height)
        .max_width(SETUP_COLUMN_MAX)
        .into()
    }

    pub(in crate::screens::control_desk) fn setup_landing_visibility(&self) -> (bool, f32, f32) {
        match &self.setup_transition {
            Some(SetupTransition {
                route: SetupTransitionRoute::Workbench { glide: true, .. },
                started,
            }) => {
                let elapsed = self.now.saturating_duration_since(*started);
                (
                    elapsed < std::time::Duration::from_millis(440),
                    self.setup_chrome_alpha(),
                    unit_between(elapsed, 440, 600),
                )
            }
            Some(SetupTransition {
                route: SetupTransitionRoute::Chooser { .. },
                started,
            }) => {
                let elapsed = self.now.saturating_duration_since(*started);
                let remaining = 1.0 - unit_between(elapsed, 0, 160);
                (
                    elapsed >= std::time::Duration::from_millis(160)
                        && elapsed < std::time::Duration::from_millis(600),
                    self.setup_chrome_alpha(),
                    remaining * remaining,
                )
            }
            _ => (false, 1.0, 1.0),
        }
    }

    /// Chooses the one surface which owns the settled current front. A
    /// screensaver or brand table cannot supply the live child, but an
    /// authoring or held raster still takes precedence over the fallback.
    pub(in crate::screens::control_desk) fn selected_front<'a>(
        &'a self,
        deck: &DeckLinkState,
    ) -> WorkbenchFront<'a> {
        let Some(device) = deck.shown() else {
            return WorkbenchFront::Chassis;
        };
        self.selected_front_for(deck, device)
    }

    /// Applies the settled workbench rule to an explicit device. Ready can
    /// target a newly prepared deck before the link selects it.
    pub(in crate::screens::control_desk) fn selected_front_for<'a>(
        &'a self,
        deck: &DeckLinkState,
        device: &DeviceId,
    ) -> WorkbenchFront<'a> {
        self.selected_front_for_carousel_page(deck, device, self.settled_page())
    }

    pub(in crate::screens::control_desk) fn selected_front_for_carousel_page<'a>(
        &'a self,
        deck: &DeckLinkState,
        device: &DeviceId,
        carousel_page: &str,
    ) -> WorkbenchFront<'a> {
        let projection = self.current_projection_for_device(deck, device);
        let page = projection
            .as_ref()
            .map_or_else(|| carousel_page, |projection| projection.page.id.as_str());
        let current_raster = self.carousel_rasters.get(page);
        if self.theme_frame_hold.as_ref().is_some_and(|hold| {
            hold.device == *device && (hold.skin_ready || hold.table_waiting) && hold.page == page
        }) {
            // The frame table and status digest can arrive in either order.
            // Until both agree, the old composed raster owns the faces as
            // well as the old plate palette.
            let raster = self
                .theme_frame_hold
                .as_ref()
                .and_then(|hold| hold.previous_raster.as_deref())
                .or_else(|| current_raster.map(Arc::as_ref));
            return raster.map_or(WorkbenchFront::Chassis, |raster| {
                WorkbenchFront::Raster(raster)
            });
        }
        let held_page = self.faces.held(page);
        let frame_source = deck.model().faces.get(device).map(|faces| faces.source);
        let source_is_page = frame_source == Some(FrameSource::Page);
        let cold_presentation = matches!(
            frame_source,
            Some(FrameSource::Screensaver | FrameSource::Brand | FrameSource::SetupPreview)
        );
        if !held_page && cold_presentation {
            return current_raster.map_or(WorkbenchFront::Chassis, |raster| {
                WorkbenchFront::Raster(raster)
            });
        }
        let ready_target = matches!(
            &self.setup,
            SetupFlow::Ready { device: ready, .. } if ready == device
        );
        let painted_live = projection.is_some_and(|projection| {
            (page == carousel_page || ready_target)
                && (self.face_ready_on(page, &projection)
                    || (ready_target
                        && page != carousel_page
                        && self.faces.status(page, projection.drawn).complete))
        });
        if painted_live {
            return WorkbenchFront::Live;
        }
        if !source_is_page {
            return current_raster.map_or(WorkbenchFront::Chassis, |raster| {
                WorkbenchFront::Raster(raster)
            });
        }
        if let Some(raster) = current_raster {
            WorkbenchFront::Raster(raster)
        } else {
            WorkbenchFront::Chassis
        }
    }

    pub(super) fn page_affordances_alpha(&self) -> f32 {
        self.page_affordances_started.map_or(1.0, |started| {
            unit_between(self.now.saturating_duration_since(started), 440, 600)
        })
    }

    /// The setup landing owns the plate/canvas alpha; the delayed page fade
    /// belongs only to the move/delete controls.
    pub(in crate::screens::control_desk) fn workbench_affordance_alphas(&self) -> (f32, f32) {
        let (_, _, setup) = self.setup_landing_visibility();
        (setup, setup * self.page_affordances_alpha())
    }

    pub(in crate::screens::control_desk) fn workbench_landing_state<'a>(
        &'a self,
        deck: &DeckLinkState,
    ) -> WorkbenchLandingState<'a> {
        let front = self.selected_front(deck);
        let (front_hidden, chrome_alpha, _) = self.setup_landing_visibility();
        let (affordances_alpha, page_controls_alpha) = self.workbench_affordance_alphas();
        WorkbenchLandingState {
            front,
            front_hidden,
            chrome_alpha,
            affordances_alpha,
            page_controls_alpha,
        }
    }

    pub(super) fn setup_chooser_view<'a>(
        &'a self,
        chooser: &'a SetupChooser,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let chooser = self.setup_chooser_view_frame(chooser, ctx, SetupChooserFrame::SETTLED);
        if self.setup_entry_focus_pending {
            stack![chooser, setup_entry_focus_anchor(ctx)].into()
        } else {
            chooser
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the settled and moving chooser share one geometry-preserving widget tree"
    )]
    pub(super) fn setup_chooser_view_frame<'a>(
        &'a self,
        chooser: &'a SetupChooser,
        ctx: &ViewCtx<'a>,
        frame: SetupChooserFrame,
    ) -> Element<'a, Message> {
        let waiting = chooser
            .order
            .iter()
            .filter_map(|id| Self::setup_device(ctx, id))
            .filter_map(|device| Some((device, Self::setup_kind(device)?)))
            .collect::<Vec<_>>();
        let Some((device, kind)) = waiting.get(chooser.index).copied() else {
            return Space::new().into();
        };
        let ripple = setup_chooser_ripple(chooser, self.now);
        let kinds = waiting.iter().map(|(_, kind)| *kind).collect::<Vec<_>>();
        let (stage, _, _) = Self::setup_stage_rects(ctx, kind);
        let decks = waiting
            .iter()
            .map(|(device, kind)| CarouselDeck {
                kind: *kind,
                wash: self.setup_wash(device, ctx),
                wash_strength: self.setup_wash_strength(&device.parts().device_id),
            })
            .collect();
        let mut carousel = DeckCarousel::new(decks, ctx.skin)
            .position(Self::setup_carousel_position(chooser, self.now))
            .front_index(chooser.index)
            .reduced_motion(self.setup_reduced)
            .front_width(geometry::ring_slot_width(ctx.window_size, ctx.layout))
            .width(Length::Fixed(stage.width))
            .height(Length::Fixed(stage.height));
        #[cfg(test)]
        let review_hide_front = self.setup_review_hide_front;
        #[cfg(not(test))]
        let review_hide_front = false;
        if review_hide_front {
            carousel = carousel.hidden(chooser.index);
        }
        if let Some((deck, key, fraction)) = ripple {
            carousel = carousel.focused(deck, key, fraction);
        }
        carousel = carousel.fade(frame.ring_opacity);
        if let Some(index) = frame.hidden {
            carousel = carousel.hidden(index);
        }
        let hero = carousel.into_element();
        let arrow_gap = ctx.skin.metrics().space(8.0);
        let mut previous_next = row![].spacing(arrow_gap).align_y(iced::Alignment::Center);
        if waiting.len() > 1 {
            previous_next = previous_next
                .push(button_fade(
                    desk_button("←", SETUP_PREVIOUS, Message::SetupPrevious, ctx).app(true),
                    frame.controls_opacity,
                ))
                .push(button_fade(
                    desk_button("→", SETUP_NEXT, Message::SetupNext, ctx).app(true),
                    frame.controls_opacity,
                ));
        }
        let not_now_available = Self::setup_not_now_available(&ctx.deck.model().devices);
        let not_now_visibility = self.setup_not_now_visibility();
        let not_now: Element<'a, Message> = if not_now_visibility > 0.0 {
            button_fade(
                desk_button("Not now", SETUP_NOT_NOW, Message::SetupNotNow, ctx)
                    .variant(ButtonVariant::Outline)
                    .app(true)
                    .enabled_action(not_now_available),
                not_now_visibility * frame.controls_opacity,
            )
        } else {
            Space::new().into()
        };
        // Equal flexible side lanes pin the primary action to the stage axis.
        // Their contents face inwards, so the arrow pair and quiet action keep
        // the normal gap while an absent quiet action contributes no paint or
        // semantic focus target.
        let controls = row![
            container(previous_next)
                .padding(Padding::default().right(ctx.skin.metrics().space(16.0)),)
                .width(Length::FillPortion(1))
                .align_right(Length::Fill),
            button_fade(
                desk_button("Set up this deck", SETUP_FOCUS, Message::SetUp, ctx)
                    .variant(ButtonVariant::Primary)
                    .app(true),
                frame.controls_opacity,
            ),
            container(not_now)
                .padding(Padding::default().left(ctx.skin.metrics().space(8.0)))
                .width(Length::FillPortion(1))
                .align_left(Length::Fill),
        ]
        .spacing(ctx.skin.metrics().space(0.0))
        .align_y(iced::Alignment::Center)
        .width(Length::Fill);
        let controls: Element<'a, Message> = mouse_area(controls)
            .on_enter(Message::SetupHover(true))
            .on_exit(Message::SetupHover(false))
            .into();
        let mut dots = row![].spacing(ctx.skin.metrics().space(1.0));
        for (index, (candidate, _)) in waiting.iter().enumerate() {
            let object = format!("{SETUP_DECK_PREFIX}{index}");
            // clone: the button and focus model both own the generated identifier.
            let id = FocusId(object.clone());
            let accessible = format!(
                "{}, serial {}, waiting for set-up",
                deck_display_name(candidate),
                Self::setup_serial(candidate)
            );
            dots = dots.push(button_fade(
                OmButton::new(if index == chooser.index { "●" } else { "○" }, ctx.skin)
                    .ink(self.setup_wash(candidate, ctx))
                    .object_name(object)
                    .accessible_name(accessible)
                    .focus(id.clone(), ctx.focus.is_focused(&id)) // clone: the button owns its focus identifier.
                    .ring_visible(ctx.focus.shows_ring(&id))
                    .on_press(Message::SetupDeck(index)),
                frame.caption_opacity,
            ));
        }
        let display_name = deck_display_name(device);
        // The column lays out exactly the rows the
        // stage geometry reserves, so the centred column and the absolutely
        // placed ring stage agree at every size.
        let row = |content: Element<'a, Message>, height: f32| -> Element<'a, Message> {
            container(content)
                .height(Length::Fixed(height))
                .align_y(iced::alignment::Vertical::Center)
                .into()
        };
        let gap = |height: f32| Space::new().height(Length::Fixed(height));
        let content = iced::widget::column![
            Space::new()
                .width(Length::Fixed(stage.width))
                .height(Length::Fixed(stage.height)),
            gap(geometry::CHOOSER_STAGE_TO_NAME),
            row(
                OmText::new(display_name, ctx.skin)
                    .role(TextRole::Title)
                    .bold()
                    .transition_opacity(frame.caption_opacity)
                    .object_name("controlSetupDeckName")
                    .into(),
                geometry::CHOOSER_NAME_HEIGHT,
            ),
            gap(geometry::CHOOSER_NAME_TO_INSTRUCTION),
            row(
                setup_soft(Self::setup_instruction(kind), ctx.skin)
                    .transition_opacity(frame.caption_opacity)
                    .object_name("controlSetupInstruction")
                    .into(),
                geometry::CHOOSER_INSTRUCTION_HEIGHT,
            ),
            gap(geometry::CHOOSER_INSTRUCTION_TO_DOTS),
            row(dots.into(), geometry::CHOOSER_DOTS_HEIGHT),
            gap(geometry::CHOOSER_DOTS_TO_CONTROLS),
            row(controls, geometry::CHOOSER_CONTROLS_HEIGHT),
        ]
        .align_x(iced::Alignment::Center);
        let mut layers: Vec<Element<'a, Message>> = vec![
            iced::widget::center(content)
                .width(Length::Fill)
                .height(Length::Fill)
                .into(),
            setup_positioned(hero, stage),
        ];
        let body = geometry::body(ctx.window_size, ctx.layout);
        for mut bounds in geometry::ring_slot_rects(
            ctx.window_size,
            ctx.layout,
            &kinds,
            Self::setup_carousel_position(chooser, self.now),
        )
        .into_iter()
        .filter(|bounds| bounds.width > 0.0 && bounds.height > 0.0)
        {
            bounds.x -= body.x;
            bounds.y -= body.y;
            let hit = mouse_area(Space::new().width(Length::Fill).height(Length::Fill))
                .on_enter(Message::SetupHover(true))
                .on_exit(Message::SetupHover(false));
            layers.push(setup_positioned(hit.into(), bounds));
        }
        let content: Element<'a, Message> = stack(layers)
            .width(Length::Fill)
            .height(Length::Fill)
            .into();
        mouse_area(content)
            .on_move(|_| Message::SetupPointerMoved)
            .into()
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the five first-run states stay together as one exhaustive visual state projection"
    )]
    pub(super) fn view_setup<'a>(&'a self, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
        match &self.setup {
            SetupFlow::Inactive => Space::new().into(),
            SetupFlow::Choose(chooser) => {
                if let Some(SetupTransition {
                    route: SetupTransitionRoute::Chooser { workbench_kind },
                    started,
                }) = &self.setup_transition
                {
                    let Some(device) = chooser
                        .order
                        .get(chooser.index)
                        .and_then(|id| Self::setup_device(ctx, id))
                    else {
                        return Space::new().into();
                    };
                    return self.setup_return_transition(
                        device,
                        chooser,
                        *workbench_kind,
                        *started,
                        ctx,
                    );
                }
                self.setup_chooser_view(chooser, ctx)
            }
            SetupFlow::Configure(configure) => {
                let Some(device) = Self::setup_device(ctx, &configure.device) else {
                    return Space::new().into();
                };
                let Some(kind) = Self::setup_kind(device) else {
                    return Space::new().into();
                };
                let audio_plan = AuthoringGeometry {
                    keys: usize::try_from(device.parts().capabilities.key_count.get()).unwrap_or(0),
                    dials: usize::try_from(device.parts().capabilities.dial_count.get())
                        .unwrap_or(0),
                }
                .audio_starter_plan(configure.preview_target_count);
                let preview = match configure.choice {
                    SetupChoice::Audio => {
                        audio_plan.map_or(HeroPreview::None, |plan| HeroPreview::Audio {
                            keys: plan.keys,
                            dials: plan.dials,
                        })
                    }
                    SetupChoice::Blank => HeroPreview::Blank,
                    SetupChoice::Import | SetupChoice::Restore => HeroPreview::Import,
                };
                let can_continue = configure.choice != SetupChoice::Audio
                    || (!configure.loading_targets && !configure.targets.is_empty());
                let (_, hero_size, _) = Self::setup_dimensions(ctx, kind);
                let left = self.setup_hero(
                    device, kind, 1.0, preview, 1.0, 1.0, None, 1.0, 0.0, None, hero_size, ctx,
                );
                let tight = ctx.skin.metrics().space(4.0);
                let small = ctx.skin.metrics().space(8.0);
                let title = row![
                    OmText::new(deck_display_name(device), ctx.skin)
                        .role(TextRole::Heading)
                        .bold()
                        .wrap(Wrap::None)
                        .elide(Elide::Right)
                        .width(Length::Fill)
                        .object_name("controlSetupTitle"),
                ]
                .spacing(small)
                .align_y(iced::Alignment::Center);
                let header = iced::widget::column![
                    setup_eyebrow("SET UP", SetupTone::Neutral, ctx.skin)
                        .object_name("controlSetupEyebrow"),
                    title,
                    Self::setup_facts(device, ctx),
                ]
                .spacing(tight);
                let right = if let Some(confirmation) = &configure.restore_confirmation {
                    let labels = OmText::new(confirmation.plugins.as_str(), ctx.skin)
                        .wrap(Wrap::WordOrGlyph);
                    let list = OmScrollView::new(labels, ctx.skin).height(Length::Shrink);
                    let content = iced::widget::column![
                        header,
                        OmText::new(PLUGIN_SETTINGS_RESTORE_WARNING, ctx.skin).wrap(Wrap::Word),
                        container(list).max_height(ctx.skin.metrics().space(120.0)),
                    ]
                    .spacing(small);
                    let actions = row![
                        desk_button(
                            "Cancel",
                            "controlSetupRestoreCancel",
                            Message::SetupCancelRestore,
                            ctx,
                        )
                        .variant(ButtonVariant::Outline),
                        desk_button(
                            "Restore",
                            "controlSetupRestoreConfirm",
                            Message::SetupConfirmRestore,
                            ctx,
                        )
                        .variant(ButtonVariant::Primary)
                        .width(SETUP_PRIMARY_WIDTH),
                    ]
                    .spacing(small);
                    Self::setup_right_column(
                        content.into(),
                        actions.into(),
                        CONTROL_HEIGHT,
                        kind,
                        ctx,
                    )
                } else {
                    let choices = self.setup_choices(configure, ctx);
                    let actions = row![
                        desk_button("Back", SETUP_BACK, Message::SetupBack, ctx)
                            .variant(ButtonVariant::Outline),
                        desk_button(
                            match configure.choice {
                                SetupChoice::Audio => "Set up with audio controls",
                                SetupChoice::Blank => "Set up with a blank profile",
                                SetupChoice::Import => "Choose an archive…",
                                SetupChoice::Restore => "Restore from backup…",
                            },
                            SETUP_PRIMARY,
                            Message::SetupContinue,
                            ctx,
                        )
                        .variant(ButtonVariant::Primary)
                        .width(SETUP_PRIMARY_WIDTH)
                        .enabled_action(can_continue)
                    ]
                    .spacing(small);
                    Self::setup_configure_right_column(
                        header.into(),
                        choices.into(),
                        actions.into(),
                        kind,
                        ctx,
                    )
                };
                if let Some(SetupTransition {
                    route: SetupTransitionRoute::Enter { chooser },
                    started,
                }) = &self.setup_transition
                {
                    return self.setup_transition_stage(
                        device, preview, right, chooser, *started, false, ctx,
                    );
                }
                if let Some(SetupTransition {
                    route: SetupTransitionRoute::Back { chooser },
                    started,
                }) = &self.setup_transition
                {
                    return self.setup_transition_stage(
                        device, preview, right, chooser, *started, true, ctx,
                    );
                }
                let stage = Self::setup_columns(left, right, kind, ctx);
                self.setup_next_transition(stage, true, ctx)
            }
            SetupFlow::Progress(progress) | SetupFlow::Error(progress) => {
                let Some(device) = Self::setup_device(ctx, &progress.device) else {
                    return Space::new().into();
                };
                let Some(kind) = Self::setup_kind(device) else {
                    return Space::new().into();
                };
                // A restore has the rows Inspect and Restore.
                let labels: &[&str] = match progress.choice {
                    SetupChoice::Restore => &["Inspect the backup", "Restore the deck"],
                    SetupChoice::Audio => &[
                        "Read the deck",
                        "Prepare the Control Desk",
                        "Create the audio controls",
                        "Publish page 1 to the keys",
                    ],
                    SetupChoice::Blank => &[
                        "Read the deck",
                        "Prepare the Control Desk",
                        "Create the Default profile",
                        "Publish page 1 to the keys",
                    ],
                    SetupChoice::Import => &[
                        "Read the deck",
                        "Prepare the Control Desk",
                        "Import the profile",
                        "Activate the profile",
                    ],
                };
                let failed = matches!(self.setup, SetupFlow::Error(_));
                let prepared = device.parts().prepared || progress.completed >= 2;
                let small = ctx.skin.metrics().space(8.0);
                let large = ctx.skin.metrics().space(24.0);
                let mut steps = iced::widget::column![].spacing(ctx.skin.metrics().space(4.0));
                for (index, label) in labels.iter().copied().enumerate() {
                    let state = if failed && index == progress.completed {
                        SetupStepState::Error
                    } else if index < progress.completed {
                        SetupStepState::Done
                    } else if index == progress.completed {
                        SetupStepState::Current
                    } else {
                        SetupStepState::Pending
                    };
                    steps = steps.push(setup_step(label, state, ctx.skin));
                }
                let (_, hero_size, _) = Self::setup_dimensions(ctx, kind);
                let rows = labels.len();
                let completed = u8::try_from(progress.completed.min(rows)).unwrap_or(u8::MAX);
                let progress_fraction =
                    f32::from(completed) / f32::from(u8::try_from(rows).unwrap_or(u8::MAX));
                let live_started = progress.completed >= SETUP_LIVE_STEP.min(rows);
                let left = self.setup_hero(
                    device,
                    kind,
                    1.0,
                    if live_started {
                        HeroPreview::Progress
                    } else {
                        HeroPreview::Blank
                    },
                    1.0,
                    1.0,
                    None,
                    1.0,
                    progress_fraction,
                    None,
                    hero_size,
                    ctx,
                );
                let (content, actions): (Element<'a, Message>, Element<'a, Message>) = if failed {
                    let starter_changed =
                        progress.starter_changed(ctx.deck.model().head(&progress.device));
                    let error_text = if starter_changed {
                        STARTER_CHANGED
                    } else {
                        progress.error.as_str()
                    };
                    let failed_step = match progress.failed {
                        Some(SetupOperation::Inspect) => "Could not read the deck.",
                        Some(SetupOperation::Initialize) => "Could not prepare the Control Desk.",
                        Some(SetupOperation::Create) => "Could not create the profile.",
                        Some(SetupOperation::Import) => "Could not import the profile.",
                        Some(SetupOperation::Publish | SetupOperation::RestoreStarter) => {
                            "Could not publish to the deck."
                        }
                        Some(SetupOperation::Activate) => "Could not activate the profile.",
                        Some(SetupOperation::Restore) => "Could not restore the backup.",
                        None => "Set-up could not finish.",
                    };
                    let header = iced::widget::column![
                        setup_eyebrow("SET-UP FAILED", SetupTone::Error, ctx.skin),
                        OmText::new(deck_display_name(device), ctx.skin)
                            .role(TextRole::Heading)
                            .bold()
                            .object_name("controlSetupProgressTitle"),
                    ]
                    .spacing(ctx.skin.metrics().space(4.0));
                    let error = setup_error_box(
                        iced::widget::column![
                            OmText::new(failed_step, ctx.skin).bold(),
                            setup_soft(error_text, ctx.skin)
                                .wrap(Wrap::Word)
                                .width(Length::Fill)
                                .object_name("controlSetupError"),
                        ]
                        .spacing(ctx.skin.metrics().space(2.0)),
                        ctx.skin,
                    );
                    let failure =
                        iced::widget::column![steps, error].spacing(ctx.skin.metrics().space(16.0));
                    let open_workbench = desk_button(
                        "Open workbench",
                        SETUP_OPEN,
                        Message::SetupOpenWorkbench,
                        ctx,
                    );
                    (
                        iced::widget::column![header, failure]
                            .spacing(large)
                            .width(Length::Fill)
                            .max_width(SETUP_COLUMN_MAX)
                            .into(),
                        if starter_changed {
                            open_workbench.variant(ButtonVariant::Primary).into()
                        } else if prepared {
                            row![
                                desk_button("Try again", SETUP_RETRY, Message::SetupRetry, ctx)
                                    .variant(ButtonVariant::Primary)
                                    .width(SETUP_PRIMARY_WIDTH),
                                open_workbench,
                            ]
                            .spacing(small)
                            .into()
                        } else {
                            row![
                                desk_button("Back", SETUP_BACK, Message::SetupBack, ctx),
                                desk_button("Try again", SETUP_RETRY, Message::SetupRetry, ctx)
                                    .variant(ButtonVariant::Primary)
                                    .width(SETUP_PRIMARY_WIDTH)
                            ]
                            .spacing(small)
                            .into()
                        },
                    )
                } else {
                    let header = iced::widget::column![
                        setup_eyebrow("SETTING UP", SetupTone::Neutral, ctx.skin),
                        OmText::new(deck_display_name(device), ctx.skin)
                            .role(TextRole::Heading)
                            .bold()
                            .object_name("controlSetupProgressTitle"),
                    ]
                    .spacing(small);
                    (
                        iced::widget::column![header, steps,]
                            .spacing(large)
                            .width(Length::Fill)
                            .max_width(SETUP_COLUMN_MAX)
                            .into(),
                        row![
                            OmButton::new("Setting up…", ctx.skin)
                                .variant(ButtonVariant::Primary)
                                .width(SETUP_PRIMARY_WIDTH)
                                .enabled_action(false)
                                .object_name("controlSetupProgressAction")
                        ]
                        .into(),
                    )
                };
                let right = Self::setup_right_column(content, actions, CONTROL_HEIGHT, kind, ctx);
                let stage = Self::setup_columns(left, right, kind, ctx);
                self.setup_column_transition(stage, kind, ctx)
            }
            SetupFlow::Ready {
                device,
                profile_name,
                restore_status,
                ..
            } => {
                let Some(device_state) = Self::setup_device(ctx, device) else {
                    return Space::new().into();
                };
                let Some(kind) = Self::setup_kind(device_state) else {
                    return Space::new().into();
                };
                let small = ctx.skin.metrics().space(8.0);
                let waiting_count = ctx
                    .deck
                    .model()
                    .devices
                    .iter()
                    .filter(|candidate| {
                        let parts = candidate.parts();
                        &parts.device_id != device
                            && parts.connected
                            && parts.supported
                            && !parts.prepared
                    })
                    .count();
                let another = waiting_count > 0;
                let (_, hero_size, stacked) = Self::setup_dimensions(ctx, kind);
                let primary = desk_button(
                    "Open workbench",
                    SETUP_OPEN,
                    Message::SetupOpenWorkbench,
                    ctx,
                )
                .variant(ButtonVariant::Primary)
                .width(SETUP_PRIMARY_WIDTH);
                let mut action_row = row![primary].spacing(small);
                let mut action_column = iced::widget::column![
                    desk_button(
                        "Open workbench",
                        SETUP_OPEN,
                        Message::SetupOpenWorkbench,
                        ctx
                    )
                    .variant(ButtonVariant::Primary)
                    .width(SETUP_PRIMARY_WIDTH)
                ]
                .spacing(small);
                if another {
                    let link = desk_button(
                        "Set up the next deck",
                        SETUP_ANOTHER,
                        Message::SetupNextDeck,
                        ctx,
                    )
                    .variant(ButtonVariant::Outline);
                    action_row = action_row.push(link);
                    action_column = action_column.push(
                        desk_button(
                            "Set up the next deck",
                            SETUP_ANOTHER,
                            Message::SetupNextDeck,
                            ctx,
                        )
                        .variant(ButtonVariant::Outline),
                    );
                }
                // A column too narrow for both
                // actions puts the outline action on its own row below.
                let column_width = geometry::configure_column_rect(
                    ctx.window_size,
                    ctx.layout,
                    kind,
                    Self::setup_configure_height(ctx),
                )
                .width;
                let wrapped = another
                    && !setup_actions_fit(
                        SETUP_PRIMARY_WIDTH,
                        "Set up the next deck",
                        column_width,
                        ctx.skin,
                    );
                let actions: Element<'a, Message> = if stacked || wrapped {
                    action_column.into()
                } else {
                    action_row.into()
                };
                let left = self.setup_hero(
                    device_state,
                    kind,
                    1.0,
                    HeroPreview::Ready,
                    1.0,
                    1.0,
                    None,
                    1.0,
                    1.0,
                    None,
                    hero_size,
                    ctx,
                );
                let waiting = setup_ready_detail(waiting_count, profile_name);
                let title = iced::widget::column![
                    setup_eyebrow("READY", SetupTone::Success, ctx.skin),
                    OmText::new(
                        format!("{} is set up", deck_display_name(device_state)),
                        ctx.skin
                    )
                    .role(TextRole::Heading)
                    .bold()
                    .object_name("controlSetupReadyTitle"),
                ]
                .spacing(ctx.skin.metrics().space(4.0));
                let mut header = iced::widget::column![
                    title,
                    setup_body(waiting, ctx.skin)
                        .leading(1.5)
                        .wrap(Wrap::Word)
                        .width(Length::Fill),
                ]
                .spacing(small);
                if let Some(status) = restore_status {
                    header = header.push(
                        setup_body(status.as_str(), ctx.skin)
                            .wrap(Wrap::Word)
                            .width(Length::Fill),
                    );
                }
                let action_height = if another && (stacked || wrapped) {
                    CONTROL_HEIGHT * 2.0 + small
                } else {
                    CONTROL_HEIGHT
                };
                let right =
                    Self::setup_right_column(header.into(), actions, action_height, kind, ctx);
                if let Some(SetupTransition {
                    route: SetupTransitionRoute::Workbench { device, glide, .. },
                    started,
                }) = &self.setup_transition
                    && device
                        .as_ref()
                        .is_none_or(|selected| selected == &device_state.parts().device_id)
                {
                    return self.setup_workbench_transition(
                        device_state,
                        right,
                        *started,
                        *glide,
                        ctx,
                    );
                }
                let stage = Self::setup_columns(left, right, kind, ctx);
                let stage = self.setup_column_transition(stage, kind, ctx);
                self.setup_next_transition(stage, false, ctx)
            }
        }
    }
}
