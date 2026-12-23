//! The L3 action-settings projection used by the control editor.
//!
//! This module deliberately contains no action identities: the catalogue's
//! schema is the only dispatch input.

use iced::{Element, Rectangle};
use myxstream_actions::schema::{
    Field, FieldTab, FieldType, FieldZone, Schema, Surface, validate_form,
};
use myxstream_actions::{Controller, Settings};
use myxstream_widgets::fields::{
    self, FieldContext, FieldMsg, FieldSources, FieldState, MenuPart, MenuTarget, PickKind,
};
use myxstream_widgets::focus::FocusId;
use myxstream_widgets::pickers::hotkey::Modifier;
use myxstream_widgets::theme::Skin;

/// Statically default-filled settings for rendering and `visibleWhen`
/// evaluation. Stored values win over schema defaults. Conditional effective
/// defaults remain a render-only projection and are never persisted here.
#[must_use]
pub fn canonical(schema: &Schema, controller: Controller, stored: &Settings) -> Settings {
    let mut settings = schema.defaults(controller);
    // clone: canonical settings must own persisted values independently of the model snapshot.
    settings.extend(stored.clone());
    settings
}

/// The shared validation gate applied before every live write.
///
/// # Errors
///
/// Returns the schema validator's error for an unknown, missing, or invalid
/// stored value.
pub fn validate(
    schema: &Schema,
    controller: Controller,
    stored: &Settings,
) -> Result<Settings, myxstream_actions::Error> {
    validate_form(schema, controller, stored)
}

/// Render the schema registry on the editor surface: the fields of one
/// editor tab (`tab`), or every field where the editor has no tabs.
#[must_use]
#[expect(
    clippy::too_many_arguments,
    reason = "the field registry context is explicit"
)]
pub fn view<'a>(
    schema: &'a Schema,
    settings: &'a Settings,
    controller: Controller,
    sources: &'a FieldSources,
    state: &'a FieldState,
    skin: &'a Skin,
    focused: Option<&FocusId>,
    ring_visible: bool,
    enabled: bool,
    width: f32,
    dense: bool,
    tab: Option<FieldTab>,
) -> Element<'a, FieldMsg> {
    view_on_surface(
        schema,
        settings,
        controller,
        Surface::Editor,
        sources,
        state,
        skin,
        focused,
        ring_visible,
        enabled,
        width,
        dense,
        tab,
        None,
    )
}

/// Render Action-tab fields in the same shared frame used by Appearance.
/// Schema `group` headings win; fields without a group share one
/// **Settings** frame.
#[must_use]
#[expect(
    clippy::too_many_arguments,
    reason = "the field registry context is explicit"
)]
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "the flags describe independent editor and nesting presentation states"
)]
pub fn view_action<'a>(
    schema: &'a Schema,
    settings: &'a Settings,
    controller: Controller,
    sources: &'a FieldSources,
    state: &'a FieldState,
    skin: &'a Skin,
    focused: Option<&FocusId>,
    ring_visible: bool,
    enabled: bool,
    width: f32,
    dense: bool,
    action_name: &str,
    first_section: bool,
) -> Element<'a, FieldMsg> {
    let ctx = FieldContext::new(skin, sources, state)
        .settings(settings)
        .controller(controller)
        .surface(Surface::Editor)
        .focus_prefix(focus_prefix(Surface::Editor))
        .focused(focused, ring_visible)
        .enabled(enabled)
        .width(width)
        .dense(dense)
        .editor_form(true)
        .tab(Some(FieldTab::Action));
    if first_section {
        fields::framed_form(schema, settings, &ctx, action_name)
    } else {
        fields::framed_form_after(schema, settings, &ctx, action_name)
    }
}

/// Render one framed Appearance zone. Fields without `zone` join only the
/// controller's default zone, selected by `include_unzoned`.
#[must_use]
#[expect(
    clippy::too_many_arguments,
    clippy::fn_params_excessive_bools,
    reason = "the explicit field registry context and zone fallback policy mirror view()"
)]
pub fn view_zone<'a>(
    schema: &'a Schema,
    settings: &'a Settings,
    controller: Controller,
    sources: &'a FieldSources,
    state: &'a FieldState,
    skin: &'a Skin,
    focused: Option<&FocusId>,
    ring_visible: bool,
    enabled: bool,
    width: f32,
    dense: bool,
    zone: FieldZone,
    include_unzoned: bool,
    image_owns_ground: bool,
) -> Element<'a, FieldMsg> {
    view_on_surface(
        schema,
        settings,
        controller,
        Surface::Editor,
        sources,
        state,
        skin,
        focused,
        ring_visible,
        enabled,
        width,
        dense,
        Some(FieldTab::Appearance),
        Some((zone, include_unzoned, image_owns_ground)),
    )
}

/// Whether one editor tab has a field to render (`tab`).
#[must_use]
pub fn shows_tab(
    schema: &Schema,
    settings: &Settings,
    controller: Controller,
    tab: FieldTab,
) -> bool {
    schema
        .fields_for(controller, Surface::Editor)
        .into_iter()
        .any(|field| field.tab == tab && field.is_visible(settings))
}

/// Whether one Appearance zone has a visible schema field.
#[must_use]
pub fn shows_zone(
    schema: &Schema,
    settings: &Settings,
    controller: Controller,
    zone: FieldZone,
    include_unzoned: bool,
    image_owns_ground: bool,
) -> bool {
    schema
        .fields_for(controller, Surface::Editor)
        .into_iter()
        .any(|field| {
            field.tab == FieldTab::Appearance
                && field.is_visible(settings)
                && (!image_owns_ground || !field.hide_with_image)
                && (field.zone == Some(zone) || include_unzoned && field.zone.is_none())
        })
}

/// Render a selected container child's schema fields.
#[must_use]
#[expect(
    clippy::too_many_arguments,
    reason = "the field registry context is explicit"
)]
pub fn child_view<'a>(
    schema: &'a Schema,
    settings: &'a Settings,
    controller: Controller,
    sources: &'a FieldSources,
    state: &'a FieldState,
    skin: &'a Skin,
    focused: Option<&FocusId>,
    ring_visible: bool,
    enabled: bool,
    width: f32,
) -> Element<'a, FieldMsg> {
    view_on_surface(
        schema,
        settings,
        controller,
        Surface::Child,
        sources,
        state,
        skin,
        focused,
        ring_visible,
        enabled,
        width,
        true,
        None,
        None,
    )
}

/// Whether one child tab has a visible field.
#[must_use]
pub fn child_shows_tab(
    schema: &Schema,
    settings: &Settings,
    controller: Controller,
    tab: FieldTab,
) -> bool {
    schema
        .fields_for(controller, Surface::Child)
        .into_iter()
        .any(|field| field.tab == tab && field.is_visible(settings))
}

/// Whether one child Appearance zone has a visible field.
#[must_use]
pub fn child_shows_zone(
    schema: &Schema,
    settings: &Settings,
    controller: Controller,
    zone: FieldZone,
    include_unzoned: bool,
) -> bool {
    schema
        .fields_for(controller, Surface::Child)
        .into_iter()
        .any(|field| {
            field.tab == FieldTab::Appearance
                && field.is_visible(settings)
                && (field.zone == Some(zone) || include_unzoned && field.zone.is_none())
        })
}

/// Render one child Appearance zone.
#[must_use]
#[expect(
    clippy::too_many_arguments,
    reason = "the field registry context is explicit"
)]
pub fn child_zone_view<'a>(
    schema: &'a Schema,
    settings: &'a Settings,
    controller: Controller,
    sources: &'a FieldSources,
    state: &'a FieldState,
    skin: &'a Skin,
    focused: Option<&FocusId>,
    ring_visible: bool,
    enabled: bool,
    width: f32,
    zone: FieldZone,
    include_unzoned: bool,
) -> Element<'a, FieldMsg> {
    view_on_surface(
        schema,
        settings,
        controller,
        Surface::Child,
        sources,
        state,
        skin,
        focused,
        ring_visible,
        enabled,
        width,
        false,
        Some(FieldTab::Appearance),
        Some((zone, include_unzoned, false)),
    )
}

/// Render child Action fields in schema-owned frames.
#[must_use]
#[expect(
    clippy::too_many_arguments,
    reason = "the field registry context is explicit"
)]
pub fn child_action_view<'a>(
    schema: &'a Schema,
    settings: &'a Settings,
    controller: Controller,
    sources: &'a FieldSources,
    state: &'a FieldState,
    skin: &'a Skin,
    focused: Option<&FocusId>,
    ring_visible: bool,
    enabled: bool,
    width: f32,
    framed: bool,
) -> Element<'a, FieldMsg> {
    let ctx = FieldContext::new(skin, sources, state)
        .settings(settings)
        .controller(controller)
        .surface(Surface::Child)
        .focus_prefix(focus_prefix(Surface::Child))
        .focused(focused, ring_visible)
        .enabled(enabled)
        .width(width)
        .editor_form(true)
        .tab(Some(FieldTab::Action));
    if framed {
        fields::framed_form(schema, settings, &ctx, "Settings")
    } else {
        fields::form(schema, settings, &ctx)
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the field registry context is explicit"
)]
fn view_on_surface<'a>(
    schema: &'a Schema,
    settings: &'a Settings,
    controller: Controller,
    surface: Surface,
    sources: &'a FieldSources,
    state: &'a FieldState,
    skin: &'a Skin,
    focused: Option<&FocusId>,
    ring_visible: bool,
    enabled: bool,
    width: f32,
    dense: bool,
    tab: Option<FieldTab>,
    zone: Option<(FieldZone, bool, bool)>,
) -> Element<'a, FieldMsg> {
    let ctx = FieldContext::new(skin, sources, state)
        .settings(settings)
        .controller(controller)
        .surface(surface)
        .focus_prefix(focus_prefix(surface))
        .focused(focused, ring_visible)
        .enabled(enabled)
        .width(width)
        .dense(dense)
        .editor_form(matches!(surface, Surface::Editor | Surface::Child))
        .tab(tab);
    let ctx = match zone {
        Some((zone, include_unzoned, image_owns_ground)) => ctx
            .zone(zone, include_unzoned)
            .image_owns_ground(image_owns_ground),
        None => ctx,
    };
    fields::form(schema, settings, &ctx)
}

/// Render an open schema-field select through the root overlay stack.
#[must_use]
#[expect(
    clippy::too_many_arguments,
    reason = "the field registry context is explicit"
)]
pub fn menu<'a>(
    schema: &'a Schema,
    settings: &'a Settings,
    controller: Controller,
    surface: Surface,
    sources: &'a FieldSources,
    state: &'a FieldState,
    skin: &'a Skin,
    available: Rectangle,
) -> Option<Element<'a, FieldMsg>> {
    let ctx = FieldContext::new(skin, sources, state)
        .settings(settings)
        .controller(controller)
        .surface(surface)
        .focus_prefix(focus_prefix(surface));
    fields::menu(schema, settings, &ctx, available)
}

fn focus_prefix(surface: Surface) -> &'static str {
    match surface {
        Surface::Editor => "",
        Surface::Parent => "route.parent.",
        Surface::Child => "route.child.",
    }
}

fn unscoped_focus(target: &FocusId) -> FocusId {
    let id = target
        .0
        .strip_prefix("route.parent.")
        .or_else(|| target.0.strip_prefix("route.child."))
        .unwrap_or(&target.0);
    FocusId(id.to_owned())
}

/// Translate an accessibility activation for a schema-owned control.
#[must_use]
pub fn activate(schema: &Schema, settings: &Settings, target: &FocusId) -> Option<FieldMsg> {
    let target = unscoped_focus(target);
    let rest = target.0.strip_prefix("field.")?;
    let (key, part) = field_target(schema, rest)?;
    let field = schema
        .fields()
        .iter()
        .find(|field| field.key.as_deref() == Some(key))?;
    let current = settings.get(key).unwrap_or(&serde_json::Value::Null);
    match part {
        "" => match field.kind {
            FieldType::Checkbox => Some(FieldMsg::Set(
                key.to_owned(),
                serde_json::Value::Bool(!current.as_bool().unwrap_or(false)),
            )),
            FieldType::Select | FieldType::Presets | FieldType::Target => {
                Some(open_menu(key, MenuPart::Options))
            }
            FieldType::Button => Some(FieldMsg::OpenRoute(
                field.route.as_deref().unwrap_or(key).to_owned(),
            )),
            _ => None,
        },
        "choose" if field.kind == FieldType::Path => Some(FieldMsg::PickFile(
            key.to_owned(),
            PickKind::from_route(field.route.as_deref()),
        )),
        "choose-folder"
            if field.kind == FieldType::Path
                && PickKind::from_route(field.route.as_deref()) == PickKind::FileOrFolder =>
        {
            Some(FieldMsg::PickFile(key.to_owned(), PickKind::Folder))
        }
        "record" if field.kind == FieldType::Hotkey => Some(FieldMsg::Record(key.to_owned())),
        "clear" if field.kind == FieldType::Hotkey => {
            Some(FieldMsg::Set(key.to_owned(), serde_json::Value::Null))
        }
        "keys" if field.kind == FieldType::Hotkey => Some(open_menu(key, MenuPart::HotkeyKeys)),
        "target" if field.kind == FieldType::Presets => {
            Some(open_menu(key, MenuPart::PresetTarget))
        }
        part if field.kind == FieldType::Hotkey && part.starts_with("mod.") => {
            let modifier = match part.trim_start_matches("mod.") {
                "CTRL" => Modifier::Ctrl,
                "ALT" => Modifier::Alt,
                "SHIFT" => Modifier::Shift,
                "SUPER" => Modifier::Super,
                _ => return None,
            };
            let checked = current
                .get("mods")
                .and_then(serde_json::Value::as_array)
                .is_some_and(|mods| {
                    mods.iter()
                        .any(|value| value.as_str() == Some(modifier.token()))
                });
            Some(FieldMsg::HotkeyModifier(key.to_owned(), modifier, !checked))
        }
        _ => None,
    }
}

/// Translate an accessibility value assignment for a schema-owned control.
#[must_use]
pub fn set_value(schema: &Schema, target: &FocusId, text: String) -> Option<FieldMsg> {
    let target = unscoped_focus(target);
    let rest = target.0.strip_prefix("field.")?;
    let (key, part) = field_target(schema, rest)?;
    let field = schema
        .fields()
        .iter()
        .find(|field| field.key.as_deref() == Some(key))?;
    if !part.is_empty() {
        return None;
    }
    let value = match field.kind {
        FieldType::Text | FieldType::Path => return Some(FieldMsg::Accept(key.to_owned(), text)),
        FieldType::Textarea => serde_json::Value::String(text),
        FieldType::Lines => fields::parse_lines(&text),
        FieldType::Timezones | FieldType::Color => {
            return Some(FieldMsg::DraftDone(key.to_owned(), text));
        }
        FieldType::Int | FieldType::Number | FieldType::Slider => {
            stored_number(field, text.parse::<f64>().ok()?)?
        }
        FieldType::Checkbox => serde_json::Value::Bool(text.parse::<bool>().ok()?),
        FieldType::Select | FieldType::Radio => typed_choice(field, &text)?,
        FieldType::Hotkey | FieldType::Target => serde_json::from_str(&text).ok()?,
        FieldType::Presets
        | FieldType::Helper
        | FieldType::Button
        | FieldType::Readonly
        | FieldType::Sound => {
            return None;
        }
    };
    Some(FieldMsg::Set(key.to_owned(), value))
}

fn field_target<'a>(schema: &'a Schema, rest: &'a str) -> Option<(&'a str, &'a str)> {
    schema.fields().iter().find_map(|field| {
        let key = field.key.as_deref()?;
        if rest == key {
            Some((key, ""))
        } else {
            rest.strip_prefix(key)
                .and_then(|suffix| suffix.strip_prefix('.'))
                .map(|part| (key, part))
        }
    })
}

fn open_menu(key: &str, part: MenuPart) -> FieldMsg {
    FieldMsg::MenuOpen(
        MenuTarget {
            key: key.to_owned(),
            part,
        },
        Rectangle::default(),
    )
}

fn stored_number(field: &Field, display: f64) -> Option<serde_json::Value> {
    let factor = field
        .scale
        .as_ref()
        .and_then(serde_json::Number::as_f64)
        .filter(|factor| factor.is_finite() && *factor != 0.0)
        .unwrap_or(1.0);
    let stored = display / factor;
    let integral = field.kind == FieldType::Int
        || (field.kind == FieldType::Slider
            && field
                .default
                .as_ref()
                .is_some_and(|value| value.as_i64().is_some()));
    if integral {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "schema bounds constrain the rounded integral field"
        )]
        return Some(serde_json::Value::from(stored.round() as i64));
    }
    serde_json::Number::from_f64(stored).map(serde_json::Value::Number)
}

fn typed_choice(field: &Field, text: &str) -> Option<serde_json::Value> {
    field
        .options
        .iter()
        .find(|option| {
            option.label == text
                || option.neutral_label.as_deref() == Some(text)
                || option.value.as_str() == Some(text)
                || option
                    .value
                    .as_i64()
                    .is_some_and(|value| text.parse::<i64>() == Ok(value))
                || option
                    .value
                    .as_bool()
                    .is_some_and(|value| text.parse::<bool>() == Ok(value))
        })
        // clone: the field option remains in the immutable schema after activation.
        .map(|option| option.value.clone())
}

/// The menu owner of an open field menu (`fields::render::select_focus`:
/// the trigger's focus id).
fn menu_owner(target: &myxstream_widgets::fields::MenuTarget) -> FocusId {
    use myxstream_widgets::fields::MenuPart;
    let field = myxstream_widgets::fields::field_focus(&target.key);
    match target.part {
        MenuPart::Options => field,
        MenuPart::PresetTarget => FocusId(format!("{}.target", field.0)),
        MenuPart::HotkeyKeys => FocusId(format!("{}.keys", field.0)),
    }
}

/// A choice value as the widget names it (`option_string`).
fn option_text(value: &serde_json::Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

/// What an assistive-technology Click on a field's choice tab or on a row
/// of the field's open menu sends: the pointer's messages (02g tab and row
/// ids). Empty for any other id.
#[must_use]
pub fn at_activation(schema: &Schema, state: &FieldState, id: &FocusId) -> Vec<FieldMsg> {
    let id = unscoped_focus(id);
    if let Some(open) = state.menu()
        && let Some(value) =
            myxstream_widgets::om::OmMenu::<FieldMsg>::row_value(&menu_owner(&open.target).0, &id)
    {
        // A row click closes the menu, then chooses.
        return vec![
            FieldMsg::MenuClose,
            // clone: the choice names the menu it came from.
            FieldMsg::Chosen(open.target.clone(), value.to_owned()),
        ];
    }
    for field in schema.fields() {
        let Some(key) = field.key.as_deref() else {
            continue;
        };
        if field.kind != myxstream_actions::schema::FieldType::Radio {
            continue;
        }
        let strip = myxstream_widgets::fields::field_focus(key);
        if let Some(value) = myxstream_widgets::om::OmTabs::<FieldMsg>::tab_value(&strip, &id) {
            // `value::typed_option`: the option's own typed value.
            let typed = field
                .options
                .iter()
                .find(|option| option_text(&option.value) == value)
                .map_or_else(
                    || serde_json::Value::String(value.to_owned()),
                    // clone: the message owns the option's value.
                    |option| option.value.clone(),
                );
            return vec![FieldMsg::Set(key.to_owned(), typed)];
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests;
