//! Docked panels, container children and editor framing.

use myxstream_actions::presentation::WheelFace;

use super::{
    ActionLabelKind, Alignment, ButtonVariant, ChipKind, ControlSpec, Controller, Element, Elide,
    FieldTab, FieldZone, KEY_SHEET_WIDTH, Length, Message, NestedControlSpec, OmBadge, OmButton,
    OmChip, OmEmptyState, OmPanel, OmScrollView, OmTabs, OmText, ROOT_NAME, Role, SemanticWidget,
    Semantics, Space, State, Tab, TabItem, TabsVariant, TextRole, ViewCtx, action_badge,
    action_labels, action_ref_description, action_ref_labels, builtin_for_action,
    child_required_summary, child_setting_summary, compact_header_wraps, container,
    editor_action_name, editor_header, editor_layout, editor_schema, focus, nested_settings,
    plugin_child, provider_name, route_children, row, schema_form,
};

impl State {
    /// The editor content as a width-parameterised dock panel.
    #[must_use]
    pub fn panel<'a>(&'a self, ctx: &ViewCtx<'a>, width: f32) -> Element<'a, Message> {
        self.fixed_panel(ctx, width, true, None)
    }

    fn fixed_panel<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        width: f32,
        compact_form: bool,
        inset: Option<u32>,
    ) -> Element<'a, Message> {
        if let Some(issue) = self
            .selection
            .as_ref()
            .and_then(|selection| super::super::selected_control(selection, ctx.deck.model()))
            .and_then(|control| control.parts().invalid.as_ref())
        {
            let body = OmEmptyState::new("Invalid action", ctx.skin)
                .glyph("◇")
                .description(format!(
                    "{} · {}. Replace or clear the control.",
                    issue.reason.token(),
                    issue.path.as_str()
                ))
                .object_name("controlEditorInvalid");
            let footer = row![
                OmButton::new("Replace…", ctx.skin)
                    .compact(true)
                    .variant(ButtonVariant::Primary)
                    .object_name("controlEditorReplace")
                    .on_press(Message::RequestReplace),
                OmButton::new("Remove…", ctx.skin)
                    .compact(true)
                    .variant(ButtonVariant::Danger)
                    .object_name("controlEditorRemove")
                    .on_press(Message::RequestRemove),
                Space::new().width(Length::Fill),
                OmButton::new("Close", ctx.skin)
                    .compact(true)
                    .on_press(Message::Close),
            ];
            return OmPanel::new(Space::new(), body, width, ctx.skin)
                .editor_form()
                .fixed_body()
                .footer(footer)
                .into();
        }
        let (header, body): (Element<'a, Message>, Element<'a, Message>) =
            self.draft.as_ref().map_or_else(
            || {
                (
                    Space::new().into(),
                    container(
                        OmEmptyState::new("Nothing selected", ctx.skin)
                            .glyph("◇")
                            .description(
                                "Select a key, dial or touch zone to edit its action, appearance and supported properties.",
                            )
                            .hints([
                                ("Tab".into(), "Move focus".into()),
                                ("Enter".into(), "Edit".into()),
                            ])
                            .object_name("controlEditorEmpty"),
                    )
                    .padding(
                        iced::Padding::default()
                            .left(editor_layout(ctx.skin).editor_panel_padding)
                            .right(editor_layout(ctx.skin).editor_panel_padding),
                    )
                    .width(Length::Fill)
                    .into(),
                )
            },
            |draft| {
                if draft.controller == Controller::Neo {
                    return (
                        self.infobar_header(ctx, draft, true),
                        OmScrollView::new(
                            self.infobar_form(ctx, draft, true),
                            ctx.skin,
                        )
                            .overlay_bar(editor_layout(ctx.skin).editor_scrollbar_width)
                            .height(Length::Fill)
                            .focus_reveal_id("infobarEditorForm")
                            .into(),
                    );
                }
                let mut root = Semantics::new("XKeyEditor", Role::Group);
                root.object_name = Some("keyEditor".to_owned());
                (
                    self.editor_header(ctx, draft, compact_form),
                    SemanticWidget::new(
                        root,
                        self.editor_content(ctx, true, compact_form, compact_form),
                    )
                    .into(),
                )
            });
        let mut panel = OmPanel::new(header, body, width, ctx.skin)
            .editor_form()
            .fixed_body()
            .footer(self.footer(ctx, true));
        if let Some(inset) = inset {
            panel = panel.inset(inset);
        }
        panel.into()
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one child panel keeps its manifest identity, tab frame, preview and route form together"
    )]
    pub(in crate::screens::control_editor) fn container_child_panel<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        width: f32,
        stacked: bool,
    ) -> Element<'a, Message> {
        // Behind an open plugin route sheet the child keeps its own form.
        let Some((_, route)) = &self.route else {
            return OmEmptyState::new("Action unavailable", ctx.skin)
                .object_name("containerChildEditor")
                .into();
        };
        let child = self
            .draft
            .as_ref()
            .and_then(|draft| route_children(draft).get(route.selected));
        let selected_row = route.children.get(route.selected);
        let title = selected_row.map_or("Action", |row| row.title.as_str());
        let container_name = self.draft.as_ref().map_or("Container", |draft| {
            action_labels(
                draft,
                ctx.deck.plugins().catalog.as_ref(),
                &ctx.deck.plugins().packages,
                ctx.deck.plugins().loaded,
            )
            .0
        });
        let selected_list = selected_row.and_then(|row| row.list.as_deref());
        let peers: Vec<_> = route
            .children
            .iter()
            .enumerate()
            .filter(|(_, row)| selected_list.is_none_or(|list| row.list.as_deref() == Some(list)))
            .collect();
        let position = peers
            .iter()
            .position(|(index, _)| *index == route.selected)
            .unwrap_or(route.selected)
            + 1;
        let slot_label = self.slot_label();
        let context_label = selected_row
            .and_then(|row| row.list.as_deref())
            .and_then(|value| route.list_options.iter().find(|(key, _)| key == value))
            .map_or(slot_label.as_str(), |(_, label)| label.as_str());
        let child_controller = child.map_or(Controller::Keypad, |child| child.controller);
        let noun = if child_controller == Controller::Encoder {
            "Dial"
        } else {
            "Action"
        };
        // A slot names its child by the manifest's slot label; a list or a
        // plain container numbers it within what the stage shows.
        let slot_name = selected_row
            .and_then(|row| row.slot.as_deref())
            .and_then(|value| route.slot_options.iter().find(|(key, _)| key == value))
            .map(|(_, label)| label.as_str());
        let crumb = match (slot_name, selected_list) {
            (Some(slot), _) => format!("{slot} · {container_name} · {slot_label}"),
            (None, Some(_)) => {
                format!(
                    "Action {position} of {} · {context_label} · {slot_label}",
                    peers.len()
                )
            }
            (None, None) => format!(
                "{noun} {position} of {} · {container_name} · {slot_label}",
                peers.len(),
            ),
        };
        let tabs_id = focus("child-tabs");
        let tabs = OmTabs::new(
            [
                TabItem::new("appearance", "Appearance"),
                TabItem::new("action", "Action"),
            ],
            self.tab.value(),
            ctx.skin,
        )
        .numbered(true)
        .variant(TabsVariant::Segmented)
        .app(true)
        .object_name("containerChildTabs")
        // clone: focus styling borrows the id after the tabs own their copy.
        .focus(tabs_id.clone(), ctx.focus.is_focused(&tabs_id))
        .ring_visible(ctx.focus.shows_ring(&tabs_id))
        .on_activate(Message::Tab);
        let encoder = child_controller == Controller::Encoder;
        let (_, provider, kind) = child.map_or(("Action", "", ActionLabelKind::Missing), |child| {
            action_ref_labels(
                &child.action,
                ctx.deck.plugins().catalog.as_ref(),
                &ctx.deck.plugins().packages,
                ctx.deck.plugins().loaded,
            )
        });
        let layout = editor_layout(ctx.skin);
        let face_tile: Element<'a, Message> = if encoder {
            let content: Element<'a, Message> = self.preview_face.as_ref().map_or_else(
                || {
                    OmText::new("Dial", ctx.skin)
                        .role(TextRole::BodySmall)
                        .into()
                },
                |face| {
                    myxstream_widgets::om::OmTiledImage::new(face, face.source().to_owned())
                        .object_name("containerChildPreviewImage")
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .pixel_exact(false)
                        .into()
                },
            );
            let preview = OmChip::new(
                container(content)
                    .width(Length::Fixed(layout.editor_dial_preview_width))
                    .height(Length::Fixed(layout.editor_dial_preview_height)),
                ChipKind::Preview,
                ctx.skin,
            );
            let mut semantics = Semantics::new("OmPreview", Role::Group);
            semantics.object_name = Some("containerChildPreview".to_owned());
            SemanticWidget::new(semantics, preview).into()
        } else {
            let side = layout.editor_key_preview_size;
            let content: Element<'a, Message> = self.preview_face.as_ref().map_or_else(
                || Space::new().into(),
                |face| {
                    myxstream_widgets::om::OmTiledImage::new(face, face.source().to_owned())
                        .object_name("containerChildPreviewImage")
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .pixel_exact(false)
                        .into()
                },
            );
            let preview = OmChip::new(
                container(content)
                    .width(Length::Fixed(side))
                    .height(Length::Fixed(side)),
                ChipKind::Preview,
                ctx.skin,
            );
            let mut semantics = Semantics::new("OmPreview", Role::Group);
            semantics.object_name = Some("containerChildPreview".to_owned());
            SemanticWidget::new(semantics, preview).into()
        };
        // The header in four rows: the back button; the name with its
        // provenance at the right; the crumb; the tabs.
        let back_id = focus("container-child-back");
        let provenance: Element<'a, Message> = if kind == ActionLabelKind::Builtin {
            Space::new().into()
        } else {
            OmText::new(provider_name(kind, provider, ctx), ctx.skin)
                .role(TextRole::BodySmall)
                .object_name("containerChildProvider")
                .into()
        };
        let description = child.and_then(|child| {
            action_ref_description(&child.action, ctx.deck.plugins().catalog.as_ref())
        });
        let (caption_text, needs_setting) = self.child_preview_caption(child, kind, provider, ctx);
        // clone: the text widget and its accessibility description both own the caption.
        let mut caption = OmText::new(caption_text.clone(), ctx.skin)
            .role(TextRole::Caption)
            .elide(Elide::Right)
            .width(Length::Fill)
            .accessible_description(caption_text)
            .object_name("containerChildPreviewCaption");
        if needs_setting {
            caption = caption.color(ctx.skin.roles().yellow);
        }
        let name = editor_action_name(
            title,
            description,
            false,
            "container-child-name",
            "containerChildName",
            "containerChildDescription",
            ctx,
        );
        let identity = iced::widget::column![
            row![
                container(name).width(Length::Fill),
                provenance,
                OmBadge::new(action_badge(kind), ctx.skin).object_name("containerChildBadge"),
            ]
            .spacing(ctx.skin.metrics().space(6.0))
            .align_y(Alignment::Center),
        ]
        .push(
            OmText::new(crumb, ctx.skin)
                .role(TextRole::Caption)
                .elide(Elide::Right)
                .width(Length::Fill)
                .object_name("containerChildCrumb"),
        )
        .push(caption);
        let header = iced::widget::column![
            OmButton::new(format!("‹ {container_name}"), ctx.skin)
                .variant(ButtonVariant::Outline)
                .object_name("containerChildBack")
                // clone: the button owns its focus id while styling borrows it.
                .focus(back_id.clone(), ctx.focus.is_focused(&back_id))
                .ring_visible(ctx.focus.shows_ring(&back_id))
                .on_press(Message::BackToContainer),
            row![face_tile, identity.spacing(ctx.skin.metrics().space(4.0))]
                .spacing(layout.editor_preview_gap)
                .align_y(Alignment::Center),
            tabs,
        ]
        .spacing(ctx.skin.metrics().space(6.0));
        let zones_width = (width - 2.0 * layout.editor_panel_padding).max(0.0);
        let child_tab = match self.tab {
            Tab::Appearance => FieldTab::Appearance,
            Tab::Action => FieldTab::Action,
        };
        let child_schema = child.and_then(|child| {
            builtin_for_action(&child.action, ctx.deck.plugins().catalog.as_ref())
                .map(|action| (child, action.settings.schema()))
        });
        let child_zone = |zone, include_unzoned| {
            child_schema
                .filter(|(child, schema)| {
                    schema_form::child_shows_zone(
                        schema,
                        &route.canonical,
                        child.controller,
                        zone,
                        include_unzoned,
                    )
                })
                .map(|(child, schema)| {
                    schema_form::child_zone_view(
                        schema,
                        &route.canonical,
                        child.controller,
                        &self.sources,
                        &route.fields,
                        ctx.skin,
                        ctx.focus.focused(),
                        ctx.focus.ring().show(true),
                        self.form_enabled(),
                        zones_width,
                        zone,
                        include_unzoned,
                    )
                })
        };
        let text_form = child_zone(FieldZone::Text, false);
        let face_form = child_zone(FieldZone::Face, encoder);
        let action_form = child_schema
            .filter(|(child, schema)| {
                schema_form::child_shows_tab(
                    schema,
                    &route.canonical,
                    child.controller,
                    FieldTab::Action,
                )
            })
            .map(|(child, schema)| {
                schema_form::child_action_view(
                    schema,
                    &route.canonical,
                    child.controller,
                    &self.sources,
                    &route.fields,
                    ctx.skin,
                    ctx.focus.focused(),
                    ctx.focus.ring().show(true),
                    self.form_enabled(),
                    zones_width,
                    route
                        .children
                        .get(route.selected)
                        .is_none_or(|row| row.state_options.is_empty()),
                )
            });
        let standalone_wheel =
            self.shown_wheel_face(ctx.deck.plugins().catalog.as_ref()) == WheelFace::StandaloneDial;
        let body = if (encoder || standalone_wheel) && self.tab == Tab::Appearance {
            self.dial_appearance_zones(ctx, false, stacked, None)
        } else {
            let zones = route
                .child_editor(
                    ctx.skin,
                    ctx.focus,
                    child_tab,
                    text_form,
                    face_form,
                    action_form,
                    child.and_then(|child| plugin_child::zone(child, ctx)),
                )
                .map(Message::Route);
            let zones = OmScrollView::new(zones, ctx.skin)
                .overlay_bar(editor_layout(ctx.skin).editor_scrollbar_width)
                .height(Length::Fill)
                .focus_reveal_id("containerChildForm")
                .object_name("containerChildForm");
            zones.into()
        };
        let mut semantics = Semantics::new("ContainerChildEditor", Role::Group);
        semantics.object_name = Some("containerChildEditor".to_owned());
        SemanticWidget::new(
            semantics,
            OmPanel::new(header, body, width, ctx.skin)
                .editor_form()
                .fixed_body()
                .footer(self.footer(ctx, true)),
        )
        .into()
    }

    /// The contained action's tile summary, kept state-free like its preview.
    pub(super) fn child_preview_caption(
        &self,
        child: Option<&NestedControlSpec>,
        kind: ActionLabelKind,
        provider: &str,
        ctx: &ViewCtx<'_>,
    ) -> (String, bool) {
        let Some(child) = child.filter(|_| kind != ActionLabelKind::Missing) else {
            return ("Nothing to draw".to_owned(), false);
        };
        if kind == ActionLabelKind::Plugin {
            return (format!("{provider} · plugin"), false);
        }
        let Some(action) = builtin_for_action(&child.action, ctx.deck.plugins().catalog.as_ref())
        else {
            return (String::new(), false);
        };
        let stored = nested_settings(child);
        let summary = child_setting_summary(action, child.controller, &stored, &self.sources);
        if summary.is_empty() {
            return child_required_summary(action, |key| stored.contains_key(key))
                .map_or_else(|| (String::new(), false), |line| (line, true));
        }
        (summary, false)
    }

    /// The application-hosted right-dock form of the inspector. The Control
    /// Desk supplies its Audio-parity animated viewport width; the form keeps
    /// its settled geometry and is revealed from the right without reflow.
    #[must_use]
    pub fn docked_panel<'a>(&'a self, ctx: &ViewCtx<'a>, width: f32) -> Element<'a, Message> {
        let mut root = Semantics::new("XControlInspector", Role::Group);
        root.object_name = Some(ROOT_NAME.to_owned());
        root.state.opacity = f64::from(ctx.skin.paint_opacity());
        let panel = if self.stage_child_selected() {
            self.container_child_panel(ctx, width, true)
        } else {
            self.panel(ctx, width)
        };
        SemanticWidget::new(
            root,
            container(panel)
                .width(Length::Fixed(width))
                .height(Length::Fill),
        )
        .into()
    }

    /// The Infobar editor's action header.
    pub(super) fn infobar_header<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        draft: &'a ControlSpec,
        panel: bool,
    ) -> Element<'a, Message> {
        iced::widget::column![editor_header(draft, self.selection.as_ref(), ctx, panel)]
            .spacing(ctx.skin.metrics().space(4.0))
            .width(Length::Fill)
            .into()
    }

    /// The Infobar action's settings form.
    pub(super) fn infobar_form<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        draft: &'a ControlSpec,
        dense: bool,
    ) -> Element<'a, Message> {
        let form: Element<'a, Message> =
            match editor_schema(Some(draft), ctx.deck.plugins().catalog.as_ref()) {
                Some(schema) if !schema.fields().is_empty() => schema_form::view(
                    schema,
                    &self.canonical,
                    draft.controller,
                    &self.sources,
                    &self.fields,
                    ctx.skin,
                    ctx.focus.focused(),
                    ctx.focus.ring().show(true),
                    self.form_enabled(),
                    KEY_SHEET_WIDTH,
                    dense,
                    None,
                )
                .map(Message::Field),
                _ => Space::new().into(),
            };
        let mut root = Semantics::new("XInfobarEditor", Role::Group);
        root.object_name = Some("infobarEditor".to_owned());
        SemanticWidget::new(root, form).into()
    }

    pub(in crate::screens::control_editor) fn editor_header<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        draft: &'a ControlSpec,
        panel: bool,
    ) -> Element<'a, Message> {
        let metrics = ctx.skin.metrics();
        let tabs_id = focus("tabs");
        let mut tabs = OmTabs::new(
            [
                TabItem::new("appearance", "Appearance"),
                TabItem::new("action", "Action"),
            ],
            self.tab.value(),
            ctx.skin,
        )
        .numbered(true)
        .object_name("keyEditorTabs")
        // clone: focus styling borrows the id after the widget takes its own copy.
        .focus(tabs_id.clone(), ctx.focus.is_focused(&tabs_id))
        .ring_visible(ctx.focus.shows_ring(&tabs_id))
        .on_activate(Message::Tab);
        if panel {
            tabs = tabs.variant(TabsVariant::Segmented).app(true);
        }
        let identity = editor_header(draft, self.selection.as_ref(), ctx, panel);
        let header: Element<'a, Message> = if panel {
            row![self.editor_header_preview(draft, ctx), identity]
                .spacing(editor_layout(ctx.skin).editor_preview_gap)
                .align_y(Alignment::Center)
                .width(Length::Fill)
                .into()
        } else {
            identity
        };
        let header: Element<'a, Message> = if panel {
            iced::widget::column![header, tabs]
                .spacing(metrics.space(12.0))
                .into()
        } else if compact_header_wraps(
            action_labels(
                draft,
                ctx.deck.plugins().catalog.as_ref(),
                &ctx.deck.plugins().packages,
                ctx.deck.plugins().loaded,
            )
            .0,
            action_labels(
                draft,
                ctx.deck.plugins().catalog.as_ref(),
                &ctx.deck.plugins().packages,
                ctx.deck.plugins().loaded,
            )
            .1,
            KEY_SHEET_WIDTH,
            ctx.skin,
        ) {
            iced::widget::column![header, tabs]
                .spacing(metrics.space(8.0))
                .width(Length::Fill)
                .into()
        } else {
            row![header, tabs].spacing(metrics.space(8.0)).into()
        };
        header
    }

    fn editor_header_preview<'a>(
        &'a self,
        draft: &'a ControlSpec,
        ctx: &ViewCtx<'a>,
    ) -> Element<'a, Message> {
        let layout = editor_layout(ctx.skin);
        let (width, height) = if draft.controller == Controller::Encoder {
            (
                layout.editor_dial_preview_width,
                layout.editor_dial_preview_height,
            )
        } else {
            (
                layout.editor_key_preview_size,
                layout.editor_key_preview_size,
            )
        };
        let content: Element<'a, Message> = self.preview_face.as_ref().map_or_else(
            || {
                OmText::new(
                    self.selected_state()
                        .and_then(|state| state.title.as_ref())
                        .filter(|title| !title.as_str().is_empty())
                        .map_or_else(
                            || {
                                if draft.controller == Controller::Encoder {
                                    "Dial"
                                } else {
                                    "Preview"
                                }
                            },
                            |title| title.as_str(),
                        ),
                    ctx.skin,
                )
                .role(TextRole::BodySmall)
                .elide(Elide::Right)
                .into()
            },
            |face| {
                myxstream_widgets::om::OmTiledImage::new(face, face.source().to_owned())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .pixel_exact(false)
                    .into()
            },
        );
        let preview = OmChip::new(
            container(content)
                .width(Length::Fixed(width))
                .height(Length::Fixed(height))
                .center_x(Length::Fixed(width))
                .center_y(Length::Fixed(height)),
            ChipKind::Preview,
            ctx.skin,
        );
        let mut semantics = Semantics::new("OmPreview", Role::Group);
        semantics.object_name = Some(
            if draft.controller == Controller::Encoder {
                "dialAppearancePreviewImage"
            } else {
                "keyPreview"
            }
            .to_owned(),
        );
        SemanticWidget::new(semantics, preview).into()
    }

    pub(in crate::screens::control_editor) fn editor_content<'a>(
        &'a self,
        ctx: &ViewCtx<'a>,
        dense: bool,
        panel: bool,
        compact_form: bool,
    ) -> Element<'a, Message> {
        match self.tab {
            Tab::Appearance => self.appearance(ctx, dense, panel),
            Tab::Action => self.action(ctx, dense, panel, compact_form),
        }
    }
}
