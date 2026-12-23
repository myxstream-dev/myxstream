//! Plugin-originated dialogues: `alert`/`confirm`/`prompt`,
//! file and colour choosers.
//!
//! **Non-blocking.** A dialogue is shown with `show()`; its response comes
//! back to the loop as a [`LocalEvent::Response`], and the loop completes
//! the `WebKit` request then. The event loop never runs a nested main loop, so
//! `inspector.close`, EOF and every other event are handled while a dialogue
//! is open; closing the session completes and destroys every open dialog.
//!
//! **Badged in the body.** Every dialogue carries a persistent
//! `From plugin: <package>` label in its body (a tiling compositor may draw
//! no server-side title bar), in addition to its title. The package name is
//! plugin-supplied `ExternalText` (no control or bidirectional characters),
//! shown as plain text.

use std::sync::mpsc;
use std::time::Instant;

use gtk::prelude::*;
use tao::event_loop::EventLoopProxy;
use webkit2gtk::{
    ColorChooserRequest, ColorChooserRequestExt as _, FileChooserRequest,
    FileChooserRequestExt as _, ScriptDialog, ScriptDialogType,
};

use super::{LoopEvent, post};
use crate::chrome;
use crate::limits::DialogLimiter;

/// Events only the window thread handles: they carry GTK and `WebKit` objects,
/// which never leave it. They travel on a plain channel; a
/// [`LoopEvent::Local`] wakes the loop to drain it.
#[derive(Debug)]
pub enum LocalEvent {
    /// `script-dialog`, held for asynchronous completion.
    Script(ScriptDialog),
    /// `run-file-chooser`.
    FileChooser(FileChooserRequest),
    /// `run-color-chooser`.
    ColourChooser(ColorChooserRequest),
    /// A dialogue answered.
    Response {
        /// The dialog.
        id: u64,
        /// Its response.
        response: gtk::ResponseType,
    },
}

/// Sends [`LocalEvent`]s from GTK callbacks and wakes the loop.
#[derive(Clone, Debug)]
pub struct LocalSender {
    local: mpsc::Sender<LocalEvent>,
    proxy: EventLoopProxy<LoopEvent>,
}

impl LocalSender {
    /// A sender over `local` that wakes the loop through `proxy`.
    #[must_use]
    pub const fn new(local: mpsc::Sender<LocalEvent>, proxy: EventLoopProxy<LoopEvent>) -> Self {
        Self { local, proxy }
    }

    /// Queues `event` and wakes the loop.
    pub fn send(&self, event: LocalEvent) {
        // A loop that has ended has nothing left to complete.
        let _queued = self.local.send(event);
        post(&self.proxy, LoopEvent::Local);
    }
}

/// The persistent badge label every plugin dialogue carries in its body.
#[must_use]
pub fn badge(package_name: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(&chrome::dialog_title(package_name)));
    label.set_xalign(0.0);
    label.style_context().add_class("myxstream-badge");
    label
}

enum Pending {
    Script {
        request: ScriptDialog,
        dialog: gtk::Dialog,
        entry: Option<gtk::Entry>,
    },
    File {
        request: FileChooserRequest,
        dialog: gtk::FileChooserDialog,
    },
    Colour {
        request: ColorChooserRequest,
        dialog: gtk::ColorChooserDialog,
    },
}

impl Pending {
    fn dialog(&self) -> &gtk::Dialog {
        match self {
            Self::Script { dialog, .. } => dialog,
            Self::File { dialog, .. } => dialog.upcast_ref(),
            Self::Colour { dialog, .. } => dialog.upcast_ref(),
        }
    }

    /// Completes the `WebKit` request with `response`, then destroys the
    /// dialogue (a dialogue's close is a destroy; its extra `delete-event`
    /// response finds no pending entry and is ignored).
    fn complete(self, response: gtk::ResponseType) {
        match &self {
            Self::Script { request, entry, .. } => {
                complete_script(request, response, entry.as_ref());
            }
            Self::File { request, dialog } => {
                if response == gtk::ResponseType::Accept {
                    let files: Vec<String> = dialog
                        .filenames()
                        .into_iter()
                        .filter_map(|path| path.to_str().map(str::to_owned))
                        .collect();
                    let files: Vec<&str> = files.iter().map(String::as_str).collect();
                    request.select_files(&files);
                } else {
                    request.cancel();
                }
            }
            Self::Colour { request, dialog } => {
                if response == gtk::ResponseType::Ok {
                    request.set_rgba(&dialog.rgba());
                    request.finish();
                } else {
                    request.cancel();
                }
            }
        }
        self.dialog().close();
    }
}

/// Answers a script dialog: `confirm` follows the response, `prompt` takes
/// the entry's text only when accepted, and every kind is then closed.
fn complete_script(
    request: &ScriptDialog,
    response: gtk::ResponseType,
    entry: Option<&gtk::Entry>,
) {
    let accepted = response == gtk::ResponseType::Ok;
    match request.dialog_type() {
        ScriptDialogType::Confirm | ScriptDialogType::BeforeUnloadConfirm => {
            request.confirm_set_confirmed(accepted);
        }
        ScriptDialogType::Prompt if accepted => {
            if let Some(entry) = entry {
                request.prompt_set_text(entry.text().as_str());
            }
        }
        _ => {}
    }
    request.close();
}

/// Dismisses a script dialogue without showing it (no session, or over the
/// limit): `confirm` is false, `prompt` returns null.
pub fn dismiss_script(request: &ScriptDialog) {
    complete_script(request, gtk::ResponseType::Cancel, None);
}

/// The open dialogues of one session.
pub struct Dialogs {
    parent: gtk::ApplicationWindow,
    package: String,
    limiter: DialogLimiter,
    open: Vec<(u64, Pending)>,
    next_id: u64,
}

impl std::fmt::Debug for Dialogs {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Dialogs")
            .field("open", &self.open.len())
            .finish_non_exhaustive()
    }
}

/// What happened to a dialogue request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Shown {
    /// Shown; its answer comes later.
    Shown,
    /// Dismissed unseen by the dialogue rate cap; count it as blocked.
    Dismissed,
}

impl Dialogs {
    /// No dialogues yet, parented on `parent`, badged with `package`.
    #[must_use]
    pub fn new(parent: gtk::ApplicationWindow, package: &str) -> Self {
        Self {
            parent,
            package: package.to_owned(),
            limiter: DialogLimiter::default(),
            open: Vec::new(),
            next_id: 1,
        }
    }

    fn admit(&mut self) -> bool {
        self.limiter.admit(Instant::now())
    }

    fn show(&mut self, pending: Pending, local: &LocalSender) {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let dialog = pending.dialog();
        dialog.set_modal(true);
        dialog.set_transient_for(Some(&self.parent));
        dialog.set_destroy_with_parent(true);
        // clone: the response callback owns a sender to the loop.
        let sender = local.clone();
        dialog.connect_response(move |_, response| {
            sender.send(LocalEvent::Response { id, response });
        });
        dialog.show_all();
        self.open.push((id, pending));
    }

    /// `alert`/`confirm`/`prompt`.
    pub fn script(&mut self, request: ScriptDialog, local: &LocalSender) -> Shown {
        if !self.admit() {
            dismiss_script(&request);
            return Shown::Dismissed;
        }
        let kind = request.dialog_type();
        let buttons: &[(&str, gtk::ResponseType)] = match kind {
            ScriptDialogType::Alert => &[("_OK", gtk::ResponseType::Ok)],
            _ => &[
                ("_Cancel", gtk::ResponseType::Cancel),
                ("_OK", gtk::ResponseType::Ok),
            ],
        };
        let dialog = gtk::Dialog::with_buttons(
            Some(&chrome::dialog_title(&self.package)),
            Some(&self.parent),
            gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
            buttons,
        );
        let content = dialog.content_area();
        content.set_spacing(8);
        content.set_margin_start(12);
        content.set_margin_end(12);
        content.set_margin_top(8);
        content.set_margin_bottom(8);
        content.pack_start(&badge(&self.package), false, false, 0);
        let message = request
            .message()
            .map(|text| display_text(&text))
            .unwrap_or_default();
        let body = gtk::Label::new(Some(&message));
        body.set_xalign(0.0);
        body.set_line_wrap(true);
        body.set_selectable(true);
        content.pack_start(&body, true, true, 0);
        let entry = (kind == ScriptDialogType::Prompt).then(|| {
            let entry = gtk::Entry::new();
            entry.set_text(&request.prompt_get_default_text().unwrap_or_default());
            entry.set_activates_default(true);
            content.pack_start(&entry, false, false, 0);
            entry
        });
        dialog.set_default_response(gtk::ResponseType::Ok);
        self.show(
            Pending::Script {
                request,
                dialog,
                entry,
            },
            local,
        );
        Shown::Shown
    }

    /// `run-file-chooser`: a native GTK chooser.
    pub fn file(&mut self, request: FileChooserRequest, local: &LocalSender) -> Shown {
        if !self.admit() {
            request.cancel();
            return Shown::Dismissed;
        }
        let multiple = request.selects_multiple();
        let dialog = gtk::FileChooserDialog::with_buttons(
            Some(&chrome::file_chooser_title(&self.package, multiple)),
            Some(&self.parent),
            gtk::FileChooserAction::Open,
            &[
                ("_Cancel", gtk::ResponseType::Cancel),
                ("_Open", gtk::ResponseType::Accept),
            ],
        );
        dialog.set_select_multiple(multiple);
        if let Some(filter) = request.mime_types_filter() {
            dialog.set_filter(&filter);
        }
        dialog.set_extra_widget(&badge(&self.package));
        self.show(Pending::File { request, dialog }, local);
        Shown::Shown
    }

    /// `run-color-chooser`: a native GTK chooser.
    pub fn colour(&mut self, request: ColorChooserRequest, local: &LocalSender) -> Shown {
        if !self.admit() {
            request.cancel();
            return Shown::Dismissed;
        }
        let dialog = gtk::ColorChooserDialog::new(
            Some(&chrome::colour_chooser_title(&self.package)),
            Some(&self.parent),
        );
        dialog.set_rgba(&request.rgba());
        let label = badge(&self.package);
        let content = dialog.content_area();
        content.pack_start(&label, false, false, 0);
        content.reorder_child(&label, 0);
        self.show(Pending::Colour { request, dialog }, local);
        Shown::Shown
    }

    /// Completes dialogue `id` with `response`; a response for a dialogue
    /// already completed is ignored.
    pub fn respond(&mut self, id: u64, response: gtk::ResponseType) {
        if let Some(index) = self.open.iter().position(|(open, _)| *open == id) {
            let (_, pending) = self.open.swap_remove(index);
            pending.complete(response);
        }
    }

    /// Completes every open dialogue as cancelled and destroys it.
    pub fn dismiss_all(&mut self) {
        for (_, pending) in self.open.drain(..) {
            pending.complete(gtk::ResponseType::Cancel);
        }
    }
}

impl Drop for Dialogs {
    fn drop(&mut self) {
        self.dismiss_all();
    }
}

/// Plugin text in a host dialog: control and bidirectional characters are
/// replaced; line breaks are kept.
fn display_text(text: &str) -> String {
    text.split('\n')
        .map(|line| myxstream_ipc::client::sanitise_for_display(line).into_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod impl_tests;
