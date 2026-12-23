//! deckd's domain refusal catalogue.
//!
//! The engine units raise these rows; [`crate::wire`] is the only module
//! that turns them into JSON-RPC errors.  Parameters use already-admitted
//! value types so mapping cannot truncate or rewrite an id or path.

use myxstream_ipc::codec::JsonPointer;
use myxstream_ipc::dto::deck::ValidatorText;
use myxstream_ipc::dto::deck::common::DeviceId;
use myxstream_ipc::dto::deck::errors::{ContainerRule, FileCheck};
use myxstream_ipc::dto::deck::profile::ProtectedReasonKind;
use myxstream_ipc::dto::deck::store::BackupStore;
use myxstream_ipc::dto::deck::values::{DeckStore, HistoryId};
use myxstream_ipc::error::Reason;
use myxstream_ipc::types::{Count, Id, PackageId, Revision, StoreItemId};
use myxstream_store::FailureReason;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct BackupImageLocation {
    pub(crate) profile: Id,
    pub(crate) page: Id,
    pub(crate) control: Option<Id>,
}

/// A typed rendering cause that is internal to deckd. These variants are
/// deliberately content-free: logs identify the stage without copying an
/// authored path or plugin value.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum RenderFailure {
    /// An authored/admitted slot image was absent from its resolver.
    MissingSlotImage,
    /// A `glyph:` reference was structurally invalid.
    InvalidGlyphReference,
    /// A trusted glyph id had no bundled masks.
    MissingGlyph,
    /// The renderer refused an otherwise admitted slot face.
    FaceComposition,
    /// Even the bounded diagnostic fallback face could not be drawn.
    ErrorFaceComposition,
    /// A page surface could not be composed.
    PageBackground,
    /// A slot could not be alpha-composited over its page surface.
    PageComposite,
    /// Native HID image encoding failed.
    NativeEncoding,
    /// A raster fingerprint could not be represented by the bounded digest type.
    InvalidFingerprint,
    /// The bundled brand or screensaver surface could not be composed.
    ScreensaverComposition,
    /// A touch-strip page surface could not be assembled from its segments.
    PageStripComposition,
    /// A plugin supplied an invalid layout document.
    PluginLayout,
    /// An admitted plugin layout could not be composed.
    PluginLayoutComposition,
    /// An admitted preview asset was absent from the resolver.
    MissingPreviewAsset,
    /// A preview raster could not be encoded for the wire response.
    PreviewEncoding,
}

/// One fixed deckd error-table row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum DeckError {
    /// Request-dependent validation discovered after provider defaults were
    /// filled; it remains a JSON-RPC `invalid_params` refusal.
    InvalidParameter {
        path: JsonPointer,
        reason: Reason,
    },
    UnknownDeck(DeviceId),
    UnknownProfile(Id),
    UnknownPage(Id),
    UnknownControl(Id),
    UnknownContextRule(Id),
    UnknownHistoryEntry(HistoryId),
    IconPackNotInstalled(PackageId),
    DestinationExists,
    ConfigurationChanged(Revision),
    RemovalImpactChanged(Revision),
    FileChanged(Revision),
    NotPrepared,
    AlreadyPrepared,
    Disconnected,
    NoDisplay,
    NoTouchStrip,
    NoTouchPoints,
    /// Copying an Infobar or touch-strip background to every other page
    /// requires a profile with more than one page.
    SinglePage,
    /// A touch-strip background copy was requested from a page without a
    /// touch-strip background.
    NoTouchStripBackground,
    Unsupported,
    ControlsHeldIdentify,
    ControlsHeldRestore,
    StillConnected,
    ReadOnlyProfile,
    InvalidStoredProfile,
    InvalidStoredCollection,
    InvalidStoredDevice,
    NotEffectiveProfile,
    NothingLive,
    OutsideGeometry,
    Occupied,
    EmptySlot,
    LastPage,
    MissingResources,
    /// An explicit missing image, with the path of the request member.
    MissingImage(JsonPointer),
    /// A backup export cannot resolve an image in the stored layout.
    /// Carries the image reference and its location when known.
    BackupImageMissing(String, Option<Box<BackupImageLocation>>),
    IncompatibleType,
    DraftDirty,
    DraftStale,
    TargetHeld,
    VirtualDevice,
    NotVirtual,
    StaleGeneration,
    NoBackup {
        /// Store.
        store: BackupStore,
        /// Multi-file item, else `None`.
        item: Option<StoreItemId>,
    },
    InvalidBackup {
        /// Store.
        store: BackupStore,
        /// Multi-file item, else `None`.
        item: Option<StoreItemId>,
        /// Backup validation failure.
        reason: FailureReason,
    },
    /// A referenced package's source settings could not be read.
    PluginSettingsUnreadable(PackageId),
    TargetUnavailable,
    PackageMissing,
    IndexOutOfRange(JsonPointer),
    StateOutOfRange(JsonPointer),
    FirstPage,
    ControlsHeldReset,
    AudioConfirmation,
    DesktopConfirmation,
    PluginAction,
    NoBoundedTest,
    BundledIconPack,
    UnsupportedControls,
    ConfirmationRequired,
    ProtectedProfile(Vec<ProtectedReasonKind>),
    ReservedLocation,
    NotBundledProfile,
    NameTaken(JsonPointer),
    SelfApplication(JsonPointer),
    DefaultPinned(JsonPointer),
    ScreensaverAfterSleep,
    ActionSettings {
        /// Built-in validator's fixed sentence.
        text: ValidatorText,
        /// Offending control.
        path: JsonPointer,
        /// Unavailable schema value, when the provider supplied one.
        value: Option<String>,
    },
    NotAFile,
    FileContent(FileCheck),
    DanglingProfileReference(JsonPointer),
    ContainerNotChild(JsonPointer),
    ContainerMismatch {
        /// Member/required rule.
        rule: ContainerRule,
        /// Offending member.
        path: JsonPointer,
    },
    CollectionTooLarge,
    TooManyIconPacks,
    PreviewTooLarge,
    TooManyContextRules,
    FileTooLarge(Count),
    TooManyProfiles,
    RevisionExhausted,
    AuthoringTooLarge,
    TooManyDevices,
    AudioDisconnected,
    AudioUnconfirmed,
    DesktopUnavailable,
    NotSaved {
        /// Store.
        store: DeckStore,
        /// Multi-file item, else `None`.
        item: Option<StoreItemId>,
    },
    StoreNotLoaded {
        /// Store.
        store: DeckStore,
        /// Multi-file item, else `None`.
        item: Option<StoreItemId>,
    },
    ArtworkUnavailable,
    SaveUnconfirmed {
        /// Store.
        store: DeckStore,
        /// Multi-file item, else `None`.
        item: Option<StoreItemId>,
    },
    EmptyControl,
    /// A held key prevents a virtual deck reshape.
    ControlsHeldReshape,
    /// The smaller virtual grid would cut off an assigned slot.
    VirtualShapeOccupied(myxstream_ipc::dto::deck::errors::OccupiedSlot),
    /// An offline deck cannot supply its revision-dependent Format-3 descriptor.
    Format3RevisionDisconnected,
    /// The source deck, profile or control of a copy from another profile
    /// or deck no longer resolves.
    CopiedSourceMissing(JsonPointer),
    /// The copied control names a page on the source deck.
    CrossDeckPageReference(JsonPointer),
    /// The copied control names a profile on the source deck.
    CrossDeckProfileReference(JsonPointer),
    /// An engine read did not complete within its daemon-owned deadline.
    EngineRequestTimeout,
    /// A mutation handed to the engine did not complete within its deadline.
    EngineMutationTimeout,
    /// An archive/storage read did not complete within its deadline.
    StorageRequestTimeout,
    /// An archive/storage mutation did not complete within its deadline.
    StorageMutationTimeout,
    /// The desktop application scan did not complete within its deadline.
    DesktopRequestTimeout,
    /// A request-path task or actor failed internally.
    Internal(&'static str),
    /// A wire projection failed and its diagnostic has already been logged.
    WireInvariant,
    /// A rendering stage failed for a typed, loggable reason.
    Render(RenderFailure),
}
