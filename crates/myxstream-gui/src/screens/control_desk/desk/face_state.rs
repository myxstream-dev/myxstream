//! Selected controls, live faces and landing-face state methods.

use super::*;

impl ControlDesk {
    /// The control the editor is pinned on.
    #[must_use]
    pub const fn editor_selection(&self) -> Option<&EditorSelection> {
        self.pinned.as_ref()
    }

    /// The editor model kept mounted only while its closing paint leaves.
    pub(crate) fn drawn_editor_selection(&self) -> Option<&EditorSelection> {
        self.pinned.as_ref().or(self.closing_pinned.as_deref())
    }

    /// Whether the drawn editor is only leaving: it takes no input while
    /// it slides out, as its control may already be gone.
    pub(crate) fn editor_closing(&self) -> bool {
        self.pinned.is_none() && self.closing_pinned.is_some()
    }

    /// Whether this desk owns the editor retained for a container-removal close.
    pub(crate) const fn retains_container_removal_editor(&self) -> bool {
        self.retain_container_removal_editor
    }

    /// Whether a container stage is open in the canvas.
    #[must_use]
    pub const fn container_tray_open(&self) -> bool {
        self.container_tray.is_some()
    }

    /// The open container's page focus stop, used to route Tab into key and
    /// dial trays alike.
    #[must_use]
    pub fn container_parent_focus(&self) -> Option<FocusId> {
        self.container_tray
            .as_ref()
            .map(|tray| canvas_stop_focus(tray.parent))
    }

    /// Whether Tab needs the tray's structural route instead of ordinary
    /// semantic traversal: entering from the parent, or leaving a list's
    /// last tile for its landing stop while the tray draws it. From the last
    /// tile of a full tray or full Switch row, Tab is ordinary traversal and
    /// moves on to the next focus stop.
    #[must_use]
    pub fn routes_container_tab(&self, focused: Option<&FocusId>, ctx: &mut RootCtx<'_>) -> bool {
        if self
            .container_parent_focus()
            .as_ref()
            .is_some_and(|parent| Some(parent) == focused)
        {
            return true;
        }
        let Some(index) = focused
            .and_then(|id| id.0.strip_prefix("containerTrayRow-"))
            .and_then(|value| value.parse::<usize>().ok())
        else {
            return false;
        };
        let Some(tile) = self
            .container_tiles
            .iter()
            .find(|tile| tile.stored_index == index)
        else {
            return false;
        };
        let list = tile.list;
        self.container_tiles
            .iter()
            .rfind(|candidate| candidate.list == list)
            .is_some_and(|last| last.stored_index == index)
            && self.tray_landing_drawn(list, ctx)
    }

    /// The footer hint and status the shell shows.
    #[must_use]
    pub fn footer_texts(&self) -> (&str, &str) {
        (&self.footer_hint, &self.footer_status)
    }

    /// The operation notice (shown for 4500 ms).
    #[must_use]
    pub fn notice(&self) -> &str {
        &self.operation_notice
    }

    pub(in crate::screens::control_desk) fn face_for_slot(&self, slot: &str) -> Option<&FaceImage> {
        (self.dialog() == Some(Dialog::PageBackground))
            .then(|| {
                self.preview_faces
                    .as_ref()
                    .and_then(|faces| faces.get(slot))
            })
            .flatten()
            .or_else(|| self.faces.current_face(slot))
    }

    pub(in crate::screens::control_desk) fn setup_landing_faces<'a>(
        &'a self,
        device: &myxstream_ipc::dto::deck::device::DeviceState,
        front: WorkbenchFront<'a>,
        deck: &'a DeckLinkState,
    ) -> SetupLandingFaces<'a> {
        let capabilities = device.parts().capabilities;
        let key_count = usize::try_from(capabilities.key_count.get()).unwrap_or_default();
        let dial_count = usize::try_from(capabilities.dial_count.get()).unwrap_or_default();
        let projection = self.current_projection_for_device(deck, &device.parts().device_id);
        let page = projection.as_ref().map_or_else(
            || self.settled_page(),
            |projection| projection.page.id.as_str(),
        );
        let owns_ready_faces = self.faces.device() == Some(&device.parts().device_id);
        let raster = match front {
            WorkbenchFront::Raster(raster) => Some(raster),
            WorkbenchFront::Live | WorkbenchFront::Chassis => None,
        };
        let control_id = |slot: SlotKey| {
            let page = projection.as_ref()?.page;
            match slot {
                SlotKey::Key(index) => page
                    .keys
                    .as_slice()
                    .get(index)?
                    .as_ref()
                    .map(|control| &control.parts().id),
                SlotKey::Dial(index) => page
                    .dials
                    .as_slice()
                    .get(index)?
                    .as_ref()
                    .map(|control| &control.parts().id),
                SlotKey::Infobar => match &page.infobar {
                    Patch::Set(control) => Some(&control.parts().id),
                    Patch::Absent | Patch::Clear => None,
                },
            }
        };
        let live_face = |slot: SlotKey| {
            (matches!(front, WorkbenchFront::Live) && owns_ready_faces)
                .then(|| {
                    let key = slot.cache_key();
                    self.faces.face(&key, page, control_id(slot))
                })
                .flatten()
        };
        let (info_bar, touch_tint, touch_colour) = if let Some(raster) = raster {
            (
                raster.info_bar_face(),
                raster.touch_tint(),
                raster.touch_colour(),
            )
        } else if matches!(front, WorkbenchFront::Live) && owns_ready_faces {
            let slot = SlotKey::Infobar.cache_key();
            let points = self
                .faces
                .touch_points(&slot, page, control_id(SlotKey::Infobar));
            (
                live_face(SlotKey::Infobar),
                points.map_or([false; 2], |points| [points.lit; 2]),
                points.map(|points| myxstream_widgets::theme::iced_color(points.rgb.rgb())),
            )
        } else {
            (None, [false; 2], None)
        };
        SetupLandingFaces {
            keys: (0..key_count)
                .map(|index| {
                    raster
                        .and_then(|raster| raster.key_faces().get(index).and_then(Option::as_ref))
                        .or_else(|| live_face(SlotKey::Key(index)))
                })
                .collect(),
            strip: (0..dial_count)
                .map(|index| {
                    raster
                        .and_then(|raster| raster.strip_faces().get(index).and_then(Option::as_ref))
                        .or_else(|| live_face(SlotKey::Dial(index)))
                })
                .collect(),
            info_bar,
            touch_tint,
            touch_colour,
        }
    }

    pub(in crate::screens::control_desk) fn setup_landing_face_overlay_spec(
        &self,
        device: &myxstream_ipc::dto::deck::device::DeviceState,
        deck: &DeckLinkState,
        snapshot: &SetupLandingFacesSnapshot,
    ) -> Option<SetupLandingFaceOverlay> {
        let current = self.setup_landing_faces(
            device,
            self.selected_front_for(deck, &device.parts().device_id),
            deck,
        );
        let keys = snapshot
            .keys
            .iter()
            .zip(&current.keys)
            .map(|(snapshot, current)| snapshot.as_ref() != *current)
            .collect::<Vec<_>>();
        let strip = snapshot
            .strip
            .iter()
            .zip(&current.strip)
            .map(|(snapshot, current)| snapshot.as_ref() != *current)
            .collect::<Vec<_>>();
        let info_bar = snapshot.info_bar.as_ref() != current.info_bar
            || snapshot.touch_tint != current.touch_tint
            || snapshot.touch_colour != current.touch_colour;
        (info_bar || keys.iter().chain(&strip).any(|different| *different)).then_some(
            SetupLandingFaceOverlay {
                keys,
                strip,
                info_bar,
            },
        )
    }

    pub(in crate::screens::control_desk) fn face_for_slot_on_page(
        &self,
        slot: &str,
        page: &str,
    ) -> Option<&FaceImage> {
        if self.faces.current_page() == Some(page)
            && self.dialog() == Some(Dialog::PageBackground)
            && let Some(face) = self
                .preview_faces
                .as_ref()
                .and_then(|faces| faces.get(slot))
        {
            return Some(face);
        }
        self.faces
            .face(slot, page, self.authored_control_id(slot, page))
    }

    pub(in crate::screens::control_desk) fn authored_control_id(
        &self,
        slot: &str,
        page: &str,
    ) -> Option<&Id> {
        self.authored_face_ids.get(page)?.get(slot)
    }

    /// The decoded daemon-owned face for a slot on the current live page.
    /// Unlike `face_for_slot_on_page`, this never observes the Page
    /// Background dialogue's static preview overlay.
    /// The Neo touch points as deckd lights them for `page`
    /// (`touchPoints`), from the Infobar slot of its held table.
    pub(in crate::screens::control_desk) fn live_touch_points_on_page(
        &self,
        page: &str,
    ) -> Option<myxstream_ipc::dto::deck::live::LiveTouchPoints> {
        let slot = SlotKey::Infobar.cache_key();
        self.faces
            .touch_points(&slot, page, self.authored_control_id(&slot, page))
    }

    /// A live dial Trigger's transient tile frame, retained with the same
    /// authored-control identity rule as its decoded face.
    pub(in crate::screens::control_desk) fn live_trigger_feedback_on_page(
        &self,
        index: usize,
        page: &str,
    ) -> Option<TriggerTileFeedback> {
        let slot = SlotKey::Dial(index).cache_key();
        self.faces
            .trigger_feedback(
                &slot,
                page,
                self.authored_control_id(&slot, page),
                self.now,
                self.setup_reduced,
            )
            .map(|sample| TriggerTileFeedback {
                slot: sample.slot,
                scale: sample.scale,
                offset_x: sample.offset_x,
            })
    }

    /// A held page's composed bar as the device shows it: the Infobar's
    /// live face and its touch points, so the plane matches the
    /// plate it lands on.
    pub(in crate::screens::control_desk) fn fill_live_info_bar(
        &self,
        bar: &mut FaceInfoBar,
        page: &str,
    ) {
        bar.face = self
            .live_face_for_slot_on_page(SlotKey::Infobar, page)
            .cloned();
        if let Some(points) = self.live_touch_points_on_page(page) {
            light_touch_points(bar, points);
        }
    }

    pub(in crate::screens::control_desk) fn live_face_for_slot_on_page(
        &self,
        slot: SlotKey,
        page: &str,
    ) -> Option<&FaceImage> {
        let slot = slot.cache_key();
        self.faces
            .face(&slot, page, self.authored_control_id(&slot, page))
    }

    /// The selected editor tile reads the same live-only cache as the
    /// current-page carousel raster, never the Page Background preview.
    /// With the face comes the `composedRevision` of the table that
    /// published it.
    pub(crate) fn live_editor_face(
        &self,
        selection: &EditorSelection,
    ) -> Option<(FaceImage, Revision)> {
        if self.faces.device() != Some(&selection.device)
            || !self
                .carousel_scope
                .as_ref()
                .is_some_and(|(device, profile)| {
                    device == &selection.device && profile == &selection.profile
                })
        {
            return None;
        }
        if let Some(child) = selection.child {
            // `child` is the stored index; a Trigger draws its tiles in the
            // strip's order, so the tile is found by its stored index.
            let tile = self
                .container_tiles
                .iter()
                .find(|tile| tile.stored_index == child)?;
            let face = self.container_faces.get(&tile.face_key)?;
            // The tile's own composition: the stream revision deckd drew
            // the tray's faces at, never the catalogue revision the
            // selection was read at, so an edit's wait ends on the face
            // drawn after it.
            return Some((face.clone(), self.container_faces_revision)); // clone: the editor preview owns the cached face handle.
        }
        let index = usize::try_from(selection.slot.index.get()).ok()?;
        let slot = match selection.slot.kind {
            SlotKind::Key => SlotKey::Key(index),
            SlotKind::Dial => SlotKey::Dial(index),
            SlotKind::Infobar => SlotKey::Infobar,
        }
        .cache_key();
        let page = selection.page.as_str();
        // Resolved faces only: the canvas keeps a carried image, the editor
        // never shows one as the control's live face.
        self.faces
            .resolved_face(&slot, page, self.authored_control_id(&slot, page))
            .map(|(face, revision)| (face.clone(), revision)) // clone: the editor owns its tile face.
    }

    /// What a dragged tile's ghost shows: the glyph its face
    /// names, else its action's own glyph from the catalogue.
    pub(crate) fn container_drag_icon(&self, index: usize) -> Option<ContainerDragIcon<'_>> {
        let tile = self
            .container_tiles
            .iter()
            .find(|tile| tile.stored_index == index)?;
        Some(tile.glyph.strip_prefix("glyph:").map_or(
            ContainerDragIcon::Action(&tile.action),
            ContainerDragIcon::Glyph,
        ))
    }
}

#[cfg(test)]
mod impl_tests;
