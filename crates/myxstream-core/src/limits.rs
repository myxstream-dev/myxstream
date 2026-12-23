//! Shared, externally visible admission and projection limits.

/// Maximum number of input channels in an audio model.
pub const MAX_INPUT_CHANNELS: usize = 16;
/// Maximum number of output channels in an audio model.
pub const MAX_OUTPUT_CHANNELS: usize = 16;
/// Maximum number of active routing cells in an audio model.
pub const MAX_MIX_CHANNELS: usize = 64;
/// Maximum audio identifier length in Unicode scalar values.
pub const MAX_ID_LENGTH: usize = 64;
/// Maximum width or height of an imported deck image.
pub const MAX_DIMENSION: u32 = 4_096;
/// Maximum decoded pixel count of an imported deck image.
pub const MAX_DECODED_PIXELS: u64 = 8_000_000;
/// Maximum encoded size accepted by the asset-import client projection.
pub const MAX_ASSET_BYTES: usize = 8 * 1_024 * 1_024;
/// Below this touch light brightness, in percent, a deck's touch lights
/// are off: deckd's cut-off and the GUI's "Off" readout and help text read this one number.
pub const TOUCH_BRIGHTNESS_FLOOR: i64 = 5;
/// Lowest per-channel deck display gain, in percent.
pub const COLOUR_GAIN_MIN: i64 = 20;
/// Maximum effects in one input-channel chain.
pub const MAX_EFFECTS_PER_CHANNEL: usize = 8;
/// The maximum Mix Channel send fader position: unity, or 100%.
pub const SEND_LEVEL_MAX: f64 = 1.0;
/// Version of the diagnostics envelope shared by both daemons.
pub const DIAGNOSTICS_SCHEMA_VERSION: u32 = 1;
/// Maximum icon-pack rows returned by a daemon.
pub const MAX_ICON_PACKS: usize = 514;
/// Maximum icons in one icon pack.
pub const MAX_PACK_ICONS: usize = 512;
/// Upper bound of the consecutive safe integer range for binary64.
pub const MAX_SAFE_BINARY64_INTEGER: u64 = (1_u64 << 53) - 1;
