//! Effects and effect chains.
//!
//! `parameters` is exactly the kind's parameter set of the parameter table,
//! with its bounds and discrete sets; each is a finite number. Because the
//! set depends on `kind`, an effect decodes through a visitor: once `kind`
//! has been read, a parameter outside the kind's set is `unknown_member` and
//! a value outside its bounds is `out_of_range`, each at its own path. A name
//! that belongs to no kind is refused at its path even before `kind` is
//! known; anything else that can only be decided once a late `kind` arrives
//! is reported at the effect's path. Product encoders write `kind` before
//! `parameters`. The daemon refuses a gate whose close threshold is above
//! its open threshold after decoding.

use std::fmt;
use std::marker::PhantomData;

use serde::de::{self, DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::ser::{SerializeMap, SerializeStruct};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::codec::{reject, reject_item};
use crate::error::Reason;
use crate::types::{AudioId, Revision, ValueError, non_null};

/// An effect kind. At most one per chain.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectKind {
    /// `equalizer`.
    Equalizer,
    /// `high_pass`.
    HighPass,
    /// `low_pass`.
    LowPass,
    /// `noise_gate`.
    NoiseGate,
    /// `compressor`.
    Compressor,
    /// `de_esser`.
    DeEsser,
}

/// One row of the parameter table.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParameterSpec {
    /// The parameter name (the behaviour API's spelling).
    pub name: &'static str,
    /// The smallest admitted value.
    pub min: f64,
    /// The largest admitted value.
    pub max: f64,
    /// The value an absent request parameter takes.
    pub default: f64,
    /// The admitted values, when the parameter is discrete.
    pub discrete: &'static [f64],
}

const fn range(name: &'static str, min: f64, max: f64, default: f64) -> ParameterSpec {
    ParameterSpec {
        name,
        min,
        max,
        default,
        discrete: &[],
    }
}

const fn set(name: &'static str, values: &'static [f64], default: f64) -> ParameterSpec {
    let (min, max) = match values {
        [first, .., last] => (*first, *last),
        [only] => (*only, *only),
        [] => (0.0, 0.0),
    };
    ParameterSpec {
        name,
        min,
        max,
        default,
        discrete: values,
    }
}

const EQ_TYPES: &[f64] = &[0.0, 1.0, 2.0, 3.0, 4.0];
const BAND_COUNTS: &[f64] = &[3.0, 4.0, 5.0, 6.0];
const SLOPES: &[f64] = &[6.0, 12.0, 24.0];

const EQUALIZER: &[ParameterSpec] = &[
    range("lowFreqHz", 40.0, 400.0, 120.0),
    range("lowGainDb", -18.0, 18.0, 0.0),
    range("lowQ", 0.1, 10.0, 0.707),
    range("midFreqHz", 200.0, 8000.0, 1000.0),
    range("midGainDb", -18.0, 18.0, 0.0),
    range("midQ", 0.1, 10.0, 1.0),
    range("highFreqHz", 2000.0, 16000.0, 8000.0),
    range("highGainDb", -18.0, 18.0, 0.0),
    range("highQ", 0.1, 10.0, 0.707),
    set("lowType", EQ_TYPES, 0.0),
    set("midType", EQ_TYPES, 1.0),
    set("highType", EQ_TYPES, 2.0),
    set("bandCount", BAND_COUNTS, 3.0),
    range("band4FreqHz", 20.0, 20000.0, 400.0),
    range("band4GainDb", -18.0, 18.0, 0.0),
    range("band4Q", 0.1, 10.0, 1.0),
    set("band4Type", EQ_TYPES, 1.0),
    range("band5FreqHz", 20.0, 20000.0, 2500.0),
    range("band5GainDb", -18.0, 18.0, 0.0),
    range("band5Q", 0.1, 10.0, 1.0),
    set("band5Type", EQ_TYPES, 1.0),
    range("band6FreqHz", 20.0, 20000.0, 12000.0),
    range("band6GainDb", -18.0, 18.0, 0.0),
    range("band6Q", 0.1, 10.0, 1.0),
    set("band6Type", EQ_TYPES, 1.0),
];
const HIGH_PASS: &[ParameterSpec] = &[
    range("frequencyHz", 20.0, 1000.0, 80.0),
    range("q", 0.1, 10.0, 0.707),
    set("slopeDbOct", SLOPES, 12.0),
];
const LOW_PASS: &[ParameterSpec] = &[
    range("frequencyHz", 1000.0, 20000.0, 16000.0),
    range("q", 0.1, 10.0, 0.707),
    set("slopeDbOct", SLOPES, 12.0),
];
const NOISE_GATE: &[ParameterSpec] = &[
    range("openThresholdDbfs", -80.0, 0.0, -60.0),
    range("closeThresholdDbfs", -80.0, 0.0, -66.0),
    range("attackMs", 1.0, 1000.0, 10.0),
    range("holdMs", 0.0, 5000.0, 100.0),
    range("releaseMs", 10.0, 5000.0, 250.0),
];
const COMPRESSOR: &[ParameterSpec] = &[
    range("thresholdDbfs", -60.0, 0.0, -18.0),
    range("ratio", 1.0, 20.0, 4.0),
    range("kneeDb", 0.0, 24.0, 6.0),
    range("attackMs", 0.1, 200.0, 15.0),
    range("releaseMs", 5.0, 2000.0, 120.0),
    range("makeupDb", 0.0, 24.0, 0.0),
];
const DE_ESSER: &[ParameterSpec] = &[
    range("splitHz", 500.0, 4000.0, 1500.0),
    range("focusHz", 1000.0, 10000.0, 4000.0),
    range("thresholdDbfs", -60.0, 0.0, -12.0),
    range("ratio", 1.0, 20.0, 4.0),
    range("attackMs", 0.0, 200.0, 10.0),
    range("releaseMs", 0.0, 400.0, 30.0),
];

impl EffectKind {
    /// Every kind, in table order.
    pub const ALL: [Self; 6] = [
        Self::Equalizer,
        Self::HighPass,
        Self::LowPass,
        Self::NoiseGate,
        Self::Compressor,
        Self::DeEsser,
    ];

    /// The kind's parameters in table order.
    #[must_use]
    pub const fn parameters(self) -> &'static [ParameterSpec] {
        match self {
            Self::Equalizer => EQUALIZER,
            Self::HighPass => HIGH_PASS,
            Self::LowPass => LOW_PASS,
            Self::NoiseGate => NOISE_GATE,
            Self::Compressor => COMPRESSOR,
            Self::DeEsser => DE_ESSER,
        }
    }

    fn spec(self, name: &str) -> Option<(usize, &'static ParameterSpec)> {
        self.parameters()
            .iter()
            .enumerate()
            .find(|(_, spec)| spec.name == name)
    }
}

/// Whether some kind has a parameter called `name`.
fn is_any_parameter(name: &str) -> Option<&'static str> {
    EffectKind::ALL
        .iter()
        .flat_map(|kind| kind.parameters())
        .find(|spec| spec.name == name)
        .map(|spec| spec.name)
}

impl ParameterSpec {
    /// Whether `value` is admitted.
    #[must_use]
    pub fn admits(&self, value: f64) -> bool {
        let in_range = value.is_finite() && self.min <= value && value <= self.max;
        // Exact: a discrete value is one of the listed numbers, never a
        // nearby float.
        let in_set = self.discrete.is_empty() || self.discrete.contains(&value);
        in_range && in_set
    }

    /// The canonical form of an admitted `value`: a discrete parameter's
    /// `-0.0` is `0.0`, so it re-encodes as the listed value.
    #[must_use]
    pub fn canonical(&self, value: f64) -> f64 {
        let negative_zero = value.to_bits() == (-0.0_f64).to_bits();
        if negative_zero && !self.discrete.is_empty() {
            0.0
        } else {
            value
        }
    }
}

/// An effect's `parameters` object: values for some or all of its kind's
/// parameters, kept in table order.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectParameters {
    kind: EffectKind,
    /// (table index, value), sorted by index, no index twice.
    values: Vec<(usize, f64)>,
}

impl EffectParameters {
    /// Every parameter of `kind` at its default.
    #[must_use]
    pub fn defaults(kind: EffectKind) -> Self {
        let values = kind
            .parameters()
            .iter()
            .enumerate()
            .map(|(index, spec)| (index, spec.default))
            .collect();
        Self { kind, values }
    }

    /// The given parameters of `kind`.
    ///
    /// # Errors
    ///
    /// Returns `unknown_member` for a name outside the kind, `out_of_range`
    /// for a value outside its bounds or discrete set, `duplicate` for a
    /// name given twice.
    pub fn new<'a>(
        kind: EffectKind,
        values: impl IntoIterator<Item = (&'a str, f64)>,
    ) -> Result<Self, ValueError> {
        let mut parameters = Self {
            kind,
            values: Vec::new(),
        };
        for (name, value) in values {
            let (index, spec) = kind
                .spec(name)
                .ok_or(ValueError::new(Reason::UnknownMember))?;
            if !spec.admits(value) {
                return Err(ValueError::new(Reason::OutOfRange));
            }
            parameters.insert(index, spec.canonical(value))?;
        }
        Ok(parameters)
    }

    fn insert(&mut self, index: usize, value: f64) -> Result<(), ValueError> {
        match self.values.binary_search_by_key(&index, |(slot, _)| *slot) {
            Ok(_) => Err(ValueError::new(Reason::Duplicate)),
            Err(position) => {
                self.values.insert(position, (index, value));
                Ok(())
            }
        }
    }

    /// The kind whose parameters these are.
    #[must_use]
    pub const fn kind(&self) -> EffectKind {
        self.kind
    }

    /// Whether every parameter of the kind has a value.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.values.len() == self.kind.parameters().len()
    }

    /// The given parameters with every absent one at its default (an
    /// absent request parameter takes its default).
    #[must_use]
    pub fn resolved(&self) -> Self {
        let mut resolved = Self::defaults(self.kind);
        for (index, value) in &self.values {
            if let Some(slot) = resolved.values.get_mut(*index) {
                slot.1 = *value;
            }
        }
        resolved
    }

    /// The value of `name`, if given.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<f64> {
        let (index, _) = self.kind.spec(name)?;
        self.values
            .iter()
            .find(|(slot, _)| *slot == index)
            .map(|(_, value)| *value)
    }

    /// The given parameters, in table order.
    pub fn iter(&self) -> impl Iterator<Item = (&'static str, f64)> + '_ {
        let specs = self.kind.parameters();
        self.values
            .iter()
            .filter_map(|(index, value)| specs.get(*index).map(|spec| (spec.name, *value)))
    }

    /// The first parameter of the kind that has no value.
    fn first_missing(&self) -> Option<&'static str> {
        self.kind
            .parameters()
            .iter()
            .enumerate()
            .find(|(index, _)| !self.values.iter().any(|(slot, _)| slot == index))
            .map(|(_, spec)| spec.name)
    }
}

impl Serialize for EffectParameters {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.values.len()))?;
        for (name, value) in self.iter() {
            map.serialize_entry(name, &value)?;
        }
        map.end()
    }
}

/// How an effect object is decoded.
#[derive(Clone, Copy)]
struct Mode {
    /// A request: unknown members are refused and absent ones default.
    strict: bool,
}

/// `parameters` as read, before or after `kind` is known.
enum ParametersRead {
    Typed(EffectParameters),
    /// Read before `kind`: names that belong to some kind, with their values.
    Early(Vec<(&'static str, f64)>),
}

/// A parameter name, resolved against the kind when it is known.
enum ParameterName {
    Known(usize, &'static ParameterSpec),
    Early(&'static str),
    Ignored,
}

struct NameSeed {
    kind: Option<EffectKind>,
    mode: Mode,
}

impl<'de> DeserializeSeed<'de> for NameSeed {
    type Value = ParameterName;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_identifier(self)
    }
}

impl Visitor<'_> for NameSeed {
    type Value = ParameterName;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a parameter name")
    }

    fn visit_str<E: de::Error>(self, name: &str) -> Result<Self::Value, E> {
        let resolved = match self.kind {
            Some(kind) => kind
                .spec(name)
                .map(|(index, spec)| ParameterName::Known(index, spec)),
            None => is_any_parameter(name).map(ParameterName::Early),
        };
        match resolved {
            Some(found) => Ok(found),
            None if self.mode.strict => Err(de::Error::unknown_field(name, &[])),
            None => Ok(ParameterName::Ignored),
        }
    }
}

/// Reads one parameter value, checking it against its spec.
struct ValueSeed(&'static ParameterSpec);

impl<'de> DeserializeSeed<'de> for ValueSeed {
    type Value = f64;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<f64, D::Error> {
        let value = f64::deserialize(deserializer)?;
        if self.0.admits(value) {
            Ok(self.0.canonical(value))
        } else {
            Err(reject(Reason::OutOfRange))
        }
    }
}

struct ParametersSeed {
    kind: Option<EffectKind>,
    mode: Mode,
}

impl<'de> DeserializeSeed<'de> for ParametersSeed {
    type Value = ParametersRead;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for ParametersSeed {
    type Value = ParametersRead;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an object of effect parameters")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut typed = self.kind.map(|kind| EffectParameters {
            kind,
            values: Vec::new(),
        });
        let mut early = Vec::new();
        let seed = || NameSeed {
            kind: self.kind,
            mode: self.mode,
        };
        while let Some(name) = map.next_key_seed(seed())? {
            match (name, typed.as_mut()) {
                (ParameterName::Known(index, spec), Some(parameters)) => {
                    let value = map.next_value_seed(ValueSeed(spec))?;
                    parameters
                        .insert(index, value)
                        .map_err(|error| reject(error.reason()))?;
                }
                (ParameterName::Early(name), _) => {
                    let value = map.next_value::<crate::types::Finite>()?;
                    early.push((name, value.get()));
                }
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        match typed {
            Some(parameters) => {
                if !self.mode.strict
                    && let Some(missing) = parameters.first_missing()
                {
                    return Err(de::Error::missing_field(missing));
                }
                Ok(ParametersRead::Typed(parameters))
            }
            None => Ok(ParametersRead::Early(early)),
        }
    }
}

/// The members of one effect object, as read.
struct EffectRead {
    id: AudioId,
    kind: EffectKind,
    enabled: Option<bool>,
    parameters: Option<EffectParameters>,
}

enum EffectField {
    Id,
    Kind,
    Enabled,
    Parameters,
    Ignored,
}

const EFFECT_FIELDS: &[&str] = &["id", "kind", "enabled", "parameters"];

struct EffectFieldSeed(Mode);

impl<'de> DeserializeSeed<'de> for EffectFieldSeed {
    type Value = EffectField;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_identifier(self)
    }
}

impl Visitor<'_> for EffectFieldSeed {
    type Value = EffectField;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an effect member")
    }

    fn visit_str<E: de::Error>(self, name: &str) -> Result<Self::Value, E> {
        Ok(match name {
            "id" => EffectField::Id,
            "kind" => EffectField::Kind,
            "enabled" => EffectField::Enabled,
            "parameters" => EffectField::Parameters,
            _ if self.0.strict => return Err(de::Error::unknown_field(name, EFFECT_FIELDS)),
            _ => EffectField::Ignored,
        })
    }
}

struct EffectVisitor(Mode);

impl<'de> Visitor<'de> for EffectVisitor {
    type Value = EffectRead;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an effect object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mode = self.0;
        let mut id = None;
        let mut kind = None;
        let mut enabled = None;
        let mut parameters = None;
        while let Some(field) = map.next_key_seed(EffectFieldSeed(mode))? {
            match field {
                EffectField::Id => id = Some(map.next_value::<AudioId>()?),
                EffectField::Kind => kind = Some(map.next_value::<EffectKind>()?),
                EffectField::Enabled => enabled = Some(map.next_value::<bool>()?),
                EffectField::Parameters => {
                    parameters = Some(map.next_value_seed(ParametersSeed { kind, mode })?);
                }
                EffectField::Ignored => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        let id = id.ok_or_else(|| de::Error::missing_field("id"))?;
        let kind = kind.ok_or_else(|| de::Error::missing_field("kind"))?;
        if !mode.strict {
            if enabled.is_none() {
                return Err(de::Error::missing_field("enabled"));
            }
            if parameters.is_none() {
                return Err(de::Error::missing_field("parameters"));
            }
        }
        let parameters = match parameters {
            None => None,
            Some(ParametersRead::Typed(parameters)) => Some(parameters),
            Some(ParametersRead::Early(early)) => {
                Some(resolve_early(kind, early, mode).map_err(|error| reject(error.reason()))?)
            }
        };
        Ok(EffectRead {
            id,
            kind,
            enabled,
            parameters,
        })
    }
}

/// Checks parameters read before `kind` against it.
fn resolve_early(
    kind: EffectKind,
    early: Vec<(&'static str, f64)>,
    mode: Mode,
) -> Result<EffectParameters, ValueError> {
    let known = early
        .into_iter()
        .filter(|(name, _)| mode.strict || kind.spec(name).is_some());
    let parameters = EffectParameters::new(kind, known)?;
    if !mode.strict && !parameters.is_complete() {
        return Err(ValueError::new(Reason::Missing));
    }
    Ok(parameters)
}

/// `Effect` as a reply carries it: every member present
/// and the complete parameter set in table order. Unknown members are
/// ignored.
#[derive(Clone, Debug, PartialEq)]
pub struct Effect {
    id: AudioId,
    enabled: bool,
    parameters: EffectParameters,
}

impl Effect {
    /// An effect; `parameters` decides its kind.
    ///
    /// # Errors
    ///
    /// Returns `missing` when a parameter of the kind has no value.
    pub fn new(
        id: AudioId,
        enabled: bool,
        parameters: EffectParameters,
    ) -> Result<Self, ValueError> {
        if !parameters.is_complete() {
            return Err(ValueError::new(Reason::Missing));
        }
        Ok(Self {
            id,
            enabled,
            parameters,
        })
    }

    /// The effect id, unique within the chain.
    #[must_use]
    pub const fn id(&self) -> &AudioId {
        &self.id
    }

    /// The effect kind.
    #[must_use]
    pub const fn kind(&self) -> EffectKind {
        self.parameters.kind
    }

    /// Whether the effect is active (`false` selects the dry path).
    #[must_use]
    pub const fn enabled(&self) -> bool {
        self.enabled
    }

    /// The complete parameter set.
    #[must_use]
    pub const fn parameters(&self) -> &EffectParameters {
        &self.parameters
    }
}

fn serialize_effect<S: Serializer>(
    serializer: S,
    id: &AudioId,
    kind: EffectKind,
    enabled: Option<bool>,
    parameters: Option<&EffectParameters>,
) -> Result<S::Ok, S::Error> {
    let count = 2_usize
        .saturating_add(usize::from(enabled.is_some()))
        .saturating_add(usize::from(parameters.is_some()));
    let mut object = serializer.serialize_struct("Effect", count)?;
    object.serialize_field("id", id)?;
    object.serialize_field("kind", &kind)?;
    if let Some(enabled) = enabled {
        object.serialize_field("enabled", &enabled)?;
    }
    if let Some(parameters) = parameters {
        object.serialize_field("parameters", parameters)?;
    }
    object.end()
}

impl Serialize for Effect {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize_effect(
            serializer,
            &self.id,
            self.kind(),
            Some(self.enabled),
            Some(&self.parameters),
        )
    }
}

impl<'de> Deserialize<'de> for Effect {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let read = deserializer.deserialize_struct(
            "Effect",
            EFFECT_FIELDS,
            EffectVisitor(Mode { strict: false }),
        )?;
        match (read.enabled, read.parameters) {
            (Some(enabled), Some(parameters)) => Ok(Self {
                id: read.id,
                enabled,
                parameters,
            }),
            // The visitor already refused an absent member in reply mode.
            _ => Err(reject(Reason::Missing)),
        }
    }
}

/// `Effect` as a request carries it: `enabled` and
/// `parameters` are optional, and an absent parameter takes its default.
/// Unknown members and parameter names are refused.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectInput {
    id: AudioId,
    kind: EffectKind,
    enabled: Option<bool>,
    parameters: Option<EffectParameters>,
}

impl EffectInput {
    /// A request effect.
    ///
    /// # Errors
    ///
    /// Returns `unknown_value` when `parameters` belong to another kind.
    pub fn new(
        id: AudioId,
        kind: EffectKind,
        enabled: Option<bool>,
        parameters: Option<EffectParameters>,
    ) -> Result<Self, ValueError> {
        if parameters
            .as_ref()
            .is_some_and(|parameters| parameters.kind != kind)
        {
            return Err(ValueError::new(Reason::UnknownValue));
        }
        Ok(Self {
            id,
            kind,
            enabled,
            parameters,
        })
    }

    /// The effect id.
    #[must_use]
    pub const fn id(&self) -> &AudioId {
        &self.id
    }

    /// The effect kind.
    #[must_use]
    pub const fn kind(&self) -> EffectKind {
        self.kind
    }

    /// `enabled` as sent.
    #[must_use]
    pub const fn enabled(&self) -> Option<bool> {
        self.enabled
    }

    /// `parameters` as sent.
    #[must_use]
    pub const fn parameters(&self) -> Option<&EffectParameters> {
        self.parameters.as_ref()
    }

    /// The effect with the request defaults applied: `enabled` `true`, every
    /// absent parameter at its default.
    #[must_use]
    pub fn resolve(&self) -> Effect {
        let parameters = self.parameters.as_ref().map_or_else(
            || EffectParameters::defaults(self.kind),
            EffectParameters::resolved,
        );
        Effect {
            // clone: the resolved effect is a value independent of the request.
            id: self.id.clone(),
            enabled: self.enabled.unwrap_or(true),
            parameters,
        }
    }
}

impl Serialize for EffectInput {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize_effect(
            serializer,
            &self.id,
            self.kind,
            self.enabled,
            self.parameters.as_ref(),
        )
    }
}

impl<'de> Deserialize<'de> for EffectInput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let read = deserializer.deserialize_struct(
            "Effect",
            EFFECT_FIELDS,
            EffectVisitor(Mode { strict: true }),
        )?;
        Ok(Self {
            id: read.id,
            kind: read.kind,
            enabled: read.enabled,
            parameters: read.parameters,
        })
    }
}

/// What an effect list needs from its items to check uniqueness.
pub trait ChainItem {
    /// The effect id.
    fn chain_id(&self) -> &AudioId;
    /// The effect kind.
    fn chain_kind(&self) -> EffectKind;
}

impl ChainItem for Effect {
    fn chain_id(&self) -> &AudioId {
        &self.id
    }

    fn chain_kind(&self) -> EffectKind {
        self.kind()
    }
}

impl ChainItem for EffectInput {
    fn chain_id(&self) -> &AudioId {
        &self.id
    }

    fn chain_kind(&self) -> EffectKind {
        self.kind
    }
}

/// The maximum effects per chain.
pub const MAX_EFFECTS: usize = 8;

/// A chain in signal order: at most 8 effects, ids unique, kinds unique.
/// A repeat is `duplicate` at the repeated item.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectList<T>(Vec<T>);

impl<T: ChainItem> EffectList<T> {
    /// The chain, if it has at most 8 effects with unique ids and kinds.
    ///
    /// # Errors
    ///
    /// Returns `too_many` or `duplicate`.
    pub fn new(items: Vec<T>) -> Result<Self, ValueError> {
        if items.len() > MAX_EFFECTS {
            return Err(ValueError::new(Reason::TooMany));
        }
        for (index, item) in items.iter().enumerate() {
            if repeats(items.iter().take(index), item) {
                return Err(ValueError::new(Reason::Duplicate));
            }
        }
        Ok(Self(items))
    }
}

fn repeats<'a, T: ChainItem + 'a>(earlier: impl IntoIterator<Item = &'a T>, item: &T) -> bool {
    earlier
        .into_iter()
        .any(|seen| seen.chain_id() == item.chain_id() || seen.chain_kind() == item.chain_kind())
}

impl<T> EffectList<T> {
    /// The effects, in signal order.
    #[must_use]
    pub fn as_slice(&self) -> &[T] {
        &self.0
    }

    /// The effects, by value.
    #[must_use]
    pub fn into_vec(self) -> Vec<T> {
        self.0
    }
}

impl<T> Default for EffectList<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T: Serialize> Serialize for EffectList<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(&self.0)
    }
}

struct ListVisitor<T>(PhantomData<fn() -> T>);

impl<'de, T: Deserialize<'de> + ChainItem> Visitor<'de> for ListVisitor<T> {
    type Value = Vec<T>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an array of at most 8 effects")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<Vec<T>, A::Error> {
        let mut items: Vec<T> = Vec::new();
        while let Some(item) = sequence.next_element::<T>()? {
            if items.len() == MAX_EFFECTS {
                return Err(reject(Reason::TooMany));
            }
            if repeats(&items, &item) {
                return Err(reject_item(Reason::Duplicate, items.len()));
            }
            items.push(item);
        }
        Ok(items)
    }
}

impl<'de, T: Deserialize<'de> + ChainItem> Deserialize<'de> for EffectList<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer
            .deserialize_seq(ListVisitor(PhantomData))
            .map(Self)
    }
}

/// `EffectChain`: one channel's chain with its
/// history state.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectChain {
    /// The Input Channel.
    pub channel_id: AudioId,
    /// The chain in signal order.
    pub effects: EffectList<Effect>,
    /// The daemon revision of the last change to the chain or its history.
    pub effects_revision: Revision,
    /// Whether `effect.undo` has an entry.
    pub can_undo: bool,
    /// Whether `effect.redo` has an entry.
    pub can_redo: bool,
}

super::method!(
    /// `effect.list`.
    List,
    "effect.list",
    ListParams,
    ListResult
);
super::method!(
    /// `effect.setChain`.
    SetChain,
    "effect.setChain",
    SetChainParams,
    ChainResult
);
super::method!(
    /// `effect.reorder`.
    Reorder,
    "effect.reorder",
    ReorderParams,
    ChainResult
);
super::method!(
    /// `effect.undo`.
    Undo,
    "effect.undo",
    HistoryParams,
    ChainResult
);
super::method!(
    /// `effect.redo`.
    Redo,
    "effect.redo",
    HistoryParams,
    ChainResult
);

/// `effect.list` params: one channel, or every channel when absent.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListParams {
    /// The channel.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub channel_id: Option<AudioId>,
}

/// `effect.list` result: chains in channel order.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ListResult {
    /// The revision the list reflects.
    pub revision: Revision,
    /// One chain per channel (at most 16).
    pub chains: crate::types::BoundedVec<EffectChain, 0, 16>,
}

/// `effect.setChain` params.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetChainParams {
    /// The channel.
    pub channel_id: AudioId,
    /// The new chain: at most 8, ids unique, kinds unique.
    pub effects: EffectList<EffectInput>,
    /// The `effectsRevision` the edit is based on. A mismatch returns a conflict.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_revision: Option<Revision>,
}

/// `effect.reorder` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReorderParams {
    /// The channel.
    pub channel_id: AudioId,
    /// The effect ids in their new order (at most 8, unique).
    pub effect_ids: crate::types::UniqueVec<AudioId, 0, 8>,
    /// The `effectsRevision` the edit is based on. A mismatch returns a conflict.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_revision: Option<Revision>,
}

/// `effect.undo` and `effect.redo` params; `expectedRevision` is required.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HistoryParams {
    /// The channel.
    pub channel_id: AudioId,
    /// The channel's `effectsRevision`. A mismatch returns a conflict.
    pub expected_revision: Revision,
}

/// The `{revision, chain}` result of the effect mutations.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ChainResult {
    /// The commit's revision.
    pub revision: Revision,
    /// The chain after the change.
    pub chain: EffectChain,
}
