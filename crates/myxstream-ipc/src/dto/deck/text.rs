//! deckd's fixed texts as one [`crate::text::FixedText`] set, in the order of
//! the error table.
//!
//! - A file-admission refusal has one text per check, so it
//!   contributes 21 texts, in the order of the checks.
//! - The invalid-backup sentence is shared with audiod ("The backup is not valid;
//!   nothing was changed."). Every wire text names one `FixedText`, so the
//!   site uses [`crate::dto::audio::AudioText::InvalidBackup`] and this set
//!   has no copy.
//! - An invalid action setting uses a built-in validator text,
//!   not a text of this set: a [`ValidatorText`], an open set checked
//!   at construction.
//!
//! The path, non-file and file-size refusals keep their constructors
//! here because the plugin wire reuses them; every other
//! site's constructor is in [`super::errors`].

use crate::error::RpcError;
use crate::text::{FixedText, fixed_text_set, is_plain_sentence};
use crate::types::{Count, ExternalText, Sentence};

fixed_text_set! {
    /// Deckd's per-site texts, including the file-admission texts.
    pub enum DeckText {
        UnknownDeck => "Unknown deck.",
        UnknownProfile => "Unknown deck profile.",
        UnknownPage => "Unknown deck page.",
        UnknownControl => "Unknown control.",
        UnknownContextRule => "Unknown context rule.",
        UnknownHistoryEntry => "Unknown history entry.",
        IconPackNotInstalled => "Icon pack is not installed.",
        DestinationExists => "The destination already exists; choose a new file name.",
        ConfigurationChanged => "Deck configuration changed; refresh and retry.",
        RemovalImpactChanged => "Profile removal impact changed; review and confirm again.",
        FileChanged => "The file changed after it was inspected; inspect it again.",
        NotPrepared => "Set up this deck first.",
        Disconnected => "Deck is not connected.",
        NoDisplay => "This deck has no display.",
        NoTouchStrip => "This deck has no touch strip.",
        Unsupported => "This Stream Deck is not supported.",
        ControlsHeldIdentify => "Release held controls before identifying.",
        ControlsHeldRestore => "Release every control before restoring this device.",
        StillConnected => "Disconnect the device before removing it.",
        ReadOnlyProfile => "Read-only bundled profile cannot be edited.",
        NotEffectiveProfile => "Live edit requires the active profile.",
        NothingLive => "No profile is live on this deck.",
        OutsideGeometry => "Control is outside the current device geometry.",
        Occupied => "Destination is occupied.",
        EmptySlot => "Choose an assigned control to test.",
        LastPage => "A profile needs at least one page.",
        MissingResources => "Import or repair missing image resources first.",
        IncompatibleType => "This backup is for a different Stream Deck type.",
        DraftDirty => "This profile has unpublished draft changes; publish or discard them first.",
        DraftStale => "The draft is based on an older layout; discard it and edit again.",
        TargetHeld => "Release the deck key holding this target before testing its mute.",
        VirtualDevice => "This operation is not available for a virtual deck.",
        NoBackup => "The store has no backup to restore.",
        TargetUnavailable => "The audio target is unavailable.",
        PackageMissing => "The source package for this profile is unavailable.",
        IndexOutOfRange => "The position is outside the list.",
        StateOutOfRange => "The state is outside this control's states.",
        FirstPage => "Page 1 cannot be removed.",
        ControlsHeldReset => "Release every control before resetting this device.",
        AudioConfirmation => "Confirmation is required because this test changes live audio.",
        DesktopConfirmation => "Confirmation is required because this test changes the desktop.",
        PluginAction => "Imported plugin actions cannot be run by Control Test.",
        NoBoundedTest => "This built-in action does not have a bounded test.",
        BundledIconPack => "Bundled icon packs cannot be removed.",
        UnsupportedControls => "Profile contains unsupported controls; acknowledge them to export.",
        ConfirmationRequired => "Confirmation is required.",
        ProtectedProfile => "This profile cannot be deleted.",
        ReservedLocation => "This location cannot be used.",
        NotBundledProfile => "Export as a Stream Deck profile needs an installed package profile.",
        NotVirtual => "This device is not a virtual deck.",
        StaleGeneration => "Input generation is stale; refresh the device state.",
        NameTaken => "A profile with that name already exists.",
        SelfApplication => "myXstream cannot be mapped to a profile.",
        DefaultPinned => "The default profile cannot be pinned to an app.",
        ScreensaverAfterSleep => "The screensaver must start before display sleep.",
        NotAFile => "Choose a local file.",
        FileImageFormat => "Image must be a PNG, JPEG or WebP file.",
        FileImageSize => "Image exceeds the 8 MiB limit.",
        FileImageAnimated => "Animated images are not supported.",
        FileImageDimensions => "Image dimensions exceed the safe rendering limit.",
        FileImageDecode => "Image could not be decoded.",
        FileArchive => "File is not a valid archive.",
        FileArchiveMembers => "Archive contains unsafe or duplicate members.",
        FileArchiveLimits => "Archive exceeds its size limits.",
        FileBackupKind => "This is not a myXstream device backup.",
        FileBackupManifest => "Backup manifest is invalid.",
        FileBackupContents => "Backup contents do not match its manifest.",
        FileBackupResources => "Backup references missing or invalid image resources.",
        FileBackupConfiguration => "Backup configuration is invalid.",
        FileProfileKind => "This is not a myXstream profile archive.",
        FileProfileManifest => "Profile archive manifest is invalid.",
        FileProfileResources => "Profile archive references missing or invalid image resources.",
        FileProfileLayout => "Profile archive layout is invalid.",
        FileIconPackId => "Icon pack folder must use a reverse-DNS identifier.",
        FileIconPackCount => "Icon pack must contain between 1 and 512 icons.",
        FileIconPackMetadata => "Icon pack metadata is invalid.",
        FileIconPackImage => "Icon pack image is invalid.",
        DanglingProfileReference => "A Switch Profile key targets a profile that does not exist.",
        ContainerNotChild => "Only a child of a container can have container settings.",
        ContainerMismatch => "The child's container settings do not match its container.",
        CollectionTooLarge => "The deck's profiles exceed the saved size limit; remove profiles or pages first.",
        TooManyIconPacks => "At most 512 icon packs can be installed.",
        PreviewTooLarge => "Preview is unavailable for this page or device.",
        TooManyContextRules => "A deck can have at most 128 context rules.",
        FileTooLarge => "The file exceeds its size limit.",
        TooManyProfiles => "A deck can have at most 10 profiles.",
        RevisionExhausted => "The deck configuration revision limit is reached.",
        AuthoringTooLarge => "The deck's profiles and drafts exceed the editing size limit; discard drafts or remove profiles.",
        TooManyDevices => "myXstream can remember at most 64 decks; remove one first.",
        AlreadyPrepared => "This deck is already set up.",
        AudioDisconnected => "The Audio Desk is disconnected.",
        AudioUnconfirmed => "The Audio Desk did not confirm the test; it will not be retried.",
        DesktopUnavailable => "Desktop actions are unavailable.",
        NotSaved => "The change could not be saved; nothing was changed.",
        StoreNotLoaded => "A deck store could not be loaded; run myxstream config check.",
        ArtworkUnavailable => "Bundled screensaver artwork is unavailable.",
        SaveUnconfirmed => "The change may not have been saved; refresh before changing it again.",
        EmptyControl => "Empty control.",
        VirtualShapeOccupied => "The grid cannot shrink: a key is assigned outside it.",
        ControlsHeldReshape => "Release every control before reshaping this deck.",
        NoTouchPoints => "This deck has no touch points.",
        SinglePage => "This profile has no other page.",
        NoTouchStripBackground => "This page has no touch-strip background.",
        Format3RevisionDisconnected => "This deck must be connected to choose its profile model code.",
        ControlDeskTimeout => "The Control Desk did not answer in time.",
        ControlDeskTimeoutUnconfirmed => "The Control Desk did not finish in time. The change may still apply.",
        CopiedSourceMissing => "The copied control is no longer there.",
        CrossDeckPageReference => "The copied control points at a page on another deck.",
        CrossDeckProfileReference => "The copied control points at a profile on another deck.",
        PluginSettingsUnreadable => "Plugin settings could not be read. Run myxstream config check, then restore their backup with myxstream config restore-backup plugin_settings:<itemId>.",
        InvalidStoredProfile => "The stored profile is invalid. Remove it or export it for repair.",
        InvalidStoredCollection => "The stored collection is invalid. Reset or remove the deck.",
        InvalidStoredDevice => "The stored device is invalid. Remove the deck to clear it.",
    }
}

impl DeckText {
    /// Every deckd text, in table order (for coverage checks outside the
    /// crate).
    #[must_use]
    pub const fn all() -> &'static [Self] {
        Self::ALL
    }

    /// The error-table site identifier of this text. Tests check the mapping
    /// and diagnostics can log known sites. Replies carry the message text.
    #[must_use]
    #[expect(
        clippy::too_many_lines,
        reason = "the fixed error catalogue remains one auditable site-to-variant table"
    )]
    pub const fn site(self) -> &'static str {
        match self {
            Self::UnknownDeck => "DE01",
            Self::UnknownProfile => "DE02",
            Self::UnknownPage => "DE03",
            Self::UnknownControl => "DE04",
            Self::UnknownContextRule => "DE05",
            Self::UnknownHistoryEntry => "DE06",
            Self::IconPackNotInstalled => "DE07",
            Self::DestinationExists => "DE09",
            Self::ConfigurationChanged => "DE10",
            Self::RemovalImpactChanged => "DE11",
            Self::FileChanged => "DE12",
            Self::NotPrepared => "DE20",
            Self::Disconnected => "DE21",
            Self::NoDisplay => "DE22",
            Self::NoTouchStrip => "DE23",
            Self::Unsupported => "DE24",
            Self::ControlsHeldIdentify => "DE25",
            Self::ControlsHeldRestore => "DE26",
            Self::StillConnected => "DE27",
            Self::ReadOnlyProfile => "DE28",
            Self::NotEffectiveProfile => "DE29",
            Self::NothingLive => "DE30",
            Self::OutsideGeometry => "DE31",
            Self::Occupied => "DE32",
            Self::EmptySlot => "DE33",
            Self::LastPage => "DE34",
            Self::MissingResources => "DE36",
            Self::IncompatibleType => "DE37",
            Self::DraftDirty => "DE38",
            Self::DraftStale => "DE39",
            Self::TargetHeld => "DE40",
            Self::VirtualDevice => "DE41",
            Self::NoBackup => "DE42",
            Self::TargetUnavailable => "DE44",
            Self::PackageMissing => "DE45",
            Self::IndexOutOfRange => "DE46",
            Self::StateOutOfRange => "DE47",
            Self::FirstPage => "DE48",
            Self::ControlsHeldReset => "DE49",
            Self::AudioConfirmation => "DE50",
            Self::DesktopConfirmation => "DE51",
            Self::PluginAction => "DE52",
            Self::NoBoundedTest => "DE53",
            Self::BundledIconPack => "DE54",
            Self::UnsupportedControls => "DE56",
            Self::ConfirmationRequired => "DE57",
            Self::ProtectedProfile => "DE58",
            Self::ReservedLocation => "DE60",
            Self::NotBundledProfile => "DE61",
            Self::NotVirtual => "DE62",
            Self::StaleGeneration => "DE63",
            Self::NameTaken => "DE70",
            Self::SelfApplication => "DE71",
            Self::DefaultPinned => "DE72",
            Self::ScreensaverAfterSleep => "DE73",
            Self::NotAFile => "DE75",
            Self::FileImageFormat
            | Self::FileImageSize
            | Self::FileImageAnimated
            | Self::FileImageDimensions
            | Self::FileImageDecode
            | Self::FileArchive
            | Self::FileArchiveMembers
            | Self::FileArchiveLimits
            | Self::FileBackupKind
            | Self::FileBackupManifest
            | Self::FileBackupContents
            | Self::FileBackupResources
            | Self::FileBackupConfiguration
            | Self::FileProfileKind
            | Self::FileProfileManifest
            | Self::FileProfileResources
            | Self::FileProfileLayout
            | Self::FileIconPackId
            | Self::FileIconPackCount
            | Self::FileIconPackMetadata
            | Self::FileIconPackImage => "DE76",
            Self::DanglingProfileReference => "DE77",
            Self::ContainerNotChild => "DE78",
            Self::ContainerMismatch => "DE79",
            Self::CollectionTooLarge => "DE80",
            Self::TooManyIconPacks => "DE81",
            Self::PreviewTooLarge => "DE82",
            Self::TooManyContextRules => "DE83",
            Self::FileTooLarge => "DE84",
            Self::TooManyProfiles => "DE85",
            Self::RevisionExhausted => "DE86",
            Self::AuthoringTooLarge => "DE87",
            Self::TooManyDevices => "DE88",
            Self::AlreadyPrepared => "DE89",
            Self::AudioDisconnected => "DE90",
            Self::AudioUnconfirmed => "DE91",
            Self::DesktopUnavailable => "DE93",
            Self::NotSaved => "DE95",
            Self::StoreNotLoaded => "DE96",
            Self::ArtworkUnavailable => "DE97",
            Self::SaveUnconfirmed => "DE98",
            Self::EmptyControl => "DE99",
            Self::VirtualShapeOccupied => "DE100",
            Self::ControlsHeldReshape => "DE101",
            Self::NoTouchPoints => "DE102",
            Self::SinglePage => "DE103",
            Self::NoTouchStripBackground => "DE104",
            Self::Format3RevisionDisconnected => "DE105",
            Self::ControlDeskTimeout => "DE106",
            Self::ControlDeskTimeoutUnconfirmed => "DE107",
            Self::CopiedSourceMissing => "DE108",
            Self::CrossDeckPageReference => "DE109",
            Self::CrossDeckProfileReference => "DE110",
            Self::PluginSettingsUnreadable => "DE111",
            Self::InvalidStoredProfile => "DE112",
            Self::InvalidStoredCollection => "DE113",
            Self::InvalidStoredDevice => "DE114",
        }
    }
}

/// Paths under `/proc`, `/sys`, `/dev`, the myXstream roots or the runtime
/// directory are refused. The path never enters `data`.
#[must_use]
pub fn reserved_location() -> RpcError {
    RpcError::refused(DeckText::ReservedLocation).with("reason", "path")
}

/// The path must name a readable regular file. Missing files, final-component
/// symlinks, directories, FIFOs and devices are refused.
#[must_use]
pub fn not_a_file() -> RpcError {
    RpcError::invalid_value(DeckText::NotAFile, "not_a_file")
}

/// A file over its size cap. `limit` is the cap in bytes, checked on the
/// opened descriptor (for example, 128 MiB for packages or 80 MiB for runtimes).
#[must_use]
pub fn file_too_large(limit: Count) -> RpcError {
    RpcError::limit_exceeded(DeckText::FileTooLarge, "file_bytes", limit)
}

/// An action-settings refusal carries a fixed text from the
/// `myxstream-actions-builtin` validator set, first letter capitalised and
/// with a final period, for example "Native action does not support this
/// controller.".
///
/// The set belongs to that crate, which this one cannot depend on, so it is
/// open here. A text is a `&'static str` that [`ValidatorText::new`]
/// checks, so no handler builds a message at run time. A client receives it
/// as an unknown text, which is why the check includes the
/// client's acceptance rule.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ValidatorText(&'static str);

impl ValidatorText {
    /// The text, if it is a plain sentence, a client would
    /// accept it as an unknown message (a `Sentence` passing the
    /// `ExternalText` exclusions), and it is not another site's
    /// fixed text (every wire text names one site).
    #[must_use]
    pub fn new(text: &'static str) -> Option<Self> {
        let admissible = is_plain_sentence(text)
            && Sentence::new(text).is_ok()
            && ExternalText::<1024>::new(text).is_ok()
            && FixedText::from_wire(text).is_none();
        admissible.then_some(Self(text))
    }

    /// The exact wire text.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

#[cfg(test)]
mod tests;
