//! Root view composition, drag presentation and overlay hosting.

use super::{
    ActionTab, App, AudioSlot, Blocker, ContainerDragIcon, ControlSlot, DeckDragGhost, Desks,
    DragKind, DragPresentation, DragSource, DragState, EditorSlot, Element, GhostKind,
    IconProvider, IconRef, IconSet, Layout, Length, Message, OmWindowFrame, OmWindowSurface,
    OverlayContent, OverlayEntry, Role, RootFrame, Screen, ScreenKey, SemanticWidget, Semantics,
    SettingsSlot, ShellSlot, SkinColor, Space, ViewCtx, Workspace, place_entry, semantic,
};
use iced::widget::stack;

impl App {
    // ---- view -----------------------------------------------------------

    pub(crate) fn view_ctx(&self) -> ViewCtx<'_> {
        ViewCtx {
            workspace: self.workspace,
            layout: self.layout,
            window_size: self.window_size,
            scale_factor: self.scale_factor,
            modifiers: self.modifiers,
            skin: &self.skin,
            logo: &self.logo,
            focus: &self.focus,
            overlays: &self.overlays,
            toasts: &self.toasts,
            audio_connected: self.audio_connected,
            audio: &self.audio,
            deck: &self.deck,
            drag: &self.drag,
            footer: &self.footer,
            prefs: self.prefs.settings(),
            platform: &self.platform,
            clipboard_has_image: self.clipboard_has_image,
            inspector: self.inspector_state,
            inspector_refusal: self.inspector_refusal.as_deref(),
        }
    }

    /// `Program::view`: the root (window content, the accent
    /// frame at z 100, the overlay host at z 100000).
    #[must_use]
    pub fn view(&self) -> Element<'_, Message> {
        let ctx = self.view_ctx();
        let mut layers: Vec<Element<'_, Message>> = vec![self.body(&ctx)];
        layers.push(OmWindowFrame::new(ctx.skin).into());
        // Layer order: body, window frame, overlay host, the
        // notification stack, then the drag ghost. The host's slot is kept
        // (empty) while nothing blocks, so the toast layer never moves in the
        // tree.
        layers.push(if self.overlays.background_blocked() {
            self.overlay_host(&ctx)
        } else {
            Space::new().width(Length::Fill).height(Length::Fill).into()
        });
        layers.push(match &self.screens.shell {
            ShellSlot::Registered(shell) => shell.toasts(&ctx, Message::Shell),
            ShellSlot::Unregistered => Space::new().width(Length::Fill).height(Length::Fill).into(),
        });
        if let Some(ghost) = self.drag_ghost(&ctx) {
            layers.push(ghost);
        }
        let content = semantic(
            "ContentItem",
            "ApplicationWindow",
            Role::Group,
            stack(layers),
        );
        let control = semantic(
            "Control",
            "ApplicationWindowContentControl",
            Role::Group,
            content,
        );
        let mut root = Semantics::new("RootItem", Role::Window);
        root.object_name = Some("App".to_owned());
        let window = OmWindowSurface::new(control, ctx.skin).semantics(root);
        // A refused drag keeps the ordinary pointer: the ghost's red badge is
        // the only refusal sign.
        let frame = RootFrame::new(window)
            .on_pointer_focus(Message::PointerFocused)
            .on_resize(ctx.window_size, Message::WindowResized);
        #[cfg(feature = "instrument")]
        let frame = frame.frames(
            self.instrument
                .as_ref()
                .map(crate::instrument::Instrument::frames),
        );
        frame.into()
    }

    fn drag_ghost<'a>(&'a self, ctx: &ViewCtx<'a>) -> Option<Element<'a, Message>> {
        let active = match ctx.drag.state() {
            DragState::Dragging { payload, .. } => Some((
                ctx.drag.ghost()?,
                ctx.drag.ghost_label(),
                ctx.drag.presentation()?,
                payload.kind == DragKind::Action || ctx.modifiers.control(),
                Some(payload.kind),
            )),
            DragState::Idle | DragState::Pressed { .. } => None,
        };
        // A returning ghost carries no badge: the drag it belonged to is over.
        let (pointer, label, presentation, copy, kind) = active.or_else(|| {
            ctx.drag
                .returning(self.now())
                .map(|(point, label, presentation)| (point, label, presentation, false, None))
        })?;
        let refused = matches!(
            &self.screens.control,
            ControlSlot::Registered(screen) if screen.drag_refused()
        );
        let acceptable = ctx.drag.hovered().is_some() && !ctx.drag.hovering_source() && !refused;
        // A control or tray-tile ghost shows its move, copy or refusal
        // badge. An actions-panel ghost takes only the refusal badge, over a
        // refused target, since that badge is the only refusal sign.
        let badge = match kind {
            Some(DragKind::Control) => Some(if !acceptable {
                myxstream_widgets::deck::DragBadge::Refused
            } else if copy {
                myxstream_widgets::deck::DragBadge::Copy
            } else {
                myxstream_widgets::deck::DragBadge::Move
            }),
            Some(DragKind::Action) => {
                refused.then_some(myxstream_widgets::deck::DragBadge::Refused)
            }
            None => None,
        };
        let mut ghost = DeckDragGhost::new(presentation.kind, label, ctx.skin)
            .copy(copy)
            .badge(badge)
            .acceptance(acceptable, "");
        if let Some((id, tint)) = &presentation.icon {
            let source = format!(
                "image://myxicon/glyph/{id}/{:02x}{:02x}{:02x}",
                tint.red, tint.green, tint.blue
            );
            ghost = ghost.icon(
                self.drag_icons.svg(&IconRef {
                    set: IconSet::Glyph,
                    // clone: the image cache key owns its ID while the captured presentation persists.
                    id: id.clone(),
                    tint: *tint,
                }),
                source,
            );
        }
        Some(ghost.pinned(pointer, ctx.window_size))
    }

    pub(super) fn capture_drag_presentation(&mut self) {
        if self.drag.presentation().is_some() {
            return;
        }
        let payload = match self.drag.state() {
            DragState::Pressed { payload, .. } | DragState::Dragging { payload, .. } => {
                // clone: end the drag-state borrow before resolving presentation through `self`.
                payload.clone()
            }
            DragState::Idle => return,
        };
        let (kind, icon) = self.drag_presentation(&payload);
        self.drag
            .capture_presentation(DragPresentation { kind, icon });
    }

    fn drag_presentation(
        &self,
        payload: &myxstream_widgets::drag::DragPayload,
    ) -> (GhostKind, Option<(String, SkinColor)>) {
        match &payload.source {
            DragSource::Slot(slot) => {
                let kind = if slot.kind == "dial" {
                    GhostKind::Dials
                } else {
                    GhostKind::Keys
                };
                (kind, self.slot_drag_icon(slot))
            }
            DragSource::Action(action) => {
                let kind = match &self.screens.control {
                    ControlSlot::Registered(screen) if screen.action_tab() == ActionTab::Dials => {
                        GhostKind::Dials
                    }
                    ControlSlot::Unregistered | ControlSlot::Registered(_) => GhostKind::Keys,
                };
                (
                    kind,
                    self.catalogue_drag_icon(&action.provider, &action.action),
                )
            }
        }
    }

    /// A built-in action's own glyph and category tint, as the actions
    /// panel draws it.
    fn catalogue_drag_icon(&self, provider: &str, uuid: &str) -> Option<(String, SkinColor)> {
        let catalog = self.deck.plugins().catalog.as_ref()?.get();
        let builtin = catalog.builtin.get();
        let found = (builtin.plugin.as_str() == provider)
            .then(|| {
                builtin
                    .actions
                    .as_slice()
                    .iter()
                    .find(|candidate| candidate.uuid.as_str() == uuid)
            })
            .flatten()?;
        let role = builtin
            .categories
            .as_slice()
            .iter()
            .find(|category| category.id == found.category)
            .map_or("textBody", |category| match category.role {
                myxstream_ipc::dto::plugin::catalog::CategoryRole::Red => "red",
                myxstream_ipc::dto::plugin::catalog::CategoryRole::Green => "green",
                myxstream_ipc::dto::plugin::catalog::CategoryRole::Blue => "blue",
                myxstream_ipc::dto::plugin::catalog::CategoryRole::Cyan => "cyan",
                myxstream_ipc::dto::plugin::catalog::CategoryRole::Magenta => "magenta",
                myxstream_ipc::dto::plugin::catalog::CategoryRole::Yellow => "yellow",
                myxstream_ipc::dto::plugin::catalog::CategoryRole::Orange => "orange",
                myxstream_ipc::dto::plugin::catalog::CategoryRole::Nav => "nav",
            });
        Some((
            found.icon.as_str().to_owned(),
            myxstream_widgets::deck::glyph_color(&self.skin, role),
        ))
    }

    fn slot_drag_icon(
        &self,
        slot: &myxstream_widgets::drag::SlotRef,
    ) -> Option<(String, SkinColor)> {
        if slot.kind == "container-child"
            && let ControlSlot::Registered(screen) = &self.screens.control
            && let Some(icon) = screen.container_drag_icon(usize::from(slot.index))
        {
            return match icon {
                ContainerDragIcon::Glyph(image) => {
                    let mut parts = image.split(':');
                    let id = parts.next()?.to_owned();
                    let role = parts.next()?;
                    Some((id, myxstream_widgets::deck::glyph_color(&self.skin, role)))
                }
                ContainerDragIcon::Action(action) => {
                    self.catalogue_drag_icon(action.plugin.as_str(), action.uuid.as_str())
                }
            };
        }
        let view = self
            .deck
            .model()
            .authoring
            .iter()
            .find(|(device, _)| device.as_str() == slot.device_id)?
            .1;
        let collection = view.collection.as_ref()?;
        let profile_id = collection
            .parts()
            .selected_profile_id
            .as_ref()
            .or_else(|| collection.parts().profile_order.as_slice().first())?;
        let profile = view.profile(profile_id)?;
        let parts = profile.parts();
        let layout = &parts.layout;
        let settled_page = match &self.screens.control {
            ControlSlot::Registered(screen) => Some(screen.settled_page()),
            ControlSlot::Unregistered => None,
        };
        let page = settled_page
            .and_then(|id| {
                layout
                    .parts()
                    .pages
                    .as_slice()
                    .iter()
                    .find(|page| page.id.as_str() == id)
            })
            .or_else(|| {
                collection.parts().live_page_id.as_ref().and_then(|id| {
                    layout
                        .parts()
                        .pages
                        .as_slice()
                        .iter()
                        .find(|page| page.id == *id)
                })
            })
            .or_else(|| layout.parts().pages.as_slice().first())?;
        let control = if slot.kind == "dial" {
            page.dials.as_slice().get(usize::from(slot.index))
        } else {
            page.keys.as_slice().get(usize::from(slot.index))
        }
        .and_then(Option::as_ref)?;
        let control = control.parts();
        let image = control
            .states
            .as_slice()
            .get(usize::from(control.initial_state.get()))?
            .image
            .as_str()
            .strip_prefix("glyph:")?;
        let mut parts = image.split(':');
        let id = parts.next()?.to_owned();
        let role = parts.next()?;
        Some((id, myxstream_widgets::deck::glyph_color(&self.skin, role)))
    }

    /// Inset used by the editor view and the desktop placement seam.
    pub(super) fn control_editor_inset(&self, window_width: f32, settled: bool) -> f32 {
        let editor_width = crate::screens::control_editor::side_editor_width(window_width);
        match &self.screens.control {
            ControlSlot::Registered(screen)
                if !settled && screen.drawn_editor_selection().is_some() =>
            {
                screen.editor_left_inset(window_width)
            }
            ControlSlot::Registered(screen) => {
                editor_width + screen.settled_panel_width_for(window_width)
            }
            ControlSlot::Unregistered => editor_width,
        }
    }

    /// The window body: the shell's frame (header, banner, footer, toast,
    /// or the compact mixer / recovery view) around the visible desk.
    #[expect(
        clippy::too_many_lines,
        reason = "the root body assembles each registered workspace and its shared editor host"
    )]
    fn body<'a>(&'a self, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
        // The test probe deliberately stands in for a desk. Registration
        // must not make the root's own focus/a11y tests observe Audio Desk
        // controls ahead of that fixture. Each view is built once per frame;
        // the desk stays mounted for its widget state, and the compact rows
        // exist only in the compact layout.
        let probe = self.probe_body(ctx);
        let compact = ctx.layout == Layout::Compact;
        let (audio, compact_rows): (Option<Element<'a, Message>>, Option<Element<'a, Message>>) =
            match (probe, &self.screens.audio) {
                (Some(probe), _) if compact => (None, Some(probe)),
                (Some(probe), _) => (Some(probe), None),
                (None, AudioSlot::Registered(screen)) => (
                    Some(screen.view(ctx).map(Message::Audio)),
                    compact.then(|| screen.compact_rows(ctx).map(Message::Audio)),
                ),
            };
        let control_size = ctx.window_size;
        let control: Option<Element<'a, Message>> = match &self.screens.control {
            ControlSlot::Unregistered => None,
            ControlSlot::Registered(screen) => Some(
                screen
                    .view_for_size(ctx, control_size)
                    .map(Message::Control),
            ),
        };
        let side_editor_width =
            crate::screens::control_editor::side_editor_width(ctx.window_size.width);
        let control_editor_inset = self.control_editor_inset(ctx.window_size.width, false);
        let control_sidebar_skin = match &self.screens.control {
            ControlSlot::Registered(screen) => screen.editor_sidebar_skin(ctx.skin),
            ControlSlot::Unregistered => ctx.skin,
        };
        let control_sidebar_ctx = ViewCtx {
            skin: control_sidebar_skin,
            ..*ctx
        };
        let editor_closing = matches!(
            &self.screens.control,
            ControlSlot::Registered(screen) if screen.editor_closing()
        );
        let editor = match (&self.screens.editor, ctx.workspace) {
            (EditorSlot::Registered(screen), Workspace::Control)
                if screen.selection().is_some() =>
            {
                let editor_width =
                    crate::screens::control_editor::side_editor_width(ctx.window_size.width);
                Some(if editor_closing {
                    crate::app::overlay_host::Disabled::new(
                        screen
                            .docked_panel(&control_sidebar_ctx, editor_width)
                            .map(Message::Editor),
                    )
                    .into()
                } else {
                    screen
                        .docked_panel(&control_sidebar_ctx, editor_width)
                        .map(Message::Editor)
                })
            }
            (EditorSlot::Unregistered | EditorSlot::Registered(_), _) => None,
        };
        let control = match (control, editor) {
            (desk, Some(editor)) => Some(
                stack![
                    desk.unwrap_or_else(|| {
                        Space::new().width(Length::Fill).height(Length::Fill).into()
                    }),
                    crate::app::overlay_host::Slide::new(
                        iced::widget::container(editor)
                            .padding(
                                iced::Padding::default()
                                    .top(crate::screens::control_desk::geometry::WORKBENCH_TOOLBAR_HEIGHT)
                                    .bottom(16.0),
                            )
                            .width(Length::Fixed(
                                crate::screens::control_editor::side_editor_width(
                                    ctx.window_size.width,
                                ),
                            ))
                            .height(Length::Fill),
                        side_editor_width,
                        editor_slide_x(ctx.window_size.width, control_editor_inset),
                    ).hold_while_pressed(),
                ]
                .into(),
            ),
            (desk, None) => desk,
        };
        let space = || -> Element<'a, Message> {
            Space::new().width(Length::Fill).height(Length::Fill).into()
        };
        match &self.screens.shell {
            // Both desks stay mounted in their places; a harness probe can
            // stand in for the desk under test.
            ShellSlot::Registered(shell) => {
                let desks = Desks {
                    audio: audio.unwrap_or_else(space),
                    // The inspector harness predates the registered Control
                    // Desk and deliberately substitutes its probe for that
                    // desk; outside test support this is always `None`.
                    control: self
                        .control_probe_body(ctx)
                        .or(control)
                        .unwrap_or_else(space),
                };
                shell.frame(ctx, Message::Shell, desks, compact_rows)
            }
            // The bare root (its own tests): the probe, else the visible
            // desk.
            ShellSlot::Unregistered => self
                .probe_body(ctx)
                .or(match ctx.workspace {
                    Workspace::Audio => audio,
                    Workspace::Control => control,
                })
                .unwrap_or_else(space),
        }
    }

    /// The test probe's body content, standing in for the desks.
    #[cfg(any(test, feature = "test-support"))]
    fn probe_body<'a>(&'a self, ctx: &ViewCtx<'a>) -> Option<Element<'a, Message>> {
        self.probe.body.map(|body| body(ctx))
    }

    /// No probe outside tests.
    #[cfg(not(any(test, feature = "test-support")))]
    #[expect(
        clippy::unused_self,
        reason = "the signature of the test-support variant"
    )]
    fn probe_body<'a>(&'a self, _ctx: &ViewCtx<'a>) -> Option<Element<'a, Message>> {
        None
    }

    /// The test probe standing in for the Control Desk.
    #[cfg(any(test, feature = "test-support"))]
    fn control_probe_body<'a>(&'a self, ctx: &ViewCtx<'a>) -> Option<Element<'a, Message>> {
        self.control_probe.map(|body| body(ctx))
    }

    /// No probe outside tests.
    #[cfg(not(any(test, feature = "test-support")))]
    #[expect(
        clippy::unused_self,
        reason = "the signature of the test-support variant"
    )]
    fn control_probe_body<'a>(&'a self, _ctx: &ViewCtx<'a>) -> Option<Element<'a, Message>> {
        None
    }

    /// The application overlay host: the
    /// background blocker, then each entry's content in open order.
    fn overlay_host<'a>(&'a self, ctx: &ViewCtx<'a>) -> Element<'a, Message> {
        let top = self.overlays.top().map(|top| &top.id);
        let entries: Vec<Element<'a, Message>> = self
            .overlays
            .shown()
            .filter_map(|entry| {
                let content = self.overlay_entry(entry, ctx)?;
                Some(place_entry(content, top == Some(&entry.id)))
            })
            .collect();
        let mut layer = Semantics::new("Item", Role::Group);
        layer.object_name = Some("omOverlayEntryLayer".to_owned());
        layer.state.z = 1.0;
        let layer = SemanticWidget::new(layer, stack(entries));
        let mut host = Semantics::new("OmOverlayHost", Role::Group);
        host.object_name = Some("applicationOverlayHost".to_owned());
        host.state.z = 100_000.0;
        SemanticWidget::new(host, Blocker::new(layer, Message::OverlayOutside)).into()
    }

    /// One entry's content, from the screen that opened it.
    fn overlay_entry<'a>(
        &'a self,
        entry: &OverlayEntry,
        ctx: &ViewCtx<'a>,
    ) -> Option<OverlayContent<'a, Message>> {
        let content = match entry.owner {
            ScreenKey::Shell => match &self.screens.shell {
                ShellSlot::Registered(shell) => shell
                    .overlay(entry, ctx)
                    .map(|content| content.map(Message::Shell)),
                ShellSlot::Unregistered => None,
            },
            ScreenKey::Audio => match &self.screens.audio {
                AudioSlot::Registered(screen) => screen
                    .overlay(entry, ctx)
                    .map(|content| content.map(Message::Audio)),
            },
            ScreenKey::Control => match &self.screens.control {
                ControlSlot::Unregistered => match &self.screens.settings {
                    SettingsSlot::Registered(settings) => settings
                        .legacy_overlay(entry, ctx)
                        .map(|content| content.map(Message::Settings)),
                    SettingsSlot::Unregistered => None,
                },
                ControlSlot::Registered(screen) => {
                    let shared = match &self.screens.settings {
                        SettingsSlot::Registered(settings) => settings
                            .legacy_overlay(entry, ctx)
                            .map(|content| content.map(Message::Settings)),
                        SettingsSlot::Unregistered => None,
                    };
                    shared.or_else(|| {
                        screen
                            .overlay(entry, ctx)
                            .map(|content| content.map(Message::Control))
                    })
                }
            },
            ScreenKey::Editor => match &self.screens.editor {
                EditorSlot::Unregistered => None,
                EditorSlot::Registered(screen) => screen
                    .overlay(entry, ctx)
                    .map(|content| content.map(Message::Editor)),
            },
            ScreenKey::Settings => match &self.screens.settings {
                SettingsSlot::Registered(settings) => settings
                    .overlay(entry, ctx)
                    .map(|content| content.map(Message::Settings)),
                SettingsSlot::Unregistered => None,
            },
        };
        // The probe stands in for entries no registered screen draws.
        #[cfg(any(test, feature = "test-support"))]
        if content.is_none()
            && let Some(overlay) = self.probe.overlay
        {
            return Some(overlay(entry, ctx));
        }
        content
    }
}

/// Horizontal editor position in the framed Control Desk.
pub(super) fn editor_slide_x(window_width: f32, inset: f32) -> f32 {
    window_width - 2.0 * crate::screens::shell::FRAME_INSET - inset
}
