//! Workbench sizing, chassis and tray layout methods.

use super::{
    ChipKind, HeroPreview, OmSectionLabel, Wrap, XInsertionMark, deck_face_geometry, plane_width,
    setup_card_error, setup_card_veil, setup_soft, stack,
};
use crate::screens::control_desk::*;

impl ControlDesk {
    /// Natural height of Configure's largest (Audio) column, derived from
    /// the live skin's text, card and spacing metrics. Settled and transition
    /// layouts both pass this value to the one geometry function.
    /// The starting-point cards' natural height: four cards
    /// (including Restore from backup), Audio's details and the three gaps.
    pub(super) fn setup_choices_height(ctx: &ViewCtx<'_>) -> f32 {
        let typography = ctx.skin.typography();
        #[expect(
            clippy::cast_precision_loss,
            reason = "theme font sizes are small integral pixel tokens"
        )]
        let pixels = |value: u32| value as f32;
        let line = |value: u32| pixels(value) * typography.leading;
        let card_padding = ctx.skin.metrics().space(12.0) * 2.0;
        let card_copy = pixels(typography.body) * typography.control_leading
            + ctx.skin.metrics().space(2.0)
            + line(typography.body_small);
        let plain_card = card_padding + card_copy;
        // As the lane's reserve below: OmButton's copy spacing, then the
        // details' inset, the whole-pixel caption and the list.
        let audio_details = ctx.skin.metrics().space(2.0)
            + ctx.skin.metrics().space(6.0)
            + line(typography.caption).ceil()
            + ctx.skin.metrics().space(4.0)
            + line(typography.body_small)
            + ctx.skin.metrics().space(4.0)
            + SETUP_MIX_LIST_HEIGHT;
        // Restore's model-specific description wraps to a second line.
        plain_card * 4.0
            + line(typography.body_small)
            + audio_details
            + ctx.skin.metrics().space(24.0)
    }

    pub(super) fn setup_configure_height(ctx: &ViewCtx<'_>) -> f32 {
        let typography = ctx.skin.typography();
        #[expect(
            clippy::cast_precision_loss,
            reason = "theme font sizes are small integral pixel tokens"
        )]
        let pixels = |value: u32| value as f32;
        let line = |value: u32| pixels(value) * typography.leading;
        let choices = Self::setup_choices_height(ctx);
        // Eyebrow, title and the two facts lines.
        let header = line(typography.body_small)
            + line(typography.heading)
            + 2.0 * line(typography.body_small)
            + ctx.skin.metrics().space(8.0);
        header
            + ctx.skin.metrics().space(20.0)
            + line(typography.body_small)
            + ctx.skin.metrics().space(8.0)
            + choices
            + ctx.skin.metrics().space(24.0)
            + CONTROL_HEIGHT
    }

    pub(in crate::screens::control_desk) fn cover_for_view(&self, ctx: &ViewCtx<'_>) -> Cover {
        if !ctx.deck.model().is_connected() {
            Cover::DeckdUnavailable
        } else if ctx.deck.shown().is_none() {
            Cover::NoDevice
        } else if matches!(
            self.setup_transition,
            Some(SetupTransition {
                route: SetupTransitionRoute::Workbench { .. },
                ..
            })
        ) {
            Cover::Unprepared
        } else if self.cover == Cover::DeckdUnavailable {
            self.cover
        } else if self.deck_switch.is_some() {
            Cover::Hidden
        } else {
            self.cover
        }
    }

    /// The shown deck's name (the unprepared caption).
    pub(super) fn shown_name(ctx: &ViewCtx<'_>) -> String {
        ctx.deck
            .shown()
            .and_then(|shown| ctx.deck.model().device(shown))
            .map_or_else(String::new, deck_display_name)
    }

    pub(in crate::screens::control_desk) fn setup_kind(
        device: &myxstream_ipc::dto::deck::device::DeviceState,
    ) -> Option<DeckHeroKind> {
        let parts = device.parts();
        if let Some(model) = DeckModel::from_descriptor_id(parts.descriptor_id.as_str()) {
            // A virtual deck of a model's shape is keys-only,
            // so every drawing of it (chooser, Configure, workbench) has the
            // model's chassis and keys but no dials, strip or sensors.
            Some(if parts.is_virtual {
                DeckHeroKind::keys_only(model)
            } else {
                DeckHeroKind::from_model(model)
            })
        } else if parts.is_virtual {
            Some(DeckHeroKind::Virtual {
                columns: u8::try_from(parts.capabilities.key_columns.get()).unwrap_or(u8::MAX),
                rows: u8::try_from(parts.capabilities.key_rows.get()).unwrap_or(u8::MAX),
            })
        } else {
            None
        }
    }

    /// The most audio targets the provider's starter plan places on
    /// `device` (the "n of m" count).
    pub(in crate::screens::control_desk) fn setup_capacity(
        device: &myxstream_ipc::dto::deck::device::DeviceState,
    ) -> usize {
        let capabilities = device.parts().capabilities;
        let geometry = AuthoringGeometry {
            keys: usize::try_from(capabilities.key_count.get()).unwrap_or(0),
            dials: usize::try_from(capabilities.dial_count.get()).unwrap_or(0),
        };
        (1..=64)
            .rev()
            .find(|targets| geometry.audio_starter_plan(*targets).is_some())
            .unwrap_or(0)
    }

    fn setup_limit_hint(capacity: usize, has_dials: bool) -> String {
        let number = match capacity {
            1 => "one".to_owned(),
            2 => "two".to_owned(),
            3 => "three".to_owned(),
            4 => "four".to_owned(),
            5 => "five".to_owned(),
            6 => "six".to_owned(),
            7 => "seven".to_owned(),
            8 => "eight".to_owned(),
            9 => "nine".to_owned(),
            _ => capacity.to_string(),
        };
        let streams = if capacity == 1 { "stream" } else { "streams" };
        if has_dials {
            format!("This deck pairs {number} {streams} with its dials.")
        } else {
            format!("This deck holds {number} {streams} on its keys.")
        }
    }

    pub(super) fn setup_device<'a>(
        ctx: &ViewCtx<'a>,
        device: &DeviceId,
    ) -> Option<&'a myxstream_ipc::dto::deck::device::DeviceState> {
        ctx.deck
            .model()
            .devices
            .iter()
            .find(|candidate| &candidate.parts().device_id == device)
    }

    pub(super) fn setup_serial(device: &myxstream_ipc::dto::deck::device::DeviceState) -> String {
        let serial = device.parts().serial.as_str();
        let suffix = serial
            .char_indices()
            .rev()
            .nth(2)
            .map_or(serial, |(index, _)| &serial[index..]);
        format!("…{suffix}")
    }

    pub(super) const fn setup_instruction(kind: DeckHeroKind) -> &'static str {
        if matches!(kind, DeckHeroKind::Pedal) {
            "The pedal has no display. Press any pedal on it to set it up."
        } else {
            "Each deck is lit in its own colour. Press any key on the one you want to set up."
        }
    }

    pub(super) fn setup_wash(
        &self,
        device: &myxstream_ipc::dto::deck::device::DeviceState,
        ctx: &ViewCtx<'_>,
    ) -> iced::Color {
        let slot = self
            .setup_wash_for(&device.parts().device_id)
            .or(device.parts().wash_slot)
            .map_or(0, |slot| u8::try_from(slot.get()).unwrap_or_default());
        myxstream_widgets::theme::iced_color(
            crate::screens::control_desk::carousel::deck_wash_colour(
                ctx.deck.model().status.as_ref(),
                ctx.skin,
                slot,
            ),
        )
    }

    pub(super) fn setup_wash_strength(&self, device: &DeviceId) -> f32 {
        self.setup_wash_clocks.get(device).map_or(0.86, |clock| {
            myxstream_core::pulse::wash_strength(
                clock.elapsed_at_observed + self.now.saturating_duration_since(clock.observed),
            )
        })
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the pure hero projection receives all screen-owned animation and preview state explicitly"
    )]
    #[expect(
        clippy::too_many_lines,
        reason = "the single hero surface applies one ordered set of source and transition layers"
    )]
    pub(super) fn setup_hero<'a>(
        &'a self,
        device: &'a myxstream_ipc::dto::deck::device::DeviceState,
        from: DeckHeroKind,
        morph: f32,
        preview: HeroPreview,
        preview_fraction: f32,
        opacity: f32,
        chassis_blend: Option<f32>,
        face_opacity: f32,
        progress: f32,
        ripple: Option<(usize, f32)>,
        size: Size,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let Some(kind) = Self::setup_kind(device) else {
            return Space::new().into();
        };
        let wave = self.setup_wash_strength(&device.parts().device_id);
        let name = format!(
            "{}, serial {}, waiting for set-up",
            deck_display_name(device),
            Self::setup_serial(device)
        );
        let device_colors = device_face_colors(device, ctx.deck.model().status.as_ref(), ctx.skin);
        let mut hero = DeckHero::new(kind, ctx.skin)
            .morph(from, morph)
            .wave(wave)
            .wash(self.setup_wash(device, ctx))
            .preview(preview)
            .preview_fraction(preview_fraction)
            .device_fill(self.setup_device_fill_at(self.now))
            .transition_opacity(opacity)
            .face_opacity(face_opacity)
            .device_colors(device_colors)
            .progress(progress)
            .chassis_rect(Rectangle::new(
                Point::new(8.0, 8.0),
                Size::new((size.width - 16.0).max(0.0), (size.height - 16.0).max(0.0)),
            ))
            .width(Length::Fixed(size.width))
            .height(Length::Fixed(size.height))
            .accessible_name(name);
        if let Some(fraction) = chassis_blend {
            hero = hero.chassis_blend(fraction);
        }
        let pinned = match &self.setup_transition {
            Some(SetupTransition {
                route:
                    SetupTransitionRoute::Workbench {
                        glide: true,
                        ready_faces,
                        ..
                    },
                ..
            }) if preview == HeroPreview::Ready => ready_faces.as_ref(),
            _ => None,
        };
        let front = match preview {
            HeroPreview::Ready => {
                Some(self.selected_front_for(ctx.deck, &device.parts().device_id))
            }
            HeroPreview::Workbench => Some(self.selected_front(ctx.deck)),
            _ => None,
        };
        let face_device = if preview == HeroPreview::Workbench {
            ctx.deck
                .shown()
                .and_then(|shown| ctx.deck.model().device(shown))
        } else {
            Some(device)
        };
        if preview == HeroPreview::Progress
            && face_device
                .is_some_and(|device| self.faces.device() == Some(&device.parts().device_id))
        {
            let capabilities = face_device.map(|device| device.parts().capabilities);
            let count = capabilities
                .and_then(|value| usize::try_from(value.key_count.get()).ok())
                .unwrap_or(0);
            let dial_count = capabilities
                .and_then(|value| usize::try_from(value.dial_count.get()).ok())
                .unwrap_or(0);
            hero = hero
                .live_faces(
                    (0..count)
                        .map(|index| self.face_for_slot(&format!("key:{index}")))
                        .collect(),
                )
                .live_strip_faces(
                    (0..dial_count)
                        .map(|index| self.face_for_slot(&format!("dial:{index}")))
                        .collect(),
                );
        }
        if let Some(faces) = pinned {
            hero = hero
                .live_faces(faces.keys.iter().map(Option::as_ref).collect())
                .live_strip_faces(faces.strip.iter().map(Option::as_ref).collect())
                .live_info_bar(
                    faces.info_bar.as_ref(),
                    faces.touch_tint,
                    faces.touch_colour,
                );
        } else if preview == HeroPreview::Ready
            && let Some(front) = front
        {
            let faces = self.setup_landing_faces(device, front, ctx.deck);
            hero = hero
                .live_faces(faces.keys)
                .live_strip_faces(faces.strip)
                .live_info_bar(faces.info_bar, faces.touch_tint, faces.touch_colour);
        } else if let Some(WorkbenchFront::Raster(raster)) = front {
            hero = hero
                .live_faces(raster.key_faces().iter().map(Option::as_ref).collect())
                .live_strip_faces(raster.strip_faces().iter().map(Option::as_ref).collect())
                .live_info_bar(
                    raster.info_bar_face(),
                    raster.touch_tint(),
                    raster.touch_colour(),
                );
        } else if matches!(front, Some(WorkbenchFront::Live))
            && let Some(face_device) = face_device
            && self.faces.device() == Some(&face_device.parts().device_id)
        {
            let capabilities = face_device.parts().capabilities;
            let count = usize::try_from(capabilities.key_count.get()).unwrap_or_default();
            let dial_count = usize::try_from(capabilities.dial_count.get()).unwrap_or_default();
            let projection =
                self.current_projection_for_device(ctx.deck, &face_device.parts().device_id);
            let page = projection.as_ref().map_or_else(
                || self.settled_page(),
                |projection| projection.page.id.as_str(),
            );
            let face = |slot: SlotKey| self.live_face_for_slot_on_page(slot, page);
            let points = self.live_touch_points_on_page(page);
            let local_touch_colour = projection
                .as_ref()
                .filter(|projection| projection.page_count <= 1)
                .map(|_| {
                    one_page_touch_colour(
                        device_face_colors(face_device, ctx.deck.model().status.as_ref(), ctx.skin)
                            .accent,
                    )
                });
            hero = hero
                .live_faces((0..count).map(|index| face(SlotKey::Key(index))).collect())
                .live_strip_faces(
                    (0..dial_count)
                        .map(|index| face(SlotKey::Dial(index)))
                        .collect(),
                )
                .live_info_bar(
                    face(SlotKey::Infobar),
                    points.map_or([false; 2], |points| [points.lit; 2]),
                    points
                        .map(|points| myxstream_widgets::theme::iced_color(points.rgb.rgb()))
                        .or(local_touch_colour),
                );
        }
        if preview == HeroPreview::Workbench
            && let Some(WorkbenchFront::Raster(_)) = front
        {
            let edge_alpha = match &self.setup_transition {
                Some(SetupTransition {
                    route: SetupTransitionRoute::Chooser { .. },
                    started,
                }) if self.now.saturating_duration_since(*started)
                    >= std::time::Duration::from_millis(160) =>
                {
                    0.0
                }
                _ => face_opacity * opacity,
            };
            hero = hero.raster_affordances_alpha(edge_alpha);
        }
        if let Some((key, fraction)) = ripple {
            hero = hero.ripple(key, fraction);
        }
        hero.into_element()
    }

    pub(super) fn setup_landing_face_overlay<'a>(
        &'a self,
        device: &'a myxstream_ipc::dto::deck::device::DeviceState,
        kind: DeckHeroKind,
        landing_fraction: f32,
        size: Size,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let Some(SetupTransition {
            route:
                SetupTransitionRoute::Workbench {
                    glide: true,
                    ready_faces: Some(faces),
                    ..
                },
            ..
        }) = &self.setup_transition
        else {
            return Space::new().into();
        };
        let Some(overlay) = self.setup_landing_face_overlay_spec(device, ctx.deck, faces) else {
            return Space::new().into();
        };
        let device_colors = device_face_colors(device, ctx.deck.model().status.as_ref(), ctx.skin);
        let faces: Element<'a, Message> = DeckHero::new(kind, ctx.skin)
            .morph(kind, 1.0)
            .preview(HeroPreview::Ready)
            .device_fill(self.setup_device_fill_at(self.now))
            .device_colors(device_colors)
            .face_opacity(1.0 - landing_fraction)
            .faces_only(true)
            .face_overlay_mask(overlay.keys, overlay.strip, overlay.info_bar)
            .live_faces(faces.keys.iter().map(Option::as_ref).collect())
            .live_strip_faces(faces.strip.iter().map(Option::as_ref).collect())
            .live_info_bar(
                faces.info_bar.as_ref(),
                faces.touch_tint,
                faces.touch_colour,
            )
            .chassis_rect(Rectangle::new(
                Point::new(8.0, 8.0),
                Size::new((size.width - 16.0).max(0.0), (size.height - 16.0).max(0.0)),
            ))
            .width(Length::Fixed(size.width))
            .height(Length::Fixed(size.height))
            .into_face_overlay_element();
        #[cfg(test)]
        {
            let mut semantics = Semantics::new("SetupLandingFaceOverlay", Role::Group);
            semantics.object_name = Some("controlSetupLandingFaceOverlay".to_owned());
            SemanticWidget::new(semantics, faces).into()
        }
        #[cfg(not(test))]
        faces
    }

    pub(super) fn setup_raster_edges<'a>(
        &'a self,
        device: &'a myxstream_ipc::dto::deck::device::DeviceState,
        kind: DeckHeroKind,
        alpha: f32,
        dials_only: bool,
        size: Size,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        DeckHero::new(kind, ctx.skin)
            .morph(kind, 0.0)
            .wave(self.setup_wash_strength(&device.parts().device_id))
            .wash(self.setup_wash(device, ctx))
            .preview(HeroPreview::Workbench)
            .device_fill(self.setup_device_fill_at(self.now))
            .device_colors(shown_device_face_colors(ctx.deck, ctx.skin))
            .transition_opacity(alpha)
            .raster_affordances_alpha(alpha)
            .edges_only(true)
            .dials_only(dials_only)
            .chassis_rect(Rectangle::new(
                Point::new(8.0, 8.0),
                Size::new((size.width - 16.0).max(0.0), (size.height - 16.0).max(0.0)),
            ))
            .width(Length::Fixed(size.width))
            .height(Length::Fixed(size.height))
            .into_element()
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the three starting-point cards include one cohesive reserved live-target lane"
    )]
    pub(super) fn setup_choices<'a>(
        &'a self,
        configure: &'a SetupConfigure,
        ctx: &ViewCtx<'a>,
    ) -> Column<'a, Message> {
        let device = Self::setup_device(ctx, &configure.device);
        let has_dials =
            device.is_some_and(|device| device.parts().capabilities.dial_count.get() > 0);
        let capacity = device.map_or(0, Self::setup_capacity);
        let choice = |label: &'static str,
                      description: std::borrow::Cow<'a, str>,
                      object: &'static str,
                      value: SetupChoice| {
            let id = FocusId(object.to_owned());
            OmButton::new(label, ctx.skin)
                .indicator(ToggleKind::Radio)
                .description(description)
                .block(true)
                .width(Length::Fill)
                .selected(configure.choice == value)
                .object_name(object)
                .focus(id.clone(), ctx.focus.is_focused(&id)) // clone: the choice card owns its focus identifier.
                .ring_visible(ctx.focus.shows_ring(&id))
                .on_press(Message::SetupChoice(value))
        };
        let audio_details = (configure.choice == SetupChoice::Audio).then(|| {
            // "· n of m", n ticked and m the starter plan's capacity.
            let label = OmSectionLabel::new(
                format!(
                    "{} · {} of {capacity}",
                    if has_dials {
                        "MIXES ON THE DIALS"
                    } else {
                        "MIXES ON THE KEYS"
                    },
                    configure.preview_target_count,
                ),
                ctx.skin,
            )
            .caption()
            .object_name("controlSetupMixLabel");
            let limit_reached = capacity > 0 && configure.preview_target_count >= capacity;
            let limit_hint = if limit_reached {
                setup_soft(Self::setup_limit_hint(capacity, has_dials), ctx.skin)
                    .object_name("controlSetupMixLimit")
            } else {
                // The reserved line keeps the action lane fixed when the
                // descriptor-derived limit hint appears.
                setup_soft(" ", ctx.skin)
            };
            let mut mixes = iced::widget::column![].spacing(ctx.skin.metrics().space(4.0));
            if configure.loading_targets {
                mixes = mixes.push(
                    setup_soft("Finding your mixes…", ctx.skin)
                        .object_name("controlSetupMixLoading"),
                );
            }
            if !configure.loading_targets {
                let mut group = None;
                for (index, target) in configure.targets.iter().enumerate() {
                    let this = SetupTargetGroup::of(&target.value.0);
                    if group != Some(this) {
                        group = Some(this);
                        mixes = mixes.push(
                            OmSectionLabel::new(this.label(), ctx.skin)
                                .caption()
                                .object_name(format!("controlSetupMixGroup-{}", this.label())),
                        );
                    }
                    let object = format!("controlSetupMix-{index}");
                    let id = FocusId(object.clone()); // clone: object name and focus id own the same label.
                    mixes = mixes.push(
                        OmCheckbox::new(target.name.as_str(), ctx.skin)
                            .checked(target.selected)
                            .enabled_action(
                                target.selected || configure.preview_target_count < capacity,
                            )
                            .object_name(object)
                            .focus(id.clone(), ctx.focus.is_focused(&id)) // clone: the widget owns its focus id.
                            .ring_visible(ctx.focus.shows_ring(&id))
                            .on_toggle(move |_| Message::SetupTarget(index)),
                    );
                }
            }
            // The box keeps its height and shows its scrollbar
            // whenever the rows overflow it.
            let mixes: Element<'a, Message> = OmScrollView::new(mixes, ctx.skin)
                .focus_reveal_id("controlSetupMixList")
                .persistent_bars(true)
                .height(SETUP_MIX_LIST_HEIGHT)
                .into();
            let visible = if self.setup_reduced || configure.loading_targets {
                1.0
            } else if let Some(arrived) = configure.targets_arrived_at {
                ease_out_cubic(
                    self.now.saturating_duration_since(arrived).as_secs_f32()
                        / SETUP_COLUMN_CHANGE.as_secs_f32(),
                )
            } else {
                1.0
            };
            let mixes = stack![
                mixes,
                setup_card_veil(
                    visible,
                    Length::Fill,
                    Length::Fixed(SETUP_MIX_LIST_HEIGHT),
                    ctx.skin,
                ),
            ]
            .height(Length::Fixed(SETUP_MIX_LIST_HEIGHT));
            iced::widget::column![label, limit_hint, mixes,].spacing(ctx.skin.metrics().space(4.0))
        });
        let mut audio = choice(
            "Audio controls",
            if has_dials {
                "Your mixes on the dials, mutes on the keys"
            } else {
                "Your mixes on the keys"
            }
            .into(),
            SETUP_AUDIO,
            SetupChoice::Audio,
        );
        if let Some(details) = audio_details {
            audio = audio.details(details);
        }
        // The fourth starting point.
        let model = device.map_or("Stream Deck", |device| device.parts().model.as_str());
        let mut restore = choice(
            "Restore from backup",
            format!("Everything from a .myxbackup made on a {model}").into(),
            SETUP_RESTORE,
            SetupChoice::Restore,
        )
        .description_wraps(true);
        if configure.choice == SetupChoice::Restore
            && let Some(error) = &configure.restore_error
        {
            restore = restore.details(
                setup_card_error(error.as_str(), ctx.skin)
                    .wrap(Wrap::Word)
                    .width(Length::Fill)
                    .object_name("controlSetupRestoreError"),
            );
        }
        iced::widget::column![
            audio,
            choice(
                "Blank profile",
                "One empty page to build on".into(),
                SETUP_BLANK,
                SetupChoice::Blank
            ),
            choice(
                "Import a profile",
                "From a .myxprofile archive".into(),
                SETUP_IMPORT,
                SetupChoice::Import
            ),
            restore,
        ]
        .spacing(ctx.skin.metrics().space(8.0))
    }

    pub(super) fn setup_dimensions(ctx: &ViewCtx<'_>, kind: DeckHeroKind) -> (f32, Size, bool) {
        let content_width =
            (ctx.window_size.width - SETUP_STAGE_INSET).clamp(SETUP_STAGE_MIN, SETUP_STAGE_MAX);
        let stacked = geometry::stacked(ctx.window_size);
        let chassis = geometry::hero_rect(
            ctx.window_size,
            ctx.layout,
            kind,
            Self::setup_configure_height(ctx),
        );
        (
            content_width,
            Size::new(chassis.width + 16.0, chassis.height + 16.0),
            stacked,
        )
    }

    /// The actions overlay is a full-width panel translated from the right.
    pub(super) fn drawn_panel_inset(&self, window_width: f32) -> f32 {
        self.settled_panel_width_for(window_width) * self.drawn_sidebars().panel
    }

    /// The actions column's width and the main column's right padding.
    /// For a tray, reserve the whole rail and let the padding follow the
    /// leftmost overlay. The chassis uses its own pinned placement.
    pub(super) fn workbench_right_insets(&self, window_size: Size) -> (f32, f32) {
        let width = window_size.width;
        if self.drawn_container_tray().is_none() {
            return (
                self.workbench_reserved_panel_width(width),
                self.workbench_docked_editor_width(window_size),
            );
        }

        let rail = Self::actions_rail_width(width);
        let editor = self
            .drawn_editor_selection()
            .map_or(0.0, |_| self.editor_left_inset(width));
        let panel = if self.drawn_action_tab() == ActionTab::Closed {
            0.0
        } else {
            self.drawn_panel_inset(width)
        };
        (rail, (editor.max(panel) - rail).max(0.0))
    }

    /// The band shares the workbench row's insets and its gutter.
    pub(in crate::screens::control_desk) fn tray_band_width(
        &self,
        window_size: Size,
        layout: crate::app::Layout,
        skin: &Skin,
    ) -> f32 {
        let (column, padding) = self.workbench_right_insets(window_size);
        Self::tray_width_with_reservation(window_size, layout, skin, column + padding)
    }

    /// Choose the header's rows using the docked width throughout motion.
    /// Below 1400 px the editor and library share the same space when both
    /// are drawn during a swap, so the count must fit beside the wider one.
    pub(super) fn tray_header_width(
        &self,
        window_size: Size,
        layout: crate::app::Layout,
        skin: &Skin,
    ) -> f32 {
        let width = window_size.width;
        let rail = Self::actions_rail_width(width);
        let panel = self.settled_panel_width_for(width);
        let editor = self.drawn_editor_selection().map_or(0.0, |_| {
            crate::screens::control_editor::side_editor_width(width)
        });
        let reserved = if width < 1_400.0 {
            panel.max(editor + rail)
        } else {
            panel + editor
        };
        Self::tray_width_with_reservation(window_size, layout, skin, reserved)
    }

    fn tray_width_with_reservation(
        window_size: Size,
        layout: crate::app::Layout,
        skin: &Skin,
        reserved: f32,
    ) -> f32 {
        let gutter = skin.metrics().space(super::WORKBENCH_MAIN_INSET);
        (geometry::body(window_size, layout).width - 2.0 * gutter - reserved).max(0.0)
    }

    /// The width `workbench_body` reserves at its right for the actions
    /// column: the open panel when it sits beside the canvas, else the rail.
    pub(super) fn workbench_reserved_panel_width(&self, window_width: f32) -> f32 {
        let panel_width = self.workbench_panel_width_for(window_width);
        let rail_width = Self::actions_rail_width(window_width);
        if panel_width > rail_width + f32::EPSILON {
            panel_width
        } else {
            rail_width
        }
    }

    /// The docked side editor's width in `workbench_body`'s main column.
    pub(super) fn workbench_docked_editor_width(&self, window_size: Size) -> f32 {
        Self::editor_width_with(self.place_inputs(window_size), window_size)
    }

    pub(super) fn editor_width_with(inputs: DeckPlaceInputs, window_size: Size) -> f32 {
        if Self::editor_docked_with(inputs, window_size) {
            crate::screens::control_editor::side_editor_width(window_size.width)
                * inputs.presence.editor.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    pub(super) fn workbench_body_rect(window_size: Size, layout: crate::app::Layout) -> Rectangle {
        geometry::workbench_area(window_size, layout)
    }

    pub(in crate::screens::control_desk) fn workbench_compact(window_size: Size) -> bool {
        geometry::stacked(window_size)
    }

    pub(in crate::screens::control_desk) fn workbench_face_size(
        kind: DeckHeroKind,
        window_size: Size,
        layout: crate::app::Layout,
    ) -> Size {
        let compact = Self::workbench_compact(window_size);
        let body = Self::workbench_body_rect(window_size, layout);
        let aspect = deck_face_geometry(kind, WIDE_CHASSIS_WIDTH).map_or(1.0, |geometry| {
            geometry.chassis.height / geometry.chassis.width
        });
        let standard_width = workbench_chassis_width(body, aspect, compact);
        // The workbench row owns 16 px left padding, 16 px rail spacing and
        // its width-dependent rail. Wide fronts use that uncapped main-column width.
        let rail = Self::actions_rail_width(window_size.width);
        let main_width = (body.width - rail - 32.0).max(0.0);
        let width = plane_width(main_width, standard_width, 1.0 / aspect.max(f32::EPSILON));
        deck_face_geometry(kind, width).map_or(Size::ZERO, |geometry| geometry.chassis.size())
    }

    /// The deck's chassis size as drawn now: its settled size, or the
    /// tray motion's mix of its two ends.
    pub(super) fn displayed_workbench_face_size(
        &self,
        kind: DeckHeroKind,
        window_size: Size,
        layout: crate::app::Layout,
        skin: &Skin,
    ) -> Size {
        self.displayed_chassis(kind, window_size, layout, skin)
            .size()
    }

    /// The chassis size the deck settles at with `tray` reserved under it
    /// (`None`: no tray).
    pub(super) fn settled_face_size(
        inputs: DeckPlaceInputs,
        kind: DeckHeroKind,
        window_size: Size,
        layout: crate::app::Layout,
        tray: Option<ContainerTrayLayout>,
        insertion_clearance: f32,
    ) -> Size {
        let full = Self::workbench_face_size(kind, window_size, layout);
        let editor = Self::editor_width_with(inputs, window_size);
        let tray_height =
            Self::reserved_tray_height(window_size, layout, tray, insertion_clearance);
        if tray_height == 0.0 && editor == 0.0 && inputs.action_tab == ActionTab::Closed {
            return full;
        }
        let bands =
            Self::workbench_bands_for(inputs, window_size, layout, tray, insertion_clearance);
        let natural = deck_face_geometry(kind, WIDE_CHASSIS_WIDTH)
            .map_or(full, |geometry| geometry.chassis.size());
        let width_scale = (bands.deck.width / natural.width.max(f32::EPSILON)).max(0.0);
        // With a tray open the page label and chassis keep the same 16 px
        // margin above and below that a short window keeps without one.
        let block_chrome = Self::block_chrome(tray.is_some())
            + if tray.is_some() {
                2.0 * myxstream_widgets::deck::BLOCK_VERTICAL_INSET
            } else {
                0.0
            };
        let height_scale = ((bands.deck.height - block_chrome).max(0.0)
            / natural.height.max(f32::EPSILON))
        .max(0.0);
        let scale = width_scale.min(height_scale).min(1.0);
        Size::new(natural.width * scale, natural.height * scale)
    }

    /// The deck's chassis where it settles with `tray` reserved under it.
    pub(in crate::screens::control_desk) fn settled_chassis(
        inputs: DeckPlaceInputs,
        kind: DeckHeroKind,
        window_size: Size,
        layout: crate::app::Layout,
        tray: Option<ContainerTrayLayout>,
        insertion_clearance: f32,
    ) -> Rectangle {
        let face =
            Self::settled_face_size(inputs, kind, window_size, layout, tray, insertion_clearance);
        let centred = |face: Size| {
            let standard = geometry::workbench_chassis_rect(window_size, layout, kind);
            Rectangle::new(
                Point::new(
                    standard.center_x() - face.width * 0.5,
                    standard.center_y() - face.height * 0.5,
                ),
                face,
            )
        };
        if tray.is_none()
            && !Self::editor_docked_with(inputs, window_size)
            && inputs.action_tab == ActionTab::Closed
        {
            return centred(face);
        }
        let block =
            Self::workbench_block_for(inputs, face, window_size, layout, tray, insertion_clearance);
        let top_chrome = if tray.is_some() {
            Self::block_chrome(true)
        } else {
            28.0
        };
        let beside = Rectangle::new(
            Point::new(block.center_x() - face.width * 0.5, block.y + top_chrome),
            face,
        );
        if tray.is_none() && inputs.reach < 1.0 {
            // The deck reflows from its centred
            // place on the sidebars' curve, never in a step.
            let rest = centred(Self::workbench_face_size(kind, window_size, layout));
            return mix_rect(rest, beside, inputs.reach.max(0.0));
        }
        beside
    }

    /// The deck's chassis as drawn now. At rest it is its settled place;
    /// while the tray moves it glides between the place it left and the
    /// place it is going to. Reduced motion draws every end place at once.
    pub(super) fn displayed_chassis(
        &self,
        kind: DeckHeroKind,
        window_size: Size,
        layout: crate::app::Layout,
        skin: &Skin,
    ) -> Rectangle {
        let tray = self.drawn_tray_layout();
        let insertion_clearance = Self::container_tray_insertion_clearance(skin);
        let inputs = self.place_inputs(window_size);
        let motion = &self.container_motion;
        let anchor = motion.anchor.filter(|_| motion.animating && tray.is_some());
        let Some(anchor) = anchor else {
            let dock = &self.dock_motion;
            if tray.is_none() && !self.setup_reduced && dock.animating {
                // The deck reflows between its
                // places at the two ends of the sidebars' change, on their
                // curve.
                let place = |presence: SidebarPresence| {
                    let inputs = DeckPlaceInputs {
                        presence,
                        reach: presence.editor.max(presence.panel),
                        ..inputs
                    };
                    Self::settled_chassis(
                        inputs,
                        kind,
                        window_size,
                        layout,
                        None,
                        insertion_clearance,
                    )
                };
                return mix_rect(place(dock.from), place(dock.to), dock.progress);
            }
            return Self::settled_chassis(
                inputs,
                kind,
                window_size,
                layout,
                tray,
                insertion_clearance,
            );
        };
        let closed = || {
            // A closing sidebar is retained only as paint. The tray's home
            // endpoint is the layout after that paint has left, otherwise
            // the close interpolates towards a second, editor-reserved
            // position instead of the exact home rectangle.
            Self::settled_chassis(
                DeckPlaceInputs {
                    pinned: self.pinned.is_some(),
                    action_tab: self.action_tab,
                    presence: SidebarPresence::of(
                        self.pinned.is_some(),
                        self.action_tab != ActionTab::Closed,
                    ),
                    reach: f32::from(self.pinned.is_some() || self.action_tab != ActionTab::Closed),
                },
                kind,
                window_size,
                layout,
                None,
                insertion_clearance,
            )
        };
        let opened =
            Self::settled_chassis(inputs, kind, window_size, layout, tray, insertion_clearance);
        if self.setup_reduced {
            return if motion.open { opened } else { closed() };
        }
        let glide = tray_stage(motion.progress, false).deck_glide;
        if motion.open {
            mix_rect(anchor, opened, glide)
        } else {
            let home = motion.returning_from.map_or_else(closed, |(start, from)| {
                mix_rect(closed(), start, (glide / from).clamp(0.0, 1.0))
            });
            mix_rect(home, anchor, glide)
        }
    }

    /// How much of the side pages, pager and page controls shows: all of it
    /// without a tray, none while a tray is open, and during close as much
    /// as the deck has glided home. `None` when they are not drawn.
    pub(super) fn page_chrome_alpha(&self) -> Option<f32> {
        if self.drawn_container_tray().is_none() {
            return Some(1.0);
        }
        let stage = self.tray_stage_now();
        let shown = if self.setup_reduced {
            1.0 - self.container_motion.progress.clamp(0.0, 1.0)
        } else {
            1.0 - stage.deck_glide
        };
        (shown > 0.0).then_some(shown)
    }

    /// The tray motion's stage at its last frame.
    pub(in crate::screens::control_desk) fn tray_stage_now(&self) -> TrayStage {
        tray_stage(self.container_motion.progress, self.setup_reduced)
    }

    /// The drawn tray's layout, when a tray is drawn (open or closing).
    pub(in crate::screens::control_desk) fn drawn_tray_layout(
        &self,
    ) -> Option<ContainerTrayLayout> {
        self.drawn_container_tray().map(|tray| tray.layout)
    }

    pub(super) fn workbench_bands_for(
        inputs: DeckPlaceInputs,
        window_size: Size,
        layout: crate::app::Layout,
        tray: Option<ContainerTrayLayout>,
        insertion_clearance: f32,
    ) -> geometry::WorkbenchBands {
        let panel = Self::panel_width_with(inputs, window_size.width);
        let editor = Self::editor_width_with(inputs, window_size);
        let tray = Self::reserved_tray_height(window_size, layout, tray, insertion_clearance);
        geometry::workbench_bands(window_size, layout, panel, editor, tray)
    }

    pub(super) fn workbench_block_for(
        inputs: DeckPlaceInputs,
        face: Size,
        window_size: Size,
        layout: crate::app::Layout,
        tray: Option<ContainerTrayLayout>,
        insertion_clearance: f32,
    ) -> Rectangle {
        // Wherever the editor docks beside the canvas, the deck's
        // block centres in the canvas the side columns leave.
        let (body, resolved) = (
            Self::workbench_bands_for(inputs, window_size, layout, tray, insertion_clearance).deck,
            true,
        );
        let compact = Self::workbench_compact(window_size);
        let chrome = Self::block_chrome(tray.is_some());
        let mut block = workbench_block_rect(body, face.height + chrome, compact);
        // A resolved canvas has already removed its rail, panel, editor and
        // gutters. Do not let the block helper reserve the rail a
        // second time: every resolved end place shares the canvas centre.
        if resolved {
            block.x = body.center_x() - block.width * 0.5;
        }
        if tray.is_some() {
            block.y = (body.center_y() - block.height * 0.5).round();
        }
        block
    }

    pub(super) fn workbench_block(&self, face: Size, ctx: &ViewCtx<'_>) -> Rectangle {
        Self::workbench_block_for(
            self.place_inputs(ctx.window_size),
            face,
            ctx.window_size,
            ctx.layout,
            self.drawn_tray_layout(),
            Self::container_tray_insertion_clearance(ctx.skin),
        )
    }

    /// The block's chrome: an open tray keeps the page-name allowance, but
    /// its hidden pager takes no vertical room.
    pub(super) fn block_chrome(tray: bool) -> f32 {
        if tray {
            myxstream_widgets::deck::PAGE_IDENTIFIER_HEIGHT_ABOVE_CHASSIS
        } else {
            BLOCK_HEIGHT_EXCLUDING_CHASSIS
        }
    }

    /// Side planes follow the drawn sidebar edges. In the narrow
    /// workbench the visible tray also bounds the side planes' canvas.
    pub(super) fn carousel_side_band(
        &self,
        window_size: Size,
        layout: crate::app::Layout,
        skin: &Skin,
    ) -> Rectangle {
        let (panel, editor) = self.workbench_right_insets(window_size);
        let tray = if window_size.width < 1_400.0 && self.tray_stage_now().tray_alpha > 0.0 {
            self.container_tray_height(window_size, layout, skin)
        } else {
            0.0
        };
        geometry::workbench_bands(window_size, layout, panel, editor, tray).deck
    }

    pub(super) fn editor_docked_with(inputs: DeckPlaceInputs, _window_size: Size) -> bool {
        inputs.pinned
    }

    /// The tray's one-row band holds its height through the motion; the tray
    /// fades and rises within it.
    pub(in crate::screens::control_desk) fn container_tray_height(
        &self,
        window_size: Size,
        layout: crate::app::Layout,
        skin: &Skin,
    ) -> f32 {
        Self::reserved_tray_height(
            window_size,
            layout,
            self.drawn_tray_layout(),
            Self::container_tray_insertion_clearance(skin),
        )
    }

    pub(super) fn reserved_tray_height(
        window_size: Size,
        _layout: crate::app::Layout,
        tray: Option<ContainerTrayLayout>,
        insertion_clearance: f32,
    ) -> f32 {
        tray.map_or(0.0, |tray| tray.height(window_size, insertion_clearance))
    }

    pub(super) fn container_tile_scale(window_size: Size) -> f32 {
        (((window_size.width - 1_400.0) / 200.0).max((window_size.height - 780.0) / 120.0))
            .clamp(0.0, 1.0)
    }

    /// Room above a tray tile for the active skin's insertion mark.
    pub(in crate::screens::control_desk) fn container_tray_insertion_clearance(skin: &Skin) -> f32 {
        XInsertionMark::top_clearance(skin)
    }

    pub(super) fn container_tile_height(window_size: Size) -> f32 {
        let scale = Self::container_tile_scale(window_size);
        CONTAINER_COMPACT_TILE_HEIGHT
            + (CONTAINER_TILE_HEIGHT - CONTAINER_COMPACT_TILE_HEIGHT) * scale
    }

    /// A Trigger slot's cell: its label and face, then any action captions.
    pub(super) fn container_slot_cell_width(skin: &Skin, window_size: Size) -> f32 {
        skin.metrics().space(Self::container_face_size(window_size))
    }

    pub(super) fn container_slot_tile_height(window_size: Size) -> f32 {
        let scale = Self::container_tile_scale(window_size);
        CONTAINER_COMPACT_SLOT_TILE_HEIGHT
            + (CONTAINER_SLOT_TILE_HEIGHT - CONTAINER_COMPACT_SLOT_TILE_HEIGHT) * scale
    }

    pub(super) fn container_tray_row_height(skin: &Skin, window_size: Size) -> f32 {
        Self::container_slot_tile_height(window_size)
            + Self::container_tray_insertion_clearance(skin)
    }

    pub(super) fn container_cell_width(controller: Controller, ctx: &ViewCtx<'_>) -> f32 {
        Self::container_cell_width_at(controller, ctx.skin, ctx.window_size)
    }

    pub(in crate::screens::control_desk) fn container_cell_width_at(
        controller: Controller,
        skin: &Skin,
        window_size: Size,
    ) -> f32 {
        let width = if controller == Controller::Encoder {
            120.0
        } else {
            Self::container_face_size(window_size)
        };
        skin.metrics().space(width)
    }

    /// The horizontal geometry of a tray row at rest: its leading inset and
    /// the gap between two cells.
    pub(in crate::screens::control_desk) fn container_row_geometry(skin: &Skin) -> TrayRowGeometry {
        let gap = skin.metrics().space(CONTAINER_TILE_GAP);
        TrayRowGeometry {
            leading: Self::container_tray_border(skin) + gap,
            gap,
        }
    }

    /// The tray's drawn left edge: the border line of its card, which its
    /// rows start under. The first face sits one tile gap clear of that
    /// line's inner edge.
    pub(in crate::screens::control_desk) fn container_tray_border(skin: &Skin) -> f32 {
        myxstream_widgets::om::chip_edge_width(skin, ChipKind::OverlayPanel)
    }

    pub(in crate::screens::control_desk) fn container_face_size(window_size: Size) -> f32 {
        let scale = Self::container_tile_scale(window_size);
        40.0 + 24.0 * scale
    }

    pub(super) fn workbench_chassis_rect(
        &self,
        kind: DeckHeroKind,
        ctx: &ViewCtx<'_>,
    ) -> Rectangle {
        self.displayed_chassis(kind, ctx.window_size, ctx.layout, ctx.skin)
    }
}

#[cfg(test)]
mod layout_tests;

#[cfg(test)]
mod impl_tests;
