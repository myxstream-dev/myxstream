//! Icon, sound, menu and colour picker methods.

use myxstream_actions::{
    manifest::ContainerAcceptance,
    presentation::{KeyFaceField, LegacyFaceField, WheelFace},
};
use myxstream_core::values::{ColorOrTheme, DeckColourRole, FaceBackground, HexColor, PlateColour};
use myxstream_widgets::om::MenuPreview;

use super::{
    ActionCatalog, AppearanceMenu, BuiltinAction, COLOUR_ID, ColourEvent, ColourField,
    ColourOutcome, ColourPickerState, EntryId, FieldMsg, FieldOwner, FileDialogKind,
    ICON_CONFIRM_ID, ICONS_ID, IconPack, LibraryEffect, LibrarySize, MENU_ID, MenuEvent, MenuKind,
    MenuRow, MenuState, Message, NoParams, OmSelect, OverlayEntry, OverlayKind, PackIdParams,
    PackRemove, PackSource, PackageId, PreviewSound, Rectangle, RootCtx, SOUND_ID, Screen,
    ScreenKey, SelectOption, Settings, SlotKind, SoundChoice, SoundEffect, SoundEvent, SoundFile,
    SoundFileParams, SoundId, SoundLibraryState, SoundOption, SoundParams, SoundPreviewParams,
    SoundSession, State, StopSoundPreview, StoredGesture, Task, action_labels, alignment_value,
    builtin_action, deck_error_text, declared_choice, decode_preview, focus, font_value,
    load_icon_rows, menu_rows,
};

impl State {
    /// Mirrors the deck model's pack list into the open library and runs
    /// what that asks for (the first open pack's icons). With no list yet,
    /// `request` (the library opening) fetches it, once.
    pub(super) fn sync_icon_packs(
        &mut self,
        request: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(packs) = ctx.deck().model().icon_packs.as_ref() else {
            if request && let Some(handle) = ctx.deck().handle() {
                let _queued = handle.load_icon_packs();
            }
            return Task::none();
        };
        let packs = packs
            .iter()
            .map(|pack| {
                let pack = pack.parts();
                IconPack {
                    id: pack.id.as_str().to_owned(),
                    name: pack.name.as_str().to_owned(),
                    source: match pack.source {
                        myxstream_ipc::dto::deck::asset::PackSource::Bundled => PackSource::Bundled,
                        myxstream_ipc::dto::deck::asset::PackSource::Imported => {
                            PackSource::Imported
                        }
                    },
                    icon_count: usize::try_from(pack.icon_count.get()).unwrap_or_default(),
                    removable: pack.removable,
                }
            })
            .collect();
        let effects = self.icons.set_packs(packs);
        self.icon_effects(effects, ctx)
    }

    /// Hosts the library's 420 × 150 "Remove icon pack" confirmation above
    /// it while one is asked.
    pub(in crate::screens::control_editor) fn sync_icon_confirm(&mut self, ctx: &mut RootCtx<'_>) {
        let asked = self.icons.is_open() && self.icons.remove_confirm().is_some();
        if asked && self.icon_confirm.is_none() {
            let mut entry = OverlayEntry::new(
                EntryId::new(ICON_CONFIRM_ID),
                ScreenKey::Editor,
                OverlayKind::Dialog,
            )
            .route("control.editor.icons.remove")
            .semantics_root("iconPackRemoveConfirm")
            .initial_focus(myxstream_widgets::pickers::icon_library::focus::confirm_cancel());
            if let Some(library) = &self.icon_entry {
                // clone: the confirmation is a child of the library.
                entry = entry.owner_entry(library.clone());
            }
            self.icon_confirm = Some(ctx.open_overlay(entry));
        } else if !asked && let Some(entry) = self.icon_confirm.take() {
            ctx.close_overlay(entry);
        }
    }

    pub(in crate::screens::control_editor) fn open_icons(
        &mut self,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        ctx.refresh_clipboard();
        let packs = self.sync_icon_packs(true, ctx);
        // A state at its default image highlights no tile.
        let at_default =
            self.at_default_image(self.selected_index, ctx.deck().plugins().catalog.as_ref());
        let current = self
            .selected_state()
            .and_then(|state| state.image.as_ref())
            .filter(|_| !at_default)
            .map_or("", |image| image.as_str())
            .to_owned();
        // "Key n · <action>".
        let action_name = self.draft.as_ref().map_or_else(String::new, |draft| {
            let plugins = ctx.deck().plugins();
            action_labels(
                draft,
                plugins.catalog.as_ref(),
                &plugins.packages,
                plugins.loaded,
            )
            .0
            .to_owned()
        });
        let context = format!("{} · {}", self.slot_label(), action_name);
        let effects = self.icons.open(context, current, LibrarySize::Medium);
        let entry = OverlayEntry::new(
            EntryId::new(ICONS_ID),
            ScreenKey::Editor,
            OverlayKind::Dialog,
        )
        .route("control.editor.icons")
        .semantics_root("keyIconLibrary")
        .initial_focus(myxstream_widgets::pickers::icon_library::focus::search());
        self.icon_entry = Some(ctx.open_overlay(entry));
        Task::batch([packs, self.icon_effects(effects, ctx)])
    }

    pub(super) fn open_sound(
        &mut self,
        owner: FieldOwner,
        context: &str,
        sound_key: String,
        file_key: String,
        options: Vec<(String, String)>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let settings = match owner {
            FieldOwner::Main => &self.canonical,
            FieldOwner::RouteChild => self
                .route
                .as_ref()
                .map_or(&self.canonical, |(_, route)| &route.canonical),
            FieldOwner::Gesture => &self.gesture_canonical,
        };
        let sound = settings
            .get(&sound_key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        let file = settings
            .get(&file_key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        let context = format!("{} · {context}", self.slot_label());
        let state = SoundLibraryState::open(
            context,
            options
                .into_iter()
                .map(|(id, name)| SoundOption { id, name })
                .collect(),
            sound.as_deref(),
            file.as_deref(),
        );
        let mut entry = OverlayEntry::new(
            EntryId::new(SOUND_ID),
            ScreenKey::Editor,
            OverlayKind::Dialog,
        )
        .route("control.editor.sound")
        .semantics_root("soundLibrary")
        .initial_focus(myxstream_widgets::pickers::sound_library::focus::search());
        if owner == FieldOwner::RouteChild
            && let Some((route, _)) = &self.route
        {
            // clone: the overlay owns its route-sheet entry identity.
            entry = entry.owner_entry(route.clone());
        }
        let entry = ctx.open_overlay(entry);
        self.sound = Some(SoundSession {
            entry,
            state,
            owner,
            sound_key,
            file_key,
        });
        Task::none()
    }

    pub(in crate::screens::control_editor) fn sound_event(
        &mut self,
        event: SoundEvent,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some(sound) = &mut self.sound else {
            return Task::none();
        };
        let effects = sound.state.update(event);
        self.sound_effects(effects, ctx)
    }

    pub(in crate::screens::control_editor) fn sound_effects(
        &mut self,
        effects: Vec<SoundEffect>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let mut tasks = Vec::new();
        for effect in effects {
            match effect {
                SoundEffect::Preview(choice) => {
                    if let Some(sound) = &mut self.sound {
                        sound.state.preview_started();
                    }
                    let Some(handle) = ctx.deck().handle().cloned() else {
                        if let Some(sound) = &mut self.sound {
                            sound
                                .state
                                .preview_failed("Control service unavailable.".to_owned());
                        }
                        continue;
                    };
                    let params = match choice {
                        SoundChoice::BuiltIn(option) => {
                            let Ok(sound) = SoundId::new(option.id) else {
                                continue;
                            };
                            SoundPreviewParams::Sound(SoundParams { sound })
                        }
                        SoundChoice::File(file) => {
                            let Ok(file) = SoundFile::new(file) else {
                                continue;
                            };
                            SoundPreviewParams::File(SoundFileParams { file })
                        }
                    };
                    tasks.push(Task::perform(
                        handle.call::<PreviewSound>(params),
                        |result| {
                            Message::SoundPreviewed(
                                result.map(|_| ()).map_err(|error| deck_error_text(&error)),
                            )
                        },
                    ));
                }
                SoundEffect::Apply(choice) => {
                    let (session, stop) = self.take_sound_session(ctx, true);
                    tasks.push(stop);
                    let Some(session) = session else {
                        continue;
                    };
                    let (remove, set_key, value) = match choice {
                        SoundChoice::BuiltIn(option) => (
                            session.file_key,
                            session.sound_key,
                            serde_json::Value::String(option.id),
                        ),
                        SoundChoice::File(path) => (
                            session.sound_key,
                            session.file_key,
                            serde_json::Value::String(path),
                        ),
                    };
                    let apply =
                        |state: &mut Self, message, ctx: &mut RootCtx<'_>| match session.owner {
                            FieldOwner::Main => state.apply_field(message, ctx),
                            FieldOwner::RouteChild => state.apply_route_field(message, ctx),
                            FieldOwner::Gesture => state.apply_gesture_field(message, ctx),
                        };
                    tasks.push(apply(self, FieldMsg::Remove(remove), ctx));
                    tasks.push(apply(self, FieldMsg::Set(set_key, value), ctx));
                }
                SoundEffect::ChooseFile => {
                    self.sound_file_pending = true;
                    // clone: the native dialogue owns the overlay entry that opened it.
                    let owner = self.sound.as_ref().map(|sound| sound.entry.clone());
                    ctx.choose_file(FileDialogKind::SoundFile, owner);
                }
                SoundEffect::StopAndClose => {
                    tasks.push(self.take_sound_session(ctx, true).1);
                }
                SoundEffect::Focus(id) => ctx.focus_text_input(id),
            }
        }
        Task::batch(tasks)
    }

    pub(in crate::screens::control_editor) fn take_sound_session(
        &mut self,
        ctx: &mut RootCtx<'_>,
        close_overlay: bool,
    ) -> (Option<SoundSession>, Task<Message>) {
        let session = self.sound.take();
        self.sound_file_pending = false;
        if close_overlay && let Some(sound) = &session {
            // clone: the overlay manager owns the entry while the caller retains picker state.
            ctx.close_overlay_quietly(sound.entry.clone());
        }
        let stop = if session.is_some() {
            Self::stop_sound_preview(ctx)
        } else {
            Task::none()
        };
        (session, stop)
    }

    pub(super) fn stop_sound_preview(ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some(handle) = ctx.deck().handle().cloned() else {
            return Task::none();
        };
        Task::perform(handle.call::<StopSoundPreview>(NoParams {}), |result| {
            Message::SoundPreviewed(result.map(|_| ()).map_err(|error| deck_error_text(&error)))
        })
    }

    pub(in crate::screens::control_editor) fn icon_effects(
        &mut self,
        effects: Vec<LibraryEffect>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let mut tasks = Vec::new();
        for effect in effects {
            match effect {
                LibraryEffect::RequestPack(pack) => {
                    let Some(handle) = ctx.deck().handle().cloned() else {
                        self.icons.set_pack_error(&pack, "Offline");
                        continue;
                    };
                    tasks.push(Task::perform(
                        // clone: the request and its completion message each own the pack id.
                        load_icon_rows(handle, pack.clone()),
                        move |result| Message::IconRows(pack, result),
                    ));
                }
                LibraryEffect::Apply(row) => {
                    // A library choice supersedes any file/clipboard import still in flight.
                    self.invalidate_import();
                    if let Ok(image) =
                        myxstream_ipc::dto::deck::layout::StateImage::new(row.reference)
                    {
                        self.update_selected_state(|state| state.image = Some(image));
                        tasks.push(self.mark_edited(true, ctx));
                    }
                    if let Some(entry) = self.icon_entry.take() {
                        ctx.close_overlay(entry);
                    }
                    self.icons.close();
                }
                LibraryEffect::Install => {
                    // clone: the native dialogue retains its icon-library overlay owner.
                    ctx.choose_file(FileDialogKind::IconPack, self.icon_entry.clone());
                }
                LibraryEffect::Close => {
                    if let Some(entry) = self.icon_entry.take() {
                        ctx.close_overlay(entry);
                    }
                    self.icons.close();
                }
                LibraryEffect::Focus(id) => ctx.focus_text_input(id),
                LibraryEffect::DecodePreviews {
                    pack,
                    generation,
                    previews,
                } => {
                    for (index, bytes) in previews {
                        // clone: every independently scheduled decoder owns its pack id.
                        let pack = pack.clone();
                        tasks.push(Task::perform(
                            async move {
                                tokio::task::spawn_blocking(move || decode_preview(&bytes))
                                    .await
                                    .ok()
                                    .flatten()
                            },
                            move |preview| Message::IconPreview {
                                // clone: callback invocations must retain their captured pack id.
                                pack: pack.clone(),
                                generation,
                                index,
                                preview,
                            },
                        ));
                    }
                }
                LibraryEffect::Remove(pack) => {
                    let Some(handle) = ctx.deck().handle().cloned() else {
                        self.icons.set_status("Offline");
                        continue;
                    };
                    let Ok(pack_id) = PackageId::new(pack) else {
                        self.icons.set_status("The icon pack identity is invalid");
                        continue;
                    };
                    self.icons.set_busy(true);
                    tasks.push(Task::perform(
                        handle.call::<PackRemove>(PackIdParams { pack_id }),
                        |result| {
                            Message::IconPackRemoved(result.map_or_else(
                                |error| Err(deck_error_text(&error)),
                                |result| Ok(result.pack_id.as_str().to_owned()),
                            ))
                        },
                    ));
                }
                LibraryEffect::Size(_) => {}
            }
        }
        Task::batch(tasks)
    }

    pub(in crate::screens::control_editor) fn menu_selected(
        &self,
        kind: MenuKind,
        catalog: Option<&ActionCatalog>,
    ) -> Option<String> {
        match kind {
            MenuKind::Icon | MenuKind::DialMore => None,
            MenuKind::Position => Some(alignment_value(self.selected_state()).to_owned()),
            MenuKind::Font => Some(font_value(self.selected_state()).to_owned()),
            MenuKind::Background => Some(self.face_background_value(catalog).to_owned()),
            MenuKind::PlateColour => self.selected_plate(catalog).map(|plate| match plate {
                PlateColour::Role(role) => role.as_str().to_owned(),
                PlateColour::Custom(hex) => hex.to_string(),
            }),
            MenuKind::GestureDouble | MenuKind::GestureHold => kind
                .gesture_slot()
                .map(|slot| self.stored_choice(slot).unwrap_or_default().to_owned()),
        }
    }

    /// Present the old appearance selections without rewriting
    /// the binding. The action's former default is labelled Themed.
    fn effective_face_background(&self, catalog: Option<&ActionCatalog>) -> FaceBackground {
        let state = self.selected_state();
        let background = state
            .and_then(|state| state.background_colour)
            .unwrap_or_default();
        if !matches!(background, FaceBackground::Legacy(_)) {
            return background;
        }
        let Some(draft) = &self.draft else {
            return FaceBackground::Themed;
        };
        let child = self
            .selection
            .as_ref()
            .and_then(|selection| selection.child)
            .and_then(|index| super::route_children(draft).get(index));
        let settings = child
            .and_then(|_| self.route.as_ref().map(|(_, route)| &route.canonical))
            .unwrap_or(&self.canonical);
        let action = self.shown_action(catalog);
        let wheel = self.shown_wheel_face(catalog);
        let controller = if wheel == WheelFace::StandaloneDial {
            super::Controller::Encoder
        } else {
            child.map_or(draft.controller, |child| child.controller)
        };
        let chosen_image = state
            .and_then(|state| state.image.as_ref())
            .is_some_and(|image| !image.as_str().is_empty())
            && !self.at_default_image(self.selected_index, catalog);
        let field = if action.is_some_and(|action| {
            action.key_face_field == Some(KeyFaceField::FilledText)
                && self.navigation_face_is_present(action, settings)
        }) {
            LegacyFaceField::for_text(true)
        } else if controller == super::Controller::Encoder
            && super::plugin_action_for_ref(
                child.map_or(&draft.action, |child| &child.action),
                catalog,
            )
            .is_some()
        {
            // SDK encoders have a layout even when the manifest leaves it out.
            LegacyFaceField::Face
        } else {
            LegacyFaceField::for_control(controller, !self.full_appearance(), wheel)
        };
        if let FaceBackground::Legacy(colour) = field.background(background, chosen_image)
            && let Ok(plate) = PlateColour::try_from(colour)
        {
            return FaceBackground::Plate(plate);
        }
        action.map_or(FaceBackground::Themed, |action| {
            Self::legacy_face_settings(action, settings, controller, chosen_image)
        })
    }

    /// Filled navigation text needs a current page or a resolvable target
    /// in the provider's page list. Missing pages leave the ordinary key.
    fn navigation_face_is_present(&self, action: &BuiltinAction, settings: &Settings) -> bool {
        let page = match action.unconfigured_field.as_ref() {
            Some(key) => settings
                .get(key.as_str())
                .and_then(serde_json::Value::as_str),
            None => self
                .selection
                .as_ref()
                .map(|selection| selection.page.as_str()),
        };
        page.is_some_and(|id| self.sources.pages.iter().any(|page| page.id == id))
    }

    /// The selected child's drawing in its parent's Action Wheel.
    pub(in crate::screens::control_editor) fn shown_wheel_face(
        &self,
        catalog: Option<&ActionCatalog>,
    ) -> WheelFace {
        let Some((draft, index)) = self.draft.as_ref().zip(
            self.selection
                .as_ref()
                .and_then(|selection| selection.child),
        ) else {
            return WheelFace::Card;
        };
        if super::route_children(draft).get(index).is_some()
            && super::builtin_action(draft, catalog)
                .and_then(|parent| parent.children.as_ref())
                .is_some_and(|children| {
                    children.children().accepts == ContainerAcceptance::ActionWheel
                })
        {
            self.shown_action(catalog)
                .and_then(|action| action.wheel_face)
                .unwrap_or_default()
        } else {
            WheelFace::Card
        }
    }

    fn legacy_face_settings(
        action: &BuiltinAction,
        settings: &Settings,
        controller: super::Controller,
        chosen_image: bool,
    ) -> FaceBackground {
        let schema = action.settings.schema();
        let Some(field) = schema.fields().iter().find(|field| {
            field.hidden
                && field.key.as_deref() == Some("background")
                && field.applies_to(controller)
                && !(controller == super::Controller::Keypad
                    && chosen_image
                    && field.hide_with_image)
        }) else {
            return FaceBackground::Themed;
        };
        let default = field.default.as_ref().and_then(serde_json::Value::as_str);
        let background = settings
            .get("background")
            .and_then(serde_json::Value::as_str)
            .or(default);
        match background {
            Some("transparent") if background != default => FaceBackground::Transparent,
            Some("plate") => {
                let default_role = schema
                    .fields()
                    .iter()
                    .find(|field| {
                        field.key.as_deref() == Some("plateColour") && field.applies_to(controller)
                    })
                    .and_then(|field| field.default.as_ref())
                    .and_then(serde_json::Value::as_str)
                    .and_then(DeckColourRole::parse)
                    .unwrap_or(DeckColourRole::KeyGround);
                let role = settings
                    .get("plateColour")
                    .and_then(serde_json::Value::as_str)
                    .and_then(DeckColourRole::parse)
                    .unwrap_or(default_role);
                if background == default && role == default_role {
                    FaceBackground::Themed
                } else {
                    FaceBackground::Plate(PlateColour::Role(role))
                }
            }
            _ => FaceBackground::Themed,
        }
    }

    pub(in crate::screens::control_editor) fn face_background_value(
        &self,
        catalog: Option<&ActionCatalog>,
    ) -> &'static str {
        match self.effective_face_background(catalog) {
            FaceBackground::Legacy(_) | FaceBackground::Themed => "themed",
            FaceBackground::Plate(_) => "plate",
            FaceBackground::Transparent => "transparent",
        }
    }

    pub(in crate::screens::control_editor) fn selected_plate(
        &self,
        catalog: Option<&ActionCatalog>,
    ) -> Option<PlateColour> {
        match self.effective_face_background(catalog) {
            FaceBackground::Plate(plate) => Some(plate),
            _ => None,
        }
    }

    pub(in crate::screens::control_editor) fn plate_role_colour(
        &self,
        role: DeckColourRole,
    ) -> myxstream_core::skin::Color {
        let theme = self
            .sources
            .deck_theme
            .as_ref()
            .unwrap_or_else(|| myxstream_artwork::DeckTheme::neutral_ref());
        myxstream_artwork::deck_colour(role, &theme.keys)
    }

    pub(in crate::screens::control_editor) const fn plate_role_label(
        &self,
        role: DeckColourRole,
    ) -> &'static str {
        if self.sources.neutral_palette {
            role.neutral_label()
        } else {
            role.label()
        }
    }

    fn set_face_background(
        &mut self,
        background: FaceBackground,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        if self
            .selected_state()
            .and_then(|state| state.background_colour)
            == Some(background)
        {
            return Task::none();
        }
        self.update_selected_state(|state| state.background_colour = Some(background));
        self.mark_edited(false, ctx)
    }

    /// The declared choice stored in a gesture slot, if any.
    pub(in crate::screens::control_editor) fn stored_choice(&self, slot: usize) -> Option<&str> {
        let gestures = self.draft.as_ref()?.gestures.as_ref()?;
        let gesture = match slot {
            1 => gestures.double_press.as_ref(),
            2 => gestures.hold.as_ref(),
            _ => None,
        }?;
        match gesture {
            StoredGesture::Choice(choice) => Some(choice.choice.as_str()),
            StoredGesture::Action(_) => None,
        }
    }

    /// Whether a gesture slot's card and Remove manage it instead of a
    /// choice select: it holds a stored gesture action, or a choice
    /// the action does not declare in that slot.
    pub(in crate::screens::control_editor) fn card_managed(
        &self,
        slot: usize,
        catalog: Option<&ActionCatalog>,
    ) -> bool {
        let Some(draft) = self.draft.as_ref() else {
            return false;
        };
        let gesture = draft.gestures.as_ref().and_then(|gestures| match slot {
            1 => gestures.double_press.as_ref(),
            2 => gestures.hold.as_ref(),
            _ => None,
        });
        match gesture {
            Some(StoredGesture::Action(_)) => true,
            Some(StoredGesture::Choice(choice)) => {
                !declared_choice(builtin_action(draft, catalog), slot, choice.choice.as_str())
            }
            None => false,
        }
    }

    /// A gesture slot's select options: `Nothing`, then the Press action's
    /// declared choices in manifest order ("Nothing · Hold to mute").
    pub(in crate::screens::control_editor) fn gesture_options(
        &self,
        slot: usize,
        catalog: Option<&ActionCatalog>,
    ) -> Vec<SelectOption<'static>> {
        let choices = self
            .draft
            .as_ref()
            .and_then(|draft| builtin_action(draft, catalog))
            .map(|action| {
                let choices = action.gestures.choices();
                match slot {
                    1 => choices.double.as_slice(),
                    2 => choices.hold.as_slice(),
                    _ => &[],
                }
            })
            .unwrap_or_default();
        if choices.is_empty() {
            return Vec::new();
        }
        std::iter::once(SelectOption::new("", "Nothing"))
            .chain(
                choices
                    .iter()
                    // clone: the select owns its rows beyond the catalogue borrow.
                    .map(|choice| SelectOption::new(choice.id.clone(), choice.label.clone())),
            )
            .collect()
    }

    /// A popup's rows; a gesture select's come from the catalogue.
    pub(in crate::screens::control_editor) fn menu_rows_for(
        &self,
        kind: MenuKind,
        clipboard: bool,
        catalog: Option<&ActionCatalog>,
    ) -> Vec<MenuRow<'static>> {
        if kind == MenuKind::PlateColour {
            return DeckColourRole::ALL
                .into_iter()
                .map(|role| {
                    MenuRow::new(self.plate_role_label(role), role.as_str()).preview(
                        MenuPreview::colour(myxstream_widgets::theme::iced_color(
                            self.plate_role_colour(role),
                        )),
                    )
                })
                .chain(std::iter::once(MenuRow::new("Custom…", "custom")))
                .collect();
        }
        match kind.gesture_slot() {
            Some(slot) => OmSelect::<Message>::menu_rows(&self.gesture_options(slot, catalog)),
            None => menu_rows(kind, clipboard),
        }
    }

    /// Opens the icon menu (`openIconMenu`) or a Position/Font select's
    /// menu as an editor popup that returns focus to its opener.
    pub(in crate::screens::control_editor) fn open_menu(
        &mut self,
        kind: MenuKind,
        anchor: Option<Rectangle>,
        ctx: &mut RootCtx<'_>,
    ) {
        if self.draft.is_none() {
            return;
        }
        if let Some(menu) = self.menu.take() {
            ctx.close_overlay_quietly(menu.entry);
        }
        if kind == MenuKind::Icon {
            ctx.refresh_clipboard();
        }
        let rows = self.menu_rows_for(kind, true, ctx.deck().plugins().catalog.as_ref());
        let state = MenuState::shown(
            &rows,
            self.menu_selected(kind, ctx.deck().plugins().catalog.as_ref())
                .as_deref(),
        );
        let entry = OverlayEntry::new(EntryId::new(MENU_ID), ScreenKey::Editor, OverlayKind::Popup)
            .route("control.editor.menu")
            .semantics_root(kind.object_name())
            .opener(Some(focus(kind.opener())), None);
        let entry = ctx.open_overlay(entry);
        self.menu = Some(AppearanceMenu {
            entry,
            kind,
            anchor,
            state,
        });
    }

    /// A menu row closes the menu first, then triggers.
    pub(in crate::screens::control_editor) fn menu_event(
        &mut self,
        kind: MenuKind,
        event: MenuEvent,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        match event {
            MenuEvent::State(state) => {
                if let Some(menu) = &mut self.menu {
                    menu.state = state;
                }
                Task::none()
            }
            MenuEvent::Close => {
                if let Some(menu) = self.menu.take() {
                    ctx.close_overlay(menu.entry);
                }
                Task::none()
            }
            MenuEvent::Triggered { value, .. } => {
                if let Some(menu) = self.menu.take() {
                    ctx.close_overlay(menu.entry);
                }
                if matches!(kind, MenuKind::Background | MenuKind::PlateColour)
                    && self
                        .menu_selected(kind, ctx.deck().plugins().catalog.as_ref())
                        .as_deref()
                        == Some(value.as_str())
                {
                    return Task::none();
                }
                let message = match (kind, value.as_str()) {
                    (MenuKind::Icon, "library") => Message::OpenIcons,
                    (MenuKind::Icon, "file") => Message::ChooseImage,
                    (MenuKind::Icon, "clipboard") => Message::PasteImage,
                    (MenuKind::Position, _) => Message::Alignment(value),
                    (MenuKind::Font, _) => Message::Font(value),
                    (MenuKind::Background, "themed") => {
                        return self.set_face_background(FaceBackground::Themed, ctx);
                    }
                    (MenuKind::Background, "plate") => {
                        let plate = self
                            .selected_plate(ctx.deck().plugins().catalog.as_ref())
                            .unwrap_or(PlateColour::Role(DeckColourRole::KeyGround));
                        return self.set_face_background(FaceBackground::Plate(plate), ctx);
                    }
                    (MenuKind::Background, "transparent") => {
                        return self.set_face_background(FaceBackground::Transparent, ctx);
                    }
                    (MenuKind::PlateColour, "custom") => Message::OpenColour(ColourField::Plate),
                    (MenuKind::PlateColour, value) => {
                        if let Some(role) = DeckColourRole::parse(value) {
                            return self.set_face_background(
                                FaceBackground::Plate(PlateColour::Role(role)),
                                ctx,
                            );
                        }
                        return Task::none();
                    }
                    (MenuKind::DialMore, "audio-desk") => Message::ShowInAudioDesk,
                    (MenuKind::GestureDouble | MenuKind::GestureHold, choice) => {
                        let Some(slot) = kind.gesture_slot() else {
                            return Task::none();
                        };
                        // The select's current value changes nothing.
                        if self.stored_choice(slot).unwrap_or_default() == choice {
                            return Task::none();
                        }
                        if choice.is_empty() {
                            Message::RemoveGesture(slot)
                        } else {
                            Message::ChooseGestureChoice {
                                slot,
                                choice: choice.to_owned(),
                            }
                        }
                    }
                    (MenuKind::Icon | MenuKind::DialMore | MenuKind::Background, _) => {
                        return Task::none();
                    }
                };
                self.update(message, ctx)
            }
        }
    }

    pub(in crate::screens::control_editor) fn open_colour(
        &mut self,
        field: ColourField,
        ctx: &mut RootCtx<'_>,
    ) {
        let Some(state) = self.selected_state() else {
            return;
        };
        let value = match field {
            ColourField::Foreground => state.colour,
            ColourField::Plate => self
                .selected_plate(ctx.deck().plugins().catalog.as_ref())
                .map(ColorOrTheme::from),
            ColourField::Background | ColourField::PageBackground => state
                .background_colour
                .and_then(|background| match background {
                    FaceBackground::Legacy(colour) => Some(colour),
                    _ => None,
                }),
        }
        .unwrap_or(myxstream_ipc::types::ColorOrTheme::Theme);
        let Some(theme) = self.sources.deck_theme.as_ref() else {
            return;
        };
        let allow_theme = matches!(field, ColourField::Foreground | ColourField::Background)
            && self.selection.as_ref().is_some_and(|selection| {
                matches!(selection.slot.kind, SlotKind::Key | SlotKind::Dial)
            });
        let picker =
            ColourPickerState::open(field, self.slot_label(), value, allow_theme, &theme.keys);
        let entry = OverlayEntry::new(
            EntryId::new(COLOUR_ID),
            ScreenKey::Editor,
            OverlayKind::Dialog,
        )
        .route("control.editor.colour")
        .semantics_root("keyColourPicker")
        .initial_focus(myxstream_widgets::pickers::colour::focus::swatches());
        let id = ctx.open_overlay(entry);
        self.colour = Some((id, picker));
    }

    pub(in crate::screens::control_editor) fn colour_event(
        &mut self,
        event: ColourEvent,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Message> {
        let Some((entry, picker)) = &mut self.colour else {
            return Task::none();
        };
        // clone: closing consumes an id while picker state keeps it through outcome handling.
        let entry = entry.clone();
        let field = picker.field();
        let Some(theme) = self.sources.deck_theme.as_ref() else {
            return Task::none();
        };
        let outcome = picker.update(event, &theme.keys);
        match outcome {
            Some(ColourOutcome::Applied(colour)) => {
                ctx.close_overlay(entry);
                self.colour = None;
                if field == ColourField::Plate {
                    let hex = match colour {
                        ColorOrTheme::Hex(hex) => hex,
                        ColorOrTheme::Role(role) => {
                            HexColor::from_skin(self.plate_role_colour(role))
                        }
                        ColorOrTheme::Theme => return Task::none(),
                    };
                    return self
                        .set_face_background(FaceBackground::Plate(PlateColour::Custom(hex)), ctx);
                }
                self.update_selected_state(|state| match field {
                    ColourField::Foreground => state.colour = Some(colour),
                    ColourField::Background | ColourField::PageBackground => {
                        state.background_colour = Some(colour.into());
                    }
                    ColourField::Plate => {}
                });
                self.mark_edited(true, ctx)
            }
            Some(ColourOutcome::Cancelled) => {
                ctx.close_overlay(entry);
                self.colour = None;
                Task::none()
            }
            Some(ColourOutcome::Focus(id)) => {
                self.fields.focus_changed(Some(&id));
                ctx.focus_text_input(id);
                Task::none()
            }
            None => Task::none(),
        }
    }
}
