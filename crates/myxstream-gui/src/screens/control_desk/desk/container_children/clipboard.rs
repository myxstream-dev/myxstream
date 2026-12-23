//! Copying and transferring controls across slots and decks.

use super::{
    ActionCatalog, ActionCatalogFields, BoundedVec, ClipboardControl, ClipboardSource, Control,
    ControlClear, ControlCopy, ControlCopySource, ControlDesk, ControlInput, ControlSet,
    ControlSetMany, ControlSpec, ControlWrite, ControlWrites, Controller, DeckKeyFollow, DeviceId,
    EditOp, Id, Message, NestedControlSpec, Patch, RootCtx, Selection, Task, Value,
    compatible_slot, nested_action_name, selection_kind, slot_index, top_level_control_spec,
};

impl ControlDesk {
    /// Copies the selection to the
    /// GUI-local clipboard, shared with the tray:
    /// the page pastes the control, a tray pastes it as an action.
    pub(in crate::screens::control_desk) fn copy_selection(&mut self, ctx: &mut RootCtx<'_>) {
        let target = self.keyboard_target(ctx);
        let Some(scope) = Self::scope(ctx, self.carousel.state().settled.as_str()) else {
            return;
        };
        let Some(control) = self.stored_control_at(target, ctx) else {
            return;
        };
        let name = Self::page_control_name(&control, ctx);
        // clone: the clipboard owns the copied control's identity.
        let id = control.parts().id.clone();
        self.put_on_clipboard(
            &control,
            ClipboardSource::Placed {
                device: scope.device,
                profile: scope.profile,
                control: id,
            },
            &name,
        );
        self.operation(format!("Copied {name}"), ctx);
    }

    pub(in crate::screens::control_desk) fn put_on_clipboard(
        &mut self,
        control: &Control,
        source: ClipboardSource,
        name: &str,
    ) {
        // clone: the clipboard keeps its own nested copy for a tray paste.
        let copy = control.clone();
        self.container_clipboard = NestedControlSpec::try_from(copy).ok().map(|mut child| {
            child.id = None;
            child
        });
        self.clipboard = Some(ClipboardControl {
            source,
            controller: control.parts().controller,
            name: name.to_owned(),
        });
    }

    /// Pastes onto the focused
    /// slot: a page control (copied or cut), or an action copied in a tray
    /// as an ordinary control. An occupied slot,
    /// or one of the other kind, is refused with the paste toast.
    pub(in crate::screens::control_desk) fn paste(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let target = self.keyboard_target(ctx);
        if self.busy || target == Selection::Infobar {
            return Task::none();
        }
        // clone: the write owns the clipboard's copy beyond this borrow.
        let clipboard = self.clipboard.clone();
        // clone: the write owns the clipboard's copy beyond this borrow.
        let nested = self.container_clipboard.clone();
        let (controller, name) = match (&clipboard, &nested) {
            (Some(clipboard), _) => (clipboard.controller, clipboard.name.clone()), // clone: the confirmation owns the name.
            (None, Some(child)) => (
                child.controller,
                nested_action_name(child, ctx.deck().plugins().catalog.as_ref()),
            ),
            (None, None) => return Task::none(),
        };
        let place = target.slot_name();
        if let Some(reason) = incompatible_paste_reason(controller, target, &name) {
            self.tray_refusal(format!("Not pasted · {reason}"), ctx);
            return Task::none();
        }
        if self.slot_has_control(target, ctx) {
            self.tray_refusal(
                format!("Not pasted · {place} already has an action. Paste onto an empty one."),
                ctx,
            );
            return Task::none();
        }
        let (Some(scope), Some(index)) = (
            Self::write_scope(ctx, self.carousel.state().settled.as_str()),
            slot_index(target),
        ) else {
            return Task::none();
        };
        let refusal = clipboard
            .as_ref()
            .and_then(|clipboard| cross_deck_copy_refusal(ctx, clipboard, &scope.device));
        if let Some(reason) = refusal {
            self.tray_refusal(format!("Not pasted · {reason}"), ctx);
            return Task::none();
        }
        let op = match (clipboard.map(|clipboard| clipboard.source), nested) {
            (
                Some(ClipboardSource::Placed {
                    device,
                    profile,
                    control,
                }),
                _,
            ) => {
                let source = (device != scope.device).then_some(ControlCopySource {
                    device_id: device,
                    profile_id: profile,
                });
                EditOp::ControlCopy(ControlCopy {
                    profile_id: scope.profile,
                    control_id: control,
                    source,
                    page_id: scope.page,
                    kind: selection_kind(target),
                    index,
                })
            }
            (Some(ClipboardSource::Cut(spec)), _) => {
                let Ok(control) = ControlInput::new(*spec) else {
                    return Task::none();
                };
                EditOp::ControlSet(ControlSet {
                    profile_id: scope.profile,
                    page_id: scope.page,
                    kind: selection_kind(target),
                    index,
                    control,
                })
            }
            (None, Some(mut child)) => {
                child.id = None;
                child.container = Patch::Absent;
                let Ok(control) = ControlInput::new(top_level_control_spec(child)) else {
                    return Task::none();
                };
                EditOp::ControlSet(ControlSet {
                    profile_id: scope.profile,
                    page_id: scope.page,
                    kind: selection_kind(target),
                    index,
                    control,
                })
            }
            (None, None) => return Task::none(),
        };
        let task = self.mutation_for(scope.device, scope.revision, op, ctx);
        if self.busy {
            // The authoritative result decides whether this is a container:
            // `open_container_tray` is a no-op for ordinary pasted controls.
            self.open_stage_after_save = Some(target);
            self.pending_container_confirmation =
                Some(format!("Pasted {name} on {place} · Ctrl+Z undoes"));
        }
        task
    }

    /// Shift+arrows on a page control: it moves
    /// to the neighbouring slot of its kind, or swaps with the control
    /// there, as one `control.set_many` and one undo entry. Focus and
    /// selection follow it; off the edge nothing happens.
    pub(in crate::screens::control_desk) fn move_page_control(
        &mut self,
        horizontal: i32,
        vertical: i32,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.busy {
            return Task::none();
        }
        let source = self.keyboard_target(ctx);
        let Some(scope) = Self::write_scope(ctx, self.carousel.state().settled.as_str()) else {
            return Task::none();
        };
        let Some(target) = Self::neighbour_slot(
            source,
            horizontal,
            vertical,
            scope.columns,
            scope.rows,
            scope.dials,
        ) else {
            return Task::none();
        };
        let Some(moved) = self.stored_control_at(source, ctx) else {
            return Task::none();
        };
        let name = Self::page_control_name(&moved, ctx);
        let occupant = self.stored_control_at(target, ctx);
        let confirmation = if occupant.is_some() {
            format!(
                "Swapped {} and {} · Ctrl+Z undoes",
                source.slot_name(),
                target.slot_name()
            )
        } else {
            format!("Moved {name} to {} · Ctrl+Z undoes", target.slot_name())
        };
        let Some(first) = ControlSpec::try_from(moved)
            .ok()
            .and_then(|spec| ControlInput::new(spec).ok())
        else {
            return Task::none();
        };
        let second = match occupant {
            Some(occupant) => {
                let Some(spec) = ControlSpec::try_from(occupant)
                    .ok()
                    .and_then(|spec| ControlInput::new(spec).ok())
                else {
                    return Task::none();
                };
                Some(spec)
            }
            None => None,
        };
        let (Some(source_index), Some(target_index)) = (slot_index(source), slot_index(target))
        else {
            return Task::none();
        };
        let Ok(writes) = BoundedVec::new(vec![
            ControlWrite {
                page_id: scope.page.clone(), // clone: each write names the page.
                kind: selection_kind(target),
                index: target_index,
                control: Some(first),
            },
            ControlWrite {
                page_id: scope.page.clone(), // clone: each write names the page.
                kind: selection_kind(source),
                index: source_index,
                control: second,
            },
        ]) else {
            return Task::none();
        };
        let Ok(writes) = ControlWrites::new(writes) else {
            return Task::none();
        };
        let task = self.mutation_for(
            scope.device,
            scope.revision,
            EditOp::ControlSetMany(ControlSetMany {
                profile_id: scope.profile,
                writes,
            }),
            ctx,
        );
        if self.busy {
            self.deck_key_follow = Some(DeckKeyFollow {
                source,
                target,
                moves: true,
            });
            self.pending_container_confirmation = Some(confirmation);
        }
        task
    }

    /// Ctrl+D on a page control: a copy on the
    /// next free slot of its kind after it, wrapping to the first; refused
    /// when the page has none.
    pub(in crate::screens::control_desk) fn duplicate_page_control(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.busy {
            return Task::none();
        }
        let source = self.keyboard_target(ctx);
        let Some(control) = self.stored_control_at(source, ctx) else {
            return Task::none();
        };
        let Some(scope) = Self::write_scope(ctx, self.carousel.state().settled.as_str()) else {
            return Task::none();
        };
        let (count, slot): (usize, fn(usize) -> Selection) = match source {
            Selection::Key(_) => (scope.columns.saturating_mul(scope.rows), Selection::Key),
            Selection::Dial(_) => (scope.dials, Selection::Dial),
            Selection::Infobar => return Task::none(),
        };
        let target = (1..count)
            .map(|offset| slot((source.index() + offset) % count))
            .find(|target| !self.slot_has_control(*target, ctx));
        let Some(target) = target else {
            let kind = if matches!(source, Selection::Dial(_)) {
                "dial"
            } else {
                "key"
            };
            self.tray_refusal(
                format!("Not duplicated · This page has no free {kind}."),
                ctx,
            );
            return Task::none();
        };
        let Some(index) = slot_index(target) else {
            return Task::none();
        };
        let name = Self::page_control_name(&control, ctx);
        let task = self.mutation_for(
            scope.device,
            scope.revision,
            EditOp::ControlCopy(ControlCopy {
                profile_id: scope.profile,
                control_id: control.parts().id.clone(), // clone: the copy names its source.
                source: None,
                page_id: scope.page,
                kind: selection_kind(target),
                index,
            }),
            ctx,
        );
        if self.busy {
            self.deck_key_follow = Some(DeckKeyFollow {
                source,
                target,
                moves: false,
            });
            self.pending_container_confirmation = Some(format!(
                "Duplicated {name} to {} · Ctrl+Z undoes",
                target.slot_name()
            ));
        }
        task
    }

    /// Ctrl+X on a page control: the clipboard
    /// holds it and its slot empties, one undo entry.
    pub(in crate::screens::control_desk) fn cut_page_control(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self.busy {
            return Task::none();
        }
        let target = self.keyboard_target(ctx);
        let Some(control) = self.stored_control_at(target, ctx) else {
            return Task::none();
        };
        let (Some(scope), Some(index)) = (
            Self::write_scope(ctx, self.carousel.state().settled.as_str()),
            slot_index(target),
        ) else {
            return Task::none();
        };
        // clone: the clipboard keeps the cut control while the write empties its slot.
        let Ok(spec) = ControlSpec::try_from(control.clone()) else {
            return Task::none();
        };
        let name = Self::page_control_name(&control, ctx);
        let task = self.mutation_for(
            scope.device,
            scope.revision,
            EditOp::ControlClear(ControlClear {
                profile_id: scope.profile,
                page_id: scope.page,
                kind: selection_kind(target),
                index,
                confirm: true,
            }),
            ctx,
        );
        if self.busy {
            // The clipboard takes the control only once deckd accepts the
            // clear (`pending_cut`), so a refused cut leaves no copy behind.
            self.pending_cut = Some((control, ClipboardSource::Cut(Box::new(spec)), name.clone())); // clone: the confirmation keeps the name too.
            self.deck_key_follow = Some(DeckKeyFollow {
                source: target,
                target,
                moves: false,
            });
            self.pending_container_confirmation = Some(format!(
                "Cut {name} from {} · Ctrl+Z undoes",
                target.slot_name()
            ));
        }
        task
    }
}

#[derive(Clone, Copy)]
enum CrossDeckReference {
    Page,
    Profile,
}

fn cross_deck_reference(
    control: &Control,
    catalog: Option<&ActionCatalog>,
) -> Option<CrossDeckReference> {
    fn visit(value: &Value, catalog: &ActionCatalogFields) -> Option<CrossDeckReference> {
        if let Some(object) = value.as_object() {
            let action_ref = object.get("action").and_then(Value::as_object);
            let plugin = action_ref
                .and_then(|action| action.get("plugin"))
                .and_then(Value::as_str);
            let uuid = action_ref
                .and_then(|action| action.get("uuid"))
                .and_then(Value::as_str);
            if plugin == Some(catalog.builtin.get().plugin.as_str())
                && let Some(action) = catalog
                    .builtin
                    .get()
                    .actions
                    .as_slice()
                    .iter()
                    .find(|action| Some(action.uuid.as_str()) == uuid)
            {
                let settings = object.get("settings").and_then(Value::as_object);
                for field in action.settings.schema().fields() {
                    let Some(key) = field.key.as_deref() else {
                        continue;
                    };
                    let target = settings
                        .and_then(|settings| settings.get(key))
                        .and_then(Value::as_str);
                    match (field.source.as_deref(), target) {
                        (Some("pages"), Some(target)) if !target.is_empty() => {
                            return Some(CrossDeckReference::Page);
                        }
                        (Some("profiles"), Some(target))
                            if !target.is_empty() && target != "next" =>
                        {
                            return Some(CrossDeckReference::Profile);
                        }
                        _ => {}
                    }
                }
            }
            return object.values().find_map(|value| visit(value, catalog));
        }
        value
            .as_array()
            .and_then(|values| values.iter().find_map(|value| visit(value, catalog)))
    }
    let catalog = catalog?.get();
    let value = serde_json::to_value(control).ok()?;
    visit(&value, catalog)
}

fn copied_control(
    ctx: &mut RootCtx<'_>,
    device: &DeviceId,
    profile: &Id,
    id: &Id,
) -> Option<Control> {
    let profile = ctx.deck().model().authoring.get(device)?.profile(profile)?;
    let layout = &profile.parts().layout;
    layout
        .parts()
        .pages
        .as_slice()
        .iter()
        .flat_map(|page| {
            page.keys
                .as_slice()
                .iter()
                .chain(page.dials.as_slice())
                .flatten()
                .chain(match &page.infobar {
                    Patch::Set(control) => Some(control),
                    Patch::Absent | Patch::Clear => None,
                })
        })
        .chain(
            layout
                .parts()
                .unplaced
                .as_slice()
                .iter()
                .map(|row| &row.control),
        )
        .find(|control| control.parts().id == *id)
        .cloned()
}

fn cross_deck_copy_refusal(
    ctx: &mut RootCtx<'_>,
    clipboard: &ClipboardControl,
    target_device: &DeviceId,
) -> Option<String> {
    let ClipboardSource::Placed {
        device,
        profile,
        control,
    } = &clipboard.source
    else {
        return None;
    };
    if device == target_device {
        return None;
    }
    copied_control(ctx, device, profile, control).map_or_else(
        || Some(String::from("The copied control is no longer there.")),
        |source| {
            let catalog = ctx.deck().plugins().catalog.as_ref();
            cross_deck_reference(&source, catalog).map(|reference| match reference {
                CrossDeckReference::Page => {
                    format!("{} points at a page on another deck.", clipboard.name)
                }
                CrossDeckReference::Profile => {
                    format!("{} points at a profile on another deck.", clipboard.name)
                }
            })
        },
    )
}

fn incompatible_paste_reason(
    controller: Controller,
    target: Selection,
    name: &str,
) -> Option<String> {
    if compatible_slot(controller, selection_kind(target)) {
        return None;
    }
    let kind = match controller {
        Controller::Encoder => "a dial",
        Controller::Neo => "an Infobar",
        Controller::Keypad => "a key",
    };
    Some(format!(
        "{name} is {kind} action and cannot go on {}.",
        target.slot_name()
    ))
}
