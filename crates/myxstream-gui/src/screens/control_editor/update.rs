//! Control editor state transitions, validation, live edits and picker effects.
//! `lifecycle` holds editor mounting, model synchronisation and form lifecycle methods.
//! `projection` holds state, preview, thumbnail and live-edit projection methods.
//! `fields` holds field, confirmation and route editing methods.
//! `pickers` holds icon, sound, menu and colour picker methods.

use super::{
    ActionCatalog, AppearanceMenu, BoundedVec, BuiltinAction, COLOUR_ID, CONFIRM_ID, ColourEvent,
    ColourField, ColourOutcome, ColourPickerState, Confirmation, ControlClear, ControlInput,
    ControlSet, ControlSpec, Controller, DeckLinkState, Duration, EditOp, EditorEvent,
    EditorSelection, EntryId, FIELD_MENU_ID, FaceImage, FaceRead, FieldMsg, FieldOutput,
    FieldOwner, FileDialogKind, FocusId, GestureChoiceSpec, GestureRowVm, GestureVm, GesturesSpec,
    HotkeyPreset, ICON_CONFIRM_ID, ICONS_ID, IconLibraryEvent, IconPack, JsonObject,
    KEY_PREVIEW_DELAY, LIVE_WAIT_BOUND, LibraryEffect, LibrarySize, ListDesktopApplications,
    ListHotkeyPresets, LiveEdit, LiveEditOp, LiveEditParams, LivePreviewWait, MENU_ID, MenuEvent,
    MenuKind, MenuPart, MenuRow, MenuState, Message, NamedRow, NoParams, OmMenu, OmSelect, OmTabs,
    OptionPreviews, OverlayEntry, OverlayKind, PackIdParams, PackRemove, PackSource, PackageId,
    PageNumber, Patch, PreviewIdentity, PreviewKeyParams, PreviewOptions, PreviewOptionsParams,
    PreviewSound, ProbeCommandPaths, ProbeCommandPathsParams, QueuedEdit, ROUTE_ID, Rectangle,
    Revision, RootCtx, RouteMessage, RouteState, SOUND_ID, SaveState, Screen, ScreenDue, ScreenKey,
    SelectOption, SettingKey, Settings, SlotKind, SoundChoice, SoundEffect, SoundEvent, SoundFile,
    SoundFileParams, SoundId, SoundLibraryState, SoundOption, SoundParams, SoundPreviewParams,
    SoundSession, State, StateIndex, StateInput, StateRailRowVm, StateRailVm, StopSoundPreview,
    StoredGesture, TEXT_COMMIT_DELAY, Tab, Task, TitleAlignment, View, WriteFailure, WriteIdentity,
    action_labels, alignment_value, apply_route_message, builtin_action, builtin_for_action,
    category_glyph_role, category_role, deck_error_text, declared_choice, decode_preview,
    double_press_note, editor_schema, effective_states, face_reads, field_dialog, focus,
    font_value, gesture_action, gesture_projection, glyph_id, hotkey_text, inspector,
    load_icon_rows, load_library_names, menu_rows, nested_settings, option_preview_native,
    plugin_action, plugin_action_for_ref, preview_key_details, preview_key_face, route_child_row,
    route_children, route_sheet, same_parent_control, schema_form, secondary_gesture_rows,
    selected_control, send_live_edit, state_names, state_rail_projection, stored_settings,
    update_gesture_action, update_route_child, write_key,
};

mod fields;
mod lifecycle;
mod pickers;
mod projection;
