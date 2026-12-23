//! Control editor forms, previews, state rails and gesture views.
//! `panels` holds docked panels, container children and editor framing.
//! `appearance` holds key and dial appearance forms and previews.
//! `actions` holds state rail, action, gesture and footer views.

use super::{
    ActionCatalog, ActionLabelKind, Alignment, BuiltinAction, ButtonVariant, CheckboxSpec,
    ChipKind, ColorOrTheme, ColourField, Column, ContainerAcceptance, ContainerSlot, ControlSpec,
    Controller, DeckLinkState, Element, Elide, FaceRead, FieldTab, FieldZone, FocusId,
    GESTURE_LIST_WIDTH, Int, KEY_SHEET_WIDTH, Length, MenuKind, Message, NestedControlSpec,
    NumberRules, OmBadge, OmButton, OmChip, OmEmptyState, OmNumberField, OmPanel, OmPanelCard,
    OmScrollView, OmSectionLabel, OmSelect, OmTabs, OmText, OmTextInput, Patch, ROOT_NAME, Role,
    RouteMessage, SaveState, SelectOption, SemanticWidget, Semantics, Space, State, StateRow,
    StoredGesture, Tab, TabItem, TabsVariant, TextRole, ViewCtx, Wrap, XGestureList, XKeyStateRail,
    action_badge, action_labels, action_ref_description, action_ref_labels, action_zone,
    alignment_value, appearance_pair, appearance_zone, builtin_action, builtin_for_action, cell,
    checkbox_enabled, child_required_summary, child_setting_summary, column_gutter,
    compact_header_wraps, container, content_row, dial_action_head, dial_gesture_rows,
    editor_action_name, editor_header, editor_schema, focus, font_value, gesture_action, inspector,
    label_gap, menu_options, milliseconds_as_seconds, nested_settings, option_preview_native,
    plugin_action, plugin_action_for_ref, plugin_child, provider_name, route_children, schema_form,
    toggle_button, zone_header,
};
use iced::widget::row;
use myxstream_widgets::fields::editor_layout;

mod actions;
mod appearance;
mod panels;
