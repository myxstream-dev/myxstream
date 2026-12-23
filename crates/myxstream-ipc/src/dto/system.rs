//! Core DTOs: the `system.*` built-ins, the topic allow-list contract and
//! the IPC counters of the shared diagnostics envelope.
//!
//! Requests refuse unknown members (`deny_unknown_fields`); replies ignore
//! them. Members are always present in replies.

use std::fmt;

use serde::de::{self, Deserializer, IgnoredAny, MapAccess, Visitor};
use serde::ser::{SerializeMap, Serializer};
use serde::{Deserialize, Serialize};

use crate::codec::reject;
use crate::error::Reason;
use crate::limits::Channel;
use crate::types::{BoundedVec, Count, FeatureToken, Text, TopicName, UniqueVec, ValueError};

/// The wire protocol generation every daemon answers in `system.hello`
/// A client that sees another value treats the daemon as
/// `DaemonUnavailable(Incompatible)`.
pub const PROTOCOL: u64 = 1;

/// The feature token of a daemon that serves `system.asciiFrames`.
pub const ASCII_FRAMES: &str = "asciiFrames";

/// Topics per `system.subscribe` or `system.unsubscribe` request, and the
/// largest allow-list a daemon may declare, so that a `SubscriptionSet`
/// never exceeds it either.
pub const MAX_TOPICS: usize = 64;

/// Feature tokens per `system.hello`.
pub const MAX_FEATURES: usize = 64;

/// Daemon-specific `limits` members beyond the two core ones.
/// audiod adds one today.
pub const MAX_EXTRA_LIMITS: usize = 16;

/// The class of a topic. Owned-connection notifications have no topic, so
/// they are not a class here.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TopicClass {
    /// Never dropped, carries `revision`, overflow closes the connection.
    Structural,
    /// Lossy, latest-wins per slot.
    Realtime,
}

/// One daemon's closed topic allow-list, implemented by a
/// fieldless enum in the daemon's DTO module. `system.subscribe` decodes
/// topic names against [`Topic::ALL`], so an unlisted name is
/// `-32602 unknown_value` at its index.
pub trait Topic: Copy + Eq + Ord + std::hash::Hash + fmt::Debug + Send + Sync + 'static {
    /// Every topic the daemon serves, at most [`MAX_TOPICS`]. A topic's
    /// position in this list is its index for the server's bit sets.
    const ALL: &'static [Self];

    /// The wire name: a valid [`TopicName`], unique in [`Topic::ALL`].
    fn name(self) -> &'static str;

    /// The topic's class, from the daemon doc's topic table.
    fn class(self) -> TopicClass;
}

/// One topic of a request, decoded against the daemon's allow-list.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Listed<T>(T);

impl<'de, T: Topic> Deserialize<'de> for Listed<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        T::ALL
            .iter()
            .copied()
            .find(|topic| topic.name() == name)
            .map(Self)
            .ok_or_else(|| reject(Reason::UnknownValue))
    }
}

impl<T: Topic> Serialize for Listed<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.0.name())
    }
}

/// `TopicsParams`: the params of `system.subscribe`
/// and `system.unsubscribe`. 0–64 unique topics from `T`'s allow-list.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    deny_unknown_fields,
    bound(deserialize = "T: Topic", serialize = "T: Topic")
)]
pub struct TopicsParams<T> {
    topics: UniqueVec<Listed<T>, 0, MAX_TOPICS>,
}

impl<T: Topic> TopicsParams<T> {
    /// The params for `topics`, if there are at most 64 and none repeats.
    ///
    /// # Errors
    ///
    /// Returns `too_many` or `duplicate`.
    pub fn new(topics: impl IntoIterator<Item = T>) -> Result<Self, ValueError> {
        let topics = UniqueVec::new(topics.into_iter().map(Listed).collect())?;
        Ok(Self { topics })
    }

    /// The topics, in request order.
    pub fn topics(&self) -> impl Iterator<Item = T> + '_ {
        self.topics.as_slice().iter().map(|listed| listed.0)
    }
}

/// `SubscriptionSet`: a connection's complete topic set, sorted
/// ascending by code point.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SubscriptionSet {
    topics: BoundedVec<TopicName, 0, MAX_TOPICS>,
}

impl SubscriptionSet {
    /// The set of `topics`, sorted by code point; repeats are removed.
    ///
    /// # Errors
    ///
    /// Returns `too_many` past 64 topics.
    pub fn new(topics: impl IntoIterator<Item = TopicName>) -> Result<Self, ValueError> {
        let mut topics: Vec<TopicName> = topics.into_iter().collect();
        // `str`'s `Ord` is byte order, which for UTF-8 is code-point order.
        topics.sort_unstable();
        topics.dedup();
        Ok(Self {
            topics: BoundedVec::new(topics)?,
        })
    }

    /// The topics, sorted.
    #[must_use]
    pub fn topics(&self) -> &[TopicName] {
        self.topics.as_slice()
    }
}

/// `Hello.appId`: which daemon answered.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub enum AppId {
    /// `app.myxstream.audio` (audiod).
    #[serde(rename = "app.myxstream.audio")]
    Audio,
    /// `app.myxstream.deck` (deckd).
    #[serde(rename = "app.myxstream.deck")]
    Deck,
}

/// `Limits`: the daemon's frame limits, then any members the daemon adds
/// (audiod: `maxLevelSelection`), in the order they were added. A client
/// reading a reply keeps unknown `Count` members as extras and ignores
/// anything else.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Limits {
    max_frame_bytes: Count,
    max_request_bytes: Count,
    extra: Vec<(String, Count)>,
}

const MAX_FRAME_BYTES: &str = "maxFrameBytes";
const MAX_REQUEST_BYTES: &str = "maxRequestBytes";

impl Limits {
    /// The core limits of `channel`, with no extra members.
    #[must_use]
    pub fn for_channel(channel: Channel) -> Self {
        Self {
            max_frame_bytes: frame_count(channel.max_frame_bytes().get()),
            max_request_bytes: frame_count(channel.max_request_bytes().get()),
            extra: Vec::new(),
        }
    }

    /// Adds the daemon-doc member `name` (lowerCamel, ≤ 64 bytes, not a core
    /// member, not already present; at most 16 extras).
    ///
    /// # Errors
    ///
    /// Returns `bad_format`, `duplicate` or `too_many`.
    pub fn with(mut self, name: &str, value: Count) -> Result<Self, ValueError> {
        let lower_camel = name.len() <= 64
            && name
                .bytes()
                .next()
                .is_some_and(|byte| byte.is_ascii_lowercase())
            && name.bytes().all(|byte| byte.is_ascii_alphanumeric());
        if !lower_camel {
            return Err(ValueError::new(Reason::BadFormat));
        }
        if name == MAX_FRAME_BYTES
            || name == MAX_REQUEST_BYTES
            || self.extra.iter().any(|(existing, _)| existing == name)
        {
            return Err(ValueError::new(Reason::Duplicate));
        }
        if self.extra.len() >= MAX_EXTRA_LIMITS {
            return Err(ValueError::new(Reason::TooMany));
        }
        self.extra.push((name.to_owned(), value));
        Ok(self)
    }

    /// `maxFrameBytes`: the reply and notification frame limit.
    #[must_use]
    pub const fn max_frame_bytes(&self) -> Count {
        self.max_frame_bytes
    }

    /// `maxRequestBytes`: the request frame limit.
    #[must_use]
    pub const fn max_request_bytes(&self) -> Count {
        self.max_request_bytes
    }

    /// A daemon-doc member, for example `maxLevelSelection`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<Count> {
        self.extra
            .iter()
            .find_map(|(key, value)| (key == name).then_some(*value))
    }
}

fn frame_count(bytes: usize) -> Count {
    // Frame limits are a few MiB, far below 2^53 − 1.
    u64::try_from(bytes)
        .ok()
        .and_then(Count::new)
        .unwrap_or(Count::MAX)
}

impl Serialize for Limits {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.extra.len().saturating_add(2)))?;
        map.serialize_entry(MAX_FRAME_BYTES, &self.max_frame_bytes)?;
        map.serialize_entry(MAX_REQUEST_BYTES, &self.max_request_bytes)?;
        for (name, value) in &self.extra {
            map.serialize_entry(name, value)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for Limits {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(LimitsVisitor)
    }
}

struct LimitsVisitor;

impl<'de> Visitor<'de> for LimitsVisitor {
    type Value = Limits;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a Limits object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Limits, A::Error> {
        let mut max_frame_bytes = None;
        let mut max_request_bytes = None;
        let mut extra = Vec::new();
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                MAX_FRAME_BYTES => max_frame_bytes = Some(map.next_value::<Count>()?),
                MAX_REQUEST_BYTES => max_request_bytes = Some(map.next_value::<Count>()?),
                _ => match map.next_value::<MaybeCount>()?.0 {
                    Some(value) if extra.len() < MAX_EXTRA_LIMITS => extra.push((key, value)),
                    _ => {}
                },
            }
        }
        Ok(Limits {
            max_frame_bytes: max_frame_bytes
                .ok_or_else(|| de::Error::missing_field(MAX_FRAME_BYTES))?,
            max_request_bytes: max_request_bytes
                .ok_or_else(|| de::Error::missing_field(MAX_REQUEST_BYTES))?,
            extra,
        })
    }
}

/// A reply member a client may not know: a `Count`, or anything else
/// (ignored).
struct MaybeCount(Option<Count>);

impl<'de> Deserialize<'de> for MaybeCount {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(MaybeCountVisitor)
    }
}

struct MaybeCountVisitor;

impl<'de> Visitor<'de> for MaybeCountVisitor {
    type Value = MaybeCount;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("any JSON value")
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<MaybeCount, E> {
        Ok(MaybeCount(Count::new(value)))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<MaybeCount, E> {
        Ok(MaybeCount(u64::try_from(value).ok().and_then(Count::new)))
    }

    fn visit_f64<E: de::Error>(self, _value: f64) -> Result<MaybeCount, E> {
        Ok(MaybeCount(None))
    }

    fn visit_bool<E: de::Error>(self, _value: bool) -> Result<MaybeCount, E> {
        Ok(MaybeCount(None))
    }

    fn visit_str<E: de::Error>(self, _value: &str) -> Result<MaybeCount, E> {
        Ok(MaybeCount(None))
    }

    fn visit_unit<E: de::Error>(self) -> Result<MaybeCount, E> {
        Ok(MaybeCount(None))
    }

    fn visit_none<E: de::Error>(self) -> Result<MaybeCount, E> {
        Ok(MaybeCount(None))
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, mut sequence: A) -> Result<MaybeCount, A::Error> {
        while sequence.next_element::<IgnoredAny>()?.is_some() {}
        Ok(MaybeCount(None))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<MaybeCount, A::Error> {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(MaybeCount(None))
    }
}

/// `Hello`, the result of `system.hello`. Every member is always
/// present.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hello {
    /// Which daemon answered.
    pub app_id: AppId,
    /// The product version (`SemVer`), informational only.
    pub version: Text<64>,
    /// The wire protocol generation; [`PROTOCOL`] for this build.
    pub protocol: Count,
    /// Optional behaviours the daemon supports.
    pub features: UniqueVec<FeatureToken, 0, MAX_FEATURES>,
    /// The daemon's frame limits and daemon-doc limits.
    pub limits: Limits,
}

/// What the client checks in `system.hello`: the protocol
/// generation.
impl crate::client::HelloReply for Hello {
    fn protocol(&self) -> u64 {
        self.protocol.get()
    }
}

/// `IpcCounters`: the server's per-daemon counters,
/// embedded as `ipc` in both daemons' `diagnostics.get` envelope. Every
/// member is a `Count`; none carries client data.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcCounters {
    /// Connections that passed admission and got a record.
    pub connections_accepted: Count,
    /// Connections closed because the peer uid differs.
    pub peer_refused: Count,
    /// Connections closed because 128 were open.
    pub connections_rejected: Count,
    /// Connection records open now.
    pub connections_open: Count,
    /// Connections closed after the client's EOF.
    pub closed_eof: Count,
    /// Connections closed by a notification backlog or the daemon-wide
    /// notification cap.
    pub closed_overflow: Count,
    /// Connections closed by the stall window or the incomplete-frame rule.
    pub closed_stall: Count,
    /// Connections closed after an oversized request frame.
    pub closed_oversize_frame: Count,
    /// Realtime frames dropped: replaced unsent, or refused by the slot caps
    /// or the realtime frame limit.
    pub realtime_dropped: Count,
    /// Replies replaced by `-32603` because they exceeded the limit.
    pub oversize_replies: Count,
    /// Notifications over their class limit or not encodable.
    pub oversize_notifications: Count,
    /// The largest unwritten outbound byte count seen on any connection.
    pub max_unwritten_bytes: Count,
}

#[cfg(test)]
mod tests;
