//! Animated set-up transitions between chooser, facts and workbench.

use super::{
    CarouselDeck, ControlDesk, DeckCarousel, DeckHeroKind, Element, Elide, HeroPreview, Length,
    Message, OmText, Point, Rectangle, Role, SETUP_CAPTION_HEIGHT, SETUP_COLUMN_MAX,
    SemanticWidget, Semantics, SetupChooser, SetupChooserFrame, SetupTransition,
    SetupTransitionRoute, Size, Space, TextRole, ViewCtx, WorkbenchFront, Wrap, container,
    deck_display_name, ease_out_cubic, geometry, setup_back_frame, setup_enter_frame,
    setup_entry_focus_anchor, setup_exit_frame, setup_positioned, setup_return_face_opacities,
    setup_return_frame, setup_soft, setup_veil, stack, unit_between,
};

impl ControlDesk {
    pub(in super::super) fn setup_stage_rects(
        ctx: &ViewCtx<'_>,
        kind: DeckHeroKind,
    ) -> (Rectangle, Rectangle, Rectangle) {
        let body = geometry::body(ctx.window_size, ctx.layout);
        let local = |rect: Rectangle| {
            Rectangle::new(Point::new(rect.x - body.x, rect.y - body.y), rect.size())
        };
        (
            local(geometry::ring_stage_rect(ctx.window_size, ctx.layout)),
            local(geometry::ring_front_rect(ctx.window_size, ctx.layout, kind)),
            local(geometry::hero_rect(
                ctx.window_size,
                ctx.layout,
                kind,
                Self::setup_configure_height(ctx),
            )),
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the shared forward/reverse stage receives its screen-owned render model explicitly"
    )]
    #[expect(
        clippy::too_many_lines,
        reason = "one layered choose-to-configure stage keeps shared geometry and paint order together"
    )]
    pub(in super::super) fn setup_transition_stage<'a>(
        &'a self,
        device: &'a myxstream_ipc::dto::deck::device::DeviceState,
        preview: HeroPreview,
        right: Element<'a, Message>,
        chooser: &'a SetupChooser,
        started: std::time::Instant,
        backwards: bool,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let Some(kind) = Self::setup_kind(device) else {
            return self.setup_chooser_view(chooser, ctx);
        };
        let (_, chooser_rect, configured) = Self::setup_stage_rects(ctx, kind);
        let elapsed = self.now.saturating_duration_since(started);
        let duration = if self.setup_reduced {
            std::time::Duration::from_millis(150)
        } else {
            std::time::Duration::from_millis(700)
        };
        if !self.setup_reduced
            && ((!backwards && elapsed.is_zero()) || (backwards && elapsed >= duration))
        {
            return self.setup_chooser_view(chooser, ctx);
        }
        if !self.setup_reduced
            && ((backwards && elapsed.is_zero()) || (!backwards && elapsed >= duration))
        {
            let (_, hero_size, _) = Self::setup_dimensions(ctx, kind);
            let left = self.setup_hero(
                device, kind, 1.0, preview, 1.0, 1.0, None, 1.0, 0.0, None, hero_size, ctx,
            );
            return Self::setup_columns(left, right, kind, ctx);
        }
        let frame = if backwards {
            setup_back_frame(elapsed, configured, chooser_rect, self.setup_reduced)
        } else {
            setup_enter_frame(elapsed, chooser_rect, configured, self.setup_reduced)
        };
        let ripple = chooser.focus.as_ref().map(|(_, at, key)| {
            let fraction = self.now.saturating_duration_since(*at).as_secs_f32() / 0.5;
            (*key, fraction)
        });
        let hero = self.setup_hero(
            device,
            kind,
            1.0,
            preview,
            frame.flatten,
            1.0,
            None,
            1.0,
            0.0,
            ripple,
            Size::new(frame.hero.width + 16.0, frame.hero.height + 16.0),
            ctx,
        );
        let mut column_rect = geometry::configure_column_rect(
            ctx.window_size,
            ctx.layout,
            kind,
            Self::setup_configure_height(ctx),
        );
        let body = geometry::body(ctx.window_size, ctx.layout);
        column_rect.x -= body.x;
        column_rect.y -= body.y;
        let column: Element<'a, Message> =
            if frame.column_opacity <= f32::EPSILON && !self.setup_reduced {
                Space::new().into()
            } else {
                let veil = setup_veil(
                    frame.column_opacity,
                    Length::Fixed(column_rect.width),
                    Length::Fixed(column_rect.height),
                    ctx.skin,
                    Message::SetupTransitionBlocked,
                );
                stack![
                    setup_positioned(
                        container(right)
                            .width(Length::Fixed(column_rect.width))
                            .into(),
                        column_rect,
                    ),
                    setup_positioned(veil, column_rect),
                ]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
            };
        stack![
            self.setup_chooser_view_frame(
                chooser,
                ctx,
                SetupChooserFrame {
                    hidden: Some(chooser.index),
                    ring_opacity: frame.other_decks_opacity,
                    caption_opacity: frame.caption_opacity,
                    controls_opacity: frame.caption_opacity,
                },
            ),
            column,
            setup_positioned(
                hero,
                Rectangle::new(
                    Point::new(frame.hero.x - 8.0, frame.hero.y - 8.0),
                    Size::new(frame.hero.width + 16.0, frame.hero.height + 16.0),
                ),
            ),
            setup_veil(
                1.0,
                Length::Fill,
                Length::Fill,
                ctx.skin,
                Message::SetupTransitionBlocked,
            ),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    pub(in super::super) fn setup_column_transition<'a>(
        &'a self,
        stage: Element<'a, Message>,
        kind: DeckHeroKind,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let Some(SetupTransition {
            route: SetupTransitionRoute::Column,
            started,
        }) = &self.setup_transition
        else {
            return stage;
        };
        let opacity = ease_out_cubic(unit_between(
            self.now.saturating_duration_since(*started),
            0,
            250,
        ));
        let body = geometry::body(ctx.window_size, ctx.layout);
        let mut rect = geometry::configure_column_rect(
            ctx.window_size,
            ctx.layout,
            kind,
            Self::setup_configure_height(ctx),
        );
        rect.x -= body.x;
        rect.y -= body.y;
        let veil = setup_veil(
            opacity,
            Length::Fixed(rect.width),
            Length::Fixed(rect.height),
            ctx.skin,
            Message::SetupTransitionBlocked,
        );
        stack![stage, setup_positioned(veil, rect)]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    pub(in super::super) fn setup_facts<'a>(
        device: &'a myxstream_ipc::dto::deck::device::DeviceState,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let firmware = device
            .parts()
            .firmware
            .as_ref()
            .map_or("unavailable", |firmware| firmware.as_str());
        let capabilities = device.parts().capabilities;
        let dials = if capabilities.dial_count.get() > 0 {
            format!(" · {} dials", capabilities.dial_count.get())
        } else {
            String::new()
        };
        let strip = if capabilities.touch_strip {
            " · touch strip"
        } else {
            ""
        };
        // Identity and capabilities on two fixed
        // lines; a virtual deck shows its short id alone, never "Firmware
        // unavailable". Each line elides only beyond the column's width.
        let serial = device.parts().serial.as_str();
        let identity = if device.parts().is_virtual {
            crate::models::deck_display_name::short_virtual_id(serial)
        } else {
            format!("{serial} · Firmware {firmware}")
        };
        let controls = format!("{} keys{dials}{strip}", capabilities.key_count.get());
        let line = |text: String, name: &'static str| -> Element<'a, Message> {
            setup_soft(text, ctx.skin)
                .wrap(Wrap::None)
                .elide(Elide::Right)
                .width(Length::Fill)
                .object_name(name)
                .into()
        };
        let mut semantics = Semantics::new("Column", Role::Group);
        semantics.object_name = Some("controlSetupFacts".to_owned());
        SemanticWidget::new(
            semantics,
            iced::widget::column![
                line(identity, "controlSetupFacts1"),
                line(controls, "controlSetupFacts2"),
            ]
            .width(Length::Fill),
        )
        .into()
    }

    pub(in super::super) fn setup_next_transition<'a>(
        &'a self,
        stage: Element<'a, Message>,
        incoming: bool,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let Some(SetupTransition {
            route: SetupTransitionRoute::Next { .. },
            started,
        }) = &self.setup_transition
        else {
            return stage;
        };
        let elapsed = self.now.saturating_duration_since(*started);
        let visible = if incoming {
            ease_out_cubic(unit_between(elapsed, 200, 600))
        } else {
            1.0 - unit_between(elapsed, 0, 300)
        };
        let veil = setup_veil(
            visible,
            Length::Fill,
            Length::Fill,
            ctx.skin,
            Message::SetupTransitionBlocked,
        );
        stack![stage, veil]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one layered workbench-to-chooser stage keeps shared geometry and paint order together"
    )]
    pub(in super::super) fn setup_return_transition<'a>(
        &'a self,
        device: &'a myxstream_ipc::dto::deck::device::DeviceState,
        chooser: &'a SetupChooser,
        workbench_kind: DeckHeroKind,
        started: std::time::Instant,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let Some(kind) = Self::setup_kind(device) else {
            return self.setup_chooser_view(chooser, ctx);
        };
        let (stage, chooser_rect, _) = Self::setup_stage_rects(ctx, kind);
        let body = geometry::body(ctx.window_size, ctx.layout);
        let workbench =
            geometry::workbench_chassis_rect(ctx.window_size, ctx.layout, workbench_kind);
        let workbench = Rectangle::new(
            Point::new(workbench.x - body.x, workbench.y - body.y),
            workbench.size(),
        );
        let elapsed = self.now.saturating_duration_since(started);
        let raster_front = matches!(self.selected_front(ctx.deck), WorkbenchFront::Raster(_));
        if self.setup_reduced {
            return self.setup_chooser_view(chooser, ctx);
        }
        if elapsed.is_zero() && !raster_front {
            // Frame zero remains pixel-identical to the settled workbench,
            // but a hidden-desk hot-plug still needs a usable chooser anchor
            // when the user subsequently enters Control.
            let workbench = self.view_workbench(ctx);
            return if self.setup_entry_focus_pending {
                stack![workbench, setup_entry_focus_anchor(ctx)].into()
            } else {
                workbench
            };
        }
        if elapsed >= std::time::Duration::from_millis(600) {
            return self.setup_chooser_view(chooser, ctx);
        }
        let frame = setup_return_frame(elapsed, workbench, chooser_rect, self.setup_reduced);
        let decks = chooser
            .order
            .iter()
            .filter_map(|id| Self::setup_device(ctx, id))
            .filter_map(|candidate| Some((candidate, Self::setup_kind(candidate)?)))
            .map(|(candidate, kind)| CarouselDeck {
                kind,
                wash: self.setup_wash(candidate, ctx),
                wash_strength: self.setup_wash_strength(&candidate.parts().device_id),
            })
            .collect();
        let ring = DeckCarousel::new(decks, ctx.skin)
            .position(Self::setup_carousel_position(chooser, self.now))
            .hidden(chooser.index)
            .fade(frame.other_decks_opacity)
            .reduced_motion(self.setup_reduced)
            .front_width(geometry::ring_slot_width(ctx.window_size, ctx.layout))
            .width(Length::Fixed(stage.width))
            .height(Length::Fixed(stage.height))
            .into_element();
        let dots = chooser
            .order
            .iter()
            .enumerate()
            .map(|(index, _)| if index == chooser.index { '●' } else { '○' })
            .collect::<String>();
        let caption: Element<'a, Message> = iced::widget::column![
            OmText::new(deck_display_name(device), ctx.skin,)
                .role(TextRole::Title)
                .bold()
                .transition_opacity(frame.caption_opacity),
            setup_soft(Self::setup_instruction(kind), ctx.skin)
                .transition_opacity(frame.caption_opacity),
            setup_soft(dots, ctx.skin).transition_opacity(frame.caption_opacity),
        ]
        .spacing(ctx.skin.metrics().space(2.0))
        .align_x(iced::Alignment::Center)
        .into();
        let caption_rect = Rectangle::new(
            Point::new(
                stage.x,
                stage.y + stage.height + ctx.skin.metrics().space(2.0),
            ),
            Size::new(stage.width, SETUP_CAPTION_HEIGHT),
        );
        let hero_chassis = frame.hero;
        let hero_flatten = frame.flatten;
        let hero_size = Size::new(hero_chassis.width + 16.0, hero_chassis.height + 16.0);
        let hero_rect = Rectangle::new(
            Point::new(hero_chassis.x - 8.0, hero_chassis.y - 8.0),
            hero_size,
        );
        let edge_size = Size::new(workbench.width + 16.0, workbench.height + 16.0);
        let edge_rect = Rectangle::new(Point::new(workbench.x - 8.0, workbench.y - 8.0), edge_size);
        let outgoing_front = self.selected_front(ctx.deck);
        let outgoing_has_controls = !matches!(outgoing_front, WorkbenchFront::Chassis);
        #[cfg(test)]
        let review_hide_front = self.setup_review_hide_front;
        #[cfg(not(test))]
        let review_hide_front = false;
        let (outgoing, incoming): (Element<'a, Message>, Element<'a, Message>) =
            if review_hide_front || elapsed < std::time::Duration::from_millis(160) {
                (Space::new().into(), Space::new().into())
            } else if kind == workbench_kind {
                let face_fraction = unit_between(elapsed, 340, 520);
                (
                    // The outgoing workbench face carries the chassis edge from
                    // the neutral plate edge at 160 ms to the wash at 520 ms, as
                    // the mixed-model branch does. The incoming lit face keeps
                    // the chooser edge, so its keys and strip never take the
                    // landing-face tints.
                    setup_positioned(
                        self.setup_hero(
                            device,
                            workbench_kind,
                            hero_flatten,
                            HeroPreview::Workbench,
                            1.0,
                            1.0,
                            Some(1.0 - hero_flatten),
                            (1.0 - face_fraction) * f32::from(u8::from(outgoing_has_controls)),
                            0.0,
                            None,
                            hero_size,
                            ctx,
                        ),
                        hero_rect,
                    ),
                    setup_positioned(
                        self.setup_hero(
                            device,
                            workbench_kind,
                            hero_flatten,
                            HeroPreview::None,
                            1.0,
                            face_fraction,
                            None,
                            face_fraction,
                            0.0,
                            None,
                            hero_size,
                            ctx,
                        ),
                        hero_rect,
                    ),
                )
            } else {
                let (mut outgoing_opacity, incoming_opacity) = setup_return_face_opacities(elapsed);
                if matches!(outgoing_front, WorkbenchFront::Raster(_)) {
                    outgoing_opacity = 1.0 - unit_between(elapsed, 210, 340);
                }
                let (from, morph, preview, face_opacity) =
                    if elapsed < std::time::Duration::from_millis(340) {
                        (
                            workbench_kind,
                            0.0,
                            HeroPreview::Workbench,
                            outgoing_opacity * f32::from(u8::from(outgoing_has_controls)),
                        )
                    } else {
                        (kind, 1.0, HeroPreview::None, incoming_opacity)
                    };
                (
                    setup_positioned(
                        self.setup_hero(
                            device,
                            from,
                            morph,
                            preview,
                            1.0,
                            1.0,
                            Some(1.0 - hero_flatten),
                            face_opacity,
                            0.0,
                            None,
                            hero_size,
                            ctx,
                        ),
                        hero_rect,
                    ),
                    Space::new().into(),
                )
            };
        let shared_edges = if raster_front && elapsed < std::time::Duration::from_millis(340) {
            setup_positioned(
                self.setup_raster_edges(
                    device,
                    workbench_kind,
                    1.0 - unit_between(elapsed, 210, 340),
                    false,
                    edge_size,
                    ctx,
                ),
                edge_rect,
            )
        } else {
            Space::new().into()
        };
        let shared_dials = if raster_front
            && elapsed >= std::time::Duration::from_millis(160)
            && elapsed < std::time::Duration::from_millis(340)
        {
            setup_positioned(
                self.setup_raster_edges(
                    device,
                    workbench_kind,
                    1.0 - unit_between(elapsed, 210, 340),
                    true,
                    edge_size,
                    ctx,
                ),
                edge_rect,
            )
        } else {
            Space::new().into()
        };
        let entry_anchor: Element<'a, Message> = if self.setup_entry_focus_pending {
            setup_entry_focus_anchor(ctx)
        } else {
            Space::new().into()
        };
        stack![
            self.view_workbench(ctx),
            setup_positioned(ring, stage),
            setup_positioned(caption, caption_rect),
            outgoing,
            incoming,
            shared_edges,
            shared_dials,
            entry_anchor,
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the landing glide keeps its endpoint branches and layered stage in one projection"
    )]
    pub(in super::super) fn setup_workbench_transition<'a>(
        &'a self,
        device: &'a myxstream_ipc::dto::deck::device::DeviceState,
        right: Element<'a, Message>,
        started: std::time::Instant,
        glide: bool,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let body = geometry::body(ctx.window_size, ctx.layout);
        let local = |rect: Rectangle| {
            Rectangle::new(Point::new(rect.x - body.x, rect.y - body.y), rect.size())
        };
        let Some(kind) = Self::setup_kind(device) else {
            return Space::new().into();
        };
        let stage = local(geometry::hero_rect(
            ctx.window_size,
            ctx.layout,
            kind,
            Self::setup_configure_height(ctx),
        ));
        let workbench = local(geometry::workbench_chassis_rect(
            ctx.window_size,
            ctx.layout,
            kind,
        ));
        let elapsed = self.now.saturating_duration_since(started);
        if glide && self.setup_reduced {
            return self.view_workbench(ctx);
        }
        if glide && elapsed.is_zero() {
            let (_, hero_size, _) = Self::setup_dimensions(ctx, kind);
            let left = self.setup_hero(
                device,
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
            return Self::setup_columns(left, right, kind, ctx);
        }
        if glide && elapsed >= std::time::Duration::from_millis(600) {
            return self.view_workbench(ctx);
        }
        let frame = setup_exit_frame(elapsed, stage, workbench, glide);
        let hero = self.setup_hero(
            device,
            kind,
            1.0,
            HeroPreview::Ready,
            1.0,
            1.0,
            None,
            1.0,
            1.0,
            None,
            Size::new(frame.hero.width + 16.0, frame.hero.height + 16.0),
            ctx,
        );
        let full = Rectangle::new(Point::ORIGIN, ctx.window_size);
        let veil = |rect: Rectangle| {
            setup_positioned(
                setup_veil(
                    frame.panels_opacity,
                    Length::Fixed(rect.width),
                    Length::Fixed(rect.height),
                    ctx.skin,
                    Message::SetupTransitionBlocked,
                ),
                rect,
            )
        };
        // Fade the surrounding chrome without tinting the live physical
        // front beneath the hero. This makes the 440 ms hand-over exact.
        let panel_veil = stack![
            veil(Rectangle::new(
                Point::ORIGIN,
                Size::new(full.width, workbench.y.max(0.0)),
            )),
            veil(Rectangle::new(
                Point::new(0.0, workbench.y),
                Size::new(workbench.x.max(0.0), workbench.height),
            )),
            veil(Rectangle::new(
                Point::new(workbench.x + workbench.width, workbench.y),
                Size::new(
                    (full.width - workbench.x - workbench.width).max(0.0),
                    workbench.height,
                ),
            )),
            veil(Rectangle::new(
                Point::new(0.0, workbench.y + workbench.height),
                Size::new(
                    full.width,
                    (full.height - workbench.y - workbench.height).max(0.0),
                ),
            )),
        ]
        .width(Length::Fill)
        .height(Length::Fill);
        let right_rect = Rectangle::new(
            Point::new(
                stage.x + stage.width + ctx.skin.metrics().space(48.0),
                stage.y + ctx.skin.metrics().space(8.0),
            ),
            Size::new(SETUP_COLUMN_MAX, stage.height),
        );
        let column: Element<'a, Message> = if frame.column_opacity <= f32::EPSILON {
            Space::new().into()
        } else {
            let column_veil = setup_veil(
                frame.column_opacity,
                Length::Fixed(right_rect.width),
                Length::Fixed(right_rect.height),
                ctx.skin,
                Message::SetupTransitionBlocked,
            );
            stack![
                setup_positioned(right, right_rect),
                setup_positioned(column_veil, right_rect),
            ]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
        };
        let hero: Element<'a, Message> =
            if !glide || elapsed < std::time::Duration::from_millis(440) {
                setup_positioned(
                    hero,
                    Rectangle::new(
                        Point::new(frame.hero.x - 8.0, frame.hero.y - 8.0),
                        Size::new(frame.hero.width + 16.0, frame.hero.height + 16.0),
                    ),
                )
            } else {
                Space::new().into()
            };
        let landing_faces: Element<'a, Message> =
            if glide && elapsed >= std::time::Duration::from_millis(440) {
                let fraction = unit_between(elapsed, 440, 600);
                setup_positioned(
                    self.setup_landing_face_overlay(
                        device,
                        kind,
                        fraction,
                        Size::new(workbench.width + 16.0, workbench.height + 16.0),
                        ctx,
                    ),
                    Rectangle::new(
                        Point::new(workbench.x - 8.0, workbench.y - 8.0),
                        Size::new(workbench.width + 16.0, workbench.height + 16.0),
                    ),
                )
            } else {
                Space::new().into()
            };
        stack![
            self.view_workbench(ctx),
            setup_positioned(panel_veil.into(), full),
            column,
            // The physical deck glides above the departing Ready column;
            // otherwise that column clips its right edge mid-flight.
            hero,
            landing_faces,
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }
}
