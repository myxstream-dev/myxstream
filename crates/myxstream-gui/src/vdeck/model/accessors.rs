//! Virtual-deck geometry, presentation and input-state accessors.

use super::{
    Arc, Duration, FrameSource, MAX_SURFACE_COORDINATE, Model, Palette, Placement, Rect, Rgba,
    SurfaceGeometry, VirtualFace, handle_height, key_rect, panel_rect,
};

impl Model {
    /// The surface geometry. Once the output is known the panel's key size
    /// fits it, and a floating panel is clamped into it; both
    /// are local, and the stored key size and position are not rewritten.
    #[must_use]
    pub fn geometry(&self) -> Option<SurfaceGeometry> {
        let device = self.device.as_ref()?;
        let mut geometry = if self.output_known {
            device.surface.fitted_geometry(
                device.columns,
                device.rows,
                device.face_width,
                device.face_height,
                self.viewport,
            )
        } else {
            device.surface.geometry(
                device.columns,
                device.rows,
                device.face_width,
                device.face_height,
            )
        };
        if self.output_known && geometry.placement == Placement::Floating {
            let (max_x, max_y) = self.position_bounds(&geometry);
            geometry.x = geometry.x.clamp(0, max_x);
            geometry.y = geometry.y.clamp(0, max_y);
        }
        Some(geometry)
    }

    /// The largest top-left position that keeps the whole panel inside the
    /// output's logical rectangle.
    pub(super) fn position_bounds(&self, geometry: &SurfaceGeometry) -> (i32, i32) {
        let bound = |output: u32, panel: u32| {
            i32::try_from(output.saturating_sub(panel))
                .unwrap_or(MAX_SURFACE_COORDINATE)
                .min(MAX_SURFACE_COORDINATE)
        };
        (
            bound(self.viewport.width, geometry.panel.width),
            bound(self.viewport.height, geometry.panel.height),
        )
    }

    /// Whether the surface is shown: stored visible and, when floating, on
    /// its stored workspace.
    #[must_use]
    pub fn visible(&self) -> bool {
        self.device
            .as_ref()
            .is_some_and(|device| device.surface.visible && self.on_workspace(&device.surface))
    }

    #[must_use]
    pub const fn connected(&self) -> bool {
        self.connected
    }

    /// An unprepared deck draws the local wash once deckd's lease names its
    /// slot, unless deckd publishes the set-up preview.
    #[must_use]
    pub fn is_washing(&self) -> bool {
        self.faces_source != FrameSource::SetupPreview && self.wash_clock_running()
    }

    /// Whether the shown faces are deckd's set-up preview tiles,
    /// which the surface draws as plain keys.
    #[must_use]
    pub fn shows_setup_preview(&self) -> bool {
        self.faces_source == FrameSource::SetupPreview
    }

    /// How long the shell's event loop may wait before its next wash tick:
    /// one wash step while the curve runs, else unbounded. The shell sends
    /// every elapsed step as [`Event::WashTick`]; this and that arm decide
    /// when the next step is due.
    #[must_use]
    pub fn wash_timeout(&self) -> Option<Duration> {
        self.wash_clock_running()
            .then_some(myxstream_core::pulse::WASH_STEP)
    }

    /// Whether the shared wash curve runs: the deck is unprepared and its
    /// lease names a slot. It runs while a set-up preview hides the wash, so
    /// the wash returns in phase with deckd's curve.
    #[must_use]
    pub fn wash_clock_running(&self) -> bool {
        self.device
            .as_ref()
            .is_some_and(|device| !device.prepared && device.wash_slot.is_some())
    }

    #[must_use]
    pub fn palette(&self) -> Palette {
        self.palette
    }

    #[must_use]
    pub fn panel_alpha(&self) -> f32 {
        self.device.as_ref().map_or(1.0, |device| {
            f32::from(device.surface.opacity.clamp(20, 100)) / 100.0
        })
    }

    #[must_use]
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "wash strength is bounded to 0.72..=1.0 and RGB channels to 0..=255"
    )]
    pub fn wash_colour(&self) -> Option<Rgba> {
        if !self.is_washing() {
            return None;
        }
        let slot = self.device.as_ref()?.wash_slot?;
        let colour = self.palette.washes.get(usize::from(slot % 4)).copied()?;
        let strength = myxstream_core::pulse::wash_strength(self.wash_elapsed);
        Some(Rgba {
            red: (f32::from(colour.red) * strength).round() as u8,
            green: (f32::from(colour.green) * strength).round() as u8,
            blue: (f32::from(colour.blue) * strength).round() as u8,
            alpha: colour.alpha,
        })
    }

    #[must_use]
    pub fn columns(&self) -> usize {
        self.device.as_ref().map_or(0, |device| device.columns)
    }

    #[must_use]
    pub fn rows(&self) -> usize {
        self.device.as_ref().map_or(0, |device| device.rows)
    }

    #[must_use]
    pub fn faces(&self) -> &[Option<Arc<VirtualFace>>] {
        &self.faces
    }

    #[must_use]
    pub fn hovered(&self) -> Option<usize> {
        self.input.hover
    }

    #[must_use]
    pub fn is_pressed(&self, index: usize) -> bool {
        self.input.is_pressed(index)
    }

    #[must_use]
    pub fn key_rect(&self, index: usize) -> Option<Rect> {
        let geometry = self.geometry()?;
        key_rect(&geometry, index, self.columns())
    }

    #[must_use]
    pub fn handle_rect(&self) -> Option<Rect> {
        let geometry = self.geometry()?;
        (geometry.placement == Placement::Floating).then(|| {
            let panel = panel_rect(&geometry);
            Rect {
                x: panel.x,
                y: panel.y,
                width: panel.width,
                height: handle_height(geometry.key_size),
            }
        })
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "Wayland logical coordinates are bounded by the configured surface"
    )]
    pub(super) fn hit_test(&self, x: f64, y: f64) -> Option<usize> {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        let geometry = self.geometry()?;
        (0..self.columns().saturating_mul(self.rows())).find(|index| {
            key_rect(&geometry, *index, self.columns())
                .is_some_and(|rect| rect.contains(x as f32, y as f32))
        })
    }
}
