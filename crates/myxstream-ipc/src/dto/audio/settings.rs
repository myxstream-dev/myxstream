//! Namespace `settings`: app-wide audio and bar settings.

use serde::{Deserialize, Serialize};

use super::method;
use super::model::{HiddenDeviceNames, Settings};
use super::values::{AnyMember, AtLeastOne};
use crate::types::{Revision, non_null};

method!(
    /// `settings.get`.
    Get,
    "settings.get",
    NoParams,
    SettingsResult
);
method!(
    /// `settings.update`.
    Update,
    "settings.update",
    AtLeastOne<UpdateParams>,
    SettingsResult
);

/// The `{revision, settings}` result (also the `settings.changed` params).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SettingsResult {
    /// The revision.
    pub revision: Revision,
    /// All seven settings.
    pub settings: Settings,
}

/// `settings.update.audio`: at least one member.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AudioPatch {
    /// `audio.followDefaultOutput`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub follow_default_output: Option<bool>,
    /// `audio.pausePlaybackOnDeviceRemoval`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub pause_playback_on_device_removal: Option<bool>,
    /// `audio.deviceVolumeKeys`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub device_volume_keys: Option<bool>,
    /// `audio.hiddenDevices`: the complete replacement list.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub hidden_devices: Option<HiddenDeviceNames>,
}

impl AnyMember for AudioPatch {
    fn has_any(&self) -> bool {
        self.follow_default_output.is_some()
            || self.pause_playback_on_device_removal.is_some()
            || self.device_volume_keys.is_some()
            || self.hidden_devices.is_some()
    }
}

/// `settings.update.bar`: at least one member.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BarPatch {
    /// `bar.showIcon`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub show_icon: Option<bool>,
    /// `bar.showMixName`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub show_mix_name: Option<bool>,
    /// `bar.showLevelMeter`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub show_level_meter: Option<bool>,
}

impl AnyMember for BarPatch {
    fn has_any(&self) -> bool {
        self.show_icon.is_some() || self.show_mix_name.is_some() || self.show_level_meter.is_some()
    }
}

/// `settings.update` params: at least one group; an empty object at either
/// level is `-32602 too_few` at that object.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateParams {
    /// Audio settings to change.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub audio: Option<AtLeastOne<AudioPatch>>,
    /// Bar settings to change.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub bar: Option<AtLeastOne<BarPatch>>,
}

impl AnyMember for UpdateParams {
    fn has_any(&self) -> bool {
        self.audio.is_some() || self.bar.is_some()
    }
}
