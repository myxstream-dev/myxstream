//! The complete Iced `Widget` implementation for the page carousel.

use super::*;

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for CarouselWidget<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<CarouselState>()
    }

    fn state(&self) -> tree::State {
        #[cfg(any(test, feature = "test-support"))]
        static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
        tree::State::new(CarouselState {
            #[cfg(any(test, feature = "test-support"))]
            generation: NEXT_GENERATION.fetch_add(1, Ordering::Relaxed),
            // clone: the face's state remembers which page it belongs to.
            face_page: self.spec.carousel.state().settled.clone(),
            wheel: self.spec.carousel.wheel(),
            drag_active: self.spec.drag_active,
            ..CarouselState::default()
        })
    }

    fn children(&self) -> Vec<Tree> {
        self.children.iter().map(Tree::new).collect()
    }

    fn diff(&self, tree: &mut Tree) {
        let page = &self.spec.carousel.state().settled;
        let state = tree.state.downcast_mut::<CarouselState>();
        state.drag_active = self.spec.drag_active;
        state.wheel = self.spec.carousel.wheel();
        if state.face_page != *page {
            page.clone_into(&mut state.face_page);
            state.reset_pending = true;
        }
        let reset = state.reset_pending && !self.spec.drag_active;
        if reset {
            state.reset_pending = false;
        }
        tree.diff_children(&self.children);
        // A new settled page gets a fresh face (deferred while a drag is
        // shown): its keys' tree state, a press, never belonged to it.
        if reset
            && let (Some(face_tree), Some(face)) =
                (tree.children.get_mut(FACE), self.children.get(FACE))
        {
            *face_tree = Tree::new(face);
        }
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the carousel's planes, live face, pager and warp cache, laid out together"
    )]
    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let size = limits.resolve(
            Length::Fill,
            Length::Fill,
            CarouselLayout::implicit(self.spec.face),
        );
        let plane = if self.spec.device_ring {
            self.spec.face
        } else {
            Size::new(
                self.spec.face.width + 2.0 * FRAME_PADDING,
                self.spec.face.height + 2.0 * FRAME_PADDING,
            )
        };
        let front = self.spec.front.unwrap_or_else(|| {
            Rectangle::new(
                Point::new(
                    ((size.width - plane.width) * 0.5).max(0.0),
                    ((size.height - plane.height - 36.0 - PAGER_HEIGHT) * 0.5).max(0.0),
                ),
                plane,
            )
        });
        let carousel_layout = CarouselLayout::new(size, plane, front);
        let planes = self.planes(&carousel_layout);
        // FACE always occupies the canonical front rect. It is painted only
        // for the settled live plane; no off-stage sentinel participates in
        // layout or renderer clipping.
        let inset = if self.spec.device_ring {
            Vector::ZERO
        } else {
            Vector::new(FRAME_PADDING, FRAME_PADDING)
        };
        let face_origin = carousel_layout.front.position() + inset;
        let mut nodes = Vec::with_capacity(self.children.len());
        let mut child_trees = tree.children.iter_mut();
        let mut lay = |element: &mut Element<'_, Message>, limits: layout::Limits| {
            child_trees.next().map(|child_tree| {
                element
                    .as_widget_mut()
                    .layout(child_tree, renderer, &limits)
            })
        };
        let page_controls = self.page_controls(&carousel_layout);
        let pager = self.pager(&carousel_layout);
        let mut elements = self.children.iter_mut();
        let face_limits = layout::Limits::new(Size::ZERO, self.spec.face);
        let cell_limits = layout::Limits::new(Size::ZERO, Size::new(CELL, CELL));
        let face_node = elements
            .next()
            .and_then(|element| lay(element, face_limits));
        let page_control_nodes: Vec<Option<layout::Node>> = [
            Size::new(page_controls.earlier_width, PAGE_CONTROL_CELL),
            Size::new(DELETE_SIZE, DELETE_SIZE),
            Size::new(page_controls.later_width, PAGE_CONTROL_CELL),
        ]
        .into_iter()
        .map(|size| {
            elements
                .next()
                .and_then(|element| lay(element, layout::Limits::new(Size::ZERO, size)))
        })
        .collect();
        let cells: Vec<Option<layout::Node>> = (0..3)
            .map(|_| {
                elements
                    .next()
                    .and_then(|element| lay(element, cell_limits))
            })
            .collect();
        let count_node = elements.next().and_then(|element| {
            let width = if self.spec.pager_in_label_row {
                // In the label row the count ends before Move later; it
                // elides into the room left after the pager cells.
                (page_controls.later.x - PAGE_DELETE_GAP - pager.count.x).max(0.0)
            } else {
                size.width
            };
            lay(
                element,
                layout::Limits::new(Size::ZERO, Size::new(width, PAGER_HEIGHT)),
            )
        });
        let chip_nodes: Vec<Option<layout::Node>> =
            elements.map(|element| lay(element, cell_limits)).collect();
        let count_size = count_node.as_ref().map_or(Size::ZERO, layout::Node::size);
        nodes.push(face_node.map_or_else(
            || layout::Node::new(Size::ZERO),
            |node| node.move_to(face_origin),
        ));
        for (node, at) in page_control_nodes.into_iter().zip([
            page_controls.earlier,
            page_controls.delete,
            page_controls.later,
        ]) {
            nodes.push(node.map_or_else(|| layout::Node::new(Size::ZERO), |node| node.move_to(at)));
        }
        for (node, at) in cells
            .into_iter()
            .zip([pager.previous, pager.new_page, pager.next])
        {
            nodes.push(node.map_or_else(|| layout::Node::new(Size::ZERO), |node| node.move_to(at)));
        }
        nodes.push(count_node.map_or_else(
            || layout::Node::new(Size::ZERO),
            |node| {
                node.move_to(Point::new(
                    pager.count.x,
                    pager.count.y + (PAGER_HEIGHT - count_size.height) / 2.0,
                ))
            },
        ));
        for (index, node) in chip_nodes.into_iter().enumerate() {
            let x = pager.strip.x - pager.offset
                + crate::audio::support::count_f32(index) * (CELL + CELL_GAP);
            nodes.push(node.map_or_else(
                || layout::Node::new(Size::ZERO),
                |node| node.move_to(Point::new(x, pager.strip.y)),
            ));
        }
        // Warp every plane not yet painted from the live child. A settled
        // page whose frames are pending therefore keeps an identity warp.
        let scale = self.spec.scale;
        let state = tree.state.downcast_mut::<CarouselState>();
        let mut kept: HashMap<String, CachedWarp> = HashMap::with_capacity(planes.len());
        for plane in planes
            .iter()
            .filter(|plane| (!plane.painted_live || plane.new_page) && plane.opacity > 0.0)
        {
            // A side New-page plane is the ghost, not the composed
            // three-line front content.
            if plane.new_page && !plane.live && plane.theta.abs() >= PAGE_RING_STEP * 0.25 {
                continue;
            }
            // A cache miss in the app-owned raster map must not erase a page
            // already seen by this widget. Re-warp its last-good pixels for
            // the new pose until the replacement map arrives.
            let previous = state.warps.remove(&plane.page);
            let raster = if let Some(raster) = self.raster(plane) {
                previous
                    .as_ref()
                    .filter(|cached| cached.raster.id() == raster.raster().id())
                    .map_or_else(
                        || raster.retain(),
                        |cached| Arc::clone(&cached.raster), // clone: the new pose retains the page's last-good raster.
                    )
            } else {
                let Some(previous) = previous.as_ref() else {
                    continue;
                };
                Arc::clone(&previous.raster) // clone: a transient source miss retains warm page pixels.
            };
            let frame_visible = !self.spec.device_ring || plane.new_page;
            let key = warp_key(
                &raster,
                plane,
                scale,
                &self.frame,
                frame_visible,
                self.shade_color,
            );
            if let Some(cached) = previous.filter(|cached| cached.key == key) {
                // clone: the warp cache owns its page-id keys.
                kept.insert(plane.page.clone(), cached);
                continue;
            }
            let border = (!plane.new_page && frame_visible).then(|| {
                (
                    self.frame.edge_width,
                    mix(self.frame.edge, self.frame.hold_edge, plane.accent),
                )
            });
            let Some(homography) =
                Homography::from_corners(Rectangle::with_size(raster.page()), plane.corners)
            else {
                continue;
            };
            if let Some(warped) = warp_shaded(
                &raster,
                &homography,
                border,
                (!plane.detailed).then_some(self.frame.fill),
                Some((self.shade_color, plane.shade)),
                scale,
            ) {
                let base_plane = raster.base().and_then(|base| {
                    warp_shaded(
                        base,
                        &homography,
                        border,
                        (!plane.detailed).then_some(self.frame.fill),
                        Some((self.shade_color, plane.shade)),
                        scale,
                    )
                });
                // clone: the warp cache owns its page-id keys.
                kept.insert(
                    // clone: the cache key survives this frame's borrowed plane.
                    plane.page.clone(),
                    CachedWarp::new(key, warped, base_plane, raster),
                );
            }
        }
        state.warps = kept;
        let identifier_color = ring_identifier_color(self.spec.skin);
        let identifier_signature = (
            scale.to_bits(),
            u32::from_le_bytes(identifier_color.into_rgba8()),
            self.spec.skin.typography().caption,
            self.spec.skin.family(),
            self.frame.identifier_bold,
        );
        if state.identifier_signature != Some(identifier_signature) {
            state.identifier_signature = Some(identifier_signature);
            state.identifier_rasters.clear();
            state.ghost_plus_raster = None;
            state.identifier_warps.clear();
        }
        for plane in planes.iter().filter(|plane| plane.opacity > 0.0) {
            let label = &plane.label;
            if !state.identifier_rasters.contains_key(label)
                && let Some(raster) = compose_ring_identifier(
                    label,
                    plane.identifier_size,
                    self.spec.skin.tokens(),
                    identifier_color,
                    scale,
                    self.frame.identifier_bold,
                )
            {
                // clone: the raster cache owns its label key.
                state.identifier_rasters.insert(label.clone(), raster);
            }
        }
        // Keep only the labels this frame draws: a
        // resize re-elides a long name to new text.
        state.identifier_rasters.retain(|label, _| {
            planes
                .iter()
                .any(|plane| plane.opacity > 0.0 && plane.label == *label)
        });
        let ghost_plus_size = planes
            .iter()
            .find(|plane| plane.new_page && !plane.live && plane.opacity > 0.0)
            .map(|plane| plane.ghost_plus_size);
        if let Some(ghost_plus_size) = ghost_plus_size
            && state
                .ghost_plus_raster
                .as_ref()
                .is_none_or(|raster| raster.page() != ghost_plus_size)
            && let Some(raster) = compose_ring_identifier(
                "+",
                ghost_plus_size,
                self.spec.skin.tokens(),
                self.slot_plus_color,
                scale,
                false,
            )
        {
            state.ghost_plus_raster = Some(raster);
        }
        #[cfg(test)]
        if test_instrumentation_enabled() {
            TEST_PLUS_RASTERS.set((
                state.identifier_rasters.get("+").map_or(0, FaceRaster::id),
                state.ghost_plus_raster.as_ref().map_or(0, FaceRaster::id),
            ));
        }
        let mut identifier_warps = HashMap::with_capacity(planes.len());
        for plane in planes.iter().filter(|plane| plane.opacity > 0.0) {
            let Some(raster) = state.identifier_rasters.get(&plane.label) else {
                continue;
            };
            let key = projected_texture_key(raster, &plane.identifier_homography, scale);
            if let Some(cached) = state
                .identifier_warps
                .remove(&(plane.position, false))
                .filter(|cached| cached.key == key)
            {
                identifier_warps.insert((plane.position, false), cached);
            } else if let Some(warped) = warp_shaded(
                raster,
                &plane.identifier_homography,
                None,
                None,
                None,
                scale,
            ) {
                identifier_warps.insert(
                    (plane.position, false),
                    CachedProjectedTexture { key, plane: warped },
                );
            }
            if plane.new_page
                && !plane.live
                && let Some(plus) = state.ghost_plus_raster.as_ref()
            {
                let key = projected_texture_key(plus, &plane.ghost_plus_homography, scale);
                if let Some(cached) = state
                    .identifier_warps
                    .remove(&(plane.position, true))
                    .filter(|cached| cached.key == key)
                {
                    identifier_warps.insert((plane.position, true), cached);
                } else if let Some(warped) =
                    warp_shaded(plus, &plane.ghost_plus_homography, None, None, None, scale)
                {
                    identifier_warps.insert(
                        (plane.position, true),
                        CachedProjectedTexture { key, plane: warped },
                    );
                }
            }
        }
        state.identifier_warps = identifier_warps;
        let shadow_signature = u32::from_le_bytes(self.shadow_color.into_rgba8());
        if state.shadow_raster.as_ref().map(|(key, _)| *key) != Some(shadow_signature) {
            #[expect(
                clippy::cast_precision_loss,
                reason = "the fixed 128 by 32 texture dimensions are exactly represented by f32"
            )]
            let size = Size::new(SHADOW_TEXTURE_WIDTH as f32, SHADOW_TEXTURE_HEIGHT as f32);
            state.shadow_raster =
                FaceRaster::from_straight_rgba(size, &contact_shadow_texture(self.shadow_color))
                    .map(|raster| (shadow_signature, raster));
            state.shadow_warps.clear();
        }
        let mut shadow_warps = HashMap::with_capacity(planes.len());
        if let Some((_, raster)) = &state.shadow_raster {
            let source = Rectangle::with_size(raster.page());
            for plane in planes.iter().filter(|plane| plane.shadow.alpha > 0.0) {
                let Some(homography) = Homography::from_corners(source, plane.shadow.corners)
                else {
                    continue;
                };
                let key = projected_texture_key(raster, &homography, scale);
                if let Some(cached) = state
                    .shadow_warps
                    .remove(&plane.position)
                    .filter(|cached| cached.key == key)
                {
                    shadow_warps.insert(plane.position, cached);
                } else if let Some(warped) =
                    warp_shaded(raster, &homography, None, None, None, scale)
                {
                    shadow_warps.insert(
                        plane.position,
                        CachedProjectedTexture { key, plane: warped },
                    );
                }
            }
        }
        state.shadow_warps = shadow_warps;
        state.layout = Some(carousel_layout);
        layout::Node::with_children(size, nodes)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "tap, wheel, drag-hover and slot-key handlers share one ordered dispatch"
    )]
    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let state = tree.state.downcast_ref::<CarouselState>();
        let Some(carousel_layout) = state.layout else {
            return;
        };
        let planes = self.planes(&carousel_layout);
        let pager = self.pager(&carousel_layout);
        let face_live = planes.iter().any(|plane| plane.live && !plane.new_page);
        let page_controls_visible = self.page_controls_visible();
        let strip = pager.strip + Vector::new(bounds.x, bounds.y);
        for (index, ((child, child_tree), child_layout)) in self
            .children
            .iter_mut()
            .zip(tree.children.iter_mut())
            .zip(layout.children())
            .enumerate()
        {
            if ((MOVE_EARLIER..=MOVE_LATER).contains(&index) && !page_controls_visible)
                || (index >= PREVIOUS && !self.spec.page_chrome)
            {
                continue;
            }
            // Chips scrolled out of the strip take no pointer input.
            let mut child_cursor = if index >= FIRST_CHIP && !cursor.is_over(strip) {
                mouse::Cursor::Unavailable
            } else {
                cursor
            };
            // A physical face may be taller than the carousel after the
            // native editor takes space. Its overflowing dial targets must
            // not intercept the edit row below the carousel; an active drag
            // still keeps its cursor when it leaves the carousel.
            if index == FACE && !self.spec.drag_active && !cursor.is_over(bounds) {
                child_cursor = mouse::Cursor::Unavailable;
            }
            if index == FACE && !face_live {
                // The face is off screen during a flight, but a gesture that
                // began on it must still end: a release (with no cursor, so
                // never a tap) and a lost window always reach it, and while
                // the app shows a drag its moves keep reporting (the ghost
                // follows; hold-to-page lands with the drag alive).
                match event {
                    Event::Mouse(mouse::Event::ButtonReleased(_))
                    | Event::Window(iced::window::Event::Unfocused) => {
                        child_cursor = mouse::Cursor::Unavailable;
                    }
                    Event::Mouse(mouse::Event::CursorMoved { .. }) if self.spec.drag_active => {
                        child_cursor = cursor.land();
                    }
                    _ => continue,
                }
            }
            child.as_widget_mut().update(
                child_tree,
                event,
                child_layout,
                child_cursor,
                renderer,
                clipboard,
                shell,
                viewport,
            );
        }
        let local = |point: Point| Point::new(point.x - bounds.x, point.y - bounds.y);
        let state = tree.state.downcast_mut::<CarouselState>();
        match event {
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                if let Some(point) = cursor.position()
                    && carousel_layout.visuals.contains(local(point))
                    && local(point).y < carousel_layout.pager_y
                {
                    let wheel = WheelDelta::from(*delta);
                    let decision = wheel.decide(state.wheel);
                    state.wheel = decision.accumulator;
                    if decision.accepted {
                        shell.capture_event();
                    }
                    shell.publish((self.spec.on_event)(CarouselEvent::Wheel(wheel)));
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) if self.spec.drag_active => {
                if let Some(point) = cursor.land().position() {
                    if self.spec.drag_continuation {
                        shell.publish((self.spec.on_event)(CarouselEvent::DragMoved(point)));
                    } else {
                        let hover = self.neighbour_at(&carousel_layout, &planes, local(point));
                        if hover.as_deref() != self.spec.carousel.hovered_page() {
                            shell.publish((self.spec.on_event)(CarouselEvent::DragHover(hover)));
                        }
                    }
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                if !shell.is_event_captured() =>
            {
                let target = cursor
                    .position()
                    .and_then(|point| Self::tap_target(&carousel_layout, &planes, local(point)));
                if let Some(plane) = target {
                    state.pressed = Some(plane.position);
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if let Some(pressed) = state.pressed.take() {
                    let target = cursor
                        .position()
                        .and_then(|point| Self::tap_target(&carousel_layout, &planes, local(point)))
                        .filter(|plane| plane.position == pressed);
                    if let Some(plane) = target {
                        // `activate("neighbour")`.
                        let event = if plane.new_page && plane.live {
                            CarouselEvent::AddPage
                        } else {
                            CarouselEvent::Neighbour(plane.page)
                        };
                        shell.publish((self.spec.on_event)(event));
                    }
                    shell.capture_event();
                }
            }
            Event::Window(iced::window::Event::Unfocused) => state.pressed = None,
            Event::Keyboard(keyboard::Event::KeyPressed { .. })
                if self.spec.focused == Some(CarouselStop::Slot)
                    && self.spec.carousel.new_page_current()
                    && !shell.is_event_captured() =>
            {
                let Some(press) = KeyPress::from_event(event) else {
                    return;
                };
                // Ctrl+D duplicates, Return/Enter/Space create.
                let duplicate = matches!(press.key, keyboard::Key::Character(letter) if letter.eq_ignore_ascii_case("d"))
                    && press.modifiers.control();
                let created = matches!(press.named(), Some(Named::Enter | Named::Space));
                if duplicate {
                    shell.publish((self.spec.on_event)(CarouselEvent::DuplicatePage));
                    shell.capture_event();
                } else if created {
                    shell.publish((self.spec.on_event)(CarouselEvent::AddPage));
                    shell.capture_event();
                }
            }
            _ => {}
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one painter preserves the back-to-front plane and identifier ordering"
    )]
    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let state = tree.state.downcast_ref::<CarouselState>();
        let Some(carousel_layout) = state.layout else {
            return;
        };
        let offset = Vector::new(bounds.x, bounds.y);
        let planes = self.planes(&carousel_layout);
        #[cfg(feature = "instrument")]
        if tracing::enabled!(target: "myxstream::instrument::carousel", tracing::Level::TRACE) {
            if planes.is_empty() {
                tracing::trace!(
                    target: "myxstream::instrument::carousel",
                    page = "",
                    theta = 0.0,
                    branch = PaintBranch::None.as_str(),
                    raster = "none",
                    "carousel frame"
                );
            } else {
                for plane in &planes {
                    tracing::trace!(
                        target: "myxstream::instrument::carousel",
                        page = %plane.page,
                        theta = plane.theta,
                        branch = paint_branch(plane, state).as_str(),
                        raster = raster_source(plane, state),
                        unresolved = raster_unresolved(plane, state),
                        "carousel plane"
                    );
                }
            }
        }
        let frame_style = &self.frame;
        let visuals = if self.spec.paint_beyond {
            *viewport
        } else {
            carousel_layout.visuals + offset
        };
        let children: Vec<_> = layout
            .children()
            .zip(&tree.children)
            .zip(&self.children)
            .collect();
        if let Some(visible_visuals) = visuals.intersection(viewport) {
            renderer.with_layer(visible_visuals, |renderer| {
                // Slots paint back-to-front as complete units. The settled
                // front is deepest-nearest and therefore paints last, so no
                // side plane or label can cross its chassis. Each unit has its
                // own layer because iced batches quads, images and text by class
                // within a layer rather than preserving individual draw calls.
                for plane in &planes {
                    let plane_visuals = if plane.live {
                        Some(visible_visuals)
                    } else {
                        self.spec
                            .side_clip
                            .map_or(visible_visuals, |clip| clip + offset)
                            .intersection(&visible_visuals)
                    };
                    let Some(plane_visuals) = plane_visuals else {
                        continue;
                    };
                    renderer.with_layer(plane_visuals, |renderer| {
                        let opacity = narrow(plane.opacity);
                        // The current page surface remains opaque while its
                        // workbench chrome fades. This mirrors the mounted
                        // live child for held rasters and the chassis fallback.
                        let surface_opacity = if plane.live && !plane.new_page {
                            1.0
                        } else {
                            opacity
                        };
                        let affordances_opacity = if plane.live {
                            surface_opacity * self.spec.affordances_alpha
                        } else {
                            opacity
                        };
                        if let Some(shadow) = state
                            .shadow_warps
                            .get(&plane.position)
                            .filter(|_| plane.shadow.alpha > 0.0)
                        {
                            if let Some(handle) = &shadow.plane.handle {
                                // clone: the renderer owns the safe complete shadow handle.
                                let handle = handle.clone();
                                let image =
                                    image_core::Image::new(handle).opacity(plane.shadow.alpha);
                                renderer.draw_image(
                                    image,
                                    shadow.plane.bounds + offset,
                                    plane_visuals,
                                );
                            } else {
                                for tile in &shadow.plane.tiles {
                                    // clone: the renderer owns one safe shadow upload band.
                                    let handle = tile.handle.clone();
                                    let image =
                                        image_core::Image::new(handle).opacity(plane.shadow.alpha);
                                    renderer.draw_image(image, tile.bounds + offset, plane_visuals);
                                }
                            }
                        }
                        // The fully opaque live DeckPlate supplies its own rounded
                        // chassis. Every other near plane gets the same rounded
                        // last-resort chassis beneath its content.
                        if !plane.painted_live && plane.theta.abs() < PI * 0.5 && opacity > 0.0 {
                            renderer.with_translation(offset, |renderer| {
                                let mut chassis = Frame::new(renderer, bounds.size());
                                let reverse_front = plane.live
                                    && !plane.new_page
                                    && (self.spec.external_front_edges
                                        || self.spec.affordances_alpha < 1.0
                                            && !self.spec.landing_morph);
                                let (edge, edge_width) = if reverse_front {
                                    let hero = self.spec.skin.style().hero(self.spec.skin);
                                    let mut edge = hero.chassis_edge;
                                    if self.spec.external_front_edges {
                                        edge.a = 0.0;
                                    }
                                    (edge, hero.chassis_edge_width)
                                } else {
                                    (
                                        mix(frame_style.edge, frame_style.hold_edge, plane.accent),
                                        frame_style.edge_width,
                                    )
                                };
                                paint_plane_chassis(
                                    &mut chassis,
                                    plane,
                                    self.spec.chassis_corner_radius,
                                    frame_style.fill,
                                    edge,
                                    self.shade_color,
                                    edge_width,
                                    surface_opacity,
                                );
                                if plane.live
                                    && !plane.new_page
                                    && !state.warps.contains_key(&plane.page)
                                    && let Some(device) = self.spec.device_faces
                                {
                                    paint_plane_dial_fills(
                                        &mut chassis,
                                        plane,
                                        &self.spec.fallback_dials,
                                        device.dial_fill,
                                        surface_opacity,
                                    );
                                }
                                renderer.draw_geometry(chassis.into_geometry());
                            });
                        }
                        if plane.painted_live {
                            if let Some(((child_layout, child_tree), child)) = children.get(FACE) {
                                child.as_widget().draw(
                                    child_tree,
                                    renderer,
                                    theme,
                                    style,
                                    *child_layout,
                                    cursor,
                                    viewport,
                                );
                            }
                        } else {
                            let cached = state.warps.get(&plane.page).filter(|_| opacity > 0.0);
                            let rigid_ghost = rigid_ghost_copy_visible(
                                plane.new_page,
                                plane.live,
                                cached.is_some(),
                                plane.theta,
                            );
                            if let Some(cached) = cached {
                                let split_affordances = plane.live
                                    && !plane.new_page
                                    && self.spec.affordances_alpha < 1.0
                                    && cached.base_plane.is_some();
                                if split_affordances && let Some(base) = &cached.base_plane {
                                    draw_warped_plane(
                                        renderer,
                                        base,
                                        offset,
                                        plane_visuals,
                                        surface_opacity,
                                    );
                                }
                                draw_warped_plane(
                                    renderer,
                                    &cached.plane,
                                    offset,
                                    plane_visuals,
                                    surface_opacity
                                        * if split_affordances {
                                            self.spec.affordances_alpha
                                        } else {
                                            1.0
                                        },
                                );
                                // The plane's outlines are stroked in screen
                                // pixels along its projected edges, above the warped pixels (a later layer:
                                // iced batches images above paths in one layer).
                                let outlines = cached.raster.outlines();
                                if !outlines.is_empty() && plane.detailed {
                                    renderer.with_layer(plane_visuals, |renderer| {
                                        renderer.with_translation(offset, |renderer| {
                                            let mut outline_look = OutlineLook::of(self.spec.skin);
                                            if plane.live && !self.spec.external_front_edges {
                                                outline_look.width = outline_look.front_width;
                                            }
                                            let geometry = cached.outline_geometry(
                                                renderer,
                                                bounds.size(),
                                                plane,
                                                if plane.live && self.spec.external_front_edges {
                                                    0.0
                                                } else {
                                                    surface_opacity
                                                },
                                                outline_look,
                                                (plane.live && self.spec.landing_morph)
                                                    .then_some(self.spec.current_outline)
                                                    .flatten(),
                                                self.spec.affordances_alpha,
                                                self.spec.landing_morph,
                                                if plane.live && self.spec.landing_morph {
                                                    &self.spec.drop_affordances
                                                } else {
                                                    &[]
                                                },
                                            );
                                            renderer.draw_geometry(geometry);
                                            if plane.live && !self.spec.landing_morph {
                                                renderer.with_layer(
                                                    Rectangle::with_size(bounds.size()),
                                                    |renderer| {
                                                        paint_front_affordances(
                                                            renderer,
                                                            plane,
                                                            cached.raster.outlines(),
                                                            cached.raster.page(),
                                                            outline_look,
                                                            self.spec.current_outline,
                                                            self.spec.affordances_alpha,
                                                            &self.spec.drop_affordances,
                                                        );
                                                    },
                                                );
                                            }
                                        });
                                    });
                                }
                            }
                            if plane.new_page && (cached.is_none() || rigid_ghost) && opacity > 0.0
                            {
                                renderer.with_translation(offset, |renderer| {
                                    let mut ghost = Frame::new(renderer, bounds.size());
                                    paint_new_page_ghost(
                                        &mut ghost,
                                        plane,
                                        self.slot_ground,
                                        self.slot_frame,
                                        self.slot_plus_color,
                                        opacity,
                                        plane.live,
                                    );
                                    renderer.draw_geometry(ghost.into_geometry());
                                });
                            }
                            if plane.new_page
                                && rigid_ghost
                                && opacity > 0.0
                                && let Some(plus) =
                                    state.identifier_warps.get(&(plane.position, true))
                            {
                                let plus_opacity = rigid_copy_opacity(
                                    plane.theta,
                                    1.0,
                                    SIDE_IDENTIFIER_ALPHA,
                                    self.spec.plane_alpha(plane.theta),
                                );
                                if let Some(handle) = &plus.plane.handle {
                                    // clone: the renderer owns the safe complete plus handle.
                                    let handle = handle.clone();
                                    let image =
                                        image_core::Image::new(handle).opacity(plus_opacity);
                                    renderer.draw_image(
                                        image,
                                        plus.plane.bounds + offset,
                                        plane_visuals,
                                    );
                                } else {
                                    for tile in &plus.plane.tiles {
                                        // clone: the renderer owns one safe plus upload band.
                                        let handle = tile.handle.clone();
                                        let image =
                                            image_core::Image::new(handle).opacity(plus_opacity);
                                        renderer.draw_image(
                                            image,
                                            tile.bounds + offset,
                                            plane_visuals,
                                        );
                                    }
                                }
                            }
                            if plane.live
                                && plane.new_page
                                && self.spec.shows_focus(&CarouselStop::Slot)
                            {
                                // `visual.activeFocus`: a 2 px accent frame.
                                let mut ring = frame_style.slot_ring;
                                ring.color.a *= self.spec.affordances_alpha;
                                paint_ring(renderer, plane.projected + offset, &ring);
                            }
                        }

                        if opacity > 0.0
                            && let Some(identifier) =
                                state.identifier_warps.get(&(plane.position, false))
                        {
                            let identifier_opacity = if plane.live {
                                affordances_opacity
                            } else {
                                rigid_copy_opacity(
                                    plane.theta,
                                    self.spec.affordances_alpha,
                                    self.side_identifier_alpha(state, plane),
                                    self.spec.plane_alpha(plane.theta),
                                )
                            };
                            if let Some(handle) = &identifier.plane.handle {
                                // clone: the renderer owns the safe complete label handle.
                                let handle = handle.clone();
                                let image =
                                    image_core::Image::new(handle).opacity(identifier_opacity);
                                renderer.draw_image(
                                    image,
                                    identifier.plane.bounds + offset,
                                    plane_visuals,
                                );
                            } else {
                                for tile in &identifier.plane.tiles {
                                    // clone: the renderer owns one safe label upload band.
                                    let handle = tile.handle.clone();
                                    let image =
                                        image_core::Image::new(handle).opacity(identifier_opacity);
                                    renderer.draw_image(image, tile.bounds + offset, plane_visuals);
                                }
                            }
                        }
                    });
                }
            });
        }
        let strip = self.pager(&carousel_layout).strip + offset;
        let draw_child = |renderer: &mut iced::Renderer, index: usize| {
            if let Some(((child_layout, child_tree), child)) = children.get(index) {
                child.as_widget().draw(
                    child_tree,
                    renderer,
                    theme,
                    style,
                    *child_layout,
                    cursor,
                    viewport,
                );
            }
        };
        if self.page_controls_visible() {
            for index in MOVE_EARLIER..=MOVE_LATER {
                draw_child(renderer, index);
            }
        }
        if self.spec.page_chrome {
            for index in PREVIOUS..FIRST_CHIP.min(children.len()) {
                draw_child(renderer, index);
            }
        }
        // `clip: true` on the chip strip: one layer, and only when the chips
        // overflow it (a layer is a full-frame mask on tiny-skia).
        let chips = FIRST_CHIP..children.len();
        // clone: the range is scanned here and iterated again below.
        let overflow = chips.clone().any(|index| {
            children.get(index).is_some_and(|((chip, _), _)| {
                let chip = chip.bounds();
                chip.x < strip.x || chip.x + chip.width > strip.x + strip.width
            })
        });
        if self.spec.page_chrome && overflow {
            if let Some(layer) = strip.intersection(viewport) {
                renderer.with_layer(layer, |renderer| {
                    for index in chips {
                        draw_child(renderer, index);
                    }
                });
            }
        } else if self.spec.page_chrome {
            for index in chips {
                draw_child(renderer, index);
            }
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one traversal reports the carousel's semantic children in display order"
    )]
    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let bounds = layout.bounds();
        let state = tree.state.downcast_ref::<CarouselState>();
        let Some(carousel_layout) = state.layout else {
            return;
        };
        let offset = Vector::new(bounds.x, bounds.y);
        let carousel = self.spec.carousel;
        let slots = self.spec.slots;
        let planes = self.planes(&carousel_layout);
        // Each side identifier's opacity, read before the children are borrowed.
        let side_alphas: HashMap<i32, f32> = planes
            .iter()
            .map(|plane| (plane.position, self.side_identifier_alpha(state, plane)))
            .collect();
        let mut root = Semantics::new("XPageCarousel", Role::Group);
        root.object_name = Some("pageCarousel".to_owned());
        // The reducer's `source` member is observable after input (for
        // example `keyboard`), not the component's page-model
        // binding.
        root.state.source = Some(carousel.state().source.as_dump_label().to_owned());
        #[cfg(any(test, feature = "test-support"))]
        if test_instrumentation_enabled() {
            root.state.count = i64::try_from(state.generation).ok();
        }
        root.name = Some(format!(
            "Pages for {}",
            if self.spec.profile.is_empty() {
                "selected profile"
            } else {
                self.spec.profile
            }
        ));
        root.description = Some(announcement(slots, &carousel.state().settled));
        root.state.active_focus = self.spec.focused.is_some();
        root.state.opacity = f64::from(self.spec.chrome_alpha);
        // `Accessible.onPreviousPageAction`/`onNextPageAction`:
        // `requestAdjacent(∓1, "accessibility")`, which nudges at an end, so both always apply.
        root.actions.previous_page = true;
        root.actions.next_page = true;
        root.state.current_index = carousel
            .current_index(slots)
            .and_then(|index| i64::try_from(index).ok())
            .or(Some(-1));
        let (ground, slot_ground) = (self.frame.fill, self.slot_ground);
        let count_width = layout
            .children()
            .nth(COUNT)
            .map_or(0.0, |count| count.bounds().width);
        let pager = self.pager(&carousel_layout);
        let rasters = self.spec.rasters.as_ref();
        let slot_focus = self.spec.id(&CarouselStop::Slot);
        let slot_focused = self.spec.focused == Some(CarouselStop::Slot);
        let page_controls_visible = self.page_controls_visible();
        let page_controls = self.page_controls(&carousel_layout);
        let layouts: Vec<Layout<'_>> = layout.children().collect();
        let mut children: Vec<_> = self
            .children
            .iter_mut()
            .zip(tree.children.iter_mut())
            .zip(layouts)
            .map(Some)
            .collect();
        let mut face = children.get_mut(FACE).and_then(Option::take);
        let chip_count = children.len().saturating_sub(FIRST_CHIP);
        let child_count = children.len();
        operation.custom(None, bounds, &mut root);
        operation.traverse(&mut |operation| {
            if page_controls_visible {
                let row = Rectangle::new(
                    page_controls.earlier,
                    Size::new(
                        page_controls.later.x + page_controls.later_width - page_controls.earlier.x,
                        PAGE_CONTROL_CELL,
                    ),
                ) + offset;
                operation.custom(None, row, &mut node("QQuickRow", Some("pageControlsRow")));
                operation.traverse(&mut |operation| {
                    for index in MOVE_EARLIER..=MOVE_LATER {
                        if let Some(Some(((child, child_tree), child_layout))) =
                            children.get_mut(index)
                        {
                            child.as_widget_mut().operate(
                                child_tree,
                                *child_layout,
                                renderer,
                                operation,
                            );
                        }
                    }
                });
            }
            let mut visuals = node("QQuickItem", Some("pageCarouselVisuals"));
            visuals.state.clip = true;
            operation.custom(None, carousel_layout.visuals + offset, &mut visuals);
            operation.traverse(&mut |operation| {
                for plane in &planes {
                    let projected = plane.projected + offset;
                    let projected = if plane.live {
                        Some(projected)
                    } else {
                        self.spec
                            .side_clip
                            .map(|clip| clip + offset)
                            .map_or(Some(projected), |clip| projected.intersection(&clip))
                    };
                    let Some(projected) = projected else {
                        continue;
                    };
                    let mut item = node(
                        "QQuickItem",
                        Some(&if plane.new_page {
                            "newPageSlot".to_owned()
                        } else {
                            format!("pageVisual_{}", plane.page)
                        }),
                    );
                    item.role = Role::Button;
                    item.state.opacity = plane.opacity;
                    #[cfg(feature = "instrument")]
                    {
                        item.state.source = Some(paint_branch(plane, state).as_str().to_owned());
                        item.state.value = Some(crate::semantics::SemanticValue::Text(
                            raster_source(plane, state).to_owned(),
                        ));
                    }
                    #[cfg(all(not(feature = "instrument"), any(test, feature = "test-support")))]
                    if test_instrumentation_enabled() {
                        item.state.source = Some(paint_branch(plane, state).as_str().to_owned());
                        item.state.value = Some(crate::semantics::SemanticValue::Text(
                            raster_source(plane, state).to_owned(),
                        ));
                    }
                    item.state.z = f64::from(plane.position);
                    item.name = if plane.new_page {
                        Some("New page".to_owned())
                    } else if plane.neighbour {
                        Some(format!("Go to {}", announcement(slots, &plane.page)))
                    } else {
                        None
                    };
                    item.actions.press = plane.neighbour || (plane.new_page && plane.live);
                    if self.spec.drag_active && plane.neighbour && !plane.new_page {
                        item.drop_target =
                            Some(DropTargetId(format!("carousel-page:{}", plane.page)));
                    }
                    if plane.new_page && plane.live {
                        item.focus.clone_from(&slot_focus);
                        item.actions.focus = true;
                        item.state.active_focus = slot_focused;
                    }
                    operation.custom(None, projected, &mut item);
                    operation.traverse(&mut |operation| {
                        let label = &plane.label;
                        let mut identifier = node(
                            "QQuickText",
                            Some(&format!("pageIdentifier_{}", plane.page)),
                        );
                        identifier.role = Role::Text;
                        // The accessible name is the whole display name; the
                        // text is what the plate shows, elided to its room.
                        identifier.name = Some(ring_identifier(slots, &plane.page));
                        identifier.state.text = Some(label.clone()); // clone: text and measured bounds share the label.
                        identifier.state.opacity = if plane.live {
                            plane.opacity * f64::from(self.spec.affordances_alpha)
                        } else {
                            f64::from(rigid_copy_opacity(
                                plane.theta,
                                self.spec.affordances_alpha,
                                side_alphas
                                    .get(&plane.position)
                                    .copied()
                                    .unwrap_or(self.frame.side_identifier_alpha),
                                self.spec.plane_alpha(plane.theta),
                            ))
                        };
                        let width =
                            super::super::nodes::text_width(label, caption_pixels(self.spec.skin));
                        let identifier_bounds = Rectangle::new(
                            Point::new(
                                plane.identifier.center_x() - width * 0.5,
                                plane.identifier.center_y() - IDENTIFIER_HEIGHT * 0.5,
                            ),
                            Size::new(width, IDENTIFIER_HEIGHT),
                        );
                        let identifier_bounds = identifier_bounds + offset;
                        let identifier_bounds = if plane.live {
                            Some(identifier_bounds)
                        } else {
                            self.spec
                                .side_clip
                                .map(|clip| clip + offset)
                                .map_or(Some(identifier_bounds), |clip| {
                                    identifier_bounds.intersection(&clip)
                                })
                        };
                        if let Some(identifier_bounds) = identifier_bounds {
                            operation.custom(None, identifier_bounds, &mut identifier);
                        }
                        if plane.new_page {
                            let mut slot_ground =
                                rectangle_semantics(Some("newPageSlotGround"), slot_ground);
                            operation.custom(None, projected, &mut slot_ground);
                            let mut page_loader =
                                node("QQuickLoader", Some(&format!("pageFace_{}", plane.page)));
                            page_loader.state.enabled = false;
                            operation.custom(None, projected, &mut page_loader);
                            if let Some(raster) =
                                rasters.and_then(RasterSource::slot).map(RasterRef::raster)
                                && let Some(homography) = Homography::from_corners(
                                    Rectangle::with_size(raster.page()),
                                    plane.corners,
                                )
                            {
                                project_nodes(operation, raster.nodes(), &homography, offset);
                            }
                            return;
                        }
                        let mut frame =
                            rectangle_semantics(Some(&format!("pageFrame_{}", plane.page)), ground);
                        frame.state.color = Some(SemanticColor::from_iced(ground));
                        operation.custom(None, projected, &mut frame);
                        if plane.live {
                            let face_rect = carousel_layout.front + offset;
                            let mut loader =
                                node("QQuickLoader", Some(&format!("pageFace_{}", plane.page)));
                            loader.state.enabled = true;
                            operation.custom(None, face_rect, &mut loader);
                            operation.traverse(&mut |operation| {
                                if let Some(((child, child_tree), child_layout)) = face.as_mut() {
                                    child.as_widget_mut().operate(
                                        child_tree,
                                        *child_layout,
                                        renderer,
                                        operation,
                                    );
                                }
                            });
                        } else if let Some(raster) = rasters
                            .and_then(|rasters| rasters.page(&plane.page))
                            .map(RasterRef::raster)
                            && let Some(homography) = Homography::from_corners(
                                Rectangle::with_size(raster.page()),
                                plane.corners,
                            )
                        {
                            project_nodes(operation, raster.nodes(), &homography, offset);
                        }
                    });
                }
            });
            if self.spec.page_chrome {
                let row = Rectangle::new(
                    pager.previous,
                    Size::new(pager.count.x + count_width - pager.previous.x, PAGER_HEIGHT),
                ) + offset;
                operation.custom(
                    None,
                    row,
                    &mut node("QQuickRow", Some("pageCarouselControls")),
                );
                operation.traverse(&mut |operation| {
                    let mut emit = |index: usize, operation: &mut dyn Operation| {
                        if let Some(Some(((child, child_tree), child_layout))) =
                            children.get_mut(index)
                        {
                            child.as_widget_mut().operate(
                                child_tree,
                                *child_layout,
                                renderer,
                                operation,
                            );
                        }
                    };
                    emit(PREVIOUS, operation);
                    let mut strip = node("QQuickListView", Some("pageChipStrip"));
                    strip.state.clip = true;
                    strip.state.current_index = if carousel.new_page_current() {
                        Some(-1)
                    } else {
                        carousel
                            .current_index(slots)
                            .and_then(|index| i64::try_from(index).ok())
                    };
                    strip.state.count = i64::try_from(chip_count).ok();
                    operation.custom(None, pager.strip + offset, &mut strip);
                    operation.traverse(&mut |operation| {
                        for index in FIRST_CHIP..child_count {
                            emit(index, operation);
                        }
                    });
                    emit(NEW_PAGE, operation);
                    emit(NEXT, operation);
                    operation.custom(
                        None,
                        Rectangle::new(pager.spacer, Size::new(COUNT_SPACER, PAGER_HEIGHT))
                            + offset,
                        &mut node("QQuickItem", None),
                    );
                    emit(COUNT, operation);
                });
            }
        });
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let controls_visible = self.page_controls_visible();
        layout
            .children()
            .zip(&tree.children)
            .zip(&self.children)
            .enumerate()
            .filter(|(index, _)| {
                (controls_visible || !(MOVE_EARLIER..=MOVE_LATER).contains(index))
                    && (self.spec.page_chrome || *index < PREVIOUS)
            })
            .map(|(_, ((child_layout, child_tree), child))| {
                child.as_widget().mouse_interaction(
                    child_tree,
                    child_layout,
                    cursor,
                    viewport,
                    renderer,
                )
            })
            .max()
            .unwrap_or_default()
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        // The live face's keys and the cells record their window
        // translation here.
        overlay::from_children(
            &mut self.children,
            tree,
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}
