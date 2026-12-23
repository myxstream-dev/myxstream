//! Container child, route and gesture editing helpers.

use super::{
    ActionCatalog, ActionLabelKind, AudioTarget, BoundedVec, BuiltinAction, Column,
    ContainerDataInput, ContainerSlot, Control, ControlSpec, Controller, DelayMs, DelaysInput,
    EditorSelection, Element, FieldSources, FieldType, JsonObject, Length, Message,
    NestedControlSpec, OmSectionLabel, OmText, Patch, Plugin, RootCtx, RouteMessage, SetState,
    Settings, SlotKind, Space, StateInput, StateText, StoredGesture, Surface, SwitchList,
    TargetKind, TextRole, ViewCtx, Wrap, action_labels, action_ref_labels, builtin_for_action,
    catalogue_states, display_number, hotkey_text, plugin_action_for_ref, route_sheet, schema_form,
    select_choices, set_state_names, target_choices,
};
use iced::widget::{column, row};

/// A bank's members (`dialBank`, `children.kind: bank`) or the container's
/// children.
pub(super) fn route_children(draft: &ControlSpec) -> &[NestedControlSpec] {
    if let Patch::Set(bank) = &draft.dial_bank {
        return bank.parts().members.as_slice();
    }
    draft
        .children
        .as_ref()
        .map_or(&[], |children| children.as_slice())
}

pub(super) fn route_child_row(
    child: &NestedControlSpec,
    catalog: Option<&ActionCatalog>,
    packages: &[Plugin],
    packages_loaded: bool,
    owns_state: bool,
) -> route_sheet::ChildRow {
    let labels = action_ref_labels(&child.action, catalog, packages, packages_loaded);
    let title = if labels.2 == ActionLabelKind::Missing {
        String::from("Missing action")
    } else {
        child
            .states
            .as_ref()
            .and_then(|states| states.as_slice().first())
            .and_then(|state| state.title.as_ref())
            .filter(|title| !title.as_str().is_empty())
            .map_or_else(|| labels.0.to_owned(), |title| title.as_str().to_owned())
    };
    let delays = match &child.container {
        Patch::Set(container) => container.delays(),
        Patch::Absent | Patch::Clear => None,
    };
    let (slot, list, state) = match &child.container {
        Patch::Set(container) => (
            container.slot().and_then(|slot| {
                serde_json::to_value(slot)
                    .ok()
                    .and_then(|value| value.as_str().map(str::to_owned))
            }),
            container.list().map(|list| list.get().to_string()),
            Some(
                container
                    .state()
                    .map_or_else(|| String::from("toggle"), |state| state.get().to_string()),
            ),
        ),
        Patch::Absent | Patch::Clear => (None, None, Some(String::from("toggle"))),
    };
    let state_options = owns_state
        .then(|| set_state_names(&child.action.plugin, &child.action.uuid, catalog))
        .flatten()
        .map_or_else(Vec::new, |names| {
            std::iter::once((String::from("toggle"), String::from("Toggle")))
                .chain(
                    names
                        .into_iter()
                        .enumerate()
                        .map(|(index, name)| (index.to_string(), name)),
                )
                .collect()
        });
    route_sheet::ChildRow {
        title,
        title_enabled: plugin_action_for_ref(&child.action, catalog)
            .is_none_or(|action| action.user_title_enabled),
        press_release_ms: delays.map_or(100, |delays| {
            u32::try_from(delays.press_release_ms.get()).unwrap_or(100)
        }),
        after_ms: delays.map_or(100, |delays| {
            u32::try_from(delays.after_ms.get()).unwrap_or(100)
        }),
        press_release_set: delays.is_some(),
        after_set: delays.is_some(),
        takes_delays: builtin_for_action(&child.action, catalog)
            .is_none_or(|action| action.visible || !action.supported_in_multi_actions),
        slot,
        list,
        state,
        state_options,
    }
}

/// A child's first visible setting, projected through the same labels and
/// value formatting as the schema field registry.
pub(crate) fn child_setting_summary(
    action: &BuiltinAction,
    controller: Controller,
    stored: &Settings,
    sources: &FieldSources,
) -> String {
    let schema = action.settings.schema();
    let canonical = schema_form::canonical(schema, controller, stored);
    schema
        .fields_for(controller, Surface::Child)
        .into_iter()
        .filter(|field| field.is_visible(&canonical))
        .find_map(|field| {
            let key = field.key.as_deref()?;
            let value = canonical
                .get(key)
                .or_else(|| field.effective_default(&canonical))?;
            let shown = match field.kind {
                FieldType::Target => target_choices(field, sources)
                    .into_iter()
                    .find(|choice| {
                        myxstream_widgets::fields::target_string(&choice.stored)
                            == myxstream_widgets::fields::target_string(value)
                    })
                    .map(|choice| choice.label),
                FieldType::Select | FieldType::Radio => {
                    select_choices(field, Surface::Child, sources, Some(value))
                        .into_iter()
                        .find(|choice| choice.stored == *value)
                        .map(|choice| choice.label)
                }
                FieldType::Hotkey => Some(hotkey_text::display(value)),
                FieldType::Int | FieldType::Number | FieldType::Slider => {
                    value.as_f64().map(|number| {
                        format!(
                            "{}{}",
                            display_number(field, number),
                            field.suffix.as_deref().unwrap_or("")
                        )
                    })
                }
                FieldType::Checkbox => value
                    .as_bool()
                    .map(|checked| if checked { "On" } else { "Off" }.to_owned()),
                FieldType::Text
                | FieldType::Textarea
                | FieldType::Path
                | FieldType::Color
                | FieldType::Sound => value.as_str().map(str::to_owned),
                FieldType::Timezones => Some(myxstream_widgets::fields::timezones_text(value)),
                FieldType::Lines => Some(myxstream_widgets::fields::lines_text(value)),
                FieldType::Presets
                | FieldType::Helper
                | FieldType::Button
                | FieldType::Readonly => None,
            }?;
            (!shown.is_empty()).then_some(shown)
        })
        .unwrap_or_default()
}

/// The needs-setting line of an action whose required setting is unset:
/// `Choose a channel` for a target, else the
/// field's placeholder or `Choose <label>`. `None` once `stored` holds it.
pub(crate) fn child_required_summary(
    action: &BuiltinAction,
    stored: impl Fn(&str) -> bool,
) -> Option<String> {
    let key = action.unconfigured_field.as_ref()?.as_str();
    if stored(key) {
        return None;
    }
    action
        .settings
        .schema()
        .fields()
        .iter()
        .find(|field| field.key.as_deref() == Some(key))
        .map(|field| {
            if field.kind == FieldType::Target {
                "Choose a channel".to_owned()
            } else {
                field
                    .placeholder
                    .clone() // clone: the required-field summary owns the manifest placeholder.
                    .unwrap_or_else(|| format!("Choose {}", field.label.to_lowercase()))
            }
        })
}

pub(super) fn nested_settings(child: &NestedControlSpec) -> Settings {
    child
        .settings
        .as_ref()
        .and_then(|settings| settings.to_serde_value().as_object().cloned())
        .unwrap_or_default()
}

/// The stored settings for a child newly added from the catalogue. A target
/// that deliberately marks an action unconfigured stays absent; every other
/// target takes its first offered value or explains why the action is not
/// currently addable.
fn seeded_child_settings(
    action: &BuiltinAction,
    controller: Controller,
    sources: &FieldSources,
) -> Result<JsonObject, String> {
    let schema = action.settings.schema();
    let mut settings = schema.defaults(controller);
    for field in schema.fields() {
        let Some(key) = field.key.as_ref() else {
            continue;
        };
        if field.kind == FieldType::Target
            && field.applies_to(controller)
            && action
                .unconfigured_field
                .as_ref()
                .map(myxstream_ipc::types::Text::as_str)
                != Some(key.as_str())
            && !settings.contains_key(key)
        {
            let choices = target_choices(field, sources);
            let Some(choice) = choices.first() else {
                let article = if action
                    .name
                    .as_str()
                    .chars()
                    .next()
                    .is_some_and(|letter| "AEIOUaeiou".contains(letter))
                {
                    "an"
                } else {
                    "a"
                };
                return Err(format!(
                    "Connect the Audio Desk to add {article} {}.",
                    action.name.as_str()
                ));
            };
            settings.insert(key.clone(), choice.stored.clone()); // clone: the child owns the selected target.
        }
    }
    JsonObject::from_serialize(&serde_json::Value::Object(settings))
        .map_err(|_| "Action unavailable. Reopen the editor and try again.".to_owned())
}

/// The stored form defaults and appearance for a child newly added from the
/// catalogue. A target that deliberately marks an action
/// unconfigured stays absent; other Target fields that are not the action's `unconfiguredField` take their first
/// offered value.
fn new_child_defaults(
    action: &BuiltinAction,
    role: myxstream_ipc::dto::plugin::catalog::CategoryRole,
    controller: Controller,
    sources: &FieldSources,
) -> Result<(JsonObject, BoundedVec<StateInput, 1, 16>), String> {
    let settings = seeded_child_settings(action, controller, sources)?;
    let states = catalogue_states(action, role, controller)
        .ok_or_else(|| "Action unavailable. Reopen the editor and try again.".to_owned())?;
    Ok((settings, states))
}

/// Projects input, output and route choices in their displayed order.
pub(super) fn audio_targets(ctx: &mut RootCtx<'_>) -> Vec<AudioTarget> {
    let audio = ctx.audio().model();
    let mut targets = Vec::new();
    targets.extend(audio.channels.iter().map(|channel| AudioTarget {
        kind: TargetKind::Input,
        channel_id: Some(channel.id.as_str().to_owned()),
        mix_id: None,
        name: channel.name.as_str().to_owned(),
    }));
    targets.extend(audio.mixes.iter().map(|mix| AudioTarget {
        kind: TargetKind::Output,
        channel_id: None,
        mix_id: Some(mix.id.as_str().to_owned()),
        name: mix.name.as_str().to_owned(),
    }));
    targets.extend(audio.routes.iter().map(|route| {
        let channel = audio
            .channels
            .iter()
            .find(|row| row.id == route.channel_id)
            .map_or(route.channel_id.as_str(), |row| row.name.as_str());
        let mix = audio
            .mixes
            .iter()
            .find(|row| row.id == route.mix_id)
            .map_or(route.mix_id.as_str(), |row| row.name.as_str());
        AudioTarget {
            kind: TargetKind::Mix,
            channel_id: Some(route.channel_id.as_str().to_owned()),
            mix_id: Some(route.mix_id.as_str().to_owned()),
            name: format!("{channel} → {mix}"),
        }
    }));
    targets
}

/// The Audio Desk targets a new container child can be seeded with, read
/// once from the audio model.
#[derive(Debug, Default)]
pub(crate) struct ChildSources(FieldSources);

impl ChildSources {
    pub(crate) fn read(ctx: &mut RootCtx<'_>) -> Self {
        Self(FieldSources {
            targets: audio_targets(ctx),
            ..FieldSources::default()
        })
    }

    /// Why `action` cannot be added as a child now, if it cannot: its
    /// seeded Target has no target to offer.
    pub(crate) fn unavailable(
        &self,
        action: &BuiltinAction,
        controller: Controller,
    ) -> Option<String> {
        seeded_child_settings(action, controller, &self.0).err()
    }

    pub(crate) const fn fields(&self) -> &FieldSources {
        &self.0
    }
}

/// Defaults for a child inserted by the Control Desk's container stage:
/// the schema defaults, the first offered target and the default title.
pub(crate) fn container_child_defaults(
    action: &BuiltinAction,
    role: myxstream_ipc::dto::plugin::catalog::CategoryRole,
    controller: Controller,
    ctx: &mut RootCtx<'_>,
) -> Result<(JsonObject, BoundedVec<StateInput, 1, 16>), String> {
    let sources = ChildSources::read(ctx);
    new_child_defaults(action, role, controller, &sources.0)
}

pub(super) fn gesture_action(
    draft: Option<&ControlSpec>,
    slot: usize,
) -> Option<&NestedControlSpec> {
    let gestures = draft?.gestures.as_ref()?;
    match if slot == 1 {
        gestures.double_press.as_ref()
    } else if slot == 2 {
        gestures.hold.as_ref()
    } else {
        None
    }? {
        StoredGesture::Action(action) => Some(&action.control),
        StoredGesture::Choice(_) => None,
    }
}

pub(super) fn update_gesture_action(
    draft: &mut Option<ControlSpec>,
    slot: usize,
    change: impl FnOnce(&mut NestedControlSpec),
) -> bool {
    let Some(gestures) = draft.as_mut().and_then(|draft| draft.gestures.as_mut()) else {
        return false;
    };
    let stored = if slot == 1 {
        gestures.double_press.as_mut()
    } else if slot == 2 {
        gestures.hold.as_mut()
    } else {
        None
    };
    let Some(StoredGesture::Action(action)) = stored else {
        return false;
    };
    change(&mut action.control);
    true
}

pub(super) fn update_route_child(
    draft: &mut Option<ControlSpec>,
    index: usize,
    change: impl FnOnce(&mut NestedControlSpec),
) -> bool {
    edit_route_children(draft, |children| {
        let Some(child) = children.get_mut(index) else {
            return false;
        };
        change(child);
        true
    })
}

fn edit_route_children(
    draft: &mut Option<ControlSpec>,
    change: impl FnOnce(&mut Vec<NestedControlSpec>) -> bool,
) -> bool {
    let Some(draft) = draft else {
        return false;
    };
    crate::screens::edit_container_children(draft, change)
}

pub(super) fn apply_route_message(
    draft: &mut Option<ControlSpec>,
    selected: usize,
    message: &RouteMessage,
) -> bool {
    match message {
        RouteMessage::Title(title) => update_route_child(draft, selected, |child| {
            let Ok(title) = StateText::new(title) else {
                return;
            };
            let mut states = child
                .states
                .take()
                .map_or_else(Vec::new, BoundedVec::into_vec);
            if states.is_empty() {
                states.push(StateInput::default());
            }
            if let Some(state) = states.first_mut() {
                state.title = Some(title);
            }
            child.states = BoundedVec::new(states).ok();
        }),
        RouteMessage::PressRelease(value) => {
            update_route_delays(draft, selected, Some(*value), None)
        }
        RouteMessage::After(value) => update_route_delays(draft, selected, None, Some(*value)),
        RouteMessage::ContainerState(value) => {
            let state = if value == "toggle" {
                Patch::Clear
            } else {
                let Some(state) = value.parse::<i64>().ok().and_then(SetState::new) else {
                    return false;
                };
                Patch::Set(state)
            };
            update_route_container(draft, selected, None, None, Some(state))
        }
        _ => false,
    }
}

fn update_route_container(
    draft: &mut Option<ControlSpec>,
    selected: usize,
    slot: Option<ContainerSlot>,
    list: Option<SwitchList>,
    state: Option<Patch<SetState>>,
) -> bool {
    update_route_child(draft, selected, |child| {
        let mut container = match std::mem::take(&mut child.container) {
            Patch::Set(container) => container,
            Patch::Absent | Patch::Clear => ContainerDataInput::default(),
        };
        if let Some(slot) = slot {
            container.slot = Patch::Set(slot);
        }
        if let Some(list) = list {
            container.list = Patch::Set(list);
        }
        if let Some(state) = state {
            container.state = state;
        }
        child.container = Patch::Set(container);
    })
}

fn update_route_delays(
    draft: &mut Option<ControlSpec>,
    selected: usize,
    press_release: Option<f64>,
    after: Option<f64>,
) -> bool {
    update_route_child(draft, selected, |child| {
        let mut container = match std::mem::take(&mut child.container) {
            Patch::Set(container) => container,
            Patch::Absent | Patch::Clear => ContainerDataInput::default(),
        };
        let current = container.delays();
        let clamp = delay_i64;
        let press_release_ms = press_release
            .map(clamp)
            .or_else(|| current.map(|delays| delays.press_release_ms.get()))
            .unwrap_or(100);
        let after_ms = after
            .map(clamp)
            .or_else(|| current.map(|delays| delays.after_ms.get()))
            .unwrap_or(100);
        container.delays = Patch::Set(DelaysInput {
            press_release_ms: DelayMs::new(press_release_ms),
            after_ms: DelayMs::new(after_ms),
        });
        child.container = Patch::Set(container);
    })
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "the rounded value is clamped to the protocol's 0..=1000 range"
)]
fn delay_i64(value: f64) -> i64 {
    value.round().clamp(0.0, 1000.0) as i64
}

pub(super) fn selected_control<'a>(
    selection: &EditorSelection,
    model: &'a crate::model::deck::DeckModel,
) -> Option<&'a Control> {
    let profile = model
        .authoring
        .get(&selection.device)?
        .profile(&selection.profile)?;
    let profile = profile.parts();
    let layout = &profile.layout;
    let page = layout
        .parts()
        .pages
        .as_slice()
        .iter()
        .find(|page| page.id == selection.page)?;
    let index = usize::try_from(selection.slot.index.get()).ok()?;
    match selection.slot.kind {
        SlotKind::Key => page.keys.as_slice().get(index)?.as_ref(),
        SlotKind::Dial => page.dials.as_slice().get(index)?.as_ref(),
        SlotKind::Infobar => match &page.infobar {
            myxstream_ipc::types::Patch::Set(control) if index == 0 => Some(control),
            _ => None,
        },
    }
}

pub(super) fn stored_settings(draft: &ControlSpec) -> Settings {
    draft
        .settings
        .as_ref()
        .and_then(|settings| settings.to_serde_value().as_object().cloned())
        .unwrap_or_default()
}

/// The inspector's label gap: the Appearance grammar's space between a
/// label and its value, tighter in the docked panel than below the deck.
pub(super) fn label_gap(skin: &myxstream_widgets::theme::Skin, panel: bool) -> f32 {
    skin.metrics().space(if panel { 4.0 } else { 6.0 })
}

/// The form's column gutter, the space between side-by-side form columns
/// (the Show checkboxes): 10 px where the form is compact, else 14 px.
pub(super) fn column_gutter(skin: &myxstream_widgets::theme::Skin, compact: bool) -> f32 {
    skin.metrics().space(if compact { 10.0 } else { 14.0 })
}

/// The top of a dial's Action column: outside the panel the action's label,
/// name and provider, then its declared gesture lines; `None` when it holds
/// neither. With it comes the gap to the column's next element: the form's
/// section gap after gesture lines, else the
/// column's line gap.
pub(super) fn dial_action_head<'a>(
    draft: &'a ControlSpec,
    manifest: Option<&'a BuiltinAction>,
    ctx: &ViewCtx<'a>,
    panel: bool,
) -> (Option<Element<'a, Message>>, Option<Element<'a, Message>>) {
    let line_gap = ctx.skin.metrics().space(4.0);
    let (name, provider, _) = action_labels(
        draft,
        ctx.deck.plugins().catalog.as_ref(),
        &ctx.deck.plugins().packages,
        ctx.deck.plugins().loaded,
    );
    let identity: Option<Element<'a, Message>> = (!panel).then(|| {
        Column::new()
            .spacing(line_gap)
            .width(Length::Fill)
            .push(OmSectionLabel::new("Action", ctx.skin))
            .push(OmText::new(name, ctx.skin).role(TextRole::Heading))
            .push(OmText::new(provider, ctx.skin).role(TextRole::BodySmall))
            .into()
    });
    let gestures = manifest
        .and_then(|action| action.encoder.as_ref())
        .map(|encoder| dial_gesture_rows(&encoder.triggers, ctx, panel))
        .unwrap_or_default();
    let has_gestures = !gestures.is_empty();
    let mut gesture_summary = Column::new().spacing(line_gap).width(Length::Fill);
    for gesture in gestures {
        gesture_summary = gesture_summary.push(gesture);
    }
    let gestures: Option<Element<'a, Message>> = has_gestures.then(|| gesture_summary.into());
    (identity, gestures)
}

/// A dial's declared gestures, one row each, read as label and description:
/// the gesture's
/// name in the form's section-label style, in a column as wide as the widest
/// declared name, the form's column gutter (10 px in the docked panel,
/// 14 px elsewhere), then what it does in body text. The two share a
/// baseline: the line with the higher baseline in its box is moved down by
/// the difference. The description takes the rest of the content width and
/// word-wraps inside it, so its wrapped lines start under its first
/// character. An undeclared gesture has no row.
pub(super) fn dial_gesture_rows<'a>(
    triggers: &'a myxstream_ipc::dto::plugin::catalog::BuiltinTriggers,
    ctx: &ViewCtx<'a>,
    panel: bool,
) -> Vec<Element<'a, Message>> {
    let declared = [
        ("rotate", "Turn", triggers.rotate.as_ref()),
        ("push", "Press", triggers.push.as_ref()),
        ("touch", "Touch", triggers.touch.as_ref()),
        ("longTouch", "Long touch", triggers.long_touch.as_ref()),
    ]
    .into_iter()
    .filter_map(|(gesture, name, line)| line.map(|line| (gesture, name, line)))
    .collect::<Vec<_>>();
    let column = declared
        .iter()
        .map(|(_, name, _)| OmSectionLabel::line_width(name, ctx.skin))
        .fold(0.0_f32, f32::max);
    declared
        .into_iter()
        .map(|(gesture, name, line)| {
            let name = OmSectionLabel::new(name, ctx.skin)
                .width(Length::Fixed(column))
                .object_name(format!("dialTrigger_{gesture}"));
            let line = OmText::new(line.as_str(), ctx.skin)
                .wrap(Wrap::Word)
                .width(Length::Fill)
                .object_name(format!("dialTriggerText_{gesture}"));
            let shift = line.baseline() - name.baseline();
            row![
                column![Space::new().height(shift.max(0.0)), name],
                column![Space::new().height((-shift).max(0.0)), line].width(Length::Fill),
            ]
            .spacing(column_gutter(ctx.skin, panel))
            .width(Length::Fill)
            .into()
        })
        .collect()
}

pub(super) fn same_parent_control(a: &EditorSelection, b: &EditorSelection) -> bool {
    a.device == b.device && a.profile == b.profile && a.page == b.page && a.slot == b.slot
}
