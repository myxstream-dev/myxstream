//! `ControlTarget` and `LevelSource`: objects whose `kind` member decides
//! which other members exist.
//!
//! Both decode through one visitor that reads members in input order.
//! Once `kind` has been read, a member that does not
//! belong to that kind is `unknown_member` at its own path; a missing member
//! is `missing` at its path when the object closes. A member that arrives
//! *before* `kind` and turns out not to belong to it can only be detected
//! when the object closes, so it is reported at the object's path. Product
//! encoders always write `kind` first.
//!
//! Requests refuse unknown members (`…Input` types and the request-only
//! [`OutputTarget`], [`RouteTarget`]); replies ignore them.

use std::fmt;

use serde::de::{self, DeserializeSeed, IgnoredAny, MapAccess, Visitor};
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::values::TargetId;
use crate::codec::reject;
use crate::error::Reason;

/// Bit masks naming the source kinds a [`SourceOf`] admits.
pub mod kinds {
    /// `input`.
    pub const INPUT: u8 = 1;
    /// `input_pre_fader`.
    pub const INPUT_PRE_FADER: u8 = 2;
    /// `output`.
    pub const OUTPUT: u8 = 4;
    /// `device`.
    pub const DEVICE: u8 = 8;
    /// `mix`.
    pub const MIX: u8 = 16;
    /// `effect`.
    pub const EFFECT: u8 = 32;
    /// Every kind.
    pub const ALL: u8 = 63;
}

/// Every `kind` value of either type.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Input,
    InputPreFader,
    Output,
    Device,
    Mix,
    Effect,
}

impl Kind {
    const ALL: [Self; 6] = [
        Self::Input,
        Self::InputPreFader,
        Self::Output,
        Self::Device,
        Self::Mix,
        Self::Effect,
    ];

    const fn token(self) -> &'static str {
        match self {
            Self::Input => "input",
            Self::InputPreFader => "input_pre_fader",
            Self::Output => "output",
            Self::Device => "device",
            Self::Mix => "mix",
            Self::Effect => "effect",
        }
    }

    const fn bit(self) -> u8 {
        match self {
            Self::Input => kinds::INPUT,
            Self::InputPreFader => kinds::INPUT_PRE_FADER,
            Self::Output => kinds::OUTPUT,
            Self::Device => kinds::DEVICE,
            Self::Mix => kinds::MIX,
            Self::Effect => kinds::EFFECT,
        }
    }

    const fn has(self, member: Member) -> bool {
        match member {
            Member::Channel => matches!(
                self,
                Self::Input | Self::InputPreFader | Self::Mix | Self::Effect
            ),
            Member::Mix => matches!(self, Self::Output | Self::Device | Self::Mix),
            Member::Effect => matches!(self, Self::Effect),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Member {
    Channel,
    Mix,
    Effect,
}

impl Member {
    const ALL: [Self; 3] = [Self::Channel, Self::Mix, Self::Effect];

    const fn name(self) -> &'static str {
        match self {
            Self::Channel => "channelId",
            Self::Mix => "mixId",
            Self::Effect => "effectId",
        }
    }
}

const FIELDS: &[&str] = &["kind", "channelId", "mixId", "effectId"];

/// The ids of a target object, by member.
#[derive(Default)]
struct Ids {
    channel: Option<TargetId>,
    mix: Option<TargetId>,
    effect: Option<TargetId>,
}

impl Ids {
    fn slot(&mut self, member: Member) -> &mut Option<TargetId> {
        match member {
            Member::Channel => &mut self.channel,
            Member::Mix => &mut self.mix,
            Member::Effect => &mut self.effect,
        }
    }
}

/// A decoded object before it becomes one of the public types: `ids` holds
/// exactly the members its `kind` has (the visitor checks this).
struct Raw {
    kind: Kind,
    ids: Ids,
}

impl Raw {
    /// The id of a member the kind requires.
    fn id(&mut self, member: Member) -> Result<TargetId, String> {
        self.ids
            .slot(member)
            .take()
            .ok_or_else(|| format!("{} is required", member.name()))
    }
}

enum Field {
    Kind,
    Id(Member),
    Ignored,
}

/// Reads one member name, refusing it when it cannot belong to the object.
struct FieldSeed {
    kind: Option<Kind>,
    strict: bool,
}

impl<'de> DeserializeSeed<'de> for FieldSeed {
    type Value = Field;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Field, D::Error> {
        deserializer.deserialize_identifier(self)
    }
}

impl Visitor<'_> for FieldSeed {
    type Value = Field;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a member name")
    }

    fn visit_str<E: de::Error>(self, name: &str) -> Result<Field, E> {
        if name == "kind" {
            return Ok(Field::Kind);
        }
        let member = Member::ALL.into_iter().find(|member| member.name() == name);
        let belongs = match (member, self.kind) {
            (Some(member), Some(kind)) => kind.has(member),
            (Some(_), None) => true,
            (None, _) => false,
        };
        match (member, belongs) {
            (Some(member), true) => Ok(Field::Id(member)),
            _ if self.strict => Err(de::Error::unknown_field(name, FIELDS)),
            _ => Ok(Field::Ignored),
        }
    }
}

/// Reads `kind`, refusing a value outside the admitted set.
struct KindSeed {
    allowed: u8,
}

impl<'de> DeserializeSeed<'de> for KindSeed {
    type Value = Kind;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Kind, D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl Visitor<'_> for KindSeed {
    type Value = Kind;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a string")
    }

    fn visit_str<E: de::Error>(self, token: &str) -> Result<Kind, E> {
        Kind::ALL
            .into_iter()
            .find(|kind| kind.token() == token && kind.bit() & self.allowed != 0)
            .ok_or_else(|| reject(Reason::UnknownValue))
    }
}

struct KindedVisitor {
    allowed: u8,
    strict: bool,
}

impl<'de> Visitor<'de> for KindedVisitor {
    type Value = Raw;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a target object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Raw, A::Error> {
        let mut kind = None;
        let mut ids = Ids::default();
        let seed = |kind| FieldSeed {
            kind,
            strict: self.strict,
        };
        while let Some(field) = map.next_key_seed(seed(kind))? {
            match field {
                Field::Kind => {
                    kind = Some(map.next_value_seed(KindSeed {
                        allowed: self.allowed,
                    })?);
                }
                Field::Id(member) => {
                    let id = map.next_value::<TargetId>()?;
                    *ids.slot(member) = Some(id);
                }
                Field::Ignored => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        let kind = kind.ok_or_else(|| de::Error::missing_field("kind"))?;
        for member in Member::ALL {
            let slot = ids.slot(member);
            match (slot.is_some(), kind.has(member)) {
                (false, true) => return Err(de::Error::missing_field(member.name())),
                (true, false) if self.strict => return Err(reject(Reason::UnknownMember)),
                (true, false) => *slot = None,
                _ => {}
            }
        }
        Ok(Raw { kind, ids })
    }
}

fn decode<'de, D: Deserializer<'de>>(
    deserializer: D,
    name: &'static str,
    allowed: u8,
    strict: bool,
) -> Result<Raw, D::Error> {
    deserializer.deserialize_struct(name, FIELDS, KindedVisitor { allowed, strict })
}

/// Writes `{kind, <members in table order>}`.
fn encode<S: Serializer>(
    serializer: S,
    name: &'static str,
    kind: Kind,
    members: &[(&'static str, &TargetId)],
) -> Result<S::Ok, S::Error> {
    let mut object = serializer.serialize_struct(name, members.len().saturating_add(1))?;
    object.serialize_field("kind", kind.token())?;
    for (member, id) in members {
        object.serialize_field(member, id)?;
    }
    object.end()
}

/// `ControlTarget`: the `target` value type of action settings. Decodes as a
/// reply member (unknown members ignored); requests use [`ControlTargetInput`].
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ControlTarget {
    /// `{kind: "input", channelId}`: an Input Channel.
    Input {
        /// The Input Channel.
        channel_id: TargetId,
    },
    /// `{kind: "output", mixId}`: an Output Channel.
    Output {
        /// The Output Channel.
        mix_id: TargetId,
    },
    /// `{kind: "mix", channelId, mixId}`: a Mix Channel (route).
    Mix {
        /// The route's Input Channel.
        channel_id: TargetId,
        /// The route's Output Channel.
        mix_id: TargetId,
    },
}

const CONTROL_KINDS: u8 = kinds::INPUT | kinds::OUTPUT | kinds::MIX;

impl ControlTarget {
    fn from_raw(mut raw: Raw) -> Result<Self, String> {
        Ok(match raw.kind {
            Kind::Input => Self::Input {
                channel_id: raw.id(Member::Channel)?,
            },
            Kind::Output => Self::Output {
                mix_id: raw.id(Member::Mix)?,
            },
            Kind::Mix => Self::Mix {
                channel_id: raw.id(Member::Channel)?,
                mix_id: raw.id(Member::Mix)?,
            },
            other => return Err(format!("{} is not a control kind", other.token())),
        })
    }

    fn decode<'de, D: Deserializer<'de>>(deserializer: D, strict: bool) -> Result<Self, D::Error> {
        let raw = decode(deserializer, "ControlTarget", CONTROL_KINDS, strict)?;
        Self::from_raw(raw).map_err(de::Error::custom)
    }
}

impl Serialize for ControlTarget {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Input { channel_id } => encode(
                serializer,
                "ControlTarget",
                Kind::Input,
                &[("channelId", channel_id)],
            ),
            Self::Output { mix_id } => encode(
                serializer,
                "ControlTarget",
                Kind::Output,
                &[("mixId", mix_id)],
            ),
            Self::Mix { channel_id, mix_id } => encode(
                serializer,
                "ControlTarget",
                Kind::Mix,
                &[("channelId", channel_id), ("mixId", mix_id)],
            ),
        }
    }
}

impl<'de> Deserialize<'de> for ControlTarget {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::decode(deserializer, false)
    }
}

/// A request `ControlTarget`: unknown members are refused.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct ControlTargetInput(pub ControlTarget);

impl<'de> Deserialize<'de> for ControlTargetInput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        ControlTarget::decode(deserializer, true).map(Self)
    }
}

/// A request target that must be `{kind: "output", mixId}`
/// (reserved for output-only operations); another kind is `unknown_value` at
/// `/target/kind`.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct OutputTarget {
    /// The Output Channel.
    pub mix_id: TargetId,
}

impl Serialize for OutputTarget {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        encode(
            serializer,
            "OutputTarget",
            Kind::Output,
            &[("mixId", &self.mix_id)],
        )
    }
}

impl<'de> Deserialize<'de> for OutputTarget {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut raw = decode(deserializer, "OutputTarget", kinds::OUTPUT, true)?;
        let mix_id = raw.id(Member::Mix).map_err(de::Error::custom)?;
        Ok(Self { mix_id })
    }
}

impl From<OutputTarget> for ControlTarget {
    fn from(target: OutputTarget) -> Self {
        Self::Output {
            mix_id: target.mix_id,
        }
    }
}

/// A request target that must be `{kind: "mix", channelId, mixId}`
/// (`control.toggleRoute`); another kind is `unknown_value` at
/// `/target/kind`.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct RouteTarget {
    /// The route's Input Channel.
    pub channel_id: TargetId,
    /// The route's Output Channel.
    pub mix_id: TargetId,
}

impl Serialize for RouteTarget {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        encode(
            serializer,
            "RouteTarget",
            Kind::Mix,
            &[("channelId", &self.channel_id), ("mixId", &self.mix_id)],
        )
    }
}

impl<'de> Deserialize<'de> for RouteTarget {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut raw = decode(deserializer, "RouteTarget", kinds::MIX, true)?;
        let channel_id = raw.id(Member::Channel).map_err(de::Error::custom)?;
        let mix_id = raw.id(Member::Mix).map_err(de::Error::custom)?;
        Ok(Self { channel_id, mix_id })
    }
}

impl From<RouteTarget> for ControlTarget {
    fn from(target: RouteTarget) -> Self {
        Self::Mix {
            channel_id: target.channel_id,
            mix_id: target.mix_id,
        }
    }
}

/// `LevelSource`: a typed meter source. Decodes any
/// kind as a reply member; [`SourceOf`] narrows the kinds.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum LevelSource {
    /// After effects and the channel fader (`myxstream_strip_<ch>`).
    Input {
        /// The Input Channel.
        channel_id: TargetId,
    },
    /// After effects and mute, before the fader (`myxstream_pre_<ch>`).
    InputPreFader {
        /// The Input Channel.
        channel_id: TargetId,
    },
    /// After the master stage, before any device (`myxstream_virt_<mix>`).
    Output {
        /// The Output Channel.
        mix_id: TargetId,
    },
    /// The attached sink's monitor, before device volume.
    Device {
        /// The Output Channel.
        mix_id: TargetId,
    },
    /// Measured on the route's send stream.
    Mix {
        /// The route's Input Channel.
        channel_id: TargetId,
        /// The route's Output Channel.
        mix_id: TargetId,
    },
    /// Gain-reduction telemetry of a compressor or de-esser.
    Effect {
        /// The Input Channel.
        channel_id: TargetId,
        /// The effect.
        effect_id: TargetId,
    },
}

impl LevelSource {
    const fn kind(&self) -> Kind {
        match self {
            Self::Input { .. } => Kind::Input,
            Self::InputPreFader { .. } => Kind::InputPreFader,
            Self::Output { .. } => Kind::Output,
            Self::Device { .. } => Kind::Device,
            Self::Mix { .. } => Kind::Mix,
            Self::Effect { .. } => Kind::Effect,
        }
    }

    /// Whether the source is of a kind in the [`kinds`] mask.
    #[must_use]
    pub const fn is_in(&self, mask: u8) -> bool {
        self.kind().bit() & mask != 0
    }

    fn from_raw(mut raw: Raw) -> Result<Self, String> {
        Ok(match raw.kind {
            Kind::Input => Self::Input {
                channel_id: raw.id(Member::Channel)?,
            },
            Kind::InputPreFader => Self::InputPreFader {
                channel_id: raw.id(Member::Channel)?,
            },
            Kind::Output => Self::Output {
                mix_id: raw.id(Member::Mix)?,
            },
            Kind::Device => Self::Device {
                mix_id: raw.id(Member::Mix)?,
            },
            Kind::Mix => Self::Mix {
                channel_id: raw.id(Member::Channel)?,
                mix_id: raw.id(Member::Mix)?,
            },
            Kind::Effect => Self::Effect {
                channel_id: raw.id(Member::Channel)?,
                effect_id: raw.id(Member::Effect)?,
            },
        })
    }

    fn decode<'de, D: Deserializer<'de>>(
        deserializer: D,
        allowed: u8,
        strict: bool,
    ) -> Result<Self, D::Error> {
        let raw = decode(deserializer, "LevelSource", allowed, strict)?;
        Self::from_raw(raw).map_err(de::Error::custom)
    }
}

impl Serialize for LevelSource {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let kind = self.kind();
        match self {
            Self::Input { channel_id } | Self::InputPreFader { channel_id } => encode(
                serializer,
                "LevelSource",
                kind,
                &[("channelId", channel_id)],
            ),
            Self::Output { mix_id } | Self::Device { mix_id } => {
                encode(serializer, "LevelSource", kind, &[("mixId", mix_id)])
            }
            Self::Mix { channel_id, mix_id } => encode(
                serializer,
                "LevelSource",
                kind,
                &[("channelId", channel_id), ("mixId", mix_id)],
            ),
            Self::Effect {
                channel_id,
                effect_id,
            } => encode(
                serializer,
                "LevelSource",
                kind,
                &[("channelId", channel_id), ("effectId", effect_id)],
            ),
        }
    }
}

impl<'de> Deserialize<'de> for LevelSource {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::decode(deserializer, kinds::ALL, false)
    }
}

/// A [`LevelSource`] restricted to the kinds in `KINDS` (a [`kinds`] mask).
/// A kind outside the mask is `unknown_value` at `kind`. `STRICT` refuses
/// unknown members (requests).
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SourceOf<const KINDS: u8, const STRICT: bool>(LevelSource);

impl<const KINDS: u8, const STRICT: bool> SourceOf<KINDS, STRICT> {
    /// The source, if its kind is admitted.
    #[must_use]
    pub fn new(source: LevelSource) -> Option<Self> {
        if source.is_in(KINDS) {
            Some(Self(source))
        } else {
            None
        }
    }

    /// The source.
    #[must_use]
    pub const fn get(&self) -> &LevelSource {
        &self.0
    }

    /// The source, by value.
    #[must_use]
    pub fn into_inner(self) -> LevelSource {
        self.0
    }
}

impl<const KINDS: u8, const STRICT: bool> Serialize for SourceOf<KINDS, STRICT> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de, const KINDS: u8, const STRICT: bool> Deserialize<'de> for SourceOf<KINDS, STRICT> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        LevelSource::decode(deserializer, KINDS, STRICT).map(Self)
    }
}

/// A `meter.select` / `meter.selected` source: `input`, `output` or `mix`.
pub type SelectableSource = SourceOf<{ kinds::INPUT | kinds::OUTPUT | kinds::MIX }, false>;
/// A `meter.select` request source: as [`SelectableSource`], unknown members
/// refused.
pub type SelectableSourceInput = SourceOf<{ kinds::INPUT | kinds::OUTPUT | kinds::MIX }, true>;
/// A `meter.levels` source: `input`, `output`, `device` or `mix`.
pub type BarSource = SourceOf<{ kinds::INPUT | kinds::OUTPUT | kinds::DEVICE | kinds::MIX }, false>;
