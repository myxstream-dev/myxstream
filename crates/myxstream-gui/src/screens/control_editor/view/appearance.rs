//! Key and dial appearance forms and previews.
//! `dial` holds dial appearance zones and form composition.

mod dial;

use super::{
    ActionCatalog, ButtonVariant, CheckboxSpec, ChipKind, ColorOrTheme, ColourField, Column,
    ControlSpec, Controller, Element, FaceRead, FieldTab, FieldZone, Length, MenuKind, Message,
    NumberRules, OmButton, OmChip, OmNumberField, OmScrollView, OmSectionLabel, OmSelect, OmText,
    OmTextInput, Role, RouteMessage, SelectOption, SemanticWidget, Semantics, Space, State,
    TextRole, ViewCtx, alignment_value, appearance_pair, appearance_zone, builtin_action,
    builtin_for_action, cell, checkbox_enabled, column_gutter, container, content_row,
    editor_layout, editor_schema, focus, font_value, label_gap, menu_options,
    option_preview_native, route_children, row, schema_form, toggle_button, zone_header,
};

use crate::screens::control_editor::AppearanceSection;
use myxstream_core::values::PlateColour;

impl State {
    fn appearance_section_rows<'a>(
        reason: Option<&str>,
        reason_object: &'static str,
        ctx: &ViewCtx<'a>,
    ) -> Column<'a, Message> {
        let mut rows = Column::new()
            .spacing(editor_layout(ctx.skin).row_gap)
            .width(Length::Fill);
        if let Some(reason) = reason {
            rows = rows.push(
                OmText::new(reason.to_owned(), ctx.skin)
                    .role(TextRole::BodySmall)
                    .color(ctx.skin.roles().text_disabled)
                    .object_name(reason_object),
            );
        }
        rows
    }

    fn face_rows<'a>(
        &'a self,
        fields: Option<Element<'a, Message>>,
        dial_reveal: Option<Element<'a, Message>>,
        ctx: &ViewCtx<'a>,
    ) -> Column<'a, Message> {
        let mut rows = Column::new()
            .spacing(editor_layout(ctx.skin).row_gap)
            .width(Length::Fill);
        if let Some(fields) = fields {
            rows = rows.push(fields);
        }
        let catalog = ctx.deck.plugins().catalog.as_ref();
        rows = rows.push(self.face_select_row(
            MenuKind::Background,
            "Background",
            "appearanceBackground",
            OmSelect::new(
                menu_options(MenuKind::Background),
                self.face_background_value(catalog),
                ctx.skin,
            ),
            ctx,
        ));
        if let Some(plate) = self.selected_plate(catalog) {
            let (value, label, colour) = match plate {
                PlateColour::Custom(hex) => {
                    (hex.to_string(), hex.to_string().to_uppercase(), hex.rgb())
                }
                PlateColour::Role(role) => (
                    role.as_str().to_owned(),
                    self.plate_role_label(role).to_owned(),
                    self.plate_role_colour(role),
                ),
            };
            // clone: OmSelect takes ownership of both the option and the selected value.
            let select = OmSelect::new([SelectOption::new(value.clone(), label)], value, ctx.skin)
                .colour_chip(Some(myxstream_widgets::theme::iced_color(colour)));
            rows = rows.push(self.face_select_row(
                MenuKind::PlateColour,
                "Plate colour",
                "appearancePlateColour",
                select,
                ctx,
            ));
        }
        if let Some(reveal) = dial_reveal {
            rows = rows.push(reveal);
        }
        rows
    }

    fn face_select_row<'a>(
        &'a self,
        kind: MenuKind,
        label: &'static str,
        object: &'static str,
        select: OmSelect<'a, Message>,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let id = focus(kind.opener());
        iced::widget::column![
            OmSectionLabel::new(label, ctx.skin).caption(),
            select
                .app(true)
                .open(self.menu.as_ref().is_some_and(|menu| menu.kind == kind))
                .enabled_action(self.form_enabled())
                .accessible_name(label)
                .object_name(object)
                .width(Length::Fill)
                // clone: the trigger owns its focus id and reports it on activation.
                .focus(id.clone(), ctx.focus.is_focused(&id))
                .ring_visible(ctx.focus.shows_ring(&id))
                .on_focus(Message::Focus(id))
                .on_open(move |anchor| Message::OpenMenu(kind, Some(anchor)))
                .on_close(Message::Menu(kind, myxstream_widgets::om::MenuEvent::Close)),
        ]
        .spacing(label_gap(ctx.skin, true))
        .into()
    }

    pub(super) fn appearance<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        dense: bool,
        panel: bool,
    ) -> Element<'a, Message> {
        let Some(draft) = &self.draft else {
            return Space::new().into();
        };
        if draft.controller == Controller::Encoder {
            return self.dial_appearance(ctx, dense, panel);
        }
        let rail = self.state_rail(ctx, dense, panel);
        if panel {
            let mut fixed = Column::new()
                .spacing(ctx.skin.metrics().space(16.0))
                .width(Length::Fill);
            if self.rail_visible() {
                fixed = fixed.push(
                    container(
                        Column::new()
                            .spacing(editor_layout(ctx.skin).editor_heading_field_gap)
                            .push(
                                OmSectionLabel::new("State", ctx.skin)
                                    .object_name("keyStateEyebrow"),
                            )
                            .push(rail),
                    )
                    .padding(
                        iced::Padding::default()
                            .right(editor_layout(ctx.skin).editor_panel_padding)
                            .left(editor_layout(ctx.skin).editor_panel_padding),
                    )
                    .width(Length::Fill),
                );
            }
            let zones = OmScrollView::new(self.key_appearance(draft, ctx, dense, true), ctx.skin)
                .overlay_bar(editor_layout(ctx.skin).editor_scrollbar_width)
                .width(Length::Fill)
                .height(Length::Fill)
                .focus_reveal_id("keyAppearanceSections");
            fixed.push(zones).into()
        } else {
            let zones = OmScrollView::new(self.key_appearance(draft, ctx, dense, false), ctx.skin)
                .overlay_bar(editor_layout(ctx.skin).editor_scrollbar_width)
                .width(Length::Fill)
                .height(Length::Fill)
                .focus_reveal_id("keyAppearanceSections");
            content_row([rail, zones.into()], ctx.skin.metrics().space(8.0))
        }
    }

    /// The selected state's manifest name (`selectedStateName`).
    pub(in crate::screens::control_editor) fn selected_state_name(&self) -> &str {
        self.rail_projection
            .as_ref()
            .and_then(|projection| projection.borrow_owner().rows.get(self.selected_index))
            .map_or("", |row| row.name.as_str())
    }

    pub(in crate::screens::control_editor) fn artwork_set(&self) -> bool {
        self.selected_state()
            .and_then(|state| state.image.as_ref())
            .is_some_and(|image| !image.as_str().is_empty())
    }

    /// The Icon button's label: `Icon ▾` with no
    /// image, `Default ▾` while the selected
    /// state shows its default image, `Library · <name> ▾` when its image is
    /// a library row's, whether or not the picker has opened, else
    /// `custom ▾`.
    pub(super) fn icon_label(&self, catalog: Option<&ActionCatalog>) -> String {
        let Some(reference) = self
            .selected_state()
            .and_then(|state| state.image.as_ref())
            .map(myxstream_ipc::dto::deck::layout::StateImage::as_str)
            .filter(|image| !image.is_empty())
        else {
            return "Icon ▾".to_owned();
        };
        if self.at_default_image(self.selected_index, catalog) {
            return "Default ▾".to_owned();
        }
        let shown = self
            .icons
            .packs()
            .iter()
            .flat_map(|pack| self.icons.icons(&pack.id))
            .find(|row| row.reference == reference)
            .map(|row| row.name.as_str());
        match shown.or_else(|| self.library_names.name(reference)) {
            Some(name) => format!("Library · {name} ▾"),
            None => "custom ▾".to_owned(),
        }
    }

    fn appearance_reset<'a>(
        &'a self,
        section: AppearanceSection,
        label: &'static str,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let suffix = match section {
            AppearanceSection::Text => "text",
            AppearanceSection::Icon => "icon",
            AppearanceSection::Face => "face",
        };
        let id = focus(&format!("reset-{suffix}"));
        OmButton::new("Reset", ctx.skin)
            .app(true)
            .variant(ButtonVariant::Outline)
            .enabled_action(self.appearance_section_dirty(section, ctx))
            .accessible_name(format!("Reset {label} appearance"))
            .object_name(format!("appearanceReset{label}"))
            // clone: the button owns its focus id while styling still borrows it.
            .focus(id.clone(), ctx.focus.is_focused(&id))
            .ring_visible(ctx.focus.shows_ring(&id))
            .on_press(Message::ResetAppearance(section))
            .into()
    }

    fn appearance_section_dirty(&self, section: AppearanceSection, ctx: &ViewCtx<'_>) -> bool {
        let Some(draft) = self.draft.as_ref() else {
            return false;
        };
        let catalog = ctx.deck.plugins().catalog.as_ref();
        let state = self.selected_state();
        let legacy_dirty = state.is_some_and(|state| match section {
            AppearanceSection::Text => {
                let default_alignment = self
                    .default_image(self.selected_index, catalog)
                    .map(|_| myxstream_ipc::dto::deck::layout::Alignment::Bottom);
                state.show_title == Some(false)
                    || state.show_readout == Some(false)
                    || state
                        .alignment
                        .unwrap_or(myxstream_ipc::dto::deck::layout::Alignment::Middle)
                        != default_alignment
                            .unwrap_or(myxstream_ipc::dto::deck::layout::Alignment::Middle)
                    || state.font_family.is_some_and(|value| {
                        value != myxstream_ipc::dto::deck::layout::FontFamily::Sans
                    })
                    || state.font_size.is_some_and(|value| value.get() != 18)
                    || state.bold == Some(true)
                    || state.italic == Some(true)
                    || state
                        .colour
                        .is_some_and(|value| value != ColorOrTheme::Theme)
            }
            AppearanceSection::Icon => {
                !self.at_default_image(self.selected_index, catalog)
                    || state.show_image == Some(false)
                    || state.image_scale.is_some_and(|value| value.get() != 100)
                    || state.image_offset_x.is_some_and(|value| value.get() != 0)
                    || state.image_offset_y.is_some_and(|value| value.get() != 0)
            }
            AppearanceSection::Face => {
                self.face_background_value(catalog) != "themed"
                    || state.inherit_background == Some(true)
            }
        });
        let child = self
            .selection
            .as_ref()
            .and_then(|selection| selection.child)
            .and_then(|index| route_children(draft).get(index));
        let controller = child.map_or(draft.controller, |child| child.controller);
        let schema = child
            .and_then(|_| {
                self.shown_action(catalog)
                    .map(|action| action.settings.schema())
            })
            .or_else(|| editor_schema(Some(draft), catalog));
        let Some(schema) = schema else {
            return legacy_dirty;
        };
        let zone = match section {
            AppearanceSection::Text => FieldZone::Text,
            AppearanceSection::Icon => FieldZone::Icon,
            AppearanceSection::Face => FieldZone::Face,
        };
        let unzoned = match controller {
            Controller::Keypad => section == AppearanceSection::Icon,
            Controller::Encoder | Controller::Neo => section == AppearanceSection::Face,
        };
        let defaults = schema.defaults(controller);
        let settings = child
            .and_then(|_| self.route.as_ref().map(|(_, route)| &route.canonical))
            .unwrap_or(&self.canonical);
        legacy_dirty
            || schema
                .fields_for(controller, myxstream_actions::schema::Surface::Editor)
                .into_iter()
                .filter(|field| {
                    field.tab == FieldTab::Appearance
                        && (field.zone == Some(zone) || unzoned && field.zone.is_none())
                })
                .flat_map(myxstream_actions::schema::Field::stored_keys)
                .any(|key| settings.get(key) != defaults.get(key))
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the key Appearance grid lays out its field groups in reading order"
    )]
    pub(super) fn key_appearance<'a>(
        &'a self,
        draft: &'a ControlSpec,
        ctx: &ViewCtx<'a>,
        dense: bool,
        panel: bool,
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
        let native_title_limit = self.native_title_limit.value_or_legacy();
        let title_size_enabled =
            full_appearance || (self.reads(FaceRead::TitleSize) && native_title_limit.is_some());
        let image_enabled = full_appearance || self.reads(FaceRead::Image);
        let face_reason = self
            .shown_action(catalog)
            .map(|action| format!("Set by the {} face", action.name));
        // Two or more effective states: every label names the state it
        // edits, and every edit applies to that state only.
        let multi = self.rail_visible();
        let state_name = self.selected_state_name();
        let title_placeholder = builtin_action(draft, catalog)
            .and_then(|action| action.title_placeholder.as_ref())
            .map_or("", |placeholder| placeholder.as_str());

        // The zone header carries the state name; field labels stay concise.
        let title_label = "Title";
        let title_id = focus("title");
        let title_input = OmTextInput::new(
            state
                .and_then(|state| state.title.as_ref())
                .map_or("", |title| title.as_str()),
            skin,
        )
        .app(true)
        .placeholder(title_placeholder)
        .enabled_action(title_enabled)
        .accessible_name("Key title")
        .object_name("keyTitleInput")
        // clone: focus styling borrows the id after the widget takes its own copy.
        .focus(title_id.clone(), ctx.focus.is_focused(&title_id))
        .ring_visible(ctx.focus.shows_ring(&title_id))
        .live()
        .width(Length::Fill)
        .on_edit(Message::TitleEdited)
        .on_focus(Message::Focus(title_id));
        let title_head = row![
            OmSectionLabel::new(title_label, skin)
                .caption()
                .object_name("keyTitleLabel")
        ]
        .spacing(gap);
        let title_row = row![title_input].spacing(gap);
        let title_cell = cell(
            "keyTitleCell",
            iced::widget::column![title_head, title_row].spacing(gap),
        );

        // Show: Icon / Text / State.
        let show_cell = cell(
            "keyShowCell",
            iced::widget::column![
                OmSectionLabel::new("Show", skin)
                    .caption()
                    .object_name("keyShowLabel"),
                row![
                    checkbox_enabled(
                        CheckboxSpec {
                            label: "Text",
                            accessible: "Show the title",
                            id: "show-title",
                            object: "keyShowText",
                        },
                        state.and_then(|state| state.show_title).unwrap_or(true),
                        Message::ToggleTitle,
                        ctx,
                        show_title_enabled,
                    ),
                    checkbox_enabled(
                        CheckboxSpec {
                            label: "State",
                            accessible: "Show the status line",
                            id: "show-readout",
                            object: "keyShowState",
                        },
                        state.and_then(|state| state.show_readout).unwrap_or(true),
                        Message::ToggleReadout,
                        ctx,
                        full_appearance,
                    ),
                ]
                .spacing(column_gutter(skin, dense)),
            ]
            .spacing(gap),
        );
        let icon_show_cell = cell(
            "keyIconShowCell",
            iced::widget::column![
                OmSectionLabel::new("Show", skin)
                    .caption()
                    .object_name("keyIconShowLabel"),
                checkbox_enabled(
                    CheckboxSpec {
                        label: "Icon",
                        accessible: "Show the icon",
                        id: "show-icon",
                        object: "keyShowIcon",
                    },
                    state.and_then(|state| state.show_image).unwrap_or(true),
                    Message::ToggleImage,
                    ctx,
                    full_appearance,
                ),
            ]
            .spacing(gap),
        );

        // Position and Font selects.
        let position_cell = cell(
            "keyPositionCell",
            iced::widget::column![
                OmSectionLabel::new("Position", skin)
                    .caption()
                    .object_name("keyPositionLabel"),
                self.select(
                    MenuKind::Position,
                    alignment_value(state),
                    "Title position",
                    "keyTitlePosition",
                    ctx,
                    dense,
                    full_appearance,
                ),
            ]
            .spacing(gap),
        );
        let font_cell = cell(
            "keyFontCell",
            iced::widget::column![
                OmSectionLabel::new("Font", skin)
                    .caption()
                    .object_name("keyFontLabel"),
                self.select(
                    MenuKind::Font,
                    font_value(state),
                    "Title font",
                    "keyFontSelect",
                    ctx,
                    dense,
                    title_style_enabled,
                ),
            ]
            .spacing(gap),
        );

        // Size and style. Native faces retain the style row but
        // own title geometry.
        let size_id = focus("font-size");
        let stored_size = state
            .and_then(|state| state.font_size)
            .map_or(18, |size| i32::try_from(size.get()).unwrap_or(18));
        let bottom_deck_key_glyph = full_appearance
            && alignment_value(state) == "bottom"
            && state.and_then(|state| state.show_image).unwrap_or(true)
            && self.at_default_image(self.selected_index, catalog)
            && state
                .and_then(|state| state.image.as_ref())
                .is_some_and(|image| {
                    myxstream_core::deck_geometry::is_deck_key_glyph_reference(image.as_str())
                });
        let bar_limit = bottom_deck_key_glyph
            .then_some(self.selection.as_ref())
            .flatten()
            .and_then(|selection| option_preview_native(selection, ctx.deck))
            .map(|size| myxstream_widgets::deck::glyph_bar_font_limit(size.height));
        let size_limit = bar_limit.or_else(|| {
            (!full_appearance && self.reads(FaceRead::TitleSize))
                .then_some(native_title_limit)
                .flatten()
        });
        let effective_size = size_limit.map_or(stored_size, |limit| {
            if stored_size == 18 {
                i32::from(limit)
            } else {
                stored_size.min(i32::from(limit))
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
        if size_limit.is_some_and(|limit| stored_size == 18 || stored_size >= i32::from(limit)) {
            font_size = font_size.display_value("Auto");
        }
        let font_size = font_size
            .enabled_action(title_size_enabled)
            .accessible_name("Title size")
            .object_name("keyFontSize")
            // clone: focus styling borrows the id after the widget takes its own copy.
            .focus(size_id.clone(), ctx.focus.is_focused(&size_id))
            .ring_visible(ctx.focus.shows_ring(&size_id))
            .width(Length::Fill)
            .on_focus(Message::Focus(size_id))
            .on_change(Message::FontSize);
        let bold = state.and_then(|state| state.bold).unwrap_or(false);
        let italic = state.and_then(|state| state.italic).unwrap_or(false);
        let size_cell = cell(
            "keySizeCell",
            iced::widget::column![
                OmSectionLabel::new("Size", skin)
                    .caption()
                    .object_name("keySizeLabel"),
                font_size,
            ]
            .spacing(gap),
        );
        let style_cell = cell(
            "keyStyleCell",
            iced::widget::column![
                OmSectionLabel::new("Style", skin)
                    .caption()
                    .object_name("keyStyleLabel"),
                row![
                    toggle_button(("Bold", "Bold", "bold", "keyBoldToggle"), bold, ctx)
                        .enabled_action(title_style_enabled)
                        .width(Length::FillPortion(1))
                        .on_press(Message::ToggleBold(!bold)),
                    toggle_button(
                        ("Italic", "Italic", "italic", "keyItalicToggle"),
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
            "keyIconCell",
            iced::widget::column![
                OmSectionLabel::new("Icon", skin)
                    .caption()
                    .object_name("keyIconLabel"),
                self.icon_button(ctx, Length::Fill, image_enabled),
            ]
            .spacing(gap),
        );

        // Icon scale %: enabled with an icon, 10–200 step 5.
        let scale_id = focus("image-scale");
        let image_scale = OmNumberField::new(
            state
                .and_then(|state| state.image_scale)
                .map_or(100.0, |scale| {
                    f64::from(i32::try_from(scale.get()).unwrap_or(100))
                }),
            skin,
        )
        .app(true)
        .rules(NumberRules {
            minimum: 10.0,
            maximum: 200.0,
            step: 5.0,
            decimals: Some(0),
        })
        .suffix("%")
        .enabled_action(self.artwork_set() && full_appearance)
        .accessible_name("Icon scale percent")
        .object_name("keyIconScale")
        // clone: focus styling borrows the id after the widget takes its own copy.
        .focus(scale_id.clone(), ctx.focus.is_focused(&scale_id))
        .ring_visible(ctx.focus.shows_ring(&scale_id))
        .on_focus(Message::Focus(scale_id))
        .on_change(Message::ImageScale);

        let text_colour = self.appearance_colour_row(
            "keyTextColourRow",
            "keyTextColourLabel",
            "Text colour",
            ("Text colour", "Theme colour"),
            "text-colour",
            "keyTextColourSwatch",
            ctx,
            title_style_enabled,
        );
        let scale_cell = cell(
            "keyIconScaleCell",
            iced::widget::column![
                OmSectionLabel::new("Icon scale", skin)
                    .caption()
                    .object_name("keyIconScaleLabel"),
                image_scale.width(Length::Fill),
            ]
            .spacing(gap),
        );
        let offset_step = 1.0;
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
            step: offset_step,
            decimals: Some(0),
        })
        .suffix("%")
        .enabled_action(chosen_image && full_appearance)
        .accessible_name("Offset X percent")
        .object_name("keyImageOffsetX")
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
            step: offset_step,
            decimals: Some(0),
        })
        .suffix("%")
        .enabled_action(chosen_image && full_appearance)
        .accessible_name("Offset Y percent")
        .object_name("keyImageOffsetY")
        // clone: focus styling borrows the id after the widget takes its own copy.
        .focus(vertical_id.clone(), ctx.focus.is_focused(&vertical_id))
        .ring_visible(ctx.focus.shows_ring(&vertical_id))
        .on_focus(Message::Focus(vertical_id))
        .on_change(Message::ImageOffsetY);
        let transform_cell = cell(
            "keyImageTransformCell",
            appearance_pair(
                "keyImageOffsetsRow",
                cell(
                    "keyImageOffsetXCell",
                    iced::widget::column![
                        OmSectionLabel::new("Offset X", skin).caption(),
                        horizontal.width(Length::Fill),
                    ]
                    .spacing(gap),
                ),
                cell(
                    "keyImageOffsetYCell",
                    iced::widget::column![
                        OmSectionLabel::new("Offset Y", skin).caption(),
                        vertical.width(Length::Fill),
                    ]
                    .spacing(gap),
                ),
                column_gap,
            ),
        );
        let text_fields =
            self.tab_fields_zone(draft, ctx, dense, FieldZone::Text, false, chosen_image);
        let face_fields =
            self.tab_fields_zone(draft, ctx, dense, FieldZone::Face, false, chosen_image);
        let icon_fields =
            self.tab_fields_zone(draft, ctx, dense, FieldZone::Icon, true, chosen_image);

        let face_owned = !full_appearance && face_reason.is_some();
        let mut text_content = Self::appearance_section_rows(
            face_reason.as_deref().filter(|_| face_owned),
            "keyTextFaceReason",
            ctx,
        )
        .push(title_cell)
        .push(show_cell)
        .push(appearance_pair(
            "keyPositionFontRow",
            position_cell,
            font_cell,
            column_gap,
        ))
        .push(appearance_pair(
            "keySizeStyleRow",
            size_cell,
            style_cell,
            column_gap,
        ))
        .push(text_colour);
        if let Some(fields) = text_fields {
            text_content = text_content.push(fields);
        }

        let mut icon_content = Self::appearance_section_rows(
            face_reason.as_deref().filter(|_| face_owned),
            "keyIconFaceReason",
            ctx,
        )
        .push(icon_cell)
        .push(icon_show_cell)
        .push(scale_cell)
        .push(transform_cell);
        if !face_owned && !chosen_image {
            icon_content = icon_content.push(
                OmText::new("Offsets apply to icons you choose", skin)
                    .role(TextRole::BodySmall)
                    .color(skin.roles().text_disabled)
                    .object_name("keyOffsetReason"),
            );
        }
        if let Some(fields) = icon_fields {
            icon_content = icon_content.push(fields);
        }

        let text_header = zone_header("Text", multi, state_name);
        let face_header = zone_header("Face", multi, state_name);
        let icon_header = zone_header("Icon", multi, state_name);
        let mut content = Column::new().spacing(section_gap).width(Length::Fill);
        content = content.push(appearance_zone(
            "keyTextZone",
            "keyTextZoneHeader",
            "keyTextZoneContent",
            text_header,
            self.appearance_reset(AppearanceSection::Text, "Text", ctx),
            text_content,
            true,
            skin,
        ));
        content = content.push(appearance_zone(
            "keyIconZone",
            "keyIconZoneHeader",
            "keyIconZoneContent",
            icon_header,
            self.appearance_reset(AppearanceSection::Icon, "Icon", ctx),
            icon_content,
            false,
            skin,
        ));
        let face_content = self.face_rows(face_fields, None, ctx);
        content = content.push(appearance_zone(
            "keyFaceZone",
            "keyFaceZoneHeader",
            "keyFaceZoneContent",
            face_header,
            self.appearance_reset(AppearanceSection::Face, "Face", ctx),
            face_content,
            false,
            skin,
        ));
        content.into()
    }

    /// One editor tab's schema fields (`tab`), `None` when the tab
    /// has none to show.
    pub(super) fn tab_fields<'a>(
        &'a self,
        draft: &'a ControlSpec,
        ctx: &ViewCtx<'a>,
        dense: bool,
        tab: FieldTab,
    ) -> Option<Element<'a, Message>> {
        if tab == FieldTab::Action {
            return self.action_fields(draft, ctx, dense, true);
        }
        let schema = editor_schema(Some(draft), ctx.deck.plugins().catalog.as_ref())?;
        let skin = ctx.skin;
        let focused = ctx.focus.focused().cloned();
        let ring_visible = ctx.focus.ring().show(true);
        let enabled = self.form_enabled();
        schema_form::shows_tab(schema, &self.canonical, draft.controller, tab).then(|| {
            iced::widget::responsive(move |size| {
                schema_form::view(
                    schema,
                    &self.canonical,
                    draft.controller,
                    &self.sources,
                    &self.fields,
                    skin,
                    focused.as_ref(),
                    ring_visible,
                    enabled,
                    size.width,
                    dense,
                    Some(tab),
                )
                .map(Message::Field)
            })
            .into()
        })
    }

    /// One Action tab's schema fields, grouped and framed from the schema.
    pub(super) fn action_fields<'a>(
        &'a self,
        draft: &'a ControlSpec,
        ctx: &ViewCtx<'a>,
        dense: bool,
        first_section: bool,
    ) -> Option<Element<'a, Message>> {
        let schema = editor_schema(Some(draft), ctx.deck.plugins().catalog.as_ref())?;
        let skin = ctx.skin;
        let focused = ctx.focus.focused().cloned();
        let ring_visible = ctx.focus.ring().show(true);
        let enabled = self.form_enabled();
        schema_form::shows_tab(schema, &self.canonical, draft.controller, FieldTab::Action).then(
            || {
                iced::widget::responsive(move |size| {
                    schema_form::view_action(
                        schema,
                        &self.canonical,
                        draft.controller,
                        &self.sources,
                        &self.fields,
                        skin,
                        focused.as_ref(),
                        ring_visible,
                        enabled,
                        size.width,
                        dense,
                        "Settings",
                        first_section,
                    )
                    .map(Message::Field)
                })
                .into()
            },
        )
    }

    /// Appearance schema fields assigned to one framed zone. Fields without
    /// `zone` join the Icon zone on keys and Face zone on dials.
    pub(super) fn tab_fields_zone<'a>(
        &'a self,
        draft: &'a ControlSpec,
        ctx: &ViewCtx<'a>,
        dense: bool,
        zone: FieldZone,
        include_unzoned: bool,
        image_owns_ground: bool,
    ) -> Option<Element<'a, Message>> {
        let skin = ctx.skin;
        let focused = ctx.focus.focused().cloned();
        let ring_visible = ctx.focus.ring().show(true);
        let enabled = self.form_enabled();
        if let Some(index) = self
            .selection
            .as_ref()
            .and_then(|selection| selection.child)
            && let Some(child) = route_children(draft).get(index)
            && let Some((_, route)) = &self.route
            && let Some(schema) =
                builtin_for_action(&child.action, ctx.deck.plugins().catalog.as_ref())
                    .map(|action| action.settings.schema())
        {
            return schema_form::child_shows_zone(
                schema,
                &route.canonical,
                child.controller,
                zone,
                include_unzoned,
            )
            .then(|| {
                iced::widget::responsive(move |size| {
                    schema_form::child_zone_view(
                        schema,
                        &route.canonical,
                        child.controller,
                        &self.sources,
                        &route.fields,
                        skin,
                        focused.as_ref(),
                        ring_visible,
                        enabled,
                        size.width,
                        zone,
                        include_unzoned,
                    )
                    .map(|message| Message::Route(RouteMessage::Field(message)))
                })
                .into()
            });
        }
        let schema = editor_schema(Some(draft), ctx.deck.plugins().catalog.as_ref())?;
        schema_form::shows_zone(
            schema,
            &self.canonical,
            draft.controller,
            zone,
            include_unzoned,
            image_owns_ground,
        )
        .then(|| {
            iced::widget::responsive(move |size| {
                schema_form::view_zone(
                    schema,
                    &self.canonical,
                    draft.controller,
                    &self.sources,
                    &self.fields,
                    skin,
                    focused.as_ref(),
                    ring_visible,
                    enabled,
                    size.width,
                    dense,
                    zone,
                    include_unzoned,
                    image_owns_ground,
                )
                .map(Message::Field)
            })
            .into()
        })
    }

    /// One zone-owned colour row: a caption label, a stretched picker
    /// button, and a Reset that affects only this colour.
    #[expect(
        clippy::too_many_arguments,
        reason = "the row's semantic, focus and user-facing identities stay explicit"
    )]
    pub(super) fn appearance_colour_row<'a>(
        &'a self,
        row_object: &'static str,
        label_object: &'static str,
        label: &'static str,
        copy: (&'static str, &'static str),
        swatch_focus: &'static str,
        swatch_object: &'static str,
        ctx: &ViewCtx<'a>,
        enabled: bool,
    ) -> Element<'a, Message> {
        cell(
            row_object,
            iced::widget::column![
                OmSectionLabel::new(label, ctx.skin)
                    .caption()
                    .object_name(label_object),
                container(self.appearance_swatch(copy, swatch_focus, swatch_object, ctx, enabled,))
                    .width(Length::Fill),
            ]
            .spacing(label_gap(ctx.skin, true)),
        )
    }

    /// The shared key/dial colour button: an ordinary Outline control with
    /// its data colour in a leading chip.
    pub(super) fn appearance_swatch<'a>(
        &'a self,
        copy: (&'static str, &'static str),
        id: &str,
        object: &'static str,
        ctx: &ViewCtx<'a>,
        enabled: bool,
    ) -> Element<'a, Message> {
        let (label, theme_description) = copy;
        let id = focus(id);
        let colour = self.selected_state().and_then(|state| state.colour);
        let fill = myxstream_widgets::theme::iced_color(match colour {
            Some(ColorOrTheme::Hex(hex)) => hex.rgb(),
            Some(ColorOrTheme::Role(role)) => self.plate_role_colour(role),
            Some(ColorOrTheme::Theme) | None => {
                self.plate_role_colour(myxstream_core::values::DeckColourRole::Foreground)
            }
        });
        let caption = label.strip_suffix(" colour").unwrap_or(label);
        let text = match colour {
            Some(ColorOrTheme::Hex(hex)) => {
                format!("{caption} · {}", hex.to_string().to_uppercase())
            }
            Some(ColorOrTheme::Role(role)) => format!(
                "{caption} · {}",
                if self.sources.neutral_palette {
                    role.neutral_label()
                } else {
                    role.label()
                }
            ),
            Some(ColorOrTheme::Theme) | None => caption.to_owned(),
        };
        let mut chip_semantics = Semantics::new("Rectangle", Role::Generic);
        chip_semantics.object_name = Some(format!("{object}Chip"));
        chip_semantics.state.color =
            Some(myxstream_widgets::semantics::SemanticColor::from_iced(fill));
        let chip = SemanticWidget::new(
            chip_semantics,
            OmChip::new(Space::new(), ChipKind::ColourButtonSwatch(fill), ctx.skin),
        );
        OmButton::new(text, ctx.skin)
            .app(true)
            .variant(ButtonVariant::Outline)
            .leading(chip)
            .accessible_name(label)
            .accessible_description(match colour {
                Some(ColorOrTheme::Hex(hex)) => hex.to_string().to_uppercase(),
                Some(ColorOrTheme::Role(role)) => if self.sources.neutral_palette {
                    role.neutral_label()
                } else {
                    role.label()
                }
                .to_owned(),
                Some(ColorOrTheme::Theme) | None => theme_description.to_owned(),
            })
            .object_name(object)
            .selected(false)
            .enabled_action(enabled)
            .width(Length::Fill)
            // clone: the swatch reports the same id that focus styling reads.
            .focus(id.clone(), ctx.focus.is_focused(&id))
            .ring_visible(ctx.focus.shows_ring(&id))
            .on_press(Message::OpenColour(ColourField::Foreground))
            .into()
    }

    /// The Icon button: opens the one icon menu (`openIconMenu`).
    pub(super) fn icon_button<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        width: Length,
        enabled: bool,
    ) -> Element<'a, Message> {
        let id = focus(MenuKind::Icon.opener());
        let label = self
            .icon_label(ctx.deck.plugins().catalog.as_ref())
            .trim_end_matches(" ▾")
            .to_owned();
        OmSelect::new([SelectOption::new("current", label)], "current", ctx.skin)
            .app(true)
            .enabled_action(enabled)
            .open(
                self.menu
                    .as_ref()
                    .is_some_and(|menu| menu.kind == MenuKind::Icon),
            )
            .accessible_name("Icon")
            .object_name("keyIconButton")
            .width(width)
            // clone: focus styling borrows the id after the widget takes its own copy.
            .focus(id.clone(), ctx.focus.is_focused(&id))
            .ring_visible(ctx.focus.shows_ring(&id))
            .on_open(|bounds| Message::OpenMenu(MenuKind::Icon, Some(bounds)))
            .on_focus(Message::Focus(id))
            .into()
    }

    /// A Position or Font select; its menu is an editor popup.
    #[expect(
        clippy::too_many_arguments,
        reason = "the shared select keeps its semantic labels and face-contract enabled state explicit"
    )]
    pub(super) fn select<'a>(
        &'a self,
        kind: MenuKind,
        value: &'static str,
        accessible: &'static str,
        object: &'static str,
        ctx: &ViewCtx<'a>,
        _dense: bool,
        enabled: bool,
    ) -> Element<'a, Message> {
        let id = focus(kind.opener());
        let open = self.menu.as_ref().is_some_and(|menu| menu.kind == kind);
        OmSelect::new(menu_options(kind), value, ctx.skin)
            .enabled_action(enabled)
            .open(open)
            .app(true)
            .accessible_name(accessible)
            .object_name(object)
            // clone: focus styling borrows the id after the widget takes its own copy.
            .focus(id.clone(), ctx.focus.is_focused(&id))
            .ring_visible(ctx.focus.shows_ring(&id))
            .width(Length::Fill)
            .on_open(move |bounds| Message::OpenMenu(kind, Some(bounds)))
            .on_focus(Message::Focus(id))
            .into()
    }
}
