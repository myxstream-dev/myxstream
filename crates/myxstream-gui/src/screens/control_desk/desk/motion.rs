//! Workbench, sidebar and set-up motion methods.

use super::*;

impl ControlDesk {
    pub(in crate::screens::control_desk) fn setup_chrome_alpha(&self) -> f32 {
        match &self.setup_transition {
            Some(SetupTransition {
                route: SetupTransitionRoute::Workbench { glide: true, .. },
                started,
            }) => unit_between(self.now.saturating_duration_since(*started), 280, 560),
            Some(SetupTransition {
                route: SetupTransitionRoute::Chooser { .. },
                started,
            }) => 1.0 - unit_between(self.now.saturating_duration_since(*started), 40, 320),
            _ => 1.0,
        }
    }

    pub(in crate::screens::control_desk) fn refresh_chrome_skin(&mut self, skin: &Skin) {
        self.chrome_opacity.set(self.setup_chrome_alpha());
        self.chrome_skin = self
            .setup_transition
            .as_ref()
            .filter(|transition| {
                matches!(
                    transition.route,
                    SetupTransitionRoute::Workbench { glide: true, .. }
                        | SetupTransitionRoute::Chooser { .. }
                )
            })
            .map(|_| skin.with_paint_opacity(self.setup_chrome_alpha()));
    }

    /// How far the set-up hero's chassis fill has faded from the set-up
    /// black to the device plate (no snaps through set-up). It runs over the set-up column
    /// change from the first live Progress step; reduced motion and every
    /// state without a recorded start are settled.
    pub(in crate::screens::control_desk) fn setup_device_fill_at(&self, now: Instant) -> f32 {
        if self.setup_reduced {
            return 1.0;
        }
        let since = match &self.setup {
            SetupFlow::Progress(progress) => progress.live_since,
            SetupFlow::Ready { live_since, .. } => *live_since,
            SetupFlow::Inactive
            | SetupFlow::Choose(_)
            | SetupFlow::Configure(_)
            | SetupFlow::Error(_) => None,
        };
        since.map_or(1.0, |since| {
            ease_out_cubic(
                now.saturating_duration_since(since).as_secs_f32()
                    / SETUP_COLUMN_CHANGE.as_secs_f32(),
            )
        })
    }

    #[must_use]
    pub fn is_animating(&self, now: Instant) -> bool {
        self.base_is_animating(now) || self.tray_motion_needs_frame(now)
    }

    /// The tray's motions (its open and close, the tiles parting, a new
    /// tile's scale and ring) run until a frame has seen each one end: that
    /// frame settles its progress and removes what it drew. A frame's stamp
    /// can lag the clock, so the clock alone could stop them early.
    pub(in crate::screens::control_desk) fn tray_motion_needs_frame(&self, now: Instant) -> bool {
        self.container_motion.animating
            || self.container_motion.is_animating(now)
            || self.part_motion.animating
            || self.part_motion.animation.is_animating(now)
            || self
                .new_tile_motion
                .as_ref()
                .is_some_and(|motion| !motion.reduced || motion.animation.is_animating(now))
            || (self.container_tray.is_some()
                && (self.action_drag.is_some()
                    || self.control_drag.is_some()
                    || self.container_drag.is_some()))
    }

    pub(in crate::screens::control_desk) fn tray_drag_scroll(
        &self,
        now: Instant,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(stage) = self.container_tray.as_ref() else {
            return Task::none();
        };
        let Some(pointer) = ctx.drag().ghost() else {
            return Task::none();
        };
        let elapsed = now.saturating_duration_since(self.now).as_secs_f32();
        if elapsed <= f32::EPSILON {
            return Task::none();
        }
        let face = ctx
            .skin()
            .metrics()
            .space(Self::container_face_size(ctx.window_size()));
        let gap = ctx.skin().metrics().space(CONTAINER_TILE_GAP);
        let (target, list) = if stage.layout == ContainerTrayLayout::Lists {
            let list = stage.list.unwrap_or(0);
            (format!("containerSwitchScroll-{list}"), Some(list))
        } else {
            ("containerTrayRowScroll".to_owned(), None)
        };
        iced::advanced::widget::operate(TrayEdgeScroll {
            target: iced::widget::Id::from(target),
            pointer,
            edge_zone: face / 2.0 + gap,
            distance: (face + gap) * CONTAINER_DRAG_SCROLL_CELLS_PER_SECOND * elapsed,
            list,
            result: Cell::new(None),
        })
    }

    pub(in crate::screens::control_desk) fn base_is_animating(&self, now: Instant) -> bool {
        self.carousel.is_animating(now)
            || self.setup_transition.is_some()
            || self.setup_device_fill_at(now) < 1.0
            || self.dock_motion.animating
            || (!self.setup_reduced && self.faces.trigger_feedback_animating(now))
            || (!self.setup_reduced
                && matches!(&self.setup, SetupFlow::Choose(_) | SetupFlow::Configure(_)))
            // A chosen deck waits for its turn or the opening chooser;
            // frames run until Configure opens.
            || matches!(&self.setup, SetupFlow::Choose(chooser) if chooser.focus.is_some())
    }

    pub(crate) fn needs_frame(&self, now: Instant) -> bool {
        // The desk draws its fades at its last frame's time. A slow
        // frame leaves that clock behind the wall clock, so frames continue
        // until both have passed every end; gating on the wall clock alone
        // would stop them with the page controls part-faded or hidden.
        let draw_now = now.min(self.now);
        self.base_is_animating(draw_now)
            || self.tray_motion_needs_frame(now)
            || self.page_affordances_started.is_some_and(|started| {
                draw_now.saturating_duration_since(started) < Duration::from_millis(600)
            })
    }

    /// Starts the sidebars' motion when what they show has changed.
    /// Every route into the desk calls it once its work is done, so a door that pins, unpins, opens or closes the
    /// actions panel slides them whatever path it took. A change made with
    /// a tray door follows the deck's glide; any other runs its own curve.
    /// Each change starts where the sidebars are drawn now, so a reversal
    /// never jumps.
    pub(crate) fn sync_sidebars(&mut self, ctx: &RootCtx<'_>) {
        if self.pinned.is_some() && self.dock_pinned.as_deref() != self.pinned.as_ref() {
            // clone: a closing editor keeps drawing the last pin after it is released.
            self.dock_pinned = self.pinned.clone().map(Box::new);
        }
        if self.action_tab != ActionTab::Closed {
            self.dock_tab = self.action_tab;
        }
        let now = ctx.now();
        let reduced = ctx.skin().motion().reduced;
        let to = SidebarPresence::of(self.pinned.is_some(), self.action_tab != ActionTab::Closed);
        // Set-up and the covers replace the workbench: its sidebars go
        // with it, nothing slides.
        if !matches!(self.setup, SetupFlow::Inactive) || self.cover.blocks_input() {
            self.dock_motion = DockMotion::settled(to);
            self.closing_pinned = None;
            self.retain_container_removal_editor = false;
            self.closing_action_tab = None;
            return;
        }
        let tray_door = !reduced
            && self.container_motion.animating
            && self.container_motion.started == Some(now)
            && self.drawn_container_tray().is_some();
        // A tray door taken while a sidebar change is still running (a drop
        // pins the placed control before its echo opens the tray) carries
        // that change on with the deck, from where it is.
        if to == self.dock_motion.to && !(tray_door && self.dock_motion.animating) {
            return;
        }
        let shown = self.dock_motion.to;
        if to.editor > 0.5 {
            self.closing_pinned = None;
            self.retain_container_removal_editor = false;
        } else if shown.editor > 0.5 {
            self.closing_pinned = self.dock_pinned.take();
        }
        if to.panel > 0.5 {
            self.closing_action_tab = None;
        } else if shown.panel > 0.5 {
            self.closing_action_tab = Some(self.dock_tab);
        }
        let from = self.dock_motion.from.mix(
            self.dock_motion.to,
            self.dock_motion.progress_at(now, &self.container_motion),
        );
        let timing = if tray_door {
            DockTiming::Tray {
                open: self.container_motion.open,
                glide_from: tray_stage(self.container_motion.at(now), false).deck_glide,
            }
        } else {
            DockTiming::Own
        };
        let animation = iced::Animation::new(false);
        let animation = if reduced {
            animation.duration(TRAY_REDUCED_MOTION)
        } else {
            animation.easing(Easing::EaseOutCubic).duration(TRAY_MOTION)
        };
        self.dock_motion = DockMotion {
            animation: animation.go(true, now),
            timing,
            animating: true,
            progress: 0.0,
            from,
            to,
        };
    }

    /// Advances the sidebars' motion to `now`. A finished change lets go of
    /// whatever only a leaving sidebar still drew.
    pub(in crate::screens::control_desk) fn tick_sidebars(&mut self, now: Instant) {
        self.dock_motion.progress = self.dock_motion.progress_at(now, &self.container_motion);
        if self.dock_motion.is_animating(now, &self.container_motion) {
            return;
        }
        self.dock_motion = DockMotion::settled(self.dock_motion.to);
        if self.dock_motion.to.editor <= f32::EPSILON {
            self.closing_pinned = None;
            self.retain_container_removal_editor = false;
        }
        if self.dock_motion.to.panel <= f32::EPSILON {
            self.closing_action_tab = None;
        }
    }

    /// Starts the tray's open or close motion.
    /// Call it before the open or close changes the layout: it records
    /// where the deck is settled now, the end the motion leaves.
    pub(in crate::screens::control_desk) fn animate_container_tray(
        &mut self,
        open: bool,
        ctx: &mut RootCtx<'_>,
    ) {
        if self.container_motion.open == open {
            return;
        }
        let anchor = self.settled_chassis_now(ctx);
        let duration = if ctx.skin().motion().reduced {
            TRAY_REDUCED_MOTION
        } else {
            TRAY_MOTION
        };
        let now = ctx.now();
        // A close taken while the deck is still gliding open starts its
        // return from where the deck is drawn. Before the glide starts
        // there is nothing to blend, and the deck and sidebars change at once.
        let returning_from = if open || !self.container_motion.animating {
            None
        } else {
            let glide = tray_stage(self.container_motion.at(now), false).deck_glide;
            self.container_motion
                .anchor
                .filter(|_| glide > f32::EPSILON && glide < 1.0)
                .map(|start| (start, glide))
        };
        self.container_motion.go(open, now, duration);
        self.container_motion.anchor = anchor;
        self.container_motion.returning_from = returning_from;
    }

    /// The shown deck's chassis where it was settled as the current message
    /// arrived: with the tray when the tray motion's end is open, else
    /// without. The editor stays beside this same full-height desk.
    pub(in crate::screens::control_desk) fn settled_chassis_now(
        &self,
        ctx: &mut RootCtx<'_>,
    ) -> Option<Rectangle> {
        let insertion_clearance = Self::container_tray_insertion_clearance(ctx.skin());
        let deck = ctx.deck();
        let kind = deck
            .shown()
            .and_then(|shown| deck.model().device(shown))
            .and_then(Self::setup_kind)?;
        let size = ctx.window_size();
        let tray = if self.container_motion.open {
            self.drawn_tray_layout()
        } else {
            None
        };
        Some(Self::settled_chassis(
            self.place_before,
            kind,
            size,
            ctx.layout(),
            tray,
            insertion_clearance,
        ))
    }

    pub(in crate::screens::control_desk) fn update_part_motion(
        &mut self,
        target: Option<String>,
        ctx: &RootCtx<'_>,
    ) {
        if target == self.part_motion.target {
            return;
        }
        let duration = ctx.skin().motion().duration(80);
        if duration == 0 {
            self.part_motion.target = target;
            self.part_motion.animation = iced::Animation::new(self.part_motion.target.is_some());
            self.part_motion.progress = f32::from(self.part_motion.target.is_some());
            self.part_motion.animating = false;
            return;
        }
        if let Some(target) = target {
            self.part_motion.target = Some(target);
            self.part_motion.animation = iced::Animation::new(false)
                .easing(Easing::EaseOutCubic)
                .duration(Duration::from_millis(duration))
                .go(true, ctx.now());
        } else {
            self.part_motion.animation = self
                .part_motion
                .animation
                // clone: the closing animation starts from the current sampled endpoints.
                .clone()
                .easing(Easing::EaseInCubic)
                .duration(Duration::from_millis(duration))
                .go(false, ctx.now());
        }
        self.part_motion.animating = true;
    }

    pub(in crate::screens::control_desk) fn animate_new_container_tile(
        &mut self,
        index: usize,
        ctx: &mut RootCtx<'_>,
    ) {
        let reduced = ctx.skin().motion().reduced;
        let animation = if reduced {
            iced::Animation::new(true)
        } else {
            iced::Animation::new(false)
                .easing(Easing::EaseOutCubic)
                .duration(Duration::from_millis(120))
                .go(true, ctx.now())
        };
        self.new_tile_motion = Some(NewTileMotion {
            index,
            animation,
            progress: if reduced { 1.0 } else { 0.0 },
            started: ctx.now(),
            reduced,
        });
        ctx.schedule_control(
            ctx.now() + Duration::from_millis(600),
            ControlTimer::NewTileRing,
        );
    }

    /// Set-up owns the whole body. Remove every workbench-only interaction
    /// surface before changing its flow so no editor, selection, or select
    /// overlay can survive behind the stage.
    pub(in crate::screens::control_desk) fn prepare_setup_entry(&mut self, ctx: &mut RootCtx<'_>) {
        self.close_select(false, ctx);
        self.close_edit_menu(ctx);
        self.pinned = None;
        self.action_tab = ActionTab::Closed;
        self.selection = Selection::Key(0);
        self.selection_active = false;
    }

    /// Not now's enabled state: a connected, prepared workbench deck exists
    /// to return to. Escape in the chooser uses the same gate.
    pub(in crate::screens::control_desk) fn setup_not_now_available(
        devices: &[myxstream_ipc::dto::deck::device::DeviceState],
    ) -> bool {
        devices.iter().any(|device| {
            let parts = device.parts();
            parts.connected && parts.prepared && Self::setup_kind(device).is_some()
        })
    }

    pub(in crate::screens::control_desk) fn prepared_shown_device(
        deck: &DeckLinkState,
    ) -> Option<DeviceId> {
        deck.shown()
            .filter(|shown| {
                deck.model()
                    .device(shown)
                    .is_some_and(|device| device.parts().prepared)
            })
            .cloned()
    }

    /// Restore the workbench's single selection invariant on every route
    /// out of set-up. The reset-aware clamp owns the Key 1 preference.
    pub(in crate::screens::control_desk) fn restore_workbench_selection(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) {
        self.setup_entry_focus_pending = false;
        let (keys, dials) = {
            let deck = ctx.deck();
            deck.shown()
                .and_then(|shown| deck.model().device(shown))
                .map_or((0, 0), |device| {
                    let capabilities = device.parts().capabilities;
                    (
                        usize::try_from(capabilities.key_count.get()).unwrap_or(usize::MAX),
                        usize::try_from(capabilities.dial_count.get()).unwrap_or(usize::MAX),
                    )
                })
        };
        self.pinned = None;
        self.action_tab = ActionTab::Closed;
        self.clamp_selection(keys, dials, false, true);
        self.selection_active = true;
    }

    /// The deck place's inputs now.
    pub(in crate::screens::control_desk) fn place_inputs(
        &self,
        _window_size: Size,
    ) -> DeckPlaceInputs {
        // A tray's anchor interpolation already owns the deck's 160-600 ms
        // journey. Reserve the settled sidebar width throughout that run;
        // applying the sidebars' presence to this width as well would ease
        // the deck twice and break the motion's exact positions. The sidebars
        // themselves are drawn at `drawn_sidebars`.
        let presence = if !self.setup_reduced
            && self.container_motion.animating
            && self.drawn_container_tray().is_some()
        {
            SidebarPresence::of(true, true)
        } else {
            self.layout_sidebars()
        };
        let reach = if self.setup_reduced {
            presence.editor.max(presence.panel)
        } else {
            let motion = &self.dock_motion;
            let reach = |presence: SidebarPresence| presence.editor.max(presence.panel);
            reach(motion.from) + (reach(motion.to) - reach(motion.from)) * motion.progress
        };
        DeckPlaceInputs {
            pinned: self.pinned.is_some() || self.closing_pinned.is_some(),
            action_tab: self.drawn_action_tab(),
            presence,
            reach,
        }
    }

    pub(in crate::screens::control_desk) fn drawn_action_tab(&self) -> ActionTab {
        if self.action_tab == ActionTab::Closed {
            self.closing_action_tab.unwrap_or(ActionTab::Closed)
        } else {
            self.action_tab
        }
    }

    /// How much room the canvas leaves the sidebars. Reduced motion keeps
    /// every drawn sidebar at its end place while it cross-fades.
    pub(in crate::screens::control_desk) fn layout_sidebars(&self) -> SidebarPresence {
        if self.setup_reduced {
            SidebarPresence::of(
                self.pinned.is_some() || self.closing_pinned.is_some(),
                self.drawn_action_tab() != ActionTab::Closed,
            )
        } else {
            self.dock_motion.presence()
        }
    }

    /// How far in the editor and the panel are drawn.
    /// While the editor slides over the panel or off it, the panel
    /// stays in its place.
    pub(in crate::screens::control_desk) fn drawn_sidebars(&self) -> SidebarPresence {
        let mut drawn = self.layout_sidebars();
        if !self.setup_reduced && self.dock_motion.swaps() {
            drawn.panel = 1.0;
        }
        drawn
    }

    /// Reduced motion keeps each sidebar at its end position and
    /// cross-fades it over the 150 ms transition.
    pub(in crate::screens::control_desk) fn sidebar_opacities(&self) -> SidebarPresence {
        if self.setup_reduced {
            self.dock_motion.presence()
        } else {
            SidebarPresence::of(true, true)
        }
    }

    pub(in crate::screens::control_desk) fn refresh_sidebar_skin(&mut self, skin: &Skin) {
        let opacity = self.sidebar_opacities();
        let faded = |alpha: f32| {
            self.setup_reduced
                .then(|| Box::new(skin.with_paint_opacity(skin.paint_opacity() * alpha)))
        };
        self.sidebar_skin = faded(opacity.panel);
        self.editor_skin = faded(opacity.editor);
    }

    /// Settles what a route into the desk changed: a tray left without an
    /// editor or the mutually exclusive actions panel closes, as the
    /// editor's own Close would; then the sidebars.
    pub(crate) fn settle_sidebars(&mut self, ctx: &mut RootCtx<'_>) {
        if self.container_tray.is_some()
            && self.pinned.is_none()
            && self.action_tab == ActionTab::Closed
        {
            self.close_container_tray_with_line(ctx);
        }
        self.sync_sidebars(ctx);
        if std::mem::take(&mut self.promote_container_removal_close) {
            self.retain_container_removal_editor = self.editor_closing();
        }
        self.refresh_sidebar_skin(ctx.skin());
    }

    /// The actions panel's skin: faded while it cross-fades.
    pub(crate) fn sidebar_skin<'a>(&'a self, fallback: &'a Skin) -> &'a Skin {
        if self.action_tab != ActionTab::Closed || self.closing_action_tab.is_some() {
            self.sidebar_skin.as_deref().unwrap_or(fallback)
        } else {
            fallback
        }
    }

    /// The editor column's skin: faded while it cross-fades.
    pub(crate) fn editor_sidebar_skin<'a>(&'a self, fallback: &'a Skin) -> &'a Skin {
        if self.pinned.is_some() || self.closing_pinned.is_some() {
            self.editor_skin.as_deref().unwrap_or(fallback)
        } else {
            fallback
        }
    }

    /// The settled actions column is 340 px at 1400 and reaches 400 px at
    /// 1600; its rail remains 44 px.
    #[must_use]
    pub(crate) fn workbench_panel_width_for(&self, window_width: f32) -> f32 {
        Self::panel_width_with(
            self.place_inputs(Size::new(window_width, f32::INFINITY)),
            window_width,
        )
    }

    pub(crate) fn settled_panel_width_for(&self, window_width: f32) -> f32 {
        Self::panel_width_with(
            DeckPlaceInputs {
                pinned: self.pinned.is_some() || self.closing_pinned.is_some(),
                action_tab: self.drawn_action_tab(),
                presence: SidebarPresence::of(true, true),
                reach: 1.0,
            },
            window_width,
        )
    }

    pub(crate) const fn editor_is_sliding(&self) -> bool {
        self.dock_motion.animating && !self.setup_reduced
    }

    /// How far left of the window's right edge the docked editor's left
    /// edge is drawn: the editor slides in from that edge against the
    /// actions column as that column is drawn. Reduced motion draws it at
    /// its end place: beside the column it will have, or, leaving, beside
    /// the one it had.
    pub(crate) fn editor_left_inset(&self, window_width: f32) -> f32 {
        let editor = crate::screens::control_editor::side_editor_width(window_width);
        let column = |panel: f32| {
            Self::panel_width_with(
                DeckPlaceInputs {
                    pinned: true,
                    action_tab: self.drawn_action_tab(),
                    presence: SidebarPresence { editor: 1.0, panel },
                    reach: 1.0,
                },
                window_width,
            )
        };
        if self.setup_reduced {
            let motion = &self.dock_motion;
            let panel = if motion.to.editor > 0.5 {
                motion.to.panel
            } else {
                motion.from.panel
            };
            return editor + column(panel);
        }
        let presence = self.dock_motion.presence();
        presence.editor * (editor + column(presence.panel))
    }

    pub(in crate::screens::control_desk) fn panel_width_with(
        inputs: DeckPlaceInputs,
        window_width: f32,
    ) -> f32 {
        let rail = Self::actions_rail_width(window_width);
        if inputs.action_tab == ActionTab::Closed {
            return rail;
        }
        let progress = inputs.presence.panel.clamp(0.0, 1.0);
        if window_width < 1_400.0 {
            return rail + (ACTIONS_PANEL_WIDTH - rail) * progress;
        }
        let settled = ACTIONS_PANEL_MIN_WIDTH
            + (ACTIONS_PANEL_WIDTH - ACTIONS_PANEL_MIN_WIDTH)
                * ((window_width - 1_400.0) / 200.0).clamp(0.0, 1.0);
        rail + (settled - rail) * progress
    }

    pub(in crate::screens::control_desk) const fn actions_rail_width(_window_width: f32) -> f32 {
        WIDE_ACTIONS_RAIL_WIDTH
    }

    pub(in crate::screens::control_desk) fn setup_transition_duration(
        &self,
        route: &SetupTransitionRoute,
    ) -> Duration {
        match route {
            SetupTransitionRoute::Enter { .. } | SetupTransitionRoute::Back { .. } => {
                if self.setup_reduced {
                    SETUP_ENTER_REDUCED
                } else {
                    SETUP_ENTER
                }
            }
            SetupTransitionRoute::Column => SETUP_COLUMN_CHANGE,
            SetupTransitionRoute::Workbench { .. } | SetupTransitionRoute::Chooser { .. }
                if self.setup_reduced =>
            {
                Duration::ZERO
            }
            SetupTransitionRoute::Workbench { .. }
            | SetupTransitionRoute::Chooser { .. }
            | SetupTransitionRoute::Next { .. } => SETUP_EXIT,
        }
    }

    pub(in crate::screens::control_desk) fn setup_not_now_visibility_at(
        &self,
        now: Instant,
    ) -> f32 {
        if self.setup_reduced {
            return self.setup_not_now_to;
        }
        let fraction = now
            .saturating_duration_since(self.setup_not_now_changed_at)
            .as_secs_f32()
            / SETUP_COLUMN_CHANGE.as_secs_f32();
        self.setup_not_now_from
            + (self.setup_not_now_to - self.setup_not_now_from)
                * ease_out_cubic(fraction.clamp(0.0, 1.0))
    }

    pub(in crate::screens::control_desk) fn setup_not_now_visibility(&self) -> f32 {
        self.setup_not_now_visibility_at(self.now)
    }

    pub(in crate::screens::control_desk) fn update_setup_not_now_visibility(
        &mut self,
        available: bool,
        now: Instant,
    ) {
        let target = f32::from(u8::from(available));
        if (self.setup_not_now_to - target).abs() <= f32::EPSILON {
            return;
        }
        let current = self.setup_not_now_visibility_at(now);
        self.setup_not_now_from = if self.setup_reduced { target } else { current };
        self.setup_not_now_to = target;
        self.setup_not_now_changed_at = now;
    }
}

#[cfg(test)]
mod impl_tests;
