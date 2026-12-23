//! Strip drawing, hit testing and widget event routing.

use iced::advanced::graphics::geometry::Renderer as _;
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Renderer as _};
use iced::advanced::svg::{Renderer as _, Svg};
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, mouse, overlay};
use iced::keyboard::{self, key::Named};
use iced::{Color, Element, Event, Length, Point, Rectangle, Size, Vector, window};

use super::super::canvas::{
    CONTROL_DRAG_THRESHOLD, CanvasKey, DragGesture, GestureStep, canvas_key,
};
use super::super::key::{draw_face, u32_f32};
use super::super::nodes::{image_node, node};
use super::super::style::{StripZoneState, StripZoneStyle, paint, paint_opacity};
use super::{
    LABEL_GAP, LABEL_HEIGHT, StripEvent, StripGeometry, XTouchStrip, device, trigger_feedback_band,
    trigger_feedback_bounds, zone_face_bounds,
};
use crate::audio::support::rectangle_semantics;
use crate::drag::DropTargetId;
use crate::om::KeyPress;
use crate::om::control::faded;
use crate::semantics::{Role, SemanticColor, Semantics};

#[derive(Debug, Default)]
struct StripState {
    gesture: DragGesture,
    pressed_zone: Option<usize>,
    hovered_zone: Option<usize>,
    translation: Vector,
    /// The display rectangle last published as [`StripEvent::DisplayPlaced`].
    placed: Option<Rectangle>,
}

pub(super) struct StripWidget<'a> {
    pub(super) strip: XTouchStrip<'a>,
    /// The skin's decorations of each zone.
    pub(super) zones: Vec<StripZoneStyle>,
    /// The zones' fallback lines, then the dial labels.
    pub(super) children: Vec<Element<'a, StripEvent>>,
}

impl StripWidget<'_> {
    /// The landing morph's display box and zone dividers, stroked exactly as
    /// the set-up hero strokes its Ready strip: one solid outline of the
    /// workbench width.
    fn paint_landing_outline(
        &self,
        renderer: &mut iced::Renderer,
        geometry: &StripGeometry,
        color: Color,
        viewport: &Rectangle,
    ) {
        let width = self.frame().width;
        // The hero draws the registry's exact window, not the live strip's
        // rounded display height; the morph starts from the hero's box.
        let (native_width, native_height) = self.strip.native;
        let exact_height = if native_width > 0 {
            geometry.display.width * u32_f32(native_height) / u32_f32(native_width)
        } else {
            geometry.display.height
        };
        let display = Rectangle::new(
            geometry.display.position(),
            Size::new(geometry.display.width, exact_height),
        );
        let (centre, radius) = super::super::style::outline_centre(display, width, self.radius());
        let spill = super::super::style::outline_spill(width);
        let origin = Point::new(display.x.floor() - spill, display.y.floor() - spill);
        let mut frame = iced::widget::canvas::Frame::new(
            renderer,
            display.size() + Size::new(1.0, 1.0) * (2.0 * spill + 1.0),
        );
        let stroke = || {
            iced::widget::canvas::Stroke::default()
                .with_width(width)
                .with_color(color)
        };
        frame.stroke(
            &iced::widget::canvas::Path::rounded_rectangle(
                Point::new(centre.x - origin.x, centre.y - origin.y),
                centre.size(),
                iced::border::Radius::from(radius),
            ),
            stroke(),
        );
        for zone in geometry.zones.iter().skip(1) {
            let x = zone.x - origin.x;
            frame.stroke(
                &iced::widget::canvas::Path::line(
                    Point::new(x, display.y - origin.y),
                    Point::new(x, display.y - origin.y + display.height),
                ),
                stroke(),
            );
        }
        let outline = frame.into_geometry();
        let Some(layer) = display.expand(spill).intersection(viewport) else {
            return;
        };
        renderer.with_layer(layer, |renderer| {
            renderer.with_translation(Vector::new(origin.x, origin.y), |renderer| {
                renderer.draw_geometry(outline);
            });
        });
    }

    /// The slot outline's inner corner radius: the key's.
    fn radius(&self) -> f32 {
        self.strip.skin.style().hero(self.strip.skin).key_radius
    }

    /// How far the panel's widest outline stroke reaches outside it.
    fn spill(&self) -> f32 {
        let style = self
            .strip
            .skin
            .style()
            .strip_zone(self.strip.skin, StripZoneState::default());
        super::super::style::outline_spill(style.frame.width.max(style.current.width))
    }

    /// The panel's resting outline, as the skin gives it.
    fn resting_frame(&self) -> crate::style::Stroke {
        self.strip
            .skin
            .style()
            .strip_zone(self.strip.skin, StripZoneState::default())
            .frame
    }

    /// The panel's resting outline, faded with the landing. During the
    /// reverse glide the plate keeps the neutral outer edge underneath it.
    fn frame(&self) -> crate::style::Stroke {
        self.faded(self.resting_frame())
    }

    fn faded(&self, mut stroke: crate::style::Stroke) -> crate::style::Stroke {
        stroke.color = faded(stroke.color, self.strip.affordances_alpha);
        stroke
    }

    /// Whether the display's own stop has focus, which marks the whole
    /// panel.
    fn panel_current(&self) -> bool {
        self.strip.display_visible && self.strip.background_focused
    }

    /// The whole panel's outline: the current stroke while the display's
    /// own stop has focus, else the frame.
    /// The whole panel's outline stroke and its dividers' colour: the
    /// current stroke on the chassis with display ink inside the display
    /// while the panel is current, else the resting frame for both.
    fn panel_strokes(&self) -> (crate::style::Stroke, Color) {
        if self.panel_current() {
            let zone = self
                .strip
                .skin
                .style()
                .strip_zone(self.strip.skin, StripZoneState::default());
            let outline = self.faded(zone.current);
            let divider = self
                .faded(crate::style::Stroke::new(
                    zone.current.width,
                    zone.current_divider,
                ))
                .color;
            (outline, divider)
        } else {
            let frame = self.frame();
            (frame, frame.color)
        }
    }

    /// The zones whose run of the outline is the current stroke: the
    /// current zone, and the zone a drag may drop on.
    fn marked_zones(&self) -> impl Iterator<Item = usize> + '_ {
        let count = self.strip.zones.len();
        self.strip
            .current
            .into_iter()
            .chain(
                self.strip
                    .drop_hot
                    .filter(|hot| Some(*hot) != self.strip.current),
            )
            .filter(move |index| *index < count)
    }

    /// A zone's corners: the panel's far ends are rounded, its inner
    /// corners square.
    fn zone_corners(&self, index: usize, radius: f32) -> iced::border::Radius {
        let last = index + 1 == self.strip.zones.len();
        let left = if index == 0 { radius } else { 0.0 };
        let right = if last { radius } else { 0.0 };
        iced::border::Radius {
            top_left: left,
            top_right: right,
            bottom_right: right,
            bottom_left: left,
        }
    }

    /// The panel outline and its dividers in `stroke`: the whole panel, or only zone `index`'s run of it (its top and
    /// bottom, its far-end corner, the divider on each side), clipped to
    /// the zone's column so the run joins the resting strokes cleanly.
    fn paint_panel_outline(
        &self,
        renderer: &mut iced::Renderer,
        geometry: &StripGeometry,
        stroke: crate::style::Stroke,
        divider_color: Color,
        index: Option<usize>,
        viewport: &Rectangle,
    ) {
        let (quad, outline) =
            super::super::style::outline_quad(geometry.display, stroke, self.radius());
        let half = stroke.width / 2.0;
        let divider = |x: f32| {
            Rectangle::new(
                Point::new(x - half, geometry.display.y),
                Size::new(stroke.width, geometry.display.height),
            )
        };
        let mark = crate::om::control::Decoration::fill(
            crate::om::control::Target::Whole,
            crate::om::control::Paint::Fixed(divider_color),
        );
        let Some(index) = index else {
            paint(renderer, quad, &outline);
            for zone in geometry.zones.iter().skip(1) {
                paint(renderer, divider(zone.x), &mark);
            }
            return;
        };
        let Some(zone) = geometry.zones.get(index) else {
            return;
        };
        let last = index + 1 == geometry.zones.len();
        let left = if index == 0 { quad.x } else { zone.x - half };
        let right = if last {
            quad.x + quad.width
        } else {
            zone.x + zone.width + half
        };
        let column = Rectangle::new(
            Point::new(left, quad.y),
            Size::new(right - left, quad.height),
        );
        let Some(layer) = column.intersection(viewport) else {
            return;
        };
        renderer.with_layer(layer, |renderer| {
            paint(renderer, quad, &outline);
            if index > 0 {
                paint(renderer, divider(zone.x), &mark);
            }
            if !last {
                paint(renderer, divider(zone.x + zone.width), &mark);
            }
        });
    }

    fn geometry(&self, origin: Point) -> StripGeometry {
        let strip = &self.strip;
        StripGeometry::new(
            origin,
            strip.display_width,
            strip.native.0,
            strip.native.1,
            strip.zones.len(),
        )
    }

    fn dial_targets(&self, origin: Point) -> Vec<Rectangle> {
        self.strip
            .dial_targets
            .as_ref()
            .map_or_else(Vec::new, |targets| {
                targets
                    .iter()
                    .map(|target| *target + Vector::new(origin.x, origin.y))
                    .collect()
            })
    }

    /// Whether physical knobs replace the touch segments as the zones
    /// (Studio's encoders, [`XTouchStrip::dials_only`]).
    fn knob_targets(&self) -> bool {
        self.physical_dials() && !self.strip.display_visible
    }

    fn knob_has_menu(&self, index: usize) -> bool {
        self.knob_targets()
            || self
                .strip
                .interactive_knobs
                .get(index)
                .copied()
                .unwrap_or(false)
    }

    /// Zone `index`'s pointer target: its segment, or its knob on a strip
    /// without a display.
    fn target(
        &self,
        index: usize,
        geometry: &StripGeometry,
        dials: &[Rectangle],
    ) -> Option<Rectangle> {
        if self.knob_targets() {
            dials.get(index).copied()
        } else if self.strip.display_visible {
            geometry.zones.get(index).copied()
        } else {
            None
        }
    }

    /// Whether a secondary press on a zone asks for its slot's menu (a
    /// dial's or the Infobar's) rather than the display's
    /// background picker.
    fn zone_menus(&self) -> bool {
        self.physical_dials() || self.strip.display_only
    }

    fn hit_zone(
        &self,
        cursor: mouse::Cursor,
        geometry: &StripGeometry,
        dials: &[Rectangle],
        primary: bool,
    ) -> Option<(usize, Point)> {
        (0..self.strip.zones.len()).find_map(|index| {
            dials
                .get(index)
                .filter(|_| primary || self.knob_has_menu(index))
                .and_then(|target| cursor.position_over(*target))
                .or_else(|| {
                    self.target(index, geometry, dials)
                        .and_then(|target| cursor.position_over(target))
                })
                .map(|at| (index, at))
        })
    }

    fn over_zone(
        &self,
        index: usize,
        cursor: mouse::Cursor,
        geometry: &StripGeometry,
        dials: &[Rectangle],
    ) -> bool {
        dials
            .get(index)
            .is_some_and(|target| cursor.is_over(*target))
            || self
                .target(index, geometry, dials)
                .is_some_and(|target| cursor.is_over(target))
    }

    fn size(&self, geometry: &StripGeometry) -> Size {
        if self.strip.display_only {
            return geometry.display.size();
        }
        let Some(targets) = &self.strip.dial_targets else {
            return if self.strip.captions {
                geometry.size
            } else {
                geometry.display.size()
            };
        };
        targets
            .iter()
            .fold(geometry.display.size(), |size, target| {
                Size::new(
                    size.width.max(target.x + target.width),
                    size.height.max(target.y + target.height),
                )
            })
    }

    fn physical_dials(&self) -> bool {
        self.strip.dial_targets.is_some()
    }

    fn occupied(&self, index: usize) -> bool {
        self.strip
            .zones
            .get(index)
            .is_some_and(|zone| zone.occupied)
    }

    fn candidate(&self, index: usize) -> bool {
        self.strip
            .drop_candidates
            .get(index)
            .copied()
            .unwrap_or(false)
    }

    fn hot(&self, index: usize) -> bool {
        self.strip.drop_hot == Some(index)
    }

    fn drop_join(segment: Rectangle, knob: Rectangle, width: f32) -> Rectangle {
        let top = segment.y + segment.height;
        let bottom = knob.y;
        Rectangle::new(
            Point::new(knob.center_x() - width / 2.0, top.min(bottom)),
            Size::new(width, (bottom - top).abs().max(width)),
        )
    }

    fn zone_focused(&self, index: usize) -> bool {
        self.strip.focused && self.strip.interactive && index == self.strip.roving_index()
    }

    fn display_glyph_bounds(&self, geometry: &StripGeometry) -> Option<Rectangle> {
        self.strip.display_glyph.as_ref()?;
        let side = self.strip.display_glyph_size;
        Some(Rectangle::new(
            Point::new(
                geometry.display.center_x() - side / 2.0,
                geometry.display.center_y() - side / 2.0,
            ),
            Size::new(side, side),
        ))
    }
}

impl Widget<StripEvent, iced::Theme, iced::Renderer> for StripWidget<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<StripState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(StripState::default())
    }

    fn children(&self) -> Vec<Tree> {
        self.children.iter().map(Tree::new).collect()
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(&self.children);
    }

    fn size(&self) -> Size<Length> {
        let size = if self.strip.exists() {
            let geometry = self.geometry(Point::ORIGIN);
            self.size(&geometry)
        } else {
            Size::ZERO
        };
        Size::new(Length::Fixed(size.width), Length::Fixed(size.height))
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        _limits: &layout::Limits,
    ) -> layout::Node {
        if !self.strip.exists() {
            return layout::Node::new(Size::ZERO);
        }
        let geometry = self.geometry(Point::ORIGIN);
        let count = self.strip.zones.len();
        let mut nodes = Vec::with_capacity(self.children.len());
        for (index, (child, child_tree)) in self
            .children
            .iter_mut()
            .zip(tree.children.iter_mut())
            .enumerate()
        {
            let area = if index < count {
                geometry.zones.get(index)
            } else {
                geometry.labels.get(index - count)
            }
            .copied()
            .unwrap_or_default();
            let limits = layout::Limits::new(Size::ZERO, area.size());
            let child_node = child.as_widget_mut().layout(child_tree, renderer, &limits);
            let size = child_node.size();
            // `anchors.centerIn: parent` on both the fallback line and the label.
            nodes.push(child_node.move_to(Point::new(
                area.x + (area.width - size.width) / 2.0,
                area.y + (area.height - size.height) / 2.0,
            )));
        }
        layout::Node::with_children(self.size(&geometry), nodes)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one reducer keeps the strip's pointer, drag and keyboard gestures coherent"
    )]
    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, StripEvent>,
        _viewport: &Rectangle,
    ) {
        if !self.strip.exists() {
            return;
        }
        let geometry = self.geometry(layout.bounds().position());
        let dials = self.dial_targets(layout.bounds().position());
        let interactive = self.strip.interactive;
        let pressed_zone = tree.state.downcast_ref::<StripState>().pressed_zone;
        let can_drag = pressed_zone.is_some_and(|zone| self.occupied(zone))
            && self.strip.drag_enabled
            && interactive;
        let state = tree.state.downcast_mut::<StripState>();
        if interactive && self.strip.display_visible && self.strip.background_focus.is_some() {
            let display = geometry.display + state.translation;
            if state.placed != Some(display) {
                state.placed = Some(display);
                shell.publish(StripEvent::DisplayPlaced(display));
            }
        }
        let copy = self.strip.copy;
        match event {
            Event::Mouse(mouse::Event::CursorMoved { .. })
                if self.strip.report_hover && !state.gesture.is_pressed() =>
            {
                let hovered = self
                    .hit_zone(cursor, &geometry, &dials, true)
                    .map(|(index, _)| index);
                if state.hovered_zone != hovered {
                    state.hovered_zone = hovered;
                    shell.publish(StripEvent::Hovered(hovered));
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right))
                if interactive && !shell.is_event_captured() =>
            {
                let Some(position) = cursor.land().position() else {
                    return;
                };
                if self.zone_menus()
                    && let Some((index, _)) = self.hit_zone(cursor, &geometry, &dials, false)
                {
                    shell.publish(StripEvent::ContextRequested {
                        index,
                        anchor: Rectangle::new(position + state.translation, Size::ZERO),
                    });
                    shell.capture_event();
                } else if self.strip.display_visible && cursor.is_over(geometry.display) {
                    shell.publish(StripEvent::BackgroundRequested(Rectangle::new(
                        position + state.translation,
                        Size::ZERO,
                    )));
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                if interactive && !shell.is_event_captured() =>
            {
                let hit = self.hit_zone(cursor, &geometry, &dials, true);
                if let Some((index, at)) = hit {
                    state.gesture.press(at);
                    state.pressed_zone = Some(index);
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) if state.gesture.is_pressed() => {
                let (Some(position), Some(index)) = (cursor.land().position(), state.pressed_zone)
                else {
                    return;
                };
                match state.gesture.moved(
                    position,
                    CONTROL_DRAG_THRESHOLD,
                    can_drag,
                    state.translation,
                ) {
                    GestureStep::Started { origin, position } => {
                        shell.publish(StripEvent::DragStarted {
                            index,
                            origin,
                            position,
                            copy,
                        });
                        shell.publish(StripEvent::DragMoved { position, copy });
                    }
                    GestureStep::Moved(position) => {
                        shell.publish(StripEvent::DragMoved { position, copy });
                    }
                    GestureStep::Nothing | GestureStep::Tap | GestureStep::Finished => {}
                }
                if state.gesture.is_dragging() {
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if state.gesture.is_pressed() =>
            {
                let zone = state.pressed_zone.take();
                let over =
                    zone.is_some_and(|index| self.over_zone(index, cursor, &geometry, &dials));
                match (state.gesture.release(over), zone) {
                    (GestureStep::Finished, _) => shell.publish(StripEvent::DragFinished),
                    (GestureStep::Tap, Some(index)) => shell.publish(StripEvent::Tapped(index)),
                    _ => {}
                }
                shell.capture_event();
            }
            // The pointer leaving the window leaves the strip too.
            Event::Mouse(mouse::Event::CursorLeft) => {
                if self.strip.report_hover && state.hovered_zone.take().is_some() {
                    shell.publish(StripEvent::Hovered(None));
                }
            }
            Event::Window(window::Event::Unfocused) => {
                if self.strip.report_hover && state.hovered_zone.take().is_some() {
                    shell.publish(StripEvent::Hovered(None));
                }
                state.pressed_zone = None;
                if state.gesture.cancel() == GestureStep::Finished {
                    shell.publish(StripEvent::DragFinished);
                }
            }
            Event::Keyboard(keyboard::Event::KeyPressed { .. })
                if (self.strip.focused || self.strip.background_focused)
                    && interactive
                    && !shell.is_event_captured() =>
            {
                let Some(press) = KeyPress::from_event(event) else {
                    return;
                };
                if press.named() == Some(Named::ContextMenu)
                    || press.named() == Some(Named::F10) && press.modifiers.shift()
                {
                    if self.strip.background_focused {
                        shell.publish(StripEvent::BackgroundRequested(
                            geometry.display + state.translation,
                        ));
                    } else {
                        let index = self.strip.roving_index();
                        shell.publish(StripEvent::ContextRequested {
                            index,
                            anchor: self
                                .target(index, &geometry, &dials)
                                .or_else(|| geometry.zones.get(index).copied())
                                .unwrap_or(geometry.display)
                                + state.translation,
                        });
                    }
                    shell.capture_event();
                    return;
                }
                // Modified arrows belong to the Control Desk's container
                // tray shortcuts; leave them for the root key listener.
                if press.modifiers.shift()
                    && self
                        .strip
                        .focus
                        .as_ref()
                        .is_some_and(|id| id.0.starts_with("containerTray"))
                {
                    return;
                }
                if self.strip.background_focused {
                    // Return, Enter or Space on the touch display's
                    // own stop opens the background picker at the display,
                    // as Menu does; the desk routes its other keys.
                    if canvas_key(press) == Some(CanvasKey::Activate) {
                        shell.publish(StripEvent::BackgroundRequested(
                            geometry.display + state.translation,
                        ));
                        shell.capture_event();
                    }
                    return;
                }
                let Some(intent) = KeyPress::from_event(event).and_then(canvas_key) else {
                    return;
                };
                let index = self.strip.roving_index();
                shell.publish(match intent {
                    CanvasKey::Activate => StripEvent::Activated(index),
                    CanvasKey::Page(delta) => StripEvent::PageRequested(delta),
                    CanvasKey::Move {
                        horizontal,
                        vertical,
                    } => StripEvent::FocusMove {
                        index,
                        horizontal,
                        vertical,
                    },
                });
                shell.capture_event();
            }
            _ => {}
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one painter keeps the continuous display, its outline and the dial slots ordered"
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
        if !self.strip.exists() {
            return;
        }
        let geometry = self.geometry(layout.bounds().position());
        let dials = self.dial_targets(layout.bounds().position());
        let count = self.strip.zones.len();
        let radius = self.radius();
        let mut texts = layout.children().zip(&tree.children).zip(&self.children);
        // `clip: true` on the display and each zone: each face gets the
        // smallest possible inner-edge clip so filtered image samples cannot
        // cross the continuous screen edge; fallback lines elide themselves.
        {
            let roles = self.strip.skin.roles();
            let display_fill = self
                .strip
                .device_fill
                .unwrap_or_else(|| device::display_fill(roles));
            if self.strip.display_visible {
                paint_opacity(
                    renderer,
                    geometry.display,
                    &crate::om::control::Decoration::empty(crate::om::control::Target::Whole)
                        .paint(Some(crate::om::control::Paint::Fixed(display_fill)))
                        .radius(radius),
                    self.strip.affordances_alpha,
                );
            }
            // Faces sit within the display edge. Empty slots may still
            // inherit a page background, so their "+" is drawn over it.
            for (index, (zone, bounds)) in self.strip.zones.iter().zip(&geometry.zones).enumerate()
            {
                let text = texts.next();
                let opacity = if self.strip.drag_source == Some(index) && !self.strip.copy {
                    self.zones
                        .get(index)
                        .map_or(1.0, |zone| zone.source_opacity)
                } else {
                    1.0
                };
                if self.strip.display_visible
                    && let Some(face) = zone.face
                {
                    let face_bounds = zone_face_bounds(*bounds);
                    if let Some(layer) = face_bounds.intersection(viewport) {
                        renderer.with_layer(layer, |renderer| {
                            draw_face(renderer, face, face_bounds, false, opacity, false);
                        });
                    }
                    // In the mirror, only the answering tile's band is
                    // redrawn, from the same face scaled and moved, so what
                    // enters the band is the card's own ground and the
                    // captions and status line never move.
                    if let Some(feedback) =
                        self.strip.trigger_feedback.get(index).copied().flatten()
                    {
                        let native = (
                            super::super::key::u32_f32(face.width()),
                            super::super::key::u32_f32(face.height()),
                        );
                        if let (Some(band), Some(moved)) = (
                            trigger_feedback_band(face_bounds, native, feedback.slot)
                                .and_then(|band| band.intersection(viewport)),
                            trigger_feedback_bounds(face_bounds, native, feedback),
                        ) && moved != face_bounds
                        {
                            renderer.with_layer(band, |renderer| {
                                paint(
                                    renderer,
                                    band,
                                    &crate::om::control::Decoration::fill(
                                        crate::om::control::Target::Whole,
                                        crate::om::control::Paint::Fixed(display_fill),
                                    ),
                                );
                                draw_face(renderer, face, moved, false, opacity, false);
                            });
                        }
                    }
                }
                // A display-only strip (the Neo Infobar) has no
                // per-zone "+" or title: its host draws the fallback copy.
                if self.strip.display_visible
                    && !self.strip.display_only
                    && zone.face.is_none()
                    && let Some(((child_layout, child_tree), child)) = text
                {
                    child.as_widget().draw(
                        child_tree,
                        renderer,
                        theme,
                        style,
                        child_layout,
                        cursor,
                        viewport,
                    );
                }
            }
            if let (Some((handle, _, _)), Some(bounds)) = (
                &self.strip.display_glyph,
                self.display_glyph_bounds(&geometry),
            ) {
                // clone: the renderer owns its copy of the cached catalogue handle.
                renderer.draw_svg(Svg::new(handle.clone()), bounds, geometry.display);
            }
            // The drag washes, under the zone
            // text and inside the outline.
            for (index, bounds) in geometry.zones.iter().enumerate() {
                let Some(zone_style) = self.zones.get(index) else {
                    continue;
                };
                let wash = if self.hot(index) {
                    Some(zone_style.wash)
                } else if self.candidate(index) {
                    Some(zone_style.drop_candidate_fill)
                } else {
                    None
                };
                if let Some(wash) = wash.filter(|_| self.strip.display_visible) {
                    paint(
                        renderer,
                        *bounds,
                        &crate::om::control::Decoration::fill(
                            crate::om::control::Target::Whole,
                            crate::om::control::Paint::Fixed(wash),
                        )
                        .corners(self.zone_corners(index, radius)),
                    );
                }
            }
            let landing = self
                .strip
                .landing_wash
                .zip(self.strip.device_faces)
                .filter(|_| self.strip.affordances_alpha < 1.0 && self.strip.display_visible)
                // The hero's edge is the slot frame, so the
                // panel's landing outline holds the unfaded frame throughout,
                // as an unselected key's does; only its geometry hands over.
                .map(|_| self.resting_frame().color);
            // Each face draws in its own nested layer, which composites above
            // everything this layer holds, so the outline draws in a later
            // layer: above every face, whatever its bounds. It reaches
            // outside the display.
            if self.strip.display_visible
                && landing.is_none()
                && let Some(layer) = geometry.display.expand(self.spill()).intersection(viewport)
            {
                renderer.with_layer(layer, |renderer| {
                    let (panel, panel_divider) = self.panel_strokes();
                    self.paint_panel_outline(
                        renderer,
                        &geometry,
                        panel,
                        panel_divider,
                        None,
                        viewport,
                    );
                    for index in self.marked_zones() {
                        if let Some(zone_style) = self.zones.get(index) {
                            let divider = self
                                .faded(crate::style::Stroke::new(
                                    zone_style.current.width,
                                    zone_style.current_divider,
                                ))
                                .color;
                            self.paint_panel_outline(
                                renderer,
                                &geometry,
                                self.faded(zone_style.current),
                                divider,
                                Some(index),
                                viewport,
                            );
                        }
                    }
                });
            }
            if let Some(color) = landing {
                self.paint_landing_outline(renderer, &geometry, color, viewport);
            }
            // A physical dial and its touch segment are one drop target.
            // Accepted drops join their outlines; callers omit refused
            // targets from `drop_hot`, leaving them unhighlighted.
            if self.strip.display_visible
                && let Some(index) = self.strip.drop_hot
                && let (Some(segment), Some(knob), Some(zone_style)) = (
                    geometry.zones.get(index),
                    dials.get(index),
                    self.zones.get(index),
                )
            {
                let width = zone_style.current.width.max(1.0);
                let join = Self::drop_join(*segment, *knob, width);
                let stroke = self.faded(zone_style.current);
                paint(
                    renderer,
                    *knob,
                    &crate::om::control::Decoration::empty(crate::om::control::Target::Whole)
                        .border(stroke.width, stroke.color)
                        .radius(knob.width / 2.0),
                );
                paint(
                    renderer,
                    join,
                    &crate::om::control::Decoration::fill(
                        crate::om::control::Target::Whole,
                        crate::om::control::Paint::Fixed(stroke.color),
                    ),
                );
            }
            // A dial circle is decorated only when it is
            // the dial's slot (no display, the Studio): the current or hot
            // dial wears the current outline.
            if !self.strip.display_visible
                && let Some(layer) = layout.bounds().expand(self.spill()).intersection(viewport)
            {
                renderer.with_layer(layer, |renderer| {
                    for index in self.marked_zones() {
                        if let (Some(dial), Some(zone_style)) =
                            (dials.get(index), self.zones.get(index))
                        {
                            let stroke = self.faded(zone_style.current);
                            paint(
                                renderer,
                                *dial,
                                &crate::om::control::Decoration::empty(
                                    crate::om::control::Target::Whole,
                                )
                                .border(stroke.width, stroke.color)
                                .radius(dial.width / 2.0),
                            );
                        }
                    }
                });
            }
        }
        if self.strip.shows_captions() {
            for ((child_layout, child_tree), child) in texts.take(count) {
                child.as_widget().draw(
                    child_tree,
                    renderer,
                    theme,
                    style,
                    child_layout,
                    cursor,
                    viewport,
                );
            }
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "strip children are reported in display order"
    )]
    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let mut semantics = Semantics::new("XTouchStrip", Role::Group);
        semantics.object_name.clone_from(&self.strip.object_name);
        semantics.state.color = Some(SemanticColor::from_iced(Color::TRANSPARENT));
        semantics.state.radius = Some(0.0);
        semantics.state.enabled = self.strip.interactive;
        semantics.state.visible = self.strip.exists();
        operation.custom(None, layout.bounds(), &mut semantics);
        if !self.strip.exists() {
            return;
        }
        let geometry = self.geometry(layout.bounds().position());
        let dials = self.dial_targets(layout.bounds().position());
        let count = self.strip.zones.len();
        let display_fill = self
            .strip
            .device_fill
            .unwrap_or_else(|| device::display_fill(self.strip.skin.roles()));
        let zones: Vec<ZoneNode> = (0..count)
            .map(|index| ZoneNode {
                target: geometry.zones.get(index).copied().unwrap_or_default(),
                face: self
                    .strip
                    .zones
                    .get(index)
                    .and_then(|zone| zone.face)
                    .map(|face| face.source().to_owned()),
                hot: self.hot(index),
                marker: self
                    .zones
                    .get(index)
                    .map_or(Color::TRANSPARENT, |zone| zone.wash),
                outline: {
                    let marked = self.marked_zones().any(|marked| marked == index);
                    let colour = self.zones.get(index).map_or(Color::TRANSPARENT, |zone| {
                        if marked { zone.current } else { zone.frame }.color
                    });
                    (colour, marked)
                },
                selected: self.strip.selected == Some(index),
                focused: self.zone_focused(index),
            })
            .collect();
        let panel_outline = self.strip.display_visible.then(|| {
            let (stroke, _) = self.panel_strokes();
            (
                super::super::style::outline_quad(geometry.display, stroke, self.radius()).0,
                stroke.color,
            )
        });
        let panel_current = self.panel_current();
        let roving = self.strip.roving_index();
        let interactive = self.strip.interactive;
        let prefix = self.strip.zone_prefix;
        // clone: the semantic closures own copies; the widget keeps its own.
        let focus = self.strip.focus.clone();
        let zone_ids = self.strip.zone_ids;
        // clone: the semantic closures own copies; the widget keeps its own.
        let drop_prefix = self.strip.drop_prefix.clone();
        let physical_dials = self.physical_dials();
        let targets: Vec<Option<Rectangle>> = (0..count)
            .map(|index| self.target(index, &geometry, &dials))
            .collect();
        let display_glyph_bounds = self.display_glyph_bounds(&geometry);
        // clone: semantic traversal mutably borrows the widget children.
        let display_glyph = self
            .strip
            .display_glyph
            .as_ref()
            // clone: the traversal closure owns both semantic strings.
            .map(|(_, source, object_name)| (source.clone(), object_name.clone()));
        let layouts: Vec<Layout<'_>> = layout.children().collect();
        let mut children = layouts
            .iter()
            .zip(tree.children.iter_mut())
            .zip(self.children.iter_mut());
        operation.traverse(&mut |operation| {
            if self.strip.display_visible {
                let mut display = Semantics::new("QQuickRectangle", Role::Button);
                display.object_name = Some(
                    if self.strip.object_name.as_deref() == Some("deckTouchStrip") {
                        "deckTouchDisplay"
                    } else {
                        "touchDisplay"
                    }
                    .to_owned(),
                );
                display.name = Some(
                    if self.strip.drop_kind == "infobar" {
                        "Infobar"
                    } else {
                        "Touch strip background"
                    }
                    .to_owned(),
                );
                display.state.color = Some(SemanticColor::from_iced(display_fill));
                display.state.clip = true;
                display.state.enabled = interactive;
                display.state.active_focus = self.strip.background_focused;
                display.actions.press = interactive;
                display.actions.focus = interactive;
                display.focus.clone_from(&self.strip.background_focus);
                operation.custom(None, geometry.display, &mut display);
            }
            // The panel's one outline.
            if let Some((quad, colour)) = panel_outline {
                let mut outline = rectangle_semantics(Some("touchPanelOutline"), colour);
                outline.state.highlighted = Some(panel_current);
                operation.custom(None, quad, &mut outline);
            }
            operation.traverse(&mut |operation| {
                for (index, (zone, bounds)) in zones.iter().zip(&geometry.zones).enumerate() {
                    let mut text = children.next();
                    if physical_dials
                        && interactive
                        && let Some(prefix) = &drop_prefix
                    {
                        let mut drop_zone = Semantics::new("QQuickItem", Role::Generic);
                        drop_zone.object_name = Some(format!(
                            "{}Drop_{index}",
                            if self.strip.display_visible {
                                "touchZone"
                            } else {
                                "dialSlot"
                            }
                        ));
                        drop_zone.drop_target = self
                            .strip
                            .exact_drop_target
                            .clone() // clone: each semantic drop zone owns the shared exact target.
                            .or_else(|| {
                                Some(DropTargetId(format!(
                                    "{prefix}:{}:{index}",
                                    self.strip.drop_kind
                                )))
                            });
                        let interaction = dials.get(index).copied().unwrap_or(zone.target);
                        let target = if self.strip.display_visible {
                            zone.target
                        } else {
                            interaction
                        };
                        operation.custom(None, target, &mut drop_zone);
                        if self.strip.display_visible
                            && let Some(knob) = dials.get(index).copied()
                        {
                            let mut knob_zone = Semantics::new("QQuickItem", Role::Generic);
                            knob_zone.object_name = Some(format!("touchKnobDrop_{index}"));
                            knob_zone.drop_target = self
                                .strip
                                .exact_drop_target
                                .clone() // clone: the knob and segment expose the same owned target.
                                .or_else(|| {
                                    Some(DropTargetId(format!(
                                        "{prefix}:{}:{index}",
                                        self.strip.drop_kind
                                    )))
                                });
                            operation.custom(None, knob, &mut knob_zone);
                        }
                    }
                    let mut item = Semantics::new("QQuickItem", Role::Button);
                    item.object_name = Some(format!("{prefix}{index}"));
                    item.name = Some(if self.strip.drop_kind == "infobar" {
                        "Infobar".to_owned()
                    } else if self.strip.display_visible {
                        format!("Dial {} touch zone", index + 1)
                    } else {
                        format!("Dial {}", index + 1)
                    });
                    item.state.clip = true;
                    item.state.enabled = interactive;
                    item.state.active_focus = zone.focused;
                    item.state.opacity = f64::from(
                        if self.strip.drag_source == Some(index) && !self.strip.copy {
                            self.zones
                                .get(index)
                                .map_or(1.0, |zone| zone.source_opacity)
                        } else {
                            1.0
                        },
                    );
                    item.actions.press = interactive;
                    item.accessible.selected = Some(zone.selected);
                    if interactive && index == roving {
                        item.actions.focus = true;
                        item.focus.clone_from(&focus);
                    }
                    if interactive
                        && item.focus.is_none()
                        && let Some(ids) = zone_ids
                    {
                        item.focus = Some(ids(index));
                    }
                    if interactive && let Some(prefix) = &drop_prefix {
                        item.drop_target = self
                            .strip
                            .exact_drop_target
                            .clone() // clone: each interactive zone owns its semantic target.
                            .or_else(|| {
                                Some(DropTargetId(format!(
                                    "{prefix}:{}:{index}",
                                    self.strip.drop_kind
                                )))
                            });
                    }
                    let interaction = targets.get(index).copied().flatten().unwrap_or(zone.target);
                    operation.custom(None, interaction, &mut item);
                    operation.traverse(&mut |operation| {
                        let preview_name = format!("touchZonePreview_{index}");
                        if let Some(source) = &zone.face {
                            operation.custom(
                                None,
                                *bounds,
                                &mut image_node(Some(&preview_name), source),
                            );
                        } else {
                            operation.custom(
                                None,
                                *bounds,
                                &mut node("QQuickImage", Some(&preview_name)),
                            );
                        }
                        if zone.face.is_none()
                            && let Some(((child_layout, child_tree), child)) = text.take()
                        {
                            child.as_widget_mut().operate(
                                child_tree,
                                *child_layout,
                                renderer,
                                operation,
                            );
                        }
                        let marker = if zone.hot {
                            zone.marker
                        } else {
                            Color::TRANSPARENT
                        };
                        operation.custom(None, zone.target, &mut rectangle_semantics(None, marker));
                        // The zone's run of the outline, its colour
                        // and whether it is the current (or hot) slot's.
                        let (colour, current) = zone.outline;
                        let mut outline =
                            rectangle_semantics(Some(&format!("zoneOutline_{index}")), colour);
                        outline.state.highlighted = Some(current);
                        operation.custom(None, interaction, &mut outline);
                        if self.strip.display_visible
                            && self.strip.drop_hot == Some(index)
                            && let Some(knob) = dials.get(index).copied()
                        {
                            let mut segment_mark = rectangle_semantics(
                                Some(&format!("dialDropSegmentHighlight_{index}")),
                                colour,
                            );
                            segment_mark.state.highlighted = Some(true);
                            operation.custom(None, zone.target, &mut segment_mark);
                            let mut knob_mark = rectangle_semantics(
                                Some(&format!("dialDropKnobHighlight_{index}")),
                                colour,
                            );
                            knob_mark.state.highlighted = Some(true);
                            operation.custom(None, knob, &mut knob_mark);
                            let join = Self::drop_join(zone.target, knob, 1.0);
                            let mut join_mark = rectangle_semantics(
                                Some(&format!("dialDropJoinHighlight_{index}")),
                                colour,
                            );
                            join_mark.state.highlighted = Some(true);
                            operation.custom(None, join, &mut join_mark);
                        }
                    });
                }
                if let (Some((source, object_name)), Some(bounds)) =
                    (&display_glyph, display_glyph_bounds)
                {
                    operation.custom(None, bounds, &mut image_node(Some(object_name), source));
                }
            });
            if self.strip.shows_captions() {
                let labels_box = Rectangle::new(
                    Point::new(
                        geometry.display.x,
                        geometry.display.y + geometry.display.height + LABEL_GAP,
                    ),
                    Size::new(geometry.display.width, LABEL_HEIGHT),
                );
                operation.custom(
                    None,
                    labels_box,
                    &mut node("QQuickRow", Some("touchDialLabels")),
                );
                operation.traverse(&mut |operation| {
                    for label in &geometry.labels {
                        operation.custom(None, *label, &mut node("QQuickItem", None));
                        operation.traverse(&mut |operation| {
                            if let Some(((child_layout, child_tree), child)) = children.next() {
                                child.as_widget_mut().operate(
                                    child_tree,
                                    *child_layout,
                                    renderer,
                                    operation,
                                );
                            }
                        });
                    }
                });
            }
        });
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let origin = layout.bounds().position();
        let geometry = self.geometry(origin);
        let dials = self.dial_targets(origin);
        if self.strip.interactive && self.hit_zone(cursor, &geometry, &dials, true).is_some() {
            mouse::Interaction::Idle
        } else {
            mouse::Interaction::None
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        _layout: Layout<'b>,
        _renderer: &iced::Renderer,
        _viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, StripEvent, iced::Theme, iced::Renderer>> {
        tree.state.downcast_mut::<StripState>().translation = translation;
        None
    }
}

/// What one zone's semantic subtree needs, read before the children are
/// borrowed for their own `operate`.
#[derive(Clone, Debug)]
struct ZoneNode {
    target: Rectangle,
    face: Option<String>,
    hot: bool,
    /// The hot wash.
    marker: Color,
    /// The zone's outline colour, and whether it is the current stroke.
    outline: (Color, bool),
    selected: bool,
    focused: bool,
}
