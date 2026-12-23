//! Profile prompts, confirmations and their overlays.

use super::{
    ADD_APP_MENU_ENTRY, ADD_APP_MENU_WIDTH, Arc, ButtonVariant, CONFIRM_WIDTH, Column, Create,
    CreateParams, DEVICE_MENU_ENTRY, DefaultDisclosure, Delete, DeleteParams, DeviceId, Duplicate,
    DuplicateParams, EntryId, Event, FocusId, IMPORT_WIDTH, Id, ImportProfile, ImportProfileParams,
    Length, MenuRow, Name, OmDialog, OmMenu, OmScrim, OmSelect, OmText, OmTextInput,
    OverlayContent, OverlayEntry, OverlayKind, PROFILE_DEFAULT_ENTRY, PROFILE_DELETE_ENTRY,
    PROFILE_IMPORT_ENTRY, PROFILE_MAPPING_REMOVE_ENTRY, PROMPT_DUPLICATE, PROMPT_ENTRY,
    PROMPT_RENAME, PROMPT_WIDTH, Placement, Point, PreviewDelete, PreviewDeleteParams,
    ProfileParams, Prompt, PromptMode, Rectangle, Rename, RenameParams, RootCtx, SETTINGS_ENTRY,
    ScreenKey, SetDefault, Space, State, Task, TextRole, ViewCtx, Wrap, action, column, container,
    counted, delete_reason, device_rows, ids, is_default, mappings_of, mutation, protected_reason,
    read_only, row,
};

impl State {
    /// `profileSettingsPrompt`: opened on the bound
    /// device and profile; Duplicate prefills "<name> copy", Rename the name.
    pub(super) fn open_prompt(&mut self, mode: u8, ctx: &mut RootCtx<'_>) {
        if self.busy {
            return;
        }
        // clone: the prompt binds its device.
        let Some(device) = self.device.clone() else {
            return;
        };
        let mode = match mode {
            PROMPT_DUPLICATE => PromptMode::Duplicate,
            PROMPT_RENAME => PromptMode::Rename,
            _ => PromptMode::Add,
        };
        let profile = self.selected_profile(ctx);
        let (profile_id, text) = match mode {
            PromptMode::Add => (None, String::new()),
            PromptMode::Duplicate => {
                let Some(profile) = profile else { return };
                (
                    Some(profile.parts().id.clone()), // clone: the prompt binds its profile.
                    format!("{} copy", profile.parts().name),
                )
            }
            PromptMode::Rename => {
                let Some(profile) = profile.filter(|profile| !read_only(profile)) else {
                    return;
                };
                (
                    Some(profile.parts().id.clone()), // clone: the prompt binds its profile.
                    profile.parts().name.to_string(),
                )
            }
        };
        self.prompt = Some(Prompt {
            mode,
            device,
            profile: profile_id,
            text,
        });
        Self::open_dialog(
            PROMPT_ENTRY,
            "settings.deck-profiles.name",
            ids::PROMPT_FIELD,
            ctx,
        );
    }

    pub(super) fn open_dialog(
        entry: &'static str,
        route: &'static str,
        focus: &'static str,
        ctx: &mut RootCtx<'_>,
    ) {
        let _opened = ctx.try_open_overlay(
            OverlayEntry::new(
                EntryId::new(entry),
                ScreenKey::Settings,
                OverlayKind::Dialog,
            )
            .route(route)
            .owner_entry(EntryId::new(SETTINGS_ENTRY))
            .initial_focus(FocusId(focus.to_owned())),
        );
        if entry == PROMPT_ENTRY {
            ctx.focus_text_input(FocusId(ids::PROMPT_FIELD.to_owned()));
        }
    }

    /// `deckProfilePrompt.onConfirmed`: the trimmed
    /// name, non-empty.
    pub(super) fn confirm_prompt(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let Some(prompt) = self.prompt.as_ref() else {
            return Task::none();
        };
        let Ok(name) = Name::new(prompt.text.trim().to_owned()) else {
            return Task::none();
        };
        // The revision current at Confirm.
        let (Some(revision), Some(handle)) = (
            ctx.deck().model().catalog_revision,
            ctx.deck().handle().cloned(),
        ) else {
            return Task::none();
        };
        let Some(prompt) = self.prompt.take() else {
            return Task::none();
        };
        ctx.close_overlay(EntryId::new(PROMPT_ENTRY));
        self.begin_mutation();
        let device_id = prompt.device;
        match (prompt.mode, prompt.profile) {
            (PromptMode::Add, _) => mutation(handle.call::<Create>(CreateParams {
                device_id,
                expected_revision: revision,
                name,
                activate: None,
            })),
            (PromptMode::Duplicate, Some(profile_id)) => {
                mutation(handle.call::<Duplicate>(DuplicateParams {
                    device_id,
                    expected_revision: revision,
                    profile_id,
                    name,
                    activate: None,
                }))
            }
            (PromptMode::Rename, Some(profile_id)) => {
                mutation(handle.call::<Rename>(RenameParams {
                    device_id,
                    expected_revision: revision,
                    profile_id,
                    name,
                }))
            }
            (PromptMode::Duplicate | PromptMode::Rename, None) => {
                self.busy = false;
                Task::none()
            }
        }
    }

    /// **Delete**: the daemon's impact preview first.
    pub(super) fn preview_delete(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        if self.busy {
            return Task::none();
        }
        let Some(profile) = self.selected_profile(ctx) else {
            return Task::none();
        };
        let collection = self
            .view_of(ctx.deck().model())
            .and_then(|view| view.collection.clone()); // clone: the guard reads the header after reborrowing.
        if delete_reason(&profile, collection.as_ref(), self.profile_count(ctx)).is_some() {
            return Task::none();
        }
        // clone: the request owns the device id.
        let (Some(device_id), Some(handle)) = (self.device.clone(), ctx.deck().handle().cloned())
        else {
            return Task::none();
        };
        self.busy = true;
        Task::perform(
            handle.call::<PreviewDelete>(PreviewDeleteParams {
                device_id,
                profile_id: profile.parts().id.clone(), // clone: the request owns the profile id.
            }),
            |result| Event::DeletePreviewed(Arc::new(result.map_err(|error| error.to_string()))),
        )
    }

    fn profile_count(&self, ctx: &mut RootCtx<'_>) -> usize {
        self.view_of(ctx.deck().model())
            .map_or(0, |view| view.profiles.len())
    }

    /// **Delete profile**: the preview's device,
    /// catalogue revision, profile and one-use token, only when `canDelete`.
    pub(super) fn confirm_delete(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let Some(preview) = self.delete_preview.as_ref() else {
            return Task::none();
        };
        let parts = preview.parts();
        if !parts.can_delete || self.busy {
            return Task::none();
        }
        let Some(handle) = ctx.deck().handle().cloned() else {
            return Task::none();
        };
        let params = DeleteParams {
            device_id: parts.device_id.clone(), // clone: the request owns the previewed device id.
            expected_revision: parts.catalog_revision,
            profile_id: parts.profile_id.clone(), // clone: the request owns the previewed profile id.
            impact_token: parts.impact_token.clone(), // clone: the request owns the one-use token.
            confirm: true,
        };
        self.delete_preview = None;
        self.begin_mutation();
        self.focus_default = true;
        ctx.close_overlay_quietly(EntryId::new(PROFILE_DELETE_ENTRY));
        mutation(handle.call::<Delete>(params))
    }

    /// **Make default**: with app mappings, disclose
    /// first; otherwise set it.
    pub(super) fn make_default(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        if self.busy {
            return Task::none();
        }
        let Some(profile) = self
            .selected_profile(ctx)
            .filter(|profile| !read_only(profile))
        else {
            return Task::none();
        };
        // clone: the disclosure binds its device.
        let Some(device) = self.device.clone() else {
            return Task::none();
        };
        let collection = self
            .view_of(ctx.deck().model())
            .and_then(|view| view.collection.clone()); // clone: read after reborrowing.
        if is_default(&profile, collection.as_ref()) {
            return Task::none();
        }
        let mappings = mappings_of(collection.as_ref(), &profile.parts().id).len();
        if mappings > 0 {
            self.default_disclosure = Some(DefaultDisclosure {
                device,
                profile: profile.parts().id.clone(), // clone: the disclosure binds its profile.
                name: profile.parts().name.to_string(),
                mappings,
                revision: ctx.deck().model().catalog_revision,
            });
            Self::open_dialog(
                PROFILE_DEFAULT_ENTRY,
                "settings.deck-profiles.make-default",
                ids::DEFAULT_CANCEL,
                ctx,
            );
            return Task::none();
        }
        // clone: the request owns the profile id.
        self.set_default(device, profile.parts().id.clone(), None, ctx)
    }

    pub(super) fn confirm_default(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let Some(disclosure) = self.default_disclosure.take() else {
            return Task::none();
        };
        ctx.close_overlay(EntryId::new(PROFILE_DEFAULT_ENTRY));
        self.set_default(
            disclosure.device,
            disclosure.profile,
            disclosure.revision,
            ctx,
        )
    }

    fn set_default(
        &mut self,
        device_id: DeviceId,
        profile_id: Id,
        captured: Option<myxstream_ipc::types::Revision>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Event> {
        // The captured revision, else the current one.
        let (Some(revision), Some(handle)) = (
            captured.or(ctx.deck().model().catalog_revision),
            ctx.deck().handle().cloned(),
        ) else {
            return Task::none();
        };
        self.begin_mutation();
        mutation(handle.call::<SetDefault>(ProfileParams {
            device_id,
            expected_revision: revision,
            profile_id,
        }))
    }

    /// **Import**: the device and archive the dialogue
    /// was opened for; the daemon selects the import and puts it live if the deck has no live profile.
    pub(super) fn confirm_import(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let Some(import) = self.import.as_ref() else {
            return Task::none();
        };
        let Some(summary) = import.summary.as_ref() else {
            return Task::none();
        };
        // The revision current at Confirm.
        let (Some(revision), Some(handle)) = (
            ctx.deck().model().catalog_revision,
            ctx.deck().handle().cloned(),
        ) else {
            return Task::none();
        };
        let params = ImportProfileParams {
            device_id: import.device.clone(), // clone: the request owns the bound device id.
            expected_revision: revision,
            path: import.path.clone(), // clone: the request owns the inspected path.
            expected_archive_sha256: Some(summary.summary.archive_sha256.clone()), // clone: the request binds the inspected digest.
        };
        self.import = None;
        self.begin_mutation();
        ctx.close_overlay(EntryId::new(PROFILE_IMPORT_ENTRY));
        mutation(handle.call_long::<ImportProfile>(params))
    }

    /// Cancel, Escape or outside: the dialogue closes and its pending state
    /// (including the import path) is dropped.
    pub(super) fn close_dialogs(&mut self, ctx: &mut RootCtx<'_>) {
        self.prompt = None;
        self.delete_preview = None;
        self.default_disclosure = None;
        self.import = None;
        self.rule_removal = None;
        for entry in [
            PROMPT_ENTRY,
            PROFILE_DELETE_ENTRY,
            PROFILE_DEFAULT_ENTRY,
            PROFILE_IMPORT_ENTRY,
            PROFILE_MAPPING_REMOVE_ENTRY,
        ] {
            let id = EntryId::new(entry);
            if ctx.overlays().contains(&id) {
                ctx.close_overlay(id);
            }
        }
    }

    pub fn overlay<'a>(
        &'a self,
        entry: &OverlayEntry,
        ctx: &ViewCtx<'a>,
    ) -> Option<OverlayContent<'a, Event>> {
        match entry.id.as_str() {
            DEVICE_MENU_ENTRY => {
                let (anchor, state) = self.device_menu.as_ref()?;
                Some(OverlayContent::new(
                    OmMenu::new(
                        device_rows(&ctx.deck.model().devices),
                        state,
                        ctx.skin,
                        Rectangle::new(Point::ORIGIN, ctx.window_size),
                    )
                    .anchor(*anchor)
                    .width(OmSelect::<Event>::menu_width(*anchor))
                    // A disabled row's reason is read in full.
                    .fit_rows()
                    .selected_value(
                        self.device
                            .as_ref()
                            .map_or_else(String::new, ToString::to_string),
                    )
                    .object_name(DEVICE_MENU_ENTRY)
                    .accessible_name("Deck Profiles device")
                    .on_event(Event::DeviceMenu),
                    Placement::At(Point::ORIGIN),
                ))
            }
            ADD_APP_MENU_ENTRY => {
                let (anchor, state) = self.add_app_menu.as_ref()?;
                let rows: Vec<MenuRow<'a>> = self
                    .app_options()
                    .into_iter()
                    .map(|option| {
                        MenuRow::new(option.label, option.class)
                            .icon("◆", myxstream_widgets::om::IconStatus::Neutral)
                    })
                    .collect();
                Some(OverlayContent::new(
                    OmMenu::new(
                        rows,
                        state,
                        ctx.skin,
                        Rectangle::new(Point::ORIGIN, ctx.window_size),
                    )
                    .anchor(*anchor)
                    .width(ADD_APP_MENU_WIDTH)
                    .object_name(ADD_APP_MENU_ENTRY)
                    .accessible_name("Add app")
                    .on_event(Event::AddAppMenu),
                    Placement::At(Point::ORIGIN),
                ))
            }
            PROMPT_ENTRY => self.prompt_dialog(ctx),
            PROFILE_DELETE_ENTRY => self.delete_dialog(ctx),
            PROFILE_DEFAULT_ENTRY => self.default_dialog(ctx),
            PROFILE_IMPORT_ENTRY => self.import_dialog(ctx),
            PROFILE_MAPPING_REMOVE_ENTRY => self.mapping_remove_dialog(ctx),
            _ => None,
        }
    }

    /// The name prompt dialogue (Tier A copy).
    fn prompt_dialog<'a>(&'a self, ctx: &ViewCtx<'a>) -> Option<OverlayContent<'a, Event>> {
        let skin = ctx.skin;
        let prompt = self.prompt.as_ref()?;
        let field = FocusId(ids::PROMPT_FIELD.to_owned());
        let mut body = Column::new().spacing(skin.metrics().space(14.0));
        let explanation = prompt.mode.explanation();
        if !explanation.is_empty() {
            body = body.push(
                OmText::new(explanation, skin)
                    .color(skin.roles().text_secondary)
                    .object_name(ids::PROMPT_EXPLANATION)
                    .wrap(Wrap::Word),
            );
        }
        body = body.push(
            OmTextInput::new(prompt.text.as_str(), skin)
                .placeholder("Profile name")
                .object_name(ids::PROMPT_FIELD)
                .width(Length::Fill)
                .focus(field.clone(), ctx.focus.is_focused(&field)) // clone: the field owns its focus id.
                .ring_visible(ctx.focus.shows_ring(&field))
                .on_focus(Event::FieldFocused(ids::PROMPT_FIELD))
                .on_edit(Event::PromptEdited)
                .on_accept(|_| Event::PromptConfirm),
        );
        Some(dialog(
            ctx,
            DialogSpec {
                entry: PROMPT_ENTRY,
                width: PROMPT_WIDTH,
                title: prompt.mode.heading().into(),
                body,
                cancel: ids::PROMPT_CANCEL,
                affirmative: prompt.mode.action(),
                affirmative_id: ids::PROMPT_CONFIRM,
                variant: ButtonVariant::Primary,
                enabled: !prompt.text.trim().is_empty(),
                event: Event::PromptConfirm,
            },
        ))
    }

    /// "Delete <name>".
    fn delete_dialog<'a>(&'a self, ctx: &ViewCtx<'a>) -> Option<OverlayContent<'a, Event>> {
        let skin = ctx.skin;
        let preview = self.delete_preview.as_ref()?.parts();
        // Each count's noun on its own.
        let deleted = format!(
            "Delete “{}”? {} and {} are deleted; {} will be removed.",
            preview.profile_name,
            counted(preview.page_count.get(), "page"),
            counted(preview.control_count.get(), "control"),
            counted(
                u64::try_from(preview.rule_ids.as_slice().len()).unwrap_or(u64::MAX),
                "app mapping"
            )
        );
        let summary = if preview.live {
            format!(
                "{deleted} “{}” becomes active atomically.",
                preview
                    .default_profile_name
                    .as_ref()
                    .map_or("The default profile", |name| name.as_str())
            )
        } else {
            deleted
        };
        let mut body = column![
            OmText::new(summary, skin)
                .object_name(ids::DELETE_SUMMARY)
                .wrap(Wrap::Word)
        ]
        .spacing(skin.metrics().space(14.0));
        let reasons: Vec<&'static str> = preview
            .protected_reasons
            .as_slice()
            .iter()
            .map(|reason| protected_reason(reason.reason))
            .collect();
        if !reasons.is_empty() {
            body = body.push(
                OmText::new(reasons.join(" "), skin)
                    .color(skin.roles().red)
                    .object_name(ids::DELETE_PROTECTED)
                    .wrap(Wrap::Word),
            );
        }
        Some(dialog(
            ctx,
            DialogSpec {
                entry: PROFILE_DELETE_ENTRY,
                width: CONFIRM_WIDTH,
                title: format!("Delete {}", preview.profile_name).into(),
                body,
                cancel: ids::DELETE_CANCEL,
                affirmative: "Delete profile",
                affirmative_id: ids::DELETE_CONFIRM,
                variant: ButtonVariant::Danger,
                enabled: preview.can_delete && !self.busy,
                event: Event::DeleteConfirm,
            },
        ))
    }

    fn mapping_remove_dialog<'a>(&'a self, ctx: &ViewCtx<'a>) -> Option<OverlayContent<'a, Event>> {
        let removal = self.rule_removal.as_ref()?;
        Some(dialog(
            ctx,
            DialogSpec {
                entry: PROFILE_MAPPING_REMOVE_ENTRY,
                width: CONFIRM_WIDTH,
                title: "Remove app mapping?".into(),
                body: column![
                    OmText::new(
                        format!(
                            "Remove the mapping for “{}”? This profile will no longer open automatically for that application.",
                            removal.application
                        ),
                        ctx.skin,
                    )
                    .object_name(ids::MAPPING_REMOVE_SUMMARY)
                    .wrap(Wrap::Word)
                ],
                cancel: ids::MAPPING_REMOVE_CANCEL,
                affirmative: "Remove mapping",
                affirmative_id: ids::MAPPING_REMOVE_CONFIRM,
                variant: ButtonVariant::Danger,
                enabled: !self.busy,
                event: Event::RemoveRuleConfirm,
            },
        ))
    }

    /// "Make default".
    fn default_dialog<'a>(&'a self, ctx: &ViewCtx<'a>) -> Option<OverlayContent<'a, Event>> {
        let skin = ctx.skin;
        let disclosure = self.default_disclosure.as_ref()?;
        Some(dialog(
            ctx,
            DialogSpec {
                entry: PROFILE_DEFAULT_ENTRY,
                width: CONFIRM_WIDTH,
                title: "Make default".into(),
                body: column![
                    OmText::new(
                        format!(
                            "Make “{}” the default? Its {} app mapping(s) will be removed — the default profile is used when no mapping matches.",
                            disclosure.name, disclosure.mappings
                        ),
                        skin,
                    )
                    .object_name(ids::DEFAULT_SUMMARY)
                    .wrap(Wrap::Word)
                ],
                cancel: ids::DEFAULT_CANCEL,
                affirmative: "Make default",
                affirmative_id: ids::DEFAULT_CONFIRM,
                variant: ButtonVariant::Primary,
                enabled: !self.busy,
                event: Event::DefaultConfirm,
            },
        ))
    }

    /// "Import profile?".
    fn import_dialog<'a>(&'a self, ctx: &ViewCtx<'a>) -> Option<OverlayContent<'a, Event>> {
        let skin = ctx.skin;
        let summary = &self.import.as_ref()?.summary.as_ref()?.summary;
        Some(dialog(
            ctx,
            DialogSpec {
                entry: PROFILE_IMPORT_ENTRY,
                width: IMPORT_WIDTH,
                title: "Import profile?".into(),
                body: column![
                    OmText::new(
                        format!(
                            "{} · {} · {}. The imported profile is selected for editing. It goes live if the deck has no live profile.",
                            summary.name,
                            counted(summary.page_count.get(), "page"),
                            counted(summary.control_count.get(), "control")
                        ),
                        skin,
                    )
                    .object_name(ids::IMPORT_SUMMARY)
                    .wrap(Wrap::Word)
                ],
                cancel: ids::IMPORT_CANCEL,
                affirmative: "Import",
                affirmative_id: ids::IMPORT_CONFIRM,
                variant: ButtonVariant::Primary,
                enabled: !self.busy,
                event: Event::ImportConfirm,
            },
        ))
    }
}

/// One dialogue's contract (Cancel first, then the affirmative action).
struct DialogSpec<'a> {
    entry: &'static str,
    width: f32,
    title: std::borrow::Cow<'a, str>,
    body: Column<'a, Event>,
    cancel: &'static str,
    affirmative: &'static str,
    affirmative_id: &'static str,
    variant: ButtonVariant,
    enabled: bool,
    event: Event,
}

fn dialog<'a>(ctx: &ViewCtx<'a>, spec: DialogSpec<'a>) -> OverlayContent<'a, Event> {
    let skin = ctx.skin;
    let cancel = action(
        ctx,
        "Cancel",
        spec.cancel,
        ButtonVariant::Outline,
        true,
        Event::CloseDialog,
    );
    let content = column![
        // clone: the heading and the dialogue title share it.
        OmText::new(spec.title.clone(), skin)
            .role(TextRole::Title)
            .bold(), // clone: the heading and the dialog title share it.
        spec.body,
        row![
            Space::new().width(Length::Fill),
            cancel,
            action(
                ctx,
                spec.affirmative,
                spec.affirmative_id,
                spec.variant,
                spec.enabled,
                spec.event
            ),
        ]
        .spacing(skin.metrics().space(8.0)),
    ]
    .spacing(skin.metrics().space(14.0));
    let frame = OmDialog::new(container(content).padding(skin.metrics().space(18.0)), skin)
        .object_name(spec.entry)
        .title(spec.title)
        .width(spec.width.min((ctx.window_size.width - 24.0).max(0.0)))
        .dismiss_on_outside(true)
        .native_child(ctx.overlays.swallows_keys())
        .on_dismiss(|_| Event::CloseDialog);
    OverlayContent::new(frame, Placement::Centered).backdrop(OmScrim::new(skin))
}
