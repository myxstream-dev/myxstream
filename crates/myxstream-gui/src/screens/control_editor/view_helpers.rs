//! Layout and presentation helpers shared by the control editor views.

use super::{
    ActionCatalog, ActionLabelKind, Alignment, BuiltinAction, ChipKind, Column, ControlSpec,
    EditorSelection, Element, Elide, FaceImage, FileDialogKind, FontFamily, GestureRowVm,
    GesturesSpec, Length, MenuKind, MenuRow, Message, OmBadge, OmButton, OmCheckbox, OmChip,
    OmSelect, OmText, PickKind, Plugin, PreviewKey, PreviewKeyParams, Role, Row, SelectOption,
    SemanticWidget, Semantics, SlotKind, Space, StateInput, StoredGesture, TabsVariant, TextRole,
    TitleAlignment, ViewCtx, Weight, Wrap, action_badge, action_labels, action_ref_description,
    action_ref_labels, container, deck_error_text, focus, shaped_text_width,
    tab_strip_chrome_width,
};
use iced::widget::{column, row};
use myxstream_widgets::{fields::editor_layout, om::om_tooltip, text::TextElision};

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "the value is rounded and clamped to the supplied i64 bounds first"
)]
pub(super) fn bounded_integer(value: f64, minimum: i64, maximum: i64) -> i64 {
    value.round().clamp(minimum as f64, maximum as f64) as i64
}

/// The key editor's rail beside its zones or column. Each child is as tall
/// as its content, at most the space its host leaves: in an unbounded
/// scrolling body a row of children that fill its height would be laid out
/// 0 px tall (no sibling gives the row a height to fill), so the body scrolls
/// them instead; in a bounded host the rail's list and zones still scroll in
/// their own regions.
pub(super) fn content_row<'a>(
    children: impl IntoIterator<Item = Element<'a, Message>>,
    spacing: f32,
) -> Element<'a, Message> {
    Row::with_children(
        children
            .into_iter()
            .map(|child| container(child).height(Length::Shrink).into()),
    )
    .spacing(spacing)
    .width(Length::Fill)
    .into()
}

/// One labelled cell of the Appearance grid (`key*Cell`).
pub(super) fn cell<'a>(
    object: &str,
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    let mut semantics = Semantics::new("QQuickItem", Role::Group);
    semantics.object_name = Some(object.to_owned());
    SemanticWidget::new(semantics, container(content).width(Length::Fill)).into()
}

pub(super) fn zone_header(base: &str, multi: bool, state: &str) -> String {
    if multi && !state.is_empty() {
        format!("{base} · {state}")
    } else {
        base.to_owned()
    }
}

/// A subtly inset, skin-owned Appearance zone. The screen supplies only
/// hierarchy and semantic names; the existing field-box primitive supplies
/// its fill, edge and radius.
#[expect(
    clippy::too_many_arguments,
    reason = "the shared appearance zone keeps semantic identities and editor layout together"
)]
pub(super) fn appearance_zone<'a>(
    object: &str,
    header_object: &str,
    content_object: &str,
    title: String,
    reset: Element<'a, Message>,
    content: impl Into<Element<'a, Message>>,
    first: bool,
    skin: &'a myxstream_widgets::theme::Skin,
) -> Element<'a, Message> {
    myxstream_widgets::fields::editor_section_with_action(
        "AppearanceZone",
        object.to_owned(),
        header_object.to_owned(),
        content_object.to_owned(),
        title,
        Some(reset),
        content,
        first,
        skin,
    )
}

/// An Action-tab section using the same component and geometry as an
/// Appearance zone.
pub(super) fn action_zone<'a>(
    object: &str,
    header_object: &str,
    content_object: &str,
    title: String,
    content: impl Into<Element<'a, Message>>,
    skin: &'a myxstream_widgets::theme::Skin,
) -> Element<'a, Message> {
    let first = matches!(
        object,
        "keyActionEmptyZone"
            | "dialGestureZone"
            | "dialContainerGesturesZone"
            | "containerContainsZone"
            | "keyPluginZone"
            | "dialPluginZone"
            | "dialActionEmptyZone"
    );
    myxstream_widgets::fields::editor_section(
        "ActionZone",
        object.to_owned(),
        header_object.to_owned(),
        content_object.to_owned(),
        title,
        content,
        first,
        skin,
    )
}

/// A shared two-column Appearance row. Key and dial editors use this exact
/// geometry for their common fields.
pub(super) fn appearance_pair<'a>(
    object: &str,
    left: impl Into<Element<'a, Message>>,
    right: impl Into<Element<'a, Message>>,
    gap: f32,
) -> Element<'a, Message> {
    let mut semantics = Semantics::new("QQuickRow", Role::Group);
    semantics.object_name = Some(object.to_owned());
    SemanticWidget::new(
        semantics,
        row![
            container(left).width(Length::FillPortion(1)),
            container(right).width(Length::FillPortion(1)),
        ]
        .spacing(gap)
        .width(Length::Fill),
    )
    .into()
}

/// A checkbox's visible label, accessible name, focus id and object name.
#[derive(Clone, Copy)]
pub(super) struct CheckboxSpec {
    pub(super) label: &'static str,
    pub(super) accessible: &'static str,
    pub(super) id: &'static str,
    pub(super) object: &'static str,
}

pub(super) fn checkbox_enabled<'a>(
    spec: CheckboxSpec,
    checked: bool,
    message: fn(bool) -> Message,
    ctx: &ViewCtx<'a>,
    enabled: bool,
) -> Element<'a, Message> {
    let id = focus(spec.id);
    OmCheckbox::new(spec.label, ctx.skin)
        .checked(checked)
        .enabled_action(enabled)
        .accessible_name(spec.accessible)
        .object_name(spec.object)
        // clone: focus styling borrows the id after the widget takes its own copy.
        .focus(id.clone(), ctx.focus.is_focused(&id))
        .ring_visible(ctx.focus.shows_ring(&id))
        .on_toggle(message)
        .into()
}

/// The Bold / Italic toggles: outline buttons shown selected while on.
pub(super) fn toggle_button<'a>(
    (text, accessible, id, object): (&'static str, &'static str, &str, &'static str),
    selected: bool,
    ctx: &ViewCtx<'a>,
) -> OmButton<'a, Message> {
    let id = focus(id);
    OmButton::new(text, ctx.skin)
        .app(true)
        .selected(selected)
        .accessible_name(accessible)
        .object_name(object)
        // clone: focus styling borrows the id after the widget takes its own copy.
        .focus(id.clone(), ctx.focus.is_focused(&id))
        .ring_visible(ctx.focus.shows_ring(&id))
}

pub(super) fn alignment_value(state: Option<&StateInput>) -> &'static str {
    match state.and_then(|state| state.alignment) {
        Some(TitleAlignment::Top) => "top",
        Some(TitleAlignment::Bottom) => "bottom",
        Some(TitleAlignment::Middle) | None => "middle",
    }
}

pub(super) fn font_value(state: Option<&StateInput>) -> &'static str {
    match state.and_then(|state| state.font_family) {
        Some(FontFamily::Serif) => "serif",
        Some(FontFamily::Mono) => "mono",
        Some(FontFamily::Sans) | None => "sans",
    }
}

/// The Position and Font options.
pub(super) fn menu_options(kind: MenuKind) -> Vec<SelectOption<'static>> {
    let options: &[(&str, &str)] = match kind {
        MenuKind::Icon | MenuKind::DialMore | MenuKind::GestureDouble | MenuKind::GestureHold => {
            &[]
        }
        MenuKind::Position => &[("top", "Top"), ("middle", "Middle"), ("bottom", "Bottom")],
        MenuKind::Font => &[("sans", "Sans"), ("serif", "Serif"), ("mono", "Mono")],
        MenuKind::Background => &[
            ("themed", "Themed"),
            ("plate", "Plate"),
            ("transparent", "Transparent"),
        ],
        MenuKind::PlateColour => &[],
    };
    options
        .iter()
        .map(|(value, label)| SelectOption::new(*value, *label))
        .collect()
}

/// A popup's rows. The icon menu's Clipboard row needs an image on the
/// clipboard and Reset needs artwork.
pub(super) fn menu_rows(kind: MenuKind, clipboard: bool) -> Vec<MenuRow<'static>> {
    match kind {
        MenuKind::Icon => vec![
            MenuRow::new("Library…", "library").object_name("keyIconMenuLibrary"),
            MenuRow::new("File…", "file").object_name("keyIconMenuFile"),
            MenuRow::new("Clipboard", "clipboard")
                .object_name("keyIconMenuClipboard")
                .enabled(clipboard),
        ],
        MenuKind::DialMore => vec![
            MenuRow::new("Show in Audio Desk", "audio-desk").object_name("dialShowInAudioDesk"),
        ],
        MenuKind::Position | MenuKind::Font | MenuKind::Background => {
            OmSelect::<Message>::menu_rows(&menu_options(kind))
        }
        MenuKind::GestureDouble | MenuKind::GestureHold | MenuKind::PlateColour => Vec::new(),
    }
}

/// Formats the runtime `deck.doublePressSeconds` value as milliseconds.
/// A disconnected model uses the runtime's
/// specified 0.3 s default until the next snapshot arrives.
pub(super) fn double_press_note(seconds: Option<f64>) -> String {
    let milliseconds = (seconds.unwrap_or(0.3) * 1000.0).round();
    format!("Double press delays Press by {milliseconds} ms.")
}

/// A declared or stored Double press or Hold row.
/// The Gestures block's cards after Press: a stored gesture action,
/// or a choice the action does not declare in that slot, which no
/// select shows.
pub(super) fn secondary_gesture_rows(
    gestures: Option<&GesturesSpec>,
    manifest: Option<&BuiltinAction>,
    catalog: Option<&ActionCatalog>,
    packages: &[Plugin],
    packages_loaded: bool,
) -> Vec<GestureRowVm> {
    let mut rows = Vec::new();
    for (slot, (id, label), stored) in [
        (
            1,
            ("double", "Double press"),
            gestures.and_then(|rows| rows.double_press.as_ref()),
        ),
        (
            2,
            ("hold", "Hold"),
            gestures.and_then(|rows| rows.hold.as_ref()),
        ),
    ] {
        match stored {
            Some(StoredGesture::Action(action)) => {
                rows.push(secondary_gesture_row(
                    slot,
                    (id, label),
                    action_ref_labels(&action.control.action, catalog, packages, packages_loaded)
                        .0
                        .to_owned(),
                    false,
                ));
            }
            // A choice the action does not declare in this slot has no
            // select to show it, so its card and Remove do.
            Some(StoredGesture::Choice(choice))
                if !declared_choice(manifest, slot, choice.choice.as_str()) =>
            {
                rows.push(secondary_gesture_row(
                    slot,
                    (id, label),
                    choice.choice.as_str().to_owned(),
                    false,
                ));
            }
            _ => {}
        }
    }
    rows
}

/// Whether the action declares `choice` in gesture `slot` (1 Double press,
/// 2 Hold).
pub(super) fn declared_choice(action: Option<&BuiltinAction>, slot: usize, choice: &str) -> bool {
    action.is_some_and(|action| {
        let choices = action.gestures.choices();
        let declared = match slot {
            1 => choices.double.as_slice(),
            2 => choices.hold.as_slice(),
            _ => &[],
        };
        declared.iter().any(|row| row.id == choice)
    })
}

fn secondary_gesture_row(
    gesture: usize,
    (slot, label): (&str, &str),
    summary: String,
    empty: bool,
) -> GestureRowVm {
    GestureRowVm {
        gesture,
        slot: slot.to_owned(),
        label: label.to_owned(),
        action_name: summary,
        meta: String::new(),
        empty,
        selectable: true,
    }
}

pub(super) const fn field_dialog(kind: PickKind) -> FileDialogKind {
    match kind {
        PickKind::Executable => FileDialogKind::ExecutableCommand,
        PickKind::Folder => FileDialogKind::Folder,
        PickKind::Sound => FileDialogKind::SoundFile,
        PickKind::File | PickKind::FileOrFolder => FileDialogKind::LocalFile,
    }
}

/// The editor header's slot line: "Page 2 · Key 3", "PAGE 2 · DIAL 1", or
/// "Page 2 · Infobar" (a page has one Infobar).
fn slot_line(selection: &EditorSelection, ctx: &ViewCtx<'_>, panel: bool) -> String {
    let page = ctx
        .deck
        .model()
        .authoring
        .get(&selection.device)
        .and_then(|view| view.profile(&selection.profile))
        .and_then(|profile| {
            let profile = profile.parts();
            let layout = &profile.layout;
            layout
                .parts()
                .pages
                .as_slice()
                .iter()
                .position(|page| page.id == selection.page)
        })
        .map_or(1, |index| index + 1);
    let kind = match selection.slot.kind {
        SlotKind::Key if panel => "Key",
        SlotKind::Key => "KEY",
        SlotKind::Dial if panel => "Dial",
        SlotKind::Dial => "DIAL",
        SlotKind::Infobar if panel => "Infobar",
        SlotKind::Infobar => "INFOBAR",
    };
    let page_label = if panel { "Page" } else { "PAGE" };
    if selection.slot.kind == SlotKind::Infobar {
        format!("{page_label} {page} · {kind}")
    } else {
        format!(
            "{page_label} {page} · {kind} {}",
            selection.slot.index.get().saturating_add(1)
        )
    }
}

pub(super) fn editor_header<'a>(
    draft: &'a ControlSpec,
    selection: Option<&EditorSelection>,
    ctx: &ViewCtx<'a>,
    panel: bool,
) -> Element<'a, Message> {
    let (name, provider, kind) = action_labels(
        draft,
        ctx.deck.plugins().catalog.as_ref(),
        &ctx.deck.plugins().packages,
        ctx.deck.plugins().loaded,
    );
    let slot = selection.map_or_else(
        || "PAGE 1 · KEY 1".to_owned(),
        |selection| slot_line(selection, ctx, panel),
    );
    // KE-D25: the provider ("myXstream" for built-ins) and the badge.
    let badge = action_badge(kind);
    let provider_name = provider_name(kind, provider, ctx);
    let description = action_ref_description(&draft.action, ctx.deck.plugins().catalog.as_ref());
    if panel {
        let title = editor_action_name(
            name,
            description,
            true,
            "action-name",
            "keyEditorAction",
            "keyEditorDescription",
            ctx,
        );
        let identity = Column::new().push(
            row![
                container(title).width(Length::Fill),
                OmBadge::new(badge, ctx.skin).object_name("keyEditorBadge"),
            ]
            .spacing(ctx.skin.metrics().space(6.0))
            .align_y(Alignment::Center),
        );
        identity
            .push(row![
                OmText::new(slot, ctx.skin)
                    .role(TextRole::BodySmall)
                    .color(ctx.skin.roles().text_secondary)
                    .object_name("keyEditorSlot"),
                OmText::new(" · ", ctx.skin)
                    .role(TextRole::BodySmall)
                    .color(ctx.skin.roles().text_secondary),
                OmText::new(provider_name, ctx.skin)
                    .role(TextRole::BodySmall)
                    .color(ctx.skin.roles().text_secondary)
                    .object_name("keyEditorProvider"),
            ])
            .spacing(ctx.skin.metrics().space(4.0))
            .into()
    } else {
        // The slot, the name and the provider
        // share one baseline; each smaller line moves down to the largest.
        let slot = OmText::new(slot, ctx.skin)
            .role(TextRole::Caption)
            .object_name("keyEditorSlot");
        let name = OmText::new(name, ctx.skin)
            .role(TextRole::Heading)
            .elide(Elide::Right)
            .width(Length::Fill)
            .object_name("keyEditorAction");
        let provider = OmText::new(provider_name, ctx.skin)
            .role(TextRole::BodySmall)
            .object_name("keyEditorProvider");
        let line = slot
            .baseline()
            .max(name.baseline())
            .max(provider.baseline());
        let on_line = |text: OmText<'a>, width: Length| -> Element<'a, Message> {
            column![Space::new().height(line - text.baseline()), text]
                .width(width)
                .into()
        };
        let texts = row![
            on_line(slot, Length::Shrink),
            on_line(name, Length::Fill),
            on_line(provider, Length::Shrink),
        ]
        .spacing(ctx.skin.metrics().space(6.0))
        .width(Length::Fill);
        let title: Element<'a, Message> = row![
            texts,
            OmBadge::new(badge, ctx.skin).object_name("keyEditorBadge"),
        ]
        .spacing(ctx.skin.metrics().space(6.0))
        .align_y(Alignment::Center)
        .into();
        let mut identity = Column::new().push(title);
        if let Some(description) = description {
            identity = identity.push(
                OmText::new(description, ctx.skin)
                    .role(TextRole::BodySmall)
                    .color(ctx.skin.roles().text_secondary)
                    .wrap(Wrap::WordOrGlyph)
                    .width(Length::Fill)
                    .object_name("keyEditorDescription"),
            );
        }
        identity.spacing(ctx.skin.metrics().space(4.0)).into()
    }
}

pub(super) fn editor_action_name<'a>(
    name: &'a str,
    description: Option<&'a str>,
    bold: bool,
    focus_name: &'static str,
    name_object: &'static str,
    popup_object: &'static str,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let mut title = OmText::new(name, ctx.skin)
        .role(TextRole::Heading)
        .elide(Elide::Right)
        .shrink_in_row()
        .object_name(name_object);
    if bold {
        title = title.bold();
    }
    let Some(description) = description.filter(|description| !description.is_empty()) else {
        return title.into();
    };
    let id = focus(focus_name);
    let focused = ctx.focus.is_focused(&id);
    let keyboard_focus = ctx.focus.shows_ring(&id);
    let elision = TextElision::default();
    let popup_title = OmText::new(name, ctx.skin)
        .role(TextRole::BodySmall)
        .bold()
        .wrap(Wrap::WordOrGlyph)
        // clone: layout reports into the same result the popup reads.
        .when_elided(elision.clone());
    let trigger = title
        .accessible_description(description)
        .focus(id, focused, keyboard_focus, ctx.skin)
        .report_elision(elision);
    let popup = editor_description_popup(popup_title, description, popup_object, ctx.skin);
    om_tooltip(trigger.into(), popup, ctx.skin, keyboard_focus)
}

fn editor_description_popup<'a>(
    title: OmText<'a>,
    description: &'a str,
    object: &'static str,
    skin: &'a myxstream_widgets::theme::Skin,
) -> Element<'a, Message> {
    let mut semantics = Semantics::new("OmTooltip", Role::ToolTip);
    semantics.object_name = Some(object.to_owned());
    semantics.name = Some(description.to_owned());
    SemanticWidget::new(
        semantics,
        container(OmChip::new(
            column![
                title,
                OmText::new(description, skin)
                    .role(TextRole::BodySmall)
                    .wrap(Wrap::WordOrGlyph),
            ],
            ChipKind::Tooltip,
            skin,
        ))
        .max_width(editor_layout(skin).editor_tooltip_width),
    )
    .into()
}

/// The header's provider text: the built-in provider's catalogue name
/// ("myXstream") for a built-in action, else the plugin's name (KE-D25).
pub(super) fn provider_name<'a>(
    kind: ActionLabelKind,
    provider: &'a str,
    ctx: &ViewCtx<'a>,
) -> &'a str {
    if kind == ActionLabelKind::Builtin {
        ctx.deck
            .plugins()
            .catalog
            .as_ref()
            .map_or("myXstream", |catalog| {
                catalog.get().builtin.get().name.as_str()
            })
    } else {
        provider
    }
}

/// Conservative compact-header fit estimate. Text receives the flexible
/// width, so its elision happens before the fixed provider badge and tabs.
#[expect(
    clippy::cast_precision_loss,
    reason = "typography tokens are small integer pixel sizes"
)]
pub(super) fn compact_header_wraps(
    name: &str,
    provider: &str,
    width: f32,
    skin: &myxstream_widgets::theme::Skin,
) -> bool {
    let provider = if provider == "built-in" {
        "myXstream"
    } else {
        provider
    };
    let typography = skin.typography();
    let normal = skin.font(Weight::Normal);
    let text = shaped_text_width("KEY 1", normal, typography.caption as f32)
        + shaped_text_width(name, normal, typography.heading as f32)
        + shaped_text_width(provider, normal, typography.body_small as f32)
        + shaped_text_width("built-in", normal, typography.body_small as f32);
    let tabs = ["Appearance", "Action"]
        .into_iter()
        .enumerate()
        .map(|(index, label)| {
            shaped_text_width(label, normal, typography.body as f32)
                + shaped_text_width(&(index + 1).to_string(), normal, typography.body as f32)
        })
        .sum::<f32>()
        + tab_strip_chrome_width(skin, TabsVariant::Strip, true, 2);
    let gaps = skin.metrics().space(6.0) * 3.0 + skin.metrics().space(8.0);
    // Four header items each keep one control-height of breathing room so
    // the flexible action name is not reduced to an unusable sliver.
    let breathing_room = skin.controls().height * 4.0;
    text + tabs + gaps + breathing_room > width
}

/// One `deck.authoring.previewKey` answer, decoded off the async threads.
pub(super) async fn preview_key_face(
    handle: crate::links::deck::Handle,
    params: PreviewKeyParams,
) -> Result<Option<FaceImage>, String> {
    preview_key_details(handle, params)
        .await
        .map(|(face, _title_size_limit)| face)
}

/// One `deck.authoring.previewKey` answer with the native face's title-size
/// ceiling, decoded off the async threads.
pub(super) async fn preview_key_details(
    handle: crate::links::deck::Handle,
    params: PreviewKeyParams,
) -> Result<(Option<FaceImage>, Option<u16>), String> {
    let result = handle
        .call::<PreviewKey>(params)
        .await
        .map_err(|error| deck_error_text(&error))?;
    let title_size_limit = result
        .title_size_limit
        .map(|limit| u16::try_from(limit.get()).unwrap_or(64));
    let Some(image) = result.image else {
        return Ok((None, title_size_limit));
    };
    tokio::task::spawn_blocking(move || {
        FaceImage::decode(image.png(), image.to_wire())
            .map(|face| (Some(face), title_size_limit))
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// The role of a built-in action's category.
pub(super) fn category_role(
    action: &BuiltinAction,
    catalog: Option<&ActionCatalog>,
) -> Option<myxstream_ipc::dto::plugin::catalog::CategoryRole> {
    catalog?
        .get()
        .builtin
        .get()
        .categories
        .as_slice()
        .iter()
        .find(|category| category.id == action.category)
        .map(|category| category.role)
}

/// The glyph id of a `glyph:<id>:<role>[:<style>]` reference, `""` for any
/// other image.
pub(super) fn glyph_id(reference: &str) -> &str {
    reference
        .strip_prefix("glyph:")
        .and_then(|rest| rest.split(':').next())
        .unwrap_or("")
}
