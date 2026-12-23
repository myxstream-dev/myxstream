//! Namespace `channel`: Input Channels.

use serde::{Deserialize, Serialize};

use super::method;
use super::model::{Channel, Channels};
use super::values::{
    AnyMember, AtLeastOne, BoostDb, ChannelIcon, NodeText, PinsInput, Swatch, Trimmed, Unit,
};
use crate::types::{AudioId, Name, Revision, non_null};

method!(
    /// `channel.list`.
    List,
    "channel.list",
    NoParams,
    ListResult
);
method!(
    /// `channel.add`.
    Add,
    "channel.add",
    AddParams,
    ChannelResult
);
method!(
    /// `channel.update`.
    Update,
    "channel.update",
    AtLeastOne<UpdateParams>,
    ChannelResult
);
method!(
    /// `channel.remove`.
    Remove,
    "channel.remove",
    RemoveParams,
    RemovedResult
);

/// `channel.list` result.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ListResult {
    /// The revision the list reflects.
    pub revision: Revision,
    /// Input Channels, in display order.
    pub channels: Channels,
}

/// `channel.add` params.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AddParams {
    /// The new channel's id.
    pub id: AudioId,
    /// Its name (trimmed on admission).
    pub name: Trimmed<Name>,
    /// Its icon; absent means `letter`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub icon: Option<ChannelIcon>,
    /// Pinned application keys (at most 61,440 encoded bytes); absent
    /// means `[]`.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub pins: Option<PinsInput>,
}

/// The `{revision, channel}` result of `channel.add` and `channel.update`
/// (also the `channel.changed` params).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ChannelResult {
    /// The commit's revision.
    pub revision: Revision,
    /// The channel after the change.
    pub channel: Channel,
}

/// `channel.update` params: `id` and at least one other member (decoded as
/// [`AtLeastOne<UpdateParams>`]; `{id}` alone is `-32602 too_few` at the
/// params object).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateParams {
    /// The channel.
    pub id: AudioId,
    /// A new name (trimmed on admission).
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<Trimmed<Name>>,
    /// A new icon.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub icon: Option<ChannelIcon>,
    /// A new colour.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub colour: Option<Swatch>,
    /// A new fader position.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub volume: Option<Unit>,
    /// A new boost, dB.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub boost_db: Option<BoostDb>,
    /// A new mute.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub muted: Option<bool>,
    /// A new capture source (`""` clears).
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub source_node: Option<NodeText>,
    /// A replacement pin list (at most 61,440 encoded bytes).
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub pins: Option<PinsInput>,
}

impl AnyMember for UpdateParams {
    fn has_any(&self) -> bool {
        self.name.is_some()
            || self.icon.is_some()
            || self.colour.is_some()
            || self.volume.is_some()
            || self.boost_db.is_some()
            || self.muted.is_some()
            || self.source_node.is_some()
            || self.pins.is_some()
    }
}

/// `channel.remove` params (also `mix.remove` and `profile.remove`).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RemoveParams {
    /// The item.
    pub id: AudioId,
    /// The revision of the previewed read. A conflict occurs only if the item changed
    /// after it.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_revision: Option<Revision>,
}

/// `{revision, id}`: the `channel.remove` and `mix.remove` result (also the
/// `channel.removed` and `mix.removed` params).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RemovedResult {
    /// The commit's revision.
    pub revision: Revision,
    /// The removed item.
    pub id: AudioId,
}
