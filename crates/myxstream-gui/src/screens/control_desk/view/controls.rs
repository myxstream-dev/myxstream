//! Toolbar and container tray control views.
//! `tests` holds focused tests of this module.
//! `caption` holds container tray caption measurement, wrapping and accessible text.
//! `toolbar` holds the Control Desk toolbar and selection affordances.

mod caption;
mod toolbar;

use caption::{tile_accessible_text, tray_caption, tray_count_on_first_line, tray_fields_width};

use super::{
    Alignment, ChipKind, Cow, OmChip, OmPanelCard, OmSectionLabel, Padding, Projection, Roles, Row,
    TilePlace, Wrap, XDashedOutline, XInsertionMark, container_insert_target, fade_veil,
    milliseconds_as_seconds, mouse_area, row, stack,
};
use crate::screens::control_desk::*;

impl ControlDesk {
    #[expect(
        clippy::too_many_lines,
        reason = "one tile keeps its key or strip face, missing treatment, captions and stable drag target together"
    )]
    #[expect(
        clippy::too_many_arguments,
        reason = "a tile needs its place in the row as well as its numbering and showing policy"
    )]
    pub(super) fn container_action_tile<'a>(
        &'a self,
        tile: &'a ContainerTileVm,
        position: usize,
        place: TilePlace,
        _numbered: bool,
        showing_now: bool,
        row: Option<&str>,
        column_width: f32,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let selected = self
            .drawn_container_tray()
            .is_some_and(|stage| stage.selected == Some(tile.stored_index));
        let focus_id = container_row_focus(tile.stored_index);
        let tile_motion = self
            .new_tile_motion
            .as_ref()
            .filter(|motion| motion.index == tile.stored_index);
        let scale = tile_motion.map_or(1.0, |motion| 0.9 + 0.1 * motion.progress);
        let face_size = ctx
            .skin
            .metrics()
            .space(Self::container_face_size(ctx.window_size))
            * scale;
        let drop_target = container_insert_target(row, position);
        let device_colors = shown_device_face_colors(ctx.deck, ctx.skin);
        let face: Element<'a, Message> = if tile.controller == Controller::Encoder {
            XTouchStrip::new(
                vec![ZoneSpec {
                    occupied: true,
                    title: Cow::Borrowed(""),
                    face: self.container_faces.get(&tile.face_key),
                }],
                200,
                100,
                ctx.skin,
            )
            .display_width(ctx.skin.metrics().space(120.0) * scale)
            .display_only(true)
            .device_colors(device_colors)
            .interactive(true)
            .report_hover(true)
            .selected(selected.then_some(0))
            .current(selected.then_some(0))
            .roving(
                0,
                focus_id.clone(), // clone: the strip owns its focus id while the focus model is borrowed below.
                ctx.focus.is_focused(&focus_id),
            )
            .drag_source(Some(0))
            .drag_enabled(!self.busy)
            .drop_target(DropTargetId(drop_target.clone())) // clone: the strip owns its exact target id.
            .object_name(format!("containerChild_{}", tile.stored_index))
            .into_element()
            .map(move |event| Message::ContainerDialTile(tile.stored_index, event))
        } else {
            XDeckKey::new(tile.stored_index, ctx.skin)
                .dimensions(face_size, face_size)
                .device_colors(device_colors)
                .face(self.container_faces.get(&tile.face_key))
                .glyph_reference(&tile.glyph, &self.icons)
                .selected(selected)
                .current(selected)
                .focus(
                    focus_id.clone(), // clone: the key owns its focus id while the focus model is borrowed below.
                    ctx.focus.is_focused(&focus_id),
                )
                .drag_source(true)
                .report_hover(true)
                .drag_enabled(!self.busy)
                .drop_target(DropTargetId(drop_target.clone())) // clone: the face and semantic wrapper each own the same drop target.
                .object_name(format!("containerChild_{}", tile.stored_index))
                .into_element()
                .map(move |event| Message::ContainerKeyTile(tile.stored_index, event))
        };
        let face = if tile.missing {
            let outline: Element<'a, Message> =
                XDashedOutline::new(Roles::from_tokens(ctx.skin.tokens()).yellow, ctx.skin)
                    .width(if tile.controller == Controller::Encoder {
                        ctx.skin.metrics().space(120.0)
                    } else {
                        face_size
                    })
                    .height(face_size)
                    .object_name(format!("containerMissingOutline_{}", tile.stored_index))
                    .into();
            stack![face, outline].into()
        } else {
            face
        };
        let face = if let Some(motion) = tile_motion
            && self.now.saturating_duration_since(motion.started) < Duration::from_millis(600)
        {
            let mut accent = Roles::from_tokens(ctx.skin.tokens()).accent;
            if !motion.reduced {
                accent.a *= 1.0
                    - self
                        .now
                        .saturating_duration_since(motion.started)
                        .as_secs_f32()
                        / 0.6;
            }
            let ring_width = if tile.controller == Controller::Encoder {
                ctx.skin.metrics().space(120.0) * scale
            } else {
                face_size
            };
            stack![
                face,
                XDashedOutline::new(accent, ctx.skin)
                    .solid()
                    .width(ring_width)
                    .height(face_size)
                    .object_name(format!("containerNewActionRing_{}", tile.stored_index))
            ]
            .into()
        } else {
            face
        };
        // A Switch row begins at its horizontal scroll viewport. The deck
        // key's shared outline sits partly outside the face, so leave its
        // full spill above the face instead of letting that viewport clip
        // the top edge and make the side edges look heavier.
        let face: Element<'a, Message> = if row.is_some() {
            container(face)
                .padding(Padding::default().top(ctx.skin.controls().edge_strong))
                .into()
        } else {
            face
        };
        let full_caption = if tile.missing {
            MISSING_TILE_CAPTION
        } else {
            tile.caption.as_str()
        };
        let face_width = if tile.controller == Controller::Encoder {
            ctx.skin.metrics().space(120.0)
        } else {
            face_size
        };
        // The room right of the face is part of the gap to the next tile,
        // so a drop there inserts after this tile.
        let face: Element<'a, Message> = if place.next_in_row {
            row![
                face,
                Self::container_gap_target(
                    container_insert_target(row, position.saturating_add(1)),
                    Length::Fill,
                    face_size,
                    format!("containerFaceGap_{position}"),
                )
            ]
            .into()
        } else {
            face
        };
        let index = tile.stored_index;
        let caption_width = column_width - 1.0;
        let normal = ctx.skin.font(iced::font::Weight::Normal);
        let pixels = |role: TextRole| {
            f32::from(u16::try_from(role.pixels(ctx.skin.tokens())).unwrap_or(u16::MAX))
        };
        let has_summary = !tile.summary.is_empty() && !tile.missing;
        let has_timing = !tile.timing.is_empty() && !tile.missing;
        let mut lines_left = 3_usize;
        let name = tray_caption(
            full_caption,
            normal,
            pixels(TextRole::BodySmall),
            caption_width,
            lines_left
                .saturating_sub(usize::from(has_summary) + usize::from(has_timing))
                .max(1),
        );
        lines_left = lines_left.saturating_sub(name.lines);
        let mut captions = Column::new().spacing(ctx.skin.metrics().space(2.0)).push(
            OmText::new(name.text, ctx.skin)
                .accessible_name(full_caption)
                .role(TextRole::BodySmall)
                .width(Length::Fill)
                .wrap(Wrap::Word)
                .object_name(format!("containerCaption_{}", tile.stored_index)),
        );
        if has_summary {
            let summary = tray_caption(
                &tile.summary,
                normal,
                pixels(TextRole::Caption),
                caption_width,
                lines_left.saturating_sub(usize::from(has_timing)).max(1),
            );
            lines_left = lines_left.saturating_sub(summary.lines);
            let summary = OmText::new(summary.text, ctx.skin)
                .accessible_name(tile.summary.as_str())
                .role(TextRole::Caption)
                .width(Length::Fill)
                .wrap(Wrap::Word)
                .object_name(format!("containerSummary_{}", tile.stored_index));
            captions = captions.push(if tile.summary_warning {
                summary.color(Roles::from_tokens(ctx.skin.tokens()).yellow)
            } else {
                summary
            });
        }
        if has_timing {
            captions = captions.push(
                OmText::new(
                    tray_caption(
                        &tile.timing,
                        normal,
                        pixels(TextRole::Caption),
                        caption_width,
                        lines_left.max(1),
                    )
                    .text,
                    ctx.skin,
                )
                .accessible_name(tile.timing.as_str())
                .role(TextRole::Caption)
                .width(Length::Fill)
                .wrap(Wrap::Word)
                .object_name(format!("containerTiming_{}", tile.stored_index)),
            );
        }
        if showing_now {
            captions = captions.push(OmText::new("showing now", ctx.skin).role(TextRole::Caption));
        }
        // A press on the captions selects the tile, as one on its face
        // does.
        let content = Column::new()
            .spacing(ctx.skin.metrics().space(2.0))
            .push(face)
            .push(
                mouse_area(container(captions).width(Length::Fill).clip(true))
                    .on_press(Message::ContainerTileCaption(index))
                    .on_right_press(Message::ContainerTileCaptionContext(index)),
            );
        let mut semantics = Semantics::new("ContainerActionTile", Role::Button);
        semantics.object_name = Some(format!("containerActionTile_{}", tile.stored_index));
        semantics.name = Some(tile_accessible_text(full_caption, tile));
        semantics.state.highlighted = Some(selected);
        let tile: Element<'a, Message> = SemanticWidget::new(
            semantics,
            container(content)
                .width(Length::Fixed(column_width))
                .height(Length::Shrink),
        )
        .into();
        self.container_tile_with_mark(
            tile,
            &drop_target,
            row,
            position,
            place,
            face_width,
            column_width,
            ctx,
        )
    }

    /// The drop target of a part of the gap between two tiles: the room
    /// right of a face, the parting space or the space between the cells.
    pub(super) fn container_gap_target<'a>(
        target: String,
        width: Length,
        height: f32,
        object_name: String,
    ) -> Element<'a, Message> {
        let mut semantics = Semantics::new("ContainerInsertGap", Role::Generic);
        semantics.object_name = Some(object_name);
        semantics.drop_target = Some(DropTargetId(target));
        SemanticWidget::new(
            semantics,
            Space::new().width(width).height(Length::Fixed(height)),
        )
        .into()
    }

    /// A tray cell (an action tile or the Add slot) with the parting and the
    /// insertion mark: while its own insertion point is hovered the
    /// cell parts from its neighbour by 8 px, and the mark is centred in the
    /// gap between the two faces. The tile before a gap draws that gap's
    /// mark; a cell at the start of a row draws its own in its parting.
    #[expect(
        clippy::too_many_arguments,
        reason = "the mark needs the cell's target, row, place and face width together"
    )]
    pub(super) fn container_tile_with_mark<'a>(
        &'a self,
        cell: Element<'a, Message>,
        drop_target: &str,
        row: Option<&str>,
        position: usize,
        place: TilePlace,
        face_width: f32,
        column_width: f32,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let parted = !place.row_start
            && self.part_motion.target.as_deref() == Some(drop_target)
            && self.part_motion.progress > 0.0
            && !self.drag_refused;
        let next_parted = place.next_in_row
            && self.part_motion.target.as_deref()
                == Some(container_insert_target(row, position.saturating_add(1)).as_str())
            && self.part_motion.progress > 0.0
            && !self.drag_refused;
        let face_size = ctx
            .skin
            .metrics()
            .space(Self::container_face_size(ctx.window_size));
        let parting = ctx
            .skin
            .metrics()
            .space(CONTAINER_TILE_PARTING * self.part_motion.progress);
        let half_parting = parting / 2.0;
        let before: Element<'a, Message> = if parted {
            Self::container_gap_target(
                drop_target.to_owned(),
                Length::Fixed(half_parting),
                face_size,
                format!("containerPartingBefore_{position}"),
            )
        } else {
            Space::new().into()
        };
        let after: Element<'a, Message> = if next_parted {
            Self::container_gap_target(
                container_insert_target(row, position.saturating_add(1)),
                Length::Fixed(half_parting),
                face_size,
                format!("containerPartingAfter_{position}"),
            )
        } else {
            Space::new().into()
        };
        let cell: Element<'a, Message> = row![before, cell, after].into();
        let centre = if parted && place.row_start {
            Some(parting / 2.0)
        } else if next_parted {
            // From this face's right edge to the next face's left edge: the
            // rest of this cell, the space between the cells and the parting.
            let cell_room = (column_width - face_width).max(0.0);
            Some(face_width + (cell_room + place.gap_width + parting) / 2.0)
        } else {
            None
        };
        match centre {
            Some(centre) => stack![
                cell,
                XInsertionMark::new(centre, 0.0, face_size, ctx.skin)
                    .object_name("containerTrayListInsertion")
            ]
            .into(),
            None => cell,
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one landing-tile projection keeps dial and key faces under identical drop semantics"
    )]
    pub(super) fn container_add_tile<'a>(
        &'a self,
        insertion: usize,
        place: TilePlace,
        dial: bool,
        focus_suffix: Option<&str>,
        column_width: f32,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let face_size = ctx
            .skin
            .metrics()
            .space(Self::container_face_size(ctx.window_size));
        let id = FocusId(focus_suffix.map_or_else(
            || CONTAINER_ADD_FOCUS.to_owned(),
            |suffix| format!("{CONTAINER_ADD_FOCUS}-{suffix}"),
        ));
        let object_suffix = focus_suffix.map(|suffix| format!("-{suffix}"));
        let drop_target = container_insert_target(focus_suffix, insertion);
        let face_width = if dial {
            ctx.skin.metrics().space(120.0)
        } else {
            face_size
        };
        let face_height = if dial { face_width / 2.0 } else { face_size };
        let face: Element<'a, Message> = if dial {
            let strip: Element<'a, Message> = XTouchStrip::new(
                vec![ZoneSpec {
                    occupied: false,
                    title: Cow::Borrowed(""),
                    face: None,
                }],
                200,
                100,
                ctx.skin,
            )
            .display_width(face_width)
            .display_only(true)
            .device_colors(shown_device_face_colors(ctx.deck, ctx.skin))
            .interactive(true)
            .current(ctx.focus.is_focused(&id).then_some(0))
            .roving(
                0,
                id.clone(), // clone: the dial landing face owns the Add focus id.
                ctx.focus.is_focused(&id),
            )
            .drop_candidates(vec![self.tray_accepts_drag(ctx)])
            .drop_hot(
                (ctx.drag
                    .hovered()
                    .is_some_and(|target| target.0 == drop_target)
                    && !self.drag_refused)
                    .then_some(0),
            )
            .drop_target(DropTargetId(drop_target.clone())) // clone: the strip and wrapper own the insertion target.
            .object_name(format!(
                "containerAddFace{}",
                object_suffix.as_deref().unwrap_or_default()
            ))
            .into_element()
            .map(Message::ContainerDialAddTile);
            mouse_area(
                stack![
                    strip,
                    container(
                        OmText::new("+", ctx.skin)
                            .role(TextRole::Heading)
                            .color(ctx.skin.roles().text_secondary)
                    )
                    .width(Length::Fixed(face_width))
                    .height(Length::Fixed(face_height))
                    .center_x(Length::Fixed(face_width))
                    .center_y(Length::Fixed(face_height))
                ]
                .width(Length::Fixed(face_width))
                .height(Length::Fixed(face_height)),
            )
            .on_press(Message::ContainerAddTile(DeckKeyEvent::Tapped))
            .into()
        } else {
            XDeckKey::new(insertion, ctx.skin)
                .dimensions(face_size, face_size)
                .device_colors(shown_device_face_colors(ctx.deck, ctx.skin))
                .empty(true)
                .current(ctx.focus.is_focused(&id))
                .focus(
                    id.clone(), // clone: the Add face owns its focus id while the focus model is borrowed below.
                    ctx.focus.is_focused(&id),
                )
                .drop_target(DropTargetId(drop_target.clone())) // clone: the face and semantic wrapper each own the same drop target.
                .drop_candidate(self.tray_accepts_drag(ctx))
                .drop_hot(
                    ctx.drag
                        .hovered()
                        .is_some_and(|target| target.0 == drop_target)
                        && !self.drag_refused,
                )
                .object_name(format!(
                    "containerAddFace{}",
                    object_suffix.as_deref().unwrap_or_default()
                ))
                .into_element()
                .map(Message::ContainerAddTile)
        };
        // As for a filled Switch tile, keep the shared key outline wholly
        // inside the row's scroll viewport.
        let face: Element<'a, Message> = if focus_suffix.is_some() {
            container(face)
                .padding(Padding::default().top(ctx.skin.controls().edge_strong))
                .into()
        } else {
            face
        };
        let mut semantics = Semantics::new("ContainerAddTile", Role::Button);
        semantics.object_name = Some(format!(
            "containerAddSlot{}",
            object_suffix.as_deref().unwrap_or_default()
        ));
        semantics.state.text = Some(LANDING_TILE_ACCESSIBLE_NAME.to_owned());
        semantics.drop_target = Some(DropTargetId(drop_target.clone())); // clone: the semantic wrapper owns its target alongside the face.
        semantics.actions.press = true;
        let add: Element<'a, Message> = SemanticWidget::new(
            semantics,
            container(iced::widget::column![face])
                .width(Length::Fixed(column_width))
                .height(Length::Shrink),
        )
        .into();
        let add: Element<'a, Message> = mouse_area(add)
            // clone: the enter and exit messages each own the landing tile's target.
            .on_enter(Message::ContainerAddHovered(drop_target.clone(), true))
            // clone: as above.
            .on_exit(Message::ContainerAddHovered(drop_target.clone(), false))
            .into();
        let add = self.container_tile_with_mark(
            add,
            &drop_target,
            focus_suffix,
            insertion,
            place,
            face_width,
            column_width,
            ctx,
        );
        let mut end = Semantics::new("ContainerInsert", Role::Group);
        end.object_name = Some(focus_suffix.map_or_else(
            || "containerInsertEnd".to_owned(),
            |suffix| format!("containerInsertEnd-{suffix}"),
        ));
        end.drop_target = Some(DropTargetId(drop_target));
        SemanticWidget::new(end, add).into()
    }

    #[expect(
        clippy::fn_params_excessive_bools,
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "the row projection needs independent numbering, capacity, showing and focus policies"
    )]
    pub(super) fn container_tile_rows<'a>(
        &'a self,
        tiles: impl Iterator<Item = &'a ContainerTileVm>,
        columns: usize,
        numbered: bool,
        add: bool,
        showing: Option<usize>,
        add_focus_suffix: Option<&str>,
        connectors: bool,
        landing_dial: bool,
        ctx: &ViewCtx<'a>,
    ) -> Column<'a, Message> {
        let tiles: Vec<&'a ContainerTileVm> = tiles.collect();
        let normal = ctx.skin.font(iced::font::Weight::Normal);
        let pixels = |role: TextRole| {
            f32::from(u16::try_from(role.pixels(ctx.skin.tokens())).unwrap_or(u16::MAX))
        };
        let base_controller = if landing_dial
            || tiles
                .iter()
                .any(|tile| tile.controller == Controller::Encoder)
        {
            Controller::Encoder
        } else {
            Controller::Keypad
        };
        let mut column_width = Self::container_cell_width(base_controller, ctx);
        // Keep one pixel within the cap for shaped-text rounding.
        let cap = ctx.skin.tray_caption_width_cap(column_width) - 1.0;
        for tile in &tiles {
            let caption = if tile.missing {
                MISSING_TILE_CAPTION
            } else {
                tile.caption.as_str()
            };
            let summary = (!tile.summary.is_empty() && !tile.missing)
                .then_some((tile.summary.as_str(), pixels(TextRole::Caption)));
            let timing = (!tile.timing.is_empty() && !tile.missing)
                .then_some((tile.timing.as_str(), pixels(TextRole::Caption)));
            column_width = column_width.max(tray_fields_width(
                column_width,
                cap,
                (caption, pixels(TextRole::BodySmall)),
                summary,
                timing,
                normal,
            ));
        }
        // Leave one physical pixel for shaped-text rounding at fractional
        // skin scales. Every tile in this tray row uses this same width.
        column_width = column_width.ceil() + 1.0;
        let columns = columns.max(1);
        let count = tiles.len().saturating_add(usize::from(add));
        let geometry = Self::container_row_geometry(ctx.skin);
        let gap_width = geometry.gap;
        let place = |position: usize| TilePlace {
            row_start: position.is_multiple_of(columns),
            next_in_row: !(position + 1).is_multiple_of(columns) && position + 1 < count,
            gap_width,
        };
        let mut elements: Vec<Element<'a, Message>> = tiles
            .iter()
            .enumerate()
            .map(|(position, tile)| {
                self.container_action_tile(
                    tile,
                    position,
                    place(position),
                    numbered,
                    showing == Some(tile.stored_index),
                    add_focus_suffix,
                    column_width,
                    ctx,
                )
            })
            .collect();
        if add {
            elements.push(self.container_add_tile(
                elements.len(),
                place(elements.len()),
                landing_dial,
                add_focus_suffix,
                column_width,
                ctx,
            ));
        }
        let gap_height = Self::container_tile_height(ctx.window_size);
        let mut rows = Column::new().spacing(ctx.skin.metrics().space(CONTAINER_TILE_GAP));
        for (row_index, chunk) in elements.chunks_mut(columns).enumerate() {
            let row_start = row_index.saturating_mul(columns);
            let active_interior = (1..chunk.len()).any(|position| {
                self.part_motion.target.as_deref()
                    == Some(
                        container_insert_target(
                            add_focus_suffix,
                            row_start.saturating_add(position),
                        )
                        .as_str(),
                    )
                    && self.part_motion.progress > 0.0
                    && !self.drag_refused
            });
            let leading = self.container_row_leading(geometry, active_interior, ctx);
            let leading_target =
                container_insert_target(add_focus_suffix, row_index.saturating_mul(columns));
            let leading_active = self.part_motion.target.as_deref()
                == Some(leading_target.as_str())
                && self.part_motion.progress > 0.0
                && !self.drag_refused;
            let leading_name = format!("containerLeadingGap_{row_index}");
            let leading_space: Element<'a, Message> = if leading_active {
                stack![
                    Space::new()
                        .width(Length::Fixed(leading.max(0.0)))
                        .height(Length::Fixed(gap_height)),
                    // Centred in the clear gap after the border line.
                    XInsertionMark::new(
                        f32::midpoint(leading, Self::container_tray_border(ctx.skin)),
                        0.0,
                        gap_height,
                        ctx.skin,
                    )
                    .object_name(format!("containerLeadingInsertion_{row_index}"))
                ]
                .width(Length::Fixed(leading.max(0.0)))
                .height(Length::Fixed(gap_height))
                .into()
            } else {
                Space::new()
                    .width(Length::Fixed(leading.max(0.0)))
                    .height(Length::Fixed(gap_height))
                    .into()
            };
            let mut leading_semantics = Semantics::new("ContainerInsertGap", Role::Generic);
            leading_semantics.object_name = Some(leading_name);
            leading_semantics.drop_target = Some(DropTargetId(leading_target));
            let mut line = Row::new().push(SemanticWidget::new(leading_semantics, leading_space));
            for (position, tile) in chunk.iter_mut().enumerate() {
                if position > 0 {
                    let insertion = row_index.saturating_mul(columns).saturating_add(position);
                    let target = container_insert_target(add_focus_suffix, insertion);
                    let chevron: Element<'a, Message> = if connectors {
                        OmText::new("›", ctx.skin)
                            .role(TextRole::Body)
                            .object_name(format!("containerConnector_{row_index}_{position}"))
                            .into()
                    } else {
                        Space::new().into()
                    };
                    // The whole space between the cells, the tile's height,
                    // is the target; the chevron keeps its place at the top.
                    let gap = container(chevron)
                        .width(Length::Fixed(gap_width))
                        .height(Length::Fixed(gap_height))
                        .align_x(Alignment::Center);
                    let mut semantics = Semantics::new("ContainerInsertGap", Role::Generic);
                    semantics.object_name =
                        Some(format!("containerInsertionGap_{row_index}_{position}"));
                    semantics.drop_target = Some(DropTargetId(target));
                    line = line.push(SemanticWidget::new(semantics, gap));
                }
                line = line.push(std::mem::replace(tile, Space::new().into()));
            }
            let mut semantics = Semantics::new("ContainerTileRow", Role::Group);
            semantics.object_name = Some(format!("containerTileRow_{row_index}"));
            rows = rows.push(SemanticWidget::new(semantics, line));
        }
        rows
    }

    pub(super) fn container_row_leading(
        &self,
        geometry: TrayRowGeometry,
        active_interior: bool,
        ctx: &ViewCtx<'_>,
    ) -> f32 {
        let parting = if active_interior {
            ctx.skin
                .metrics()
                .space(CONTAINER_TILE_PARTING * self.part_motion.progress / 2.0)
        } else {
            0.0
        };
        geometry.leading - parting
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one fixed slot owns its face, drag target, refusal and captions"
    )]
    pub(super) fn container_slot_tile<'a>(
        &'a self,
        label: &str,
        value: &str,
        tile: Option<&'a ContainerTileVm>,
        position: usize,
        column_width: f32,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let face_size = ctx
            .skin
            .metrics()
            .space(Self::container_face_size(ctx.window_size));
        let selected = self.drawn_container_tray().is_some_and(|stage| {
            tile.map_or_else(
                || stage.slot.as_deref() == Some(value),
                |tile| stage.selected == Some(tile.stored_index),
            )
        });
        let focus_id = FocusId(format!("containerTraySlot-{value}"));
        let focused = ctx.focus.is_focused(&focus_id);
        let stored = tile.map(|tile| tile.stored_index);
        let value_owned = value.to_owned();
        let face_name = stored.map_or_else(
            || format!("containerSlotFace_{value}"),
            |index| format!("containerChild_{index}"),
        );
        let mut face = XDeckKey::new(stored.unwrap_or(position), ctx.skin)
            .dimensions(face_size, face_size)
            .device_colors(shown_device_face_colors(ctx.deck, ctx.skin))
            .empty(tile.is_none())
            .selected(selected)
            .current(selected || focused)
            .focus(focus_id, focused)
            .report_hover(true)
            .drag_source(tile.is_some())
            .drag_enabled(!self.busy)
            .drop_target(DropTargetId(format!("container-slot:{value}")))
            .drop_candidate(
                self.tray_accepts_drag(ctx) && (tile.is_none() || self.container_drag.is_some()),
            )
            .drop_hot(
                ctx.drag
                    .hovered()
                    .is_some_and(|target| target.0 == format!("container-slot:{value}"))
                    && !self.drag_refused,
            )
            .object_name(face_name);
        if let Some(tile) = tile {
            face = face.glyph_reference(&tile.glyph, &self.icons);
        }
        let face: Element<'a, Message> =
            face.into_element().map(move |event| match (stored, event) {
                (Some(index), DeckKeyEvent::Tapped) => {
                    Message::ContainerKeyTile(index, DeckKeyEvent::Tapped)
                }
                (Some(index), event) => Message::ContainerKeyTile(index, event),
                (None, DeckKeyEvent::Tapped | DeckKeyEvent::Activated) => {
                    Message::ContainerTraySlot(value_owned.clone()) // clone: repeated activations each own the slot value.
                }
                (None, DeckKeyEvent::ContextRequested(anchor)) => Message::ContainerSlotContext {
                    slot: value_owned.clone(), // clone: each request owns its named slot.
                    anchor,
                },
                (None, event) => Message::ContainerAddTile(event),
            });
        // A press on the slot's captions selects it, as one on its face
        // does.
        let caption_press = || {
            stored.map_or_else(
                || Message::ContainerTraySlot(value.to_owned()),
                Message::ContainerTileCaption,
            )
        };
        let mut content = iced::widget::column![
            mouse_area(
                OmText::new(label.to_owned(), ctx.skin)
                    .role(TextRole::Caption)
                    .object_name(format!("containerSlotLabel_{value}")),
            )
            .on_press(caption_press())
            .on_right_press(stored.map_or_else(
                || Message::ContainerSlotLabelContext(value.to_owned()),
                Message::ContainerTileCaptionContext,
            )),
            face,
        ]
        .spacing(ctx.skin.metrics().space(2.0))
        .width(Length::Fill);
        if let Some(tile) = tile {
            let normal = ctx.skin.font(iced::font::Weight::Normal);
            let body_pixels = f32::from(
                u16::try_from(TextRole::BodySmall.pixels(ctx.skin.tokens())).unwrap_or(u16::MAX),
            );
            let mut lines_left = 3_usize;
            let has_summary = !tile.summary.is_empty();
            let name = tray_caption(
                &tile.caption,
                normal,
                body_pixels,
                column_width - 1.0,
                lines_left.saturating_sub(usize::from(has_summary)).max(1),
            );
            lines_left = lines_left.saturating_sub(name.lines);
            let name = OmText::new(name.text, ctx.skin)
                .accessible_name(tile.caption.as_str())
                .role(TextRole::BodySmall)
                .width(Length::Fill)
                .wrap(Wrap::Word)
                .object_name(format!("containerCaption_{}", tile.stored_index));
            let mut captions = iced::widget::column![name].spacing(ctx.skin.metrics().space(2.0));
            if !tile.summary.is_empty() {
                let summary = OmText::new(
                    tray_caption(
                        &tile.summary,
                        normal,
                        f32::from(
                            u16::try_from(TextRole::Caption.pixels(ctx.skin.tokens()))
                                .unwrap_or(u16::MAX),
                        ),
                        column_width - 1.0,
                        lines_left.max(1),
                    )
                    .text,
                    ctx.skin,
                )
                .accessible_name(tile.summary.as_str())
                .role(TextRole::Caption)
                .width(Length::Fill)
                .wrap(Wrap::Word)
                .object_name(format!("containerSummary_{}", tile.stored_index));
                captions = captions.push(if tile.summary_warning {
                    summary.color(Roles::from_tokens(ctx.skin.tokens()).yellow)
                } else {
                    summary
                });
            }
            content = content.push(
                mouse_area(captions.width(Length::Fill))
                    .on_press(caption_press())
                    .on_right_press(Message::ContainerTileCaptionContext(tile.stored_index)),
            );
        }
        let mut semantics = Semantics::new("ContainerSlotTile", Role::Button);
        semantics.object_name = Some(format!("containerSlot_{value}"));
        semantics.name = tile.map(|tile| tile_accessible_text(&tile.caption, tile));
        semantics.drop_target = Some(DropTargetId(format!("container-slot:{value}")));
        semantics.state.highlighted = Some(selected);
        let slot: Element<'a, Message> = SemanticWidget::new(
            semantics,
            container(content)
                .width(Length::Fixed(column_width))
                .height(Length::Fixed(Self::container_slot_tile_height(
                    ctx.window_size,
                )))
                .clip(true),
        )
        .into();
        let mut target = Semantics::new("ContainerSlotTarget", Role::Group);
        target.object_name = Some(format!("containerSlotTarget_{value}"));
        target.drop_target = Some(DropTargetId(format!("container-slot:{value}")));
        SemanticWidget::new(target, slot).into()
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one tray view keeps its live header, manifest rows and action list together"
    )]
    pub(super) fn view_container_tray<'a>(
        &'a self,
        projection: &Projection<'a>,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let Some(stage) = self.drawn_container_tray() else {
            return Space::new().into();
        };
        let motion = self.tray_stage_now();
        let control = if self.container_tray.is_some() {
            (stage.page == projection.page.id)
                .then(|| page_control(projection.page, stage.parent))
                .flatten()
                .or(self.container_control_snapshot.as_deref())
        } else {
            self.closing_container_control.as_deref()
        };
        let Some(control) = control else {
            return Space::new().into();
        };
        let Some(catalog) = ctx.deck.plugins().catalog.as_ref() else {
            return Space::new().into();
        };
        let Some(context) = container_context_of(control, catalog) else {
            return Space::new().into();
        };
        let children = container_children(control);
        let count = children.len();
        let maximum = ControlDesk::stage_capacity(&context.declaration);
        let full = count >= maximum || children.len() >= context.declaration.max;
        // The delay budget shows once the shown steps' delays add up
        // to more than nothing.
        let delay = children
            .iter()
            .enumerate()
            .filter(|(index, _)| {
                context.declaration.lists.is_none() || stage.visible_children.contains(index)
            })
            .map(|(_, child)| {
                let container_delay = child.parts().container.as_ref().and_then(|container| {
                    container
                        .delays
                        .map(|delays| delays.press_release_ms.get() + delays.after_ms.get())
                });
                let action_ref = &child.parts().action;
                let builtin = catalog.get().builtin.get();
                let setting_wait = (builtin.plugin == action_ref.plugin)
                    .then(|| {
                        builtin
                            .actions
                            .as_slice()
                            .iter()
                            .find(|action| action.uuid == action_ref.uuid)
                    })
                    .flatten()
                    .and_then(|action| {
                        action.settings.schema().fields().iter().find(|field| {
                            field.step_wait && field.applies_to(child.parts().controller)
                        })
                    })
                    .and_then(|field| field.key.as_deref())
                    .and_then(|key| {
                        child
                            .parts()
                            .settings
                            .to_serde_value()
                            .get(key)
                            .and_then(serde_json::Value::as_i64)
                    })
                    .unwrap_or(0)
                    .max(0);
                container_delay.unwrap_or(0) + setting_wait
            })
            .sum::<i64>();
        let count_text = if let Some(selector) = &context.declaration.lists {
            let counts = selector
                .options
                .iter()
                .filter_map(|option| option.value.as_i64())
                .map(|list| {
                    children
                        .iter()
                        .filter(|child| child_list(child) == Some(list))
                        .count()
                })
                .collect::<Vec<_>>();
            format!(
                "{} · {count} of {}",
                counts
                    .iter()
                    .map(usize::to_string)
                    .collect::<Vec<_>>()
                    .join(" + "),
                context.declaration.max
            )
        } else {
            match context.declaration.delay_budget_ms {
                Some(budget) if delay > 0 => {
                    let seconds = milliseconds_as_seconds(delay);
                    let budget = milliseconds_as_seconds(i64::from(budget));
                    format!("{count} of {maximum} · {seconds} s of {budget} s delay")
                }
                _ if full => format!("{count} of {maximum} · full"),
                _ => format!("{count} of {maximum}"),
            }
        };
        let slot_name = stage.parent.slot_name();
        let device_colors = shown_device_face_colors(ctx.deck, ctx.skin);
        let live_face: Element<'a, Message> = match stage.parent {
            Selection::Key(index) => XDeckKey::new(index, ctx.skin)
                .dimensions(
                    ctx.skin.metrics().space(20.0),
                    ctx.skin.metrics().space(20.0),
                )
                .device_colors(device_colors)
                .title(control_title(control))
                .face(self.face_for_slot_on_page(&format!("key:{index}"), self.settled_page()))
                .interactive(false)
                .object_name("containerTrayFace")
                .into_element()
                .map(move |event| Message::Key(index, event)),
            Selection::Dial(index) => XTouchStrip::new(
                vec![ZoneSpec {
                    occupied: true,
                    title: Cow::Borrowed(control_title(control)),
                    face: self.face_for_slot_on_page(&format!("dial:{index}"), self.settled_page()),
                }],
                200,
                100,
                ctx.skin,
            )
            .display_width(ctx.skin.metrics().space(40.0))
            .display_only(true)
            .device_colors(device_colors)
            .interactive(false)
            .object_name("containerTrayFace")
            .into_element()
            .map(Message::Strip),
            Selection::Infobar => XTouchStrip::new(
                vec![ZoneSpec {
                    occupied: true,
                    title: Cow::Borrowed(control_title(control)),
                    face: self.face_for_slot_on_page("infobar:0", self.settled_page()),
                }],
                248,
                58,
                ctx.skin,
            )
            .display_width(ctx.skin.metrics().space(80.0))
            .display_only(true)
            .device_colors(device_colors)
            .interactive(false)
            .object_name("containerTrayFace")
            .into_element()
            .map(Message::Infobar),
        };
        let close_id = FocusId("containerTrayClose".to_owned());
        let kind = ContainerKind::of(&context.declaration);
        // The caption and the dimmed line on how the container runs, set
        // apart by a wider gap than the header's items. A
        // missing action replaces that line with its short warning line,
        // which its colour sets apart: it sits at the header's item gap and
        // the header's items close up to half that, so the whole line fits
        // the narrowest full desk. The full sentence is the status bar's.
        let missing = self.container_missing_line();
        let item_gap = if missing.is_some() { 4.0 } else { 8.0 };
        let body_small_pixels = f32::from(
            u16::try_from(TextRole::BodySmall.pixels(ctx.skin.tokens())).unwrap_or(u16::MAX),
        );
        let normal = ctx.skin.font(iced::font::Weight::Normal);
        let line_text = missing.as_deref().unwrap_or(kind.how());
        let line_width = shaped_text_width(line_text, normal, body_small_pixels);
        let count_width = shaped_text_width(&count_text, normal, body_small_pixels);
        let face_width = match stage.parent {
            Selection::Key(_) => ctx.skin.metrics().space(20.0),
            Selection::Dial(_) => ctx.skin.metrics().space(40.0),
            Selection::Infobar => ctx.skin.metrics().space(80.0),
        };
        let edge_padding = ctx.skin.metrics().space(CONTAINER_TRAY_EDGE_PADDING);
        let tray_width = self.tray_header_width(ctx.window_size, ctx.layout, ctx.skin);
        let header_width =
            (tray_width - 2.0 * edge_padding - face_width - ctx.skin.metrics().space(item_gap))
                .max(0.0);
        let count_on_first = tray_count_on_first_line(
            line_width,
            count_width,
            ctx.skin.metrics().space(item_gap),
            header_width,
        );
        let line = match missing {
            Some(missing) => OmText::new(missing, ctx.skin)
                .role(TextRole::BodySmall)
                .color(Roles::from_tokens(ctx.skin.tokens()).yellow)
                .object_name("containerTrayMissing"),
            None => OmText::new(kind.how(), ctx.skin)
                .role(TextRole::BodySmall)
                .color(ctx.skin.roles().text_secondary)
                .object_name("containerTrayHow"),
        };
        let caption = OmText::new(format!("{} · {slot_name}", context.name), ctx.skin)
            .width(Length::Fill)
            .object_name("containerTrayCaption");
        let close = OmButton::new("Close Esc", ctx.skin)
            .variant(ButtonVariant::Outline)
            .object_name("containerTrayClose")
            // clone: the button owns its id while the same id is queried for focus.
            .focus(close_id.clone(), ctx.focus.is_focused(&close_id))
            .ring_visible(ctx.focus.shows_ring(&close_id))
            .on_press(Message::ContainerClose);
        let close_width = close.natural_width();
        let close = close.width(Length::Fixed(close_width));
        let first_count = count_on_first.then(|| {
            OmText::new(
                count_text.clone(), // clone: the first-line branch owns the only duplicate count string.
                ctx.skin,
            )
            .role(TextRole::BodySmall)
            .object_name("containerTrayCount")
        });
        let second_count = (!count_on_first).then(|| {
            OmText::new(count_text, ctx.skin)
                .role(TextRole::BodySmall)
                .object_name("containerTrayCount")
        });
        let mut first = Row::new()
            .push(caption)
            .spacing(ctx.skin.metrics().space(item_gap))
            .align_y(Alignment::Center)
            .width(Length::Fill);
        if let Some(count) = first_count {
            first = first.push(count);
        }
        first = first.push(close);
        let mut second = Row::new()
            .push(line)
            .spacing(ctx.skin.metrics().space(item_gap))
            .align_y(Alignment::Center)
            .width(Length::Fill);
        if let Some(count) = second_count {
            second = second.push(count);
        }
        let header = row![
            live_face,
            Column::new()
                .spacing(ctx.skin.metrics().space(2.0))
                .push(first)
                .push(second)
                .width(Length::Fill),
        ]
        .spacing(ctx.skin.metrics().space(item_gap))
        .align_y(Alignment::Center)
        .height(Length::Fixed(
            ctx.skin.metrics().space(CONTAINER_TRAY_HEADER_HEIGHT),
        ));
        let mut header_semantics = Semantics::new("ContainerTrayHeading", Role::Group);
        header_semantics.object_name = Some("containerTrayHeading".to_owned());
        let header = SemanticWidget::new(header_semantics, header);

        let mut rows = Column::new().spacing(ctx.skin.metrics().space(CONTAINER_TILE_GAP));
        let row_height = Self::container_tray_row_height(ctx.skin, ctx.window_size);
        if let Some(selector) = &context.declaration.slots {
            let slot_gap = ctx.skin.metrics().space(CONTAINER_TILE_GAP);
            let mut slots = Row::new().spacing(slot_gap);
            let mut options = selector.options.iter().collect::<Vec<_>>();
            if kind == ContainerKind::Trigger {
                options.sort_by_key(|option| match option.value.as_str() {
                    Some("rotate_ccw") => 0,
                    Some("press") => 1,
                    Some("rotate_cw") => 2,
                    _ => 3,
                });
            }
            let normal = ctx.skin.font(iced::font::Weight::Normal);
            let pixels = |role: TextRole| {
                f32::from(u16::try_from(role.pixels(ctx.skin.tokens())).unwrap_or(u16::MAX))
            };
            let mut column_width = Self::container_slot_cell_width(ctx.skin, ctx.window_size);
            // Keep one pixel within the cap for shaped-text rounding.
            let cap = ctx.skin.tray_caption_width_cap(column_width) - 1.0;
            for option in &options {
                column_width = column_width.max(shaped_text_width(
                    option.label.as_str(),
                    normal,
                    pixels(TextRole::Caption),
                ));
                let Some(value) = option.value.as_str() else {
                    continue;
                };
                let tile = self
                    .container_tiles
                    .iter()
                    .find(|tile| tile.slot.as_deref() == Some(value));
                if let Some(tile) = tile {
                    let summary = (!tile.summary.is_empty())
                        .then_some((tile.summary.as_str(), pixels(TextRole::Caption)));
                    column_width = column_width.max(tray_fields_width(
                        column_width,
                        cap.max(column_width),
                        (tile.caption.as_str(), pixels(TextRole::BodySmall)),
                        summary,
                        None,
                        normal,
                    ));
                }
            }
            column_width = column_width.ceil() + 1.0;
            for (position, option) in options.into_iter().enumerate() {
                let Some(value) = option.value.as_str() else {
                    continue;
                };
                let tile = self
                    .container_tiles
                    .iter()
                    .find(|tile| tile.slot.as_deref() == Some(value));
                slots = slots.push(self.container_slot_tile(
                    option.label.as_str(),
                    value,
                    tile,
                    position,
                    column_width,
                    ctx,
                ));
            }
            let leading = Self::container_tray_border(ctx.skin) + slot_gap;
            let slots = container(slots).padding(Padding::default().left(leading));
            rows = rows.push(
                OmScrollView::new(slots, ctx.skin)
                    .pan_both(true)
                    .persistent_bars(true)
                    .focus_reveal_id("containerTrayRowScroll")
                    .on_scroll(|viewport| {
                        Message::ContainerTrayRowScrolled(viewport.absolute_offset().x)
                    })
                    .height(Length::Fixed(row_height)),
            );
        } else if let Some(selector) = &context.declaration.lists {
            let live_state = ctx
                .deck
                .shown()
                .and_then(|device| ctx.deck.model().faces.get(device))
                .and_then(|faces| {
                    faces.slots.iter().find(|slot| {
                        let slot = slot.parts();
                        slot.kind == selection_kind(stage.parent)
                            && usize::try_from(slot.index.get()).ok() == Some(stage.parent.index())
                    })
                })
                .and_then(|slot| slot.parts().state_index)
                .map(|state| usize::from(state.get()));
            let shown = stage.list.unwrap_or(0);
            let mut tabs = Column::new().height(Length::Fixed(row_height));
            for (row_index, option) in selector.options.iter().enumerate() {
                let Some(value) = option.value.as_i64() else {
                    continue;
                };
                let count = self
                    .container_tiles
                    .iter()
                    .filter(|tile| tile.list.unwrap_or(0) == value)
                    .count();
                let active = live_state == Some(row_index);
                let title = format!(
                    "{} {}",
                    if active { "●" } else { "○" },
                    option.label.as_str()
                );
                let detail = format!(
                    "{}{}",
                    action_count_words(count),
                    if active { " · active" } else { "" }
                );
                let id = FocusId(format!("containerTrayList-{value}"));
                let card = OmPanelCard::new(title, detail, ctx.skin)
                    .selected(shown == value)
                    .object_name(format!("containerList_{value}"))
                    .accessible_name(option.label.as_str())
                    .focus(
                        id.clone(), // clone: the card owns the focus id while the ring query borrows it.
                        ctx.focus.is_focused(&id),
                    )
                    .ring_visible(ctx.focus.shows_ring(&id))
                    .on_press(Message::ContainerTrayList(value));
                let append = self
                    .container_tiles
                    .iter()
                    .filter(|tile| tile.list.unwrap_or(0) == value)
                    .count();
                let list = value.to_string();
                let mut semantics = Semantics::new("ContainerSwitchTabDrop", Role::Group);
                semantics.object_name = Some(format!("containerListDrop_{value}"));
                semantics.drop_target = Some(DropTargetId(container_insert_target(
                    Some(list.as_str()),
                    append,
                )));
                tabs = tabs.push(SemanticWidget::new(semantics, card));
            }
            let shown_tiles: Vec<_> = self
                .container_tiles
                .iter()
                .filter(|tile| tile.list.unwrap_or(0) == shown)
                .collect();
            let row_full = full || shown_tiles.len() >= maximum;
            let focus_suffix = shown.to_string();
            let columns = shown_tiles
                .len()
                .saturating_add(usize::from(!row_full))
                .max(1);
            let tile_rows = self.container_tile_rows(
                shown_tiles.into_iter(),
                columns,
                true,
                !row_full,
                None,
                Some(focus_suffix.as_str()),
                false,
                false,
                ctx,
            );
            let clearance = XInsertionMark::top_clearance(ctx.skin);
            let tile_rows = container(tile_rows).padding(Padding::default().top(clearance));
            let scroll_id = if shown == 0 {
                "containerSwitchScroll-0"
            } else {
                "containerSwitchScroll-1"
            };
            let tile_rows = OmScrollView::new(tile_rows, ctx.skin)
                .pan_both(true)
                .persistent_bars(true)
                .focus_reveal_id(scroll_id)
                .object_name(format!("containerSwitchScroll_{shown}"))
                .on_scroll(move |viewport| {
                    Message::ContainerSwitchScrolled(shown, viewport.absolute_offset().x)
                })
                .height(Length::Fixed(row_height));
            let mut semantics = Semantics::new("ContainerSwitchRow", Role::Group);
            semantics.object_name = Some(format!("containerSwitchRow_{shown}"));
            rows = rows.push(
                row![
                    container(tabs)
                        .width(Length::Fixed(CONTAINER_SWITCH_TAB_WIDTH))
                        .height(Length::Fixed(row_height)),
                    SemanticWidget::new(semantics, tile_rows)
                ]
                .height(Length::Fixed(row_height)),
            );
        } else {
            let showing = ctx
                .deck
                .shown()
                .and_then(|device| ctx.deck.model().faces.get(device))
                .and_then(|faces| {
                    faces.slots.iter().find(|slot| {
                        let slot = slot.parts();
                        slot.kind == selection_kind(stage.parent)
                            && usize::try_from(slot.index.get()).ok() == Some(stage.parent.index())
                    })
                })
                .and_then(|slot| slot.parts().dial.as_ref())
                .and_then(|dial| dial.active_child)
                .and_then(|child| usize::try_from(child.get()).ok());
            let columns = self
                .container_tiles
                .len()
                .saturating_add(usize::from(!full))
                .max(1);
            let tile_rows = self.container_tile_rows(
                self.container_tiles.iter(),
                columns,
                kind != ContainerKind::Random,
                !full,
                showing,
                None,
                kind == ContainerKind::MultiAction,
                matches!(kind, ContainerKind::DialStack | ContainerKind::Wheel),
                ctx,
            );
            let clearance = XInsertionMark::top_clearance(ctx.skin);
            let tile_rows = container(tile_rows).padding(Padding::default().top(clearance));
            rows = rows.push(
                OmScrollView::new(tile_rows, ctx.skin)
                    .pan_both(true)
                    .persistent_bars(true)
                    .focus_reveal_id("containerTrayRowScroll")
                    .on_scroll(|viewport| {
                        Message::ContainerTrayRowScrolled(viewport.absolute_offset().x)
                    })
                    .height(Length::Fixed(row_height)),
            );
        }
        let inset = ctx.skin.metrics().space(CONTAINER_TRAY_PADDING);
        let rows =
            container(rows).padding(Padding::default().top(inset).right(inset).bottom(inset));
        let rows = if let Some(width) = stage.captured_width {
            rows.width(Length::Fixed((width - 2.0 * edge_padding).max(0.0)))
        } else {
            rows
        };
        let list = OmChip::new(
            container(rows).width(Length::Fill),
            ChipKind::OverlayPanel,
            ctx.skin,
        );
        // The tray fades in under a veil and rises into its band; its rows
        // are clipped to the band.
        let band = Length::Fixed(self.container_tray_height(ctx.window_size, ctx.layout, ctx.skin));
        let body =
            container(iced::widget::column![header, list].spacing(ctx.skin.metrics().space(6.0)))
                .padding(
                    Padding::default()
                        .top(edge_padding)
                        .right(edge_padding)
                        .left(edge_padding),
                )
                .align_bottom(Length::Fill)
                .width(Length::Fill)
                .height(Length::Fill);
        let risen =
            iced::widget::column![Space::new().height(Length::Fixed(motion.tray_rise)), body]
                .width(Length::Fill)
                .height(Length::Fill)
                .clip(true);
        let mut veil_semantics = Semantics::new("ContainerTrayVeil", Role::Group);
        veil_semantics.object_name = Some("containerTrayVeil".to_owned());
        veil_semantics.state.opacity = f64::from(1.0 - motion.tray_alpha);
        let veil = crate::app::overlay_host::Inert::new(SemanticWidget::new(
            veil_semantics,
            fade_veil(motion.tray_alpha, Length::Fill, Length::Fill, ctx.skin),
        ));
        let stage_content = container(stack![risen, veil].width(Length::Fill).height(band))
            .width(Length::Fill)
            .height(band);
        let mut semantics = Semantics::new("ContainerTray", Role::Group);
        semantics.object_name = Some("containerTray".to_owned());
        semantics.name = Some(context.name);
        let tray = SemanticWidget::new(semantics, stage_content);
        // Keep one widget subtree across the open-to-closing transition so
        // the outer and nested scroll states remain the captured states.
        // Blank open-tray space swallows presses; the closing subtree takes
        // no input and exposes every semantic node as disabled.
        crate::app::overlay_host::Disabled::new(mouse_area(tray).on_press(Message::Swallow))
            .when(self.container_tray.is_none())
            .into()
    }
}

#[cfg(test)]
mod tests;
