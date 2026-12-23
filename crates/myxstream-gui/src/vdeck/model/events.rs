//! Virtual-deck events, snapshots and placement reconciliation.

use super::{
    Action, BTreeMap, Drag, Duration, Event, Frame, FrameSource, Grab, InputState, Model, Palette,
    PaletteSet, PendingPlace, Place, PlaceTracking, Placement, Snapshot, SurfaceSettings, Viewport,
};

impl Model {
    #[must_use]
    pub fn new(palettes: impl Into<PaletteSet>) -> Self {
        let palettes = palettes.into();
        Self {
            palette: palettes.neutral,
            palettes,
            device: None,
            faces: Vec::new(),
            faces_source: FrameSource::None,
            input: InputState::default(),
            pending_inputs: Vec::new(),
            flush_scheduled: false,
            viewport: Viewport::new(1920, 1080),
            wash_elapsed: Duration::ZERO,
            connected: false,
            output_known: false,
            drag: None,
            pending_position: None,
            stored_xy: None,
            entered_output: None,
            workspaces: None,
            places: PlaceTracking::default(),
            outputs: BTreeMap::new(),
        }
    }

    #[must_use]
    #[expect(
        clippy::too_many_lines,
        reason = "the model keeps one exhaustive reducer for its closed event enum"
    )]
    pub fn update(&mut self, event: Event) -> Vec<Action> {
        match event {
            Event::Snapshot(snapshot) => self.apply_snapshot(snapshot),
            Event::Frames {
                source,
                frames,
                clear,
            } => self.apply_frames(source, frames, clear),
            Event::PointerEntered { x, y } => self.update_hover(x, y),
            Event::PointerMoved { x, y } => match self.drag {
                // Once relative motion has arrived it
                // alone moves the panel; absolute motion is reported against
                // where the compositor draws the surface, which an animating
                // compositor lags.
                Some(Drag {
                    origin: Grab::Pointer(_),
                    relative: Some(_),
                    ..
                }) => Vec::new(),
                Some(Drag {
                    origin: Grab::Pointer(_),
                    ..
                }) => self.move_drag(x, y),
                _ => self.update_hover(x, y),
            },
            Event::PointerRelative { dx, dy } => self.move_relative(dx, dy),
            Event::PointerPressed { button, x, y } => self.pointer_pressed(button, x, y),
            Event::PointerReleased(button) => self.pointer_released(button),
            Event::PointerLeft => {
                // Leaving the surface ends a pointer move as a release would.
                let mut actions = if matches!(
                    self.drag,
                    Some(Drag {
                        origin: Grab::Pointer(_),
                        ..
                    })
                ) {
                    self.finish_drag()
                } else {
                    Vec::new()
                };
                let repaint = self.input.hover.take().is_some();
                let inputs = self.input.release_pointer();
                actions.extend(self.queue_inputs(inputs));
                if repaint && !actions.contains(&Action::Repaint) {
                    actions.push(Action::Repaint);
                }
                actions
            }
            Event::FingerPressed { id, x, y } => {
                if self.drag.is_some() {
                    // A contact that begins during a move has no key
                    // action; it is not tracked, so its lift is inert too.
                    Vec::new()
                } else if self.can_start_drag(Grab::Finger(id), x, y) {
                    self.start_drag(Grab::Finger(id), x, y);
                    Vec::new()
                } else {
                    self.hit_test(x, y).map_or_else(Vec::new, |index| {
                        let inputs = self.input.press_finger(id, index);
                        self.queue_inputs(inputs)
                    })
                }
            }
            Event::FingerMoved { id, x, y } => {
                if matches!(self.drag, Some(Drag { origin: Grab::Finger(held), .. }) if held == id)
                {
                    self.move_drag(x, y)
                } else {
                    Vec::new()
                }
            }
            Event::FingerLifted(id) | Event::FingerLost(id) => self.finger_released(id),
            Event::TouchCancelled => {
                // A cancelled touch move persists its position as a lift would.
                let mut actions = if matches!(
                    self.drag,
                    Some(Drag {
                        origin: Grab::Finger(_),
                        ..
                    })
                ) {
                    self.finish_drag()
                } else {
                    Vec::new()
                };
                let inputs = self.input.release_touches();
                actions.extend(self.queue_inputs(inputs));
                actions
            }
            Event::SurfaceClosed => {
                let _ = self.drop_drag();
                let mut actions = self.release_actions();
                actions.push(Action::Reconfigure);
                actions
            }
            Event::SurfaceCreated { output } => {
                let _ = self.drop_drag();
                // The new surface has entered no output yet.
                self.entered_output = None;
                if let Some(viewport) = output {
                    self.viewport = viewport;
                }
                self.output_known = output.is_some();
                // The shell may re-create the surface on its own (an output
                // change): keys held on the old surface never see their
                // release there, so queued inputs go first, then the
                // releases.
                self.release_actions()
            }
            Event::InputQueueFull | Event::StaleGeneration => {
                self.clear_input();
                vec![Action::Repaint, Action::RefreshState]
            }
            Event::FlushInputs => self.flush_inputs(),
            Event::OutputEntered { name, viewport } => {
                self.entered_output = (!name.is_empty()).then_some(name);
                let mut actions = self.adopt_place();
                if self.output_known && self.viewport == viewport {
                    return actions;
                }
                let placed = |model: &Self| {
                    model
                        .geometry()
                        .map(|geometry| (geometry.surface, (geometry.x, geometry.y)))
                };
                let before = placed(self);
                self.viewport = viewport;
                self.output_known = true;
                let after = placed(self);
                // A panel fits the output the compositor placed it on,
                // and a floating one is clamped into it. A new size is a surface update, which
                // also applies the margin.
                if after.map(|(size, _)| size) != before.map(|(size, _)| size) {
                    actions.push(Action::UpdateSurface);
                } else if self.drag.is_none() && after.map(|(_, xy)| xy) != before.map(|(_, xy)| xy)
                {
                    actions.push(Action::MoveSurface);
                }
                actions.push(Action::Repaint);
                actions
            }
            Event::PositionApplied { x, y } => {
                if let Some(drag) = &mut self.drag {
                    drag.applied_xy = (x, y);
                }
                Vec::new()
            }
            Event::PositionWritten { position, success } => {
                if success {
                    // The daemon now stores this position, so its echo in a
                    // later snapshot is not an external edit.
                    self.stored_xy = Some((position.x, position.y));
                }
                if let Some(pending) = &mut self.pending_position
                    && pending.position == position
                {
                    if success {
                        self.pending_position = None;
                    } else {
                        pending.in_flight = false;
                    }
                }
                Vec::new()
            }
            Event::WashTick(elapsed) => {
                if !self.wash_clock_running() {
                    return Vec::new();
                }
                self.wash_elapsed = self.wash_elapsed.saturating_add(elapsed);
                if self.is_washing() {
                    vec![Action::Repaint]
                } else {
                    Vec::new()
                }
            }
            Event::PlaceWritten { place, success } => self.place_written(&place, success),
            Event::Workspaces(workspaces) => {
                let was_visible = self.visible();
                self.workspaces = workspaces;
                let visible = self.visible();
                if was_visible == visible {
                    return self.adopt_place();
                }
                // Leaving the stored workspace closes the surface as Hidden
                // does: a move is abandoned and held keys are released.
                let mut actions = if visible {
                    Vec::new()
                } else {
                    let _ = self.drop_drag();
                    self.release_actions()
                };
                actions.push(Action::Reconfigure);
                actions
            }
            Event::Outputs(outputs) => {
                self.outputs = outputs;
                Vec::new()
            }
            Event::OutputWaiting(waiting) => {
                self.places.waiting = waiting;
                Vec::new()
            }
            Event::FocusedOutput(output) => {
                self.places.focused = output;
                Vec::new()
            }
            Event::ConnectionLost => {
                let moved = self.drop_drag();
                self.clear_input();
                self.connected = false;
                let mut actions = vec![Action::Repaint];
                if moved {
                    actions.push(Action::MoveSurface);
                }
                actions
            }
            Event::Removed | Event::Shutdown => {
                let _ = self.drop_drag();
                let mut actions = self.release_actions();
                actions.push(Action::Exit);
                actions
            }
            Event::Palette(palettes) => {
                self.palettes = palettes;
                let palette = self.effective_palette();
                if self.palette == palette {
                    Vec::new()
                } else {
                    self.palette = palette;
                    vec![Action::Repaint]
                }
            }
        }
    }

    fn effective_palette(&self) -> Palette {
        if self
            .device
            .as_ref()
            .is_some_and(|device| device.follow_theme && device.desktop_theme)
        {
            self.palettes.themed
        } else {
            self.palettes.neutral
        }
    }

    fn apply_frames(
        &mut self,
        source: FrameSource,
        frames: Vec<Frame>,
        clear: Vec<usize>,
    ) -> Vec<Action> {
        match source {
            // Virtual decks have no screensaver, so such a
            // table is unexpected and never drawn.
            FrameSource::Screensaver => return Vec::new(),
            FrameSource::None => {
                self.faces.fill(None);
                self.faces_source = FrameSource::None;
                return vec![Action::Repaint];
            }
            FrameSource::Page | FrameSource::SetupPreview | FrameSource::Brand => {
                // Another composition's faces never survive into this one,
                // even where this table leaves a slot out.
                if self.faces_source != source {
                    self.faces.fill(None);
                }
                self.faces_source = source;
            }
        }
        for index in clear {
            if let Some(face) = self.faces.get_mut(index) {
                *face = None;
            }
        }
        for frame in frames {
            if let Some(face) = self.faces.get_mut(frame.index) {
                *face = Some(frame.face);
            }
        }
        vec![Action::Repaint]
    }

    fn apply_snapshot(&mut self, snapshot: Snapshot) -> Vec<Action> {
        let mut snapshot = snapshot;
        self.reconcile_place(&mut snapshot.surface);
        let was_visible = self.visible();
        let generation_changed = self
            .device
            .as_ref()
            .is_some_and(|old| old.generation != snapshot.generation);
        let became_hidden = self
            .device
            .as_ref()
            .is_some_and(|old| old.surface.visible && !snapshot.surface.visible);
        // Naming the output the surface already entered (the release write
        // after a compositor-chosen placement) does not re-create it.
        let output_changed = self.device.as_ref().is_some_and(|old| {
            old.surface.monitor != snapshot.surface.monitor
                && self.entered_output.as_deref() != Some(snapshot.surface.monitor.as_str())
        });
        // A stored place whose workspace the output does
        // not show closes the surface as Hidden does.
        let leaves_workspace =
            was_visible && snapshot.surface.visible && !self.on_workspace(&snapshot.surface);
        if generation_changed || became_hidden || output_changed || leaves_workspace {
            // Losing the surface or its generation abandons a move.
            let _ = self.drop_drag();
        }
        self.reconcile_position(&mut snapshot.surface);
        let old = self.device.as_ref();
        let palette_choice_changed = old.is_none_or(|old| {
            (old.follow_theme && old.desktop_theme)
                != (snapshot.follow_theme && snapshot.desktop_theme)
        });
        let first = old.is_none();
        let reconnected = old.is_some() && !self.connected;
        if reconnected {
            // A failed adoption is retried once the link is back.
            self.places.adoption_held = false;
        }
        let geometry_changed = old.is_some_and(|old| {
            old.columns != snapshot.columns
                || old.rows != snapshot.rows
                || old.face_width != snapshot.face_width
                || old.face_height != snapshot.face_height
                || old.surface.key_size != snapshot.surface.key_size
                || old.surface.placement != snapshot.surface.placement
                || old.surface.edge != snapshot.surface.edge
                || old.surface.monitor != snapshot.surface.monitor
                || old.surface.x != snapshot.surface.x
                || old.surface.y != snapshot.surface.y
                || old.surface.visible != snapshot.surface.visible
        });
        let appearance_changed = old.is_none_or(|old| {
            old.prepared != snapshot.prepared
                || old.wash_slot != snapshot.wash_slot
                || old.surface.opacity != snapshot.surface.opacity
        });
        let became_prepared = old.is_some_and(|old| !old.prepared && snapshot.prepared);
        let became_visible =
            old.is_some_and(|old| !old.surface.visible && snapshot.surface.visible);
        if became_visible {
            // Show re-creates the surface where the
            // stored monitor says, or where the compositor chooses when a
            // record names none, not on the output a hidden surface was on.
            self.entered_output = None;
        }
        let slots = snapshot.columns.saturating_mul(snapshot.rows);
        if generation_changed || self.faces.len() != slots {
            self.faces = vec![None; slots];
            self.faces_source = FrameSource::None;
        }
        if generation_changed {
            self.clear_input();
        }
        self.wash_elapsed = snapshot.wash_elapsed;
        self.connected = true;
        self.device = Some(snapshot);
        self.palette = self.effective_palette();

        let mut actions = if geometry_changed || became_hidden || leaves_workspace {
            self.release_actions()
        } else {
            Vec::new()
        };
        if first || reconnected || generation_changed || became_prepared {
            actions.push(Action::RefreshFrames);
        }
        if first || output_changed || became_hidden || became_visible {
            actions.push(Action::Reconfigure);
        } else if geometry_changed {
            actions.push(Action::UpdateSurface);
        }
        if first
            || reconnected
            || generation_changed
            || geometry_changed
            || appearance_changed
            || palette_choice_changed
        {
            actions.push(Action::Repaint);
        }
        if reconnected && self.drag.is_none() {
            actions.extend(self.retry_failed_position());
        }
        if self.visible() != was_visible && !actions.contains(&Action::Reconfigure) {
            // A stored workspace or monitor change shows or closes the
            // surface at its stored place.
            actions.push(Action::Reconfigure);
        }
        actions.extend(self.adopt_place());
        actions
    }

    /// Once the surface has appeared on an output, a record that names no
    /// monitor takes that output, and a floating record that stores no workspace
    /// takes the workspace its monitor shows. The adopted place applies at
    /// once and is written back once, as a `show-here` place is; the surface
    /// is already there, so nothing is re-created.
    fn adopt_place(&mut self) -> Vec<Action> {
        if self.places.pending.is_some() || !self.connected || self.places.adoption_held {
            return Vec::new();
        }
        let (Some(device), Some(entered)) = (&self.device, &self.entered_output) else {
            return Vec::new();
        };
        if !device.surface.visible {
            return Vec::new();
        }
        let named = !device.surface.monitor.is_empty();
        let monitor = if named {
            // clone: the written place owns the stored output name.
            device.surface.monitor.clone()
        } else {
            // clone: the written place owns the entered output name.
            entered.clone()
        };
        let workspace = if device.surface.placement == Placement::Floating
            && device.surface.workspace.is_empty()
        {
            self.workspaces
                .as_ref()
                .and_then(|workspaces| workspaces.get(&monitor))
                .cloned()
        } else {
            None
        };
        if named && workspace.is_none() {
            return Vec::new();
        }
        let place = Place { monitor, workspace };
        if self.write_place(&place, named, true).is_none() {
            return Vec::new();
        }
        vec![Action::PersistPlace(place)]
    }

    /// During a move, and until the release write is acknowledged, a
    /// snapshot whose `x`, `y` are the last stored or the pending values
    /// keeps the local position; any other `x`, `y` is an external edit,
    /// which wins. The snapshot's values become the last stored.
    fn reconcile_position(&mut self, incoming: &mut SurfaceSettings) {
        let stored = (incoming.x, incoming.y);
        if (self.drag.is_some() || self.pending_position.is_some())
            && let Some(current) = &self.device
        {
            let echo = self.stored_xy == Some(stored)
                || self
                    .pending_position
                    .as_ref()
                    .is_some_and(|pending| (pending.position.x, pending.position.y) == stored);
            if echo {
                incoming.x = current.surface.x;
                incoming.y = current.surface.y;
            } else {
                self.pending_position = None;
                self.drag = None;
            }
        }
        self.stored_xy = Some(stored);
    }

    /// Applies a `show-here` write still in flight to `incoming`:
    /// a snapshot that carries the stored place from before the write keeps
    /// the written place shown; one that carries the written place
    /// acknowledges it; any other place is an external edit, which wins.
    fn reconcile_place(&mut self, incoming: &mut SurfaceSettings) {
        let Some(pending) = &self.places.pending else {
            return;
        };
        let carries = |(monitor, workspace): &(String, String)| {
            incoming.monitor == *monitor && incoming.workspace == *workspace
        };
        if carries(&pending.written) {
            self.places.pending = None;
        } else if carries(&pending.previous) {
            // A snapshot from before the write: what is shown stays.
            if let Some(current) = &self.device {
                incoming.monitor.clone_from(&current.surface.monitor);
                incoming.workspace.clone_from(&current.surface.workspace);
            }
        } else {
            self.places.pending = None;
        }
    }

    /// A failed `show-here` write returns the deck to its stored place, so
    /// the surface never shows somewhere the store does not say.
    /// A success waits for the store's echo.
    fn place_written(&mut self, place: &Place, success: bool) -> Vec<Action> {
        if success
            || self
                .places
                .pending
                .as_ref()
                .is_none_or(|pending| pending.place != *place)
        {
            return Vec::new();
        }
        let was_visible = self.visible();
        let old_target = self.target_output().to_owned();
        let Some(PendingPlace {
            previous, adopted, ..
        }) = self.places.pending.take()
        else {
            return Vec::new();
        };
        // A failed adoption waits for the next reconnect.
        self.places.adoption_held |= adopted;
        tracing::warn!(
            "virtual deck workspace could not be stored; the deck returns to its stored workspace"
        );
        if let Some(device) = &mut self.device {
            (device.surface.monitor, device.surface.workspace) = previous;
        }
        // A show-here that moved the deck to another monitor returns it to
        // the stored one even when it is visible both before and after.
        let moved = self.target_output() != old_target;
        if was_visible == self.visible() && !moved {
            return Vec::new();
        }
        let mut actions = if was_visible {
            let _ = self.drop_drag();
            self.release_actions()
        } else {
            Vec::new()
        };
        actions.push(Action::Reconfigure);
        actions
    }
}
