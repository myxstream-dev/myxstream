//! Blocking render orchestration for live frames and authoring previews.
//!
//! setup_rendering owns construction, palettes, identify, and set-up previews.
//! live_rendering owns live and offline page composition.
//! native_rendering owns native faces, screensavers, and touch surfaces.
//! plugin_rendering owns SDK layouts and feedback fields.
//! frame_delivery owns encoded frame scheduling and retry state.
//! authoring_rendering owns authoring and option previews.
//! composition_rendering owns state, key, dial, and child composition.
//! tests groups renderer tests and review writers by subject.

use std::collections::{BTreeMap, BTreeSet};
#[cfg(any(test, feature = "instrument"))]
use std::fs::{self, DirBuilder, OpenOptions};
#[cfg(any(test, feature = "instrument"))]
use std::io::Write as _;
use std::num::NonZeroUsize;
#[cfg(any(test, feature = "instrument"))]
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock};
use std::time::Duration;

use lru::LruCache;
use myxstream_actions::events::Trigger;
use myxstream_actions::manifest::{Catalogue, FaceRead};
use myxstream_actions::presentation::{
    ClockCadence, InfobarCadence, InfobarFace, KeyComposition, KeyFacePresentation,
    MemberAlignment, MemberFontFamily, MemberState, MemberTitle, NativeFace, NativePresentation,
    TimerBackground, TriggerCaption, WheelFace,
};
use myxstream_actions::{Controller, Settings};
use myxstream_artwork::{
    ArtworkPalette, ArtworkRole, BrandMark, DeckArt, DeckTheme, KeyPalette, Raster, Rgba,
};
use myxstream_core::json::{
    Budget as JsonBudget, Limits as JsonLimits, NumberPolicy, UnsafeIntegerPolicy,
    parse_preserving_charged,
};
use myxstream_core::skin::Color;
use myxstream_core::values::ColorOrTheme;
#[cfg(test)]
use myxstream_core::values::DeckColourRole;
use myxstream_deck_hid::{
    HidSubmitter, ModelClass, Serial, SubmitError, TouchRegion, WriteClass, class_for_product,
};
use myxstream_deck_model::codec::deck_state as stored;
use myxstream_deck_model::codec::device_settings::{
    DEFAULT_TOUCH_BRIGHTNESS, TouchBrightness, touch_light_colour,
};
use myxstream_deck_model::device::{DeviceDescriptor, by_vid_pid, descriptors};
use myxstream_ipc::codec::JsonPointer;
use myxstream_ipc::dto::audio::values::SendLevel;
use myxstream_ipc::dto::deck::authoring;
use myxstream_ipc::dto::deck::common::{SlotKind, TriggerDescriptions};
use myxstream_ipc::dto::deck::live::{
    FrameSource, LiveAudio, LiveDial, LiveSlot, LiveSlotParts, LiveSlots, LiveTouchPoints,
    SlotStatus,
};
use myxstream_ipc::dto::deck::values::{DialImage, KeyImage, View};
use myxstream_ipc::types::{BoundedVec, Count, Digest, ExternalText, Patch, StateIndex, Timestamp};
#[cfg(test)]
use myxstream_render::encode_native_trimmed;
use myxstream_render::{
    Alignment, BarItem, BarKind, BuiltinLayout, CardSlot, ColourTrim, ComposeInput, FaceTime,
    Fingerprint, FitMode, FontFamily, GlyphRequest, GlyphRole, GlyphSource, GlyphStyle,
    ImageEncoding, InfobarPage, InfobarPalette, JpegChroma, Layout, LayoutColor, LayoutContent,
    LayoutFill, LayoutItem, LayoutRect, NativeImageSpec, PageBackgroundFrame, PageSurface,
    PixmapItem, PixmapResolver, PresentationGeometry, Renderer, ScreensaverPoster, ScrollKey,
    SlotImage, SlotStyle, TextAlignment, TextItem, TextOverflow, TriggerSlot, composite_page_face,
    encode_native, encode_native_trimmed_reusing, encode_preview_png, face_role_color, fingerprint,
    infobar_touch_tint, render_brand_presentation, render_page_backgrounds,
    render_screensaver_presentation, render_surface,
};

use crate::device_runtime::RuntimeClock;
use crate::engine::{ActionContract, Snapshot, authoring as engine_authoring};
use crate::error::{DeckError, RenderFailure};
use crate::rpc::{RenderFuture, RenderSeam};

/// Keys-only geometry used when temporary painters target a virtual deck.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct VirtualPresentationGeometry {
    pub(crate) count: u8,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

#[cfg(any(test, feature = "instrument"))]
const FRAME_DUMP_LIMIT: u64 = 2_000;

const SLOT_FAILURE_WARNING_LIMIT: usize = 1_024;

/// Native encodes kept for reuse. The unconfigured wash alone
/// needs 12 levels x (key + strip segment or window) per model; 256 covers
/// every model with room for repeated live faces, at a few KiB per payload.
const NATIVE_ENCODE_CACHE: usize = 256;

/// How often the unconfigured wash re-checks a full HID queue.
const ROOM_POLL: Duration = Duration::from_millis(1);

/// The most the unconfigured wash waits for HID queue room in one 125 ms
/// wash step, over every deck it paints.
const ROOM_WAIT_PER_STEP: Duration = Duration::from_millis(10);

/// The queue-room wait one wash step may still spend. The
/// runtime actor makes one per wash tick and passes it to every deck it
/// paints in that tick; any other paint gets one of its own.
#[derive(Debug)]
pub(crate) struct RoomBudget {
    left: Duration,
}

impl RoomBudget {
    /// A fresh step's budget: [`ROOM_WAIT_PER_STEP`].
    pub(crate) const fn per_step() -> Self {
        Self {
            left: ROOM_WAIT_PER_STEP,
        }
    }
}

/// The wash key for `class`'s native key size.
fn identify_wash_key(
    class: ModelClass,
    colour: myxstream_core::skin::Color,
    strength: f32,
) -> Result<Raster, DeckError> {
    let spec = class.key_image().ok_or(DeckError::NoDisplay)?;
    identify_wash_virtual_key(
        u32::from(spec.width),
        u32::from(spec.height),
        colour,
        strength,
    )
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "0.72–1.0 strength keeps rounded RGB channels within u8"
)]
fn identify_wash_virtual_key(
    width: u32,
    height: u32,
    colour: myxstream_core::skin::Color,
    strength: f32,
) -> Result<Raster, DeckError> {
    let channel = |value: u8| (f32::from(value) * strength).round() as u8;
    Raster::filled(
        width,
        height,
        Rgba::new(
            channel(colour.red),
            channel(colour.green),
            channel(colour.blue),
            255,
        ),
    )
    .map_err(|_| DeckError::Render(RenderFailure::FaceComposition))
}

/// A set-up preview key the lease leaves free.
const SETUP_FREE_KEY: myxstream_core::skin::Color = myxstream_core::skin::Color {
    red: 18,
    green: 18,
    blue: 18,
};

/// The touch-strip and Neo-window part of a set-up preview.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct SetupSurfaces {
    /// Filled dial segments by index; the others are the dark free tile.
    /// `None` blanks the strip.
    pub(crate) strip: Option<Vec<(u8, myxstream_core::skin::Color)>>,
    /// The Neo window's fill; `None` paints it black.
    pub(crate) window: Option<myxstream_core::skin::Color>,
}

/// A virtual deck's set-up preview composed as a table.
#[derive(Debug)]
pub(crate) struct SetupPreviewTiles {
    pub(crate) theme_digest: Digest,
    pub(crate) slots: LiveSlots,
    pub(crate) rasters: Vec<(SlotKind, u8, Digest, Arc<Raster>)>,
}

fn setup_tile_raster(
    width: u32,
    height: u32,
    colour: myxstream_core::skin::Color,
) -> Result<Raster, DeckError> {
    let mut pixels = Vec::with_capacity(
        usize::try_from(u64::from(width) * u64::from(height) * 4)
            .map_err(|_| DeckError::Render(RenderFailure::FaceComposition))?,
    );
    let inset = (width.min(height) / 14).max(2);
    let radius = (width.min(height) / 7).max(inset + 1);
    let outline = |channel: u8| {
        let channel = u16::from(channel);
        u8::try_from(channel + (255 - channel) / 4).unwrap_or(255)
    };
    for y in 0..height {
        for x in 0..width {
            let dx = x.min(width - 1 - x);
            let dy = y.min(height - 1 - y);
            let corner_x = radius.saturating_sub(dx);
            let corner_y = radius.saturating_sub(dy);
            let outside = dx < radius
                && dy < radius
                && u64::from(corner_x) * u64::from(corner_x)
                    + u64::from(corner_y) * u64::from(corner_y)
                    > u64::from(radius) * u64::from(radius);
            let edge = dx < inset || dy < inset;
            let rgba = if outside {
                [0, 0, 0, 255]
            } else if edge {
                [
                    outline(colour.red),
                    outline(colour.green),
                    outline(colour.blue),
                    255,
                ]
            } else {
                [colour.red, colour.green, colour.blue, 255]
            };
            pixels.extend_from_slice(&rgba);
        }
    }
    Raster::from_rgba8(width, height, pixels)
        .map_err(|_| DeckError::Render(RenderFailure::FaceComposition))
}

#[derive(Debug, Eq, Hash, PartialEq)]
enum SlotFailureCause {
    Render(RenderFailure),
    Other(std::mem::Discriminant<DeckError>),
}

#[derive(Debug, Eq, Hash, PartialEq)]
struct SlotFailureWarning {
    control: String,
    cause: SlotFailureCause,
}

#[derive(Clone, Copy, Debug)]
struct RenderSlot<'a> {
    kind: SlotKind,
    index: usize,
    control: Option<&'a str>,
}

// Mutex rationale: blocking composition workers on any thread record a
// slot failure synchronously before logging it; a bounded de-duplication
// set has no actor to own it, and a channel would only delay the warning.
static SLOT_FAILURE_WARNINGS: OnceLock<Mutex<LruCache<SlotFailureWarning, ()>>> = OnceLock::new();

/// Verification-only PNG sink. This entire type, including the activation
/// environment string, is absent from default/release product builds.
#[cfg(any(test, feature = "instrument"))]
#[derive(Debug)]
struct FrameDumper {
    root: PathBuf,
    sequence: AtomicU64,
}

#[cfg(any(test, feature = "instrument"))]
impl FrameDumper {
    fn from_env() -> Option<Self> {
        let root = PathBuf::from(std::env::var_os("MYXSTREAM_DECK_DUMP_DIR")?);
        if !root.is_absolute() {
            tracing::warn!(path = %root.display(), "frame dump directory must be absolute");
            return None;
        }
        if let Err(error) = prepare_dump_root(&root) {
            tracing::warn!(path = %root.display(), %error, "frame dump directory is not private");
            return None;
        }
        Some(Self {
            root,
            sequence: AtomicU64::new(0),
        })
    }

    fn dump(&self, serial: &Serial, kind: &str, index: u8, raster: &Raster) {
        let sequence = self.sequence.fetch_add(1, Ordering::Relaxed);
        if sequence >= FRAME_DUMP_LIMIT {
            return;
        }
        let serial = serial
            .as_str()
            .chars()
            .map(|value| {
                if value.is_ascii_alphanumeric() || matches!(value, '-' | '_') {
                    value
                } else {
                    '_'
                }
            })
            .collect::<String>();
        let directory = self.root.join(serial);
        let outcome = (|| {
            if let Err(error) = DirBuilder::new().mode(0o700).create(&directory)
                && error.kind() != std::io::ErrorKind::AlreadyExists
            {
                return Err(error);
            }
            let path = directory.join(format!("{kind}-{index}-{sequence}.png"));
            let png = encode_preview_png(raster).map_err(std::io::Error::other)?;
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)?;
            file.write_all(&png)
        })();
        if let Err(error) = outcome {
            tracing::warn!(%error, "deck frame dump failed");
        }
    }
}

#[cfg(any(test, feature = "instrument"))]
fn prepare_dump_root(root: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(root) {
        Ok(metadata) => {
            if !metadata.file_type().is_dir()
                || metadata.uid() != rustix::process::getuid().as_raw()
                || metadata.mode() & 0o077 != 0
            {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "existing dump root is not a private owned directory",
                ));
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            DirBuilder::new().recursive(true).mode(0o700).create(root)
        }
        Err(error) => Err(error),
    }
}

/// Resolves admitted asset/glyph references. Production resolves them
/// through the asset library (`assets.rs`); tests use immutable in-memory
/// rasters.
pub(crate) trait SlotImageResolver: Send + Sync + std::fmt::Debug {
    fn resolve(&self, reference: &str, pixels: u32) -> Option<Arc<Raster>>;

    /// A vector default can use the exact device rectangle. Ordinary
    /// raster assets retain their existing maximum-side resampling.
    fn resolve_sized(&self, reference: &str, size: (u32, u32)) -> Option<Arc<Raster>> {
        self.resolve(reference, size.0.max(size.1))
    }

    /// Resolve a plugin data URI, inline SVG, or installed package-relative
    /// image. Production's Library owns the shared `DecodeGate`; test seams may
    /// delegate to ordinary immutable images.
    fn resolve_plugin(
        &self,
        reference: &str,
        _package_root: &Path,
        size: (u32, u32),
    ) -> Option<Arc<Raster>> {
        self.resolve(reference, size.0.max(size.1))
    }

    /// Resolve an already admitted SDK `setImage` value.
    fn resolve_plugin_image(
        &self,
        reference: &str,
        package_root: &Path,
        size: (u32, u32),
    ) -> Option<Arc<Raster>> {
        self.resolve_plugin(reference, package_root, size)
    }

    /// Decode a picture command for a live SDK context.
    fn resolve_live_plugin_picture(
        &self,
        _context: &str,
        reference: &str,
        package_root: &Path,
        size: (u32, u32),
    ) -> Option<Arc<Raster>> {
        self.resolve_plugin_image(reference, package_root, size)
    }

    /// Record a picture rejected by the retained runtime byte budget.
    fn refuse_plugin_picture(&self, _context: &str, _reference: &str, _package_root: &Path) {}

    /// Decode one SDK `setImage` value before it enters runtime state.
    /// All plugin picture sources use the same bounds.
    #[cfg(test)]
    fn admit_plugin_image(&self, reference: &str, package_root: &Path, size: (u32, u32)) -> bool {
        self.resolve_plugin_image(reference, package_root, size)
            .is_some()
    }
}

#[cfg(any(test, feature = "bench"))]
#[derive(Debug)]
pub(crate) struct NoSlotImages;

#[cfg(any(test, feature = "bench"))]
impl SlotImageResolver for NoSlotImages {
    fn resolve(&self, _reference: &str, _pixels: u32) -> Option<Arc<Raster>> {
        None
    }
}

/// Immutable renderer inputs. `Renderer` owns bounded caches; every actual
/// composition is moved to Tokio's blocking pool by the seam methods.
#[derive(Debug)]
pub(crate) struct RenderScheduler {
    renderer: Arc<Renderer>,
    // RwLock rationale: blocking render workers take an immutable theme
    // snapshot while the single theme tracker very rarely replaces it;
    // a channel would make synchronous preview composition actor-dependent.
    themed: RwLock<CompositionTheme>,
    neutral: CompositionTheme,
    desktop_theme: bool,
    follow_theme: AtomicBool,
    images: Arc<dyn SlotImageResolver>,
    brand: Option<Arc<BrandMark>>,
    /// The wall clock page previews draw the Infobar face's time from;
    /// lifecycle sets the product clock.
    preview_clock: Option<Arc<dyn RuntimeClock>>,
    action_availability: Arc<ActionAvailability>,
    #[cfg(test)]
    live_compositions: Arc<AtomicUsize>,
    #[cfg(test)]
    dial_compositions: Arc<Mutex<BTreeMap<u8, usize>>>,
}

/// Generic action availability used by every deck and authoring render.
/// Built-ins come from their provider catalogue. Plugin offers come from
/// installed-package manifests, whether or not a provider is running.
#[derive(Debug)]
pub(crate) struct ActionAvailability {
    builtin: BTreeSet<(String, String)>,
    // A failed or not-yet-loaded package inventory is unknown, never empty:
    // a false Missing face during startup is worse than the previous inert
    // stored face.
    installed: RwLock<Option<InstalledActionOffers>>,
    direct: RwLock<Option<InstalledActionOffers>>,
    installed_failed: std::sync::atomic::AtomicBool,
    unavailable: RwLock<BTreeSet<myxstream_core::values::PackageId>>,
    /// The provider contract, set once the providers exist, so the live
    /// deck path applies a dial's faces contract exactly as previews do.
    /// Unset, live dials draw their stored state.
    face_contract: OnceLock<Arc<dyn ActionContract>>,
}

/// The action identities from each package's active installed version, plus
/// package ids whose installed folder could not be read. An unreadable
/// package is unknown rather than absent.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct InstalledActionOffers {
    pub(crate) offers: BTreeSet<(String, String)>,
    pub(crate) unreadable_plugins: BTreeSet<String>,
    /// For each offered action whose manifest `SupportedInMultiActions` is
    /// not `false`, the controllers it declares. These read the installed
    /// manifest only: a child they admit as installed still runs only
    /// through a live plugin context.
    pub(crate) container_controllers: BTreeMap<(String, String), Vec<Controller>>,
}

fn action_identity(control: &stored::Control) -> (String, String) {
    (
        control.action.plugin.as_str().to_owned(),
        control.action.uuid.as_str().to_owned(),
    )
}

impl ActionAvailability {
    #[must_use]
    pub(crate) fn new(builtin: &Catalogue, installed: Option<BTreeSet<(String, String)>>) -> Self {
        Self::new_inventory(
            builtin,
            installed.map(|offers| InstalledActionOffers {
                offers,
                ..InstalledActionOffers::default()
            }),
        )
    }

    #[must_use]
    pub(crate) fn new_inventory(
        builtin: &Catalogue,
        installed: Option<InstalledActionOffers>,
    ) -> Self {
        Self {
            builtin: catalogue_offers(builtin),
            installed: RwLock::new(installed),
            direct: RwLock::new(None),
            installed_failed: std::sync::atomic::AtomicBool::new(false),
            unavailable: RwLock::new(BTreeSet::new()),
            face_contract: OnceLock::new(),
        }
    }

    /// Hands the live deck path the provider contract; later calls are
    /// ignored, because the providers live for the daemon's lifetime.
    pub(crate) fn set_face_contract(&self, contract: Arc<dyn ActionContract>) {
        let _already_set = self.face_contract.set(contract);
    }

    /// A dial's render state under its faces contract, as previews apply it.
    fn apply_live_dial_contract(&self, state: &mut stored::State, control: &stored::Control) {
        if let Some(contract) = self.face_contract.get() {
            apply_dial_face_contract(state, control, contract.as_ref());
        }
    }

    pub(crate) fn replace_direct_inventory(&self, installed: InstalledActionOffers) {
        *self.direct.write().unwrap_or_else(PoisonError::into_inner) = Some(installed);
    }

    pub(crate) fn replace_unavailable(
        &self,
        plugins: &BTreeSet<myxstream_core::values::PackageId>,
    ) {
        self.unavailable
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .clone_from(plugins);
    }

    pub(crate) fn installed_host_failed(&self) {
        self.installed_failed
            .store(true, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn is_unavailable(&self, control: &stored::Control) -> bool {
        if self
            .installed_failed
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return !self.builtin.contains(&action_identity(control));
        }
        self.unavailable
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&control.action.plugin)
            && !self.is_missing(control)
    }

    pub(crate) fn package_removed(&self, package: &myxstream_core::values::PackageId) -> bool {
        let direct = self.direct.read().unwrap_or_else(PoisonError::into_inner);
        direct.as_ref().is_some_and(|inventory| {
            !inventory.unreadable_plugins.contains(package.as_str())
                && !inventory
                    .offers
                    .iter()
                    .any(|(plugin, _)| plugin == package.as_str())
        })
    }

    pub(crate) fn is_missing(&self, control: &stored::Control) -> bool {
        let identity = action_identity(control);
        if self
            .installed_failed
            .load(std::sync::atomic::Ordering::Acquire)
            || self.builtin.contains(&identity)
        {
            return false;
        }
        let installed = self.direct.read().unwrap_or_else(PoisonError::into_inner);
        if let Some(installed) = installed.as_ref() {
            return !installed.unreadable_plugins.contains(identity.0.as_str())
                && !installed.offers.contains(&identity);
        }
        self.installed
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|installed| {
                !installed.unreadable_plugins.contains(identity.0.as_str())
                    && !installed.offers.contains(&identity)
            })
    }

    /// Whether a plugin `child` of a built-in container whose children use
    /// `container` names an installed action that may be such a child: its
    /// own controller is the container's, and the installed manifest
    /// declares that controller without opting out of containers. Installed
    /// is not running: a stopped, disabled or untrusted plugin's child counts,
    /// and fails its step at press for want of a live context. An unknown or
    /// unreadable inventory counts too, as [`Self::is_missing`] treats it.
    pub(crate) fn is_installed_container_child(
        &self,
        child: &stored::Control,
        container: Controller,
    ) -> bool {
        if stored_controller(child.controller) != container {
            return false;
        }
        let identity = (
            child.action.plugin.as_str().to_owned(),
            child.action.uuid.as_str().to_owned(),
        );
        let direct = self.direct.read().unwrap_or_else(PoisonError::into_inner);
        if let Some(installed) = direct.as_ref() {
            return installed.unreadable_plugins.contains(identity.0.as_str())
                || installed
                    .container_controllers
                    .get(&identity)
                    .is_some_and(|controllers| controllers.contains(&container));
        }
        self.installed
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_none_or(|installed| {
                installed.unreadable_plugins.contains(identity.0.as_str())
                    || installed
                        .container_controllers
                        .get(&identity)
                        .is_some_and(|controllers| controllers.contains(&container))
            })
    }
}

const fn stored_controller(controller: myxstream_deck_model::containers::Controller) -> Controller {
    match controller {
        myxstream_deck_model::containers::Controller::Keypad => Controller::Keypad,
        myxstream_deck_model::containers::Controller::Encoder => Controller::Encoder,
        myxstream_deck_model::containers::Controller::Neo => Controller::Neo,
    }
}

/// Every action the built-in catalogue offers, under the built-in provider's
/// plugin id. Built-in manifests carry no plugin `UUID` of their own: the
/// provider supplies it, so a manifest without one belongs to the built-in
/// provider.
fn catalogue_offers(catalogue: &Catalogue) -> BTreeSet<(String, String)> {
    let builtin = myxstream_actions_builtin::manifests::plugin_uuid();
    catalogue
        .manifests
        .iter()
        .flat_map(|manifest| {
            let plugin = manifest.uuid.as_ref().unwrap_or(&builtin).as_str();
            manifest
                .actions
                .iter()
                .map(move |action| (plugin.to_owned(), action.uuid.as_str().to_owned()))
        })
        .collect()
}

type DialCompositionCounts = Mutex<BTreeMap<u8, usize>>;

/// Which of deckd's two complete deck themes a composition uses.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PaletteChoice {
    Themed,
    Neutral,
}

/// One coherent renderer palette snapshot and the identity stamped on every
/// table composed from it.
#[derive(Clone, Debug)]
pub(crate) struct CompositionTheme {
    theme: DeckTheme,
    digest: Digest,
}

impl CompositionTheme {
    fn new(theme: DeckTheme) -> Self {
        let digest = theme.digest();
        Self { theme, digest }
    }

    pub(crate) fn digest(&self) -> Digest {
        self.digest.clone() // clone: the composition and its published table share the immutable identity.
    }
}

#[derive(Debug)]
struct EmptyPixmaps;

impl PixmapResolver for EmptyPixmaps {
    fn resolve(&self, _reference: &str, _size: (u32, u32)) -> Option<Raster> {
        None
    }
}

/// SDK presentation state owned by one appeared context and kept beside
/// its live slot.
#[derive(Clone, Debug)]
pub(crate) struct PluginPresentation {
    pub(crate) state: u16,
    pub(crate) overrides: Vec<crate::device_runtime::KeyStateOverride>,
    pub(crate) manifest_states: Vec<myxstream_actions::provider::AuthoringState>,
    /// The manifest's `UserTitleEnabled` setting.
    pub(crate) user_title_enabled: bool,
    pub(crate) image_root: Option<PathBuf>,
    pub(crate) picture_stamps: BTreeMap<crate::device_runtime::PluginPictureField, u64>,
    pub(crate) status: String,
    pub(crate) result: Option<(PluginResult, tokio::time::Instant)>,
    pub(crate) feedback: Option<PluginFeedback>,
    /// Package version that selected the current feedback layout.
    pub(crate) feedback_version: Option<String>,
    pub(crate) triggers: BTreeMap<Trigger, String>,
    pub(crate) encoder_background: Option<String>,
}

impl PluginPresentation {
    pub(crate) fn new(state: u16) -> Self {
        Self {
            state,
            overrides: Vec::new(),
            manifest_states: Vec::new(),
            user_title_enabled: true,
            image_root: None,
            picture_stamps: BTreeMap::new(),
            status: String::from("Live"),
            result: None,
            feedback: None,
            feedback_version: None,
            triggers: BTreeMap::new(),
            encoder_background: None,
        }
    }

    pub(crate) fn status(&self) -> &str {
        match self.result {
            Some((PluginResult::Ok, _)) => "OK",
            Some((PluginResult::Alert, _)) => "Alert",
            None => &self.status,
        }
    }

    pub(crate) fn shown_override(&self) -> Option<&crate::device_runtime::KeyStateOverride> {
        self.overrides.get(usize::from(self.state))
    }

    pub(crate) fn shown_default(&self) -> Option<&myxstream_actions::provider::AuthoringState> {
        self.manifest_states.get(usize::from(self.state))
    }

    pub(crate) fn set_override<'a, T: AsRef<str> + From<&'a str> + Clone>(
        &mut self,
        count: usize,
        state: Option<u16>,
        field: impl Fn(&mut crate::device_runtime::KeyStateOverride) -> &mut Option<T>,
        value: Option<&'a str>,
    ) -> bool {
        self.overrides.resize_with(count, Default::default);
        let states = match state {
            Some(state) => match self.overrides.get_mut(usize::from(state)) {
                Some(state) => std::slice::from_mut(state),
                None => return false,
            },
            None => &mut self.overrides,
        };
        let mut changed = false;
        let stored = value.map(T::from);
        for state in states {
            let slot = field(state);
            if slot.as_ref().map(AsRef::as_ref) != value {
                slot.clone_from(&stored);
                changed = true;
            }
        }
        changed
    }
}

/// A momentary SDK result overlay.
#[derive(Clone, Copy, Debug)]
pub(crate) enum PluginResult {
    Ok,
    Alert,
}

impl PluginResult {
    fn draw(
        self,
        renderer: &Renderer,
        palette: &KeyPalette,
        raster: &mut Raster,
    ) -> Result<(), DeckError> {
        match self {
            Self::Ok => renderer.draw_result_check_mark(raster, palette),
            Self::Alert => renderer.draw_needs_setup_mark(raster, palette),
        }
        .map_err(|_| DeckError::Render(RenderFailure::FaceComposition))
    }
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
pub(crate) struct PluginFeedback {
    pub(crate) reference: String,
    pub(crate) document: Option<String>,
    pub(crate) values: Settings,
    #[serde(skip)]
    pub(crate) package_root: PathBuf,
    #[serde(skip)]
    pub(crate) pictures: BTreeMap<String, Arc<crate::device_runtime::PluginPicture>>,
}

impl PluginFeedback {
    /// Carry the values of items that still accept the same content type.
    pub(crate) fn keep_compatible_values(&mut self, previous: Self) {
        let (Ok(current), Ok(old)) = (
            plugin_rendering::plugin_layout(self),
            plugin_rendering::plugin_layout(&previous),
        ) else {
            return;
        };
        let common = current
            .items
            .iter()
            .filter(|item| {
                old.items.iter().any(|prior| {
                    prior.key == item.key
                        && std::mem::discriminant(&prior.content)
                            == std::mem::discriminant(&item.content)
                })
            })
            .map(|item| item.key.as_str())
            .collect::<BTreeSet<_>>();
        self.values = previous.values;
        self.values.retain(|key, _| common.contains(key.as_str()));
        self.pictures = previous.pictures;
        self.pictures.retain(|key, _| common.contains(key.as_str()));
    }

    pub(crate) fn has_text_title(&self) -> bool {
        plugin_rendering::plugin_layout(self).is_ok_and(|layout| {
            layout
                .items
                .iter()
                .any(|item| item.key == "title" && matches!(item.content, LayoutContent::Text(_)))
        })
    }

    /// Replace or clear just the item's value, retaining its visual properties.
    pub(crate) fn write_value(&mut self, key: &str, value: Option<&str>) -> bool {
        let Some(value) = value else {
            return self
                .values
                .get_mut(key)
                .and_then(serde_json::Value::as_object_mut)
                .and_then(|fields| fields.remove("value"))
                .is_some();
        };
        let item = self
            .values
            .entry(key.to_owned())
            .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
        let Some(fields) = item.as_object_mut() else {
            return false;
        };
        if fields.get("value").and_then(serde_json::Value::as_str) == Some(value) {
            return false;
        }
        fields.insert("value".to_owned(), serde_json::Value::from(value));
        true
    }

    pub(crate) fn pixmap_sizes(
        &self,
        size: (u32, u32),
    ) -> Option<BTreeMap<String, Option<(u32, u32)>>> {
        plugin_rendering::plugin_layout(self)
            .map(|layout| {
                layout
                    .items
                    .into_iter()
                    .filter_map(|item| {
                        if !matches!(item.content, LayoutContent::Pixmap(_)) {
                            return None;
                        }
                        Some((item.key, item.rect.target_size(size.0, size.1)))
                    })
                    .collect()
            })
            .ok()
    }
}

use shared_raster::SharedRaster;

/// Its own module so the private fields reach only [`SharedRaster::new`]:
/// the raster and its fingerprint cannot drift apart.
mod shared_raster {
    use std::sync::Arc;

    use myxstream_artwork::Raster;
    use myxstream_render::{Fingerprint, fingerprint};

    /// A composed raster and its fingerprint, hashed
    /// once and shared by every surface that shows it, the encode cache and
    /// `getFrames`.
    #[derive(Clone, Debug, PartialEq)]
    pub(crate) struct SharedRaster {
        raster: Arc<Raster>,
        fingerprint: Fingerprint,
    }

    impl SharedRaster {
        pub(crate) fn new(raster: Raster) -> Self {
            let fingerprint = fingerprint(&raster);
            Self {
                raster: Arc::new(raster),
                fingerprint,
            }
        }

        pub(crate) fn raster(&self) -> &Arc<Raster> {
            &self.raster
        }

        pub(crate) fn fingerprint(&self) -> Fingerprint {
            self.fingerprint
        }

        /// Releases the shared pixels, for the `getFrames` raster row.
        pub(crate) fn into_raster(self) -> Arc<Raster> {
            self.raster
        }
    }
}

#[cfg(test)]
mod tests;

mod live_rendering;
#[cfg(test)]
pub(crate) use live_rendering::diagnostic_slot_face;
#[cfg(test)]
use live_rendering::*;
use live_rendering::{
    ComposedSlot, NativeSurfaces, dial_over_strip, empty_dial_container, identify_pulse,
    isolate_slot_face, live_slot, mark_empty_dial_container, missing_presentation,
    page_backgrounds, presentation_geometry, presentation_yields_ground,
};
pub(crate) use live_rendering::{LivePageComposition, ScrollPhase};
mod native_rendering;
#[cfg(test)]
use native_rendering::*;
pub(crate) use native_rendering::{NeoNavigation, neo_touch_navigation};
use native_rendering::{
    clock_presentation_at, compose_brand_rasters, compose_native_surfaces_at,
    compose_screensaver_rasters, compose_setup_window_rasters, descriptor_for_class,
    page_strip_from_slots, presentation_time_at, screensaver_keeps_page_strip,
    screensaver_refresh_interval_at, selected_presentation_state, strip_ground, touch_brightness,
    touch_key_colours, wall_redraw_delay_at,
};
mod plugin_rendering;
pub(crate) use plugin_rendering::valid_feedback_colour;
#[cfg(test)]
use plugin_rendering::*;
use plugin_rendering::{
    compose_plugin_feedback, composed_clock_redraw_delay, composed_interval, plugin_triggers,
};
mod frame_delivery;
#[cfg(all(test, feature = "dev-harness"))]
pub(crate) use frame_delivery::native_chroma;
#[cfg(test)]
use frame_delivery::*;
pub(crate) use frame_delivery::{
    FrameOutput, FrameSnapshot, LiveFrameScheduler, PresentDisposition,
};
use frame_delivery::{crop_raster, pulse_channel};
mod authoring_rendering;
pub(crate) use authoring_rendering::VIRTUAL_GRID_KEY_PX;
#[cfg(test)]
use authoring_rendering::*;
use authoring_rendering::{
    apply_dial_face_contract, blank_window, offline_authoring_presentation, offline_infobar_slot,
    profile_pages, render_state,
};
mod composition_rendering;

/// Check an authored glyph against the same grammar and namespace used by rendering.
pub(crate) fn holds_glyph(reference: &str) -> bool {
    composition_rendering::parse_glyph_reference(reference)
        .ok()
        .flatten()
        .is_some_and(|(id, _)| crate::glyphs::masks(id).is_some())
}
#[cfg(any(test, feature = "bench"))]
pub(crate) use composition_rendering::synthetic_theme_for_tests;
#[cfg(test)]
pub(crate) use composition_rendering::test_art;
#[cfg(test)]
pub(crate) use composition_rendering::{compose, synthetic_brand_for_tests};
use composition_rendering::{
    compose_key_composition, compose_presented, compose_presented_over, member_state,
    moving_trigger_feedback, png_dial, png_key, style,
};
mod setup_rendering;

#[cfg(test)]
mod impl_tests;
