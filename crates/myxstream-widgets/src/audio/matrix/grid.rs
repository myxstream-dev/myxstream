//! The matrix's fixed headers, scrolling body and composed cell contents.

use iced::widget::scrollable::{Direction, Scrollbar};
use iced::widget::{Column, Row, column, container, row, scrollable, space};
use iced::{Element, Length, Padding, Size};

use super::super::enhanced_effect::EffectConfig;
use super::super::style::MatrixCellState;
use super::super::support::{Decorated, Label, LabelAlign, count_f32, role_color};
use super::{
    BackgroundClick, CELL_PADDING, CORNER_PADDING, CORNER_SPACING, FRAME_INSET, FaderValue,
    META_SPACING, MatrixCellValue, MatrixCursor, MatrixEvent, MatrixGeometry, MatrixInput,
    MatrixOutput, MatrixPart, MatrixScroll, MatrixTarget, NAME_MARGIN, ROW_SPACING,
    SHORT_HEADER_SPACING, SHORT_PADDING, SIDE_PADDING, ScopeFeed, TITLE_HEIGHT, WheelGate,
    WheelPolicy, XMatrix, XMatrixCell, as_i32, px,
};
use crate::semantics::{Role, SemanticWidget, Semantics};
use crate::text::{Elide, OmSectionLabel, OmText, TextRole};

use crate::theme::Roles;

impl<'a> XMatrix<'a> {
    fn focused(&self, row: i32, column: i32) -> bool {
        self.cursor == Some(MatrixCursor { row, column })
    }

    pub(super) fn view(&self, size: Size) -> Element<'a, MatrixEvent> {
        let geometry =
            MatrixGeometry::new(size, self.inputs.len(), self.outputs.len(), self.tokens);
        let frame_decoration = self
            .skin
            .style()
            .matrix_header(self.skin, MatrixCellState::default())
            .frame;
        let corner = self.corner(&geometry);
        let output_band = self.output_band(&geometry);
        let input_column = self.input_column(&geometry);
        let body = self.body(&geometry);
        let mut semantics = Semantics::new("XMatrix", Role::Group);
        semantics.object_name = Some("audioMatrix".to_owned());
        semantics.state.clip = true;
        let frame = container(column![row![corner, output_band], row![input_column, body]])
            .padding(FRAME_INSET)
            // `responsive` lays its child out with loose limits. Pin the
            // returned frame to the measured viewport so the grid reaches
            // the inspector gutter even when its rows have a smaller
            // intrinsic width (Gate A findings 4 and 6).
            .width(size.width)
            .height(size.height)
            .clip(true);
        SemanticWidget::new(semantics, Decorated::new(frame, frame_decoration)).into()
    }

    fn corner(&self, geometry: &MatrixGeometry) -> Element<'a, MatrixEvent> {
        let short = geometry.short_header();
        let roles = Roles::from_tokens(self.tokens);
        let counts = Label::new(
            self.counts,
            TextRole::Body.pixels(self.tokens),
            roles.text_secondary,
            &self.tokens.typography,
        )
        .wrap(Some(if short { 2 } else { 4 }))
        .width(Length::Fill)
        .into_element();
        let content = Column::new()
            .spacing(CORNER_SPACING)
            .width(Length::Fill)
            .push(OmSectionLabel::new("Inputs × Outputs", self.skin))
            .push(counts);
        let padding = if short { SHORT_PADDING } else { CORNER_PADDING };
        XMatrixCell::header(content, self.skin)
            .size(geometry.header_column, geometry.header_height)
            .padding(padding, padding)
            .object_name("matrixCorner".to_owned())
            .into()
    }

    fn output_band(&self, geometry: &MatrixGeometry) -> Element<'a, MatrixEvent> {
        let short = geometry.short_header();
        let mut band = Row::new();
        for (column, output) in self.outputs.iter().enumerate() {
            band = band.push(self.output_header(geometry, column, output, short));
        }
        let pane = scrollable(band)
            .id(
                // clone: the view hands the widget its stable id each frame.
                self.ids.outputs.clone(),
            )
            .direction(Direction::Horizontal(Scrollbar::hidden()))
            .width(geometry.pane.width)
            .height(geometry.header_height);
        let mut semantics = Semantics::new("QQuickItem", Role::Group);
        semantics.object_name = Some("matrixOutputHeaderViewport".to_owned());
        SemanticWidget::new(semantics, WheelGate::new(pane, WheelPolicy::Bubble)).into()
    }

    fn output_header(
        &self,
        geometry: &MatrixGeometry,
        column: usize,
        output: &MatrixOutput<'a>,
        short: bool,
    ) -> Element<'a, MatrixEvent> {
        let tokens = self.tokens;
        let skin = self.skin;
        let roles = Roles::from_tokens(tokens);
        let target = MatrixTarget::Output(column);
        let icon = self.icon(
            output.icon,
            target,
            format!("matrixOutputIcon_{}", output.name),
        );
        let name = OmText::new(output.name, skin)
            .role(TextRole::Title)
            .bold()
            .color(roles.text_heading)
            .elide(Elide::Right)
            .width(Length::Fill);
        // The kind badge: `min(0.42 × width, max(48, implicitWidth + 14))`
        // wide, its text elided 8 px inside.
        let content_width = geometry.output_column - 24.0;
        let small = px(TextRole::BodySmall.pixels(tokens));
        let implicit = 0.6 * small * count_f32(output.kind.chars().count());
        let badge_width = (content_width * 0.42).min(48.0_f32.max(implicit + 14.0));
        let header = skin.style().matrix_header(
            skin,
            MatrixCellState {
                selected: self.selected_output == Some(column),
                focused: self.focused(-1, as_i32(column)),
                routed_color: None,
            },
        );
        let badge = container(
            OmText::new(output.kind, skin)
                .role(TextRole::BodySmall)
                .color(roles.text_secondary)
                .elide(Elide::Right)
                .width((badge_width - 8.0).max(0.0)),
        )
        .center_x(badge_width)
        .height(1.5 * small + 4.0)
        .center_y(1.5 * small + 4.0);
        let badge = Decorated::new(badge, header.kind_badge);
        let title = row![
            icon,
            container(name)
                .padding(Padding::ZERO.left(NAME_MARGIN).right(NAME_MARGIN))
                .width(Length::Fill),
            badge
        ]
        .height(TITLE_HEIGHT)
        .align_y(iced::alignment::Vertical::Center);
        let mut content = Column::new()
            .spacing(if short {
                SHORT_HEADER_SPACING
            } else {
                ROW_SPACING
            })
            .width(Length::Fill)
            .push(title);
        if !short {
            content = content.push(
                OmText::new(output.device, skin)
                    .color(roles.text_secondary)
                    .elide(Elide::Right)
                    .width(Length::Fill),
            );
        }
        content = content.push(self.fader(output.fader, target, None));
        let padding = if short { SHORT_PADDING } else { CELL_PADDING };
        let header = self.anchored(
            XMatrixCell::header(content, skin)
                .size(geometry.output_column, geometry.header_height)
                .padding(padding, padding)
                .selected(self.selected_output == Some(column))
                .focused(self.focused(-1, as_i32(column)))
                .last_column(column + 1 == self.outputs.len())
                .on_activate(MatrixEvent::OutputActivated(column))
                .accessible_name(output.name)
                .object_name(format!("matrixOutput_{}", output.name)),
            target,
        );
        // Enter and exit only: the header keeps every press.
        iced::widget::mouse_area(header)
            .on_enter(MatrixEvent::OutputHovered {
                column,
                entered: true,
            })
            .on_exit(MatrixEvent::OutputHovered {
                column,
                entered: false,
            })
            .into()
    }

    fn input_column(&self, geometry: &MatrixGeometry) -> Element<'a, MatrixEvent> {
        let mut rows = Column::new();
        for (row_index, input) in self.inputs.iter().enumerate() {
            rows = rows.push(self.input_header(geometry, row_index, input));
        }
        let pane = scrollable(rows)
            .id(
                // clone: the view hands the widget its stable id each frame.
                self.ids.inputs.clone(),
            )
            .direction(Direction::Vertical(Scrollbar::hidden()))
            .width(geometry.header_column)
            .height(geometry.pane.height);
        let mut semantics = Semantics::new("QQuickItem", Role::Group);
        semantics.object_name = Some("matrixInputHeaderViewport".to_owned());
        SemanticWidget::new(
            semantics,
            WheelGate::new(pane, WheelPolicy::Forward(MatrixEvent::HeaderWheel)),
        )
        .into()
    }

    fn input_header(
        &self,
        geometry: &MatrixGeometry,
        row_index: usize,
        input: &MatrixInput<'a>,
    ) -> Element<'a, MatrixEvent> {
        let tokens = self.tokens;
        let skin = self.skin;
        let roles = Roles::from_tokens(tokens);
        let target = MatrixTarget::Input(row_index);
        let icon = self.icon(
            input.icon,
            target,
            format!("matrixInputIcon_{}", input.name),
        );
        let name = OmText::new(input.name, skin)
            .role(TextRole::Title)
            .bold()
            .color(roles.text_heading)
            .elide(Elide::Right)
            .width(Length::Fill);
        let apps = OmText::new(input.apps, skin)
            .role(TextRole::BodySmall)
            .color(roles.text_secondary);
        let title = row![
            icon,
            container(name)
                .padding(Padding::ZERO.left(NAME_MARGIN).right(NAME_MARGIN))
                .width(Length::Fill),
            apps
        ]
        .height(TITLE_HEIGHT)
        .align_y(iced::alignment::Vertical::Center);
        // A fixed finite width is intentional: iced rows first measure Fill
        // text unconstrained and can then shrink its layout box without
        // asking it to reshape. Reserve the cell and title insets up front
        // so the shared text elider sees the real maximum and emits `…`.
        let effects_width =
            (geometry.header_column - 2.0 * SIDE_PADDING - 2.0 * NAME_MARGIN).max(0.0);
        let meta = row![
            OmText::new(input.effects, skin)
                .role(TextRole::BodySmall)
                .color(roles.text_secondary)
                .elide(Elide::Right)
                .width(Length::Fixed(effects_width))
                .object_name(format!("matrixInputEffects_{}", input.name)),
            OmText::new(input.deck, skin)
                .role(TextRole::BodySmall)
                .color(roles.text_secondary),
        ]
        .spacing(META_SPACING)
        .width(Length::Fill);
        let content = column![
            title,
            self.fader(input.fader, target, None),
            container(meta).align_right(Length::Fill)
        ]
        .spacing(ROW_SPACING)
        .width(Length::Fill);
        self.anchored(
            XMatrixCell::header(content, skin)
                .size(geometry.header_column, geometry.row_height)
                .selected(self.selected_input == Some(row_index))
                .focused(self.focused(as_i32(row_index), -1))
                .on_activate(MatrixEvent::InputActivated(row_index))
                .accessible_name(input.name)
                .object_name(format!("matrixInput_{}", input.name)),
            target,
        )
    }

    /// The cell with its focus id, when the screen gave a scope.
    fn anchored(
        &self,
        cell: XMatrixCell<'a, MatrixEvent>,
        target: MatrixTarget,
    ) -> Element<'a, MatrixEvent> {
        match self.focus_id(target, MatrixPart::Cell) {
            Some(id) => cell.focus_id(id).into(),
            None => cell.into(),
        }
    }

    fn body(&self, geometry: &MatrixGeometry) -> Element<'a, MatrixEvent> {
        let tokens = self.tokens;
        let skin = self.skin;
        let roles = Roles::from_tokens(tokens);
        let small = TextRole::BodySmall.pixels(tokens);
        let effect_style = skin.style().matrix_effect(skin);
        let mut rows = Column::new();
        for (row_index, input) in self.inputs.iter().enumerate() {
            let input_color = role_color(&roles, input.colour).unwrap_or(roles.accent);
            let tint = effect_style.routed_background(&roles, input_color);
            let routed_background = tint.unwrap_or(roles.bg);
            // One pigment per row: it depends only on the input colour and
            // the row's routed background.
            let pigment = effect_style.pigment(input_color, routed_background, roles.text_body);
            let mut band = Row::new();
            for (column, output) in self.outputs.iter().enumerate() {
                let cell = input.cells.get(column).copied().unwrap_or(MatrixCellValue {
                    routed: false,
                    note: "",
                    fader: FaderValue::default(),
                    scope: ScopeFeed::EMPTY,
                });
                // The 22 px spacer keeps every send fader on the input
                // fader's baseline.
                let target = MatrixTarget::Cell {
                    row: row_index,
                    column,
                };
                let mut content = Column::new()
                    .spacing(ROW_SPACING)
                    .width(Length::Fill)
                    .push(space().height(TITLE_HEIGHT));
                if cell.routed {
                    content = content.push(self.fader(cell.fader, target, tint)).push(
                        Label::new(cell.note, small, roles.text_secondary, &tokens.typography)
                            .align(LabelAlign::Right)
                            .wrap(None)
                            .width(Length::Fill)
                            .into_element(),
                    );
                } else {
                    content = content.push(
                        Label::new("Not routed", small, roles.text_disabled, &tokens.typography)
                            .align(LabelAlign::Right)
                            .width(Length::Fill)
                            .object_name("notRouted")
                            .into_element(),
                    );
                }
                let cell_widget = if cell.routed {
                    XMatrixCell::routed(content, skin, input_color)
                } else {
                    XMatrixCell::new(content, skin)
                };
                band = band.push(
                    self.anchored(
                        cell_widget
                            .size(geometry.output_column, geometry.row_height)
                            .last_column(column + 1 == self.outputs.len())
                            .selected(self.selected_cell == Some((row_index, column)))
                            .focused(self.focused(as_i32(row_index), as_i32(column)))
                            .on_activate(MatrixEvent::CellActivated {
                                row: row_index,
                                column,
                            })
                            .accessible_name(format!(
                                "{} to {}, {}",
                                input.name,
                                output.name,
                                if cell.routed { "on" } else { "off" }
                            ))
                            .effect(cell.routed.then_some(self.effect).flatten().map(|kind| {
                                EffectConfig {
                                    kind,
                                    packet: cell.fader.meter,
                                    muted: cell.fader.muted,
                                    color: pigment,
                                    accent: roles.accent,
                                    foreground: roles.text_body,
                                    yellow: roles.yellow,
                                    background: routed_background,
                                    seed: ((row_index as u64 + 1) << 32) | (column as u64 + 1),
                                    style: effect_style,
                                    scope: cell.scope,
                                }
                            }))
                            .object_name(format!("matrixCell_{}_{}", input.name, output.name)),
                        target,
                    ),
                );
            }
            rows = rows.push(band);
        }
        self.body_scroller(rows, geometry)
    }

    fn body_scroller(
        &self,
        rows: Column<'a, MatrixEvent>,
        geometry: &MatrixGeometry,
    ) -> Element<'a, MatrixEvent> {
        let scroller = scrollable(rows)
            .id(
                // clone: the view hands the widget its stable id each frame.
                self.ids.body.clone(),
            )
            .direction(Direction::Both {
                vertical: Scrollbar::default(),
                horizontal: Scrollbar::default(),
            })
            .width(geometry.pane.width)
            .height(geometry.pane.height)
            .on_scroll(|viewport| MatrixEvent::BodyScrolled(MatrixScroll::from(viewport)));
        let mut scroll_semantics = Semantics::new("OmScrollView", Role::ScrollView);
        scroll_semantics.object_name = Some("matrixScroller".to_owned());
        let mut viewport = Semantics::new("QQuickItem", Role::Group);
        viewport.object_name = Some("matrixBodyViewport".to_owned());
        viewport.state.clip = true;
        SemanticWidget::new(
            viewport,
            BackgroundClick::new(
                WheelGate::new(
                    SemanticWidget::new(scroll_semantics, scroller),
                    WheelPolicy::Scroll,
                ),
                MatrixEvent::BackgroundActivated,
            ),
        )
        .into()
    }
}
