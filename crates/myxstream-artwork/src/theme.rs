//! The platform-neutral theme pieces: file change stamps and
//! bounded reads, the deck theme projection with its digest, and a fixed
//! skin source for runs without a desktop.
//!
//! The one live `SkinSource` implementation and its poll cadence live in
//! this crate's platform module. File access
//! goes through [`FileProbe`] so the poll is tested with fakes; [`FsProbe`]
//! is the real one.

use std::fs::File;
use std::io::Read as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use futures_core::Stream;
use myxstream_core::skin::source::{SkinChanges, SkinSnapshot, SkinSource};

use myxstream_core::skin::DeckArtworkTokens;
use myxstream_core::skin::ThemeMode;
use myxstream_core::values::Digest;
use rustix::fs::{Mode, OFlags};

use crate::{ArtworkPalette, KeyPalette};

/// The change stamp of one input file, from one `stat(2)` that follows
/// symlinks: `(st_mtime_ns, st_size)` plus `st_ctime_ns` and
/// `(st_dev, st_ino)`. The last two catch a replacement that keeps the
/// modification time and size (an atomic rename of a copied file).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct FileStamp {
    pub modified_ns: i128,
    pub size: u64,
    /// `st_ctime_ns`: the inode's last status change.
    pub changed_ns: i128,
    /// `st_dev`: the file system holding the file.
    pub device: u64,
    /// `st_ino`: the file's inode on that file system.
    pub inode: u64,
}

/// Read access to theme input files.
pub trait FileProbe {
    /// Whether `path` is an existing directory.
    fn is_dir(&self, path: &Path) -> bool;

    /// Whether `path` is an existing regular file, following symlinks.
    fn is_file(&self, path: &Path) -> bool;

    /// The file's change stamp, or `None` when it cannot be `stat`ed.
    fn stamp(&self, path: &Path) -> Option<FileStamp>;

    /// The whole file, or `None` when it is missing, unreadable, not a
    /// regular file, or longer than `limit` bytes.
    fn read(&self, path: &Path, limit: usize) -> Option<Vec<u8>>;
}

impl<P: FileProbe + ?Sized> FileProbe for &P {
    fn is_dir(&self, path: &Path) -> bool {
        (**self).is_dir(path)
    }

    fn is_file(&self, path: &Path) -> bool {
        (**self).is_file(path)
    }

    fn stamp(&self, path: &Path) -> Option<FileStamp> {
        (**self).stamp(path)
    }

    fn read(&self, path: &Path, limit: usize) -> Option<Vec<u8>> {
        (**self).read(path, limit)
    }
}

/// The real file system.
///
/// Reads open with `O_NONBLOCK`, so a FIFO planted at a theme path can never
/// stall the 1 s poll, and refuse anything but a regular file.
#[derive(Clone, Copy, Debug, Default)]
pub struct FsProbe;

impl FileProbe for FsProbe {
    fn is_dir(&self, path: &Path) -> bool {
        std::fs::metadata(path).is_ok_and(|metadata| metadata.is_dir())
    }

    fn is_file(&self, path: &Path) -> bool {
        std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
    }

    fn stamp(&self, path: &Path) -> Option<FileStamp> {
        let metadata = std::fs::metadata(path).ok()?;
        Some(FileStamp {
            modified_ns: i128::from(metadata.mtime()) * 1_000_000_000
                + i128::from(metadata.mtime_nsec()),
            size: metadata.size(),
            changed_ns: i128::from(metadata.ctime()) * 1_000_000_000
                + i128::from(metadata.ctime_nsec()),
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }

    fn read(&self, path: &Path, limit: usize) -> Option<Vec<u8>> {
        let descriptor = rustix::fs::open(
            path,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?;
        let file = File::from(descriptor);
        if !file.metadata().ok()?.is_file() {
            return None;
        }
        let mut bytes = Vec::new();
        let cap = u64::try_from(limit).ok()?.checked_add(1)?;
        file.take(cap).read_to_end(&mut bytes).ok()?;
        (bytes.len() <= limit).then_some(bytes)
    }
}

/// The packaged touch-strip walls drawn for one theme each (the `follow`
/// art). These are
/// asset identities, named after the art; which wall the active theme
/// selects is the skin's matching, never the renderer's.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ThemeWall {
    CatppuccinLatte,
    Catppuccin,
    Ethereal,
    Everforest,
    FlexokiLight,
    Gruvbox,
    Hackerman,
    Kanagawa,
    Lumon,
    MatteBlack,
    Miasma,
    Nord,
    OsakaJade,
    Retro82,
    Ristretto,
    RosePine,
    TokyoNight,
    Vantablack,
    White,
}

/// The art a `follow` touch strip shows.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum FollowArt {
    /// The neutral default: the base wall, always recoloured from the
    /// palette it was drawn in ([`crate::packaged::touch_strip_source`]) to
    /// the live art palette, so it shows the active colours under any skin
    /// and any theme.
    #[default]
    Default,
    /// The wall drawn for the active theme, shown as drawn.
    Theme(ThemeWall),
}

/// The skin's choices for packaged deck art: the `follow`
/// wall matched from the deck theme, and the brand wordmark's ink.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeckArt {
    pub follow: FollowArt,
    pub wordmark: myxstream_core::skin::Color,
}

/// Everything deckd renders from the active theme: the live art
/// palette (the retint target), the ten read art roles, the Deck Key
/// palette, the theme slug (`""` when unknown) and the skin's art choices.
#[derive(Clone, Debug, PartialEq)]
pub struct DeckTheme {
    pub artwork: DeckArtworkTokens,
    pub art_palette: ArtworkPalette,
    pub keys: KeyPalette,
    pub wash: myxstream_core::pulse::WashPalette,
    pub theme: String,
    /// Derived from the snapshot by the skin's projection: the `follow`
    /// wall depends only on [`DeckTheme::theme`] and the wordmark is fixed
    /// per skin, so [`DeckTheme::digest`] (which covers the slug) still
    /// changes whenever these do under one skin.
    pub art: DeckArt,
}

impl DeckTheme {
    /// Stable identity of every semantic input used by deck composition.
    ///
    /// The digest covers the completed artwork palette, Deck Key palette
    /// and active theme slug. The wire only promises that this digest
    /// changes when those rendered inputs change, so this encoding uses
    /// their resolved channel bytes directly rather than making JSON
    /// spelling part of the wire contract.
    #[must_use]
    pub fn digest(&self) -> Digest {
        let mut bytes = Vec::with_capacity(128 + self.theme.len());
        for role in crate::palette::ARTWORK_ROLES {
            append_optional_color(&mut bytes, self.art_palette.color(role));
        }
        let ramp = self.art_palette.ramp_colors();
        bytes.extend_from_slice(&u64::try_from(ramp.len()).unwrap_or(u64::MAX).to_le_bytes());
        for color in ramp {
            append_optional_color(&mut bytes, *color);
        }
        for color in [
            self.keys.red,
            self.keys.green,
            self.keys.blue,
            self.keys.cyan,
            self.keys.magenta,
            self.keys.yellow,
            self.keys.orange,
            self.keys.background_deep,
            self.keys.surface,
            self.keys.foreground_bright,
            self.keys.foreground_dim,
            self.keys.key_surface,
            self.keys.ink,
        ] {
            append_color(&mut bytes, color);
        }
        bytes.push(match self.keys.mode {
            ThemeMode::Light => 0,
            ThemeMode::Dark => 1,
        });
        bytes.extend_from_slice(self.theme.as_bytes());
        Digest::of(&bytes)
    }
}

fn append_optional_color(bytes: &mut Vec<u8>, color: Option<myxstream_core::skin::Color>) {
    if let Some(color) = color {
        bytes.push(1);
        append_color(bytes, color);
    } else {
        bytes.push(0);
    }
}

fn append_color(bytes: &mut Vec<u8>, color: myxstream_core::skin::Color) {
    bytes.extend_from_slice(&[color.red, color.green, color.blue]);
}

/// A skin source whose snapshot never changes, for runs without desktop
/// theme inputs such as the headless GUI. Its change stream never yields.
#[derive(Clone, Debug)]
pub struct FixedSkinSource {
    pub(crate) snapshot: Arc<SkinSnapshot>,
    pub(crate) follows_desktop: bool,
}

impl FixedSkinSource {
    #[must_use]
    pub fn new(snapshot: Arc<SkinSnapshot>) -> Self {
        Self {
            snapshot,
            follows_desktop: true,
        }
    }
}

impl SkinSource for FixedSkinSource {
    fn follows_desktop(&self) -> bool {
        self.follows_desktop
    }

    fn read(&self) -> Arc<SkinSnapshot> {
        Arc::clone(&self.snapshot) // clone: every reader shares the one fixed snapshot.
    }

    fn changes(&self) -> SkinChanges {
        Box::pin(Unchanging)
    }
}

/// A stream that stays pending: nothing changes.
struct Unchanging;

impl Stream for Unchanging {
    type Item = Arc<SkinSnapshot>;

    fn poll_next(self: Pin<&mut Self>, _context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Poll::Pending
    }
}
