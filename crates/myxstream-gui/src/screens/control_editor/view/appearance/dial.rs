//! Dial appearance zones and form composition.

use super::{
    AppearanceSection, CheckboxSpec, Column, Element, FaceRead, FieldZone, Length, MenuKind,
    Message, NumberRules, OmNumberField, OmScrollView, OmSectionLabel, OmText, OmTextInput, Space,
    State, TextRole, ViewCtx, alignment_value, appearance_pair, appearance_zone, cell,
    checkbox_enabled, container, content_row, editor_layout, focus, font_value, label_gap, row,
    toggle_button,
};

impl State {
    /// The dial inspector's Appearance: the live-face tile above the same
    /// two-column grammar as a key.
    pub(in super::super) fn dial_appearance<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        dense: bool,
        panel: bool,
    ) -> Element<'a, Message> {
        self.dial_appearance_zones(ctx, dense, panel, None)
    }

    /// The dial Appearance's Text and Face zones in their scroll view, below
    /// `preview` when one is given. A stage member draws its preview in the
    /// inspector's own preview column instead.
    #[expect(
        clippy::too_many_lines,
        reason = "the dial Appearance grid lays out its field groups in reading order"
    )]
    pub(in super::super) fn dial_appearance_zones<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        dense: bool,
        panel: bool,
        preview: Option<Element<'a, Message>>,
    ) -> Element<'a, Message> {
        let skin = ctx.skin;
        let gap = label_gap(skin, panel);
        let layout = editor_layout(skin);
        let column_gap = layout.row_gap_two_columns;
        let section_gap = layout.editor_section_gap;
        let state = self.selected_state();
        let catalog = ctx.deck.plugins().catalog.as_ref();
        let chosen_image = state
            .and_then(|state| state.image.as_ref())
            .is_some_and(|image| !image.as_str().is_empty())
            && !self.at_default_image(self.selected_index, catalog);
        let full_appearance = self.full_appearance() || chosen_image;
        let title_enabled = full_appearance || self.reads(FaceRead::Title);
        let show_title_enabled = full_appearance || self.reads(FaceRead::ShowTitle);
        let title_style_enabled = full_appearance || self.reads(FaceRead::TitleStyle);
        let title_size_enabled = full_appearance || self.reads(FaceRead::TitleSize);
        let image_enabled = full_appearance || self.reads(FaceRead::Image);
        let face_reason = self
            .shown_action(catalog)
            .map(|action| format!("Set by the {} face", action.name));
        let title_placeholder = self
            .shown_action(catalog)
            .and_then(|action| action.title_placeholder.as_ref())
            .map_or("", |placeholder| placeholder.as_str());

        let title_id = focus("title");
        let title = OmTextInput::new(
            state
                .and_then(|state| state.title.as_ref())
                .map_or("", |title| title.as_str()),
            skin,
        )
        .app(true)
        .placeholder(title_placeholder)
        .enabled_action(title_enabled)
        .accessible_name("Control title")
        .object_name("keyTitleInput")
        // clone: focus styling borrows the id after the widget takes its own copy.
        .focus(title_id.clone(), ctx.focus.is_focused(&title_id))
        .ring_visible(ctx.focus.shows_ring(&title_id))
        .live()
        .width(Length::Fill)
        .on_edit(Message::TitleEdited)
        .on_focus(Message::Focus(title_id));
        let title_cell = cell(
            "dialTitleCell",
            iced::widget::column![
                OmSectionLabel::new("Title", skin)
                    .caption()
                    .object_name("dialTitleLabel"),
                title
            ]
            .spacing(gap),
        );
        let show_cell = cell(
            "dialShowCell",
            iced::widget::column![
                OmSectionLabel::new("Show", skin)
                    .caption()
                    .object_name("dialShowLabel"),
                checkbox_enabled(
                    CheckboxSpec {
                        label: "Show title",
                        accessible: "Show title",
                        id: "show-title",
                        object: "dialShowTitle",
                    },
                    state.and_then(|state| state.show_title).unwrap_or(true),
                    Message::ToggleTitle,
                    ctx,
                    show_title_enabled,
                ),
            ]
            .spacing(gap),
        );
        // The dial inspector exposes the same title-position control as the
        // key inspector.
        let position_cell = cell(
            "dialPositionCell",
            iced::widget::column![
                OmSectionLabel::new("Position", skin)
                    .caption()
                    .object_name("dialPositionLabel"),
                self.select(
                    MenuKind::Position,
                    alignment_value(state),
                    "Title position",
                    "dialTitlePosition",
                    ctx,
                    dense,
                    full_appearance,
                ),
            ]
            .spacing(gap),
        );
        let font_cell = cell(
            "dialFontCell",
            iced::widget::column![
                OmSectionLabel::new("Font", skin)
                    .caption()
                    .object_name("dialFontLabel"),
                self.select(
                    MenuKind::Font,
                    font_value(state),
                    "Title font",
                    "dialFontSelect",
                    ctx,
                    dense,
                    title_style_enabled,
                ),
            ]
            .spacing(gap),
        );
        let size_id = focus("font-size");
        let stored_size = state
            .and_then(|state| state.font_size)
            .map_or(18, |size| i32::try_from(size.get()).unwrap_or(18));
        let default_bar = full_appearance
            && alignment_value(state) == "bottom"
            && state.and_then(|state| state.show_image).unwrap_or(true)
            && self.at_default_image(self.selected_index, catalog)
            && state
                .and_then(|state| state.image.as_ref())
                .is_some_and(|image| {
                    myxstream_core::deck_geometry::is_deck_key_glyph_reference(image.as_str())
                });
        let size_limit = (!full_appearance && self.reads(FaceRead::TitleSize)).then_some(16);
        let effective_size = size_limit.map_or(stored_size, |limit| {
            if stored_size == 18 {
                limit
            } else {
                stored_size.min(limit)
            }
        });
        let mut font_size = OmNumberField::new(f64::from(effective_size), skin)
            .app(true)
            .rules(NumberRules {
                minimum: 6.0,
                maximum: size_limit.map_or(64.0, f64::from),
                step: 1.0,
                decimals: Some(0),
            });
        if default_bar || size_limit.is_some_and(|limit| stored_size == 18 || stored_size >= limit)
        {
            font_size = font_size.display_value("Auto");
        }
        let font_size = font_size
            .enabled_action(title_size_enabled && !default_bar)
            .accessible_name("Font size")
            .object_name("dialFontSize")
            // clone: focus styling borrows the id after the widget takes its own copy.
            .focus(size_id.clone(), ctx.focus.is_focused(&size_id))
            .ring_visible(ctx.focus.shows_ring(&size_id))
            .width(Length::Fill)
            .on_focus(Message::Focus(size_id))
            .on_change(Message::FontSize);
        let bold = state.and_then(|state| state.bold).unwrap_or(false);
        let italic = state.and_then(|state| state.italic).unwrap_or(false);
        let size_cell = cell(
            "dialSizeCell",
            iced::widget::column![
                OmSectionLabel::new("Size", skin)
                    .caption()
                    .object_name("dialSizeLabel"),
                font_size,
            ]
            .spacing(gap),
        );
        let style_cell = cell(
            "dialStyleCell",
            iced::widget::column![
                OmSectionLabel::new("Style", skin)
                    .caption()
                    .object_name("dialStyleLabel"),
                row![
                    toggle_button(("Bold", "Bold", "bold", "dialBoldToggle"), bold, ctx)
                        .enabled_action(title_style_enabled)
                        .width(Length::FillPortion(1))
                        .on_press(Message::ToggleBold(!bold)),
                    toggle_button(
                        ("Italic", "Italic", "italic", "dialItalicToggle"),
                        italic,
                        ctx,
                    )
                    .enabled_action(title_style_enabled)
                    .width(Length::FillPortion(1))
                    .on_press(Message::ToggleItalic(!italic)),
                ]
                .spacing(gap),
            ]
            .spacing(gap),
        );
        let icon_cell = cell(
            "dialIconCell",
            iced::widget::column![
                OmSectionLabel::new("Icon", skin)
                    .caption()
                    .object_name("dialIconLabel"),
                self.icon_button(ctx, Length::Fill, image_enabled),
            ]
            .spacing(gap),
        );
        let scale_id = focus("image-scale");
        let scale = OmNumberField::new(
            state
                .and_then(|state| state.image_scale)
                .map_or(100.0, |scale| {
                    f64::from(i32::try_from(scale.get()).unwrap_or(100))
                }),
            skin,
        )
        .app(true)
        .rules(NumberRules {
            minimum: 1.0,
            maximum: 200.0,
            step: 1.0,
            decimals: Some(0),
        })
        .suffix("%")
        .enabled_action(self.artwork_set() && full_appearance)
        .accessible_name("Artwork scale")
        .object_name("dialArtworkScale")
        // clone: the number field reports the same id that focus styling reads.
        .focus(scale_id.clone(), ctx.focus.is_focused(&scale_id))
        .ring_visible(ctx.focus.shows_ring(&scale_id))
        .on_focus(Message::Focus(scale_id))
        .on_change(Message::ImageScale);
        let scale_cell: Element<'a, Message> = cell(
            "dialScaleCell",
            iced::widget::column![
                OmSectionLabel::new("Icon scale", skin)
                    .caption()
                    .object_name("dialIconScaleLabel"),
                scale.width(Length::Fill),
            ]
            .spacing(gap),
        );
        let horizontal_id = focus("image-offset-x");
        let horizontal = OmNumberField::new(
            state
                .and_then(|state| state.image_offset_x)
                .map_or(0.0, |offset| {
                    f64::from(i32::try_from(offset.get()).unwrap_or(0))
                }),
            skin,
        )
        .app(true)
        .rules(NumberRules {
            minimum: -100.0,
            maximum: 100.0,
            step: 1.0,
            decimals: Some(0),
        })
        .suffix("%")
        .enabled_action(chosen_image && full_appearance)
        .accessible_name("Offset X percent")
        .object_name("dialImageOffsetX")
        // clone: focus styling borrows the id after the widget takes its own copy.
        .focus(horizontal_id.clone(), ctx.focus.is_focused(&horizontal_id))
        .ring_visible(ctx.focus.shows_ring(&horizontal_id))
        .on_focus(Message::Focus(horizontal_id))
        .on_change(Message::ImageOffsetX);
        let vertical_id = focus("image-offset-y");
        let vertical = OmNumberField::new(
            state
                .and_then(|state| state.image_offset_y)
                .map_or(0.0, |offset| {
                    f64::from(i32::try_from(offset.get()).unwrap_or(0))
                }),
            skin,
        )
        .app(true)
        .rules(NumberRules {
            minimum: -100.0,
            maximum: 100.0,
            step: 1.0,
            decimals: Some(0),
        })
        .suffix("%")
        .enabled_action(chosen_image && full_appearance)
        .accessible_name("Offset Y percent")
        .object_name("dialImageOffsetY")
        // clone: focus styling borrows the id after the widget takes its own copy.
        .focus(vertical_id.clone(), ctx.focus.is_focused(&vertical_id))
        .ring_visible(ctx.focus.shows_ring(&vertical_id))
        .on_focus(Message::Focus(vertical_id))
        .on_change(Message::ImageOffsetY);
        let transform_cell = cell(
            "dialImageTransformCell",
            appearance_pair(
                "dialImageOffsetsRow",
                cell(
                    "dialImageOffsetXCell",
                    iced::widget::column![
                        OmSectionLabel::new("Offset X", skin).caption(),
                        horizontal.width(Length::Fill),
                    ]
                    .spacing(gap),
                ),
                cell(
                    "dialImageOffsetYCell",
                    iced::widget::column![
                        OmSectionLabel::new("Offset Y", skin).caption(),
                        vertical.width(Length::Fill),
                    ]
                    .spacing(gap),
                ),
                column_gap,
            ),
        );
        let reveal_enabled = self.face_background_value(catalog) == "plate";
        let reveal = checkbox_enabled(
            CheckboxSpec {
                label: "Reveal page touch-strip background",
                accessible: "Reveal page touch-strip background",
                id: "inherit-background",
                object: "dialInheritBackground",
            },
            state
                .and_then(|state| state.inherit_background)
                .unwrap_or(false),
            Message::ToggleInheritBackground,
            ctx,
            reveal_enabled,
        );
        let text_colour = self.appearance_colour_row(
            "dialTextColourRow",
            "dialTextColourLabel",
            "Text colour",
            ("Text colour", "Dial text follows the theme"),
            "text-colour",
            "dialTextColour",
            ctx,
            title_style_enabled,
        );
        let Some(draft) = &self.draft else {
            return Space::new().into();
        };
        let text_fields = self.tab_fields_zone(draft, ctx, dense, FieldZone::Text, false, false);
        let face_fields = self.tab_fields_zone(draft, ctx, dense, FieldZone::Face, true, false);

        let face_owned = !full_appearance && face_reason.is_some();
        let mut text_content = Self::appearance_section_rows(
            face_reason.as_deref().filter(|_| face_owned),
            "dialTextFaceReason",
            ctx,
        )
        .push(title_cell)
        .push(show_cell)
        .push(appearance_pair(
            "dialPositionFontRow",
            position_cell,
            font_cell,
            column_gap,
        ))
        .push(appearance_pair(
            "dialSizeStyleRow",
            size_cell,
            style_cell,
            column_gap,
        ))
        .push(text_colour);
        if default_bar {
            text_content = text_content.push(
                OmText::new("The strip's bar has one size", skin)
                    .role(TextRole::BodySmall)
                    .color(skin.roles().text_disabled)
                    .object_name("dialBarSizeReason"),
            );
        }
        if let Some(fields) = text_fields {
            text_content = text_content.push(fields);
        }

        let mut icon_content = Self::appearance_section_rows(
            face_reason.as_deref().filter(|_| face_owned),
            "dialIconFaceReason",
            ctx,
        )
        .push(icon_cell)
        .push(checkbox_enabled(
            CheckboxSpec {
                label: "Show icon",
                accessible: "Show icon",
                id: "show-icon",
                object: "dialShowIcon",
            },
            state.and_then(|state| state.show_image).unwrap_or(true),
            Message::ToggleImage,
            ctx,
            full_appearance,
        ))
        .push(scale_cell)
        .push(transform_cell);
        if !face_owned && !chosen_image {
            icon_content = icon_content.push(
                OmText::new("Offsets apply to icons you choose", skin)
                    .role(TextRole::BodySmall)
                    .color(skin.roles().text_disabled)
                    .object_name("dialOffsetReason"),
            );
        }
        let mut content = Column::new().spacing(section_gap).width(Length::Fill);
        content = content.push(appearance_zone(
            "dialTextZone",
            "dialTextZoneHeader",
            "dialTextZoneContent",
            "Text".to_owned(),
            self.appearance_reset(AppearanceSection::Text, "Text", ctx),
            text_content,
            true,
            skin,
        ));
        content = content.push(appearance_zone(
            "dialIconZone",
            "dialIconZoneHeader",
            "dialIconZoneContent",
            "Icon".to_owned(),
            self.appearance_reset(AppearanceSection::Icon, "Icon", ctx),
            icon_content,
            false,
            skin,
        ));
        let face_content = self.face_rows(face_fields, Some(reveal), ctx);
        content = content.push(appearance_zone(
            "dialFaceZone",
            "dialFaceZoneHeader",
            "dialFaceZoneContent",
            "Face".to_owned(),
            self.appearance_reset(AppearanceSection::Face, "Face", ctx),
            face_content,
            false,
            skin,
        ));
        let zones: Element<'a, Message> = OmScrollView::new(content, skin)
            .overlay_bar(editor_layout(skin).editor_scrollbar_width)
            .width(Length::Fill)
            .height(Length::Fill)
            .focus_reveal_id("dialAppearanceSections")
            .into();
        match preview {
            None => zones,
            Some(preview) if panel => iced::widget::column![
                container(preview)
                    .padding(
                        iced::Padding::default()
                            .right(editor_layout(skin).editor_panel_padding)
                            .left(editor_layout(skin).editor_panel_padding),
                    )
                    .width(Length::Fill),
                zones
            ]
            .spacing(section_gap)
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
            Some(preview) => content_row([preview, zones], section_gap),
        }
    }
}
