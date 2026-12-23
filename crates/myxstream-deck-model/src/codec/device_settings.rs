//! `C/devices/<Id>.toml`, one device's preferences.
//!
//! The only home of brightness. Built on `myxstream_core::toml_doc`, so a
//! hand-edited file keeps its comments, layout and unknown members across a
//! write. As with `app.toml`, a writer rereads the file
//! under the device's lock before every change and changes only the keys
//! whose values change; a missing file is valid first-run state and is
//! written in full, canonically, on its first change.
//!
//! Timing accepts the canonical presets only: no
//! free-minute values, no snapping on load. An enabled screensaver with a
//! positive timeout must end before a positive sleep timeout; a file that
//! breaks this fails its load rather than being rewritten.

use myxstream_core::limits::COLOUR_GAIN_MIN;
use myxstream_core::toml_doc::{
    self, TomlDocument, TomlLoadError, TomlScalar, TomlTable, TomlWriteError,
};
use myxstream_core::values::{Asset, HexColor, Id};

use super::values::{Fit, Int, Name, ThemeToken, rules, string_enum};
use super::{LoadError, LoadReason, WriteError};

/// The `C/devices/<Id>.toml` byte cap.
pub const DEVICE_SETTINGS_MAX_BYTES: usize = 64 * 1024;

/// The default brightness, in percent.
pub const DEFAULT_BRIGHTNESS: i64 = 50;

/// The default touch light brightness, in percent.
pub const DEFAULT_TOUCH_BRIGHTNESS: i64 = 100;

/// Below this touch light brightness, in percent, the touch lights are off
/// Defined in `myxstream-core` so the GUI shares it.
pub use myxstream_core::limits::TOUCH_BRIGHTNESS_FLOOR;

/// The screensaver table.
const SCREENSAVER: &str = "screensaver";
const COLOUR_TRIM: &str = "colour_trim";
const VIRTUAL: &str = "virtual";

/// `brightness`: 0…100 percent.
pub type Brightness = Int<0, 100>;
/// `touch_brightness`: 0…100 percent.
pub type TouchBrightness = Int<0, 100>;
/// `colour_trim.red`, `.green` and `.blue`: 20…100 percent.
pub type ColourGain = Int<{ COLOUR_GAIN_MIN }, 100>;
/// `colour_trim.gamma`: 70…130 hundredths.
pub type ColourGamma = Int<70, 130>;
/// `virtual.key_size`: 48…160 logical pixels.
pub type VirtualKeySize = Int<48, 160>;
/// `virtual.opacity`: 20…100 percent.
pub type VirtualOpacity = Int<20, 100>;
/// `virtual.x` and `virtual.y`: 0…16384 logical pixels.
pub type VirtualCoordinate = Int<0, 16_384>;
/// `virtual.monitor`: an output name; empty only in an older file,
/// where the surface adopts its first output.
pub type VirtualMonitor = super::values::Text<256, { rules::SINGLE_LINE }>;
/// `virtual.workspace`: a workspace name of `virtual.monitor`, empty when
/// none is stored (floating placement only).
pub type VirtualWorkspace = super::values::Text<256, { rules::SINGLE_LINE }>;

/// A timing preset in minutes, one of a fixed set.
macro_rules! preset {
    ($(#[$meta:meta])* $name:ident, [$($minutes:literal),+], $default:literal) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        pub struct $name(u8);

        impl $name {
            /// Every preset, ascending.
            pub const ALL: &'static [u8] = &[$($minutes),+];
            /// The default preset.
            pub const DEFAULT: Self = Self($default);

            /// The preset with this many minutes, if it is one.
            #[must_use]
            pub fn new(minutes: i64) -> Option<Self> {
                let minutes = u8::try_from(minutes).ok()?;
                Self::ALL.contains(&minutes).then_some(Self(minutes))
            }

            /// Minutes; 0 means Never.
            #[must_use]
            pub const fn minutes(self) -> u8 {
                self.0
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::DEFAULT
            }
        }
    };
}

preset!(
    /// `sleep_after_minutes`: 0 (Never), 10, 15, 20, 25, 30 or 60.
    SleepMinutes,
    [0, 10, 15, 20, 25, 30, 60],
    0
);

preset!(
    /// `screensaver.timeout_minutes`: 0 (Never), 5, 10, 15, 20, 25 or 30.
    ScreensaverMinutes,
    [0, 5, 10, 15, 20, 25, 30],
    5
);

string_enum! {
    /// `screensaver.source`.
    pub enum ScreensaverSource {
        /// `branding`
        Branding = "branding",
        /// `theme`, the default.
        Theme = "theme",
        /// `custom_image`
        CustomImage = "custom_image",
    }
}

string_enum! {
    /// `virtual.placement`. `fill` is retired: a stored
    /// one loads as `docked` at the bottom edge.
    pub enum VirtualPlacement {
        /// `floating`
        Floating = "floating",
        /// `docked`
        Docked = "docked",
    }
}

/// The retired `virtual.placement` spelling that loads as docked bottom.
const RETIRED_FILL: &str = "fill";

string_enum! {
    /// `virtual.edge`.
    pub enum VirtualEdge {
        /// `top`
        Top = "top",
        /// `bottom`
        Bottom = "bottom",
        /// `left`
        Left = "left",
        /// `right`
        Right = "right",
    }
}

/// `[virtual]`, present only for virtual decks.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VirtualSurface {
    /// Key side in logical pixels.
    pub key_size: VirtualKeySize,
    /// Surface opacity.
    pub opacity: VirtualOpacity,
    /// Whether the surface should be shown.
    pub visible: bool,
    /// Surface placement policy.
    pub placement: VirtualPlacement,
    /// Docked edge.
    pub edge: VirtualEdge,
    /// Output name (always a concrete output once written).
    pub monitor: VirtualMonitor,
    /// Workspace of `monitor` a floating surface shows on; empty when none
    /// is stored.
    pub workspace: VirtualWorkspace,
    /// Floating x coordinate.
    pub x: VirtualCoordinate,
    /// Floating y coordinate.
    pub y: VirtualCoordinate,
}

impl Default for VirtualSurface {
    fn default() -> Self {
        Self {
            key_size: VirtualKeySize::clamped(96),
            opacity: VirtualOpacity::clamped(100),
            visible: true,
            placement: VirtualPlacement::Docked,
            edge: VirtualEdge::Bottom,
            monitor: VirtualMonitor::empty(),
            workspace: VirtualWorkspace::empty(),
            x: VirtualCoordinate::clamped(0),
            y: VirtualCoordinate::clamped(0),
        }
    }
}

/// `[screensaver]`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Screensaver {
    /// `enabled`, default `false`.
    pub enabled: bool,
    /// `timeout_minutes`, default 5.
    pub timeout_minutes: ScreensaverMinutes,
    /// `source`, default `theme`.
    pub source: ScreensaverSource,
    /// `source_id`, absent by default.
    pub source_id: Option<ThemeToken>,
    /// `theme_id`, absent by default.
    pub theme_id: Option<ThemeToken>,
    /// `asset_theme_id`, absent by default.
    pub asset_theme_id: Option<ThemeToken>,
    /// `asset` (custom image), absent by default.
    pub asset: Option<Asset>,
    /// `touch_asset` (custom touch-strip image), absent by default.
    pub touch_asset: Option<Asset>,
    /// `fit`, absent by default: see [`Screensaver::effective_fit`].
    pub fit: Option<Fit>,
    /// `background`, default black.
    pub background: HexColor,
}

impl Default for Screensaver {
    fn default() -> Self {
        Self {
            enabled: false,
            timeout_minutes: ScreensaverMinutes::DEFAULT,
            source: ScreensaverSource::Theme,
            source_id: None,
            theme_id: None,
            asset_theme_id: None,
            asset: None,
            touch_asset: None,
            fit: None,
            background: black(),
        }
    }
}

fn black() -> HexColor {
    HexColor::from_skin(myxstream_core::skin::Color::from_channels(0, 0, 0))
}

impl Screensaver {
    /// The fit in use: the stored one, else `fill` for theme and branding
    /// and `fit` for a custom image.
    #[must_use]
    pub fn effective_fit(&self) -> Fit {
        self.fit.unwrap_or(match self.source {
            ScreensaverSource::CustomImage => Fit::Fit,
            ScreensaverSource::Branding | ScreensaverSource::Theme => Fit::Fill,
        })
    }
}

/// `[colour_trim]`, present only after a physical deck's trim is changed.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ColourTrim {
    pub red: ColourGain,
    pub green: ColourGain,
    pub blue: ColourGain,
    pub gamma: ColourGamma,
}

impl Default for ColourTrim {
    fn default() -> Self {
        Self {
            red: ColourGain::clamped(100),
            green: ColourGain::clamped(100),
            blue: ColourGain::clamped(100),
            gamma: ColourGamma::clamped(100),
        }
    }
}

impl ColourTrim {
    /// Whether all four effective members have their default value.
    #[must_use]
    pub fn is_identity(self) -> bool {
        self == Self::default()
    }
}

/// One device's preferences, defaults applied except where the
/// default depends on the device.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeviceSettings {
    /// `name`; `None` shows the descriptor name.
    pub name: Option<Name>,
    /// `brightness`, default 50. The only authoritative brightness.
    pub brightness: Brightness,
    /// `sleep_after_minutes`, default 0 (Never).
    pub sleep_after_minutes: SleepMinutes,
    /// `sleep_on_lock`, default `false`.
    pub sleep_on_lock: bool,
    /// `swipe_changes_page`, absent by default: see
    /// [`DeviceSettings::effective_swipe_changes_page`].
    pub swipe_changes_page: Option<bool>,
    /// `touch_brightness`, absent by default: see
    /// [`DeviceSettings::effective_touch_brightness`].
    pub touch_brightness: Option<TouchBrightness>,
    /// `[colour_trim]`; absent means the four defaults.
    pub colour_trim: Option<ColourTrim>,
    /// `[screensaver]`
    pub screensaver: Screensaver,
    /// `[virtual]`; absent on physical devices.
    pub virtual_surface: Option<VirtualSurface>,
}

impl Default for DeviceSettings {
    fn default() -> Self {
        Self {
            name: None,
            brightness: Brightness::clamped(DEFAULT_BRIGHTNESS),
            sleep_after_minutes: SleepMinutes::DEFAULT,
            sleep_on_lock: false,
            swipe_changes_page: None,
            touch_brightness: None,
            colour_trim: None,
            screensaver: Screensaver::default(),
            virtual_surface: None,
        }
    }
}

impl DeviceSettings {
    /// The effective per-deck display trim.
    #[must_use]
    pub fn effective_colour_trim(&self) -> ColourTrim {
        self.colour_trim.unwrap_or_default()
    }

    /// Whether a touch-strip swipe changes page: the stored value, else
    /// `true` only on a touch-strip Stream Deck + model.
    #[must_use]
    pub fn effective_swipe_changes_page(&self, descriptor_id: &str) -> bool {
        self.swipe_changes_page.unwrap_or_else(|| {
            crate::device::by_id(descriptor_id).is_some_and(|descriptor| descriptor.touch_strip)
        })
    }

    /// The touch light brightness of a physical deck with touch points:
    /// the stored value, else 100. `None` on a deck without touch points
    /// (every virtual deck), where a stored value has no effect.
    #[must_use]
    pub fn effective_touch_brightness(&self, descriptor_id: &str) -> Option<TouchBrightness> {
        crate::device::by_id(descriptor_id)
            .filter(|descriptor| descriptor.touch_keys > 0 && self.virtual_surface.is_none())
            .map(|_| {
                self.touch_brightness
                    .unwrap_or(TouchBrightness::clamped(DEFAULT_TOUCH_BRIGHTNESS))
            })
    }

    /// The cross-member rule: an enabled screensaver with a
    /// positive timeout ends before a positive sleep timeout.
    fn timers_valid(&self) -> bool {
        let saver = self.screensaver.timeout_minutes.minutes();
        let sleep = self.sleep_after_minutes.minutes();
        !self.screensaver.enabled || saver == 0 || sleep == 0 || saver < sleep
    }
}

/// A touch-point colour as lit at `brightness`: each sRGB
/// channel is scaled in linear light (sRGB to linear, multiply, back), so
/// the hue holds. Below [`TOUCH_BRIGHTNESS_FLOOR`] the lights are off
/// (black); at 100 the colour is unchanged.
#[must_use]
pub fn touch_light_colour(rgb: [u8; 3], brightness: TouchBrightness) -> [u8; 3] {
    let percent = brightness.get();
    if percent < TOUCH_BRIGHTNESS_FLOOR {
        return [0; 3];
    }
    let Ok(percent) = u8::try_from(percent) else {
        return rgb;
    };
    if percent >= 100 {
        return rgb;
    }
    let factor = f64::from(percent) / 100.0;
    rgb.map(|channel| {
        let encoded = f64::from(channel) / 255.0;
        let linear = if encoded <= 0.040_45 {
            encoded / 12.92
        } else {
            ((encoded + 0.055) / 1.055).powf(2.4)
        } * factor;
        let encoded = if linear <= 0.003_130_8 {
            linear * 12.92
        } else {
            1.055 * linear.powf(1.0 / 2.4) - 0.055
        };
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a rounded channel clamped to 0…255 first"
        )]
        let channel = (encoded * 255.0).round().clamp(0.0, 255.0) as u8;
        channel
    })
}

/// `C/devices/<Id>.toml` as loaded (or as a first run).
#[derive(Clone, Debug)]
pub struct DeviceSettingsDocument {
    /// `None` until a missing file is first written: [`Self::bytes_for_write`]
    /// then adopts the written file.
    doc: Option<TomlDocument>,
    /// The file on disk while the document stays first run: `None` until
    /// a reset writes its canonical file ([`Self::bytes_for_first_run_write`])
    /// or the writer reports what a failed write left
    /// ([`Self::record_on_disk`]).
    first_run_on_disk: Option<Vec<u8>>,
    device_id: Id,
    settings: DeviceSettings,
    /// Retired input, read only to migrate it. It is never a live
    /// device setting.
    legacy_follow_theme: Option<bool>,
}

impl DeviceSettingsDocument {
    /// Decodes the settings file of device `device_id` (the id its file
    /// name was built from).
    ///
    /// # Errors
    ///
    /// [`LoadError`] with the first failing reason: `size` over 64 KiB;
    /// `syntax`; `version`; `bounds` for a known member of the wrong type or
    /// value (a timing value off its presets included) or timers that break
    /// the screensaver-before-sleep rule; `identity` when `device_id` is
    /// absent, not an `Id` or not the file's id.
    pub fn parse(bytes: &[u8], device_id: &Id) -> Result<Self, LoadError> {
        let doc = TomlDocument::parse(bytes, DEVICE_SETTINGS_MAX_BYTES)
            .map_err(|error| toml_error(&error))?;
        let root = doc.root();
        let stored_id = root
            .get_str("device_id")
            .map_err(|error| toml_error(&error))?;
        if stored_id != Some(device_id.as_str()) {
            return Err(LoadError::at(LoadReason::Identity, "device_id"));
        }
        let legacy_follow_theme = root.unknown_bool("follow_theme");
        let settings = decode(&root).map_err(|error| toml_error(&error))?;
        if !settings.timers_valid() {
            return Err(LoadError::at(
                LoadReason::Bounds,
                "screensaver.timeout_minutes",
            ));
        }
        Ok(Self {
            doc: Some(doc),
            first_run_on_disk: None,
            device_id: device_id.to_owned(),
            settings,
            legacy_follow_theme,
        })
    }

    /// The valid first-run state of a missing file: every default, and
    /// nothing on disk until a preference changes.
    #[must_use]
    pub fn first_run(device_id: Id) -> Self {
        Self {
            doc: None,
            first_run_on_disk: None,
            device_id,
            settings: DeviceSettings::default(),
            legacy_follow_theme: None,
        }
    }

    /// The device this file belongs to.
    #[must_use]
    pub fn device_id(&self) -> &Id {
        &self.device_id
    }

    /// Whether this document stands for an absent settings file: loaded as
    /// first run and not yet written through [`Self::bytes_for_write`].
    ///
    /// This is part of the persistence identity: first-run defaults encode
    /// to canonical bytes for a first write, but those bytes were not the
    /// journal's before-document.
    #[must_use]
    pub fn is_first_run(&self) -> bool {
        self.doc.is_none()
    }

    /// The decoded preferences.
    #[must_use]
    pub fn settings(&self) -> &DeviceSettings {
        &self.settings
    }

    /// The retired per-device value used only to derive the process setting
    /// on the first start.
    #[must_use]
    pub const fn legacy_follow_theme(&self) -> Option<bool> {
        self.legacy_follow_theme
    }

    /// Replaces the preferences, writing only the keys whose values change
    /// (absent keys stay absent while their value stays the default).
    /// Returns whether anything changed.
    ///
    /// # Errors
    ///
    /// [`WriteError::Invalid`] when `settings` break the timer rule;
    /// [`WriteError::Toml`] when the document cannot take the change. The
    /// document is then as it was.
    pub fn set(&mut self, settings: DeviceSettings) -> Result<bool, WriteError> {
        if !settings.timers_valid() {
            return Err(WriteError::Invalid(LoadError::at(
                LoadReason::Bounds,
                "screensaver.timeout_minutes",
            )));
        }
        if settings == self.settings {
            return Ok(false);
        }
        if let Some(doc) = &self.doc {
            // clone: the staged copy is discarded if any step of the change fails.
            let mut staged = doc.clone();
            write_changes(&mut staged, &self.settings, &settings)?;
            self.doc = Some(staged);
        }
        self.settings = settings;
        Ok(true)
    }

    /// Rebind an admitted archive document to its restore target while
    /// preserving comments and unknown keys.
    ///
    /// # Errors
    ///
    /// [`WriteError::Toml`] when the retained document cannot take the
    /// identity edit. The document is then unchanged.
    pub fn retarget(&mut self, device_id: Id) -> Result<(), WriteError> {
        if self.device_id == device_id {
            return Ok(());
        }
        if let Some(doc) = &self.doc {
            let mut staged = doc.clone(); // clone: a failed identity edit leaves the admitted source untouched.
            staged.set(ROOT, "device_id", TomlScalar::String(device_id.as_str()))?;
            self.doc = Some(staged);
        }
        self.device_id = device_id;
        Ok(())
    }

    /// The bytes to write for this document, adopting them as its loaded
    /// file: a first-run document becomes the complete canonical file it
    /// writes, parsed back exactly as a restart would load it, so
    /// once that write commits the document is not first run and its
    /// bytes are the next journalled change's before-document.
    /// Every settings write takes its bytes here; a candidate whose write
    /// fails is discarded with the document.
    ///
    /// # Errors
    ///
    /// [`WriteError::Toml`], or [`WriteError::Invalid`] if the canonical
    /// file would not load; the document is then unchanged and the caller
    /// writes nothing.
    pub fn bytes_for_write(&mut self) -> Result<Vec<u8>, WriteError> {
        let bytes = self.to_bytes()?;
        if self.doc.is_none() {
            let written = TomlDocument::parse(&bytes, DEVICE_SETTINGS_MAX_BYTES)
                .map_err(|error| WriteError::Invalid(toml_error(&error)))?;
            self.doc = Some(written);
        }
        Ok(bytes)
    }

    /// The bytes to write for a document that stays first run: a reset's
    /// canonical first-run file. The document keeps reporting
    /// [`Self::is_first_run`] (a reset deck is set up afresh), but records
    /// that this file is now on disk, so [`Self::on_disk_bytes`] gives it as
    /// the next journalled change's before-document.
    ///
    /// # Errors
    ///
    /// [`WriteError::Toml`]; the document is then unchanged and the caller
    /// writes nothing.
    pub fn bytes_for_first_run_write(&mut self) -> Result<Vec<u8>, WriteError> {
        let bytes = self.to_bytes()?;
        if self.doc.is_none() {
            // clone: the record keeps the bytes the caller writes.
            self.first_run_on_disk = Some(bytes.clone());
        }
        Ok(bytes)
    }

    /// A first-run write did not land: records `on_disk`, the file the
    /// writer re-read afterwards (`None` for no file), as this document's
    /// file on disk while it stays first run, so the next journalled change
    /// records the true before-document. A
    /// document holding a loaded or adopted file is left unchanged.
    pub fn record_on_disk(&mut self, on_disk: Option<Vec<u8>>) {
        if self.doc.is_none() {
            self.first_run_on_disk = on_disk;
        }
    }

    /// The settings file this document stands for as it is on disk, the
    /// before-document a journalled change records:
    /// `None` when no file exists, which is a first-run document whose file
    /// was never written.
    ///
    /// # Errors
    ///
    /// [`WriteError::Toml`] when the document cannot be serialised.
    pub fn on_disk_bytes(&self) -> Result<Option<Vec<u8>>, WriteError> {
        if self.doc.is_none() {
            // clone: the caller owns its copy of the recorded file.
            return Ok(self.first_run_on_disk.clone());
        }
        self.to_bytes().map(Some)
    }

    /// Serialises the document. A first-run document becomes the complete
    /// canonical file, keys in a fixed order.
    ///
    /// # Errors
    ///
    /// [`WriteError::Toml`]; the caller writes nothing.
    pub fn to_bytes(&self) -> Result<Vec<u8>, WriteError> {
        Ok(match &self.doc {
            Some(doc) => doc.to_bytes()?,
            None => canonical(&self.device_id, &self.settings)?.to_bytes()?,
        })
    }
}

fn toml_error(error: &TomlLoadError) -> LoadError {
    let reason = match error.reason() {
        toml_doc::LoadReason::Syntax => LoadReason::Syntax,
        toml_doc::LoadReason::Version => LoadReason::Version,
        toml_doc::LoadReason::Size => LoadReason::Size,
        _ => LoadReason::Bounds,
    };
    match error.path() {
        Some(path) => LoadError::at(reason, path),
        None => LoadError::new(reason),
    }
}

fn decode(root: &TomlTable<'_>) -> Result<DeviceSettings, TomlLoadError> {
    let name = root
        .get_str("name")?
        .map(|text| Name::new(text).ok_or_else(|| root.invalid("name")))
        .transpose()?;
    let brightness = match root.get_integer("brightness")? {
        None => DeviceSettings::default().brightness,
        Some(value) => Brightness::new(value).ok_or_else(|| root.invalid("brightness"))?,
    };
    let sleep_after_minutes = match root.get_integer("sleep_after_minutes")? {
        None => SleepMinutes::DEFAULT,
        Some(value) => {
            SleepMinutes::new(value).ok_or_else(|| root.invalid("sleep_after_minutes"))?
        }
    };
    let touch_brightness = root
        .get_integer("touch_brightness")?
        .map(|value| TouchBrightness::new(value).ok_or_else(|| root.invalid("touch_brightness")))
        .transpose()?;
    let colour_trim = root
        .get_table(COLOUR_TRIM)?
        .map(|table| decode_colour_trim(&table))
        .transpose()?;
    let screensaver = match root.get_table(SCREENSAVER)? {
        None => Screensaver::default(),
        Some(table) => decode_screensaver(&table)?,
    };
    let virtual_surface = root
        .get_table(VIRTUAL)?
        .map(|table| decode_virtual(&table))
        .transpose()?;
    Ok(DeviceSettings {
        name,
        brightness,
        sleep_after_minutes,
        sleep_on_lock: root.get_bool("sleep_on_lock")?.unwrap_or(false),
        swipe_changes_page: root.get_bool("swipe_changes_page")?,
        touch_brightness,
        colour_trim,
        screensaver,
        virtual_surface,
    })
}

fn decode_colour_trim(table: &TomlTable<'_>) -> Result<ColourTrim, TomlLoadError> {
    let defaults = ColourTrim::default();
    let gain = |key, default: ColourGain| {
        table.get_integer(key)?.map_or(Ok(default), |value| {
            ColourGain::new(value).ok_or_else(|| table.invalid(key))
        })
    };
    Ok(ColourTrim {
        red: gain("red", defaults.red)?,
        green: gain("green", defaults.green)?,
        blue: gain("blue", defaults.blue)?,
        gamma: table
            .get_integer("gamma")?
            .map_or(Ok(defaults.gamma), |value| {
                ColourGamma::new(value).ok_or_else(|| table.invalid("gamma"))
            })?,
    })
}

fn decode_virtual(table: &TomlTable<'_>) -> Result<VirtualSurface, TomlLoadError> {
    let defaults = VirtualSurface::default();
    // A stored `fill` loads as docked at the bottom edge; the
    // first change to `[virtual]` rewrites it (`write_changes`).
    let retired_fill = table.get_str("placement")? == Some(RETIRED_FILL);
    Ok(VirtualSurface {
        key_size: table
            .get_integer("key_size")?
            .map_or(Ok(defaults.key_size), |value| {
                VirtualKeySize::new(value).ok_or_else(|| table.invalid("key_size"))
            })?,
        opacity: table
            .get_integer("opacity")?
            .map_or(Ok(defaults.opacity), |value| {
                VirtualOpacity::new(value).ok_or_else(|| table.invalid("opacity"))
            })?,
        visible: table.get_bool("visible")?.unwrap_or(defaults.visible),
        placement: match table.get_str("placement")? {
            None => defaults.placement,
            Some(_) if retired_fill => VirtualPlacement::Docked,
            Some(text) => {
                VirtualPlacement::parse(text).ok_or_else(|| table.invalid("placement"))?
            }
        },
        edge: match table.get_str("edge")? {
            _ if retired_fill => VirtualEdge::Bottom,
            None => defaults.edge,
            Some(text) => VirtualEdge::parse(text).ok_or_else(|| table.invalid("edge"))?,
        },
        monitor: table
            .get_str("monitor")?
            .map_or(Ok(defaults.monitor), |text| {
                VirtualMonitor::new(text).ok_or_else(|| table.invalid("monitor"))
            })?,
        workspace: table
            .get_str("workspace")?
            .map_or(Ok(defaults.workspace), |text| {
                VirtualWorkspace::new(text).ok_or_else(|| table.invalid("workspace"))
            })?,
        x: table.get_integer("x")?.map_or(Ok(defaults.x), |value| {
            VirtualCoordinate::new(value).ok_or_else(|| table.invalid("x"))
        })?,
        y: table.get_integer("y")?.map_or(Ok(defaults.y), |value| {
            VirtualCoordinate::new(value).ok_or_else(|| table.invalid("y"))
        })?,
    })
}

fn decode_screensaver(table: &TomlTable<'_>) -> Result<Screensaver, TomlLoadError> {
    let token = |key: &str| -> Result<Option<ThemeToken>, TomlLoadError> {
        table
            .get_str(key)?
            .map(|text| ThemeToken::new(text).ok_or_else(|| table.invalid(key)))
            .transpose()
    };
    let asset = |key: &str| -> Result<Option<Asset>, TomlLoadError> {
        table
            .get_str(key)?
            .map(|text| Asset::new(text).map_err(|_| table.invalid(key)))
            .transpose()
    };
    let defaults = Screensaver::default();
    Ok(Screensaver {
        enabled: table.get_bool("enabled")?.unwrap_or(defaults.enabled),
        timeout_minutes: match table.get_integer("timeout_minutes")? {
            None => defaults.timeout_minutes,
            Some(value) => {
                ScreensaverMinutes::new(value).ok_or_else(|| table.invalid("timeout_minutes"))?
            }
        },
        source: match table.get_str("source")? {
            None => defaults.source,
            Some(text) => ScreensaverSource::parse(text).ok_or_else(|| table.invalid("source"))?,
        },
        source_id: token("source_id")?,
        theme_id: token("theme_id")?,
        asset_theme_id: token("asset_theme_id")?,
        asset: asset("asset")?,
        touch_asset: asset("touch_asset")?,
        fit: table
            .get_str("fit")?
            .map(|text| Fit::parse(text).ok_or_else(|| table.invalid("fit")))
            .transpose()?,
        background: match table.get_str("background")? {
            None => defaults.background,
            Some(text) => HexColor::parse(text).map_err(|_| table.invalid("background"))?,
        },
        // `wake_on_touch` is retired: a stored key stays in the
        // file as an unknown member and has no effect.
    })
}

/// One stored scalar, `None` meaning the key is absent.
type Member<'a> = (&'static [&'static str], &'static str, Option<Scalar<'a>>);

/// An owned-or-borrowed scalar for a member write.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Scalar<'a> {
    Bool(bool),
    Integer(i64),
    Str(&'a str),
    String(String),
}

impl Scalar<'_> {
    fn toml(&self) -> TomlScalar<'_> {
        match self {
            Self::Bool(value) => TomlScalar::Bool(*value),
            Self::Integer(value) => TomlScalar::Integer(*value),
            Self::Str(text) => TomlScalar::String(text),
            Self::String(text) => TomlScalar::String(text),
        }
    }
}

const ROOT: &[&str] = &[];
const SAVER: &[&str] = &[SCREENSAVER];
const TRIM: &[&str] = &[COLOUR_TRIM];
const VIRTUAL_TABLE: &[&str] = &[VIRTUAL];

/// Every member as stored. Members that are absent by default appear only
/// when set; the rest always carry their value (for the canonical file).
fn members(settings: &DeviceSettings) -> Vec<Member<'_>> {
    let saver = &settings.screensaver;
    let mut members = vec![
        (
            ROOT,
            "name",
            settings
                .name
                .as_ref()
                .map(|name| Scalar::Str(name.as_str())),
        ),
        (
            ROOT,
            "brightness",
            Some(Scalar::Integer(settings.brightness.get())),
        ),
        (
            ROOT,
            "sleep_after_minutes",
            Some(Scalar::Integer(i64::from(
                settings.sleep_after_minutes.minutes(),
            ))),
        ),
        (
            ROOT,
            "sleep_on_lock",
            Some(Scalar::Bool(settings.sleep_on_lock)),
        ),
        (
            ROOT,
            "swipe_changes_page",
            settings.swipe_changes_page.map(Scalar::Bool),
        ),
        (
            ROOT,
            "touch_brightness",
            settings
                .touch_brightness
                .map(|value| Scalar::Integer(value.get())),
        ),
        (SAVER, "enabled", Some(Scalar::Bool(saver.enabled))),
        (
            SAVER,
            "timeout_minutes",
            Some(Scalar::Integer(i64::from(saver.timeout_minutes.minutes()))),
        ),
        (SAVER, "source", Some(Scalar::Str(saver.source.as_str()))),
        (
            SAVER,
            "source_id",
            text(saver.source_id.as_ref().map(ThemeToken::as_str)),
        ),
        (
            SAVER,
            "theme_id",
            text(saver.theme_id.as_ref().map(ThemeToken::as_str)),
        ),
        (
            SAVER,
            "asset_theme_id",
            text(saver.asset_theme_id.as_ref().map(ThemeToken::as_str)),
        ),
        (
            SAVER,
            "asset",
            text(saver.asset.as_ref().map(Asset::as_str)),
        ),
        (
            SAVER,
            "touch_asset",
            text(saver.touch_asset.as_ref().map(Asset::as_str)),
        ),
        (SAVER, "fit", saver.fit.map(|fit| Scalar::Str(fit.as_str()))),
        (
            SAVER,
            "background",
            Some(Scalar::String(saver.background.to_string())),
        ),
    ];
    members.extend(colour_trim_members(settings.colour_trim));
    members.extend(virtual_members(settings.virtual_surface.as_ref()));
    members
}

fn colour_trim_members(trim: Option<ColourTrim>) -> [Member<'static>; 4] {
    [
        (
            TRIM,
            "red",
            trim.map(|value| Scalar::Integer(value.red.get())),
        ),
        (
            TRIM,
            "green",
            trim.map(|value| Scalar::Integer(value.green.get())),
        ),
        (
            TRIM,
            "blue",
            trim.map(|value| Scalar::Integer(value.blue.get())),
        ),
        (
            TRIM,
            "gamma",
            trim.map(|value| Scalar::Integer(value.gamma.get())),
        ),
    ]
}

fn virtual_members(surface: Option<&VirtualSurface>) -> [Member<'_>; 9] {
    if let Some(surface) = surface {
        [
            (
                VIRTUAL_TABLE,
                "key_size",
                Some(Scalar::Integer(surface.key_size.get())),
            ),
            (
                VIRTUAL_TABLE,
                "opacity",
                Some(Scalar::Integer(surface.opacity.get())),
            ),
            (
                VIRTUAL_TABLE,
                "visible",
                Some(Scalar::Bool(surface.visible)),
            ),
            (
                VIRTUAL_TABLE,
                "placement",
                Some(Scalar::Str(surface.placement.as_str())),
            ),
            (
                VIRTUAL_TABLE,
                "edge",
                Some(Scalar::Str(surface.edge.as_str())),
            ),
            (
                VIRTUAL_TABLE,
                "monitor",
                Some(Scalar::Str(surface.monitor.as_str())),
            ),
            // Absent means empty, so a deck with no stored workspace keeps
            // the pre-round-9 canonical file.
            (
                VIRTUAL_TABLE,
                "workspace",
                (!surface.workspace.as_str().is_empty())
                    .then(|| Scalar::Str(surface.workspace.as_str())),
            ),
            (VIRTUAL_TABLE, "x", Some(Scalar::Integer(surface.x.get()))),
            (VIRTUAL_TABLE, "y", Some(Scalar::Integer(surface.y.get()))),
        ]
    } else {
        [
            (VIRTUAL_TABLE, "key_size", None),
            (VIRTUAL_TABLE, "opacity", None),
            (VIRTUAL_TABLE, "visible", None),
            (VIRTUAL_TABLE, "placement", None),
            (VIRTUAL_TABLE, "edge", None),
            (VIRTUAL_TABLE, "monitor", None),
            (VIRTUAL_TABLE, "workspace", None),
            (VIRTUAL_TABLE, "x", None),
            (VIRTUAL_TABLE, "y", None),
        ]
    }
}

fn text(value: Option<&str>) -> Option<Scalar<'_>> {
    value.map(Scalar::Str)
}

/// Sets or removes each member whose value changes; unchanged members
/// (absent ones included) are left exactly as they are. One exception: a
/// file still holding the retired `placement = "fill"` has its
/// effective placement and edge written by the first change to `[virtual]`,
/// since `fill` would otherwise keep overriding the stored edge on reload.
fn write_changes(
    doc: &mut TomlDocument,
    old: &DeviceSettings,
    new: &DeviceSettings,
) -> Result<(), TomlWriteError> {
    let remove_trim_table = old.colour_trim.is_some() && new.colour_trim.is_none();
    let remove_virtual_table = old.virtual_surface.is_some() && new.virtual_surface.is_none();
    let retired_fill = doc
        .root()
        .get_table(VIRTUAL)
        .ok()
        .flatten()
        .and_then(|table| table.get_str("placement").ok().flatten())
        == Some(RETIRED_FILL);
    let old_members = members(old);
    let new_members = members(new);
    let touches_virtual = !remove_virtual_table
        && old_members
            .iter()
            .zip(&new_members)
            .any(|((tables, _, before), (_, _, after))| {
                *tables == VIRTUAL_TABLE && before != after
            });
    if remove_virtual_table {
        doc.edit(|root| root.remove(VIRTUAL))?;
    }
    if remove_trim_table {
        doc.edit(|root| root.remove(COLOUR_TRIM))?;
    }
    for ((tables, key, before), (_, _, after)) in old_members.into_iter().zip(new_members) {
        if remove_trim_table && tables == TRIM {
            continue;
        }
        if remove_virtual_table && tables == VIRTUAL_TABLE {
            continue;
        }
        let retire = retired_fill
            && touches_virtual
            && tables == VIRTUAL_TABLE
            && matches!(key, "placement" | "edge");
        if before == after && !retire {
            continue;
        }
        match after {
            Some(value) => doc.set(tables, key, value.toml())?,
            None => doc.remove(tables, key)?,
        };
    }
    Ok(())
}

fn canonical(device_id: &Id, settings: &DeviceSettings) -> Result<TomlDocument, TomlWriteError> {
    let mut doc = TomlDocument::new(DEVICE_SETTINGS_MAX_BYTES);
    doc.set(ROOT, "device_id", TomlScalar::String(device_id.as_str()))?;
    for (tables, key, value) in members(settings) {
        if let Some(value) = value {
            doc.set(tables, key, value.toml())?;
        }
    }
    Ok(doc)
}

#[cfg(test)]
mod tests;
