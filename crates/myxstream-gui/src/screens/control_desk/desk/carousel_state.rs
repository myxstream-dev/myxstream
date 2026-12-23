//! Carousel state, readiness and raster inspection methods.

use super::*;

impl ControlDesk {
    /// Instrument-only capture blockers owned by the Control Desk.
    #[cfg(feature = "instrument")]
    pub(crate) fn capture_pending(&self, now: Instant) -> (usize, usize, usize) {
        let animations = usize::from(self.carousel.is_animating(now) || self.dock_motion.animating);
        // Mid-flight captures are evidence, not settled shots. An in-flight
        // raster batch must therefore remain observable frame by frame.
        let replies = usize::from(self.busy) + usize::from(self.submitted);
        let queued = usize::from(self.pending_navigation.is_some())
            + usize::from(self.navigation_after_commit.is_some())
            + usize::from(self.pending_assign.is_some())
            + usize::from(self.pending_live_page.is_some())
            + usize::from(self.pending_live_profile.is_some())
            + usize::from(self.editor_status.awaiting_echo);
        (animations, replies, queued)
    }

    /// The cover state (`Hidden` in the workbench).
    #[must_use]
    pub const fn cover(&self) -> Cover {
        self.cover
    }

    /// The canvas selection.
    #[must_use]
    pub const fn selection(&self) -> Selection {
        self.selection
    }

    #[must_use]
    pub const fn selection_active(&self) -> bool {
        self.selection_active
    }

    /// The actions dock (rail or open tab).
    #[must_use]
    pub const fn action_tab(&self) -> ActionTab {
        self.action_tab
    }

    /// The open Control Desk dialog.
    #[must_use]
    pub fn dialog(&self) -> Option<Dialog> {
        self.dialog.as_ref().map(|(dialog, _)| *dialog)
    }

    /// Whether the compact device drawer is open.
    #[must_use]
    pub const fn drawer_open(&self) -> bool {
        self.device_drawer_open
    }

    /// The page the carousel has settled on.
    #[must_use]
    pub fn settled_page(&self) -> &str {
        self.carousel.state().settled.as_str()
    }

    pub(in crate::screens::control_desk) fn face_ready_on(
        &self,
        page: &str,
        projection: &Projection<'_>,
    ) -> bool {
        let status = self.faces.status(page, projection.drawn);
        #[cfg(feature = "instrument")]
        tracing::trace!(
            target: "myxstream::instrument::carousel",
            held = status.held,
            complete = status.complete,
            latched = status.latched,
            accepted_by = status.accepted_by.as_str(),
            carried = self.faces.carried_count(page),
            unresolved = self.carousel_raster_unresolved(page),
            "face_ready"
        );
        projection.page.id.as_str() == page && status.latched
    }

    pub(in crate::screens::control_desk) fn update_face_readiness(
        &mut self,
        table_arrived: bool,
        ctx: &mut RootCtx<'_>,
    ) {
        let page = self.settled_page().to_owned();
        let drawn = {
            let link = ctx.deck();
            link.shown()
                .and_then(|shown| link.model().device(shown))
                .map(|device| DrawnSlots::from_capabilities(device.parts().capabilities))
        };
        let Some(drawn) = drawn else {
            return;
        };
        match self.faces.evaluate(&page, drawn, self.now, table_arrived) {
            DeadlineChange::Arm(at) => ctx.schedule_control(at, ControlTimer::FaceReady),
            DeadlineChange::Cancel => ctx.cancel_control(ControlTimer::FaceReady),
            DeadlineChange::None => {}
        }
        // An arrival can start a carry bound before any
        // table (`FaceCache::show_page`); its expiry needs its wake-up too.
        self.arm_carry_expiry(ctx);
    }

    /// The text-fallback slots of `page`'s live raster; `None` without a
    /// live raster.
    #[cfg(any(test, feature = "instrument"))]
    pub(crate) fn carousel_raster_unresolved(&self, page: &str) -> Option<u8> {
        self.carousel_rasters
            .get(page)
            .and_then(|raster| match raster.source() {
                RasterSource::Live { unresolved, .. } => Some(*unresolved),
                RasterSource::Authoring => None,
            })
    }
}

#[cfg(test)]
mod impl_tests;
