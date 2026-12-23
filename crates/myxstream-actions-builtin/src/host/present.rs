//! What each slot presents, and the commands that carry it.

//! [`slot`] assembles live presentations, [`composition`] projects the
//! Wheel and Trigger children and [`projections`] builds action-specific faces.

mod composition;
mod projections;
mod slot;

pub(super) use composition::{CompositionSources, key_composition};
pub(super) use projections::{
    ai_usage_face, authoring_clock_face, clock_face, infobar_face, key_face, multimedia_face,
    posed_key_face, system_information_face, world_clock_face,
};

use projections::{audio_target_name, volume_key_action};

use myxstream_actions::{
    Settings,
    manifest::Catalogue,
    presentation::{
        AudioFeedback, DialBackground, LevelDialFace, NativeFace, TimerBackground, TimerKeyFace,
        VolumeDialFace, VolumeFace, VolumeKeyAction,
    },
};
use myxstream_deck_model::containers::{ChildSlot, SwitchList};
use serde_json::Value;

use super::{
    context::{Child, Context, Momentary, Validity},
    outcome,
    run::{is_audio, is_handler, is_system},
    services::{AudioTargetAppearance, ControlRow, ControlRows, DisplayState, HostSnapshot},
    target_device,
};
use crate::manifests::{ActionKind, ids};

/// A control's live feedback.
#[derive(Clone, Debug, Default)]
pub(super) struct Feedback<'rows> {
    available: bool,
    status: String,
    live: bool,
    state: Option<u16>,
    row: Option<&'rows ControlRow>,
}

fn failure_withdraws_face(kind: ActionKind) -> bool {
    matches!(kind, ActionKind::AudioMute | ActionKind::AudioVolume)
}

impl Feedback<'_> {
    pub(super) fn new(available: bool, status: impl Into<String>) -> Self {
        Self {
            available,
            status: status.into(),
            live: false,
            state: None,
            row: None,
        }
    }

    pub(super) fn live(available: bool, status: impl Into<String>) -> Self {
        Self {
            live: true,
            ..Self::new(available, status)
        }
    }

    pub(super) fn with_live(mut self, live: bool) -> Self {
        self.live = live;
        self
    }

    fn with_state(mut self, state: u16) -> Self {
        self.state = Some(state);
        self
    }

    pub(super) fn status(&self) -> &str {
        &self.status
    }
}

/// The control a presentation reads: the context's own action or a child.
struct View<'a> {
    kind: Option<ActionKind>,
    missing: bool,
    /// A present plugin child: its own provider runs it and owns its status.
    external: bool,
    settings: &'a Validity,
    /// Its two-state memory.
    state: u16,
    /// Its countdown owner.
    owner: &'a str,
    /// Controller used to validate the settings.
    controller: myxstream_actions::Controller,
    /// Whether the presentation uses the dial face.
    dial: bool,
}

fn missing_diagnostic(readout: Option<&str>) -> bool {
    matches!(readout, Some(outcome::MISSING | outcome::MISSING_ACTION))
}

/// Whether a momentary Mute shows its hold: at once while its own mute is
/// on its way, then only while the target reads muted.
fn held(context: &Context, rows: &ControlRows) -> bool {
    match &context.memory.momentary {
        Momentary::Held(hold) => {
            !hold.settled || rows.row(&hold.target).and_then(|row| row.muted) == Some(true)
        }
        _ => false,
    }
}

/// The state an audio action or child presents from its feedback.
fn presented_state(view: &View<'_>, feedback: &Feedback<'_>, held: bool) -> u16 {
    if held {
        return 1;
    }
    let row = feedback.row;
    let flag = match view.kind {
        Some(ActionKind::AudioMute) => row.and_then(|row| row.muted),
        Some(kind) if is_handler(kind) => return view.state,
        _ => return 0,
    };
    u16::from(flag == Some(true))
}

/// A plain audio action's readout.
fn plain_readout(
    catalogue: &Catalogue,
    view: &View<'_>,
    feedback: &Feedback<'_>,
    held: bool,
) -> String {
    let row = feedback.row;
    if row.is_none()
        && matches!(
            feedback.status.as_str(),
            outcome::CHOOSE_CHANNEL | outcome::CONFIGURE_TARGET
        )
    {
        // clone: the returned readout owns the actor's retained status text.
        return feedback.status.clone();
    }
    match view.kind {
        Some(ActionKind::AudioMute) if held => String::from(outcome::MUTED_HELD),
        Some(ActionKind::AudioVolume)
            if view.controller == myxstream_actions::Controller::Keypad
                && view
                    .settings
                    .settings()
                    .is_some_and(|settings| volume_shows_action(catalogue, settings)) =>
        {
            let Some(settings) = view.settings.settings() else {
                // clone: the returned readout owns the actor's retained status text.
                return feedback.status.clone();
            };
            let (action, amount) = volume_key_action(settings);
            let prefix = match action {
                VolumeKeyAction::Decrease => "-",
                VolumeKeyAction::Set => "=",
                VolumeKeyAction::Increase => "+",
            };
            format!("{prefix}{amount}%")
        }
        Some(ActionKind::AudioMute | ActionKind::AudioVolume) => level_text(
            feedback.available,
            row.and_then(|row| row.volume),
            row.and_then(|row| row.muted),
        ),
        // clone: the readout is an owned text.
        _ => feedback.status.clone(),
    }
}

pub(super) fn volume_shows_action(catalogue: &Catalogue, settings: &Settings) -> bool {
    if let Some(shows) = settings.get("shows").and_then(Value::as_str) {
        return shows == "action";
    }
    catalogue
        .manifests
        .iter()
        .flat_map(|manifest| &manifest.actions)
        .find(|action| action.uuid.as_str() == ids::AUDIO_VOLUME)
        .and_then(|action| action.extension.as_ref())
        .and_then(|extension| extension.schema().ok())
        .and_then(|schema| {
            schema
                .fields()
                .iter()
                .find(|field| field.key.as_deref() == Some("shows"))
                .and_then(|field| field.effective_default(settings))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .as_deref()
        == Some("action")
}

/// `LiveSlot.audio` for an audio action.
fn audio(kind: Option<ActionKind>, feedback: &Feedback<'_>, held: bool) -> Option<AudioFeedback> {
    let kind = kind?;
    if !matches!(kind, ActionKind::AudioMute | ActionKind::AudioVolume) {
        return None;
    }
    let row = feedback.row;
    Some(AudioFeedback {
        volume: row.and_then(|row| row.volume),
        muted: if held {
            Some(true)
        } else {
            row.and_then(|row| row.muted)
        },
        monitored: row.and_then(|row| row.monitored),
        routed: row.and_then(|row| row.routed),
    })
}

fn active(context: &Context) -> usize {
    let count = context.composition_children().len();
    if context.memory.active_child < count {
        context.memory.active_child
    } else {
        0
    }
}

fn composition_child(context: &Context) -> Option<&Child> {
    context.composition_children().get(active(context))
}

fn child_view<'a>(context: &'a Context, child: &'a Child) -> View<'a> {
    View {
        kind: child.kind,
        missing: child.missing,
        external: child.external,
        settings: &child.settings,
        state: context
            .memory
            .child_state
            .get(&child.id)
            .copied()
            .unwrap_or(0),
        owner: &child.id,
        controller: child.controller,
        dial: child.controller == myxstream_actions::Controller::Encoder,
    }
}

/// What to call an untitled composition child.
fn child_label(child: &Child, rows: &ControlRows) -> String {
    let Some(settings) = child.settings.settings() else {
        return String::new();
    };
    if child.kind == Some(ActionKind::Navigate) {
        return match settings.get("destination").and_then(Value::as_str) {
            Some("page") => String::from("Page"),
            Some(destination) => {
                let mut characters = destination.chars();
                characters.next().map_or_else(String::new, |first| {
                    first
                        .to_uppercase()
                        .chain(characters.flat_map(char::to_lowercase))
                        .collect()
                })
            }
            None => String::new(),
        };
    }
    settings
        .get("target")
        .and_then(Value::as_object)
        .and_then(|target| rows.row(target))
        // clone: the face owns the target name.
        .map(|row| row.name.clone())
        .unwrap_or_default()
}

/// The zone a clock slot shows and its fallback caption. The renderer
/// replaces this one caption with the authored Title when it is non-empty;
/// the provider never creates a second line.
fn zone_caption(settings: &myxstream_actions::Settings, state: u16) -> (Option<String>, String) {
    let Some(zones) = settings
        .get("zones")
        .and_then(Value::as_array)
        .filter(|zones| !zones.is_empty())
    else {
        return (None, String::new());
    };
    let index = usize::from(state >> 1) % zones.len();
    let Some(row) = zones.get(index) else {
        return (None, String::new());
    };
    let zone = row.get("zone").and_then(Value::as_str).unwrap_or_default();
    let name = row.get("name").and_then(Value::as_str).unwrap_or_default();
    let caption = if name.is_empty() {
        zone.rsplit('/')
            .next()
            .unwrap_or_default()
            .replace('_', " ")
            .to_uppercase()
    } else {
        name.to_owned()
    };
    (Some(zone.to_owned()), caption)
}

/// Timer reading: `m:ss`, `Mm SSs`, then `Hh MMm`.
pub(crate) fn countdown_text(left: std::time::Duration) -> String {
    let seconds = left.as_millis().div_ceil(1000);
    let seconds = u64::try_from(seconds).unwrap_or(u64::MAX);
    myxstream_actions::presentation::format_timer_duration(seconds)
}

pub(super) fn timer_key_face(settings: &Settings, reading: String) -> NativeFace {
    NativeFace::TimerKey(TimerKeyFace {
        reading,
        background: match settings.get("background").and_then(Value::as_str) {
            Some("plate") => TimerBackground::Plate,
            Some("transparent") => TimerBackground::Transparent,
            _ => TimerBackground::Themed,
        },
        plate_colour: role(settings, "plateColour", "key_ground"),
    })
}

fn non_empty(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

fn own_readout(settings: &Validity, text: String) -> Option<String> {
    (!(matches!(settings, Validity::Unconfigured(_)) && text == outcome::CONFIGURE_ACTION))
        .then_some(text)
        .and_then(non_empty)
}

/// A handler action's live readout, from the host snapshot.
fn handler_feedback(
    context: &Context,
    kind: ActionKind,
    settings: &Settings,
    host: &HostSnapshot,
) -> Feedback<'static> {
    if is_system(kind) {
        return super::system::feedback(context, kind, settings, host);
    }
    let deck = host.device(target_device(context.device.as_str(), settings));
    match kind {
        ActionKind::Brightness => match deck {
            Some(deck) if deck.display != DisplayState::Awake => Feedback::new(true, ""),
            Some(deck) => match context.memory.brightness_feedback {
                Some((value, _)) => Feedback::live(true, format!("{value}%")),
                None => Feedback::new(deck.brightness.is_some(), ""),
            },
            None => Feedback::new(false, ""),
        },
        ActionKind::BrightnessDial => match deck {
            Some(deck) => deck.brightness.map_or_else(
                || Feedback::new(false, ""),
                |value| Feedback::live(true, format!("{value}%")),
            ),
            None => Feedback::new(false, ""),
        },
        ActionKind::Display => {
            let target = target_device(context.device.as_str(), settings);
            if let Some(deck) = host.device(target).filter(|deck| deck.connected) {
                Feedback::new(true, deck.display.label())
            } else {
                Feedback::new(false, "Device not connected")
            }
        }
        ActionKind::VirtualToggle => {
            let target = settings
                .get("device")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if target.is_empty() {
                Feedback::new(false, "Choose a deck")
            } else if let Some(visible) = super::system::virtual_deck_visibility(settings, host) {
                Feedback::new(true, if visible { "Shown" } else { "Hidden" })
                    .with_live(visible)
                    .with_state(u16::from(!visible))
            } else if host.devices_listed {
                Feedback::new(false, "Not found")
            } else {
                Feedback::new(true, "")
            }
        }
        ActionKind::PageIndicator => match deck.and_then(|deck| deck.page) {
            Some((position, count)) => Feedback::live(true, format!("{position}/{count}")),
            None => Feedback::live(true, "No page"),
        },
        _ => Feedback::new(true, ""),
    }
}

/// `"Muted"`, `"NN%"` or `"Unavailable"`.
fn level_text(available: bool, volume: Option<f64>, muted: Option<bool>) -> String {
    match volume {
        Some(volume) if available => {
            if muted == Some(true) {
                String::from("Muted")
            } else {
                format!("{}%", percent(volume))
            }
        }
        _ => String::from("Unavailable"),
    }
}

/// A volume as a whole percent, rounded half to even.
fn percent(volume: f64) -> i64 {
    let rounded = (volume * 100.0).round_ties_even();
    if rounded.is_finite() && rounded.abs() < 1e15 {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "the value is finite, integral and well inside i64"
        )]
        let whole = rounded as i64;
        whole
    } else {
        0
    }
}

fn flag(settings: &Settings, key: &str) -> bool {
    settings.get(key).and_then(Value::as_bool) == Some(true)
}

fn dial_background(settings: &Settings) -> DialBackground {
    match settings.get("background").and_then(Value::as_str) {
        Some("plate") => DialBackground::Plate,
        _ => DialBackground::Transparent,
    }
}

fn role(settings: &Settings, key: &str, default: &str) -> String {
    settings
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or(default)
        .to_owned()
}

fn gauge_plate_colour(settings: &Settings) -> String {
    settings
        .get("plateColour")
        .and_then(Value::as_str)
        .filter(|value| myxstream_core::values::DeckColourRole::parse(value).is_some())
        .unwrap_or("cyan")
        .to_owned()
}

/// The Volume dial face used by an authoring preview. It reads the latest
/// audio row and mixer-model appearance without inventing a live meter.
pub(super) fn authoring_volume_face(
    settings: &Settings,
    rows: &ControlRows,
    host: &HostSnapshot,
) -> NativeFace {
    let target = settings.get("target").and_then(Value::as_object);
    if target.is_none() {
        return unconfigured_volume_face(settings);
    }
    let row = target
        .and_then(|target| rows.row(target))
        .filter(|_| rows.connected);
    let available = row.is_some_and(|row| row.available);
    let appearance = target.and_then(|target| host.audio_target(target));
    let muted = row.and_then(|row| row.muted) == Some(true);
    let name = target.and_then(|_| audio_target_name(appearance, row, rows, host));
    volume_face(settings, row, name, appearance, available, muted, None)
}

/// The Brightness dial face used by live and authoring composition.
pub(super) fn level_dial_face(settings: &Settings, value: Option<u8>) -> NativeFace {
    let face = match settings.get("face").and_then(Value::as_str) {
        Some("v2") => VolumeFace::V2,
        Some("v3") => VolumeFace::V3,
        Some("v4") => VolumeFace::V4,
        _ => VolumeFace::V1,
    };
    let background = match settings.get("background").and_then(Value::as_str) {
        Some("transparent") => DialBackground::Transparent,
        _ => DialBackground::Plate,
    };
    let icon = value.map_or("brightness-medium", |value| match value {
        0..=33 => "brightness-low",
        34..=66 => "brightness-medium",
        _ => "brightness-high",
    });
    NativeFace::LevelDial(Box::new(LevelDialFace {
        name: String::from("Brightness"),
        icon: Some(String::from(icon)),
        value,
        face,
        background,
        plate_colour: role(settings, "plateColour", "key_ground"),
        level_colour: role(settings, "levelColour", "yellow"),
        available: value.is_some(),
    }))
}

/// An unconfigured Volume dial: the chosen face, background and
/// plate colour, dimmed, reading `Choose a channel`, with no level, readout
/// or notch. The stored settings are unvalidated, so only known options are
/// read; any other value is the default.
fn unconfigured_volume_face(stored: &Settings) -> NativeFace {
    let mut chosen = Settings::new();
    for (key, options) in [
        ("face", &["v1", "v2", "v3", "v4"][..]),
        ("background", &["plate", "transparent"][..]),
    ] {
        if let Some(value) = stored
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| options.contains(value))
        {
            chosen.insert(key.to_owned(), Value::from(value));
        }
    }
    if let Some(role) = stored
        .get("plateColour")
        .and_then(Value::as_str)
        .and_then(myxstream_core::values::DeckColourRole::parse)
    {
        chosen.insert("plateColour".to_owned(), Value::from(role.as_str()));
    }
    volume_face(&chosen, None, None, None, false, false, None)
}

/// A Volume dial face. `name` is [`audio_target_name`] for a configured
/// target: `Volume` stands in only when no name was ever known and audiod
/// has not listed; an unconfigured dial reads `Choose a channel`.
fn volume_face(
    settings: &Settings,
    row: Option<&ControlRow>,
    name: Option<String>,
    appearance: Option<&AudioTargetAppearance>,
    available: bool,
    muted: bool,
    level: Option<u8>,
) -> NativeFace {
    let face = match settings.get("face").and_then(Value::as_str) {
        Some("v1") => VolumeFace::V1,
        Some("v2") => VolumeFace::V2,
        Some("v4") => VolumeFace::V4,
        _ => VolumeFace::V3,
    };
    let background = match settings.get("background").and_then(Value::as_str) {
        Some("transparent") => DialBackground::Transparent,
        _ => DialBackground::Plate,
    };
    let target = settings.get("target").and_then(Value::as_object);
    // A configured target shows its listed or retained icon, available or
    // not; with no appearance known (`Missing channel`, `Volume`) it shows
    // its kind's channel glyph, as the audio keys do. An unconfigured dial
    // shows none.
    let kind_glyph = match target
        .and_then(|target| target.get("kind"))
        .and_then(Value::as_str)
    {
        Some("input") => "microphone",
        Some("output") => "speaker",
        _ => "general",
    };
    NativeFace::VolumeDial(Box::new(VolumeDialFace {
        name: if target.is_some() {
            name.unwrap_or_else(|| String::from("Volume"))
        } else {
            String::from("Choose a channel")
        },
        icon: target.map(|_| {
            String::from(appearance.map_or(kind_glyph, |appearance| appearance.icon.as_str()))
        }),
        // A listed or retained send draws its icon pair.
        destination_icon: appearance
            .and_then(|appearance| appearance.destination_icon.as_deref())
            .map(String::from),
        role: appearance.filter(|_| available).and_then(|appearance| {
            (!appearance.role.is_empty()).then(|| String::from(appearance.role.as_str()))
        }),
        volume: row.and_then(|row| row.volume),
        muted,
        available,
        level,
        face,
        background,
        plate_colour: role(settings, "plateColour", "key_ground"),
    }))
}

/// A control's live feedback.
fn feedback_of<'rows>(
    context: &Context,
    view: &View<'_>,
    rows: &'rows ControlRows,
    host: &HostSnapshot,
) -> Feedback<'rows> {
    if view.missing {
        return Feedback::new(false, outcome::MISSING);
    }
    // A present plugin child can run: whether its plugin takes the event is
    // decided when it runs.
    if view.external {
        return Feedback::new(true, "");
    }
    let Some(kind) = view.kind else {
        return Feedback::new(false, outcome::UNSUPPORTED);
    };
    let configure = matches!(view.settings, Validity::Unconfigured(_));
    match kind {
        ActionKind::Navigate => match view.settings {
            Validity::Valid(_) => Feedback::new(true, "Navigation"),
            _ => Feedback::new(false, outcome::INVALID_NAVIGATION),
        },
        kind if is_handler(kind) || is_system(kind) => match view.settings {
            Validity::Valid(settings) => handler_feedback(context, kind, settings, host),
            _ if configure => Feedback::new(false, outcome::CONFIGURE_ACTION),
            _ => Feedback::new(false, outcome::INVALID_SETTINGS),
        },
        ActionKind::DialTrigger if context.children.is_empty() => Feedback::new(false, ""),
        ActionKind::DialTrigger => Feedback::new(true, ""),
        ActionKind::DialBank | ActionKind::DialSelector => {
            let Some(child) = composition_child(context) else {
                return Feedback::new(false, empty_container_readout(kind).unwrap_or_default());
            };
            let view = child_view(context, child);
            let mut feedback = feedback_of(context, &view, rows, host);
            if kind == ActionKind::DialSelector && feedback.available {
                feedback.status = String::from("Push to run");
            }
            feedback
        }
        ActionKind::Sequence | ActionKind::Switch | ActionKind::Random | ActionKind::KeyLogic => {
            let issue = if kind == ActionKind::KeyLogic {
                if matches!(view.settings, Validity::Valid(_)) {
                    context.logic_slot_issue(ChildSlot::Single)
                } else {
                    Some(super::context::ContainerIssue::Invalid)
                }
            } else {
                context.key_container_issue()
            };
            issue.map_or_else(
                || {
                    if context.children.is_empty() {
                        Feedback::new(false, container_readout(context))
                    } else if kind == ActionKind::KeyLogic {
                        // Key Logic presents its `single` child, never a count.
                        Feedback::new(true, "")
                    } else {
                        Feedback::new(true, container_readout(context))
                    }
                },
                |issue| Feedback::new(false, issue.text()),
            )
        }
        kind if is_audio(kind) => {
            let Validity::Valid(settings) = view.settings else {
                return Feedback::new(
                    false,
                    if configure {
                        outcome::CHOOSE_CHANNEL
                    } else {
                        outcome::CONFIGURE_TARGET
                    },
                );
            };
            if !rows.connected {
                // clone: the feedback owns its text.
                return Feedback::new(false, rows.error.clone());
            }
            let Some(target) = settings.get("target").and_then(Value::as_object) else {
                return Feedback::new(false, outcome::CONFIGURE_TARGET);
            };
            let row = rows.row(target);
            match row {
                None => Feedback::new(false, "Target unavailable"),
                Some(row) => Feedback {
                    available: row.available,
                    status: String::new(),
                    live: true,
                    state: None,
                    row: Some(row),
                },
            }
        }
        _ => Feedback::new(true, ""),
    }
}

fn empty_container_readout(kind: ActionKind) -> Option<&'static str> {
    match kind {
        ActionKind::Sequence | ActionKind::Switch | ActionKind::Random | ActionKind::KeyLogic => {
            Some(outcome::ADD_ACTIONS)
        }
        _ => None,
    }
}

/// The idle State line of a container, derived from the deployed binding.
fn container_readout(context: &Context) -> String {
    let count = match context.kind {
        ActionKind::Switch if !context.children.is_empty() => {
            let list = if context.memory.state.min(1) == 0 {
                SwitchList::First
            } else {
                SwitchList::Second
            };
            context
                .children
                .iter()
                .filter(|child| child.list() == list)
                .count()
        }
        _ => context.children.len(),
    };
    if count == 0 && (context.kind != ActionKind::Switch || context.children.is_empty()) {
        return String::from(empty_container_readout(context.kind).unwrap_or(outcome::UNAVAILABLE));
    }
    format!("Actions: {count}")
}

fn is_container(kind: ActionKind) -> bool {
    matches!(
        kind,
        ActionKind::Sequence
            | ActionKind::Switch
            | ActionKind::Random
            | ActionKind::KeyLogic
            | ActionKind::DialBank
            | ActionKind::DialSelector
            | ActionKind::DialTrigger
    )
}

#[cfg(test)]
mod zone_caption_tests;
