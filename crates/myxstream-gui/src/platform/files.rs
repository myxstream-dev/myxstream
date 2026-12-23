//! Native file dialogues through the xdg-desktop-portal `FileChooser`
//! (`ashpd`).
//!
//! Every chooser the product opens is a [`FileDialogKind`] whose title,
//! filter and default suffix are fixed, with the file
//! suffixes (`.myxbackup`). The application wraps
//! each call in the overlay host's native
//! child (`OverlayStack::begin_native_child`/`end_native_child`)
//! and returns focus to the opener afterwards.
//!
//! **No parent window (accepted difference).**
//! The request carries no `WindowIdentifier`: iced 0.14 hands out the
//! raw window handle only inside `window::run` on its event-loop thread,
//! and the Wayland export (xdg-foreign) is an `async` ashpd call taking raw
//! surface and display pointers. Doing it would need `unsafe` to move those
//! pointers to a task, or blocking the event loop on a Wayland round trip,
//! plus ashpd's `raw_handle` and `wayland` features. The chooser is still
//! modal to the application (the overlay host blocks input meanwhile) and
//! focus returns to the opener; the compositor places it on its own.

use std::fmt;
use std::path::PathBuf;

use ashpd::desktop::file_chooser::{FileFilter, SelectedFiles};
use iced::futures::future::BoxFuture;

/// Open an existing file or save a new one.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum DialogMode {
    Open,
    Save,
}

/// One chooser's fixed presentation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DialogSpec {
    pub title: &'static str,
    pub mode: DialogMode,
    /// Open mode selects folders rather than files.
    pub directory: bool,
    /// The format-specific filter: its label and glob patterns.
    pub filter: Option<(&'static str, &'static [&'static str])>,
    /// The default suffix: appended to a saved name that has none.
    pub default_suffix: Option<&'static str>,
}

/// Every product file chooser.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum FileDialogKind {
    /// Settings → Plugins.
    PluginPackage,
    /// Control editor image.
    ControlImage,
    /// Control Desk page background image.
    PageBackgroundImage,
    /// Editor icon pack.
    IconPack,
    /// Editor local file.
    LocalFile,
    /// Open's `fileOrFolder` route.
    Folder,
    /// Editor sound library.
    SoundFile,
    /// Editor executable command.
    ExecutableCommand,
    /// Settings: **Back up…**, titled
    /// "Back up Stream Deck settings".
    ExportDeviceSettings,
    /// Settings: **Restore…**, titled
    /// "Restore Stream Deck settings".
    ImportDeviceSettings,
    /// Settings, profile export.
    ExportProfile,
    /// Settings, profile import.
    ImportProfile,
    /// Settings → Advanced.
    ExportDiagnostics,
    /// Control Desk screensaver image.
    ScreensaverImage,
    /// Control Desk device backup.
    BackUpDevice,
    /// Control Desk device backup restore.
    RestoreDeviceBackup,
}

const STATIC_IMAGES: (&str, &[&str]) = (
    "Static images (*.png *.jpg *.jpeg *.webp)",
    &["*.png", "*.jpg", "*.jpeg", "*.webp"],
);
const DEVICE_SETTINGS: (&str, &[&str]) =
    ("myXstream device settings (*.myxbackup)", &["*.myxbackup"]);
const DEVICE_BACKUPS: (&str, &[&str]) =
    ("myXstream device backups (*.myxbackup)", &["*.myxbackup"]);
const PROFILES: (&str, &[&str]) = ("myXstream profiles (*.myxprofile)", &["*.myxprofile"]);
const SOUND_FILES: (&str, &[&str]) = (
    "Audio files (*.wav *.flac *.ogg *.oga *.opus *.mp3 *.aiff *.aif)",
    &[
        "*.wav", "*.flac", "*.ogg", "*.oga", "*.opus", "*.mp3", "*.aiff", "*.aif",
    ],
);

impl FileDialogKind {
    /// The chooser's title, filter and suffix.
    #[must_use]
    #[expect(
        clippy::too_many_lines,
        reason = "the exhaustive dialog-kind table is clearer kept in one match"
    )]
    pub const fn spec(self) -> DialogSpec {
        let (title, mode, directory, filter, default_suffix) = match self {
            Self::PluginPackage => (
                "Install plugin",
                DialogMode::Open,
                false,
                Some((
                    "Stream Deck plugin packages",
                    &["*.streamDeckPlugin", "*.zip"] as &[&str],
                )),
                None,
            ),
            Self::ControlImage => (
                "Choose an image for this control",
                DialogMode::Open,
                false,
                Some(STATIC_IMAGES),
                None,
            ),
            Self::PageBackgroundImage => (
                "Choose a page background image",
                DialogMode::Open,
                false,
                Some(STATIC_IMAGES),
                None,
            ),
            Self::IconPack => (
                "Import a Stream Deck icon pack",
                DialogMode::Open,
                false,
                Some((
                    "Stream Deck icon packs (*.streamDeckIconPack)",
                    &["*.streamDeckIconPack"] as &[&str],
                )),
                None,
            ),
            Self::LocalFile => (
                "Choose a local file to open",
                DialogMode::Open,
                false,
                None,
                None,
            ),
            Self::Folder => (
                "Choose a folder to open",
                DialogMode::Open,
                true,
                None,
                None,
            ),
            Self::SoundFile => (
                "Choose a sound file",
                DialogMode::Open,
                false,
                Some(SOUND_FILES),
                None,
            ),
            Self::ExecutableCommand => (
                "Choose an executable command",
                DialogMode::Open,
                false,
                None,
                None,
            ),
            Self::ExportDeviceSettings => (
                "Back up Stream Deck settings",
                DialogMode::Save,
                false,
                Some(DEVICE_SETTINGS),
                Some("myxbackup"),
            ),
            Self::ImportDeviceSettings => (
                "Restore Stream Deck settings",
                DialogMode::Open,
                false,
                Some(DEVICE_SETTINGS),
                None,
            ),
            Self::ExportProfile => (
                "Export Control Deck profile",
                DialogMode::Save,
                false,
                Some(PROFILES),
                Some("myxprofile"),
            ),
            Self::ImportProfile => (
                "Import a Control Deck profile",
                DialogMode::Open,
                false,
                Some(PROFILES),
                None,
            ),
            Self::ExportDiagnostics => (
                "Export myXstream diagnostics",
                DialogMode::Save,
                false,
                Some(("JSON files (*.json)", &["*.json"] as &[&str])),
                Some("json"),
            ),
            Self::ScreensaverImage => (
                "Choose a static screensaver image",
                DialogMode::Open,
                false,
                Some((
                    "Images (*.png *.jpg *.jpeg *.webp)",
                    &["*.png", "*.jpg", "*.jpeg", "*.webp"] as &[&str],
                )),
                None,
            ),
            Self::BackUpDevice => (
                "Back up this Control Deck device",
                DialogMode::Save,
                false,
                Some(DEVICE_BACKUPS),
                Some("myxbackup"),
            ),
            Self::RestoreDeviceBackup => (
                "Choose a Control Deck device backup",
                DialogMode::Open,
                false,
                Some(DEVICE_BACKUPS),
                None,
            ),
        };
        DialogSpec {
            title,
            mode,
            directory,
            filter,
            default_suffix,
        }
    }
}

/// The diagnostics export through the private atomic writer the CLI also uses
/// (`myxstream_store::private_file`): regular-file destinations
/// only. Kept in the file platform seam so screens never perform
/// filesystem operations directly.
///
/// # Errors
///
/// A fixed reason text for each refusal.
pub fn write_private_diagnostics(dest: &std::path::Path, json: &str) -> Result<(), String> {
    use myxstream_store::private_file::{PrivateWriteError as E, write_private_json};
    write_private_json(dest, json).map_err(|error| {
        String::from(match error {
            E::Symlink => "the selected file is a symbolic link",
            E::NotRegular => "the selected destination is not a regular file",
            E::MissingParent | E::ParentNotDirectory => "the selected folder is unavailable",
            E::Inspect(_) | E::Write(_) => "the file could not be written",
        })
    })
}

/// Why a chooser produced no path (cancellation is `Ok(None)`).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum FileDialogError {
    /// The portal is unavailable or refused the request.
    #[error("the file chooser is unavailable")]
    Portal(#[source] ashpd::Error),
    /// The chosen URI is not a local file path.
    #[error("the chosen file is not a local path")]
    NotLocal,
}

/// The file chooser seam.
pub trait FileDialogs: Send + Sync + fmt::Debug {
    /// Shows the chooser; `Ok(None)` when the user cancels.
    fn choose(
        &self,
        kind: FileDialogKind,
    ) -> BoxFuture<'static, Result<Option<PathBuf>, FileDialogError>>;
}

/// The desktop's catch-all behaviour, if known.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum CatchAll {
    Supplied,
    Absent,
    Unknown,
}

/// The xdg-desktop-portal `FileChooser`.
#[derive(Clone, Copy, Debug)]
pub(super) struct PortalFileDialogs(pub(super) fn() -> CatchAll);

impl FileDialogs for PortalFileDialogs {
    fn choose(
        &self,
        kind: FileDialogKind,
    ) -> BoxFuture<'static, Result<Option<PathBuf>, FileDialogError>> {
        let catch_all = self.0;
        Box::pin(async move {
            let catch_all = tokio::task::spawn_blocking(catch_all)
                .await
                .unwrap_or(CatchAll::Unknown);
            choose_portal(kind, catch_all, send_portal_request).await
        })
    }
}

async fn choose_portal(
    kind: FileDialogKind,
    catch_all: CatchAll,
    send: impl AsyncFnOnce(DialogSpec, Vec<FileFilter>) -> Result<Option<PathBuf>, FileDialogError>,
) -> Result<Option<PathBuf>, FileDialogError> {
    let spec = kind.spec();
    let mut filters = Vec::new();
    if let Some((label, globs)) = spec.filter {
        let filter = globs
            .iter()
            .fold(FileFilter::new(label), |filter, glob| filter.glob(glob));
        filters.push(filter);
    }
    if catch_all != CatchAll::Supplied {
        filters.push(FileFilter::new("All files").glob("*"));
    }
    let path = send(spec, filters).await?;
    Ok(path.map(|path| match (spec.mode, spec.default_suffix) {
        (DialogMode::Save, Some(suffix)) => with_default_suffix(path, suffix),
        _ => path,
    }))
}

async fn send_portal_request(
    spec: DialogSpec,
    filters: Vec<FileFilter>,
) -> Result<Option<PathBuf>, FileDialogError> {
    let request = match spec.mode {
        DialogMode::Open => {
            SelectedFiles::open_file()
                .title(spec.title)
                .modal(true)
                .directory(spec.directory)
                .multiple(false)
                .filters(filters)
                .send()
                .await
        }
        DialogMode::Save => {
            SelectedFiles::save_file()
                .title(spec.title)
                .modal(true)
                .filters(filters)
                .send()
                .await
        }
    };
    let response = match request.and_then(|request| request.response()) {
        Ok(files) => files,
        Err(ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled)) => return Ok(None),
        Err(error) => return Err(FileDialogError::Portal(error)),
    };
    let Some(uri) = response.uris().first() else {
        return Ok(None);
    };
    local_path(uri.as_str())
        .map(Some)
        .ok_or(FileDialogError::NotLocal)
}

/// No file chooser: every request is cancelled (headless runs).
#[derive(Clone, Copy, Debug, Default)]
pub struct NoFileDialogs;

impl FileDialogs for NoFileDialogs {
    fn choose(
        &self,
        _kind: FileDialogKind,
    ) -> BoxFuture<'static, Result<Option<PathBuf>, FileDialogError>> {
        Box::pin(async { Ok(None) })
    }
}

/// A `file://` URI's path, percent-decoded; `None` for anything else.
#[must_use]
pub fn local_path(uri: &str) -> Option<PathBuf> {
    let encoded = uri.strip_prefix("file://")?;
    if !encoded.starts_with('/') {
        return None;
    }
    let mut bytes = Vec::with_capacity(encoded.len());
    let mut input = encoded.bytes();
    while let Some(byte) = input.next() {
        if byte == b'%' {
            let high = input.next().and_then(hex_value)?;
            let low = input.next().and_then(hex_value)?;
            bytes.push(high << 4 | low);
        } else {
            bytes.push(byte);
        }
    }
    if bytes.contains(&0) {
        return None;
    }
    Some(PathBuf::from(
        <std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(bytes),
    ))
}

const fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// The default suffix: a saved name with no extension gets one.
#[must_use]
pub fn with_default_suffix(path: PathBuf, suffix: &str) -> PathBuf {
    if path.extension().is_some() {
        path
    } else {
        path.with_extension(suffix)
    }
}

#[cfg(test)]
mod tests;
