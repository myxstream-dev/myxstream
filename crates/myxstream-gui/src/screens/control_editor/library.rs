//! Icon-library loading, naming and duration formatting support.

use super::{
    Arc, BTreeMap, Count, EditorSelection, IconList, IconListParams, IconListParts, IconRow, Int,
    LiveEdit, LiveEditParams, Message, PackageId, QueuedEdit, QueuedLiveEdit, SubmittedEdit, Task,
    ValidateLiveEdit, WriteFailure, deck_error_text,
};
use std::collections::BTreeSet;

/// The live-edit queue's key for a selected control.
pub(super) fn write_key(selection: &EditorSelection) -> String {
    format!(
        "{}:{}:{}:{:?}:{}",
        selection.device.as_str(),
        selection.profile.as_str(),
        selection.page.as_str(),
        selection.slot.kind,
        selection.slot.index.get()
    )
}

pub(super) fn send_live_edit(
    handle: &crate::links::deck::Handle,
    dispatch: QueuedLiveEdit<String, QueuedEdit>,
) -> (Task<Message>, SubmittedEdit) {
    let QueuedLiveEdit {
        key,
        params,
        expected_revision,
    } = dispatch;
    let QueuedEdit {
        device_id,
        op,
        generation,
        submitted,
        field,
        identity,
    } = params;
    let request = LiveEditParams {
        device_id,
        expected_revision,
        op,
    };
    let submitted = SubmittedEdit {
        control: submitted,
        generation,
        revision: None,
        echoed: false,
        identity,
    };
    // clone: the validation/write task owns its connection handle.
    let handle = handle.clone();
    let connection = handle.generation();
    (
        Task::perform(
            async move {
                // clone: validation and the following write use the same request value.
                match handle.call::<ValidateLiveEdit>(request.clone()).await {
                    Ok(_) => handle
                        .call::<LiveEdit>(request)
                        .await
                        .map_err(|error| match &error {
                            myxstream_ipc::client::ClientError::Rpc(rpc)
                                if rpc.code() == myxstream_ipc::error::Code::Conflict =>
                            {
                                WriteFailure::Conflict
                            }
                            _ => WriteFailure::Failed(deck_error_text(&error)),
                        }),
                    Err(myxstream_ipc::client::ClientError::Rpc(rpc))
                        if rpc.code() == myxstream_ipc::error::Code::InvalidValue
                            && rpc.data().text("rule") == Some("action_settings") =>
                    {
                        Err(WriteFailure::Invalid {
                            sentence: rpc.message_text().to_owned(),
                            field: rpc
                                .data()
                                .text("path")
                                .and_then(field_from_validation_path)
                                .or(field),
                        })
                    }
                    // An advisory preflight must not turn a disconnected or
                    // timed-out daemon into a new write failure. The mutation
                    // still gets its normal bounded attempt and authoritative
                    // reply.
                    Err(myxstream_ipc::client::ClientError::DaemonUnavailable(_)) => handle
                        .call::<LiveEdit>(request)
                        .await
                        .map_err(|error| WriteFailure::Failed(deck_error_text(&error))),
                    Err(myxstream_ipc::client::ClientError::Rpc(rpc))
                        if rpc.code() == myxstream_ipc::error::Code::MethodNotFound =>
                    {
                        handle
                            .call::<LiveEdit>(request)
                            .await
                            .map_err(|error| WriteFailure::Failed(deck_error_text(&error)))
                    }
                    Err(error) => Err(WriteFailure::Failed(deck_error_text(&error))),
                }
            },
            move |result| {
                Message::Written {
                    connection: Some(connection),
                    // clone: the task callback retains its form key for completion routing.
                    key: key.clone(),
                    generation,
                    result: result.map(Box::new),
                }
            },
        ),
        submitted,
    )
}

fn field_from_validation_path(path: &str) -> Option<String> {
    let (_, field) = path.rsplit_once("/settings/")?;
    (!field.is_empty() && !field.contains('/')).then(|| field.replace("~1", "/").replace("~0", "~"))
}

/// The reference choosing a library row stores: a bundled Deck Key's theme
/// glyph, any other row's asset.
fn icon_reference(icon: &myxstream_ipc::dto::deck::asset::Icon) -> String {
    icon.glyph
        .as_ref()
        .map_or_else(|| icon.asset.as_str(), |glyph| glyph.as_str())
        .to_owned()
}

/// Every library row's reference and name, every pack in pack order, read
/// in pages without previews (`deck.icon.list`).
pub(super) async fn load_library_names(
    handle: crate::links::deck::Handle,
    bundled_packs: BTreeSet<String>,
) -> Result<Vec<(String, String, bool)>, String> {
    let mut offset = Count::default();
    let mut rows = Vec::new();
    loop {
        let params = IconListParams::new(IconListParts {
            pack_id: None,
            offset: Some(offset),
            limit: Int::<1, 512>::new(512),
            include_previews: Some(false),
        })
        .map_err(|error| error.to_string())?;
        let page = handle
            .call::<IconList>(params)
            .await
            .map_err(|error| deck_error_text(&error))?
            .into_parts();
        rows.extend(page.icons.into_vec().into_iter().map(|icon| {
            let bundled = bundled_packs.contains(icon.pack_id.as_str());
            (
                icon_reference(&icon),
                icon.name.as_str().to_owned(),
                bundled,
            )
        }));
        let Some(next) = page.next_offset else {
            return Ok(rows);
        };
        offset = next;
    }
}

/// Library row names by the reference choosing the row stores, so the Icon
/// button names a library image before the picker has opened. Read once from every pack, and kept in step with the
/// rows the picker reads; read again after a pack is installed or removed,
/// or deckd reconnects.
#[derive(Debug, Default)]
pub(super) struct LibraryNames {
    names: BTreeMap<String, String>,
    pub(super) bundled: BTreeSet<String>,
    sources_known: bool,
    read: NamesRead,
    /// The number of the latest read: a reply from an earlier read, which a
    /// pack change has made stale, is dropped.
    latest: u64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum NamesRead {
    #[default]
    Unread,
    Reading,
    Read,
}

impl LibraryNames {
    pub(super) fn name(&self, reference: &str) -> Option<&str> {
        self.names.get(reference).map(String::as_str)
    }

    pub(super) fn observe_sources(&mut self, known: bool) {
        if known && !self.sources_known {
            self.sources_known = true;
            self.forget();
        }
    }

    pub(super) fn unread(&self) -> bool {
        self.read == NamesRead::Unread
    }

    /// Starts a read and returns its number.
    pub(super) fn reading(&mut self) -> u64 {
        self.latest = self.latest.wrapping_add(1);
        self.read = NamesRead::Reading;
        self.latest
    }

    /// The latest read replaces the names; an earlier one is dropped.
    pub(super) fn read(&mut self, read: u64, rows: Vec<(String, String, bool)>) {
        if read == self.latest {
            self.names.clear();
            self.bundled.clear();
            for (reference, name, bundled) in rows {
                if bundled {
                    // clone: the same owned reference also remains the name-map key.
                    self.bundled.insert(reference.clone());
                }
                self.names.insert(reference, name);
            }
            self.read = NamesRead::Read;
        }
    }

    /// The latest read failed: the next need reads again.
    pub(super) fn failed(&mut self, read: u64) {
        if read == self.latest {
            self.read = NamesRead::Unread;
        }
    }

    /// Rows the picker read join the names.
    pub(super) fn merge<'r>(
        &mut self,
        rows: impl Iterator<Item = (&'r str, &'r str)>,
        bundled: bool,
    ) {
        for (reference, name) in rows {
            self.names.insert(reference.to_owned(), name.to_owned());
            if bundled {
                self.bundled.insert(reference.to_owned());
            } else {
                self.bundled.remove(reference);
            }
        }
    }

    /// The names may be stale: the next need reads them again. The names
    /// held meanwhile still label the button.
    pub(super) fn forget(&mut self) {
        self.latest = self.latest.wrapping_add(1);
        self.read = NamesRead::Unread;
    }

    pub(super) fn clear(&mut self) {
        self.names.clear();
        self.bundled.clear();
    }
}

pub(super) async fn load_icon_rows(
    handle: crate::links::deck::Handle,
    pack: String,
) -> Result<Vec<IconRow>, String> {
    let pack_id = PackageId::new(pack).map_err(|error| error.to_string())?;
    let mut offset = Count::default();
    let mut rows = Vec::new();
    loop {
        let params = IconListParams::new(IconListParts {
            // clone: every page request owns the same pack id until pagination completes.
            pack_id: Some(pack_id.clone()),
            offset: Some(offset),
            limit: Int::<1, 512>::new(128),
            include_previews: Some(true),
        })
        .map_err(|error| error.to_string())?;
        let page = handle
            .call::<IconList>(params)
            .await
            .map_err(|error| deck_error_text(&error))?
            .into_parts();
        rows.extend(page.icons.into_vec().into_iter().map(|icon| {
            let reference = icon_reference(&icon);
            IconRow {
                name: icon.name.as_str().to_owned(),
                tags: icon
                    .tags
                    .into_vec()
                    .into_iter()
                    .map(|tag| tag.as_str().to_owned())
                    .collect(),
                reference,
                preview: icon
                    .preview
                    .as_ref()
                    .map(|preview| Arc::<[u8]>::from(preview.png())),
                source: icon
                    .preview
                    .as_ref()
                    .map(|preview| Arc::<str>::from(preview.to_wire())),
            }
        }));
        let Some(next) = page.next_offset else {
            return Ok(rows);
        };
        offset = next;
    }
}

/// Formats an integral millisecond duration as seconds without insignificant
/// trailing zeroes, as used by the tray and Contains copy.
pub(crate) fn milliseconds_as_seconds(milliseconds: i64) -> String {
    let whole = milliseconds / 1_000;
    let remainder = milliseconds.rem_euclid(1_000);
    if remainder == 0 {
        return whole.to_string();
    }
    let mut value = format!("{whole}.{remainder:03}");
    while value.ends_with('0') {
        value.pop();
    }
    value
}
