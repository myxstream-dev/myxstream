//! Virtual-deck input, dragging and persisted movement.

use super::{
    Action, Button, DRAG_THRESHOLD, Drag, Grab, KeyChange, Model, PendingPlace, PendingPosition,
    Place, Placement, Position, SurfaceSettings, clip_to_outputs, panel_rect, snap_to_edge,
};

impl Model {
    /// The request a toggle sends before it hides. A deck that is stored
    /// visible but not drawn, because its output shows another workspace,
    /// moves to where the user is: the focused output and the workspace it
    /// shows, or the deck's own output when the
    /// desktop reports no focus. A deck waiting for its monitor moves to the
    /// focused output too; a
    /// docked one stores no workspace, and without a focus report nothing
    /// changes. That output and workspace become its stored
    /// place; the returned actions write it and re-create the surface there.
    /// `None` when the deck is drawn or stored hidden: nothing changes, and
    /// the toggle hides or shows as usual.
    pub fn show_here(&mut self) -> Option<Vec<Action>> {
        let device = self.device.as_ref()?;
        if !device.surface.visible || (self.visible() && !self.places.waiting) {
            return None;
        }
        let workspaces = self.workspaces.as_ref()?;
        let focused = self
            .places
            .focused
            .as_deref()
            .filter(|focused| workspaces.contains_key(*focused));
        // A deck waiting for its monitor can only go where the user is; one
        // off its workspace falls back to its own output.
        let monitor = if self.places.waiting {
            focused?
        } else {
            focused.or_else(|| self.place_output(&device.surface))?
        }
        .to_owned();
        let workspace = if device.surface.placement == Placement::Floating {
            // clone: the stored place keeps the workspace after the output moves on.
            Some(workspaces.get(&monitor)?.clone())
        } else {
            None
        };
        let place = Place { monitor, workspace };
        self.write_place(&place, true, false)?;
        Some(vec![Action::PersistPlace(place), Action::Reconfigure])
    }

    /// Applies `place` locally and records it as a write in flight, so the
    /// surface shows it at once. An adopted monitor is the output
    /// the surface already entered, which a record without a monitor targets
    /// anyway, so it is left unapplied (`apply_monitor` false) until the store
    /// echoes it.
    pub(super) fn write_place(
        &mut self,
        place: &Place,
        apply_monitor: bool,
        adopted: bool,
    ) -> Option<()> {
        let device = self.device.as_mut()?;
        let previous = (
            // clone: the pending write keeps the place it replaces.
            device.surface.monitor.clone(),
            // clone: the pending write keeps the place it replaces.
            device.surface.workspace.clone(),
        );
        if apply_monitor {
            device.surface.monitor.clone_from(&place.monitor);
        }
        if let Some(workspace) = &place.workspace {
            device.surface.workspace.clone_from(workspace);
        }
        let written = (
            // clone: the pending write keeps the place the store will echo.
            place.monitor.clone(),
            // clone: the pending write keeps the place the store will echo.
            device.surface.workspace.clone(),
        );
        self.places.pending = Some(PendingPlace {
            // clone: model state keeps the place until the store echoes it.
            place: place.clone(),
            written,
            previous,
            adopted,
        });
        Some(())
    }

    /// The output a stored place names: the stored monitor or, in a record
    /// that names none, the output the surface entered.
    fn place_output<'a>(&'a self, surface: &'a SurfaceSettings) -> Option<&'a str> {
        if surface.monitor.is_empty() {
            self.entered_output.as_deref()
        } else {
            Some(surface.monitor.as_str())
        }
    }

    /// Whether `surface` is drawn on what its output shows now: a floating deck only while its output shows its
    /// stored workspace. True for a docked deck, for a floating one that
    /// stores no workspace, and while the desktop cannot say which
    /// workspace the output shows.
    pub(super) fn on_workspace(&self, surface: &SurfaceSettings) -> bool {
        if surface.placement != Placement::Floating || surface.workspace.is_empty() {
            return true;
        }
        let (Some(output), Some(workspaces)) = (self.place_output(surface), &self.workspaces)
        else {
            return true;
        };
        workspaces
            .get(output)
            .is_none_or(|shown| *shown == surface.workspace)
    }

    /// The output name the shell creates the surface on: the stored monitor
    /// or, in a record that names none, the output the surface last
    /// entered, so a surface shown again when its workspace returns comes
    /// back to the same output. Empty lets the compositor choose.
    #[must_use]
    pub fn target_output(&self) -> &str {
        self.device
            .as_ref()
            .and_then(|device| self.place_output(&device.surface))
            .unwrap_or("")
    }

    pub(super) fn queue_inputs(&mut self, inputs: Vec<KeyChange>) -> Vec<Action> {
        if inputs.is_empty() {
            return Vec::new();
        }
        if !self.connected {
            self.clear_input();
            return vec![Action::Repaint];
        }
        self.pending_inputs.extend(inputs);
        let mut actions = vec![Action::Repaint];
        if !self.flush_scheduled {
            self.flush_scheduled = true;
            actions.push(Action::ScheduleInputFlush);
        }
        actions
    }

    pub(super) fn update_hover(&mut self, x: f64, y: f64) -> Vec<Action> {
        let hover = self.hit_test(x, y);
        if self.input.hover == hover {
            Vec::new()
        } else {
            self.input.hover = hover;
            vec![Action::Repaint]
        }
    }

    pub(super) fn pointer_pressed(&mut self, button: Button, x: f64, y: f64) -> Vec<Action> {
        if self.drag.is_some() {
            // No press has a key action while a move is active.
            return Vec::new();
        }
        if self.can_start_drag(Grab::Pointer(button), x, y) {
            self.start_drag(Grab::Pointer(button), x, y);
            return Vec::new();
        }
        if button == Button::Left {
            return self.hit_test(x, y).map_or_else(Vec::new, |index| {
                let inputs = self.input.press_pointer(index);
                self.queue_inputs(inputs)
            });
        }
        Vec::new()
    }

    pub(super) fn pointer_released(&mut self, button: Button) -> Vec<Action> {
        if matches!(self.drag, Some(Drag { origin: Grab::Pointer(held), .. }) if held == button) {
            return self.finish_drag();
        }
        if button == Button::Left {
            let inputs = self.input.release_pointer();
            return self.queue_inputs(inputs);
        }
        Vec::new()
    }

    pub(super) fn finger_released(&mut self, id: i32) -> Vec<Action> {
        if matches!(self.drag, Some(Drag { origin: Grab::Finger(held), .. }) if held == id) {
            return self.finish_drag();
        }
        let inputs = self.input.release_finger(id);
        self.queue_inputs(inputs)
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "finite local Wayland coordinates are tested against the bounded panel"
    )]
    pub(super) fn can_start_drag(&self, origin: Grab, x: f64, y: f64) -> bool {
        if self.drag.is_some()
            || !x.is_finite()
            || !y.is_finite()
            || self
                .geometry()
                .is_none_or(|geometry| geometry.placement != Placement::Floating)
        {
            return false;
        }
        match origin {
            Grab::Pointer(Button::Right) => self
                .geometry()
                .is_some_and(|geometry| panel_rect(&geometry).contains(x as f32, y as f32)),
            Grab::Pointer(Button::Left) | Grab::Finger(_) => self
                .handle_rect()
                .is_some_and(|rect| rect.contains(x as f32, y as f32)),
        }
    }

    pub(super) fn start_drag(&mut self, origin: Grab, x: f64, y: f64) {
        let (Some(geometry), Some(device)) = (self.geometry(), &self.device) else {
            return;
        };
        self.input.hover = None;
        self.drag = Some(Drag {
            origin,
            grab_local: (x, y),
            start_xy: (device.surface.x, device.surface.y),
            // The surface sits at the possibly clamped geometry position.
            applied_xy: (geometry.x, geometry.y),
            press_xy: (geometry.x, geometry.y),
            relative: None,
            press_pointer: self
                .entered_output
                .as_ref()
                .and_then(|name| self.outputs.get(name))
                .map(|output| {
                    (
                        f64::from(output.x) + f64::from(geometry.x) + x,
                        f64::from(output.y) + f64::from(geometry.y) + y,
                    )
                }),
            moved: false,
        });
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "finite pointer travel is clamped to the bounded output before persistence"
    )]
    pub(super) fn move_drag(&mut self, x: f64, y: f64) -> Vec<Action> {
        if !x.is_finite() || !y.is_finite() {
            return Vec::new();
        }
        let Some(mut drag) = self.drag else {
            return Vec::new();
        };
        let delta = (x - drag.grab_local.0, y - drag.grab_local.1);
        if !drag.moved && delta.0.hypot(delta.1) < DRAG_THRESHOLD {
            return Vec::new();
        }
        drag.moved = true;
        self.drag = Some(drag);
        // Residual form: local coordinates are relative to the last margin
        // the compositor confirmed, not to the latest target.
        let base = drag.applied_xy;
        self.move_to(
            base.0.saturating_add(delta.0.round() as i32),
            base.1.saturating_add(delta.1.round() as i32),
        )
    }

    /// A pointer move follows the relative motion
    /// accumulated since the press, from the panel's position at the press.
    /// Relative motion does not depend on where the compositor draws the
    /// surface, so an animated surface cannot make the panel overshoot, and
    /// the order of relative and absolute events does not matter: the first
    /// relative event replaces whatever absolute motion moved the panel.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "finite pointer travel is clamped to the bounded output before persistence"
    )]
    pub(super) fn move_relative(&mut self, dx: f64, dy: f64) -> Vec<Action> {
        if !dx.is_finite() || !dy.is_finite() {
            return Vec::new();
        }
        let Some(
            mut drag @ Drag {
                origin: Grab::Pointer(_),
                ..
            },
        ) = self.drag
        else {
            return Vec::new();
        };
        let (travel_x, travel_y) = drag.relative.unwrap_or((0.0, 0.0));
        let mut travel = (travel_x + dx, travel_y + dy);
        if let Some(press) = drag.press_pointer {
            // The compositor keeps the pointer inside its outputs, so past
            // an outer edge the travel stops where the pointer stops.
            let pointer = clip_to_outputs(
                self.outputs.values(),
                (press.0 + travel.0, press.1 + travel.1),
            );
            travel = (pointer.0 - press.0, pointer.1 - press.1);
        }
        drag.relative = Some(travel);
        if !drag.moved && travel.0.hypot(travel.1) < DRAG_THRESHOLD {
            self.drag = Some(drag);
            return Vec::new();
        }
        drag.moved = true;
        self.drag = Some(drag);
        self.move_to(
            drag.press_xy.0.saturating_add(travel.0.round() as i32),
            drag.press_xy.1.saturating_add(travel.1.round() as i32),
        )
    }

    /// Moves the panel to `x`, `y`, clamped into the output and snapped to
    /// its edges.
    fn move_to(&mut self, x: i32, y: i32) -> Vec<Action> {
        let Some(geometry) = self.geometry() else {
            return Vec::new();
        };
        let (max_x, max_y) = self.position_bounds(&geometry);
        let x = snap_to_edge(x, max_x);
        let y = snap_to_edge(y, max_y);
        let Some(device) = &mut self.device else {
            return Vec::new();
        };
        if (device.surface.x, device.surface.y) == (x, y) {
            return Vec::new();
        }
        device.surface.x = x;
        device.surface.y = y;
        vec![Action::MoveSurface]
    }

    pub(super) fn finish_drag(&mut self) -> Vec<Action> {
        let Some(drag) = self.drag.take() else {
            return Vec::new();
        };
        if !drag.moved {
            return self.retry_failed_position();
        }
        let Some(device) = &self.device else {
            return Vec::new();
        };
        // While an adopted monitor is still being written the store names
        // none, so the release names the output too.
        let stored_monitor_empty = self.places.pending.as_ref().map_or_else(
            || device.surface.monitor.is_empty(),
            |pending| pending.previous.0.is_empty(),
        );
        let monitor = if stored_monitor_empty {
            // clone: the pending write owns the compositor output name.
            self.entered_output.clone()
        } else {
            None
        };
        let position = Position {
            x: device.surface.x,
            y: device.surface.y,
            monitor,
        };
        self.pending_position = Some(PendingPosition {
            // clone: model state retains the position until the asynchronous acknowledgement.
            position: position.clone(),
            in_flight: true,
        });
        vec![Action::PersistPosition(position)]
    }

    /// Re-sends a pending position whose write failed; an in-flight write is
    /// left alone so one release never produces two writes.
    pub(super) fn retry_failed_position(&mut self) -> Vec<Action> {
        match &mut self.pending_position {
            Some(pending) if !pending.in_flight => {
                pending.in_flight = true;
                // clone: the pending value stays in the model until this retry is acknowledged.
                vec![Action::PersistPosition(pending.position.clone())]
            }
            _ => Vec::new(),
        }
    }

    /// Ends a move without a write and returns the panel to where it began.
    /// Returns whether the local position changed.
    pub(super) fn drop_drag(&mut self) -> bool {
        let (Some(drag), Some(device)) = (self.drag.take(), self.device.as_mut()) else {
            return false;
        };
        let moved = (device.surface.x, device.surface.y) != drag.start_xy;
        (device.surface.x, device.surface.y) = drag.start_xy;
        moved
    }

    pub(super) fn flush_inputs(&mut self) -> Vec<Action> {
        self.flush_scheduled = false;
        if self.pending_inputs.is_empty() {
            return Vec::new();
        }
        let inputs = std::mem::take(&mut self.pending_inputs);
        self.device.as_ref().map_or_else(Vec::new, |device| {
            vec![Action::SendInputs {
                generation: device.generation,
                inputs,
            }]
        })
    }

    pub(super) fn clear_input(&mut self) {
        let _ = self.input.release_all();
        self.input.hover = None;
        self.pending_inputs.clear();
        self.flush_scheduled = false;
    }

    pub(super) fn release_actions(&mut self) -> Vec<Action> {
        let mut inputs = std::mem::take(&mut self.pending_inputs);
        self.flush_scheduled = false;
        inputs.extend(self.input.release_all());
        self.input.hover = None;
        if inputs.is_empty() {
            return Vec::new();
        }
        self.device.as_ref().map_or_else(Vec::new, |device| {
            vec![Action::SendInputs {
                generation: device.generation,
                inputs,
            }]
        })
    }
}
