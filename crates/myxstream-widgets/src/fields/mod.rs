//! The schema field registry: the only place that turns a
//! settings-schema field type into widgets.
//!
//! - [`render`] draws one field of any `FieldType`, built from the Om
//!   primitives.
//! - [`form`] lays a schema out in the Mute reference structure: an untitled section for ungrouped fields and one titled
//!   section per `group`, label row over control, two columns from 560 px.
//! - [`menu`] draws the open select menu for the app's overlay stack.
//! - [`FieldState`] holds the field-local editing state; the screen feeds
//!   it every [`FieldMsg`] and acts on the [`FieldOutput`]s.
//! - [`validate`] is the shared pre-check (`schema::validate_form`).
//!
//! Nothing here names an action: the registry dispatches on `FieldType`
//! alone, never on an action UUID.
//!
//! **Caller requirement.** Screens
//! pass **statically default-filled canonical settings** to [`form`], [`render`],
//! [`visible_fields`] and [`menu`]: every applicable field filled with its
//! default and alternate stored shapes normalised (`REGISTRY.form_settings`). A field's
//! conditional effective default is resolved only while rendering it, so it
//! never enters persisted settings. `visibleWhen`
//! treats a missing key as unequal, so raw stored settings would hide or show
//! the wrong fields. [`Schema::defaults`] plus the stored values give that map.

mod render;
mod sources;
mod state;
mod value;

use iced::font::Weight;
use iced::widget::{Space, column, container, row};
use iced::{Color, Element, Length, Padding, Rectangle};
use myxstream_actions::schema::{
    Field, FieldTab, FieldType, FieldZone, OptionPreview, Schema, Surface,
};
use myxstream_actions::{Controller, Error, Settings};
use myxstream_core::skin::Tokens;
use serde_json::Value;

pub use sources::{AudioTarget, FieldSources, HotkeyPreset, NamedRow, OptionPreviews, PreviewFace};
pub use state::{FieldMsg, FieldOutput, FieldState, MenuPart, MenuTarget, OpenMenu, PickKind};
pub use value::{
    Choice, display_number, is_hex_colour, lines_text, parse_lines, parse_timezones,
    select_choices, target_choices, target_string, timezones_text,
};

use crate::focus::FocusId;
use crate::om::{MenuPreview, OmChip, OmDivider, OmMenu, OmSelect, SelectOption};
use crate::pickers::hotkey::ALL_TOKENS;
use crate::semantics::{Role, SemanticWidget, Semantics};
use crate::style::{ChipKind, ToggleKind, ToggleState};
use crate::text::OmSectionLabel;
use crate::text::shaped_text_width;
use crate::theme::{Motion, Skin};

/// Control-editor geometry supplied by the active skin.
#[must_use]
pub fn editor_layout(skin: &Skin) -> crate::style::FieldsLayout {
    skin.style().fields_layout(skin)
}

/// Resolves a schema role-colour select without turning its role into a hex
/// value. Non-palette preview selects (faces and backgrounds) return none.
fn role_colour(field: &Field, value: &Value, sources: &FieldSources) -> Option<Color> {
    if field.option_preview == OptionPreview::None {
        return None;
    }
    palette_colour(value.as_str()?, sources)
}

fn palette_colour(value: &str, sources: &FieldSources) -> Option<Color> {
    let theme = sources
        .deck_theme
        .as_ref()
        .unwrap_or_else(|| myxstream_artwork::DeckTheme::neutral_ref());
    let colour = if let Some(role) = myxstream_core::values::DeckColourRole::parse(value) {
        myxstream_artwork::deck_colour(role, &theme.keys)
    } else {
        match value {
            "accent" => theme
                .art_palette
                .color(myxstream_artwork::ArtworkRole::Accent)
                .unwrap_or(theme.keys.blue),
            "dim" => theme
                .art_palette
                .color(myxstream_artwork::ArtworkRole::Dim)
                .unwrap_or(theme.keys.surface),
            _ => return None,
        }
    };
    Some(crate::theme::iced_color(colour))
}

/// Two columns from this column width.
pub const TWO_COLUMNS_FROM: f32 = 560.0;

static NULL: Value = Value::Null;

enum SectionItem<'a> {
    Field(usize, &'a Field),
    Row(&'a str, Vec<(usize, &'a Field)>),
}

/// A form section: its `group` title (none for the untitled one) and its
/// fields/rows in first-appearance order.
type Section<'a> = (Option<&'a str>, Vec<SectionItem<'a>>);

/// The focus identity of a field's main control.
#[must_use]
pub fn field_focus(key: &str) -> FocusId {
    FocusId(format!("field.{key}"))
}

/// What every renderer reads besides the field and its value.
#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the renderer context carries independent presentation switches"
)]
pub struct FieldContext<'a> {
    pub skin: &'a Skin,
    /// The skin's tokens and motion (`skin.tokens()`, `skin.motion()`).
    pub tokens: &'a Tokens,
    pub motion: Motion,
    pub controller: Controller,
    /// Where the form shows (`showIn`).
    pub surface: Surface,
    pub sources: &'a FieldSources,
    pub state: &'a FieldState,
    /// Canonical settings when a multi-key field needs its secondary key.
    pub settings: Option<&'a Settings>,
    /// The app's focused control and its ring policy.
    pub focused: Option<FocusId>,
    pub ring_visible: bool,
    /// `enabledAction` for every control (false while busy).
    pub enabled: bool,
    /// The column width the form fills: two columns from 560 px.
    pub width: f32,
    /// The route dialogue's dense spacing (`editor.dialog`).
    pub dense: bool,
    /// Use the docked control editor's 28 px rhythm and open sections.
    pub editor_form: bool,
    /// Keys a gesture choice patches: the Press form omits them.
    pub patched_keys: &'a [String],
    /// Semantic focus namespace for a second projection of the same schema.
    pub focus_prefix: &'a str,
    /// The control editor tab being drawn (`tab`): only that tab's
    /// fields render. `None` (container and route forms) renders every tab.
    pub tab: Option<FieldTab>,
    /// Appearance-zone selection and whether fields without an explicit
    /// zone belong to this projection.
    pub zone: Option<(FieldZone, bool)>,
    /// A chosen key image owns the face ground, so rows marked
    /// `hideWithImage` do not compete with it.
    pub image_owns_ground: bool,
}

impl<'a> FieldContext<'a> {
    #[must_use]
    pub fn new(skin: &'a Skin, sources: &'a FieldSources, state: &'a FieldState) -> Self {
        Self {
            skin,
            tokens: skin.tokens(),
            motion: skin.motion(),
            controller: Controller::Keypad,
            surface: Surface::Editor,
            sources,
            state,
            settings: None,
            focused: None,
            ring_visible: false,
            enabled: true,
            width: 0.0,
            dense: false,
            editor_form: false,
            patched_keys: &[],
            focus_prefix: "",
            tab: None,
            zone: None,
            image_owns_ground: false,
        }
    }

    #[must_use]
    pub fn settings(mut self, settings: &'a Settings) -> Self {
        self.settings = Some(settings);
        self
    }

    #[must_use]
    pub fn controller(mut self, controller: Controller) -> Self {
        self.controller = controller;
        self
    }

    #[must_use]
    pub fn surface(mut self, surface: Surface) -> Self {
        self.surface = surface;
        self
    }

    #[must_use]
    pub fn focused(mut self, focused: Option<&FocusId>, ring_visible: bool) -> Self {
        self.focused = focused.cloned();
        self.ring_visible = ring_visible;
        self
    }

    #[must_use]
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    #[must_use]
    pub fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    #[must_use]
    pub fn dense(mut self, dense: bool) -> Self {
        self.dense = dense;
        self
    }

    #[must_use]
    pub fn editor_form(mut self, editor_form: bool) -> Self {
        self.editor_form = editor_form;
        self
    }

    /// Render only the fields of one control editor tab (`tab`).
    #[must_use]
    pub fn tab(mut self, tab: Option<FieldTab>) -> Self {
        self.tab = tab;
        self
    }

    /// Render one Appearance zone. `include_unzoned` selects the default
    /// Icon zone on keys or Face zone on dials.
    #[must_use]
    pub fn zone(mut self, zone: FieldZone, include_unzoned: bool) -> Self {
        self.zone = Some((zone, include_unzoned));
        self
    }

    #[must_use]
    pub fn image_owns_ground(mut self, image_owns_ground: bool) -> Self {
        self.image_owns_ground = image_owns_ground;
        self
    }

    #[must_use]
    pub fn patched_keys(mut self, keys: &'a [String]) -> Self {
        self.patched_keys = keys;
        self
    }

    /// Prefix semantic focus identities when the same schema is projected
    /// on more than one simultaneously mounted surface.
    #[must_use]
    pub fn focus_prefix(mut self, prefix: &'a str) -> Self {
        self.focus_prefix = prefix;
        self
    }

    #[must_use]
    pub(crate) fn focus_id(&self, key: &str) -> FocusId {
        FocusId(format!("{}field.{key}", self.focus_prefix))
    }

    #[must_use]
    pub(crate) fn focus_part(&self, key: &str, part: &str) -> FocusId {
        FocusId(format!("{}field.{key}.{part}", self.focus_prefix))
    }

    /// `columns: !editor.dialog && width >= 560 ? 2 : 1`.
    #[must_use]
    pub fn columns(&self) -> usize {
        if !self.dense && self.width >= TWO_COLUMNS_FROM {
            2
        } else {
            1
        }
    }
}

/// One field of any type, in the untitled `settings` section.
#[must_use]
pub fn render<'a>(
    field: &'a Field,
    value: &'a Value,
    ctx: &FieldContext<'a>,
) -> Element<'a, FieldMsg> {
    render::field(field, value, ctx, "settings", 0)
}

/// The fields a form shows, in declaration order: on this controller and
/// surface, not `hidden`, visible by `visibleWhen`, not gesture-patched.
#[must_use]
pub fn visible_fields<'s>(
    schema: &'s Schema,
    settings: &Settings,
    ctx: &FieldContext<'_>,
) -> Vec<&'s Field> {
    schema
        .fields_for(ctx.controller, ctx.surface)
        .into_iter()
        .filter(|field| field.is_visible(settings))
        .filter(|field| ctx.tab.is_none_or(|tab| field.tab == tab))
        .filter(|field| !ctx.image_owns_ground || !field.hide_with_image)
        .filter(|field| {
            ctx.zone.is_none_or(|(zone, include_unzoned)| {
                field.zone == Some(zone) || include_unzoned && field.zone.is_none()
            })
        })
        .filter(|field| {
            field
                .key
                .as_deref()
                .is_none_or(|key| !ctx.patched_keys.iter().any(|patched| patched == key))
        })
        .collect()
}

/// The gap between a form's sections. A block an editor places before the
/// form's first field keeps the same gap to it.
#[must_use]
pub const fn section_gap(dense: bool) -> f32 {
    if dense { 8.0 } else { 12.0 }
}

/// The shared framed form section used by the control editor's Appearance
/// and Action tabs. Keeping the field-box chip, 8 px inset and 8 px
/// heading gap here makes those two tab grammars the same component rather
/// than merely similar styling.
#[must_use]
pub fn framed_section<'a, Message: 'a>(
    component_type: &'static str,
    object: String,
    header_object: String,
    content_object: String,
    title: String,
    content: impl Into<Element<'a, Message>>,
    skin: &'a Skin,
) -> Element<'a, Message> {
    framed_section_with_action(
        component_type,
        object,
        header_object,
        content_object,
        title,
        None,
        content,
        skin,
    )
}

/// A framed section whose heading row may carry one trailing action.
#[must_use]
#[expect(
    clippy::too_many_arguments,
    reason = "the semantic identities stay explicit"
)]
pub fn framed_section_with_action<'a, Message: 'a>(
    component_type: &'static str,
    object: String,
    header_object: String,
    content_object: String,
    title: String,
    action: Option<Element<'a, Message>>,
    content: impl Into<Element<'a, Message>>,
    skin: &'a Skin,
) -> Element<'a, Message> {
    let content_component_type = match component_type {
        "AppearanceZone" => "AppearanceZoneContent",
        "ActionZone" => "ActionZoneContent",
        _ => "FramedSectionContent",
    };
    let mut content_semantics = Semantics::new(content_component_type, Role::Group);
    content_semantics.object_name = Some(content_object);
    let heading = row![
        OmSectionLabel::new(title, skin)
            .object_name(header_object)
            .width(Length::Fill)
    ]
    .align_y(iced::Alignment::Center);
    let body = column![
        heading,
        SemanticWidget::new(content_semantics, container(content).width(Length::Fill)),
    ]
    .spacing(skin.metrics().space(8.0))
    .width(Length::Fill);
    // The body is the first stack child, so keyboard traversal reaches its
    // fields before the visually overlaid header action.
    let body: Element<'a, Message> = if let Some(action) = action {
        iced::widget::stack![
            body,
            container(action)
                .width(Length::Fill)
                .align_x(iced::alignment::Horizontal::Right)
                .align_y(iced::alignment::Vertical::Top),
        ]
        .into()
    } else {
        body.into()
    };
    let panel = OmChip::new(
        container(body)
            .padding(skin.metrics().space(8.0))
            .width(Length::Fill),
        ChipKind::FieldBox,
        skin,
    );
    let mut semantics = Semantics::new(component_type, Role::Group);
    semantics.object_name = Some(object);
    SemanticWidget::new(semantics, panel).into()
}

/// A control-editor section: an open heading and content, with a rule only
/// between adjacent sections.
#[must_use]
#[expect(
    clippy::too_many_arguments,
    reason = "the semantic identities and first-section rule stay explicit"
)]
pub fn editor_section_with_action<'a, Message: 'a>(
    component_type: &'static str,
    object: String,
    header_object: String,
    content_object: String,
    title: String,
    action: Option<Element<'a, Message>>,
    content: impl Into<Element<'a, Message>>,
    first: bool,
    skin: &'a Skin,
) -> Element<'a, Message> {
    let layout = skin.style().fields_layout(skin);
    let content_component_type = match component_type {
        "AppearanceZone" => "AppearanceZoneContent",
        "ActionZone" => "ActionZoneContent",
        _ => "FramedSectionContent",
    };
    let mut content_semantics = Semantics::new(content_component_type, Role::Group);
    content_semantics.object_name = Some(content_object);
    let heading: Element<'a, Message> = row![
        OmSectionLabel::new(title, skin)
            .object_name(header_object)
            .width(Length::Fill)
    ]
    .align_y(iced::Alignment::Center)
    .into();
    let action_top = if first {
        0.0
    } else {
        skin.style().divider(skin).thickness + layout.editor_rule_heading_gap
    };
    let heading = if first {
        heading
    } else {
        column![OmDivider::new(skin), heading]
            .spacing(layout.editor_rule_heading_gap)
            .width(Length::Fill)
            .into()
    };
    let body: Element<'a, Message> = column![
        heading,
        SemanticWidget::new(content_semantics, container(content).width(Length::Fill)),
    ]
    .spacing(layout.editor_heading_field_gap)
    .width(Length::Fill)
    .into();
    // The Reset remains visually in the heading, but follows every field in
    // semantic and keyboard order.
    let body: Element<'a, Message> = match action {
        Some(action) => iced::widget::stack![
            body,
            container(action)
                .padding(Padding::default().top(action_top))
                .width(Length::Fill)
                .align_x(iced::alignment::Horizontal::Right)
                .align_y(iced::alignment::Vertical::Top),
        ]
        .into(),
        None => body,
    };
    let mut semantics = Semantics::new(component_type, Role::Group);
    semantics.object_name = Some(object);
    SemanticWidget::new(semantics, body).into()
}

#[must_use]
#[expect(
    clippy::too_many_arguments,
    reason = "semantic identities stay explicit"
)]
pub fn editor_section<'a, Message: 'a>(
    component_type: &'static str,
    object: String,
    header_object: String,
    content_object: String,
    title: String,
    content: impl Into<Element<'a, Message>>,
    first: bool,
    skin: &'a Skin,
) -> Element<'a, Message> {
    editor_section_with_action(
        component_type,
        object,
        header_object,
        content_object,
        title,
        None,
        content,
        first,
        skin,
    )
}

/// Two cells on one line in a schema form's two-column grid geometry: equal
/// columns at the grid's column gap, so the right cell ends on the form's
/// right edge and the left cell on its first column's.
#[must_use]
pub fn field_pair<'a, Message: 'a>(
    left: impl Into<Element<'a, Message>>,
    right: impl Into<Element<'a, Message>>,
    skin: &'a Skin,
) -> Element<'a, Message> {
    row![
        container(left).width(Length::FillPortion(1)),
        container(right).width(Length::FillPortion(1)),
    ]
    .spacing(skin.style().fields_layout(skin).column_gap)
    .width(Length::Fill)
    .into()
}

/// The schema form in the Mute reference structure: sections in
/// first-appearance order, the ungrouped one without a header row, each a grid of label-over-control fields.
#[must_use]
pub fn form<'a>(
    schema: &'a Schema,
    settings: &'a Settings,
    ctx: &FieldContext<'a>,
) -> Element<'a, FieldMsg> {
    form_impl(schema, settings, ctx, None, true)
}

/// A schema form whose sections use the shared Appearance frame. Named
/// schema groups keep their headings; the ungrouped section uses
/// `ungrouped_title`.
#[must_use]
pub fn framed_form<'a>(
    schema: &'a Schema,
    settings: &'a Settings,
    ctx: &FieldContext<'a>,
    ungrouped_title: &str,
) -> Element<'a, FieldMsg> {
    form_impl(schema, settings, ctx, Some(ungrouped_title), true)
}

/// A schema form whose first section follows an earlier editor section.
#[must_use]
pub fn framed_form_after<'a>(
    schema: &'a Schema,
    settings: &'a Settings,
    ctx: &FieldContext<'a>,
    ungrouped_title: &str,
) -> Element<'a, FieldMsg> {
    form_impl(schema, settings, ctx, Some(ungrouped_title), false)
}

#[expect(
    clippy::too_many_lines,
    reason = "one schema form keeps sections, checkbox rows and ordinary grid cells in declaration order"
)]
#[expect(
    clippy::cast_precision_loss,
    reason = "typography tokens are small integer pixel sizes"
)]
fn form_impl<'a>(
    schema: &'a Schema,
    settings: &'a Settings,
    ctx: &FieldContext<'a>,
    frame_ungrouped_as: Option<&str>,
    first_section: bool,
) -> Element<'a, FieldMsg> {
    let mut sections: Vec<Section<'a>> = Vec::new();
    for field in visible_fields(schema, settings, ctx) {
        let index = schema
            .fields()
            .iter()
            .position(|candidate| std::ptr::eq(candidate, field))
            .unwrap_or_default();
        let group = field.group.as_deref().filter(|group| !group.is_empty());
        if let Some(row_id) = field.row.as_deref()
            && let Some(members) = sections.iter_mut().find_map(|(_, items)| {
                items.iter_mut().find_map(|item| match item {
                    SectionItem::Row(existing, members) if *existing == row_id => Some(members),
                    SectionItem::Field(..) | SectionItem::Row(..) => None,
                })
            })
        {
            members.push((index, field));
            continue;
        }
        let item = field.row.as_deref().map_or_else(
            || SectionItem::Field(index, field),
            |row| SectionItem::Row(row, vec![(index, field)]),
        );
        match sections.iter_mut().find(|(title, _)| *title == group) {
            Some((_, items)) => items.push(item),
            None => sections.push((group, vec![item])),
        }
    }
    for (_, items) in &mut sections {
        items.sort_by_key(|item| match item {
            SectionItem::Field(index, _) => *index,
            SectionItem::Row(row, _) => schema
                .fields()
                .iter()
                .position(|field| field.row.as_deref() == Some(*row))
                .unwrap_or(usize::MAX),
        });
    }
    let columns = ctx.columns();
    let layout = ctx.skin.style().fields_layout(ctx.skin);
    let spacing = if ctx.editor_form {
        layout.row_gap
    } else if ctx.dense {
        layout.row_gap_dense
    } else {
        layout.row_gap
    };
    let row_spacing = if columns > 1 {
        layout.row_gap_two_columns
    } else {
        spacing
    };
    let outer_gap = if frame_ungrouped_as.is_some() && ctx.editor_form {
        layout.editor_section_gap
    } else if frame_ungrouped_as.is_some() {
        ctx.skin.metrics().space(12.0)
    } else {
        section_gap(ctx.dense)
    };
    let mut body = column![].spacing(outer_gap).width(Length::Fill);
    for (section_index, (title, items)) in sections.into_iter().enumerate() {
        let section_id = title.unwrap_or("settings");
        let mut grid = column![].spacing(row_spacing).width(Length::Fill);
        let mut cursor = 0;
        while let Some(item) = items.get(cursor) {
            if let SectionItem::Row(row_id, members) = item {
                let row_label = schema
                    .fields()
                    .iter()
                    .filter(|field| field.row.as_deref() == Some(*row_id))
                    .find_map(|field| field.row_label.as_deref());
                let caption = row_label.unwrap_or(row_id);
                let swatch_selects = members
                    .first()
                    .is_some_and(|(_, field)| field.kind == FieldType::Select);
                if swatch_selects {
                    if let [(index, field)] = members.as_slice() {
                        let value = field
                            .key
                            .as_deref()
                            .and_then(|key| {
                                settings
                                    .get(key)
                                    .or_else(|| field.effective_default(settings))
                            })
                            .unwrap_or(&NULL);
                        // A declared caption outlives a hidden partner.
                        if let Some(label) = row_label {
                            grid = grid.push(
                                OmSectionLabel::new(label, ctx.skin)
                                    .caption()
                                    .object_name(format!("inspectorRowLabel_{row_id}")),
                            );
                        }
                        grid = grid.push(
                            iced::widget::container(render::field(
                                field, value, ctx, section_id, *index,
                            ))
                            .width(Length::Fill),
                        );
                        cursor += 1;
                        continue;
                    }
                    let needed = crate::om::select::MIN_WIDTH * members.len() as f32
                        + layout.column_gap * members.len().saturating_sub(1) as f32;
                    let members_per_line = if needed <= ctx.width {
                        members.len()
                    } else {
                        1
                    };
                    let mut row_body = column![].spacing(row_spacing).width(Length::Fill);
                    if row_label.is_some() {
                        row_body = row_body.push(
                            OmSectionLabel::new(caption, ctx.skin)
                                .caption()
                                .object_name(format!("inspectorRowLabel_{row_id}")),
                        );
                    }
                    for line in members.chunks(members_per_line) {
                        let mut controls = row![].spacing(layout.column_gap).width(Length::Fill);
                        for (index, field) in line {
                            let value = field
                                .key
                                .as_deref()
                                .and_then(|key| {
                                    settings
                                        .get(key)
                                        .or_else(|| field.effective_default(settings))
                                })
                                .unwrap_or(&NULL);
                            controls = controls.push(
                                iced::widget::container(render::field(
                                    field, value, ctx, section_id, *index,
                                ))
                                .width(Length::FillPortion(1)),
                            );
                        }
                        row_body = row_body.push(controls);
                    }
                    let mut row_semantics = Semantics::new("XInspectorRow", Role::Group);
                    row_semantics.object_name = Some(format!("inspectorRow_{row_id}"));
                    // With no caption, the group reads as its members' labels,
                    // never the manifest's row id.
                    row_semantics.name = Some(row_label.map_or_else(
                        || {
                            members
                                .iter()
                                .map(|(_, field)| field.label.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        },
                        str::to_owned,
                    ));
                    grid = grid.push(SemanticWidget::new(row_semantics, row_body));
                    cursor += 1;
                    continue;
                }
                let mut row_body = column![
                    OmSectionLabel::new(caption, ctx.skin)
                        .caption()
                        .object_name(format!("inspectorRowLabel_{row_id}"))
                ]
                .spacing(layout.row_gap_dense)
                .width(Length::Fill);
                let toggle = ctx.skin.style().toggle(
                    ctx.skin,
                    ToggleState {
                        kind: ToggleKind::Checkbox,
                        checked: false,
                        enabled: true,
                        shows_focus: false,
                    },
                );
                let member_width = |field: &Field| {
                    toggle.box_size
                        + toggle.label_gap
                        + shaped_text_width(
                            &field.label,
                            ctx.skin.font(Weight::Normal),
                            ctx.skin.typography().body as f32,
                        )
                };
                let mut lines: Vec<Vec<(usize, &Field)>> = vec![Vec::new()];
                let mut used = 0.0;
                for (index, field) in members {
                    let width = member_width(field);
                    let gap = if lines.last().is_some_and(|line| !line.is_empty()) {
                        layout.column_gap
                    } else {
                        0.0
                    };
                    if used + gap + width > ctx.width
                        && lines.last().is_some_and(|line| !line.is_empty())
                    {
                        lines.push(Vec::new());
                        used = 0.0;
                    }
                    let gap = if lines.last().is_some_and(|line| !line.is_empty()) {
                        layout.column_gap
                    } else {
                        0.0
                    };
                    used += gap + width;
                    if let Some(line) = lines.last_mut() {
                        line.push((*index, *field));
                    }
                }
                for line in &lines {
                    let mut controls = row![].spacing(layout.column_gap);
                    for (index, field) in line {
                        let value = field
                            .key
                            .as_deref()
                            .and_then(|key| settings.get(key))
                            .unwrap_or(&NULL);
                        controls = controls.push(
                            iced::widget::container(render::field(
                                field, value, ctx, section_id, *index,
                            ))
                            .height(if ctx.editor_form {
                                ctx.skin.controls().height_app
                            } else {
                                ctx.skin.controls().height
                            }),
                        );
                    }
                    row_body = row_body.push(controls);
                }
                let mut row_semantics = Semantics::new("XInspectorRow", Role::Group);
                row_semantics.object_name = Some(format!("inspectorRow_{row_id}"));
                row_semantics.name = Some(caption.to_owned());
                grid = grid.push(SemanticWidget::new(row_semantics, row_body));
                cursor += 1;
                continue;
            }
            let mut end = (cursor + columns).min(items.len());
            if let Some(relative) = items
                .get(cursor..end)
                .unwrap_or_default()
                .iter()
                .position(|item| matches!(item, SectionItem::Row(..)))
            {
                end = cursor + relative;
            }
            if end == cursor {
                continue;
            }
            let pair = items.get(cursor..end).unwrap_or_default();
            let mut cells = row![].spacing(layout.column_gap).width(Length::Fill);
            for item in pair {
                let SectionItem::Field(index, field) = item else {
                    unreachable!("rows terminate ordinary field chunks");
                };
                let value = field
                    .key
                    .as_deref()
                    .and_then(|key| {
                        settings
                            .get(key)
                            .or_else(|| field.effective_default(settings))
                    })
                    .unwrap_or(&NULL);
                cells = cells.push(
                    iced::widget::container(render::field(field, value, ctx, section_id, *index))
                        .width(Length::FillPortion(1)),
                );
            }
            for _ in pair.len()..columns {
                cells = cells.push(Space::new().width(Length::FillPortion(1)));
            }
            grid = grid.push(cells);
            cursor = end;
        }
        let mut grid_semantics = Semantics::new("Grid", Role::Group);
        grid_semantics.object_name = Some(format!("inspectorSectionFields_{section_id}"));
        let mut section = column![].spacing(spacing).width(Length::Fill);
        if frame_ungrouped_as.is_none()
            && let Some(title) = title
        {
            section = section.push(
                iced::widget::container(OmSectionLabel::new(title, ctx.skin))
                    .height(layout.header_height)
                    .center_y(layout.header_height),
            );
        }
        section = section.push(SemanticWidget::new(grid_semantics, grid));
        let mut semantics = Semantics::new("XInspectorSection", Role::Group);
        semantics.object_name = Some(format!("inspectorSection_{section_id}"));
        semantics.name = title.map(str::to_owned);
        let section = SemanticWidget::new(semantics, section);
        if let Some(ungrouped_title) = frame_ungrouped_as {
            body = body.push(if ctx.editor_form {
                editor_section(
                    "ActionZone",
                    format!("actionSection_{section_index}"),
                    format!("actionSectionHeader_{section_index}"),
                    format!("actionSectionContent_{section_index}"),
                    title.unwrap_or(ungrouped_title).to_owned(),
                    section,
                    first_section && section_index == 0,
                    ctx.skin,
                )
            } else {
                framed_section(
                    "ActionZone",
                    format!("actionSection_{section_index}"),
                    format!("actionSectionHeader_{section_index}"),
                    format!("actionSectionContent_{section_index}"),
                    title.unwrap_or(ungrouped_title).to_owned(),
                    section,
                    ctx.skin,
                )
            });
        } else {
            body = body.push(section);
        }
    }
    body.into()
}

/// The open field menu, for the app's overlay stack: an [`OmMenu`] of the
/// field's choices anchored to its trigger. `None`
/// when no field menu is open or its field is gone.
#[must_use]
#[expect(
    clippy::too_many_lines,
    reason = "one menu projection keeps choices, rules, swatches and provider previews together"
)]
pub fn menu<'a>(
    schema: &'a Schema,
    settings: &'a Settings,
    ctx: &FieldContext<'a>,
    available: Rectangle,
) -> Option<Element<'a, FieldMsg>> {
    let open = ctx.state.menu()?;
    let field = schema
        .fields()
        .iter()
        .find(|field| field.key.as_deref() == Some(open.target.key.as_str()))?;
    let value = settings
        .get(&open.target.key)
        .or_else(|| field.effective_default(settings))
        .unwrap_or(&NULL);
    let (options, selected): (Vec<SelectOption<'a>>, String) = match open.target.part {
        MenuPart::PresetTarget => (
            field
                .targets
                .iter()
                .map(|target| SelectOption::new(target.key.as_str(), target.label.as_str()))
                .collect(),
            ctx.state
                .preset_target(field)
                .unwrap_or_default()
                .to_owned(),
        ),
        MenuPart::Options => {
            let (choices, selected) = match field.kind {
                FieldType::Target => (
                    target_choices(field, ctx.sources),
                    target_string(value).unwrap_or_default(),
                ),
                FieldType::Presets => (
                    value::source_choices(
                        field.source.as_deref().unwrap_or("hotkeyPresets"),
                        ctx.sources,
                    ),
                    String::new(),
                ),
                _ => (
                    select_choices(field, ctx.surface, ctx.sources, Some(value)),
                    if value.is_null() {
                        String::new()
                    } else {
                        value::option_string(value)
                    },
                ),
            };
            let options = choices
                .into_iter()
                .map(|choice| SelectOption::new(choice.value, choice.label))
                .collect::<Vec<_>>();
            (
                if field.kind == FieldType::Presets && options.is_empty() {
                    vec![
                        SelectOption::new("__no_shortcuts_available__", "No shortcuts found")
                            .enabled(false),
                    ]
                } else {
                    options
                },
                selected,
            )
        }
        MenuPart::HotkeyKeys => (
            ALL_TOKENS
                .iter()
                .map(|token| SelectOption::new(*token, token.replace('_', " ")))
                .collect(),
            crate::pickers::hotkey::hotkey_key(value).to_owned(),
        ),
    };
    // clone: each chosen row names the menu it came from.
    let target = open.target.clone();
    let mut rows = OmSelect::<FieldMsg>::menu_rows(&options);
    for row in &mut rows {
        if field
            .options
            .iter()
            .position(|option| value::option_string(&option.value) == row.value)
            .is_some_and(|index| field.option_separators.contains(&index))
        {
            row.divider_before = true;
        }
    }
    if field.option_preview.is_swatch() {
        rows = rows
            .into_iter()
            .map(|row| {
                if let Some(colour) = palette_colour(&row.value, ctx.sources) {
                    row.preview(MenuPreview::colour(colour))
                } else {
                    row
                }
            })
            .collect();
    } else if let Some(previews) = option_previews(field, open.target.part, ctx) {
        rows = rows
            .into_iter()
            .map(|row| {
                let preview = match previews.face(&row.value) {
                    Some(face) => {
                        // clone: the row owns a reference to the upload and its source.
                        MenuPreview::raster(face.size, face.handle.clone(), face.source.clone())
                    }
                    None => MenuPreview::placeholder(previews.native),
                };
                row.preview(preview)
            })
            .collect();
    }
    Some(
        OmMenu::new(rows, &open.state, ctx.skin, available)
            // The trigger's id keys the rows' ids.
            .owner(render::select_focus(
                ctx,
                &open.target.key,
                open.target.part,
            ))
            .anchor(open.anchor)
            .width(OmSelect::<FieldMsg>::menu_width(open.anchor))
            .selected_value(selected)
            .accessible_name(if field.label.is_empty() {
                "Menu".to_owned()
            } else {
                // clone: the result owns its own copy of the borrowed text or value.
                field.label.clone()
            })
            .on_event(move |event| match event {
                crate::om::MenuEvent::State(state) => FieldMsg::MenuState(state),
                crate::om::MenuEvent::Close => FieldMsg::MenuClose,
                crate::om::MenuEvent::Triggered { value, .. } => {
                    // clone: each chosen row names the menu it came from.
                    FieldMsg::Chosen(target.clone(), value)
                }
            })
            .into(),
    )
}

/// The previews of an `optionPreview` select's own options: the
/// host's, once the screen has opened them; `None` (any other field, or no
/// previews held) draws the plain menu.
fn option_previews<'s>(
    field: &Field,
    part: MenuPart,
    ctx: &FieldContext<'s>,
) -> Option<&'s OptionPreviews> {
    if part != MenuPart::Options
        || field.kind != FieldType::Select
        || !field.option_preview.is_face()
    {
        return None;
    }
    ctx.sources.option_previews.get(field.key.as_deref()?)
}

/// The GUI's `Invalid` pre-check: [`myxstream_actions::schema::validate_form`],
/// so the editor and deckd's schema layer agree.
///
/// # Errors
///
/// [`Error::Validation`] when deckd would refuse the settings.
pub fn validate(
    schema: &Schema,
    controller: Controller,
    settings: &Settings,
) -> Result<Settings, Error> {
    myxstream_actions::schema::validate_form(schema, controller, settings)
}

#[cfg(test)]
mod tests;
