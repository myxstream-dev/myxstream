//! Typed presentation a native (in-process) provider sends for one slot.
//!
//! Native and imported
//! providers share one contract; the native transport may carry typed
//! presentation commands that the plugin transport cannot express. The SDK
//! codec maps plugin messages only to the SDK command variants, so no plugin
//! can produce [`crate::events::OutputCommand::Present`]; deckd and the
//! renderer consume it for built-in slots (`LiveSlot`).

use myxstream_core::values::{ColorOrTheme, FaceBackground};
use serde::{Deserialize, Serialize};

/// The Timer reading shared by live key faces and authoring forms.
///
/// Seconds below one minute keep the existing `m:ss` form. Minute readings
/// keep two second digits; hour readings keep two minute digits and omit
/// seconds, including for compatible stored durations above one hour.
#[must_use]
pub fn format_timer_duration(seconds: u64) -> String {
    if seconds < 60 {
        return format!("0:{seconds:02}");
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        format!("{minutes}m {:02}s", seconds % 60)
    } else {
        format!("{}h {:02}m", minutes / 60, minutes % 60)
    }
}

/// Everything a native slot presents, sent whole whenever any part changes.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent wire flags describe orthogonal presentation properties"
)]
#[serde(rename_all = "camelCase")]
pub struct NativePresentation {
    /// The presented state index, unclamped; deckd clamps it to the
    /// control's authored states.
    pub state: u16,
    /// The readout line before "Show · State" hiding.
    pub readout: Option<String>,
    /// Whether `readout` differs from the action's resting presentation.
    /// A Bottom Deck-Key glyph gives a live readout exclusive use of its
    /// bar; resting labels leave that bar to the authored title.
    #[serde(default, skip_serializing_if = "is_false")]
    pub readout_live: bool,
    /// `false` for unavailable targets, unconfigured actions and the like.
    pub available: bool,
    /// The provider accepted this control for placement but still needs a
    /// required setting before it can run. Renderers add the shared corner
    /// warning.
    #[serde(default, skip_serializing_if = "is_false")]
    pub needs_setup: bool,
    /// A configured control or member has an unavailable target at rest.
    /// Adds the same corner mark with the authored Show Text setting.
    #[serde(default, skip_serializing_if = "is_false")]
    pub target_unavailable: bool,
    /// A provider-owned diagnostic that remains visible when the authored
    /// `Show · State` toggle is off. Deckd applies the unavailable
    /// background treatment without knowing the diagnostic vocabulary.
    #[serde(default, skip_serializing_if = "is_false")]
    pub diagnostic: bool,
    /// Short text for a transient failure in the result band.
    /// The slot's complete gesture report remains in `report`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_band: Option<String>,
    /// The slot's last gesture report (`LiveSlot.status`), also where the
    /// readout does not show it.
    pub report: Option<String>,
    /// Audio feedback (`LiveSlot.audio`).
    pub audio: Option<AudioFeedback>,
    /// A dial composition's position (`LiveSlot.dial`).
    pub dial: Option<DialPosition>,
    /// Presses ignored while this container is already running.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub busy_presses: u64,
    /// The identity a composition borrows from its active child.
    pub child: Option<ChildIdentity>,
    /// A dial composition whose face is assembled from child key faces.
    ///
    /// The payload names visual structure, not action ids: the provider
    /// chooses the layout and deckd remains provider-agnostic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_composition: Option<KeyComposition>,
    /// A Dial Stack member's complete authored state. The child identity
    /// remains available to the GUI row, but the parent state does not
    /// drive face composition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_state: Option<MemberState>,
    /// A dynamic face.
    pub face: Option<NativeFace>,
    /// The image reference the presented state is seeded with, as a whole
    /// (`glyph:<image>:<category role>` for a built-in), from the action's
    /// effective state list. A state whose stored
    /// image equals it, compared as whole strings, is at its default: an
    /// native key face (Clocks, World Clock, Mute, Volume key or Play Sound) then draws
    /// its native face; any
    /// other image is the state's own and replaces the whole key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_image: Option<String>,
}

impl NativePresentation {
    /// Both provider facts use the same setup mark.
    #[must_use]
    pub fn shows_setup_mark(&self) -> bool {
        self.needs_setup || self.target_unavailable
    }
}

/// A dial face assembled from ordinary key faces.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum KeyComposition {
    /// One selected key face beside its name and readout.
    Wheel {
        /// The selected child, absent while the wheel is empty.
        child: Option<Box<KeyFacePresentation>>,
    },
    /// Three fixed key-face slots in left, press, right order.
    Trigger {
        /// Each position is absent when that slot is empty.
        slots: [Option<Box<KeyFacePresentation>>; 3],
        /// Provider-owned captions in left, press, right order.
        captions: [TriggerCaption; 3],
        /// A container problem or a failure report, which replaces the
        /// three captions.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<String>,
        /// One transient, provider-owned success or failure frame.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        feedback: Option<TriggerFeedback>,
    },
}

/// The success spring: each sample's start in
/// milliseconds after the answer starts, and the tile's scale percentage.
/// The last sample is the rest.
pub const TRIGGER_SUCCESS_TIMELINE: [(u64, u16); 6] = [
    (0, 100),
    (40, 112),
    (90, 96),
    (150, 104),
    (210, 99),
    (250, 100),
];

/// The failure shake: each sample's start in
/// milliseconds after the answer starts, and the tile's horizontal offset in
/// device pixels. The last sample is the rest.
pub const TRIGGER_FAILURE_TIMELINE: [(u64, i8); 8] = [
    (0, 0),
    (45, -4),
    (90, 4),
    (135, -3),
    (180, 3),
    (225, -2),
    (270, 2),
    (300, 0),
];

/// The animation sample in effect `elapsed` after an answer started, as
/// `(scale percentage, device-pixel offset)`, or `None` once the timeline has
/// reached its rest sample. Device and mirror both play from this table.
#[must_use]
pub fn trigger_sample(failed: bool, elapsed: std::time::Duration) -> Option<(u16, i8)> {
    let elapsed = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
    if failed {
        timeline_sample(&TRIGGER_FAILURE_TIMELINE, elapsed).map(|offset| (100, offset))
    } else {
        timeline_sample(&TRIGGER_SUCCESS_TIMELINE, elapsed).map(|scale| (scale, 0))
    }
}

/// The latest sample started by `elapsed`, before the timeline's last (rest)
/// sample.
fn timeline_sample<T: Copy>(timeline: &[(u64, T)], elapsed: u64) -> Option<T> {
    let &(end, _) = timeline.last()?;
    if elapsed >= end {
        return None;
    }
    timeline
        .iter()
        .rev()
        .find(|(start, _)| *start <= elapsed)
        .map(|&(_, value)| value)
}

/// A bounded Action Trigger slot animation frame.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerFeedback {
    /// Provider-local identity of this bounded response sequence.
    pub generation: u64,
    /// The gesture's explicit result: the failure shake when true, else the
    /// success spring. It is fixed for the whole sequence.
    pub failed: bool,
    /// Left, press or right as 0, 1 or 2.
    pub slot: u8,
    /// Percentage scale around the tile centre (100 at rest).
    pub scale: u16,
    /// Whole-pixel horizontal displacement after scaling.
    pub offset_x: i8,
}

/// One Action Trigger column's caption.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerCaption {
    /// The caption text, drawn exactly as given.
    pub text: String,
    /// The turn direction mark drawn after an empty turn slot's word. It is
    /// never read from `text`, so a Title ending in a triangle keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark: Option<TurnMark>,
}

/// The direction an empty Trigger turn slot's caption points.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TurnMark {
    /// Turn left, drawn as a left-pointing triangle.
    Left,
    /// Turn right, drawn as a right-pointing triangle.
    Right,
}

/// The provider-owned live fields needed to draw one child as a key.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "availability, the two setup reasons and diagnostic precedence are independent"
)]
#[serde(rename_all = "camelCase")]
pub struct KeyFacePresentation {
    /// The child's live context when another provider owns it (a plugin
    /// child), whose runtime image the tile draws.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    /// The child state's presented index.
    pub state: u16,
    /// The child name used by the Wheel column or Trigger caption.
    pub label: String,
    /// Every authored field of the presented child state.
    pub appearance: MemberState,
    /// The child action's own readout.
    pub readout: Option<String>,
    /// Whether the child can currently run.
    pub available: bool,
    /// The child still needs a required setting before it can run.
    #[serde(default, skip_serializing_if = "is_false")]
    pub needs_setup: bool,
    /// The configured child's resting target is unavailable.
    #[serde(default, skip_serializing_if = "is_false")]
    pub target_unavailable: bool,
    /// A missing-child diagnostic which remains visible when Show State is off.
    #[serde(default, skip_serializing_if = "is_false")]
    pub diagnostic: bool,
    /// The child's typed dynamic key face, when it has one.
    pub face: Option<NativeFace>,
    /// The seeded state image used to distinguish a native default face from
    /// an authored replacement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_image: Option<String>,
    /// How an Action Wheel composes this child. The provider chooses this
    /// explicitly so deckd does not infer action identity.
    #[serde(default, skip_serializing_if = "WheelFace::is_card")]
    pub wheel_face: WheelFace,
}

/// The face an Action Wheel gives its selected child.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum WheelFace {
    /// The ordinary Wheel card with a key tile, name and readout.
    #[default]
    Card,
    /// The child's complete standalone dial face across the segment.
    StandaloneDial,
}

impl WheelFace {
    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde skip_serializing_if passes the field by reference"
    )]
    const fn is_card(&self) -> bool {
        matches!(self, Self::Card)
    }
}

/// An action catalogue declaration for a configured native key face.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum KeyFaceField {
    /// A Text face draws its own field around the text.
    FilledText,
}

/// The source of the old, unmarked state colour on a face.
/// Explicit backgrounds pass through every drawing mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LegacyFaceField {
    /// The ordinary state field, including the standalone Wheel segment.
    State,
    /// A native key face whose drawing is replaced by a chosen picture.
    NativeKey,
    /// A fill supplied by the drawing, such as a contracted dial or an SDK layout.
    Face,
}

impl LegacyFaceField {
    /// The field of a control with a possibly active L1 face contract.
    #[must_use]
    pub const fn for_control(
        controller: crate::Controller,
        contracted: bool,
        wheel: WheelFace,
    ) -> Self {
        if !contracted || matches!(wheel, WheelFace::StandaloneDial) {
            return Self::State;
        }
        match controller {
            crate::Controller::Keypad => Self::NativeKey,
            crate::Controller::Encoder | crate::Controller::Neo => Self::Face,
        }
    }

    /// The field of the text compositor's filled or free text.
    #[must_use]
    pub const fn for_text(fill: bool) -> Self {
        if fill { Self::Face } else { Self::State }
    }

    /// Whether the face reads the colour supplied by the state.
    #[must_use]
    pub const fn reads_state(self, chosen_image: bool) -> bool {
        match self {
            Self::State => true,
            Self::NativeKey => chosen_image,
            Self::Face => false,
        }
    }

    /// Select the state value read by the face. An ignored colour behaves
    /// like an unset value, leaving the action's face settings active.
    #[must_use]
    pub fn background(self, value: FaceBackground, chosen_image: bool) -> FaceBackground {
        if matches!(value, FaceBackground::Legacy(_)) && !self.reads_state(chosen_image) {
            FaceBackground::default()
        } else {
            value
        }
    }
}

/// The state-local title fields a Dial Stack member contributes to its
/// standalone face.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberTitle {
    /// The selected member state's title.
    pub text: String,
    /// The member state's Show title toggle.
    pub show: bool,
    /// The authored colour; Theme follows the effective deck palette.
    pub colour: ColorOrTheme,
    /// The member state's title font family.
    pub font_family: MemberFontFamily,
    /// The member state's title size.
    pub font_size: u16,
    /// The member state's bold flag.
    pub bold: bool,
    /// The member state's italic flag.
    pub italic: bool,
}

impl Default for MemberTitle {
    fn default() -> Self {
        Self {
            text: String::new(),
            show: true,
            colour: ColorOrTheme::Theme,
            font_family: MemberFontFamily::Sans,
            font_size: 18,
            bold: false,
            italic: false,
        }
    }
}

/// Every authored field of the state selected inside a Dial Stack.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberState {
    /// Title text and appearance.
    pub title: MemberTitle,
    /// The authored readout text.
    pub text: String,
    /// The member state's image reference.
    pub image: String,
    /// The member state's Show icon toggle.
    pub show_image: bool,
    /// The member state's Show state toggle.
    pub show_readout: bool,
    /// The authored ground colour; Theme follows the effective deck palette.
    pub background_colour: FaceBackground,
    /// Whether the state inherits the page or strip ground.
    pub inherit_background: bool,
    /// The member state's title position.
    pub alignment: MemberAlignment,
    /// The member state's icon scale.
    pub image_scale: u16,
    /// Horizontal chosen-image offset in percent of the control width.
    pub image_offset_x: i16,
    /// Vertical chosen-image offset in percent of the control height.
    pub image_offset_y: i16,
}

impl Default for MemberState {
    fn default() -> Self {
        Self {
            title: MemberTitle::default(),
            text: String::new(),
            image: String::new(),
            show_image: true,
            show_readout: true,
            background_colour: FaceBackground::default(),
            inherit_background: false,
            alignment: MemberAlignment::Middle,
            image_scale: 100,
            image_offset_x: 0,
            image_offset_y: 0,
        }
    }
}

/// A Dial Stack member title's vertical position.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MemberAlignment {
    /// Top edge.
    Top,
    /// Centred vertically.
    #[default]
    Middle,
    /// Bottom edge.
    Bottom,
}

/// A Dial Stack member title's renderer-independent font family.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MemberFontFamily {
    /// Sans serif.
    #[default]
    Sans,
    /// Serif.
    Serif,
    /// Monospaced.
    Mono,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires a shared-reference predicate"
)]
const fn is_false(value: &bool) -> bool {
    !*value
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires a shared-reference predicate"
)]
const fn is_zero_u64(value: &u64) -> bool {
    *value == 0
}

impl NativePresentation {
    /// Provider-owned redraw cadence for the dynamic face, if any.
    #[must_use]
    pub fn refresh_interval(&self) -> Option<std::time::Duration> {
        let own = match self.face.as_ref() {
            Some(NativeFace::Text { text, .. }) if text.starts_with("Timer ") => {
                Some(std::time::Duration::from_millis(500))
            }
            // The Infobar redraws on the wall clock instead.
            _ => None,
        };
        self.child_faces()
            .filter_map(|face| face_interval(face.face.as_ref()))
            .fold(own, |left, right| {
                Some(left.map_or(right, |left| left.min(right)))
            })
    }

    /// Provider-owned wall cadence of a Clock or World Clock face.
    #[must_use]
    pub fn clock_cadence(&self) -> Option<ClockCadence> {
        let own = match self.face.as_ref() {
            Some(NativeFace::Clock(face)) => Some(face.cadence()),
            Some(NativeFace::WorldClock(face)) => Some(face.cadence()),
            _ => None,
        };
        self.child_faces()
            .filter_map(|face| face_cadence(face.face.as_ref()))
            .fold(own, |left, right| {
                Some(
                    if left == Some(ClockCadence::Second) || right == ClockCadence::Second {
                        ClockCadence::Second
                    } else {
                        ClockCadence::Minute
                    },
                )
            })
    }

    fn child_faces(&self) -> Box<dyn Iterator<Item = &KeyFacePresentation> + '_> {
        match self.key_composition.as_ref() {
            Some(KeyComposition::Wheel { child }) => Box::new(child.iter().map(AsRef::as_ref)),
            Some(KeyComposition::Trigger { slots, .. }) => {
                Box::new(slots.iter().filter_map(Option::as_deref))
            }
            None => Box::new(std::iter::empty()),
        }
    }
}

fn face_interval(face: Option<&NativeFace>) -> Option<std::time::Duration> {
    match face {
        Some(NativeFace::Text { text, .. }) if text.starts_with("Timer ") => {
            Some(std::time::Duration::from_millis(500))
        }
        _ => None,
    }
}

fn face_cadence(face: Option<&NativeFace>) -> Option<ClockCadence> {
    match face {
        Some(NativeFace::Clock(face)) => Some(face.cadence()),
        Some(NativeFace::WorldClock(face)) => Some(face.cadence()),
        _ => None,
    }
}

/// `LiveSlot.audio`, in `ControlRow` units.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioFeedback {
    /// The target's volume.
    pub volume: Option<f64>,
    /// The target's mute; `true` while a momentary Mute holds it.
    pub muted: Option<bool>,
    /// Output targets: monitored.
    pub monitored: Option<bool>,
    /// Mix targets: routed.
    pub routed: Option<bool>,
}

/// A composition's selection.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DialPosition {
    /// The active child, 0-based.
    pub active_child: usize,
    /// How many children the composition has.
    pub children: usize,
}

/// The active child's identity on a composition's segment.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChildIdentity {
    /// The active SDK child's live context, when another provider owns it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    /// The child label, without its position suffix.
    pub title: String,
    /// The child action's glyph.
    pub image: String,
    /// The child's typed position in its composition.
    pub position: DialPosition,
}

/// The mixer target represented by an audio key face.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioKeyTarget {
    /// Mixer display name.
    pub name: String,
    /// Stable channel or device icon id.
    pub icon: String,
    /// Destination icon for a send target.
    #[serde(default)]
    pub destination_icon: Option<String>,
    /// How the target participates in the mixer.
    pub kind: AudioKeyTargetKind,
}

/// Audio target anatomy used by the Mute face.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AudioKeyTargetKind {
    /// Capture channel.
    Input,
    /// Playback channel.
    Output,
    /// Source-to-destination send.
    Send,
}

/// Volume-key operation shown in the badge.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum VolumeKeyAction {
    /// Increase by the configured amount.
    Increase,
    /// Decrease by the configured amount.
    Decrease,
    /// Set the configured absolute level.
    Set,
}

/// A dynamic face, drawn by the renderer from typed fields only.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum NativeFace {
    /// A number or short text in the Deck-Key anatomy (`compose_text_key`).
    Text {
        /// The text.
        text: String,
        /// The palette role.
        role: String,
        /// Whether this face paints the palette role as its own fill.
        #[serde(
            default = "text_face_fill_default",
            skip_serializing_if = "text_face_fill_is_default"
        )]
        fill: bool,
    },
    /// A running Timer: countdown in the glyph field and title in its band.
    TimerKey(TimerKeyFace),
    /// System Information and AI Usage's key anatomy.
    GaugeKey(Box<GaugeKeyFace>),
    /// A Clocks face, redrawn on its declared wall cadence.
    Clock(ClockFace),
    /// A World Clock face, redrawn on its declared wall cadence.
    WorldClock(WorldClockFace),
    /// The Volume dial family.
    VolumeDial(Box<VolumeDialFace>),
    /// A level control using the shared dial family without a measured meter.
    LevelDial(Box<LevelDialFace>),
    /// The Multimedia now-playing card.
    Multimedia(Box<MultimediaFace>),
    /// Mute key face.
    MuteKey {
        /// Resolved mixer target.
        target: AudioKeyTarget,
        /// Current mute state.
        muted: bool,
        /// Whether the target has readable, routed feedback.
        available: bool,
    },
    /// A configured Mute action's state-free contained preview.
    MutePreview {
        /// Resolved mixer target.
        target: AudioKeyTarget,
    },
    /// Volume key face.
    VolumeKey {
        /// Resolved mixer target.
        target: AudioKeyTarget,
        /// Configured operation.
        action: VolumeKeyAction,
        /// Operation amount or set level, in whole percent.
        amount: u8,
        /// Current target volume, 0…1.
        volume: f64,
        /// Current mute state.
        muted: bool,
        /// Whether the target has readable, routed feedback.
        available: bool,
    },
    /// Play Sound key face.
    SoundKey {
        /// Sound glyph or the generic play glyph for a user file.
        glyph: String,
        /// Built-in sound name or user-file base name.
        name: String,
    },
    /// A Deck-Key glyph the provider chooses at run time in place of the
    /// action's default state glyph, under the ordinary title and
    /// readout. It applies only while the slot's state image is the glyph
    /// reference `glyph:<replaces>:<role>[:<style>]`: the glyph id is
    /// swapped and the stored role and style are kept, unless `role` names
    /// one. Any other state image is the author's and is drawn instead.
    GlyphKey {
        /// The bundled glyph id to draw.
        glyph: String,
        /// A palette role that overrides the stored one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<String>,
        /// The default state glyph id this face replaces.
        replaces: String,
    },
    /// A Neo Infobar face. The renderer draws it with the page's display
    /// name and position and the wall clock, which deckd supplies.
    Infobar(InfobarFace),
}

impl NativeFace {
    /// The state or face field that supplies the key background.
    #[must_use]
    pub const fn key_field(&self) -> LegacyFaceField {
        match self {
            Self::Text { fill, .. } => LegacyFaceField::for_text(*fill),
            Self::GaugeKey(_)
            | Self::Clock(_)
            | Self::WorldClock(_)
            | Self::MuteKey { .. }
            | Self::MutePreview { .. }
            | Self::VolumeKey { .. }
            | Self::SoundKey { .. } => LegacyFaceField::NativeKey,
            _ => LegacyFaceField::State,
        }
    }
}

/// A compact system reading with an identity row, value and bottom band.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GaugeKeyFace {
    /// Small bundled glyph at top left.
    pub glyph: String,
    /// Face-provided title used while the authored title is empty.
    pub title: String,
    /// Main reading, or `-` for an unavailable state.
    pub reading: String,
    /// Bottom-band text.
    pub band: String,
    /// Optional right-aligned bottom-band amount.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Meter fill in whole percentage steps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meter: Option<u8>,
    /// Warning readings and meter fills use the theme red.
    #[serde(default)]
    pub warning: bool,
    /// Unavailable states use the dim treatment.
    #[serde(default)]
    pub available: bool,
    /// Whether the face draws a colour plate or the theme ground.
    #[serde(default = "default_transparent_background")]
    pub background: DialBackground,
    /// Palette role of the optional plate.
    #[serde(default = "default_plate_colour")]
    pub plate_colour: String,
}

/// The running Timer key treatment selected in the Timer settings.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimerKeyFace {
    /// Formatted remaining time.
    pub reading: String,
    /// How the countdown field is grounded.
    #[serde(default)]
    pub background: TimerBackground,
    /// Palette role of the plate when one is drawn.
    #[serde(default = "default_plate_colour")]
    pub plate_colour: String,
}

/// A running Timer key's field treatment.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TimerBackground {
    /// The resting glyph's own themed field colour and lower bar.
    #[default]
    Themed,
    /// An explicitly selected palette-role plate.
    Plate,
    /// The ordinary key ground.
    Transparent,
}

const fn text_face_fill_default() -> bool {
    true
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires a reference predicate"
)]
fn text_face_fill_is_default(fill: &bool) -> bool {
    *fill
}

fn default_plate_colour() -> String {
    String::from("key_ground")
}

fn default_level_colour() -> String {
    String::from("yellow")
}

const fn default_level_face() -> VolumeFace {
    VolumeFace::V1
}

const fn default_transparent_background() -> DialBackground {
    DialBackground::Transparent
}

/// A Volume dial face from the selected family.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum VolumeFace {
    /// V1, fader strip.
    V1,
    /// V2, arc and inner meter ring.
    V2,
    /// V3, segmented meter with fader notch.
    #[default]
    V3,
    /// V4, big number and hairline meter.
    V4,
}

/// A dial face's treatment of the touch-strip wall.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DialBackground {
    /// An opaque inset plate.
    #[default]
    Plate,
    /// A face which yields to the wall beneath it.
    Transparent,
}

/// Typed content and per-dial settings of a Volume face.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VolumeDialFace {
    /// The target's name, or `Choose a channel` while unconfigured.
    pub name: String,
    /// The mixer model's channel or mix icon; for a send, its source's.
    #[serde(default)]
    pub icon: Option<String>,
    /// A listed or retained send's destination icon. The face then draws
    /// the source → destination icon pair in place of the send's name.
    #[serde(default)]
    pub destination_icon: Option<String>,
    /// The mixer model's channel or mix colour role.
    #[serde(default)]
    pub role: Option<String>,
    /// The target's set volume.
    pub volume: Option<f64>,
    /// Whether the target is muted.
    pub muted: bool,
    /// Whether the target is available.
    pub available: bool,
    /// The live meter in 0…24 steps. Authoring previews leave it absent.
    #[serde(default)]
    pub level: Option<u8>,
    /// The selected member of the face family.
    #[serde(default)]
    pub face: VolumeFace,
    /// Whether the face carries its own plate or yields to the strip.
    #[serde(default)]
    pub background: DialBackground,
    /// The deck-palette role used by the plate.
    #[serde(default = "default_plate_colour")]
    pub plate_colour: String,
}

/// Typed content and per-dial settings of a level control face.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LevelDialFace {
    /// The control's name.
    pub name: String,
    /// The glyph selected for the current value band.
    #[serde(default)]
    pub icon: Option<String>,
    /// The current whole-percent value, absent while unavailable.
    pub value: Option<u8>,
    /// The selected member of the shared face family.
    #[serde(default = "default_level_face")]
    pub face: VolumeFace,
    /// Whether the face carries its own plate or yields to the strip.
    #[serde(default)]
    pub background: DialBackground,
    /// The deck-palette role used by the plate.
    #[serde(default = "default_plate_colour")]
    pub plate_colour: String,
    /// The deck-palette role used by the glyph and lit control.
    #[serde(default = "default_level_colour")]
    pub level_colour: String,
    /// Whether the value is available.
    pub available: bool,
}

/// The live state shown by the Multimedia dial.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MultimediaState {
    /// No MPRIS player is known.
    #[default]
    None,
    /// The active player is playing.
    Playing,
    /// The active player is paused or stopped.
    Paused,
    /// A forward turn, shown for 600 ms.
    Next,
    /// A backward turn, shown for 600 ms.
    Previous,
}

/// One face text line with generic dial-animation metadata.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FaceLine {
    /// The bounded line content.
    pub text: String,
    /// Whether an overflowing dial line scrolls instead of being elided.
    #[serde(default)]
    pub scrolling: bool,
}

impl FaceLine {
    /// Constructs a line with an explicit scrolling flag.
    #[must_use]
    pub const fn new(text: String, scrolling: bool) -> Self {
        Self { text, scrolling }
    }
}

/// Typed content of the Multimedia now-playing card.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MultimediaFace {
    /// Bounded `xesam:title` text.
    pub title: FaceLine,
    /// Bounded first `xesam:artist` text.
    pub artist: FaceLine,
    /// The active player's short name.
    pub player: String,
    /// Playback or transient turn state.
    pub state: MultimediaState,
    /// Whether the face carries its own plate or yields to the strip.
    #[serde(default)]
    pub background: DialBackground,
    /// The deck-palette role used by the plate.
    #[serde(default = "default_plate_colour")]
    pub plate_colour: String,
}

impl Default for MultimediaFace {
    fn default() -> Self {
        Self {
            title: FaceLine::default(),
            artist: FaceLine::default(),
            player: String::new(),
            state: MultimediaState::None,
            background: DialBackground::Plate,
            plate_colour: default_plate_colour(),
        }
    }
}

/// The Infobar face's style.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum InfobarStyle {
    /// Digital: sans time at the left.
    #[default]
    Digital,
    /// Digital Thin: the thin-weight time.
    Thin,
    /// Dot Matrix: 5 × 7 dots, centred.
    Dots,
    /// Analogue: a dial at the left with the time beside it.
    Analogue,
    /// Terminal: monospace with an accent chevron and progress rule.
    Terminal,
}

impl InfobarStyle {
    /// The style's own touch tint, used while `touchTint` is the style
    /// default.
    #[must_use]
    pub const fn default_tint(self) -> &'static str {
        match self {
            Self::Digital | Self::Analogue | Self::Terminal => "accent",
            Self::Thin => "fg_bright",
            Self::Dots => "orange",
        }
    }

    /// The style's own time colour, used while `timeColour` is the style
    /// default: the agreed mock-up draws Dot Matrix orange.
    #[must_use]
    pub const fn default_time_colour(self) -> &'static str {
        match self {
            Self::Dots => "orange",
            Self::Digital | Self::Thin | Self::Analogue | Self::Terminal => "fg_bright",
        }
    }

    /// Whether the style has room for the date and the page name; the
    /// dot-matrix style centres the time and uses the
    /// indicator only.
    #[must_use]
    pub const fn shows_date(self) -> bool {
        !matches!(self, Self::Dots)
    }
}

/// The page indicator (`pageIndicator`).
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PageIndicator {
    /// No indicator.
    None,
    /// `N of M`.
    Count,
    /// One pip per page, the current one lit.
    #[default]
    Pips,
}

/// A Neo Infobar face: the components of the built-in "Clock and pages"
/// action. [`InfobarFace::default`] is the face of the action's default
/// settings, which a new Neo page's "Clock and pages" starts with
/// (an empty slot is a blank window, not this face).
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is one independent component of the Infobar form"
)]
pub struct InfobarFace {
    /// The style.
    pub style: InfobarStyle,
    /// The time is shown.
    pub show_time: bool,
    /// Seconds are shown.
    pub show_seconds: bool,
    /// 24-hour time.
    pub hour24: bool,
    /// The weekday and date are shown.
    pub show_date: bool,
    /// The page's display name is shown.
    pub show_page_name: bool,
    /// The page indicator.
    pub page_indicator: PageIndicator,
    /// The IANA zone shown, `None` for this computer's.
    pub zone: Option<String>,
    /// Palette role of the time.
    pub time_colour: String,
    /// Palette role of the date and the page name.
    pub date_colour: String,
    /// Palette role of both touch points, already resolved from the style
    /// default.
    pub touch_tint: String,
}

impl Default for InfobarFace {
    fn default() -> Self {
        let style = InfobarStyle::default();
        Self {
            style,
            show_time: true,
            show_seconds: false,
            hour24: true,
            show_date: false,
            show_page_name: true,
            page_indicator: PageIndicator::default(),
            zone: None,
            time_colour: String::from(style.default_time_colour()),
            date_colour: String::from("fg_dim"),
            touch_tint: String::from(style.default_tint()),
        }
    }
}

/// How often an Infobar face changes on the wall clock.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InfobarCadence {
    /// Nothing on the face follows the clock.
    Never,
    /// The face changes at each wall-clock minute.
    Minute,
    /// The face changes at each wall-clock second.
    Second,
}

impl InfobarFace {
    /// When the face must be redrawn. A date changes only at a minute
    /// boundary, so a date-only face is a minute face too.
    #[must_use]
    pub const fn cadence(&self) -> InfobarCadence {
        if self.show_time && self.show_seconds {
            InfobarCadence::Second
        } else if self.show_time || (self.show_date && self.style.shows_date()) {
            InfobarCadence::Minute
        } else {
            InfobarCadence::Never
        }
    }
}

/// How many quantised steps the live level arc has.
pub const LEVEL_STEPS: u8 = 24;

/// A Clocks face (`clock_faces.render_key` / `render_strip`).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is one independent option of the frozen Clocks form"
)]
pub struct ClockFace {
    /// The face design (`classic`, `minimal`, … `dots`).
    pub design: String,
    /// The IANA zone shown, `None` for this computer's.
    pub zone: Option<String>,
    /// The selected zone caption.
    pub label: String,
    /// A running dial timer, which outranks the caption and authored title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timer: Option<ClockTimer>,
    /// The dial timer expired and owns the caption slot for ten seconds.
    #[serde(default)]
    pub timer_done: bool,
    /// The dial wall treatment; clocks default to a yielding panel.
    #[serde(default = "default_transparent_background")]
    pub background: DialBackground,
    /// Palette role of an opaque plate or transparent wall panel.
    #[serde(default = "default_plate_colour")]
    pub plate_colour: String,
    /// The date is shown (the setting, toggled by push/tap).
    pub show_date: bool,
    /// Seconds are shown.
    pub show_seconds: bool,
    /// The analogue dial is drawn (classic designs).
    pub show_face: bool,
    /// Colons flash (digital designs).
    pub flash_colons: bool,
    /// Colons are left out (segment designs).
    pub strip_colons: bool,
    /// The weekday is shown.
    pub show_weekday: bool,
    /// 12-hour time.
    pub hour12: bool,
    /// Palette role of the time.
    pub time_colour: String,
    /// Palette role of the date.
    pub date_colour: String,
    /// Palette role of the dial.
    pub face_colour: String,
}

/// The stable wall deadline of a running Clock dial timer.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClockTimer {
    /// Milliseconds since the Unix epoch when the countdown reaches zero.
    pub deadline_unix_millis: i64,
}

/// A clock face's wall-clock redraw cadence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClockCadence {
    /// The face changes at each wall-clock minute.
    Minute,
    /// The face changes at each wall-clock second.
    Second,
}

impl ClockFace {
    /// Seconds, flashing colons and a running dial timer change each second.
    #[must_use]
    pub fn cadence(&self) -> ClockCadence {
        if self.show_seconds || self.flash_colons || self.timer.is_some() {
            ClockCadence::Second
        } else {
            ClockCadence::Minute
        }
    }
}

/// A World Clock face (`render_world_clock`; the classic strip on a dial).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is one independent option of the frozen World Clock form"
)]
pub struct WorldClockFace {
    /// The IANA zone shown, `None` for this computer's.
    pub zone: Option<String>,
    /// The caption (`"Local"` on a dial when empty).
    pub label: String,
    /// The dial wall treatment; clocks default to a yielding panel.
    #[serde(default = "default_transparent_background")]
    pub background: DialBackground,
    /// Palette role of an opaque plate or transparent wall panel.
    #[serde(default = "default_plate_colour")]
    pub plate_colour: String,
    /// The date is shown (dial push/tap).
    pub show_date: bool,
    /// Seconds are shown.
    pub long_time: bool,
    /// 12-hour time.
    pub hour12: bool,
    /// Palette role of the icon.
    pub icon_colour: String,
    /// Hour ticks are drawn.
    pub show_ticks: bool,
}

impl WorldClockFace {
    /// A World Clock changes each second only while it shows seconds.
    #[must_use]
    pub const fn cadence(&self) -> ClockCadence {
        if self.long_time {
            ClockCadence::Second
        } else {
            ClockCadence::Minute
        }
    }
}
