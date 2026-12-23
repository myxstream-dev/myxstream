//! Container tray projection and mutation status methods.

use super::*;

impl ControlDesk {
    pub(in crate::screens::control_desk) fn write_profile_id(view: &AuthoringView) -> Option<&Id> {
        let collection = view.collection.as_ref()?.parts();
        collection
            .selected_profile_id
            .as_ref()
            .or_else(|| collection.profile_order.as_slice().first())
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one projection pass keeps tray tiles and their marquee measurements consistent"
    )]
    pub(in crate::screens::control_desk) fn rebuild_container_tray(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) {
        let Some((parent, list)) = self
            .drawn_container_tray()
            .map(|stage| (stage.parent, stage.list))
        else {
            self.container_tiles.clear();
            return;
        };
        let control = if self.container_tray.is_some() {
            self.stored_control_at(parent, ctx)
                .map(Box::new)
                // clone: closing projection owns the last open-tray snapshot.
                .or_else(|| self.container_control_snapshot.clone())
        } else {
            // clone: tile projection owns its input beyond the closing-state borrow.
            self.closing_container_control.clone()
        };
        let Some(control) = control else {
            self.container_tiles.clear();
            if let Some(stage) = &mut self.container_tray {
                stage.visible_children.clear();
                stage.follow_selected_slot(&self.container_tiles);
            }
            return;
        };
        let sources = ChildSources::read(ctx);
        let plugins = ctx.deck().plugins();
        let catalog = plugins.catalog.as_ref();
        let packages = plugins.packages.as_slice();
        let children = container_children(&control);
        let kind = catalog
            .and_then(|catalog| container_context_of(&control, catalog))
            .map(|context| ContainerKind::of(&context.declaration));
        let mut tiles: Vec<ContainerTileVm> = children
            .iter()
            .enumerate()
            .map(|(index, child)| {
                let title = control_title(child);
                let metadata = stage_child_metadata(child, catalog, packages);
                let missing = metadata.is_none();
                let (fallback, plugin_summary) = metadata.as_ref().map_or_else(
                    || ("Missing".to_owned(), None),
                    |(name, plugin, _)| {
                        (
                            name.clone(),   // clone: the tile model owns catalogue metadata after this borrow.
                            plugin.clone(), // clone: the tile model owns catalogue metadata after this borrow.
                        )
                    },
                );
                let label = if title.is_empty() {
                    fallback
                } else {
                    title.to_owned()
                };
                let mut summary = child_action_summary(child, catalog, sources.fields());
                let mut summary_warning = false;
                if summary.is_empty()
                    && let Some(required) = child_unconfigured_summary(child, catalog)
                {
                    summary = required;
                    summary_warning = true;
                }
                if summary.is_empty() {
                    summary = plugin_summary.unwrap_or_default();
                }
                summary = child_summary_with_set_state(summary, child, catalog);
                let glyph = child
                    .parts()
                    .states
                    .as_slice()
                    .first()
                    .map_or("", |state| state.image.as_str())
                    .to_owned();
                let missing_plugin = plugin_display_name(&child.parts().action, catalog, packages);
                ContainerTileVm {
                    stored_index: index,
                    face_key: format!(
                        "{}:{}",
                        control.parts().id.as_str(),
                        child.parts().id.as_str()
                    ),
                    caption: label.clone(), // clone: the visible caption and editor label own the title.
                    label,
                    summary,
                    summary_warning,
                    timing: child_timing(child),
                    glyph,
                    // clone: the tile model owns its action identity beyond the page borrow.
                    action: child.parts().action.clone(),
                    controller: child.parts().controller,
                    list: child_list(child),
                    slot: child_slot(child).map(str::to_owned),
                    missing,
                    missing_plugin,
                }
            })
            .collect();
        let mut positions = BTreeMap::<Option<i64>, usize>::new();
        for tile in &mut tiles {
            if tile.slot.is_none() && kind != Some(ContainerKind::Random) {
                let position = positions.entry(tile.list).or_default();
                tile.caption = format!("{} {}", *position + 1, tile.label);
                *position += 1;
            }
        }
        let visible_children: Vec<_> = children
            .iter()
            .enumerate()
            .filter(|(_, child)| list.is_none_or(|list| child_list(child).unwrap_or(0) == list))
            .map(|(index, _)| index)
            .collect();
        self.container_tiles = tiles;
        if let Some(stage) = &mut self.container_tray {
            stage.visible_children = visible_children;
            stage.follow_selected_slot(&self.container_tiles);
        }
    }

    pub(in crate::screens::control_desk) fn clear_action_picker(&mut self) {
        self.action_search.clear();
        self.action_focus = None;
    }

    /// Keeps the selection inside the shown deck: `keys` and `dials` are
    /// its slot counts and `infobar` whether it has a window. An
    /// authoring change keeps a selected Infobar while the deck still has
    /// its window; `reset` starts on the first slot.
    pub(in crate::screens::control_desk) fn clamp_selection(
        &mut self,
        keys: usize,
        dials: usize,
        infobar: bool,
        reset: bool,
    ) {
        if reset {
            self.selection = if keys > 0 {
                Selection::Key(0)
            } else if dials > 0 {
                Selection::Dial(0)
            } else {
                self.selection
            };
            return;
        }
        self.selection = match self.selection {
            Selection::Key(index) if keys > 0 => Selection::Key(index.min(keys - 1)),
            Selection::Dial(index) if dials > 0 => Selection::Dial(index.min(dials - 1)),
            Selection::Infobar if infobar => Selection::Infobar,
            _ if keys > 0 => Selection::Key(0),
            _ if dials > 0 => Selection::Dial(0),
            selection => selection,
        };
    }

    /// The shown deck's selected profile on `settled`, or on its first
    /// page when `settled` is not one of them: for reading and drawing.
    /// A write uses [`ControlDesk::write_scope`].
    pub(in crate::screens::control_desk) fn scope(
        ctx: &mut RootCtx<'_>,
        settled: &str,
    ) -> Option<Scope> {
        Self::scope_in(ctx, None, settled, false)
    }

    /// The scope a write targets: exactly `page` of the shown deck's
    /// selected profile. A missing page refuses the write; it is never
    /// retargeted to another page.
    pub(in crate::screens::control_desk) fn write_scope(
        ctx: &mut RootCtx<'_>,
        page: &str,
    ) -> Option<Scope> {
        Self::scope_in(ctx, None, page, false)
    }

    /// `target` read again from the model: its own deck, profile and page,
    /// with that deck's current revision; `None` when any of them is gone.
    pub(in crate::screens::control_desk) fn scope_of(
        ctx: &mut RootCtx<'_>,
        target: &Scope,
    ) -> Option<Scope> {
        Self::scope_in(
            ctx,
            Some((&target.device, &target.profile)),
            target.page.as_str(),
            false,
        )
    }

    pub(in crate::screens::control_desk) fn scope_in(
        ctx: &mut RootCtx<'_>,
        at: Option<(&DeviceId, &Id)>,
        page: &str,
        first_page_fallback: bool,
    ) -> Option<Scope> {
        let link = ctx.deck();
        let device_id = match at {
            Some((device, _)) => device.clone(), // clone: the RPC scope owns the device id.
            None => link.shown()?.clone(),       // clone: the RPC scope owns the shown id.
        };
        let model = link.model();
        let device = model
            .devices
            .iter()
            .find(|device| device.parts().device_id == device_id)?;
        let view = model.authoring.get(&device_id)?;
        let profile_id = match at {
            Some((_, profile)) => profile.clone(), // clone: the RPC scope owns the profile id.
            None => Self::write_profile_id(view)?.clone(), // clone: the RPC scope owns the selected profile id.
        };
        let profile = view.profile(&profile_id)?;
        let parts = profile.parts();
        let layout = &parts.layout;
        let pages = layout.parts().pages.as_slice();
        let page = pages
            .iter()
            .find(|candidate| candidate.id.as_str() == page)
            .or_else(|| pages.first().filter(|_| first_page_fallback))?;
        let capabilities = device.parts().capabilities;
        Some(Scope {
            device: device_id,
            profile: profile_id,
            page: page.id.clone(), // clone: the RPC scope owns the page id.
            revision: view.catalog_revision,
            profile_revision: parts.revision,
            columns: usize::try_from(capabilities.key_columns.get()).unwrap_or(usize::MAX),
            rows: usize::try_from(capabilities.key_rows.get()).unwrap_or(usize::MAX),
            dials: usize::try_from(capabilities.dial_count.get()).unwrap_or(usize::MAX),
            infobar: deck_has_infobar(device),
        })
    }

    pub(in crate::screens::control_desk) fn mutation(
        &mut self,
        op: EditOp,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let settled = self.carousel.state().settled.as_str();
        let Some(scope) = Self::scope(ctx, settled) else {
            return Task::none();
        };
        self.mutation_for(scope.device, scope.revision, op, ctx)
    }

    /// R-LIVE on `device` at `revision`.
    pub(in crate::screens::control_desk) fn mutation_for(
        &mut self,
        device: DeviceId,
        revision: Revision,
        op: EditOp,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.busy {
            return Task::none();
        }
        // A confirmation belongs to exactly the write that installed it.
        // Starting any later write must not publish an unanswered old line.
        self.pending_container_confirmation = None;
        self.pending_container_focus_tile = true;
        let raster_seed = match &op {
            EditOp::PageCreate(_) => Some(CreatedRasterSeed::Empty),
            EditOp::PageDuplicate(duplicate) => Some(CreatedRasterSeed::Duplicate(
                duplicate.page_id.as_str().to_owned(),
            )),
            _ => None,
        };
        let deck = ctx.deck();
        let Ok(op) = crate::screens::control_values::omit_desk_echoes(
            op,
            deck.model().authoring.get(&device),
            deck.plugins().catalog.as_ref(),
        ) else {
            return Task::none();
        };
        let Some(live_op) = LiveEditOp::new(op).ok() else {
            return Task::none();
        };
        let Some(handle) = deck.handle() else {
            "deckd is not running".clone_into(&mut self.error);
            return Task::none();
        };
        let generation = handle.generation();
        self.busy = true;
        self.created_raster_seed = raster_seed;
        Task::perform(
            handle.call::<authoring::LiveEdit>(LiveEditParams {
                device_id: device,
                expected_revision: revision,
                op: live_op,
            }),
            move |result| Message::Mutation(generation, Box::new(result)),
        )
    }

    /// Routes operation feedback through the one-surface policy.
    pub(in crate::screens::control_desk) fn operation(
        &mut self,
        text: impl Into<String>,
        ctx: &mut RootCtx<'_>,
    ) {
        let text = text.into();
        let class = notice_class(&text);
        match class {
            NoticeClass::Routine => {
                self.operation_notice.clear();
                self.notice_until = None;
                ctx.cancel_control(ControlTimer::Notice);
            }
            NoticeClass::Progress => {
                self.operation_notice.clone_from(&text);
                let due = ctx.now() + std::time::Duration::from_millis(NOTICE_MILLIS);
                self.notice_until = Some(due);
                ctx.schedule_control(due, ControlTimer::Notice);
                ctx.announce(&text);
            }
            NoticeClass::Status => {
                self.operation_notice.clone_from(&text);
                self.notice_until = None;
                ctx.cancel_control(ControlTimer::Notice);
                ctx.announce(&text);
            }
            NoticeClass::Refusal => {
                self.operation_notice.clear();
                self.notice_until = None;
                ctx.cancel_control(ControlTimer::Notice);
                ctx.notify(
                    "control-desk-refusal",
                    "Control Desk",
                    text.clone(), // clone: toast and announcement own the same refusal.
                    Severity::Warning,
                    false,
                );
                ctx.announce(&text);
            }
        }
    }

    pub(in crate::screens::control_desk) fn footer_notice(
        &mut self,
        text: impl Into<String>,
        duration: Duration,
        ctx: &mut RootCtx<'_>,
    ) {
        let text = text.into();
        self.operation_notice.clone_from(&text);
        let due = ctx.now() + duration;
        self.notice_until = Some(due);
        ctx.schedule_control(due, ControlTimer::Notice);
        ctx.announce(&text);
    }

    /// A command inside the container tray uses the existing warning toast;
    /// refusals never occupy the footer.
    pub(in crate::screens::control_desk) fn tray_refusal(
        &mut self,
        text: impl Into<String>,
        ctx: &mut RootCtx<'_>,
    ) {
        ctx.drag().return_last_release();
        if self.carousel.reduced_motion() {
            ctx.drag().clear_return();
        } else {
            let now = ctx.now();
            ctx.drag().align_return(now);
        }
        let text = text.into();
        let (title, body) = text
            .split_once(" · ")
            .map_or(("Not applied", text.as_str()), |(title, body)| {
                (title, body)
            });
        self.operation_notice.clear();
        self.notice_until = None;
        ctx.cancel_control(ControlTimer::Notice);
        ctx.notify("control-container", title, body, Severity::Warning, false);
        ctx.announce(format!("{title}. {body}"));
    }

    /// Ends a held stage confirmation (`NoticeClass::Status`): the next
    /// stage command, or the stage closing, clears it.
    pub(in crate::screens::control_desk) fn clear_tray_status(&mut self) {
        if notice_class(&self.operation_notice) == NoticeClass::Status {
            self.operation_notice.clear();
        }
    }
}
