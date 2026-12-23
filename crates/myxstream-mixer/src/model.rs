//! Mixer values, operations, change records, and invariants.
//!
//! - `colours`: Deterministic mixer colour selection and seeding.
//! - `round_ties_even_oracle`: Numeric rounding tests.
//! - `apply_unguarded_oracle`: Unguarded model operation tests.
//! - `safe_id_oracle`: Identifier grammar tests.

use std::collections::BTreeSet;
use std::ops::RangeInclusive;

use crate::Error;
use indexmap::IndexMap;
pub use myxstream_core::limits::{
    MAX_EFFECTS_PER_CHANNEL as MAX_EFFECTS, MAX_ID_LENGTH as MAX_ID_LEN,
    MAX_INPUT_CHANNELS as MAX_CHANNELS, MAX_MIX_CHANNELS as MAX_CELLS,
    MAX_OUTPUT_CHANNELS as MAX_MIXES, SEND_LEVEL_MAX,
};

/// Output peak limiter settings.
#[derive(Clone, Debug, PartialEq)]
pub struct LimiterConfig {
    pub ceiling_dbtp: f64,
    pub release_ms: f64,
    pub true_peak: bool,
    pub enabled: bool,
}

impl Default for LimiterConfig {
    fn default() -> Self {
        Self {
            ceiling_dbtp: -1.0,
            release_ms: 60.0,
            true_peak: true,
            enabled: true,
        }
    }
}

/// Output loudness controller mode.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LoudnessMode {
    #[default]
    Off,
    Gentle,
    Strict,
}

impl LoudnessMode {
    /// The stored spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Gentle => "gentle",
            Self::Strict => "strict",
        }
    }

    /// The mode spelled `text`, if any.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "off" => Some(Self::Off),
            "gentle" => Some(Self::Gentle),
            "strict" => Some(Self::Strict),
            _ => None,
        }
    }
}

/// Per-output loudness settings.
#[derive(Clone, Debug, PartialEq)]
pub struct LoudnessConfig {
    pub target_lufs: f64,
    pub mode: LoudnessMode,
}

impl Default for LoudnessConfig {
    fn default() -> Self {
        Self {
            target_lufs: -16.0,
            mode: LoudnessMode::Off,
        }
    }
}

/// One physical destination retained by an Output Channel.
#[derive(Clone, Debug, PartialEq)]
pub struct OutputTarget {
    pub node_name: String,
    pub volume: f64,
    pub delay_ms: i64,
}

impl OutputTarget {
    #[must_use]
    pub fn new(node_name: impl Into<String>) -> Self {
        Self {
            node_name: node_name.into(),
            volume: 1.0,
            delay_ms: 0,
        }
    }

    fn validate(&self) -> Result<(), Error> {
        if self.node_name.trim().is_empty() {
            return invalid("physical output", "node name must not be blank");
        }
        in_range(self.volume, &rules::VOLUME, "physical output volume")?;
        in_range(self.delay_ms, &rules::OUTPUT_DELAY_MS, "output delay")?;
        Ok(())
    }
}

/// Supported effect kinds.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum EffectKind {
    Equalizer,
    HighPass,
    LowPass,
    NoiseGate,
    Compressor,
    DeEsser,
}

impl EffectKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Equalizer => "equalizer",
            Self::HighPass => "high_pass",
            Self::LowPass => "low_pass",
            Self::NoiseGate => "noise_gate",
            Self::Compressor => "compressor",
            Self::DeEsser => "de_esser",
        }
    }

    /// The kind spelled `text`, if any.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        [
            Self::Equalizer,
            Self::HighPass,
            Self::LowPass,
            Self::NoiseGate,
            Self::Compressor,
            Self::DeEsser,
        ]
        .into_iter()
        .find(|kind| kind.as_str() == text)
    }
}

/// One validated effect record. Parameters retain deterministic order.
///
/// Nested records carry no version of their own: they inherit the store's
/// `schema_version`.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectConfig {
    pub id: String,
    pub kind: EffectKind,
    pub enabled: bool,
    pub parameters: IndexMap<String, f64>,
}

impl EffectConfig {
    /// An effect of `kind` with every parameter at its default.
    #[must_use]
    pub fn with_defaults(id: impl Into<String>, kind: EffectKind) -> Self {
        Self {
            id: id.into(),
            kind,
            enabled: true,
            parameters: parameter_specs(kind)
                .iter()
                .map(|(name, _, _, default)| ((*name).to_owned(), *default))
                .collect(),
        }
    }

    /// Validate ids, names, finite ranges, and cross-parameter rules.
    ///
    /// # Errors
    /// Returns an error when any persisted effect invariant is violated.
    pub fn validate(&self) -> Result<(), Error> {
        validate_id(&self.id, "effect id")?;
        if self.id.chars().count() > MAX_ID_LEN {
            return invalid("effect id", "must be at most 64 characters");
        }
        let specs = parameter_specs(self.kind);
        if self.parameters.len() != specs.len() {
            return invalid(
                "effect parameters",
                "known parameters must be complete and exact",
            );
        }
        for (name, minimum, maximum, _) in specs {
            let value = self
                .parameters
                .get(*name)
                .copied()
                .ok_or_else(|| Error::Invalid {
                    field: "effect parameters",
                    message: format!("missing {name}"),
                })?;
            in_range(value, &(*minimum..=*maximum), "effect parameter")?;
        }
        if self.kind == EffectKind::Equalizer {
            discrete(
                self.parameters.get("bandCount").copied(),
                &rules::EQ_BAND_COUNTS,
                "bandCount",
            )?;
            for name in EQ_BAND_TYPES {
                discrete(
                    self.parameters.get(name).copied(),
                    &rules::EQ_BAND_TYPE_VALUES,
                    name,
                )?;
            }
        }
        if matches!(self.kind, EffectKind::HighPass | EffectKind::LowPass) {
            discrete(
                self.parameters.get("slopeDbOct").copied(),
                &rules::FILTER_SLOPES,
                "slopeDbOct",
            )?;
        }
        if self.kind == EffectKind::NoiseGate
            && self.parameters.get("closeThresholdDbfs") > self.parameters.get("openThresholdDbfs")
        {
            return invalid(
                "effect parameters",
                "close threshold must not exceed open threshold",
            );
        }
        Ok(())
    }
}

/// One software Input Channel.
#[derive(Clone, Debug, PartialEq)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub colour: String,
    pub pins: Vec<String>,
    pub volume: f64,
    pub boost_db: f64,
    pub source_node: String,
    pub muted: bool,
    pub effects: Vec<EffectConfig>,
}

impl Channel {
    #[must_use]
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            icon: String::from("letter"),
            colour: String::new(),
            pins: Vec::new(),
            volume: 1.0,
            boost_db: 0.0,
            source_node: String::new(),
            muted: false,
            effects: Vec::new(),
        }
    }

    /// Validate the channel and its effect records.
    ///
    /// # Errors
    /// Returns an error when a channel invariant is violated.
    pub fn validate(&self) -> Result<(), Error> {
        validate_id(&self.id, "channel id")?;
        validate_colour(&self.colour)?;
        in_range(self.volume, &rules::VOLUME, "channel volume")?;
        in_range(self.boost_db, &rules::BOOST_DB, "channel boost")?;
        validate_effects(&self.effects)
    }
}

/// The reserved System channel: it carries unpinned audio, holds
/// no pins and cannot be removed.
pub(crate) const SYSTEM_CHANNEL_ID: &str = "system";

/// The `virtual_name` a mix called `name` has until someone changes it
/// The one definition: `Mix::new`, the rename rule of
/// [`Operation::SetMix`] and the codec's absent-member default use it.
#[must_use]
pub fn default_virtual_name(name: &str) -> String {
    format!("myXstream - {name}")
}

/// One Output Channel.
#[derive(Clone, Debug, PartialEq)]
pub struct Mix {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub colour: String,
    pub volume: f64,
    pub muted: bool,
    pub outputs: Vec<OutputTarget>,
    pub desired_output: String,
    pub desired_output_delay_ms: i64,
    pub virtual_name: String,
    pub limiter: Option<LimiterConfig>,
    pub loudness: Option<LoudnessConfig>,
    /// The stored `output_volume` (default 1.0). It is retained
    /// for the file; no operation sets it and it is not on the wire.
    /// An attached output starts at it.
    pub output_volume: f64,
}

impl Mix {
    #[must_use]
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        let id = id.into();
        let name = name.into();
        let virtual_name = default_virtual_name(&name);
        Self {
            id,
            name,
            icon: String::from("letter"),
            colour: String::new(),
            volume: 1.0,
            muted: false,
            outputs: Vec::new(),
            desired_output: String::new(),
            desired_output_delay_ms: 0,
            virtual_name,
            limiter: None,
            loudness: None,
            output_volume: 1.0,
        }
    }

    /// Validate the mix, outputs, limiter, and loudness relationship.
    ///
    /// # Errors
    /// Returns an error when a mix invariant is violated.
    pub fn validate(&self) -> Result<(), Error> {
        validate_id(&self.id, "mix id")?;
        validate_colour(&self.colour)?;
        in_range(self.volume, &rules::VOLUME, "mix volume")?;
        in_range(self.output_volume, &rules::VOLUME, "output volume")?;
        in_range(
            self.desired_output_delay_ms,
            &rules::OUTPUT_DELAY_MS,
            "output delay",
        )?;
        for output in &self.outputs {
            output.validate()?;
        }
        if let Some(limiter) = &self.limiter {
            in_range(
                limiter.ceiling_dbtp,
                &rules::LIMITER_CEILING_DBTP,
                "limiter ceiling",
            )?;
            in_range(
                limiter.release_ms,
                &rules::LIMITER_RELEASE_MS,
                "limiter release",
            )?;
        }
        if let Some(loudness) = &self.loudness {
            in_range(
                loudness.target_lufs,
                &rules::LOUDNESS_TARGET_LUFS,
                "loudness target",
            )?;
            if loudness.mode != LoudnessMode::Off
                && self.limiter.as_ref().is_none_or(|limiter| !limiter.enabled)
            {
                return invalid("loudness", "active loudness requires an enabled limiter");
            }
        }
        Ok(())
    }
}

/// A ducking detector/envelope attached to a route.
#[derive(Clone, Debug, PartialEq)]
pub struct DuckingConfig {
    pub trigger_channel_id: String,
    pub enabled: bool,
    pub threshold_dbfs: f64,
    pub attenuation_db: f64,
    pub attack_ms: i64,
    pub hold_ms: i64,
    pub release_ms: i64,
}

impl DuckingConfig {
    #[must_use]
    pub fn new(trigger_channel_id: impl Into<String>) -> Self {
        Self {
            trigger_channel_id: trigger_channel_id.into(),
            enabled: true,
            threshold_dbfs: -40.0,
            attenuation_db: 12.0,
            attack_ms: 100,
            hold_ms: 750,
            release_ms: 750,
        }
    }

    /// Validate the ducking trigger, timing, and level ranges.
    ///
    /// # Errors
    /// Returns an error when a ducking invariant is violated.
    pub fn validate(&self) -> Result<(), Error> {
        if self.trigger_channel_id.is_empty() {
            return invalid("ducking", "trigger must be non-empty");
        }
        in_range(
            self.threshold_dbfs,
            &rules::DUCKING_THRESHOLD_DBFS,
            "ducking threshold",
        )?;
        in_range(
            self.attenuation_db,
            &rules::DUCKING_ATTENUATION_DB,
            "ducking attenuation",
        )?;
        in_range(self.attack_ms, &rules::DUCKING_ATTACK_MS, "ducking attack")?;
        in_range(self.hold_ms, &rules::DUCKING_HOLD_MS, "ducking hold")?;
        in_range(
            self.release_ms,
            &rules::DUCKING_RELEASE_MS,
            "ducking release",
        )?;
        Ok(())
    }
}

/// One routed Input Channel × Output Channel cell.
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub channel_id: String,
    pub mix_id: String,
    pub volume: f64,
    pub muted: bool,
    pub balance: i64,
    pub send_point: SendPoint,
    pub ducking: Option<DuckingConfig>,
}

impl Cell {
    #[must_use]
    pub fn new(channel_id: impl Into<String>, mix_id: impl Into<String>) -> Self {
        Self {
            channel_id: channel_id.into(),
            mix_id: mix_id.into(),
            volume: 1.0,
            muted: false,
            balance: 0,
            send_point: SendPoint::Post,
            ducking: None,
        }
    }
}

/// Route tap selection.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SendPoint {
    Pre,
    #[default]
    Post,
}

impl SendPoint {
    /// The stored spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pre => "pre",
            Self::Post => "post",
        }
    }

    /// The send point spelled `text`, if any.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "pre" => Some(Self::Pre),
            "post" => Some(Self::Post),
            _ => None,
        }
    }
}

/// A measured meter target. Send levels identify both route endpoints.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LevelTarget {
    Input { channel_id: String },
    Output { mix_id: String },
    Send { channel_id: String, mix_id: String },
}

/// The pure mixer state in display order: exactly the `mixer.toml` content
/// plus the runtime-attached outputs ([`Mix::outputs`]).
/// Machine and application settings are not part of it; they live in
/// `app.toml` (`myxstream-store::app_settings`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MixerModel {
    pub channels: Vec<Channel>,
    pub mixes: Vec<Mix>,
    pub cells: Vec<Cell>,
}

/// A complete typed mutation request.
#[derive(Clone, Debug, PartialEq)]
pub enum Operation {
    AddChannel(Channel),
    SetChannel(Channel),
    RemoveChannel {
        id: String,
    },
    AddMix(Mix),
    /// Replace an Output Channel. `virtual_name_sent` preserves the
    /// distinction between an omitted `virtualName` and an explicitly sent
    /// value equal to the old default.
    SetMix {
        mix: Mix,
        virtual_name_sent: bool,
    },
    RemoveMix {
        id: String,
    },
    SetMixOutput {
        mix_id: String,
        output: Option<OutputTarget>,
    },
    DetachMixOutput {
        mix_id: String,
    },
    SetMixOutputDelay {
        mix_id: String,
        delay_ms: f64,
    },
    SetLimiter {
        mix_id: String,
        limiter: Option<LimiterConfig>,
    },
    SetLoudness {
        mix_id: String,
        loudness: Option<LoudnessConfig>,
    },
    SetCell(Cell),
    ClearCell {
        channel_id: String,
        mix_id: String,
    },
    SetDucking {
        channel_id: String,
        mix_id: String,
        ducking: Option<DuckingConfig>,
    },
    AssignPin {
        key: String,
        channel_id: Option<String>,
    },
}

/// Observable domain changes emitted by [`MixerModel::apply`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Change {
    ChannelsChanged,
    ChannelChanged(String),
    MixesChanged,
    MixChanged(String),
    RoutingChanged,
    PinsChanged,
    MetersChanged,
}

impl MixerModel {
    /// Apply one mutation atomically and return its observable changes.
    ///
    /// # Errors
    /// Returns an error when the operation or resulting model violates an invariant.
    pub fn apply(&mut self, operation: Operation) -> Result<Vec<Change>, Error> {
        // The pure transaction works on an owned candidate so any validation
        // failure leaves the caller's model byte-for-byte unchanged.
        let mut next = self.to_owned();
        let changes = next.apply_inner(operation)?;
        next.validate()?;
        *self = next;
        Ok(changes)
    }

    /// Apply one mutation in place and validate the result, without the
    /// candidate copy [`MixerModel::apply`] makes. On success the model and
    /// the changes are exactly those of [`MixerModel::apply`].
    ///
    /// For a caller whose model is already a disposable candidate (a
    /// copy-on-write image it drops on any refusal).
    ///
    /// # Errors
    /// Returns the error [`MixerModel::apply`] would return. The model is
    /// then unspecified, possibly half-mutated, and must be discarded.
    pub fn apply_unguarded(&mut self, operation: Operation) -> Result<Vec<Change>, Error> {
        let changes = self.apply_inner(operation)?;
        self.validate()?;
        Ok(changes)
    }

    #[expect(
        clippy::too_many_lines,
        clippy::implicit_clone,
        reason = "one exhaustive operation dispatcher keeps mutation policy and emitted changes adjacent"
    )]
    fn apply_inner(&mut self, operation: Operation) -> Result<Vec<Change>, Error> {
        match operation {
            Operation::AddChannel(mut channel) => {
                if channel.icon == "audio" {
                    channel.icon = String::from("letter");
                }
                channel.validate()?;
                validate_channel_admission(&channel)?;
                validate_admission_id(&channel.id, "channel id")?;
                if self.channels.iter().any(|item| item.id == channel.id) {
                    return conflict("channel id", channel.id);
                }
                if self.channels.len() >= MAX_CHANNELS {
                    return Err(Error::Limit {
                        kind: "Input Channel",
                        limit: MAX_CHANNELS,
                    });
                }
                self.channels.push(channel);
                Ok(vec![Change::ChannelsChanged, Change::MetersChanged])
            }
            Operation::SetChannel(channel) => {
                channel.validate()?;
                validate_channel_admission(&channel)?;
                let id = channel.id.to_owned();
                replace_by_id(&mut self.channels, channel, "Input Channel")?;
                Ok(vec![
                    Change::ChannelChanged(id),
                    Change::PinsChanged,
                    Change::MetersChanged,
                ])
            }
            Operation::RemoveChannel { id } => {
                if id == "system" {
                    return invalid("channel id", "the System channel is reserved");
                }
                remove_by_id(&mut self.channels, &id, "Input Channel")?;
                let before = self.cells.len();
                self.cells.retain(|cell| cell.channel_id != id);
                let mut ducking_cleared = false;
                for cell in &mut self.cells {
                    if cell
                        .ducking
                        .as_ref()
                        .is_some_and(|duck| duck.trigger_channel_id == id)
                    {
                        cell.ducking = None;
                        ducking_cleared = true;
                    }
                }
                let mut changes = vec![
                    Change::ChannelsChanged,
                    Change::PinsChanged,
                    Change::MetersChanged,
                ];
                if before != self.cells.len() || ducking_cleared {
                    changes.push(Change::RoutingChanged);
                }
                Ok(changes)
            }
            Operation::AddMix(mix) => {
                mix.validate()?;
                validate_mix_admission(&mix)?;
                validate_admission_id(&mix.id, "mix id")?;
                if self.mixes.iter().any(|item| item.id == mix.id) {
                    return conflict("mix id", mix.id);
                }
                if self.mixes.len() >= MAX_MIXES {
                    return Err(Error::Limit {
                        kind: "Output Channel",
                        limit: MAX_MIXES,
                    });
                }
                ensure_output_available(&self.mixes, &mix, None)?;
                let mix_id = mix.id.to_owned();
                self.mixes.push(mix);
                let mut changes = vec![Change::MixesChanged, Change::MetersChanged];
                if self.channels.iter().any(|item| item.id == "system")
                    && self.cells.len() < MAX_CELLS
                {
                    self.cells.push(Cell::new("system", mix_id));
                    changes.push(Change::RoutingChanged);
                }
                Ok(changes)
            }
            Operation::SetMix {
                mut mix,
                virtual_name_sent,
            } => {
                mix.validate()?;
                validate_mix_admission(&mix)?;
                ensure_output_available(&self.mixes, &mix, Some(&mix.id))?;
                let id = mix.id.to_owned();
                let current = self
                    .mixes
                    .iter()
                    .find(|item| item.id == id)
                    .ok_or_else(|| Error::Unknown {
                        kind: "Output Channel",
                        id: id.to_owned(),
                    })?;
                if current.name != mix.name
                    && current.virtual_name == default_virtual_name(&current.name)
                    && mix.virtual_name == current.virtual_name
                    && !virtual_name_sent
                {
                    mix.virtual_name = default_virtual_name(&mix.name);
                }
                let mut changes = Vec::new();
                replace_by_id(&mut self.mixes, mix, "Output Channel")?;
                changes.push(Change::MixChanged(id));
                changes.push(Change::MetersChanged);
                Ok(changes)
            }
            Operation::RemoveMix { id } => {
                if self.mixes.len() <= 1 {
                    return invalid("Output Channel", "at least one Output Channel must remain");
                }
                remove_by_id(&mut self.mixes, &id, "Output Channel")?;
                let before = self.cells.len();
                self.cells.retain(|cell| cell.mix_id != id);
                let mut changes = vec![Change::MixesChanged, Change::MetersChanged];
                if before != self.cells.len() {
                    changes.push(Change::RoutingChanged);
                }
                Ok(changes)
            }
            Operation::SetMixOutput { mix_id, output } => {
                if let Some(target) = &output {
                    if target.node_name.trim().is_empty() {
                        return invalid("physical output", "must be a non-blank node name");
                    }
                    in_range(target.volume, &rules::VOLUME, "physical output volume")?;
                    in_range(target.delay_ms, &rules::OUTPUT_DELAY_MS, "output delay")?;
                }
                let output_name = output
                    .as_ref()
                    .map(|item| item.node_name.to_owned())
                    .unwrap_or_default();
                if !output_name.is_empty()
                    && self.mixes.iter().any(|item| {
                        item.id != mix_id
                            && item
                                .outputs
                                .first()
                                .is_some_and(|target| target.node_name == output_name)
                    })
                {
                    return conflict("physical output", output_name);
                }
                let mix = find_mix_mut(&mut self.mixes, &mix_id)?;
                mix.outputs = output.into_iter().collect();
                mix.desired_output = output_name;
                mix.desired_output_delay_ms = mix.outputs.first().map_or(0, |item| item.delay_ms);
                Ok(vec![Change::MixChanged(mix_id)])
            }
            Operation::DetachMixOutput { mix_id } => {
                find_mix_mut(&mut self.mixes, &mix_id)?.outputs.clear();
                Ok(vec![Change::MixChanged(mix_id)])
            }
            Operation::SetMixOutputDelay { mix_id, delay_ms } => {
                if !delay_ms.is_finite() {
                    return invalid("output delay", "must be finite");
                }
                let rounded = round_ties_even(delay_ms).clamp(0, 1000);
                let mix = find_mix_mut(&mut self.mixes, &mix_id)?;
                let output = mix.outputs.first_mut().ok_or_else(|| Error::Invalid {
                    field: "output delay",
                    message: String::from("mix has no physical output"),
                })?;
                output.delay_ms = rounded;
                mix.desired_output_delay_ms = rounded;
                Ok(vec![Change::MixChanged(mix_id)])
            }
            Operation::SetLimiter { mix_id, limiter } => {
                let mix = find_mix_mut(&mut self.mixes, &mix_id)?;
                if limiter.as_ref().is_none_or(|value| !value.enabled)
                    && mix
                        .loudness
                        .as_ref()
                        .is_some_and(|value| value.mode != LoudnessMode::Off)
                {
                    return invalid("limiter", "active loudness requires an enabled limiter");
                }
                mix.limiter = limiter;
                mix.validate()?;
                Ok(vec![Change::MixChanged(mix_id)])
            }
            Operation::SetLoudness { mix_id, loudness } => {
                let mix = find_mix_mut(&mut self.mixes, &mix_id)?;
                if loudness
                    .as_ref()
                    .is_some_and(|value| value.mode != LoudnessMode::Off)
                {
                    let limiter = mix.limiter.get_or_insert_with(LimiterConfig::default);
                    limiter.enabled = true;
                }
                mix.loudness = loudness;
                mix.validate()?;
                Ok(vec![Change::MixChanged(mix_id), Change::MetersChanged])
            }
            Operation::SetCell(mut cell) => {
                if !self.channels.iter().any(|item| item.id == cell.channel_id) {
                    return unknown("Input Channel", cell.channel_id);
                }
                if !self.mixes.iter().any(|item| item.id == cell.mix_id) {
                    return unknown("Output Channel", cell.mix_id);
                }
                cell.volume = cell.volume.clamp(0.0, SEND_LEVEL_MAX);
                cell.balance = cell.balance.clamp(-100, 100);
                validate_cell_ducking(&cell, &self.channels)?;
                if let Some(index) = self.cells.iter().position(|item| {
                    item.channel_id == cell.channel_id && item.mix_id == cell.mix_id
                }) {
                    if let Some(existing) = self.cells.get_mut(index) {
                        *existing = cell;
                    }
                } else {
                    if self.cells.len() >= MAX_CELLS {
                        return Err(Error::Limit {
                            kind: "Mix Channel",
                            limit: MAX_CELLS,
                        });
                    }
                    self.cells.push(cell);
                }
                Ok(vec![Change::RoutingChanged, Change::MetersChanged])
            }
            Operation::ClearCell { channel_id, mix_id } => {
                let before = self.cells.len();
                self.cells
                    .retain(|item| item.channel_id != channel_id || item.mix_id != mix_id);
                Ok(if before == self.cells.len() {
                    Vec::new()
                } else {
                    vec![Change::RoutingChanged, Change::MetersChanged]
                })
            }
            Operation::SetDucking {
                channel_id,
                mix_id,
                ducking,
            } => {
                if ducking
                    .as_ref()
                    .is_some_and(|value| !value.enabled && value.trigger_channel_id.is_empty())
                {
                    return Ok(Vec::new());
                }
                let cell = self
                    .cells
                    .iter_mut()
                    .find(|item| item.channel_id == channel_id && item.mix_id == mix_id)
                    .ok_or_else(|| Error::Unknown {
                        kind: "Mix Channel",
                        id: format!("{channel_id}/{mix_id}"),
                    })?;
                if let Some(value) = &ducking {
                    value.validate()?;
                    if value.trigger_channel_id == channel_id {
                        return invalid("ducking", "a route cannot duck from itself");
                    }
                    if !self
                        .channels
                        .iter()
                        .any(|item| item.id == value.trigger_channel_id)
                    {
                        return unknown("Input Channel", value.trigger_channel_id.to_owned());
                    }
                }
                cell.ducking = ducking;
                Ok(vec![Change::RoutingChanged, Change::MetersChanged])
            }
            Operation::AssignPin { key, channel_id } => {
                let key = key.trim().to_lowercase();
                if key.is_empty() {
                    return invalid("pin", "must not be empty");
                }
                if let Some(id) = &channel_id {
                    let target = self
                        .channels
                        .iter()
                        .find(|item| &item.id == id)
                        .ok_or_else(|| Error::Unknown {
                            kind: "Input Channel",
                            id: id.to_owned(),
                        })?;
                    if !target.source_node.is_empty() {
                        return invalid(
                            "pin",
                            "device Input Channels cannot accept application pins",
                        );
                    }
                }
                for channel in &mut self.channels {
                    channel.pins.retain(|pin| pin.trim().to_lowercase() != key);
                }
                if let Some(id) = channel_id {
                    find_channel_mut(&mut self.channels, &id)?.pins.push(key);
                }
                Ok(vec![Change::ChannelsChanged, Change::PinsChanged])
            }
        }
    }

    /// Validate every limit, reference, uniqueness, exclusivity, and cascade invariant.
    ///
    /// # Errors
    /// Returns an error when any model invariant is violated.
    #[expect(
        clippy::implicit_clone,
        reason = "validation errors own stable identifiers borrowed from the model"
    )]
    pub fn validate(&self) -> Result<(), Error> {
        if self.channels.len() > MAX_CHANNELS {
            return Err(Error::Limit {
                kind: "Input Channel",
                limit: MAX_CHANNELS,
            });
        }
        if self.mixes.len() > MAX_MIXES {
            return Err(Error::Limit {
                kind: "Output Channel",
                limit: MAX_MIXES,
            });
        }
        if self.cells.len() > MAX_CELLS {
            return Err(Error::Limit {
                kind: "Mix Channel",
                limit: MAX_CELLS,
            });
        }
        unique_ids(
            self.channels.iter().map(|item| item.id.as_str()),
            "channel id",
        )?;
        unique_ids(self.mixes.iter().map(|item| item.id.as_str()), "mix id")?;
        for channel in &self.channels {
            channel.validate()?;
            validate_system_pins(channel)?;
        }
        for mix in &self.mixes {
            mix.validate()?;
        }
        let outputs = self
            .mixes
            .iter()
            .filter_map(|item| item.outputs.first().map(|output| output.node_name.as_str()));
        // Only attached outputs are exclusive: a
        // detached mix keeps its desired output even
        // when another mix now plays to that device.
        unique_ids(outputs, "physical output")?;
        let mut cells = BTreeSet::new();
        for cell in &self.cells {
            if !self.channels.iter().any(|item| item.id == cell.channel_id) {
                return unknown("Input Channel", cell.channel_id.to_owned());
            }
            if !self.mixes.iter().any(|item| item.id == cell.mix_id) {
                return unknown("Output Channel", cell.mix_id.to_owned());
            }
            if !cell.volume.is_finite()
                || !rules::SEND_VOLUME.contains(&cell.volume)
                || !rules::BALANCE.contains(&cell.balance)
            {
                return invalid("Mix Channel", "gain or balance is out of range");
            }
            if !cells.insert((cell.channel_id.as_str(), cell.mix_id.as_str())) {
                return conflict(
                    "Mix Channel",
                    format!("{}/{}", cell.channel_id, cell.mix_id),
                );
            }
            validate_cell_ducking(cell, &self.channels)?;
        }
        Ok(())
    }
}

fn replace_by_id<T: HasId>(
    items: &mut [T],
    replacement: T,
    kind: &'static str,
) -> Result<(), Error> {
    let id = replacement.id().to_owned();
    let item = items
        .iter_mut()
        .find(|item| item.id() == id)
        .ok_or(Error::Unknown { kind, id })?;
    *item = replacement;
    Ok(())
}

fn remove_by_id<T: HasId>(items: &mut Vec<T>, id: &str, kind: &'static str) -> Result<(), Error> {
    let index = items
        .iter()
        .position(|item| item.id() == id)
        .ok_or_else(|| Error::Unknown {
            kind,
            id: id.to_owned(),
        })?;
    items.remove(index);
    Ok(())
}

trait HasId {
    fn id(&self) -> &str;
}
impl HasId for Channel {
    fn id(&self) -> &str {
        &self.id
    }
}
impl HasId for Mix {
    fn id(&self) -> &str {
        &self.id
    }
}

fn find_channel_mut<'a>(items: &'a mut [Channel], id: &str) -> Result<&'a mut Channel, Error> {
    items
        .iter_mut()
        .find(|item| item.id == id)
        .ok_or_else(|| Error::Unknown {
            kind: "Input Channel",
            id: id.to_owned(),
        })
}
fn find_mix_mut<'a>(items: &'a mut [Mix], id: &str) -> Result<&'a mut Mix, Error> {
    items
        .iter_mut()
        .find(|item| item.id == id)
        .ok_or_else(|| Error::Unknown {
            kind: "Output Channel",
            id: id.to_owned(),
        })
}

fn ensure_output_available(mixes: &[Mix], candidate: &Mix, own: Option<&str>) -> Result<(), Error> {
    if let Some(output) = candidate.outputs.first()
        && mixes.iter().any(|item| {
            Some(item.id.as_str()) != own
                && item
                    .outputs
                    .first()
                    .is_some_and(|other| other.node_name == output.node_name)
        })
    {
        return conflict("physical output", String::from(output.node_name.as_str()));
    }
    Ok(())
}

fn validate_cell_ducking(cell: &Cell, channels: &[Channel]) -> Result<(), Error> {
    if let Some(ducking) = &cell.ducking {
        ducking.validate()?;
        if ducking.trigger_channel_id == cell.channel_id {
            return invalid("ducking", "a route cannot duck from itself");
        }
        if !channels
            .iter()
            .any(|item| item.id == ducking.trigger_channel_id)
        {
            return unknown(
                "Input Channel",
                String::from(ducking.trigger_channel_id.as_str()),
            );
        }
    }
    Ok(())
}

/// Whether `id` is already its own fold
/// ([`myxstream_core::ids::sanitise_id`] returns it unchanged): every byte
/// is in `[a-z0-9_]` and one is not `_`, so it is also non-empty. The fold
/// maps any other byte, character or surrounding whitespace to something
/// else and an id without an alphanumeric to `unnamed`, so this is the
/// same test without building the fold.
pub(crate) fn is_safe_id(id: &str) -> bool {
    id.bytes()
        .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_'))
        && id.bytes().any(|byte| byte != b'_')
}

fn validate_id(id: &str, field: &'static str) -> Result<(), Error> {
    if !is_safe_id(id) {
        return invalid(field, "must be a safe id");
    }
    Ok(())
}

fn validate_admission_id(id: &str, field: &'static str) -> Result<(), Error> {
    validate_id(id, field)?;
    if id.chars().count() > MAX_ID_LEN {
        return invalid(field, "must be at most 64 characters");
    }
    Ok(())
}

/// `ChannelIcon` apart from `letter`, the initial-letter icon
/// every icon member also accepts.
pub(crate) const CHANNEL_ICONS: [&str; 12] = [
    "music", "voice", "chat", "game", "system", "browser", "media", "call", "stream", "sfx",
    "alerts", "general",
];

/// `DeviceIcon` apart from `letter`.
pub(crate) const MIX_ICONS: [&str; 14] = [
    "speaker",
    "speakers-stereo",
    "headphones",
    "headset",
    "microphone",
    "earbuds",
    "interface",
    "display",
    "bluetooth",
    "webcam",
    "phone",
    "line",
    "capture",
    "virtual",
];

/// `Swatch` apart from `""`, which follows the icon or theme
/// default. The order is significant: it is [`least_used_swatch`]'s
/// tie-break order and `output_colour_for`'s index order.
pub(crate) const SWATCHES: [&str; 6] = ["red", "yellow", "green", "cyan", "blue", "magenta"];

/// The EQ band-type parameters in band order.
pub(crate) const EQ_BAND_TYPES: [&str; 6] = [
    "lowType",
    "midType",
    "highType",
    "band4Type",
    "band5Type",
    "band6Type",
];

/// The value ranges and discrete sets that both
/// `MixerModel::validate` and the codec's checks enforce, each side with
/// its own error mapping.
pub(crate) mod rules {
    use std::ops::RangeInclusive;

    use super::SEND_LEVEL_MAX;

    /// Channel, mix, stored output and attached output volume.
    pub(crate) const VOLUME: RangeInclusive<f64> = 0.0..=1.0;
    pub(crate) const BOOST_DB: RangeInclusive<f64> = 0.0..=12.0;
    /// A mix's desired and attached output delay.
    pub(crate) const OUTPUT_DELAY_MS: RangeInclusive<i64> = 0..=1000;
    pub(crate) const LIMITER_CEILING_DBTP: RangeInclusive<f64> = -6.0..=0.0;
    pub(crate) const LIMITER_RELEASE_MS: RangeInclusive<f64> = 1.0..=1000.0;
    pub(crate) const LOUDNESS_TARGET_LUFS: RangeInclusive<f64> = -30.0..=-10.0;
    /// A route's send level.
    pub(crate) const SEND_VOLUME: RangeInclusive<f64> = 0.0..=SEND_LEVEL_MAX;
    pub(crate) const BALANCE: RangeInclusive<i64> = -100..=100;
    pub(crate) const DUCKING_THRESHOLD_DBFS: RangeInclusive<f64> = -60.0..=0.0;
    pub(crate) const DUCKING_ATTENUATION_DB: RangeInclusive<f64> = 0.0..=36.0;
    pub(crate) const DUCKING_ATTACK_MS: RangeInclusive<i64> = 50..=2000;
    pub(crate) const DUCKING_HOLD_MS: RangeInclusive<i64> = 0..=5000;
    pub(crate) const DUCKING_RELEASE_MS: RangeInclusive<i64> = 100..=5000;
    /// Every EQ band type value.
    pub(crate) const EQ_BAND_TYPE_VALUES: [f64; 5] = [0.0, 1.0, 2.0, 3.0, 4.0];
    pub(crate) const EQ_BAND_COUNTS: [f64; 4] = [3.0, 4.0, 5.0, 6.0];
    /// The high- and low-pass `slopeDbOct` values.
    pub(crate) const FILTER_SLOPES: [f64; 3] = [6.0, 12.0, 24.0];
}

pub(crate) fn is_channel_icon(icon: &str) -> bool {
    icon == "letter" || CHANNEL_ICONS.contains(&icon)
}

pub(crate) fn is_mix_icon(icon: &str) -> bool {
    icon == "letter" || MIX_ICONS.contains(&icon)
}

pub(crate) fn is_swatch(colour: &str) -> bool {
    colour.is_empty() || SWATCHES.contains(&colour)
}

fn validate_colour(value: &str) -> Result<(), Error> {
    if is_swatch(value) {
        Ok(())
    } else {
        invalid("colour", "must be a known swatch or empty")
    }
}

fn validate_effects(effects: &[EffectConfig]) -> Result<(), Error> {
    if effects.len() > MAX_EFFECTS {
        return Err(Error::Limit {
            kind: "effect",
            limit: MAX_EFFECTS,
        });
    }
    let mut ids = BTreeSet::new();
    for effect in effects {
        effect.validate()?;
        if !ids.insert(effect.id.as_str()) {
            return conflict("effect id", String::from(effect.id.as_str()));
        }
    }
    Ok(())
}

/// The System channel's `pins` is always empty.
fn validate_system_pins(channel: &Channel) -> Result<(), Error> {
    if channel.id == SYSTEM_CHANNEL_ID && !channel.pins.is_empty() {
        return invalid("channel", "the System channel holds no pins");
    }
    Ok(())
}

fn validate_channel_admission(channel: &Channel) -> Result<(), Error> {
    validate_system_pins(channel)?;
    if !channel.source_node.is_empty() && !channel.pins.is_empty() {
        return invalid(
            "channel",
            "physical sources and application pins are mutually exclusive",
        );
    }
    if !is_channel_icon(&channel.icon) {
        return invalid("channel icon", "must be a known Input Channel icon");
    }
    let mut kinds = BTreeSet::new();
    for effect in &channel.effects {
        if !kinds.insert(effect.kind) {
            return conflict("effect kind", effect.kind.as_str().to_owned());
        }
    }
    Ok(())
}

fn validate_mix_admission(mix: &Mix) -> Result<(), Error> {
    if !is_mix_icon(&mix.icon) {
        return invalid("mix icon", "must be a known Output Channel icon");
    }
    if mix.virtual_name.trim().is_empty() {
        return invalid("virtual name", "must not be blank");
    }
    Ok(())
}

fn unique_ids<'a>(values: impl Iterator<Item = &'a str>, kind: &'static str) -> Result<(), Error> {
    let mut seen = BTreeSet::new();
    for value in values {
        if !seen.insert(value) {
            return conflict(kind, value.to_owned());
        }
    }
    Ok(())
}

/// `value` within `range`. Every bound is finite, so a NaN or infinite
/// value is outside too.
fn in_range<T>(value: T, range: &RangeInclusive<T>, field: &'static str) -> Result<(), Error>
where
    T: Copy + PartialOrd + std::fmt::Display,
{
    if range.contains(&value) {
        Ok(())
    } else {
        let (minimum, maximum) = (range.start(), range.end());
        invalid(field, format!("must be between {minimum} and {maximum}"))
    }
}

fn discrete(value: Option<f64>, allowed: &[f64], field: &'static str) -> Result<(), Error> {
    if value.is_some_and(|item| allowed.contains(&item)) {
        Ok(())
    } else {
        invalid(field, "has an unsupported discrete value")
    }
}

fn invalid<T>(field: &'static str, message: impl Into<String>) -> Result<T, Error> {
    Err(Error::Invalid {
        field,
        message: message.into(),
    })
}
fn unknown<T>(kind: &'static str, id: String) -> Result<T, Error> {
    Err(Error::Unknown { kind, id })
}
fn conflict<T>(kind: &'static str, id: String) -> Result<T, Error> {
    Err(Error::Conflict { kind, id })
}

/// Round a finite model value to the nearest integer, resolving ties to even.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "callers validate finite bounded inputs; `as` saturates and maps NaN to 0 otherwise"
)]
pub(crate) fn round_ties_even(value: f64) -> i64 {
    value.round_ties_even() as i64
}

/// Canonical ordered parameter specifications `(name, min, max, default)`.
#[must_use]
pub fn parameter_specs(kind: EffectKind) -> &'static [(&'static str, f64, f64, f64)] {
    match kind {
        EffectKind::Equalizer => &EQ,
        EffectKind::HighPass => &HIGH_PASS,
        EffectKind::LowPass => &LOW_PASS,
        EffectKind::NoiseGate => &NOISE_GATE,
        EffectKind::Compressor => &COMPRESSOR,
        EffectKind::DeEsser => &DE_ESSER,
    }
}

const EQ: [(&str, f64, f64, f64); 25] = [
    ("lowFreqHz", 40., 400., 120.),
    ("lowGainDb", -18., 18., 0.),
    ("lowQ", 0.1, 10., 0.707),
    ("midFreqHz", 200., 8000., 1000.),
    ("midGainDb", -18., 18., 0.),
    ("midQ", 0.1, 10., 1.),
    ("highFreqHz", 2000., 16000., 8000.),
    ("highGainDb", -18., 18., 0.),
    ("highQ", 0.1, 10., 0.707),
    ("lowType", 0., 4., 0.),
    ("midType", 0., 4., 1.),
    ("highType", 0., 4., 2.),
    ("bandCount", 3., 6., 3.),
    ("band4FreqHz", 20., 20000., 400.),
    ("band4GainDb", -18., 18., 0.),
    ("band4Q", 0.1, 10., 1.),
    ("band4Type", 0., 4., 1.),
    ("band5FreqHz", 20., 20000., 2500.),
    ("band5GainDb", -18., 18., 0.),
    ("band5Q", 0.1, 10., 1.),
    ("band5Type", 0., 4., 1.),
    ("band6FreqHz", 20., 20000., 12000.),
    ("band6GainDb", -18., 18., 0.),
    ("band6Q", 0.1, 10., 1.),
    ("band6Type", 0., 4., 1.),
];
const HIGH_PASS: [(&str, f64, f64, f64); 3] = [
    ("frequencyHz", 20., 1000., 80.),
    ("q", 0.1, 10., 0.707),
    ("slopeDbOct", 6., 24., 12.),
];
const LOW_PASS: [(&str, f64, f64, f64); 3] = [
    ("frequencyHz", 1000., 20000., 16000.),
    ("q", 0.1, 10., 0.707),
    ("slopeDbOct", 6., 24., 12.),
];
const NOISE_GATE: [(&str, f64, f64, f64); 5] = [
    ("openThresholdDbfs", -80., 0., -60.),
    ("closeThresholdDbfs", -80., 0., -66.),
    ("attackMs", 1., 1000., 10.),
    ("holdMs", 0., 5000., 100.),
    ("releaseMs", 10., 5000., 250.),
];
const COMPRESSOR: [(&str, f64, f64, f64); 6] = [
    ("thresholdDbfs", -60., 0., -18.),
    ("ratio", 1., 20., 4.),
    ("kneeDb", 0., 24., 6.),
    ("attackMs", 0.1, 200., 15.),
    ("releaseMs", 5., 2000., 120.),
    ("makeupDb", 0., 24., 0.),
];
const DE_ESSER: [(&str, f64, f64, f64); 6] = [
    ("splitHz", 500., 4000., 1500.),
    ("focusHz", 1000., 10000., 4000.),
    ("thresholdDbfs", -60., 0., -12.),
    ("ratio", 1., 20., 4.),
    ("attackMs", 0., 200., 10.),
    ("releaseMs", 0., 400., 30.),
];

impl MixerModel {
    /// The first-run model: the System channel only (name `System`,
    /// icon `system`, volume 1, every other field at its default), with the
    /// model's least-used swatch, ties broken by the injected `colour_tie`.
    #[must_use]
    pub fn first_run(colour_tie: usize) -> Self {
        let mut channel = Channel::new("system", "System");
        channel.icon = String::from("system");
        channel.colour = String::from(least_used_colour(&[], colour_tie));
        Self {
            channels: vec![channel],
            mixes: Vec::new(),
            cells: Vec::new(),
        }
    }
}

impl MixerModel {
    /// The device hot-plug reattach rule: in display
    /// order, a mix attached to a device that is no longer in
    /// `available_sinks` is detached (its desired output kept); a detached
    /// mix whose desired output is available is attached to it, unless the
    /// device is already claimed, either by a mix attached at the start of
    /// the pass or by an earlier mix in this pass. An empty sink set means
    /// "cannot inspect" and changes nothing. Returns the ids of the mixes
    /// that changed, in display order.
    pub fn reattach_outputs(&mut self, available_sinks: &BTreeSet<String>) -> Vec<String> {
        if available_sinks.is_empty() {
            return Vec::new();
        }
        self.reattach(|name| available_sinks.contains(name))
    }

    /// [`Self::reattach_outputs`] with `available` deciding which devices
    /// are present.
    pub(crate) fn reattach(&mut self, available: impl Fn(&str) -> bool) -> Vec<String> {
        let mut claimed: BTreeSet<String> = self
            .mixes
            .iter()
            .filter_map(|mix| mix.outputs.first())
            .map(|output| String::from(output.node_name.as_str()))
            .collect();
        let mut changed = Vec::new();
        for mix in &mut self.mixes {
            if let Some(output) = mix.outputs.first() {
                if !available(&output.node_name) {
                    claimed.remove(output.node_name.as_str());
                    mix.outputs.clear();
                    changed.push(String::from(mix.id.as_str()));
                }
            } else if !mix.desired_output.is_empty()
                && available(&mix.desired_output)
                && !claimed.contains(mix.desired_output.as_str())
            {
                mix.outputs = vec![OutputTarget {
                    node_name: String::from(mix.desired_output.as_str()),
                    volume: mix.output_volume,
                    delay_ms: mix.desired_output_delay_ms,
                }];
                claimed.insert(String::from(mix.desired_output.as_str()));
                changed.push(String::from(mix.id.as_str()));
            }
        }
        changed
    }
}

/// Ensure the reserved System channel exists, using an injected colour tie index.
///
/// # Errors
/// Returns an error if the inserted channel or route violates model invariants.
pub fn ensure_system_channel(model: &mut MixerModel, tie_index: usize) -> Result<bool, Error> {
    if model.channels.iter().any(|item| item.id == "system") || model.channels.len() >= MAX_CHANNELS
    {
        return Ok(false);
    }
    let mut channel = Channel::new("system", "System");
    channel.icon = String::from("system");
    channel.colour = String::from(least_used_colour(&model.channels, tie_index));
    model.apply(Operation::AddChannel(channel))?;
    let mix_ids: Vec<String> = model
        .mixes
        .iter()
        .map(|item| String::from(item.id.as_str()))
        .collect();
    for mix_id in mix_ids {
        if model.cells.len() >= MAX_CELLS {
            break;
        }
        model.apply(Operation::SetCell(Cell::new("system", mix_id)))?;
    }
    Ok(true)
}

#[cfg(test)]
mod round_ties_even_oracle;

#[cfg(test)]
mod apply_unguarded_oracle;

#[cfg(test)]
mod safe_id_oracle;

mod colours;
pub use colours::{least_used_colour, least_used_swatch, seed_missing_colours};
