//! `XFaderRow`: the fader every channel, output and mix cell shares.
//!
//! A 16 px lane holds a 6 px track inset 5 px, a 4 px meter inside it and a
//! 16 px square knob centred on the value; matrix rows combine the track and
//! meter as the Lid. The lane is followed by a 4-character tabular
//! readout and a 30 px "M" square. A muted row shows only through the M
//! square (red fill, background-coloured letter) and a meter that reads 0.
//! The lane's anatomy and every fill and edge are the skin's
//! ([`AudioStyle::fader`](super::style::AudioStyle::fader)); the
//! hit lane's 16 px minimum, the mute square's size, the gaps and the
//! readout's width are layout (frozen below).
//! The row draws what it is given: the optimistic value a gesture needs is
//! the desk's. Its tree state owns only the gesture
//! in flight and the meter's presentation ballistics.

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, mouse};
use iced::keyboard::{self, key};
use iced::{Element, Event, Length, Point, Rectangle, Size};

use super::meter::{MeterPacket, MeterState, draw_lid_meter, draw_meter, operate_meter};
use super::style::{FaderState, FaderStyle, MeterStyle};
use super::support::{
    decorated_semantics, item_semantics, paint, round_ties_up, round_ties_up_f32,
};
use crate::focus::FocusId;
use crate::semantics::{Role, SemanticValue, Semantics};
use crate::text::{OmText, TextRole};
use crate::theme::Skin;
use crate::value::fraction;

/// The hit lane's height: layout, its hit target.
/// The skin's drawn lane is centred on it.
pub const LANE_HEIGHT: f32 = 16.0;
/// The design's 28 px content-box mute button paints 30 px:
/// the `muteSize` property, layout (the recorded layout dump and the matrix's
/// 109 px row count it).
pub const MUTE_SIZE: f32 = 30.0;
/// The gap after the lane and after the readout; the
/// recorded layout dump pins the readout's right edge at `mute.x − 8`.
const GAP: f32 = 8.0;
/// The drag distance: a lane press becomes a drag only past this
/// distance; until then a release is a click.
pub const DRAG_THRESHOLD: f32 = 10.0;
/// `JetBrains Mono`'s advance, 0.6 em. The readout is
/// four average character widths wide; the recorded layout dump measures
/// 33.62 px at 14 px, i.e. 4 × 0.6 em.
const ADVANCE_EM: f32 = 0.6;
/// `←`/`→` nudge on a compact row.
pub const NUDGE_STEP: f32 = 2.0;

/// What a fader gesture asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FaderEvent {
    /// `levelRequested(level)`, within the row's configured range.
    Level(f32),
    /// `muteToggled()`.
    MuteToggled,
}

/// The row's geometry for one width.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaderGeometry {
    /// The hit lane: always [`LANE_HEIGHT`] tall, centred on the row
    /// (layout); presses and `levelAt` read it.
    pub lane: Rectangle,
    /// The skin's drawn lane, centred on the hit lane; the track, meter
    /// and knob are measured from it.
    pub drawn_lane: Rectangle,
    pub track: Rectangle,
    /// The meter's origin; its width follows the level.
    pub meter_origin: Point,
    pub readout: Option<Rectangle>,
    pub mute: Option<Rectangle>,
    /// The skin's knob side.
    knob_size: f32,
    minimum: f32,
    maximum: f32,
}

impl FaderGeometry {
    /// `bounds` is the row; `readout_width` the 4-character box; `style`
    /// the skin's lane anatomy.
    #[must_use]
    pub fn new(
        bounds: Rectangle,
        show_value: bool,
        show_mute: bool,
        mute_size: f32,
        readout_width: f32,
        style: &FaderStyle,
    ) -> Self {
        let right = bounds.x + bounds.width;
        let centre_y = bounds.y + bounds.height / 2.0;
        let mute = show_mute.then_some(Rectangle {
            x: right - mute_size,
            y: centre_y - mute_size / 2.0,
            width: mute_size,
            height: mute_size,
        });
        let readout_right = mute.map_or(right, |mute| mute.x - GAP);
        let readout = show_value.then_some(Rectangle {
            x: readout_right - readout_width,
            y: bounds.y,
            width: readout_width,
            height: bounds.height,
        });
        let lane_right =
            readout.map_or_else(|| mute.map_or(right, |mute| mute.x), |readout| readout.x);
        let lane = Rectangle {
            x: bounds.x,
            y: centre_y - LANE_HEIGHT / 2.0,
            width: (lane_right - GAP - bounds.x).max(0.0),
            height: LANE_HEIGHT,
        };
        let drawn_lane = Rectangle {
            y: centre_y - style.lane_height / 2.0,
            height: style.lane_height,
            ..lane
        };
        Self {
            lane,
            drawn_lane,
            track: Rectangle {
                y: drawn_lane.y + style.track_offset,
                height: style.track_height,
                ..drawn_lane
            },
            meter_origin: Point::new(drawn_lane.x, drawn_lane.y + style.meter_offset),
            readout,
            mute,
            knob_size: style.knob_size,
            minimum: 0.0,
            maximum: 100.0,
        }
    }

    /// Uses a non-default numeric scale while preserving the same lane.
    #[must_use]
    pub fn range(mut self, minimum: f32, maximum: f32) -> Self {
        self.minimum = minimum;
        self.maximum = maximum;
        self
    }

    /// The level at `x`: the lane's full width is the configured range.
    #[must_use]
    pub fn level_at(&self, x: f32) -> f32 {
        if self.lane.width <= 0.0 {
            return 0.0;
        }
        let share = ((x - self.lane.x) / self.lane.width).clamp(0.0, 1.0);
        self.minimum + share * (self.maximum - self.minimum)
    }

    /// The knob, centred on the value: `round(lane.width * level /
    /// 100) - 8` for the 16 px knob, vertically centred in the
    /// drawn lane.
    #[must_use]
    pub fn knob(&self, level: f32) -> Rectangle {
        let side = self.knob_size;
        let lane = self.drawn_lane;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a clamped fraction is exactly representable enough for pixel geometry"
        )]
        let share = fraction(
            f64::from(level),
            f64::from(self.minimum),
            f64::from(self.maximum),
        ) as f32;
        Rectangle {
            x: lane.x + round_ties_up_f32(lane.width * share) - side / 2.0,
            y: lane.y + (lane.height - side) / 2.0,
            width: side,
            height: side,
        }
    }
}

/// The compact row's nudge: ±2, clamped, and
/// nothing when the clamp leaves the value unchanged.
#[must_use]
pub fn nudge(level: f32, direction: f32) -> Option<f32> {
    nudge_in(level, direction, 0.0, 100.0)
}

fn nudge_in(level: f32, direction: f32, minimum: f32, maximum: f32) -> Option<f32> {
    let next = (level + direction * NUDGE_STEP).clamp(minimum, maximum);
    ((next - level).abs() > f32::EPSILON).then_some(next)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Press {
    #[default]
    None,
    Lane {
        origin_x: f32,
        dragging: bool,
        /// The last x reported: `centroidChanged` fires on change only.
        last_x: Option<f32>,
    },
    Mute,
}

#[derive(Debug, Default)]
struct State {
    press: Press,
    meter: MeterState,
}

/// One fader row.
#[expect(
    clippy::struct_excessive_bools,
    reason = "mute state, value visibility, mute visibility and focus are independent"
)]
pub struct XFaderRow<'a> {
    style: FaderStyle,
    meter: MeterStyle,
    level: f32,
    meter_packet: MeterPacket,
    /// The measured wire packet exposed to assistive technology. The
    /// pre-fader packet remains a drawing-only input in `meter_packet`.
    accessible_meter_packet: MeterPacket,
    muted: bool,
    /// The matrix-only combined fader and meter.
    lid: bool,
    show_value: bool,
    show_mute: bool,
    mute_size: f32,
    focused: bool,
    /// The slider's and the mute square's focus ids (assistive
    /// technology steps, sets and mutes through them).
    focus_ids: Option<(FocusId, FocusId)>,
    readout_width: f32,
    minimum: f32,
    maximum: f32,
    mark: Option<f32>,
    width: Length,
    readout: Element<'a, FaderEvent>,
    letter: Element<'a, FaderEvent>,
}

impl std::fmt::Debug for XFaderRow<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("XFaderRow")
            .field("level", &self.level)
            .field("meter_packet", &self.meter_packet)
            .field("accessible_meter_packet", &self.accessible_meter_packet)
            .field("muted", &self.muted)
            .field("lid", &self.lid)
            .field("focused", &self.focused)
            .finish_non_exhaustive()
    }
}

impl XFaderRow<'_> {
    /// `level` and `meter_level` are 0..100.
    #[must_use]
    pub fn new(level: f32, meter_level: f32, muted: bool, skin: &Skin) -> Self {
        Self::new_ranged(level, meter_level, muted, 0.0, 100.0, None, skin)
    }

    /// A fader with an explicit scale and optional reference tick.
    #[must_use]
    pub(crate) fn new_ranged(
        level: f32,
        meter_level: f32,
        muted: bool,
        minimum: f32,
        maximum: f32,
        mark: Option<f32>,
        skin: &Skin,
    ) -> Self {
        let tokens = skin.tokens();
        let roles = skin.roles();
        let style = skin.style().fader(
            skin,
            FaderState {
                muted,
                ..FaderState::default()
            },
        );
        let level = if level.is_finite() {
            level.clamp(minimum, maximum)
        } else {
            minimum
        };
        // `font.pixelSize: OmTheme.body` is 14: the `title` role.
        let pixels = TextRole::Title.pixels(tokens);
        let readout_width = 4.0 * ADVANCE_EM * f32::from(u16::try_from(pixels).unwrap_or(u16::MAX));
        // The displayed level, rounded.
        let readout = OmText::new(format!("{}", round_ties_up(f64::from(level))), skin)
            .role(TextRole::Title)
            .color(roles.text_heading)
            .object_name("faderValue")
            .into();
        // 11 px bold `M`, background-coloured when muted.
        let letter = OmText::new("M", skin)
            .role(TextRole::BodySmall)
            .bold()
            .color(style.mute_ink)
            .into();
        let meter_packet = MeterPacket::from_percent(meter_level);
        Self {
            style,
            meter: skin.style().meter(skin),
            level,
            meter_packet,
            accessible_meter_packet: meter_packet,
            muted,
            lid: false,
            show_value: true,
            show_mute: true,
            mute_size: MUTE_SIZE,
            focused: false,
            focus_ids: None,
            readout_width,
            minimum,
            maximum,
            mark,
            width: Length::Fill,
            readout,
            letter,
        }
    }

    #[must_use]
    pub fn show_value(mut self, show: bool) -> Self {
        self.show_value = show;
        self
    }

    /// Supplies the complete daemon packet used by the time-driven meter.
    #[must_use]
    pub fn meter_packet(mut self, packet: MeterPacket) -> Self {
        self.meter_packet = packet;
        self
    }

    /// Supplies the unchanged measured wire packet for the meter's
    /// accessible value when its visual packet is reconstructed.
    #[must_use]
    pub fn accessible_meter_packet(mut self, packet: MeterPacket) -> Self {
        self.accessible_meter_packet = packet;
        self
    }

    /// The enhanced appearance with a separate track and meter. Matrix
    /// rows use [`Self::lid`] to draw the meter inside the track.
    #[must_use]
    pub fn enhanced(
        mut self,
        focused: bool,
        cell_background: Option<iced::Color>,
        skin: &Skin,
    ) -> Self {
        self.style = skin.style().fader(
            skin,
            FaderState {
                muted: self.muted,
                enhanced: true,
                focused,
                cell_background,
            },
        );
        self.letter = OmText::new("M", skin)
            .role(TextRole::BodySmall)
            .bold()
            .color(self.style.mute_ink)
            .into();
        self
    }

    /// The matrix-only Lid. Enhanced mode retains the opaque M
    /// and background-ring/foreground-disc halo thumb; off mode retains the
    /// square thumb. Both draw one four-pixel combined track.
    #[must_use]
    pub fn lid(
        mut self,
        enhanced: bool,
        cell_background: Option<iced::Color>,
        skin: &Skin,
    ) -> Self {
        self.style = skin.style().fader(
            skin,
            FaderState {
                muted: self.muted,
                enhanced,
                focused: false,
                cell_background,
            },
        );
        self.letter = OmText::new("M", skin)
            .role(TextRole::BodySmall)
            .bold()
            .color(self.style.mute_ink)
            .into();
        self.lid = true;
        self
    }

    #[must_use]
    pub fn show_mute(mut self, show: bool) -> Self {
        self.show_mute = show;
        self
    }

    /// The row has keyboard focus (app state): ←/→ nudge and
    /// Return toggles mute.
    #[must_use]
    pub fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    /// The focus ids of the slider (AT steps and sets the level through it)
    /// and of the mute square (AT presses it). Without them neither is
    /// reachable by assistive technology. They are AT anchors, not Tab stops
    /// (`actions.focus` stays false).
    #[must_use]
    pub fn focus_ids(mut self, slider: FocusId, mute: FocusId) -> Self {
        self.focus_ids = Some((slider, mute));
        self
    }

    #[must_use]
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    fn height(&self) -> f32 {
        // `max(16, MUTE_SIZE)`: layout, so the
        // matrix's 30 px fader reservation holds under every skin; a taller
        // drawn lane overhangs the row rather than growing it.
        LANE_HEIGHT.max(self.mute_size)
    }

    fn geometry(&self, bounds: Rectangle) -> FaderGeometry {
        FaderGeometry::new(
            bounds,
            self.show_value,
            self.show_mute,
            self.mute_size,
            self.readout_width,
            &self.style,
        )
        .range(self.minimum, self.maximum)
    }

    /// The meter reads 0 while muted.
    fn shown_meter(&self) -> MeterPacket {
        if self.muted {
            self.meter_packet.muted()
        } else {
            self.meter_packet
        }
    }

    fn shown_accessible_meter(&self) -> MeterPacket {
        if self.muted {
            self.accessible_meter_packet.muted()
        } else {
            self.accessible_meter_packet
        }
    }

    fn shown_meter_style(&self) -> MeterStyle {
        let mut style = self.meter;
        if self.muted {
            let mut muted = style.muted;
            muted.a *= style.muted_alpha;
            style.accent = muted;
            style.yellow = muted;
            style.red = muted;
            style.hold = muted;
        }
        style
    }

    fn meter_bounds(&self, geometry: &FaderGeometry) -> Rectangle {
        if self.lid {
            Rectangle {
                x: geometry.lane.x,
                y: geometry.track.center_y() - self.meter.height / 2.0,
                width: geometry.lane.width,
                height: self.meter.height,
            }
        } else {
            Rectangle {
                x: geometry.meter_origin.x,
                y: geometry.meter_origin.y,
                width: geometry.lane.width,
                height: self.style.meter_height,
            }
        }
    }
}

impl Widget<FaderEvent, iced::Theme, iced::Renderer> for XFaderRow<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.readout), Tree::new(&self.letter)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(&[&self.readout, &self.letter]);
    }

    fn size(&self) -> Size<Length> {
        Size::new(self.width, Length::Fixed(self.height()))
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let height = self.height();
        let size = limits.resolve(self.width, Length::Fixed(height), Size::new(0.0, height));
        let geometry = self.geometry(Rectangle::with_size(size));
        let mut children = Vec::with_capacity(2);
        let [readout_tree, letter_tree] = tree.children.as_mut_slice() else {
            return layout::Node::new(size);
        };
        let readout_box = geometry.readout.unwrap_or(Rectangle::with_size(Size::ZERO));
        let readout = self.readout.as_widget_mut().layout(
            readout_tree,
            renderer,
            &layout::Limits::new(Size::ZERO, readout_box.size()),
        );
        let readout_size = readout.size();
        // `horizontalAlignment: Text.AlignRight`, vertically centred.
        children.push(readout.move_to(Point::new(
            readout_box.x + readout_box.width - readout_size.width,
            (height - readout_size.height) / 2.0,
        )));
        let mute = geometry.mute.unwrap_or(Rectangle::with_size(Size::ZERO));
        let letter = self.letter.as_widget_mut().layout(
            letter_tree,
            renderer,
            &layout::Limits::new(Size::ZERO, mute.size()),
        );
        let letter_size = letter.size();
        children.push(letter.move_to(Point::new(
            mute.x + (mute.width - letter_size.width) / 2.0,
            mute.y + (mute.height - letter_size.height) / 2.0,
        )));
        layout::Node::with_children(size, children)
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, FaderEvent>,
        _viewport: &Rectangle,
    ) {
        let geometry = self.geometry(layout.bounds());
        let state = tree.state.downcast_mut::<State>();
        match event {
            Event::Window(iced::window::Event::RedrawRequested(now)) => {
                if state.meter.tick(*now, self.shown_meter()) {
                    if matches!(renderer, iced::Renderer::Secondary(_)) {
                        shell.request_redraw_at(*now + std::time::Duration::from_nanos(16_666_667));
                    } else {
                        shell.request_redraw();
                    }
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(position) = cursor.position_over(geometry.lane) {
                    state.meter.clear_clip();
                    state.press = Press::Lane {
                        origin_x: position.x,
                        dragging: false,
                        last_x: None,
                    };
                    shell.capture_event();
                } else if geometry.mute.is_some_and(|mute| cursor.is_over(mute)) {
                    state.press = Press::Mute;
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                // The event's position is window space; a scrollable parent
                // translates only `cursor`, which a drag outside its viewport
                // leaves levitating (iced's slider reads it the same way).
                if let Press::Lane {
                    origin_x,
                    dragging,
                    last_x,
                } = &mut state.press
                    && let Some(position) = cursor.land().position()
                {
                    if !*dragging && (position.x - *origin_x).abs() > DRAG_THRESHOLD {
                        *dragging = true;
                    }
                    let moved = last_x.is_none_or(|last| last.to_bits() != position.x.to_bits());
                    if *dragging && moved && geometry.lane.width > 0.0 {
                        // Each pointer move during a drag publishes the level.
                        *last_x = Some(position.x);
                        shell.publish(FaderEvent::Level(geometry.level_at(position.x)));
                    }
                    if *dragging {
                        shell.capture_event();
                    }
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                match std::mem::take(&mut state.press) {
                    Press::Lane { dragging, .. } => {
                        // A click is a release over the lane without a drag
                        // (a click).
                        if !dragging && let Some(position) = cursor.position_over(geometry.lane) {
                            shell.publish(FaderEvent::Level(geometry.level_at(position.x)));
                        }
                        shell.capture_event();
                    }
                    Press::Mute => {
                        if geometry.mute.is_some_and(|mute| cursor.is_over(mute)) {
                            shell.publish(FaderEvent::MuteToggled);
                        }
                        shell.capture_event();
                    }
                    Press::None => {}
                }
            }
            Event::Keyboard(keyboard::Event::KeyPressed {
                key: keyboard::Key::Named(named),
                physical_key,
                ..
            }) if self.focused => match named {
                key::Named::ArrowLeft | key::Named::ArrowRight => {
                    let direction = if *named == key::Named::ArrowRight {
                        1.0
                    } else {
                        -1.0
                    };
                    if let Some(level) = nudge_in(self.level, direction, self.minimum, self.maximum)
                    {
                        shell.publish(FaderEvent::Level(level));
                    }
                    shell.capture_event();
                }
                // Return only: the keypad Enter is a different key.
                key::Named::Enter
                    if *physical_key != key::Physical::Code(key::Code::NumpadEnter) =>
                {
                    shell.publish(FaderEvent::MuteToggled);
                    shell.capture_event();
                }
                _ => {}
            },
            _ => {}
        }
    }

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
        let geometry = self.geometry(bounds);
        let look = &self.style;
        if !self.lid {
            // Track: its fill with the hairline composited over it.
            paint(renderer, geometry.track, &look.track);
        }
        if let Some(mark) = self.mark {
            let knob = geometry.knob(mark);
            let width = look.scale_mark_width;
            paint(
                renderer,
                Rectangle::new(
                    Point::new(knob.center_x() - width / 2.0, geometry.drawn_lane.y),
                    Size::new(width, geometry.drawn_lane.height),
                ),
                &look.knob,
            );
        }
        let knob = geometry.knob(self.level);
        let meter_bounds = self.meter_bounds(&geometry);
        let meter_style = self.shown_meter_style();
        let display = tree.state.downcast_ref::<State>().meter.display();
        if self.lid {
            let _ = draw_lid_meter(
                renderer,
                &meter_style,
                meter_bounds,
                knob.center_x(),
                display,
            );
        } else {
            let _ = draw_meter(renderer, &meter_style, meter_bounds, display);
        }
        if let Some(focus) = &look.knob_focus {
            paint(renderer, centred(knob, look.knob_focus_size), focus);
        }
        paint(renderer, knob, &look.knob);
        if let Some(inner) = &look.knob_inner {
            paint(renderer, centred(knob, look.knob_inner_size), inner);
        }
        if let Some(mute) = geometry.mute {
            paint(renderer, mute, &look.mute);
        }
        let mut children = layout.children();
        if let (Some(readout_layout), Some(readout_tree)) = (children.next(), tree.children.first())
            && self.show_value
        {
            self.readout.as_widget().draw(
                readout_tree,
                renderer,
                theme,
                style,
                readout_layout,
                cursor,
                viewport,
            );
        }
        if let (Some(letter_layout), Some(letter_tree)) = (children.next(), tree.children.get(1))
            && self.show_mute
        {
            self.letter.as_widget().draw(
                letter_tree,
                renderer,
                theme,
                style,
                letter_layout,
                cursor,
                viewport,
            );
        }
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let bounds = layout.bounds();
        let geometry = self.geometry(bounds);
        let mut semantics = Semantics::new("XFaderRow", Role::Slider);
        semantics.accessible.value = Some(SemanticValue::Number(f64::from(self.level)));
        semantics.accessible.min = Some(f64::from(self.minimum));
        semantics.accessible.max = Some(f64::from(self.maximum));
        semantics.actions.increment = true;
        semantics.actions.decrement = true;
        semantics.actions.set_value = true;
        let (slider_focus, mute_focus) = self.focus_ids.clone().unzip(); // clone: the semantic nodes own their ids.
        semantics.focus = slider_focus;
        // An AT anchor, not a Tab stop.
        semantics.actions.focus = false;
        operation.custom(None, bounds, &mut semantics);
        let style = &self.style;
        let meter = self.shown_meter_style();
        let level = self.level;
        let meter_packet = self.shown_accessible_meter();
        let meter_display = tree.state.downcast_ref::<State>().meter.display();
        let mut meter_bounds = self.meter_bounds(&geometry);
        if self.lid {
            meter_bounds.width =
                (geometry.knob(level).center_x() - meter_bounds.x).clamp(0.0, meter_bounds.width);
        }
        let muted = self.muted;
        let (show_value, show_mute) = (self.show_value, self.show_mute);
        let (readout, letter) = (&mut self.readout, &mut self.letter);
        operation.traverse(&mut |operation| {
            let mut lane = item_semantics(None);
            operation.custom(None, geometry.lane, &mut lane);
            operation.traverse(&mut |operation| {
                // Stable slider hit-lane anchor: the Lid removes the second
                // painted bar, never the existing semantic/AT target.
                let mut track = decorated_semantics(Some("faderTrack"), &style.track);
                operation.custom(None, geometry.track, &mut track);
                operate_meter(
                    operation,
                    &meter,
                    Some("faderMeter"),
                    meter_bounds,
                    meter_packet,
                    meter_display,
                );
                let mut knob = decorated_semantics(Some("faderKnob"), &style.knob);
                operation.custom(None, geometry.knob(level), &mut knob);
                if let Some(mark) = self.mark {
                    let knob = geometry.knob(mark);
                    let width = style.scale_mark_width;
                    let bounds = Rectangle::new(
                        Point::new(knob.center_x() - width / 2.0, geometry.drawn_lane.y),
                        Size::new(width, geometry.drawn_lane.height),
                    );
                    let mut tick = decorated_semantics(Some("faderScaleMark"), &style.knob);
                    operation.custom(None, bounds, &mut tick);
                }
            });
            let mut children = layout.children().zip(tree.children.iter_mut());
            let readout_child = children.next();
            let letter_child = children.next();
            if show_value && let Some((readout_layout, readout_tree)) = readout_child {
                readout
                    .as_widget_mut()
                    .operate(readout_tree, readout_layout, renderer, operation);
            }
            if show_mute
                && let (Some(mute), Some((letter_layout, letter_tree))) =
                    (geometry.mute, letter_child)
            {
                let mut square = decorated_semantics(Some("faderMute"), &style.mute);
                square.focus.clone_from(&mute_focus);
                // An AT anchor, not a Tab stop.
                square.actions.focus = false;
                square.role = Role::Switch;
                square.name = Some("Mute".to_owned());
                square.accessible.checked = Some(muted);
                square.actions.press = true;
                operation.custom(None, mute, &mut square);
                operation.traverse(&mut |operation| {
                    letter
                        .as_widget_mut()
                        .operate(letter_tree, letter_layout, renderer, operation);
                });
            }
        });
    }
}

fn centred(bounds: Rectangle, side: f32) -> Rectangle {
    Rectangle::new(
        Point::new(
            bounds.center_x() - side / 2.0,
            bounds.center_y() - side / 2.0,
        ),
        Size::new(side, side),
    )
}

impl<'a> From<XFaderRow<'a>> for Element<'a, FaderEvent> {
    fn from(row: XFaderRow<'a>) -> Self {
        Element::new(row)
    }
}

/// The lane's centre line at `level`, for tests and benches that aim a
/// pointer at a value.
#[must_use]
pub fn lane_point(geometry: &FaderGeometry, level: f32) -> Point {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a clamped fraction is exactly representable enough for pointer geometry"
    )]
    let share = fraction(
        f64::from(level),
        f64::from(geometry.minimum),
        f64::from(geometry.maximum),
    ) as f32;
    Point::new(
        geometry.lane.x + geometry.lane.width * share,
        geometry.lane.y + geometry.lane.height / 2.0,
    )
}

#[cfg(test)]
mod tests;
