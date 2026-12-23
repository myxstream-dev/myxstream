//! Dialog, selection-menu and device-count methods.

use super::*;

impl ControlDesk {
    pub(in crate::screens::control_desk) fn open_dialog(
        &mut self,
        dialog: Dialog,
        ctx: &mut RootCtx<'_>,
    ) {
        if self.dialog.is_some() {
            return;
        }
        let (name, route) = dialog_metadata(dialog);
        if dialog == Dialog::SaveAs {
            self.save_as_name = Self::suggest_profile_copy_name(ctx);
        }
        if dialog == Dialog::CopyInfobar {
            let Some(scope) = Self::write_scope(ctx, self.carousel.state().settled.as_str()) else {
                return;
            };
            let Some(copy) = Self::infobar_copy(&scope, ctx).filter(|copy| copy.others > 0) else {
                return;
            };
            self.infobar_copy_body = copy.body();
            self.infobar_copy_scope = Some(scope);
        }
        if dialog == Dialog::CopyTouchStrip {
            let Some(scope) = Self::write_scope(ctx, self.carousel.state().settled.as_str()) else {
                return;
            };
            let Ok(copy) = self.touch_strip_copy(&scope, ctx) else {
                return;
            };
            self.touch_strip_copy_body =
                touch_strip_copy_body(copy.others, copy.replaced, &copy.background);
            self.touch_strip_copy_scope = Some(scope);
        }
        // Deny comes first and is focused (B6); Save As focuses its field.
        let initial = match dialog {
            Dialog::SaveAs => SAVE_AS_NAME_FOCUS,
            _ => DIALOG_CANCEL_FOCUS,
        };
        // The opener each dialogue names (the Save As and Delete buttons, the
        // menu buttons); focus returns to the slot-specific stop when the
        // dialogue closes.
        let opener = match dialog {
            Dialog::SaveAs => Some(FocusId(SAVE_AS_FOCUS.to_owned())),
            Dialog::DeleteProfile => Some(FocusId(DELETE_FOCUS.to_owned())),
            Dialog::RemoveControl => Some(canvas_stop_focus(
                self.remove_target.unwrap_or(self.selection),
            )),
            Dialog::RemovePage => Some(FocusId(PAGE_DELETE_FOCUS.to_owned())),
            Dialog::CopyInfobar => Some(FocusId(INFOBAR_FOCUS.to_owned())),
            Dialog::CopyTouchStrip => Some(
                self.touch_copy_opener
                    .take()
                    .unwrap_or_else(|| FocusId(TOUCH_STRIP_FOCUS.to_owned())),
            ),
            Dialog::PageBackground => Some(
                self.appearance_opener
                    .take()
                    .unwrap_or_else(|| canvas_stop_focus(self.selection)),
            ),
        };
        let entry = OverlayEntry::new(
            EntryId::new(format!("control.{route}")),
            ScreenKey::Control,
            OverlayKind::Dialog,
        )
        .route(format!("control.{route}"))
        .semantics_root(name)
        .initial_focus(FocusId(initial.to_owned()));
        let entry = match opener {
            Some(opener) => {
                let route = opener.0.clone(); // clone: the overlay keeps both the typed focus id and its route text.
                entry.opener(Some(opener), Some(route))
            }
            None => entry,
        };
        let id = ctx.open_overlay(entry);
        self.dialog = Some((dialog, id));
        ctx.shortcut_state().control_modal_open = true;
    }

    /// The suggested Save As name: "‹name› copy".
    pub(in crate::screens::control_desk) fn suggest_profile_copy_name(
        ctx: &mut RootCtx<'_>,
    ) -> String {
        let link = ctx.deck();
        let name = link
            .shown()
            .and_then(|device| link.model().authoring.get(device))
            .and_then(|view| {
                let selected = view
                    .collection
                    .as_ref()?
                    .parts()
                    .selected_profile_id
                    .as_ref()?;
                view.profile(selected)
            })
            .map_or("Profile", |profile| profile.parts().name.as_str());
        format!("{name} copy")
    }

    pub(in crate::screens::control_desk) fn close_dialog(&mut self, ctx: &mut RootCtx<'_>) {
        if let Some((_, id)) = self.dialog.take() {
            ctx.close_overlay(id);
        }
        ctx.shortcut_state().control_modal_open = false;
    }

    pub(in crate::screens::control_desk) fn open_select(
        &mut self,
        kind: SelectKind,
        anchor: Rectangle,
        ctx: &mut RootCtx<'_>,
    ) {
        if self.busy || self.dialog.is_some() || self.select_menu.is_some() {
            return;
        }
        let selected = Self::menu_selected(kind, ctx.deck()).map(str::to_owned);
        let rows = Self::menu_rows(kind, ctx.deck());
        if rows.is_empty() {
            return;
        }
        let state = MenuState::shown(&rows, selected.as_deref());
        drop(rows);
        let (entry, root) = match kind {
            SelectKind::Device => ("control.device.select", "controlDeviceMenu"),
            SelectKind::Profile => ("control.profile.select", "controlProfileMenu"),
        };
        let entry = ctx.open_overlay(
            OverlayEntry::new(EntryId::new(entry), ScreenKey::Control, OverlayKind::Popup)
                .route(entry)
                .semantics_root(root)
                .dismiss_on_outside(true),
        );
        self.select_menu = Some(SelectMenu {
            entry,
            kind,
            anchor,
            state,
        });
    }

    /// The rows of a title-row select.
    pub(in crate::screens::control_desk) fn menu_rows(
        kind: SelectKind,
        deck: &DeckLinkState,
    ) -> Vec<MenuRow<'_>> {
        match kind {
            SelectKind::Device => {
                let mut rows: Vec<_> = device_options(deck)
                    .into_iter()
                    .filter(|(option, _state)| {
                        deck.model().devices.iter().any(|device| {
                            let parts = device.parts();
                            parts.device_id.as_str() == option.value && parts.prepared
                        })
                    })
                    .map(|(option, _state)| {
                        let description = option.description.clone(); // clone: visible and accessible descriptions share the identity line.
                        let mut row = MenuRow::new(option.label, option.value)
                            .description(description.clone()) // clone: visible and accessible menu text share the identity line.
                            .icon(option.icon, option.icon_status);
                        row.accessible_description = description;
                        row
                    })
                    .collect();
                let waiting = Self::waiting_device_count(deck);
                if waiting > 0 {
                    let label = if waiting == 1 {
                        "1 deck waiting to be set up".to_owned()
                    } else {
                        format!("{waiting} decks waiting to be set up")
                    };
                    rows.push(MenuRow::new(label, SETUP_SELECTOR_VALUE));
                }
                rows
            }
            SelectKind::Profile => OmSelect::<Message>::menu_rows(&profile_options(deck)),
        }
    }

    /// Whether a page can move earlier, move later or be deleted.
    pub(in crate::screens::control_desk) fn page_control_flags(
        &self,
        deck: &DeckLinkState,
    ) -> (bool, bool, bool) {
        let pages: Vec<&str> = self
            .slots
            .iter()
            .filter(|slot| !slot.new_page)
            .map(|slot| slot.id.as_str())
            .collect();
        let current = pages
            .iter()
            .position(|candidate| *candidate == self.carousel.state().settled.as_str());
        let ready = !self.busy && deck.shown().is_some() && current.is_some();
        let index = current.unwrap_or_default();
        (
            ready && index > 0,
            ready && index + 1 < pages.len(),
            ready && pages.len() > 1,
        )
    }

    pub(in crate::screens::control_desk) fn menu_selected(
        kind: SelectKind,
        deck: &DeckLinkState,
    ) -> Option<&str> {
        Self::menu_selected_for(kind, deck, deck.shown())
    }

    pub(in crate::screens::control_desk) fn menu_selected_for<'a>(
        kind: SelectKind,
        deck: &'a DeckLinkState,
        device: Option<&DeviceId>,
    ) -> Option<&'a str> {
        match kind {
            SelectKind::Device => deck.shown().map(DeviceId::as_str),
            SelectKind::Profile => device
                .and_then(|device| deck.model().authoring.get(device))
                .and_then(|view| view.collection.as_ref())
                .and_then(|collection| collection.parts().selected_profile_id.as_ref())
                .map(Id::as_str),
        }
    }

    pub(in crate::screens::control_desk) fn close_select(
        &mut self,
        quietly: bool,
        ctx: &mut RootCtx<'_>,
    ) {
        if let Some(menu) = self.select_menu.take() {
            if quietly {
                ctx.close_overlay_quietly(menu.entry);
            } else {
                ctx.close_overlay(menu.entry);
            }
        }
    }

    pub(in crate::screens::control_desk) fn select_menu_event(
        &mut self,
        event: MenuEvent,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        match event {
            MenuEvent::State(state) => {
                if let Some(menu) = &mut self.select_menu {
                    menu.state = state;
                }
                Task::none()
            }
            MenuEvent::Close => {
                // A row click closes, then triggers.
                let quietly = self.select_menu.as_ref().is_some_and(|menu| {
                    let Some(focused) = ctx.focus().focused().cloned() else {
                        return false;
                    };
                    let Some(value) =
                        OmMenu::<Message>::row_value(select_trigger(menu.kind), &focused)
                    else {
                        return false;
                    };
                    match menu.kind {
                        SelectKind::Device => {
                            value == SETUP_SELECTOR_VALUE
                                || DeviceId::parse(value).is_ok_and(|device| {
                                    !self.busy && ctx.deck().shown() != Some(&device)
                                })
                        }
                        SelectKind::Profile => !self.busy && Id::new(value).is_ok(),
                    }
                });
                self.closed_menu = self.select_menu.as_ref().map(|menu| menu.kind);
                self.close_select(quietly, ctx);
                Task::none()
            }
            MenuEvent::Triggered { value, .. } => {
                let kind = self
                    .select_menu
                    .as_ref()
                    .map(|menu| menu.kind)
                    .or(self.closed_menu.take());
                self.close_select(false, ctx);
                match kind {
                    // Choices are ignored while pending.
                    Some(SelectKind::Device) if value == SETUP_SELECTOR_VALUE => {
                        self.request_navigation(PendingNavigation::SetupChooser, ctx)
                    }
                    Some(SelectKind::Device) => match DeviceId::parse(value) {
                        Ok(device) if !self.busy && ctx.deck().shown() != Some(&device) => {
                            self.request_navigation(PendingNavigation::Device(device), ctx)
                        }
                        _ => Task::none(),
                    },
                    Some(SelectKind::Profile) => match Id::new(value) {
                        Ok(profile) if !self.busy => {
                            self.request_navigation(PendingNavigation::Profile(profile), ctx)
                        }
                        _ => Task::none(),
                    },
                    None => Task::none(),
                }
            }
        }
    }

    pub(in crate::screens::control_desk) fn waiting_device_count(deck: &DeckLinkState) -> usize {
        deck.model()
            .devices
            .iter()
            .filter(|device| {
                let parts = device.parts();
                is_waiting(parts)
            })
            .count()
    }
}
