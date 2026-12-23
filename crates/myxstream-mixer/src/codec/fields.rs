//! Member names and closed vocabularies of `mixer.toml` and
//! `mixer-profiles.toml`.

pub(super) const SCHEMA_VERSION: &str = "schema_version";

pub(super) const CHANNELS: &str = "channels";
pub(super) const MIXES: &str = "mixes";
pub(super) const ROUTES: &str = "routes";

pub(super) const ID: &str = "id";
pub(super) const NAME: &str = "name";
pub(super) const ICON: &str = "icon";
pub(super) const COLOUR: &str = "colour";
pub(super) const PINS: &str = "pins";
pub(super) const SOURCE_NODE: &str = "source_node";
pub(super) const VOLUME: &str = "volume";
pub(super) const BOOST_DB: &str = "boost_db";
pub(super) const MUTED: &str = "muted";
pub(super) const EFFECTS: &str = "effects";

pub(super) const KIND: &str = "kind";
pub(super) const ENABLED: &str = "enabled";
pub(super) const PARAMETERS: &str = "parameters";

pub(super) const MONITORED: &str = "monitored";
pub(super) const DESIRED_OUTPUT: &str = "desired_output";
pub(super) const OUTPUT_VOLUME: &str = "output_volume";
pub(super) const OUTPUT_DELAY_MS: &str = "output_delay_ms";
pub(super) const VIRTUAL_NAME: &str = "virtual_name";
pub(super) const LIMITER: &str = "limiter";
pub(super) const LOUDNESS: &str = "loudness";

pub(super) const CEILING_DBTP: &str = "ceiling_dbtp";
pub(super) const RELEASE_MS: &str = "release_ms";
pub(super) const TRUE_PEAK: &str = "true_peak";
pub(super) const TARGET_LUFS: &str = "target_lufs";
pub(super) const MODE: &str = "mode";

pub(super) const CHANNEL_ID: &str = "channel_id";
pub(super) const MIX_ID: &str = "mix_id";
pub(super) const BALANCE: &str = "balance";
pub(super) const SEND_POINT: &str = "send_point";
pub(super) const DUCKING: &str = "ducking";

pub(super) const TRIGGER_CHANNEL_ID: &str = "trigger_channel_id";
pub(super) const THRESHOLD_DBFS: &str = "threshold_dbfs";
pub(super) const ATTENUATION_DB: &str = "attenuation_db";
pub(super) const ATTACK_MS: &str = "attack_ms";
pub(super) const HOLD_MS: &str = "hold_ms";

pub(super) const ACTIVE_PROFILE_ID: &str = "active_profile_id";
pub(super) const PROFILES: &str = "profiles";
pub(super) const CREATED_AT: &str = "created_at";
pub(super) const SAVED_AT: &str = "saved_at";
pub(super) const SNAPSHOT: &str = "snapshot";

/// The complete known member set of each record; every other member is an
/// unknown member, retained and counted.
pub(super) const MIXER_ROOT_KEYS: &[&str] = &[SCHEMA_VERSION, CHANNELS, MIXES, ROUTES];
pub(super) const SNAPSHOT_KEYS: &[&str] = &[CHANNELS, MIXES, ROUTES];
pub(super) const CHANNEL_KEYS: &[&str] = &[
    ID,
    NAME,
    ICON,
    COLOUR,
    PINS,
    SOURCE_NODE,
    VOLUME,
    BOOST_DB,
    MUTED,
    EFFECTS,
];
pub(super) const EFFECT_KEYS: &[&str] = &[ID, KIND, ENABLED, PARAMETERS];
pub(super) const MIX_KEYS: &[&str] = &[
    ID,
    NAME,
    ICON,
    COLOUR,
    VOLUME,
    MUTED,
    MONITORED,
    DESIRED_OUTPUT,
    OUTPUT_VOLUME,
    OUTPUT_DELAY_MS,
    VIRTUAL_NAME,
    LIMITER,
    LOUDNESS,
];
pub(super) const LIMITER_KEYS: &[&str] = &[CEILING_DBTP, RELEASE_MS, TRUE_PEAK, ENABLED];
pub(super) const LOUDNESS_KEYS: &[&str] = &[TARGET_LUFS, MODE];
pub(super) const ROUTE_KEYS: &[&str] = &[
    CHANNEL_ID, MIX_ID, VOLUME, MUTED, BALANCE, SEND_POINT, DUCKING,
];
pub(super) const DUCKING_KEYS: &[&str] = &[
    TRIGGER_CHANNEL_ID,
    ENABLED,
    THRESHOLD_DBFS,
    ATTENUATION_DB,
    ATTACK_MS,
    HOLD_MS,
    RELEASE_MS,
];
pub(super) const PROFILES_ROOT_KEYS: &[&str] = &[SCHEMA_VERSION, ACTIVE_PROFILE_ID, PROFILES];
pub(super) const PROFILE_KEYS: &[&str] = &[ID, NAME, CREATED_AT, SAVED_AT, SNAPSHOT];

/// Absent-key defaults that differ from the operations' defaults:
/// files default to `general` / `speaker`, `channel.add` and
/// `mix.create` to `letter`.
pub(super) const DEFAULT_CHANNEL_ICON: &str = "general";
pub(super) const DEFAULT_MIX_ICON: &str = "speaker";

/// The `virtual_name` default for a mix named `name`.
pub(super) use crate::model::default_virtual_name;
