//! Installed plugin management in Settings and the Control Desk sheet.

mod dialogs;
mod view;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use iced::Task;
use myxstream_ipc::client::{ClientError, Generation, Method, Reason};
use myxstream_ipc::dto::plugin::installed::{
    Disable, Enable, Inspect, Inspection, Install, Plugin, PluginParams, PreviewRemoval,
    RemovalPreview, Remove, RemoveParams, Restart, RestartParams, Runtime, Status,
};
use myxstream_ipc::dto::plugin::package::{ConfirmedPathParams, InspectParams};
use myxstream_ipc::types::{ClientPath, PackageId};
use myxstream_widgets::deck::FaceImage;
use myxstream_widgets::focus::FocusId;
use myxstream_widgets::icons::BundledIcons;

use super::{PLUGIN_CONFIRM_ENTRY, SETTINGS_ENTRY};
use crate::app::RootCtx;
use crate::links::{deck, deck_error_text};
use crate::models::overlay::{DismissReason, EntryId, OverlayEntry, OverlayKind};
use crate::models::shortcuts::KeyChord;
use crate::platform::files::FileDialogKind;
use crate::screens::ScreenKey;

pub mod ids {
    pub const ROW_PREFIX: &str = "pluginPackage_";
    pub const EMPTY_LIST: &str = "pluginEmptyList";
    pub const CHOOSE: &str = "pluginChoose";
    pub const ENABLE: &str = "pluginEnable";
    pub const DISABLE: &str = "pluginDisable";
    pub const RESTART: &str = "pluginRestart";
    pub const OPEN_LOG: &str = "pluginOpenLog";
    pub const COPY_LOG_PATH: &str = "pluginCopyLogPath";
    pub const REMOVE: &str = "pluginPreviewRemove";
    pub const ROUTE: &str = "controlPlugins";
    pub const ROUTE_CLOSE: &str = "deckPackageClose";
    pub const CONFIRM_CANCEL: &str = "deckPackageConfirmCancel";
    pub const CONFIRM: &str = "deckPackageConfirm";
}

// Cap the confirmation and preserve 40 px of window space.
const CONFIRM_WIDE: f32 = 540.0;
const CONFIRM_INSET: f32 = 40.0;
const UNAVAILABLE: &str = "The deck daemon is unavailable.";

#[derive(Clone, Debug)]
pub enum Event {
    Choose,
    Enable(PackageId, bool),
    Restart(PackageId),
    OpenLog(PackageId),
    LogOpened(PackageId, Arc<()>, Result<(), String>),
    CopyLogPath,
    Preview(PackageId),
    Finished(Arc<Pending>, Arc<Result<Reply, String>>),
    Confirm,
    Cancel,
    CloseRoute,
}

#[derive(Clone, Copy, Debug)]
enum DialogKind {
    Install,
    Remove,
}

#[derive(Clone, Copy, Debug)]
enum Work {
    Inspect,
    Install,
    Preview,
    Remove,
    Row,
}

impl Work {
    const fn dialog(self) -> Option<DialogKind> {
        match self {
            Self::Inspect | Self::Install => Some(DialogKind::Install),
            Self::Preview | Self::Remove => Some(DialogKind::Remove),
            Self::Row => None,
        }
    }

    const fn writes(self) -> bool {
        matches!(self, Self::Install | Self::Remove | Self::Row)
    }
}

#[derive(Debug)]
pub struct Pending {
    generation: Generation,
    work: Work,
}

#[derive(Debug)]
pub struct InstallPreview {
    path: ClientPath,
    report: Inspection,
    icon: Option<FaceImage>,
}

#[derive(Debug)]
pub struct RemovalTarget {
    id: PackageId,
    name: String,
    version: String,
}

#[derive(Debug)]
pub struct PreparedRemoval {
    target: RemovalTarget,
    preview: RemovalPreview,
}

#[derive(Debug)]
pub enum Reply {
    Inspection(Arc<InstallPreview>),
    Removal(Arc<PreparedRemoval>),
    Done,
}

#[derive(Debug)]
enum Dialog {
    Working(Work),
    Inspect(Arc<InstallPreview>, Generation),
    Remove(Arc<PreparedRemoval>, Generation),
    Error(DialogKind, String),
}

#[derive(Debug)]
pub struct State {
    screen: ScreenKey,
    owner_entry: EntryId,
    choosing: Option<Generation>,
    pending: Option<Arc<Pending>>,
    opening_logs: BTreeMap<PackageId, Arc<()>>,
    failed_log: Option<String>,
    icons: BundledIcons,
    dialog: Option<Dialog>,
    error: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        Self::legacy(ScreenKey::Settings, EntryId::new(SETTINGS_ENTRY))
    }
}

impl State {
    pub fn legacy(screen: ScreenKey, owner_entry: EntryId) -> Self {
        Self {
            screen,
            owner_entry,
            choosing: None,
            pending: None,
            opening_logs: BTreeMap::new(),
            failed_log: None,
            icons: BundledIcons::default(),
            dialog: None,
            error: None,
        }
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn update(&mut self, event: Event, ctx: &mut RootCtx<'_>) -> Task<Event> {
        match event {
            Event::Choose => {
                if let Some(handle) = self.ready(ctx.deck()) {
                    self.choosing = Some(handle.generation());
                    self.error = None;
                    ctx.choose_file(
                        FileDialogKind::PluginPackage,
                        Some(self.owner_entry.clone()), // clone: the native chooser retains its overlay owner.
                    );
                }
                Task::none()
            }
            Event::Enable(id, true) => self.row_call::<Enable>(ctx, PluginParams { id }),
            Event::Enable(id, false) => self.row_call::<Disable>(ctx, PluginParams { id }),
            Event::Restart(plugin_id) => self.row_call::<Restart>(ctx, RestartParams { plugin_id }),
            Event::OpenLog(id) => self.open_log(id, ctx),
            Event::LogOpened(id, ticket, result) => {
                if self
                    .opening_logs
                    .get(&id)
                    .is_some_and(|current| Arc::ptr_eq(current, &ticket))
                {
                    self.opening_logs.remove(&id);
                    if let Err(path) = result {
                        self.failed_log = Some(path);
                    }
                }
                Task::none()
            }
            Event::CopyLogPath => self
                .failed_log
                .as_deref()
                .map_or_else(Task::none, |path| iced::clipboard::write(path.to_owned())),
            Event::Preview(id) => self.preview_removal(id, ctx),
            Event::Finished(pending, result) => self.finished(&pending, result.as_ref(), ctx),
            Event::Confirm => self.confirm(ctx),
            Event::Cancel => {
                self.cancel_dialog();
                ctx.close_overlay(EntryId::new(PLUGIN_CONFIRM_ENTRY));
                Task::none()
            }
            Event::CloseRoute => {
                ctx.close_overlay(EntryId::new(ids::ROUTE));
                Task::none()
            }
        }
    }

    fn ready<'a>(&self, deck: &'a crate::app::DeckLinkState) -> Option<&'a deck::Handle> {
        let inventory = deck.plugins();
        if self.choosing.is_some()
            || self.pending.is_some()
            || !inventory.loaded
            || inventory.error.is_some()
        {
            return None;
        }
        deck.handle()
    }

    pub fn file_chosen(
        &mut self,
        path: Option<PathBuf>,
        refused: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Event> {
        let Some(generation) = self.choosing.take() else {
            return Task::none();
        };
        let path = match (path, refused) {
            (_, true) => Err("The file chooser is unavailable."),
            (None, false) => return Task::none(),
            (Some(path), false) => path
                .to_str()
                .and_then(|path| ClientPath::new(path).ok())
                .ok_or("The selected file path could not be used."),
        };
        if !self.open_dialog(ctx) {
            return Task::none();
        }
        let path = match path {
            Ok(path) => path,
            Err(error) => {
                self.dialog = Some(Dialog::Error(DialogKind::Install, error.to_owned()));
                return Task::none();
            }
        };
        let Some(handle) = self
            .ready(ctx.deck())
            .cloned()
            .filter(|h| h.generation() == generation)
        else {
            self.dialog = Some(Dialog::Error(DialogKind::Install, UNAVAILABLE.to_owned()));
            return Task::none();
        };
        let pending = self.begin(Work::Inspect, generation);
        // clone: consent retains the exact path admitted by inspect.
        let request = InspectParams { path: path.clone() };
        Task::perform(
            async move {
                let report = handle
                    .call::<Inspect>(request)
                    .await
                    .map_err(|error| plugin_error_text(&error))?;
                let prepared = tokio::task::spawn_blocking(move || {
                    let icon = report
                        .summary
                        .icon
                        .as_ref()
                        .and_then(|icon| FaceImage::decode(icon.png(), "Plugin icon").ok());
                    InstallPreview { path, report, icon }
                })
                .await
                .map_err(|_| "The plugin summary could not be displayed.".to_owned())?;
                Ok(Reply::Inspection(Arc::new(prepared)))
            },
            move |result| Event::Finished(pending, Arc::new(result)),
        )
    }

    fn preview_removal(&mut self, id: PackageId, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let Some(handle) = self.ready(ctx.deck()).cloned() else {
            return Task::none();
        };
        let Some(plugin) = ctx
            .deck()
            .plugins()
            .packages
            .iter()
            .find(|plugin| plugin.id == id)
        else {
            return Task::none();
        };
        let target = RemovalTarget {
            // clone: the request and confirmation own the selected id.
            id: id.clone(),
            name: plugin.name.clone(), // clone: the confirmation can outlive the displayed row.
            version: plugin.version.clone(), // clone: the confirmation can outlive the displayed row.
        };
        if !self.open_dialog(ctx) {
            return Task::none();
        }
        self.request::<PreviewRemoval>(
            &handle,
            Work::Preview,
            PluginParams { id },
            move |preview| Reply::Removal(Arc::new(PreparedRemoval { target, preview })),
        )
    }

    fn confirm(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let Some(handle) = self.ready(ctx.deck()).cloned() else {
            return Task::none();
        };
        let Some(dialog) = self.dialog.take() else {
            return Task::none();
        };
        match dialog {
            Dialog::Inspect(prepared, generation)
                if prepared.report.summary.runtime != Runtime::Unsupported
                    && generation == handle.generation() =>
            {
                ctx.focus_control(FocusId(ids::CONFIRM_CANCEL.to_owned()));
                self.request::<Install>(
                    &handle,
                    Work::Install,
                    ConfirmedPathParams {
                        path: prepared.path.clone(), // clone: the request owns the inspected path.
                        expected_sha256: prepared.report.sha256.clone(), // clone: the request owns the inspected digest.
                    },
                    |_| Reply::Done,
                )
            }
            Dialog::Remove(prepared, generation) if generation == handle.generation() => {
                ctx.focus_control(FocusId(ids::CONFIRM_CANCEL.to_owned()));
                self.request::<Remove>(
                    &handle,
                    Work::Remove,
                    RemoveParams {
                        id: prepared.target.id.clone(), // clone: the request owns the previewed target.
                        preview_token: prepared.preview.preview_token.clone(), // clone: the request owns the preview token.
                    },
                    |_| Reply::Done,
                )
            }
            other => {
                self.dialog = Some(other);
                Task::none()
            }
        }
    }

    fn open_log(&mut self, id: PackageId, ctx: &mut RootCtx<'_>) -> Task<Event> {
        if self.ready(ctx.deck()).is_none() || self.opening_logs.contains_key(&id) {
            return Task::none();
        }
        let opener = Arc::clone(&ctx.platform().urls); // clone: the desktop opener survives the inventory borrow.
        let Some(path) = ctx
            .deck()
            .plugins()
            .packages
            .iter()
            .find(|plugin| plugin.id == id)
            .and_then(|plugin| plugin.log_file.as_deref())
        else {
            return Task::none();
        };
        let open = opener.open_file(Path::new(path));
        let ticket = Arc::new(());
        // clone: the desktop task and the list share the identity of this open.
        self.opening_logs.insert(id.clone(), Arc::clone(&ticket));
        self.error = None;
        self.failed_log = None;
        let path = path.to_owned();
        Task::perform(open, move |result| {
            Event::LogOpened(id, ticket, result.map_err(|_| path))
        })
    }

    fn row_call<M>(&mut self, ctx: &mut RootCtx<'_>, params: M::Params) -> Task<Event>
    where
        M: Method + 'static,
        M::Params: Send + Sync + 'static,
        M::Result: Send + 'static,
    {
        let Some(handle) = self.ready(ctx.deck()) else {
            return Task::none();
        };
        self.request::<M>(handle, Work::Row, params, |_| Reply::Done)
    }

    fn request<M>(
        &mut self,
        handle: &deck::Handle,
        work: Work,
        params: M::Params,
        success: impl FnOnce(M::Result) -> Reply + Send + 'static,
    ) -> Task<Event>
    where
        M: Method + 'static,
        M::Params: Send + Sync + 'static,
        M::Result: Send + 'static,
    {
        let pending = self.begin(work, handle.generation());
        Task::perform(handle.call::<M>(params), move |result| {
            Event::Finished(
                pending,
                Arc::new(
                    result
                        .map(success)
                        .map_err(|error| plugin_error_text(&error)),
                ),
            )
        })
    }

    fn begin(&mut self, work: Work, generation: Generation) -> Arc<Pending> {
        let pending = Arc::new(Pending { generation, work });
        self.pending = Some(Arc::clone(&pending)); // clone: the app and the worker share a unique operation identity.
        self.error = None;
        if work.dialog().is_some() {
            self.dialog = Some(Dialog::Working(work));
        }
        pending
    }

    fn finished(
        &mut self,
        pending: &Arc<Pending>,
        result: &Result<Reply, String>,
        ctx: &mut RootCtx<'_>,
    ) -> Task<Event> {
        if self
            .pending
            .as_ref()
            .is_none_or(|active| !Arc::ptr_eq(active, pending))
        {
            return Task::none();
        }
        self.pending = None;
        let handle = ctx
            .deck()
            .handle()
            .filter(|h| h.generation() == pending.generation);
        if pending.work.writes()
            && let Some(handle) = handle
        {
            let _queued = handle.reload(deck::Read::Plugins);
        }
        let dialog_open = pending.work.dialog().is_some() && self.dialog.is_some();
        match result {
            Ok(Reply::Inspection(report)) if dialog_open && handle.is_some() => {
                self.dialog = Some(Dialog::Inspect(Arc::clone(report), pending.generation)); // clone: the dialog keeps the completed inspection.
            }
            Ok(Reply::Removal(report)) if dialog_open && handle.is_some() => {
                self.dialog = Some(Dialog::Remove(Arc::clone(report), pending.generation)); // clone: the dialog keeps the completed preview.
            }
            Ok(Reply::Done) if dialog_open && handle.is_some() => {
                self.dialog = None;
                ctx.close_overlay(EntryId::new(PLUGIN_CONFIRM_ENTRY));
            }
            Err(error) if dialog_open => {
                if let Some(kind) = pending.work.dialog() {
                    self.dialog = Some(Dialog::Error(kind, error.to_owned()));
                }
            }
            Err(error) if handle.is_some() => self.error = Some(error.to_owned()),
            _ if dialog_open => {
                if let Some(kind) = pending.work.dialog() {
                    self.dialog = Some(Dialog::Error(kind, UNAVAILABLE.to_owned()));
                }
            }
            _ => {}
        }
        Task::none()
    }

    fn open_dialog(&self, ctx: &mut RootCtx<'_>) -> bool {
        ctx.try_open_overlay(
            OverlayEntry::new(
                EntryId::new(PLUGIN_CONFIRM_ENTRY),
                self.screen,
                OverlayKind::Dialog,
            )
            .route("packages.confirm")
            .owner_entry(self.owner_entry.clone()) // clone: the overlay retains its owner.
            .initial_focus(FocusId(ids::CONFIRM_CANCEL.to_owned())),
        )
        .is_some()
    }

    fn cancel_dialog(&mut self) {
        self.dialog = None;
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| !pending.work.writes() && pending.work.dialog().is_some())
        {
            self.pending = None;
        }
    }

    pub fn dismissed(
        &mut self,
        entry: &EntryId,
        _: DismissReason,
        _: &mut RootCtx<'_>,
    ) -> Task<Event> {
        if entry == &self.owner_entry {
            self.choosing = None;
            self.cancel_dialog();
        } else if entry.as_str() == PLUGIN_CONFIRM_ENTRY {
            self.cancel_dialog();
        }
        Task::none()
    }

    pub fn activate(&mut self, key: &str, ctx: &mut RootCtx<'_>) -> Option<Task<Event>> {
        let event = match key {
            ids::CHOOSE => Event::Choose,
            ids::COPY_LOG_PATH => Event::CopyLogPath,
            ids::CONFIRM => Event::Confirm,
            ids::CONFIRM_CANCEL => Event::Cancel,
            ids::ROUTE_CLOSE => Event::CloseRoute,
            _ => {
                let (operation, id) = key.split_once(':')?;
                let id = PackageId::new(id).ok()?;
                match operation {
                    ids::ENABLE => Event::Enable(id, true),
                    ids::DISABLE => Event::Enable(id, false),
                    ids::RESTART => Event::Restart(id),
                    ids::OPEN_LOG => Event::OpenLog(id),
                    ids::REMOVE => Event::Preview(id),
                    _ => return None,
                }
            }
        };
        Some(self.update(event, ctx))
    }

    pub fn mnemonic(
        &mut self,
        letter: char,
        scope: Option<&EntryId>,
        ctx: &mut RootCtx<'_>,
    ) -> Option<Task<Event>> {
        match (letter, scope.map(EntryId::as_str)) {
            ('c', Some(PLUGIN_CONFIRM_ENTRY)) => Some(self.update(Event::Cancel, ctx)),
            ('c', Some(ids::ROUTE)) => Some(self.update(Event::CloseRoute, ctx)),
            _ => None,
        }
    }

    pub fn key(&mut self, chord: &KeyChord, ctx: &mut RootCtx<'_>) -> Option<Task<Event>> {
        let scope = ctx.overlays().top().map(|entry| entry.id.clone()); // clone: release the overlay borrow before routing.
        self.mnemonic(super::bare_letter(chord)?, scope.as_ref(), ctx)
    }
}

fn can_restart(plugin: &Plugin) -> bool {
    plugin.enabled || matches!(plugin.status, Status::KeepsFailing | Status::NotResponding)
}

fn plugin_error_text(error: &ClientError) -> String {
    if error.reason() == Some(Reason::Timeout) {
        "The plugin operation timed out.".to_owned()
    } else {
        deck_error_text(error)
    }
}
