//! One renderer per `FieldType`, each composed of the Om primitives.

use std::path::Path;

use iced::widget::{Space, column, row};
use iced::{Color, Element, Length};
use myxstream_actions::presentation::format_timer_duration;
use myxstream_actions::schema::{Field, FieldType, TextCommit};
use myxstream_core::skin::{IconRef, IconSet};
use serde_json::Value;

use super::FieldContext;
use super::state::{FieldMsg, MenuPart, MenuTarget, PickKind};
use super::value::{
    display_number, draft_field_text, is_hex_colour, number_of, option_string, select_choices,
    stored_number, target_choices, target_string,
};
use crate::focus::FocusId;
use crate::icons::{IconProvider, sound_mask};
use crate::om::{
    ButtonVariant, NumberRules, OmButton, OmCheckbox, OmChip, OmNumberField, OmSelect, OmTabs,
    OmTextInput, SelectOption, TabItem, TabsVariant, XTextAreaField,
};
use crate::pickers::colour::{HEX_ROW_GAP, HEX_WIDTH, PREVIEW};
use crate::pickers::hotkey::{HotkeyEvent, XHotkeyField};
use crate::semantics::{Role, SemanticWidget, Semantics};
use crate::style::ChipKind;
use crate::text::{OmSectionLabel, OmText, TextRole, Wrap};

// The Mute-reference field structure is frozen
// form layout: its spacings are cited constants, the look is the
// primitives'. The `color` field reuses the colour picker's hex row
// (`HEX_WIDTH`, `HEX_ROW_GAP`, the `PREVIEW` swatch box).

/// The field column's spacing: label row, control, helper line
/// a path's Choose button is the next row of the same column.
const FIELD_SPACING: f32 = 5.0;
/// The sound row's gap.
const SOUND_ROW_GAP: f32 = 8.0;

/// `field.id`: `setting:<key>`, or `setting:_<index>` for a keyless row.
pub(super) fn field_id(field: &Field, index: usize) -> String {
    field.key.as_deref().map_or_else(
        || format!("setting:_{index}"),
        |key| format!("setting:{key}"),
    )
}

/// The key a keyless row's messages and focus use.
pub(super) fn field_key(field: &Field, index: usize) -> String {
    field
        .key
        .as_deref()
        .map_or_else(|| format!("_{index}"), str::to_owned)
}

fn is_focused(ctx: &FieldContext<'_>, id: &FocusId) -> bool {
    ctx.focused.as_ref() == Some(id)
}

fn path_chooser<'a>(field: &Field, ctx: &FieldContext<'a>, key: &str) -> Element<'a, FieldMsg> {
    let kind = PickKind::from_route(field.route.as_deref());
    let file_kind = if kind == PickKind::FileOrFolder {
        PickKind::File
    } else {
        kind
    };
    let choose_id = ctx.focus_part(key, "choose");
    let choose_file = OmButton::new(file_kind.label(), ctx.skin)
        .variant(ButtonVariant::Outline)
        .app(ctx.editor_form)
        .compact(!ctx.editor_form)
        .enabled_action(ctx.enabled)
        .object_name("inspectorAction_chooseFile")
        // clone: the focus identity is both reported and compared.
        .focus(choose_id.clone(), is_focused(ctx, &choose_id))
        .ring_visible(ctx.ring_visible)
        .on_press(FieldMsg::PickFile(key.to_owned(), file_kind));
    if kind != PickKind::FileOrFolder {
        return choose_file.into();
    }
    let folder_id = ctx.focus_part(key, "choose-folder");
    let choose_folder = OmButton::new(PickKind::Folder.label(), ctx.skin)
        .variant(ButtonVariant::Outline)
        .app(ctx.editor_form)
        .compact(!ctx.editor_form)
        .enabled_action(ctx.enabled)
        .object_name("inspectorAction_chooseFolder")
        // clone: the focus identity is both reported and compared.
        .focus(folder_id.clone(), is_focused(ctx, &folder_id))
        .ring_visible(ctx.ring_visible)
        .on_press(FieldMsg::PickFile(key.to_owned(), PickKind::Folder));
    row![choose_file, choose_folder]
        .spacing(FIELD_SPACING)
        .into()
}

fn lines_error(field: &Field, text: &str) -> String {
    let mut non_empty = 0;
    let mut overlong = false;
    let mut has_control = false;
    for line in text.split('\n').filter(|line| !line.is_empty()) {
        non_empty += 1;
        overlong |= line.chars().count() > field.max_length;
        has_control |= line.chars().any(|character| character < ' ');
    }
    if let Some(maximum) = field.max_items.filter(|maximum| non_empty > *maximum) {
        return format!("Use at most {maximum} non-empty lines.");
    }
    if overlong {
        return format!(
            "Each line can have at most {} characters.",
            field.max_length
        );
    }
    if has_control {
        return "Arguments cannot contain control characters.".to_owned();
    }
    String::new()
}

/// One `XInspectorField`: label row, control, helper line.
#[expect(
    clippy::too_many_lines,
    reason = "one schema field keeps its label, control, notes and transient preset target together"
)]
pub(super) fn field<'a>(
    field: &'a Field,
    value: &'a Value,
    ctx: &FieldContext<'a>,
    section: &str,
    index: usize,
) -> Element<'a, FieldMsg> {
    let skin = ctx.skin;
    let roles = skin.roles();
    let id = field_id(field, index);
    let key = field_key(field, index);
    // `OmSectionLabel { visible: kind !== "toggle" && … !== "action" }`; a
    // helper or read-only row with no label shows none.
    let label_row = match field.kind {
        FieldType::Checkbox | FieldType::Button => false,
        FieldType::Helper | FieldType::Readonly => !field.label.is_empty(),
        _ => true,
    };
    let mut parts: Vec<Element<'a, FieldMsg>> = Vec::new();
    if field.kind == FieldType::Presets && !field.targets.is_empty() {
        parts.push(
            OmSectionLabel::new("Fill", skin)
                .caption()
                .object_name(format!("inspectorPresetTargetLabel_{id}"))
                .into(),
        );
        let current = ctx
            .state
            .preset_target(field)
            .unwrap_or_default()
            .to_owned();
        parts.push(select(
            ctx,
            &key,
            MenuPart::PresetTarget,
            field
                .targets
                .iter()
                .map(|target| SelectOption::new(target.key.as_str(), target.label.as_str())),
            current,
            "",
            format!("inspectorPresetTarget_{id}"),
            "Fill".to_owned(),
            None,
        ));
        // The target and preset are two labelled rows. The zero-height
        // child turns the surrounding pair of 4 px label gaps into the
        // editor's 8 px row gap without changing note/helper spacing.
        parts.push(Space::new().height(Length::Fixed(0.0)).into());
    }
    if label_row {
        parts.push(if ctx.editor_form || ctx.zone.is_some() {
            OmSectionLabel::new(field.label.as_str(), skin)
                .caption()
                .object_name(format!("inspectorLabel_{id}"))
                .into()
        } else {
            OmSectionLabel::new(field.label.as_str(), skin).into()
        });
    }
    parts.push(control(field, value, ctx, &id, &key));
    if let Some(error) = ctx.state.notes().get(&key).filter(|note| !note.is_empty()) {
        parts.push(
            OmText::new(error, skin)
                .role(TextRole::BodySmall)
                .color(roles.text_secondary)
                .wrap(Wrap::Word)
                .width(Length::Fill)
                .object_name(format!("inspectorNote_{id}"))
                .into(),
        );
    }
    if field.duration_format
        && let Some(seconds) = value.as_u64().filter(|seconds| *seconds >= 60)
    {
        parts.push(
            OmText::new(format_timer_duration(seconds), skin)
                .role(TextRole::BodySmall)
                .color(roles.text_secondary)
                .width(Length::Fill)
                .object_name(format!("inspectorDuration_{id}"))
                .into(),
        );
    }
    // `helper` rows carry their text as the value, not as a helper line.
    let helper = match field.kind {
        FieldType::Helper => None,
        _ => field.helper.as_deref().filter(|text| !text.is_empty()),
    };
    if let Some(helper) = helper {
        parts.push(
            OmText::new(helper, skin)
                .role(TextRole::BodySmall)
                .color(roles.text_secondary)
                .wrap(Wrap::Word)
                .width(Length::Fill)
                .object_name(format!("inspectorHelper_{id}"))
                .into(),
        );
    }
    let mut semantics = Semantics::new("XInspectorField", Role::Group);
    semantics.object_name = Some(format!("inspectorField_{section}_{id}"));
    semantics.name = Some(if field.label.is_empty() {
        id
    } else {
        // clone: the result owns its own copy of the borrowed text or value.
        field.label.clone()
    });
    SemanticWidget::new(
        semantics,
        iced::widget::Column::with_children(parts)
            .spacing(if ctx.editor_form {
                skin.style().fields_layout(skin).editor_label_gap
            } else {
                FIELD_SPACING
            })
            .width(Length::Fill),
    )
    .into()
}

#[expect(
    clippy::too_many_lines,
    reason = "the registry: one arm per schema field type, in one place"
)]
fn control<'a>(
    field: &'a Field,
    value: &'a Value,
    ctx: &FieldContext<'a>,
    id: &str,
    key: &str,
) -> Element<'a, FieldMsg> {
    let skin = ctx.skin;
    let roles = skin.roles();
    let name = if field.label.is_empty() {
        id.to_owned()
    } else {
        // clone: the result owns its own copy of the borrowed text or value.
        field.label.clone()
    };
    let focus = ctx.focus_id(key);
    let focused = is_focused(ctx, &focus);
    match field.kind {
        FieldType::Text | FieldType::Path if field.commit == TextCommit::Draft => {
            draft_field(field, value, ctx, id, key, name)
        }
        FieldType::Text | FieldType::Path => {
            let owned = key.to_owned();
            let accept_key = key.to_owned();
            let text = ctx
                .state
                .draft(key)
                .unwrap_or_else(|| value.as_str().unwrap_or(""));
            let candidate = if field.kind == FieldType::Path {
                text.trim()
            } else {
                text
            };
            let refusal = field.text_refusal(candidate);
            let mut input = OmTextInput::new(text, skin)
                .app(ctx.editor_form)
                .placeholder(field.placeholder.as_deref().unwrap_or(""))
                .width(Length::Fill)
                .enabled_action(ctx.enabled)
                .accessible_name(name)
                .object_name(format!("inspectorText_{id}"))
                // clone: the focus identity is reported, compared and published.
                .focus(focus.clone(), focused)
                .ring_visible(ctx.ring_visible)
                .on_focus(FieldMsg::Focus(focus))
                .on_edit(move |text| {
                    // clone: each edit message names the field.
                    FieldMsg::Draft(owned.clone(), text)
                })
                // clone: each accepted message names the field.
                .on_accept(move |text| FieldMsg::Accept(accept_key.clone(), text));
            if let Some(error) = ctx.state.validation_error(key) {
                input = input.invalid(true, error);
            } else if let Some(error) = refusal {
                input = input.invalid(true, error.sentence);
            }
            if field.kind == FieldType::Path
                && ctx.surface != myxstream_actions::schema::Surface::Parent
            {
                column![Element::from(input), path_chooser(field, ctx, key)]
                    .spacing(FIELD_SPACING)
                    .into()
            } else {
                input.into()
            }
        }
        FieldType::Textarea | FieldType::Lines => match ctx.state.editor(key) {
            Some(content) => {
                let action_key = key.to_owned();
                // The textarea displays the effective schema bound, whether
                // declared or defaulted. Lines has per-line limits.
                let counter = field.kind == FieldType::Textarea;
                let error_text = if let Some(error) = ctx.state.validation_error(key) {
                    error.to_owned()
                } else if field.kind == FieldType::Lines {
                    lines_error(field, &content.text())
                } else {
                    ctx.state.editor_error(key).unwrap_or("").to_owned()
                };
                let mut area = XTextAreaField::new(content, skin)
                    .counter(counter)
                    .placeholder(field.placeholder.as_deref().unwrap_or(""))
                    .limit(field.max_length)
                    // clone: the field and its outer semantics both own the error text.
                    .invalid(!error_text.is_empty(), error_text.clone())
                    .enabled_action(ctx.enabled)
                    .accessible_name(name)
                    // clone: the focus identity is reported, compared and published.
                    .focus(focus.clone(), focused)
                    .on_focus(FieldMsg::Focus(focus))
                    // clone: each action message names the field.
                    .on_action(move |action| FieldMsg::Editor(action_key.clone(), action));
                let done_key = key.to_owned();
                // The commit carries no view-time text: the state commits
                // its editor's own content.
                // clone: each focus loss names the field.
                area = area.on_commit(move |_| FieldMsg::EditorDone(done_key.clone()));
                SemanticWidget::new(
                    {
                        let mut semantics = Semantics::new("Item", Role::Group);
                        semantics.object_name = Some(format!("inspectorTextArea_{id}"));
                        semantics.description = (!error_text.is_empty()).then_some(error_text);
                        semantics
                    },
                    area,
                )
                .into()
            }
            // `FieldState::sync` creates the editor; until then the stored
            // text shows read-only.
            None => OmText::new(
                match field.kind {
                    FieldType::Lines => super::value::lines_text(value),
                    _ => value.as_str().unwrap_or("").to_owned(),
                },
                skin,
            )
            .wrap(Wrap::Word)
            .width(Length::Fill)
            .into(),
        },
        FieldType::Int | FieldType::Number | FieldType::Slider => {
            let factor = super::value::scale(field);
            let bound = |number: Option<&serde_json::Number>, fallback: f64| {
                number
                    .and_then(serde_json::Number::as_f64)
                    .map_or(fallback, |bound| display_number(field, bound))
            };
            let step = field
                .step
                .as_ref()
                .and_then(serde_json::Number::as_f64)
                .map_or(factor, |step| step * factor);
            let number_rules = NumberRules {
                minimum: bound(field.minimum.as_ref(), f64::NEG_INFINITY),
                maximum: bound(field.maximum.as_ref(), f64::INFINITY),
                step,
                decimals: super::value::is_integral(field).then_some(0),
            };
            let owned = key.to_owned();
            OmNumberField::new(display_number(field, number_of(value)), skin)
                .app(ctx.editor_form)
                .rules(number_rules)
                .suffix(field.suffix.as_deref().unwrap_or(""))
                .width(Length::Fill)
                .enabled_action(ctx.enabled)
                .accessible_name(name)
                .object_name(format!("inspectorNumber_{id}"))
                // clone: the focus identity is reported, compared and published.
                .focus(focus.clone(), focused)
                .ring_visible(ctx.ring_visible)
                .on_focus(FieldMsg::Focus(focus))
                .on_change(move |display| match stored_number(field, display) {
                    // clone: each change message names the field.
                    Some(stored) => FieldMsg::Set(owned.clone(), stored),
                    // clone: each change message names the field.
                    None => FieldMsg::Commit(owned.clone()),
                })
                .into()
        }
        FieldType::Select | FieldType::Presets | FieldType::Target => {
            let choices = if field.kind == FieldType::Target {
                target_choices(field, ctx.sources)
            } else if field.kind == FieldType::Presets {
                super::value::source_choices(
                    field.source.as_deref().unwrap_or("hotkeyPresets"),
                    ctx.sources,
                )
            } else {
                select_choices(field, ctx.surface, ctx.sources, Some(value))
            };
            let current = match field.kind {
                // A presets select always reads its placeholder.
                FieldType::Presets => String::new(),
                FieldType::Target => target_string(value).unwrap_or_default(),
                _ if value.is_null() => String::new(),
                _ => option_string(value),
            };
            select(
                ctx,
                key,
                MenuPart::Options,
                choices
                    .into_iter()
                    .map(|choice| SelectOption::new(choice.value, choice.label)),
                current,
                field.placeholder.as_deref().unwrap_or("Choose…"),
                format!("inspectorSelect_{id}"),
                name,
                super::role_colour(field, value, ctx.sources),
            )
        }
        FieldType::Radio => {
            let owned = key.to_owned();
            let items: Vec<TabItem<'a>> = field
                .options_for(ctx.surface, Some(value))
                .into_iter()
                .map(|option| {
                    TabItem::new(
                        option_string(&option.value),
                        option.display_label(ctx.sources.neutral_palette),
                    )
                })
                .collect();
            OmTabs::new(items, option_string(value), skin)
                .variant(TabsVariant::Joined)
                .app(ctx.editor_form)
                .object_name(format!("inspectorChoice_{id}"))
                .focus(focus, focused)
                .ring_visible(ctx.ring_visible)
                .on_activate(move |chosen| {
                    // clone: each choice names the field.
                    FieldMsg::Set(owned.clone(), super::value::typed_option(field, &chosen))
                })
                .into()
        }
        FieldType::Checkbox => {
            let owned = key.to_owned();
            OmCheckbox::new(field.label.as_str(), skin)
                .checked(value.as_bool() == Some(true))
                .enabled_action(ctx.enabled)
                .accessible_name(name)
                .object_name(format!("inspectorToggle_{id}"))
                .focus(focus, focused)
                .ring_visible(ctx.ring_visible)
                // clone: each toggle names the field.
                .on_toggle(move |checked| FieldMsg::Set(owned.clone(), Value::Bool(checked)))
                .into()
        }
        FieldType::Hotkey => {
            let owned = key.to_owned();
            let recording = ctx
                .state
                .recording()
                .and_then(|(recording, session)| (recording == key).then_some(session));
            XHotkeyField::new(field.key.as_deref().unwrap_or(""), value, skin)
                .app(ctx.editor_form)
                .display(
                    ctx.sources
                        .hotkey_display
                        .get(key)
                        .map_or("", String::as_str),
                )
                .accessible_name(name)
                .enabled_action(ctx.enabled)
                .recording(recording)
                .focused(ctx.focused.as_ref(), ctx.ring_visible)
                .keys_open(ctx.state.menu_open(key, MenuPart::HotkeyKeys))
                .into_element()
                .map(move |event| {
                    // clone: each hotkey event names the field.
                    let key = owned.clone();
                    match event {
                        HotkeyEvent::Record => FieldMsg::Record(key),
                        HotkeyEvent::Clear => FieldMsg::Set(key, Value::Null),
                        HotkeyEvent::Modifier(modifier, on) => {
                            FieldMsg::HotkeyModifier(key, modifier, on)
                        }
                        HotkeyEvent::OpenKeys(anchor) => FieldMsg::MenuOpen(
                            MenuTarget {
                                key,
                                part: MenuPart::HotkeyKeys,
                            },
                            anchor,
                        ),
                        HotkeyEvent::CloseKeys => FieldMsg::MenuClose,
                        HotkeyEvent::Focus(id) => FieldMsg::Focus(id),
                        HotkeyEvent::Recorded(value) => FieldMsg::Recorded(key, value),
                    }
                })
        }
        FieldType::Timezones | FieldType::Color => draft_field(field, value, ctx, id, key, name),
        FieldType::Sound => {
            let file_key = field.file_key.as_deref().unwrap_or("file");
            let file = ctx
                .settings
                .and_then(|settings| settings.get(file_key))
                .and_then(Value::as_str);
            let sound = value.as_str();
            let label = sound
                .and_then(|sound| {
                    field.options.iter().find_map(|option| {
                        (option.value.as_str() == Some(sound)).then_some(option.label.as_str())
                    })
                })
                .or_else(|| {
                    file.and_then(|path| Path::new(path).file_name())
                        .and_then(|name| name.to_str())
                })
                .unwrap_or("No sound selected");
            let glyph = sound.unwrap_or("note");
            let handle = ctx.state.icons().svg(&IconRef {
                set: IconSet::Glyph,
                id: glyph.to_owned(),
                tint: ctx.tokens.design.text_body,
            });
            let choose_focus = ctx.focus_part(key, "choose");
            let choose = OmButton::new("Choose sound…", skin)
                .variant(ButtonVariant::Outline)
                .app(ctx.editor_form)
                .compact(!ctx.editor_form)
                .enabled_action(ctx.enabled)
                .object_name("inspectorAction_chooseSound")
                // clone: the button stores focus while the comparison borrows it.
                .focus(choose_focus.clone(), is_focused(ctx, &choose_focus))
                .ring_visible(ctx.ring_visible)
                .on_press(FieldMsg::OpenSound(
                    key.to_owned(),
                    file_key.to_owned(),
                    field
                        .options
                        .iter()
                        .filter_map(|option| {
                            option
                                .value
                                .as_str()
                                // clone: the picker owns labels independently of the schema.
                                .map(|value| (value.to_owned(), option.label.clone()))
                        })
                        .collect(),
                ));
            column![
                row![
                    sound_mask(handle, ctx.tokens.design.text_body)
                        .width(Length::Fixed(24.0))
                        .height(Length::Fixed(24.0)),
                    OmText::new(label, skin).width(Length::Fill)
                ]
                .spacing(SOUND_ROW_GAP)
                .align_y(iced::Alignment::Center),
                choose
            ]
            .spacing(FIELD_SPACING)
            .into()
        }
        FieldType::Helper | FieldType::Readonly => {
            let text = field
                .text
                .as_deref()
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    (field.kind == FieldType::Helper)
                        .then(|| field.helper.as_deref().unwrap_or("").to_owned())
                })
                // `field.text || value || ""`: no text and no value is blank,
                // never "null".
                .unwrap_or_else(|| {
                    if value.is_null() {
                        String::new()
                    } else {
                        option_string(value)
                    }
                });
            let text = OmText::new(text, skin).color(roles.text_secondary);
            let text = if field.kind == FieldType::Helper {
                text.role(TextRole::BodySmall)
            } else {
                text
            };
            text.wrap(Wrap::Word)
                .width(Length::Fill)
                .object_name(format!("inspectorReadonly_{id}"))
                .into()
        }
        FieldType::Button => {
            let route = field
                .route
                .as_deref()
                .filter(|route| !route.is_empty())
                .unwrap_or(id)
                .to_owned();
            let label = if field.label.is_empty() {
                "Open"
            } else {
                field.label.as_str()
            };
            OmButton::new(label, skin)
                .variant(ButtonVariant::Outline)
                .app(ctx.editor_form)
                .compact(!ctx.editor_form)
                .enabled_action(ctx.enabled)
                .object_name(format!("inspectorAction_{id}"))
                .focus(focus, focused)
                .ring_visible(ctx.ring_visible)
                .on_press(FieldMsg::OpenRoute(route))
                .into()
        }
    }
}

/// The focus id of the select trigger that opens `part` of field `key`;
/// its popup keys its rows on it (`OmMenu::owner`).
pub(super) fn select_focus(ctx: &FieldContext<'_>, key: &str, part: MenuPart) -> FocusId {
    match part {
        MenuPart::Options => ctx.focus_id(key),
        MenuPart::PresetTarget => ctx.focus_part(key, "target"),
        MenuPart::HotkeyKeys => ctx.focus_part(key, "keys"),
    }
}

/// A select trigger whose menu the app's overlay stack shows
/// ([`super::menu`]).
#[expect(
    clippy::too_many_arguments,
    reason = "one select's identity, choices, value and copy"
)]
fn select<'a>(
    ctx: &FieldContext<'a>,
    key: &str,
    part: MenuPart,
    options: impl IntoIterator<Item = SelectOption<'a>>,
    current: String,
    placeholder: &'a str,
    object_name: String,
    name: String,
    colour_chip: Option<Color>,
) -> Element<'a, FieldMsg> {
    let focus = select_focus(ctx, key, part);
    let target = MenuTarget {
        key: key.to_owned(),
        part,
    };
    OmSelect::new(options, current, ctx.skin)
        .placeholder(placeholder)
        .colour_chip(colour_chip)
        .width(Length::Fill)
        .app(ctx.editor_form)
        .open(ctx.state.menu_open(key, part))
        .enabled_action(ctx.enabled)
        .accessible_name(name)
        .object_name(object_name)
        // clone: the focus identity is reported, compared and published.
        .focus(focus.clone(), is_focused(ctx, &focus))
        .ring_visible(ctx.ring_visible)
        .on_focus(FieldMsg::Focus(focus))
        // clone: each open message names the menu.
        .on_open(move |anchor| FieldMsg::MenuOpen(target.clone(), anchor))
        .on_close(FieldMsg::MenuClose)
        .into()
}

/// A declared draft `text`/`path`, `timezones` (I-15), or `color`: each
/// commits on Return or focus loss and never while typing.
fn draft_field<'a>(
    field: &'a Field,
    value: &'a Value,
    ctx: &FieldContext<'a>,
    id: &str,
    key: &str,
    name: String,
) -> Element<'a, FieldMsg> {
    let skin = ctx.skin;
    let roles = skin.roles();
    let focus = ctx.focus_id(key);
    let text = ctx
        .state
        .draft(key)
        .map_or_else(|| draft_field_text(field.kind, value), str::to_owned);
    let colour_invalid =
        field.kind == FieldType::Color && !text.is_empty() && !is_hex_colour(text.trim());
    let text_refusal = matches!(field.kind, FieldType::Text | FieldType::Path)
        .then(|| {
            field.text_refusal(if field.kind == FieldType::Path {
                text.trim()
            } else {
                &text
            })
        })
        .flatten();
    let edit_key = key.to_owned();
    let accept_key = key.to_owned();
    let finish_key = key.to_owned();
    let mut input =
        OmTextInput::new(text, skin)
            .app(ctx.editor_form)
            .placeholder(field.placeholder.as_deref().unwrap_or(
                if field.kind == FieldType::Color {
                    "#RRGGBB"
                } else {
                    ""
                },
            ))
            .width(if field.kind == FieldType::Color {
                Length::Fixed(HEX_WIDTH)
            } else {
                Length::Fill
            })
            .enabled_action(ctx.enabled)
            .accessible_name(name)
            .object_name(format!("inspectorText_{id}"))
            // clone: the focus identity is reported, compared and published.
            .focus(focus.clone(), is_focused(ctx, &focus))
            .ring_visible(ctx.ring_visible)
            .on_focus(FieldMsg::Focus(focus))
            // clone: each draft message names the field.
            .on_edit(move |text| FieldMsg::Draft(edit_key.clone(), text))
            // clone: each accepted message names the field.
            .on_accept(move |text| FieldMsg::DraftDone(accept_key.clone(), text))
            // clone: each focus loss names the field.
            .on_editing_finished(move |text| FieldMsg::DraftDone(finish_key.clone(), text));
    if let Some(error) = ctx.state.validation_error(key) {
        input = input.invalid(true, error);
    } else if colour_invalid {
        input = input.invalid(true, "Use #RRGGBB.");
    } else if let Some(error) = text_refusal {
        input = input.invalid(true, error.sentence);
    }
    if field.kind == FieldType::Path && ctx.surface != myxstream_actions::schema::Surface::Parent {
        return column![Element::from(input), path_chooser(field, ctx, key)]
            .spacing(FIELD_SPACING)
            .into();
    }
    if field.kind != FieldType::Color {
        return input.into();
    }
    let swatch =
        crate::pickers::hex_colour(value.as_str().unwrap_or("")).unwrap_or(roles.bg_deeper);
    row![
        input,
        OmChip::new(
            Space::new().width(PREVIEW).height(PREVIEW),
            ChipKind::Swatch(swatch),
            skin
        ),
    ]
    .spacing(HEX_ROW_GAP)
    .align_y(iced::Alignment::Center)
    .into()
}
