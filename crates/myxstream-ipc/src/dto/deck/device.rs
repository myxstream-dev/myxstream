//! Namespace `deck.device` and the device DTOs: the registry `DeviceType`,
//! `DeviceSettings` and its screensaver, `DisplayStatus`, `Deployment`,
//! `ContextDecision`, `IdentifyState`, `DeviceState` and
//! `ControlTestResult`.
//!
//! - `state`: Device status, deployment, context decisions and diagnostics.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use myxstream_core::limits::COLOUR_GAIN_MIN;

use super::common::{DeviceId, SlotIndex, SlotRefInput};
use super::live::{FrameSource, LiveSlots};
use super::values::{
    DeviceTypeId, Fit, IdentifyToken, ModelName, Percent, SaverPreset, SleepPreset, ThemeToken,
    True, Usb, checked, ensure,
};
use crate::codec::reject;
use crate::dto::audio::method;
use crate::dto::audio::values::{AnyMember, AtLeastOne};
use crate::error::Reason;
use crate::types::{
    Asset, BoundedVec, Count, Digest, HexColor, Id, Int, Line, Name, Patch, Revision, Text,
    Timestamp, UniqueVec, ValueError, non_null, nullable, rules,
};

/// A virtual deck key side, in logical pixels.
pub type VirtualKeySize = Int<48, 160>;
/// A virtual deck surface coordinate.
pub type VirtualCoordinate = Int<0, 16_384>;
/// One dimension of a custom virtual deck grid.
pub type VirtualDimension = Int<1, 8>;
/// Virtual surface opacity in percent.
pub type VirtualOpacity = Int<20, 100>;
/// A per-channel display gain in percent.
pub type ColourGain = Int<{ COLOUR_GAIN_MIN }, 100>;
/// Display gamma in hundredths.
pub type ColourGamma = Int<70, 130>;
/// An output name in a request: never empty, so there is no "Any".
/// An older stored `""` still projects in replies.
pub type MonitorName = Text<256, { rules::SINGLE_LINE | rules::NON_EMPTY }>;
/// A workspace name in a request: never empty, as the monitor.
pub type WorkspaceName = Text<256, { rules::SINGLE_LINE | rules::NON_EMPTY }>;

/// Placement of an on-screen virtual deck surface. A stored
/// `fill` projects as `docked`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VirtualPlacement {
    /// A freely positioned surface on a stored monitor and workspace.
    Floating,
    /// A surface attached to one monitor edge, on every workspace.
    Docked,
}

/// Edge used by docked virtual deck surfaces.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VirtualEdge {
    /// The top edge.
    Top,
    /// The bottom edge.
    Bottom,
    /// The left edge.
    Left,
    /// The right edge.
    Right,
}

/// Persisted on-screen surface settings for a virtual deck.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VirtualSurface {
    /// Logical key-face side in pixels.
    pub key_size: VirtualKeySize,
    /// Surface opacity in percent.
    pub opacity: VirtualOpacity,
    /// Whether the surface is visible.
    pub visible: bool,
    /// How the surface is placed.
    pub placement: VirtualPlacement,
    /// Edge used when placement is `docked`.
    pub edge: VirtualEdge,
    /// Output connector name (always an output once written;
    /// empty only for an older record).
    pub monitor: Line<256>,
    /// Workspace name of `monitor` a floating surface shows on, or empty
    /// when none is stored.
    pub workspace: Line<256>,
    /// Floating x coordinate.
    pub x: VirtualCoordinate,
    /// Floating y coordinate.
    pub y: VirtualCoordinate,
}

/// A partial update to [`VirtualSurface`].
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VirtualSurfacePatch {
    /// Replacement logical key-face side in pixels.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub key_size: Option<VirtualKeySize>,
    /// Replacement opacity in percent.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub opacity: Option<VirtualOpacity>,
    /// Replacement visibility.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub visible: Option<bool>,
    /// Replacement placement.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub placement: Option<VirtualPlacement>,
    /// Replacement dock edge.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub edge: Option<VirtualEdge>,
    /// Replacement output connector name; never empty.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub monitor: Option<MonitorName>,
    /// Replacement workspace name (floating placement); never empty.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub workspace: Option<WorkspaceName>,
    /// Replacement floating x coordinate.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub x: Option<VirtualCoordinate>,
    /// Replacement floating y coordinate.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub y: Option<VirtualCoordinate>,
}

/// The deck artwork class of a device type.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtworkClass {
    /// `mini`.
    Mini,
    /// `mk2`.
    Mk2,
    /// `neo`.
    Neo,
    /// `xl`.
    Xl,
    /// `plus`.
    Plus,
    /// `none`: the non-visual Pedal.
    None,
}

/// A registry device type (`DeviceType`).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceType {
    /// The registry id.
    pub id: DeviceTypeId,
    /// The descriptor name.
    pub name: ModelName,
    /// Key columns.
    pub key_columns: Count,
    /// Key rows.
    pub key_rows: Count,
    /// Keys.
    pub key_count: Count,
    /// Key face width in pixels.
    pub key_width: Count,
    /// Key face height in pixels.
    pub key_height: Count,
    /// Dials.
    pub dial_count: Count,
    /// Whether it has a touch strip.
    pub touch_strip: bool,
    /// Whether it has a display.
    pub visual: bool,
    /// USB ids.
    pub usb: Usb,
    /// The artwork class.
    pub artwork_class: ArtworkClass,
}

/// The screensaver source (`[screensaver].source`).
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreensaverSource {
    /// `branding`.
    Branding,
    /// `theme`.
    Theme,
    /// `custom_image`.
    CustomImage,
}

/// A device's screensaver (`ScreensaverSettings`).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreensaverSettings {
    /// Whether it runs (default false).
    pub enabled: bool,
    /// Minutes before it starts (default 5; 0 = never).
    pub timeout_minutes: SaverPreset,
    /// What it shows (default `theme`).
    pub source: ScreensaverSource,
    /// The bundled source, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub source_id: Option<ThemeToken>,
    /// The theme, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub theme_id: Option<ThemeToken>,
    /// The theme the poster asset was imported for, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub asset_theme_id: Option<ThemeToken>,
    /// The image, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub asset: Option<Asset>,
    /// The touch-strip image, or `null`.
    #[serde(deserialize_with = "nullable")]
    pub touch_asset: Option<Asset>,
    /// How the image fits.
    pub fit: Fit,
    /// The fill colour.
    pub background: HexColor,
}

/// `ScreensaverPatch`: every member optional; the nullable
/// ones accept `null` to clear.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScreensaverPatch {
    /// Whether it runs.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub enabled: Option<bool>,
    /// Minutes before it starts.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub timeout_minutes: Option<SaverPreset>,
    /// What it shows.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub source: Option<ScreensaverSource>,
    /// The bundled source.
    #[serde(default, skip_serializing_if = "Patch::is_absent")]
    pub source_id: Patch<ThemeToken>,
    /// The theme.
    #[serde(default, skip_serializing_if = "Patch::is_absent")]
    pub theme_id: Patch<ThemeToken>,
    /// The poster's theme.
    #[serde(default, skip_serializing_if = "Patch::is_absent")]
    pub asset_theme_id: Patch<ThemeToken>,
    /// The image.
    #[serde(default, skip_serializing_if = "Patch::is_absent")]
    pub asset: Patch<Asset>,
    /// The touch-strip image.
    #[serde(default, skip_serializing_if = "Patch::is_absent")]
    pub touch_asset: Patch<Asset>,
    /// How the image fits.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub fit: Option<Fit>,
    /// The fill colour.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub background: Option<HexColor>,
}

/// The members of a [`DeviceSettings`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSettingsParts {
    /// The user's name, or `null` for the descriptor name.
    #[serde(deserialize_with = "nullable")]
    pub name: Option<Name>,
    /// Brightness (default 50); exists only here.
    pub brightness: Percent,
    /// Idle sleep minutes (default 0 = never).
    pub sleep_after_minutes: SleepPreset,
    /// Sleep when the desktop locks (default false).
    pub sleep_on_lock: bool,
    /// Touch-strip swipe changes page.
    pub swipe_changes_page: bool,
    /// Touch light brightness (default 100): present only on a deck with
    /// touch points (the Neo).
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub touch_brightness: Option<Percent>,
    /// Per-deck display colour trim, present only for physical
    /// image-display devices.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub colour_trim: Option<ColourTrim>,
    /// The screensaver.
    pub screensaver: ScreensaverSettings,
    /// On-screen surface settings; present only for virtual decks.
    #[serde(rename = "virtual", deserialize_with = "nullable")]
    pub virtual_surface: Option<VirtualSurface>,
}

/// Effective per-deck display colour trim.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ColourTrim {
    pub red: ColourGain,
    pub green: ColourGain,
    pub blue: ColourGain,
    pub gamma: ColourGamma,
}

const DEFAULT_COLOUR_GAIN: ColourGain = match ColourGain::new(100) {
    Some(value) => value,
    None => panic!("100 must be a valid colour gain"),
};
const DEFAULT_COLOUR_GAMMA: ColourGamma = match ColourGamma::new(100) {
    Some(value) => value,
    None => panic!("100 must be a valid colour gamma"),
};

impl Default for ColourTrim {
    fn default() -> Self {
        Self {
            red: DEFAULT_COLOUR_GAIN,
            green: DEFAULT_COLOUR_GAIN,
            blue: DEFAULT_COLOUR_GAIN,
            gamma: DEFAULT_COLOUR_GAMMA,
        }
    }
}

/// A member patch for [`ColourTrim`].
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ColourTrimPatch {
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub red: Option<ColourGain>,
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub green: Option<ColourGain>,
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub blue: Option<ColourGain>,
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub gamma: Option<ColourGamma>,
}

impl AnyMember for ColourTrimPatch {
    fn has_any(&self) -> bool {
        self.red.is_some() || self.green.is_some() || self.blue.is_some() || self.gamma.is_some()
    }
}

fn check_settings(parts: &DeviceSettingsParts) -> Result<(), ValueError> {
    let saver = &parts.screensaver;
    let timeout = saver.timeout_minutes.minutes();
    let sleep = parts.sleep_after_minutes.minutes();
    ensure(!(saver.enabled && timeout > 0 && sleep > 0) || timeout < sleep)
}

checked! {
    /// A device's settings (`DeviceSettings`): an
    /// enabled screensaver with a positive timeout starts before a positive
    /// sleep.
    #[derive(Eq)]
    pub struct DeviceSettings(DeviceSettingsParts) = check_settings;
}

// ----------------------------------------------------------------- methods

/// `deck.device.updateSettings` params: a patch of the device's settings
/// document. At least one member besides `deviceId`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateSettingsParams {
    /// The device.
    pub device_id: DeviceId,
    /// Rename; `null` returns to the descriptor name.
    #[serde(default, skip_serializing_if = "Patch::is_absent")]
    pub name: Patch<Name>,
    /// Idle sleep.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub sleep_after_minutes: Option<SleepPreset>,
    /// "When desktop locks".
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub sleep_on_lock: Option<bool>,
    /// Touch-strip swipe navigation.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub swipe_changes_page: Option<bool>,
    /// Touch light brightness; valid only for a deck with touch points.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub touch_brightness: Option<Percent>,
    /// Per-deck image colour trim; `null` resets all four values.
    #[serde(default, skip_serializing_if = "Patch::is_absent")]
    pub colour_trim: Patch<AtLeastOne<ColourTrimPatch>>,
    /// A screensaver patch; `null` resets it to its defaults.
    #[serde(default, skip_serializing_if = "Patch::is_absent")]
    pub screensaver: Patch<ScreensaverPatch>,
    /// Virtual surface patch; valid only for a virtual deck.
    #[serde(
        rename = "virtual",
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub virtual_surface: Option<VirtualSurfacePatch>,
}

impl AnyMember for UpdateSettingsParams {
    fn has_any(&self) -> bool {
        !self.name.is_absent()
            || self.sleep_after_minutes.is_some()
            || self.sleep_on_lock.is_some()
            || self.swipe_changes_page.is_some()
            || self.touch_brightness.is_some()
            || !self.colour_trim.is_absent()
            || !self.screensaver.is_absent()
            || self.virtual_surface.is_some()
    }
}

/// `{revision, device}`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DeviceResult {
    /// The stream revision.
    pub revision: Revision,
    /// The device after the change.
    pub device: DeviceState,
}

/// `deck.device.setBrightness` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrightnessParams {
    /// The device.
    pub device_id: DeviceId,
    /// The brightness.
    pub percent: Percent,
}

/// What happened to the hardware write.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HardwareWrite {
    /// Submitted.
    Submitted,
    /// The HID queue refused it now; a retry is scheduled.
    Pending,
}

/// `deck.device.setBrightness` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrightnessResult {
    /// The stream revision.
    pub revision: Revision,
    /// The device.
    pub device_id: DeviceId,
    /// The stored brightness.
    pub percent: Percent,
    /// The hardware write.
    pub hardware: HardwareWrite,
}

/// The display power a client asks for.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerState {
    /// Wake and repaint.
    Awake,
    /// Soft-sleep now.
    Sleeping,
}

/// `deck.device.setDisplayPower` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DisplayPowerParams {
    /// The device.
    pub device_id: DeviceId,
    /// The power state.
    pub state: PowerState,
}

/// How long identify stays armed, 3…30 seconds.
pub type IdentifySeconds = Int<3, 30>;

/// `deck.device.armIdentify` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArmIdentifyParams {
    /// The device.
    pub device_id: DeviceId,
    /// Seconds armed; absent is 10.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub seconds: Option<IdentifySeconds>,
}

/// `deck.device.armIdentifySet` params. One daemon-wide token owns every
/// device in the set, so the first capture can atomically disarm its peers.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArmIdentifySetParams {
    /// Connected physical devices to arm together (1…64, unique).
    pub device_ids: UniqueVec<DeviceId, 1, 64>,
    /// Seconds armed; absent is 10.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub seconds: Option<IdentifySeconds>,
}

/// One key tile in a set-up preview. Deckd receives presentation only, never
/// starter/action meaning.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetupPreviewKey {
    /// Zero-based physical key index.
    pub index: Int<0, 63>,
    /// Solid tile colour.
    pub rgb: HexColor,
}

// A preview key's wire identity is its physical index. This lets UniqueVec
// reject two colours for the same key during decoding, before deckd mutates
// any lease state.
impl PartialEq for SetupPreviewKey {
    fn eq(&self, other: &Self) -> bool {
        self.index == other.index
    }
}

impl Eq for SetupPreviewKey {}

impl PartialOrd for SetupPreviewKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SetupPreviewKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.index.cmp(&other.index)
    }
}

/// One touch-strip dial segment in a set-up preview.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetupPreviewSegment {
    /// Zero-based dial segment index.
    pub index: Int<0, 5>,
    /// Solid segment colour.
    pub rgb: HexColor,
}

// As for keys: a segment's wire identity is its index, so UniqueVec refuses
// two colours for one segment while decoding.
impl PartialEq for SetupPreviewSegment {
    fn eq(&self, other: &Self) -> bool {
        self.index == other.index
    }
}

impl Eq for SetupPreviewSegment {}

impl PartialOrd for SetupPreviewSegment {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SetupPreviewSegment {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.index.cmp(&other.index)
    }
}

/// `deck.device.setupPreviewSet` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetupPreviewSetParams {
    /// Physical deck whose unconfigured pulse is leased.
    pub device_id: DeviceId,
    /// Visible key tiles, unique by index.
    pub keys: UniqueVec<SetupPreviewKey, 0, 64>,
    /// Filled touch-strip segments, unique by index; omitted segments are
    /// dark, and `null` blanks the strip.
    #[serde(deserialize_with = "nullable")]
    pub strip: Option<UniqueVec<SetupPreviewSegment, 0, 6>>,
    /// The Neo window's fill; absent or `null` leaves it black. Ignored on a
    /// deck without a window.
    #[serde(default, skip_serializing_if = "Patch::is_absent")]
    pub window: Patch<HexColor>,
}

/// Result of setting or clearing a set-up preview lease.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupPreviewResult {
    /// Current stream revision.
    pub revision: Revision,
    /// Leased deck.
    pub device_id: DeviceId,
}

/// The result of arming several devices under one identify token.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentifySetResult {
    /// The stream revision after every device notification was published.
    pub revision: Revision,
    /// The shared token. Exactly one device can capture it.
    pub token: IdentifyToken,
    /// The common expiry.
    pub expires_at: Timestamp,
    /// Devices armed by this request, in request order.
    pub device_ids: UniqueVec<DeviceId, 1, 64>,
}

/// `deck.device.cancelIdentifySet` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CancelIdentifySetParams {
    /// The shared token returned by `armIdentifySet`.
    pub token: IdentifyToken,
}

/// The result of cancelling a multi-device identify token.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelIdentifySetResult {
    /// The stream revision after every changed device was published.
    pub revision: Revision,
    /// The cancelled token.
    pub token: IdentifyToken,
    /// Devices that were still armed or captured with the token.
    pub device_ids: UniqueVec<DeviceId, 0, 64>,
}

/// `{deviceId}`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeviceParams {
    /// The device.
    pub device_id: DeviceId,
}

/// `deck.device.armIdentify` and `cancelIdentify` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentifyResult {
    /// The stream revision.
    pub revision: Revision,
    /// The device.
    pub device_id: DeviceId,
    /// The identify state (armed, or idle after a cancel).
    pub identify: IdentifyState,
}

/// `deck.device.flash` result. Flashing is session-only and never changes
/// the stored device settings.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FlashResult {
    /// The current stream revision; flashing emits no structural change.
    pub revision: Revision,
    /// The flashed device.
    pub device_id: DeviceId,
    /// The fixed flash duration.
    pub duration_ms: Int<1, 10_000>,
    /// The temporary hardware brightness.
    pub brightness: Percent,
}

/// One dial step for a volume test: `-1` or `1`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Direction {
    /// `-1`.
    Down,
    /// `1`.
    Up,
}

impl Serialize for Direction {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_i64(match self {
            Self::Down => -1,
            Self::Up => 1,
        })
    }
}

impl<'de> Deserialize<'de> for Direction {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match i64::deserialize(deserializer)? {
            -1 => Ok(Self::Down),
            1 => Ok(Self::Up),
            _ => Err(reject(Reason::OutOfRange)),
        }
    }
}

/// `deck.device.testControl` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TestControlParams {
    /// Device, kind and index.
    pub slot: SlotRefInput,
    /// The expected `catalogRevision`.
    pub expected_revision: Revision,
    /// The control's profile.
    pub profile_id: Id,
    /// The control's page.
    pub page_id: Id,
    /// One dial step; absent is 1.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub direction: Option<Direction>,
    /// Required for tests that change live audio or the desktop; absent is
    /// false.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub confirmed: Option<bool>,
}

/// `deck.device.getFrames` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GetFramesParams {
    /// The device.
    pub device_id: DeviceId,
    /// Faces the client already holds (≤ 128, unique); absent is `[]`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub known_fingerprints: Option<UniqueVec<Digest, 0, 128>>,
    /// False sends runtime state only; absent is true.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub include_images: Option<bool>,
}

/// `deck.device.selectFrames` params and result. `null` clears this
/// connection's selected scrolling-at-15-Hz and levels-at-30-Hz interest;
/// ordinary frame notifications remain topic-wide.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SelectFramesParams {
    /// The one device whose selected scrolling and level frames this
    /// connection follows.
    #[serde(deserialize_with = "nullable")]
    pub device_id: Option<DeviceId>,
}

/// The complete selected-frame interest after `deck.device.selectFrames`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectFramesResult {
    /// The one device whose selected scrolling and level frames this
    /// connection follows.
    #[serde(deserialize_with = "nullable")]
    pub device_id: Option<DeviceId>,
}

/// `deck.device.getFrames` result: the deployed page's slots.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FramesResult {
    /// The stream revision.
    pub revision: Revision,
    /// The device.
    pub device_id: DeviceId,
    /// The connection generation.
    pub generation: Count,
    /// The deployed profile.
    #[serde(deserialize_with = "nullable")]
    pub profile_id: Option<Id>,
    /// The deployed page.
    #[serde(deserialize_with = "nullable")]
    pub page_id: Option<Id>,
    /// What the table shows: the page, or the presentation over it.
    pub source: FrameSource,
    /// The structural revision of the catalogue state the composition was
    /// built from (`composedRevision`).
    pub composed_revision: Revision,
    /// The resolved palette digest used for this composition.
    pub theme_digest: Digest,
    /// Keys then dials, by index.
    pub slots: LiveSlots,
}

/// A virtual deck's key grid: 1…8 columns by 1…8 rows, at most
/// `MAX_PAGE_KEYS` keys. The model shape
/// (`{descriptorId}`) is `unknown_value`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VirtualShape {
    /// Key columns.
    pub columns: VirtualDimension,
    /// Key rows.
    pub rows: VirtualDimension,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct VirtualShapeWire {
    #[serde(default, deserialize_with = "non_null")]
    columns: Option<VirtualDimension>,
    #[serde(default, deserialize_with = "non_null")]
    rows: Option<VirtualDimension>,
    #[serde(
        rename = "descriptorId",
        default,
        deserialize_with = "retired_model_shape"
    )]
    _descriptor_id: RetiredModelShape,
}

/// The retired model shape (`{descriptorId}`): present at all, it
/// is `unknown_value` at `/shape/descriptorId`.
#[derive(Default)]
struct RetiredModelShape;

fn retired_model_shape<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<RetiredModelShape, D::Error> {
    serde::de::IgnoredAny::deserialize(deserializer)?;
    Err(reject(Reason::UnknownValue))
}

impl<'de> Deserialize<'de> for VirtualShape {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = VirtualShapeWire::deserialize(deserializer)?;
        match (wire.columns, wire.rows) {
            (Some(columns), Some(rows)) => grid_shape(columns, rows),
            _ => Err(serde::de::Error::custom("expected columns and rows")),
        }
    }
}

fn grid_shape<E: serde::de::Error>(
    columns: VirtualDimension,
    rows: VirtualDimension,
) -> Result<VirtualShape, E> {
    let key_count = columns.get().saturating_mul(rows.get());
    if key_count > i64::try_from(super::layout::MAX_PAGE_KEYS).unwrap_or(i64::MAX) {
        return Err(E::custom("out_of_range"));
    }
    Ok(VirtualShape { columns, rows })
}

/// `deck.device.createVirtual` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateVirtualParams {
    /// User-visible name.
    pub name: Name,
    /// Key geometry.
    pub shape: VirtualShape,
    /// The expected `catalogRevision`.
    pub expected_revision: Revision,
    /// Optional overrides to the default on-screen surface.
    #[serde(
        rename = "virtual",
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub virtual_surface: Option<VirtualSurfacePatch>,
}

/// The only virtual input kind in v1.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VirtualInputKind {
    /// A deck key.
    Key,
}

/// One ordered input transition in a `deck.device.virtualInput` batch.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VirtualInput {
    /// Input kind.
    pub kind: VirtualInputKind,
    /// Zero-based key index.
    pub index: SlotIndex,
    /// True for down; false for up.
    pub pressed: bool,
}

/// `deck.device.virtualInput` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VirtualInputParams {
    /// Virtual deck.
    pub device_id: DeviceId,
    /// Connection generation observed by the caller.
    pub generation: Count,
    /// Ordered input transitions.
    pub inputs: BoundedVec<VirtualInput, 1, 64>,
}

/// `deck.device.virtualInput` result.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VirtualInputResult {
    /// Stream revision after the batch.
    pub revision: Revision,
    /// Number of accepted entries.
    pub accepted: Count,
}

/// `deck.device.createVirtual` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateVirtualResult {
    /// The stream revision.
    pub revision: Revision,
    /// The new `catalogRevision`.
    pub catalog_revision: Revision,
    /// The new device.
    pub device: DeviceState,
}

/// `deck.device.reshapeVirtual` params.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReshapeVirtualParams {
    /// The virtual deck.
    pub device_id: DeviceId,
    /// Key columns.
    pub columns: VirtualDimension,
    /// Key rows.
    pub rows: VirtualDimension,
    /// The expected `catalogRevision`.
    pub expected_revision: Revision,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReshapeVirtualWire {
    device_id: DeviceId,
    columns: VirtualDimension,
    rows: VirtualDimension,
    expected_revision: Revision,
}

impl<'de> Deserialize<'de> for ReshapeVirtualParams {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = ReshapeVirtualWire::deserialize(deserializer)?;
        let shape = grid_shape::<D::Error>(wire.columns, wire.rows)?;
        Ok(Self {
            device_id: wire.device_id,
            columns: shape.columns,
            rows: shape.rows,
            expected_revision: wire.expected_revision,
        })
    }
}

/// `deck.device.reshapeVirtual` result: as `createVirtual`'s.
pub type ReshapeVirtualResult = CreateVirtualResult;

/// `deck.device.remove` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RemoveParams {
    /// The device.
    pub device_id: DeviceId,
    /// The expected `catalogRevision`.
    pub expected_revision: Revision,
    /// Must be true to confirm the operation.
    pub confirm: bool,
}

/// `deck.device.remove` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveResult {
    /// The stream revision.
    pub revision: Revision,
    /// The new `catalogRevision`.
    pub catalog_revision: Revision,
    /// The removed device.
    pub device_id: DeviceId,
    /// Always `true`.
    pub removed: True,
}

/// `deck.device.reset` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResetParams {
    /// The device.
    pub device_id: DeviceId,
    /// The expected `catalogRevision`.
    pub expected_revision: Revision,
    /// Must be true to confirm the operation.
    pub confirm: bool,
}

/// `deck.device.reset` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetResult {
    /// The stream revision.
    pub revision: Revision,
    /// The new `catalogRevision`.
    pub catalog_revision: Revision,
    /// The retained, unprepared device row.
    pub device: DeviceState,
}

method!(
    /// `deck.device.updateSettings`.
    UpdateSettings,
    "deck.device.updateSettings",
    crate::dto::audio::values::AtLeastOne<UpdateSettingsParams>,
    DeviceResult
);
method!(
    /// `deck.device.setBrightness`.
    SetBrightness,
    "deck.device.setBrightness",
    BrightnessParams,
    BrightnessResult
);
method!(
    /// `deck.device.setDisplayPower`.
    SetDisplayPower,
    "deck.device.setDisplayPower",
    DisplayPowerParams,
    DeviceResult
);
method!(
    /// `deck.device.armIdentify`.
    ArmIdentify,
    "deck.device.armIdentify",
    ArmIdentifyParams,
    IdentifyResult
);
method!(
    /// `deck.device.armIdentifySet`.
    ArmIdentifySet,
    "deck.device.armIdentifySet",
    ArmIdentifySetParams,
    IdentifySetResult
);
method!(
    /// `deck.device.cancelIdentifySet`.
    CancelIdentifySet,
    "deck.device.cancelIdentifySet",
    CancelIdentifySetParams,
    CancelIdentifySetResult
);
method!(
    /// `deck.device.setupPreviewSet`.
    SetupPreviewSet,
    "deck.device.setupPreviewSet",
    SetupPreviewSetParams,
    SetupPreviewResult
);
method!(
    /// `deck.device.setupPreviewClear`.
    SetupPreviewClear,
    "deck.device.setupPreviewClear",
    DeviceParams,
    SetupPreviewResult
);
method!(
    /// `deck.device.cancelIdentify`.
    CancelIdentify,
    "deck.device.cancelIdentify",
    DeviceParams,
    IdentifyResult
);
method!(
    /// `deck.device.flash`.
    Flash,
    "deck.device.flash",
    DeviceParams,
    FlashResult
);
method!(
    /// `deck.device.testControl`.
    TestControl,
    "deck.device.testControl",
    TestControlParams,
    ControlTestResult
);
method!(
    /// `deck.device.getFrames`.
    GetFrames,
    "deck.device.getFrames",
    GetFramesParams,
    FramesResult
);
method!(
    /// `deck.device.selectFrames`.
    SelectFrames,
    "deck.device.selectFrames",
    SelectFramesParams,
    SelectFramesResult
);
method!(
    /// `deck.device.createVirtual`.
    CreateVirtual,
    "deck.device.createVirtual",
    CreateVirtualParams,
    CreateVirtualResult
);
method!(
    /// `deck.device.reshapeVirtual`.
    ReshapeVirtual,
    "deck.device.reshapeVirtual",
    ReshapeVirtualParams,
    ReshapeVirtualResult
);
method!(
    /// `deck.device.virtualInput`.
    VirtualInputMethod,
    "deck.device.virtualInput",
    VirtualInputParams,
    VirtualInputResult
);
method!(
    /// `deck.device.remove`.
    Remove,
    "deck.device.remove",
    RemoveParams,
    RemoveResult
);
method!(
    /// `deck.device.reset`.
    Reset,
    "deck.device.reset",
    ResetParams,
    ResetResult
);

method!(
    /// `deck.context.get`.
    GetContext,
    "deck.context.get",
    DeviceParams,
    ContextResult
);

mod state;
pub use state::{
    ArmedIdentify, Capabilities, CapturedIdentify, ContextDecision, ContextDecisionParts,
    ContextMode, ContextResult, ContextText, ContextTransition, ContextTransitionParts,
    ContextTransitions, ControlTestResult, ControlTestResultParts, Deployment, DeploymentDetail,
    DeploymentParts, DeploymentStatus, DeviceState, DeviceStateParts, DisplayState, DisplayStatus,
    DisplayStatusParts, Firmware, IdentifyState, IdentifyStateName, IdleIdentify, RenderError,
    SelectionSource, TestOutcome, UnconfiguredWashEligibility, WashSlot,
};
