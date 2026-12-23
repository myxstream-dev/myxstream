//! The desk's views: toolbar, mixer column, inspector frame, compact rows
//! and the auxiliary dialogs. Screens never style: every look
//! here is a primitive's, sizes are cited constants or skin spacing.
//!
//! Module map: `desk` composes the surface; `cell`, `input` and `output` compose inspector regions;
//! `overlays` composes compact rows and modal content.

use std::borrow::Cow;

use iced::widget::{Column, Row, Space, column, container, hover, mouse_area, space, stack};
use iced::{Alignment, Element, Length, Padding, Point, Rectangle, mouse};
use myxstream_core::skin::IconSet;
use myxstream_widgets::audio::MatrixCursor;
use myxstream_widgets::audio::{
    CHANNEL_COLOURS, ChannelIconSpec, DuckingGrBar, EffectReorderHandle, FaderEvent,
    IconPickerGrid, LoudnessBars, LoudnessReadings, MatrixEffect, SwatchEvent, XChannelIcon,
    XEffectGraph, XFaderRow, XGainReductionMeter, XMatrix, XSwatchRow, unit_db,
};
use myxstream_widgets::focus::FocusId;
use myxstream_widgets::om::{
    ButtonVariant, NumberRules, OmBadge, OmButton, OmChip, OmDialog, OmDivider, OmEmptyState,
    OmKeyValueList, OmMenu, OmNumberField, OmScrollView, OmSelect, OmSlider, OmSwitch, OmSwitchRow,
    OmTabs, OmTextInput, SelectOption, TabItem, TabsVariant,
};
use myxstream_widgets::semantics::{Role, SemanticWidget, Semantics};
use myxstream_widgets::style::{ChipKind, ChipState};
use myxstream_widgets::text::{Elide, OmSectionLabel, OmText, TextOrientation, TextRole, Wrap};
use myxstream_widgets::value::{MinusSign, format_db, format_db_compact};

use myxstream_ipc::dto::audio::model::{
    DUCKING_ATTACK_MS_MAX, DUCKING_ATTACK_MS_MIN, DUCKING_HOLD_MS_MAX, DUCKING_HOLD_MS_MIN,
    DUCKING_RELEASE_MS_MAX, DUCKING_RELEASE_MS_MIN,
};
use myxstream_ipc::dto::audio::values::{
    BALANCE_MAX, BALANCE_MIN, BoostDbRange, CeilingDbtpRange, DELAY_MS_MAX, DELAY_MS_MIN,
    DuckingDbRange, LimiterReleaseMsRange, LoudnessMode, SendLevelRange, SendPoint, Swatch,
    TargetLufsRange, ThresholdDbfsRange, UnitRange,
};
use myxstream_ipc::types::FloatRange;
use myxstream_mixer::model::{MAX_EFFECTS, parameter_specs};

use super::{
    ADD_INPUT_FOCUS, ADD_OUTPUT_FOCUS, APPLICATION_SELECT_PREFIX, APPLICATION_SELECT_WIDTH,
    APPLICATIONS_FOCUS, APPLICATIONS_WIDTH, APPLICATIONS_WINDOW_MARGIN, AudioDesk,
    COMPACT_EMPTY_HEIGHT, COMPACT_INPUT_ROW_PREFIX, COMPACT_NAME_WIDTH, COMPACT_ROW_HEIGHT,
    COMPACT_ROW_PREFIX, DELETE_PROFILE_CANCEL_FOCUS, DELETE_PROFILE_CONFIRM_FOCUS,
    DELETE_PROFILE_FOCUS, DESK_FOCUS, DIALOG_CLOSE_FOCUS, Dialog, ICON_DIALOG_HEIGHT,
    ICON_DIALOG_WIDTH, ICON_LETTER_FOCUS, ICON_PICKER_FOCUS_SCOPE, ICON_SEARCH_FOCUS,
    ICON_USE_FOCUS, INSPECTOR_RAIL_WIDTH, INSPECTOR_WIDTH, IconTarget, LOAD_PROFILE_CANCEL_FOCUS,
    LOAD_PROFILE_DISCARD_FOCUS, LOAD_PROFILE_SAVE_FOCUS, LevelTarget, MATRIX_FOCUS_SCOPE,
    MATRIX_MARGIN, MenuKind, Message, NAME_SAVE_FOCUS, OpenMenu, PROFILE_FOCUS,
    PROFILE_LABEL_MIN_WIDTH, PROMPT_ACCEPT_FOCUS, PROMPT_CANCEL_FOCUS, PROMPT_FIELD_FOCUS,
    PROMPT_WIDTH, PromptIntent, SAVE_AS_FOCUS, SAVE_FOCUS, SOURCE_CANCEL_FOCUS,
    SOURCE_CONFIRM_FOCUS, SOURCE_SWITCH_WIDTH, Selection, TOOLBAR_INSET_X, TOOLBAR_INSET_Y,
    TOOLBAR_ONE_ROW_MIN_WIDTH, focus, lookup,
};
use super::{DIALOG_PADDING, ICON_FOOTER_HEIGHT, ICON_HEADER_HEIGHT};
use crate::app::ViewCtx;
use crate::model::audio::AudioModel;
use crate::models::overlay::OverlayEntry;
use crate::screens::shell::FRAME_INSET;
use crate::screens::{OverlayContent, Placement};
use crate::vm::audio::{AudioDeskVm, InputVm, OutputVm};

/// The unrouted cell's explanation.
const NOT_ROUTED: &str =
    "This input does not feed this output yet. Routing it creates the send at full level.";

/// Amended 2h Tier-A chain-row geometry.
const EFFECT_ROW_HEIGHT: f32 = 48.0;
/// `XEffectGraph::thumbnail`: every effect header reserves the same 64 × 28
/// visual slot, including effects represented by a non-graph meter glyph.
const EFFECT_THUMBNAIL_WIDTH: f32 = 64.0;
const EFFECT_THUMBNAIL_HEIGHT: f32 = 28.0;
/// The width of the inline effect-add select.
const EFFECT_ADD_SELECT_WIDTH: f32 = 160.0;

/// The one card shell shared by input and output processing. The expanded
/// editor is inset behind a divider; its own token padding keeps every
/// control away from all four card edges.
struct EffectCardHeader<'a> {
    title: Cow<'a, str>,
    subtitle: Cow<'a, str>,
    title_object: String,
    subtitle_object: String,
    leading: Element<'a, Message>,
    trailing: Element<'a, Message>,
}

fn effect_card<'a>(
    object: &str,
    header: EffectCardHeader<'a>,
    expanded: Option<Element<'a, Message>>,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    let inset = ctx.skin.metrics().space(8.0);
    let header_object = format!("{object}:header");
    let title_column = column![
        OmText::new(header.title, ctx.skin)
            .bold()
            .object_name(header.title_object)
            .width(Length::Fill),
        OmText::new(header.subtitle, ctx.skin)
            .role(TextRole::BodySmall)
            .color(ctx.skin.roles().text_secondary)
            .elide(Elide::Right)
            .width(Length::Fill)
            .object_name(header.subtitle_object),
    ]
    .width(Length::Fill);
    let header = semantic(
        "XEffectCardHeader",
        &header_object,
        Role::Group,
        Row::new()
            .push(header.leading)
            .push(title_column)
            .push(header.trailing)
            .spacing(ctx.skin.metrics().space(6.0))
            .align_y(Alignment::Center)
            .height(Length::Fixed(EFFECT_ROW_HEIGHT)),
    );
    let mut content = Column::new().push(header).spacing(inset);
    if let Some(editor) = expanded {
        content = content
            .push(OmDivider::new(ctx.skin))
            .push(container(editor).padding(inset).width(Length::Fill));
    }
    semantic(
        "XEffectCard",
        object,
        Role::Group,
        OmChip::new(
            container(content).padding(inset).width(Length::Fill),
            ChipKind::OverlayPanel,
            ctx.skin,
        ),
    )
}

/// The list shell shared by both inspector sides. Cards and the add row own
/// their content, while this component owns their vertical rhythm and
/// semantic identity.
fn effect_list<'a>(
    object: &str,
    title: &'static str,
    content: impl Into<Element<'a, Message>>,
    ctx: &ViewCtx<'a>,
) -> Element<'a, Message> {
    semantic(
        "XEffectList",
        object,
        Role::Group,
        section(title, content, ctx),
    )
}

fn effect_switch<'a>(
    object: &str,
    accessible_name: impl Into<String>,
    checked: bool,
    change: impl Fn(bool) -> Message + 'a,
    ctx: &ViewCtx<'a>,
) -> OmSwitch<'a, Message> {
    let id = focus(object);
    OmSwitch::new(checked, ctx.skin)
        .small(true)
        .object_name(object)
        .accessible_name(accessible_name)
        .focus(id.clone(), ctx.focus.is_focused(&id)) // clone: the switch owns the id still queried for its ring.
        .ring_visible(ctx.focus.shows_ring(&id))
        .on_toggle(change)
}

mod cell;
mod desk;
mod input;
mod output;
mod overlays;
use cell::{
    form_field, inspector, matrix, number, section, slider_number, swatch_name, swatch_value,
    switch,
};
pub(super) use cell::{output_effect_options, send_point_options};
pub(super) use desk::{
    application_options, desk, ducking_trigger_options, effect_add_options, input_source_options,
    output_device_options, profile_options,
};
use desk::{button, semantic, swallow};
use input::{identity_fields, input_details};
use output::{inspector_footer, output_details};
pub(super) use overlays::{compact_rows, overlay};
