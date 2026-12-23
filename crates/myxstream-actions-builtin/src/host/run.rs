//! One edge of one built-in action (the registry handlers and the
//! runtime's plain native methods). The System family plans in `system.rs`.

use std::time::Duration;

use myxstream_actions::{ContextId, DeviceId, Settings};
use myxstream_deck_model::containers::SetState;
use serde_json::{Map, Value};

use super::{
    Actor, Edge, Then, Timer, Who, Write,
    context::{Context, Countdown, Validity},
    gestures::{child_of, target_arguments},
    outcome::{self, HandlerResult, Outcome},
    services::{Service, ops},
};

/// What one edge does: decided in the actor, or an audio request to make.
#[derive(Debug)]
pub(crate) enum Planned {
    Done(HandlerResult),
    /// A plain audio request; success reports "Ready" when requested.
    Audio {
        operation: &'static str,
        arguments: Map<String, Value>,
        ready: bool,
    },
}
use crate::manifests::ActionKind;

/// Absolute brightness levels; minimum is 5 %, never 0.
const LEVELS: [(&str, u64); 5] = [
    ("maximum", 100),
    ("high", 75),
    ("medium", 50),
    ("low", 25),
    ("minimum", 5),
];
const MINIMUM_BRIGHTNESS: i64 = 5;
/// The Timer's built-in sounds.
const CUES: [&str; 4] = ["connect", "connection-lost", "disconnect", "find"];
/// The sound a Clocks dial's countdown plays.
const CLOCK_TIMER_CUE: &str = "find";
/// How often a countdown checks for expiry and refreshes Timer actions.
const COUNTDOWN_TICK: Duration = Duration::from_millis(500);
/// Maximum delay before a Clocks timer observes a wall-clock jump.
const CLOCK_COUNTDOWN_CHECK: Duration = Duration::from_secs(1);
/// Ignores sub-tick clock quantisation while still shortening a deadline
/// after a material backward wall-clock step.
const DEADLINE_REBASE_TOLERANCE_MILLIS: i64 = 50;

/// Which action owns a countdown, which decides how often its ticker wakes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CountdownKind {
    /// The Timer key re-presents its remaining time on each tick.
    TimerKey,
    /// A Clocks dial timer: deckd formats its label from the deadline at the
    /// wall-aligned pass; this ticker only checks expiry and clock jumps.
    ClockDial,
    /// A hidden Timer wakes only once, at its deadline.
    HiddenTimer,
}

/// The deployed control whose id owns a retained countdown.
fn countdown_owner(context: &Context, owner: &str) -> Option<Who> {
    if owner.is_empty() {
        return Some(Who::Top);
    }
    context
        .children
        .iter()
        .position(|child| child.id == owner)
        .map(Who::Child)
        .or_else(|| {
            context
                .double_press
                .as_ref()
                .filter(|child| child.id == owner)
                .map(|_| Who::Double)
        })
        .or_else(|| {
            context
                .hold
                .as_ref()
                .filter(|child| child.id == owner)
                .map(|_| Who::Hold)
        })
        .or_else(|| {
            context
                .bank
                .iter()
                .position(|child| child.id == owner)
                .map(Who::Bank)
        })
}

fn countdown_wait(remaining: Duration, kind: CountdownKind) -> Duration {
    match kind {
        CountdownKind::TimerKey => remaining.min(COUNTDOWN_TICK),
        CountdownKind::ClockDial => remaining.min(CLOCK_COUNTDOWN_CHECK),
        CountdownKind::HiddenTimer => remaining,
    }
}

async fn run_countdown_ticker(
    inbox: tokio::sync::mpsc::Sender<super::Request>,
    context: ContextId,
    owner: String,
    token: u64,
    deadline: tokio::time::Instant,
    kind: CountdownKind,
) {
    loop {
        let now = tokio::time::Instant::now();
        let remaining = deadline.saturating_duration_since(now);
        let wait = countdown_wait(remaining, kind);
        tokio::time::sleep(wait).await;
        let sent = inbox
            .send(super::Request::Timer {
                // clone: each tick names the context.
                context: context.clone(),
                token,
                timer: Timer::Countdown {
                    // clone: each tick names its owner.
                    owner: owner.clone(),
                },
            })
            .await;
        if sent.is_err() || kind == CountdownKind::HiddenTimer {
            break;
        }
    }
}
/// How long an expired Clocks dial timer owns the caption slot.
const CLOCK_DONE: Duration = Duration::from_secs(10);
/// The `Delta` bound of `control.adjust`.
const MAX_DELTA: f64 = 2.0;

/// Whether `kind` is one of the registry handler-backed actions:
/// their dial edges are rotate/push/touch/touch-hold.
pub(crate) fn is_handler(kind: ActionKind) -> bool {
    use ActionKind as K;
    matches!(
        kind,
        K::Profile
            | K::PagePrevious
            | K::PageNext
            | K::PageGoto
            | K::PageIndicator
            | K::Timer
            | K::Brightness
            | K::BrightnessDial
            | K::Display
            | K::VirtualToggle
            | K::Url
            | K::HotkeySwitch
            | K::Shortcut
            | K::File
            | K::Application
            | K::Close
            | K::Text
            | K::Media
            | K::Command
            | K::DesktopIntegration
            | K::AiUsage
            | K::Clock
            | K::WorldClock
    )
}

/// The System family.
pub(crate) fn is_system(kind: ActionKind) -> bool {
    use ActionKind as K;
    matches!(
        kind,
        K::Url
            | K::HotkeySwitch
            | K::Shortcut
            | K::File
            | K::Application
            | K::Close
            | K::Text
            | K::Media
            | K::Command
            | K::DesktopIntegration
            | K::SystemInfo
            | K::AiUsage
    )
}

/// The press failures that take a bounded result band. Timer is included.
/// Multimedia uses its existing bounded overlay.
pub(crate) fn uses_failure_band(kind: ActionKind) -> bool {
    use ActionKind as K;
    matches!(
        kind,
        K::Url
            | K::HotkeySwitch
            | K::Shortcut
            | K::File
            | K::Application
            | K::Close
            | K::Text
            | K::Timer
            | K::Command
            | K::DesktopIntegration
            | K::SystemInfo
            | K::AiUsage
    )
}

/// Audio Desk actions and the Audio condition, whose invalid settings read
/// "Configure target".
pub(crate) fn is_audio(kind: ActionKind) -> bool {
    matches!(
        kind,
        ActionKind::AudioMute | ActionKind::AudioVolume | ActionKind::Condition
    )
}

impl Actor {
    /// Runs `edge` on the control `who` names inside context `id`: plans it,
    /// then makes its audio request, if any, in the actor.
    pub(super) async fn run_action(
        &mut self,
        id: &ContextId,
        who: Who,
        edge: Edge,
    ) -> HandlerResult {
        match self.plan(id, who, edge) {
            Planned::Done(result) => result,
            Planned::Audio {
                operation,
                arguments,
                ready,
            } => self.audio(operation, arguments).await.map(|_| {
                Some(if ready {
                    Outcome::report(outcome::READY)
                } else {
                    Outcome::default()
                })
            }),
        }
    }

    /// Decides one edge without waiting: state changes and writes happen
    /// here; an audio request is returned for the caller to make.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per built-in action keeps the part A dispatch table in one place"
    )]
    pub(super) fn plan(&mut self, id: &ContextId, who: Who, edge: Edge) -> Planned {
        let external = self.contexts.get(id).and_then(|context| {
            let child = child_of(context, who)?;
            let child = child.external.then_some(child)?;
            let timeout_ms = context
                .settings
                .settings()
                .and_then(|settings| settings.get("stepTimeoutMs"))
                .and_then(Value::as_u64)
                .unwrap_or(5000);
            Some((
                context.device.as_str().to_owned(),
                // clone: the capability request owns the child context id.
                child.id.clone(),
                child.controller,
                child.container.state,
                timeout_ms,
            ))
        });
        if let Some((device, child, controller, set_state, timeout_ms)) = external {
            let (event, ticks, position) = match edge {
                Edge::Down if controller == myxstream_actions::Controller::Encoder => {
                    ("dialDown", None, None)
                }
                Edge::Up if controller == myxstream_actions::Controller::Encoder => {
                    ("dialUp", None, None)
                }
                Edge::Down => ("keyDown", None, None),
                Edge::Up => ("keyUp", None, None),
                Edge::Rotate { ticks, .. } => ("dialRotate", Some(ticks), None),
                Edge::Touch { position } => ("touchTap", None, Some(position)),
                Edge::TouchHold { position } => ("touchLong", None, Some(position)),
                // A Dial Stack owns its push and never sends dialDown/up to
                // its selected plugin member.
                Edge::Push => return Planned::Done(Ok(None)),
            };
            let mut arguments = Map::new();
            arguments.insert("device".into(), Value::String(device));
            arguments.insert("context".into(), Value::String(child));
            arguments.insert("event".into(), Value::String(event.to_owned()));
            arguments.insert("timeoutMs".into(), Value::from(timeout_ms));
            if matches!(event, "keyDown" | "keyUp")
                && let Some(state) = set_state
            {
                arguments.insert("userDesiredState".into(), Value::from(u8::from(state)));
            }
            arguments.insert(
                "controller".into(),
                Value::String(
                    match controller {
                        myxstream_actions::Controller::Keypad => "Keypad",
                        myxstream_actions::Controller::Encoder => "Encoder",
                        myxstream_actions::Controller::Neo => "Neo",
                    }
                    .to_owned(),
                ),
            );
            if let Some(ticks) = ticks {
                arguments.insert("ticks".into(), Value::from(ticks));
            }
            if let Some(position) = position {
                arguments.insert("x".into(), Value::from(position.x));
                arguments.insert("y".into(), Value::from(position.y));
            }
            let queued = self.write(
                id,
                who,
                Service::Deck,
                ops::deck::DISPATCH_CHILD,
                arguments,
                Then::Quiet,
            );
            return Planned::Done(if queued {
                Ok(Some(Outcome::default()))
            } else {
                Err(String::from(outcome::ACTION_FAILED))
            });
        }
        let Some(context) = self.contexts.get(id) else {
            return Planned::Done(Ok(None));
        };
        let (kind, validity, owner, state, set_state) = match child_of(context, who) {
            Some(child) => (
                child.kind,
                &child.settings,
                // clone: the child id keys its own state.
                child.id.clone(),
                context
                    .memory
                    .child_state
                    .get(&child.id)
                    .copied()
                    .unwrap_or(0),
                child.container.state,
            ),
            None if who == Who::Top => (
                Some(context.kind),
                &context.settings,
                String::new(),
                context.memory.state,
                None,
            ),
            None => return Planned::Done(Err(String::from(outcome::UNSUPPORTED))),
        };
        let Some(kind) = kind else {
            return Planned::Done(Err(String::from(outcome::UNSUPPORTED)));
        };
        let acts = matches!(
            edge,
            Edge::Down
                | Edge::Rotate { .. }
                | Edge::Push
                | Edge::Touch { .. }
                | Edge::TouchHold { .. }
        );
        let settings = match validity {
            Validity::Valid(settings) => settings.to_owned(),
            Validity::Unconfigured(_) if acts => {
                return Planned::Done(Err(String::from(if is_audio(kind) {
                    outcome::CHOOSE_CHANNEL
                } else {
                    outcome::CONFIGURE_ACTION
                })));
            }
            Validity::Invalid if acts => {
                return Planned::Done(Err(String::from(if is_audio(kind) {
                    outcome::CONFIGURE_TARGET
                } else {
                    outcome::INVALID_SETTINGS
                })));
            }
            Validity::Unconfigured(_) | Validity::Invalid => return Planned::Done(Ok(None)),
        };
        // clone: the device id is used after the context borrow ends.
        let device = context.device.clone();
        if is_system(kind) {
            return self.plan_system(id, who, kind, &settings, state, edge, &owner);
        }
        let only_down = edge != Edge::Down;
        let result = match kind {
            ActionKind::AudioMute => {
                if only_down {
                    return Planned::Done(Ok(None));
                }
                // A container press is one run with no release of its own:
                // a momentary child would never give its target back.
                if who != Who::Top
                    && settings.get("behaviour").and_then(Value::as_str) == Some("momentary")
                {
                    return Planned::Done(Err(String::from(outcome::UNSUPPORTED)));
                }
                let mut arguments = target_of(&settings);
                let operation = if let Some(state) = set_state {
                    arguments.insert(
                        "muted".into(),
                        Value::Bool(state == SetState::SECOND),
                    );
                    ops::audio::SET_MUTE
                } else {
                    ops::audio::TOGGLE_MUTE
                };
                return Planned::Audio {
                    operation,
                    arguments,
                    ready: true,
                };
            }
            ActionKind::AudioVolume => return volume(&settings, edge),
            ActionKind::Profile if !only_down => {
                let target = match text(&settings, "device") {
                    "current" => device.as_str().to_owned(),
                    other => other.to_owned(),
                };
                let mut arguments = Map::new();
                arguments.insert("device".into(), Value::String(target));
                arguments.insert(
                    "profileId".into(),
                    Value::String(text(&settings, "profileId").to_owned()),
                );
                arguments.insert(
                    "page".into(),
                    settings
                        .get("page")
                        .cloned()
                        .unwrap_or_else(|| Value::from(1)),
                );
                self.queue(Write::new(id, who, Service::Navigation, ops::navigation::SWITCH_PROFILE, arguments, Then::Failure), Outcome::default())
            }
            ActionKind::PagePrevious | ActionKind::PageNext if !only_down => {
                let destination = if kind == ActionKind::PageNext {
                    "next"
                } else {
                    "previous"
                };
                self.navigate(id, &device, destination, None, Outcome::default())
            }
            ActionKind::PageGoto if !only_down => {
                let page = text(&settings, "page").to_owned();
                self.navigate(id, &device, "page", Some(&page), Outcome::default())
            }
            ActionKind::Navigate if !only_down => {
                let destination = text(&settings, "destination").to_owned();
                let page = settings
                    .get("pageId")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                self.navigate(
                    id,
                    &device,
                    &destination,
                    page.as_deref(),
                    Outcome::report(outcome::READY),
                )
            }
            ActionKind::Brightness => self.brightness_key(id, &device, &settings, edge),
            ActionKind::BrightnessDial => self.brightness_dial(id, &device, &settings, edge),
            ActionKind::Display if !only_down => {
                self.display_power(id, who, &device, &settings)
            }
            ActionKind::VirtualToggle if !only_down => {
                let target = text(&settings, "device");
                let host = self.services.snapshot();
                let Some(deck) = host.device(target).filter(|deck| deck.virtual_visible.is_some()) else {
                    return Planned::Done(Ok(None));
                };
                let mut arguments = Map::new();
                arguments.insert("device".into(), Value::String(target.to_owned()));
                if let Some(state) = set_state {
                    arguments.insert(
                        "set".into(),
                        Value::String(
                            if state == SetState::FIRST { "shown" } else { "hidden" }.to_owned(),
                        ),
                    );
                } else {
                    arguments.insert(
                        "visible".into(),
                        Value::Bool(deck.virtual_visible.unwrap_or(false)),
                    );
                }
                self.queue(Write::new(id, who, Service::Desktop, ops::desktop::VIRTUAL_DECK, arguments, Then::Live), Outcome::default())
            }
            ActionKind::Timer if !only_down => Ok(Some(self.timer_press(id, owner, &settings))),
            ActionKind::Clock | ActionKind::WorldClock => {
                Ok(self.clock(id, kind, owner, &settings, state, edge))
            }
            ActionKind::Profile
            | ActionKind::PagePrevious
            | ActionKind::PageNext
            | ActionKind::PageGoto
            | ActionKind::Navigate
            | ActionKind::Display
            | ActionKind::VirtualToggle
            | ActionKind::Timer
            // Passive.
            | ActionKind::PageIndicator => Ok(None),
            // Steps that run inside a Multi Action only (Delay, Audio
            // condition) and containers, which never nest.
            _ => {
                if acts {
                    Err(String::from(outcome::UNSUPPORTED))
                } else {
                    Ok(None)
                }
            }
        };
        Planned::Done(result)
    }

    /// Queues a write; `accepted` is the outcome at once (the write's own
    /// outcome sets the report later).
    pub(super) fn queue(&mut self, write: Write, accepted: Outcome) -> HandlerResult {
        if self.submit(write) {
            Ok(Some(accepted))
        } else {
            Err(String::from(outcome::ACTION_FAILED))
        }
    }

    fn navigate(
        &mut self,
        id: &ContextId,
        device: &DeviceId,
        destination: &str,
        page: Option<&str>,
        accepted: Outcome,
    ) -> HandlerResult {
        let mut arguments = Map::new();
        arguments.insert("device".into(), Value::String(device.as_str().to_owned()));
        arguments.insert("destination".into(), Value::String(destination.to_owned()));
        if let Some(page) = page {
            arguments.insert("pageId".into(), Value::String(page.to_owned()));
        }
        self.queue(
            Write::new(
                id,
                Who::Top,
                Service::Navigation,
                ops::navigation::NAVIGATE,
                arguments,
                Then::Failure,
            ),
            accepted,
        )
    }

    /// The deck's brightness to step from: the last level requested while
    /// its write is unanswered, else the published one.
    fn brightness_of(&self, device: &DeviceId) -> Option<i64> {
        self.pending_brightness.get(device).copied().or_else(|| {
            self.services
                .snapshot()
                .device(device.as_str())
                .and_then(|deck| deck.brightness)
                .map(i64::from)
        })
    }

    fn target_devices(&self, own: &DeviceId, settings: &Settings) -> Result<Vec<DeviceId>, String> {
        match text(settings, "device") {
            "" | "this" => Ok(vec![own.to_owned()]),
            "all" => {
                let targets = self
                    .services
                    .snapshot()
                    .devices
                    .iter()
                    .filter(|device| device.connected)
                    .map(|device| device.device.clone()) // clone: the request owns each snapshot identity.
                    .collect::<Vec<_>>();
                if targets.is_empty() {
                    Err(String::from("Device controls are unavailable"))
                } else {
                    Ok(targets)
                }
            }
            target => self
                .services
                .snapshot()
                .device(target)
                .filter(|device| device.connected)
                .map(|device| vec![device.device.clone()]) // clone: the request outlives the snapshot borrow.
                .ok_or_else(|| String::from("Device controls are unavailable")),
        }
    }

    fn set_brightness(&mut self, id: &ContextId, device: &DeviceId, percent: i64) -> HandlerResult {
        let percent = percent.clamp(0, 100);
        let mut arguments = Map::new();
        arguments.insert("device".into(), Value::String(device.as_str().to_owned()));
        arguments.insert("percent".into(), Value::from(percent));
        let result = self.queue(
            Write::new(
                id,
                Who::Top,
                Service::Deck,
                ops::deck::SET_BRIGHTNESS,
                arguments,
                Then::Brightness,
            ),
            Outcome::default(),
        );
        if result.is_ok() {
            // clone: the pending level is kept per deck.
            self.pending_brightness.insert(device.clone(), percent);
        }
        result
    }

    fn set_brightness_many(
        &mut self,
        id: &ContextId,
        targets: Vec<(DeviceId, i64)>,
    ) -> HandlerResult {
        if let [(device, percent)] = targets.as_slice() {
            return self.set_brightness(id, device, *percent);
        }
        let values = targets
            .iter()
            .map(|(device, percent)| {
                Value::Object(Map::from_iter([
                    ("device".into(), Value::String(device.as_str().to_owned())),
                    ("percent".into(), Value::from((*percent).clamp(0, 100))),
                ]))
            })
            .collect();
        let result = self.queue(
            Write::new(
                id,
                Who::Top,
                Service::Deck,
                ops::deck::SET_BRIGHTNESS_MANY,
                Map::from_iter([("targets".into(), Value::Array(values))]),
                Then::Brightness,
            ),
            Outcome::default(),
        );
        if result.is_ok() {
            for (device, percent) in targets {
                self.pending_brightness
                    .insert(device, percent.clamp(0, 100));
            }
        }
        result
    }

    /// The Brightness key.
    fn brightness_key(
        &mut self,
        id: &ContextId,
        device: &DeviceId,
        settings: &Settings,
        edge: Edge,
    ) -> HandlerResult {
        if edge != Edge::Down {
            return Ok(None);
        }
        let devices = self.target_devices(device, settings)?;
        let action = text(settings, "action");
        let targets = devices
            .into_iter()
            .map(|device| {
                let percent =
                    if let Some((_, level)) = LEVELS.iter().find(|(name, _)| *name == action) {
                        i64::try_from(*level).unwrap_or(100)
                    } else if action == "level" {
                        settings
                            .get("percent")
                            .and_then(Value::as_i64)
                            .unwrap_or(50)
                    } else {
                        let current = self.brightness_of(&device).unwrap_or(0);
                        let step = settings.get("step").and_then(Value::as_i64).unwrap_or(10);
                        if action == "darker" {
                            // Darker stops at the minimum; only Sleep turns the deck off.
                            (current - step).clamp(MINIMUM_BRIGHTNESS, 100)
                        } else {
                            (current + step).clamp(0, 100)
                        }
                    };
                (device, percent)
            })
            .collect();
        self.set_brightness_many(id, targets)
    }

    fn display_power(
        &mut self,
        id: &ContextId,
        who: Who,
        device: &DeviceId,
        settings: &Settings,
    ) -> HandlerResult {
        let devices = self.target_devices(device, settings)?;
        let operation = text(settings, "operation").to_owned();
        if let [target] = devices.as_slice() {
            let arguments = Map::from_iter([
                ("device".into(), Value::String(target.as_str().to_owned())),
                ("operation".into(), Value::String(operation)),
            ]);
            self.queue(
                Write::new(
                    id,
                    who,
                    Service::Deck,
                    ops::deck::DISPLAY_POWER,
                    arguments,
                    Then::Live,
                ),
                Outcome::default(),
            )
        } else {
            let arguments = Map::from_iter([
                (
                    "devices".into(),
                    Value::Array(
                        devices
                            .iter()
                            .map(|device| Value::String(device.as_str().to_owned()))
                            .collect(),
                    ),
                ),
                ("operation".into(), Value::String(operation)),
            ]);
            self.queue(
                Write::new(
                    id,
                    who,
                    Service::Deck,
                    ops::deck::DISPLAY_POWER_MANY,
                    arguments,
                    Then::Live,
                ),
                Outcome::default(),
            )
        }
    }

    /// The Brightness dial: `step` per tick, 5…100.
    fn brightness_dial(
        &mut self,
        id: &ContextId,
        device: &DeviceId,
        settings: &Settings,
        edge: Edge,
    ) -> HandlerResult {
        let Edge::Rotate { ticks, .. } = edge else {
            return Ok(None);
        };
        let devices = self.target_devices(device, settings)?;
        let step = settings.get("step").and_then(Value::as_i64).unwrap_or(5);
        let targets = devices
            .into_iter()
            .map(|device| {
                let current = self.brightness_of(&device).unwrap_or(0);
                let percent = current
                    .saturating_add(step.saturating_mul(i64::from(ticks)))
                    .clamp(MINIMUM_BRIGHTNESS, 100);
                (device, percent)
            })
            .collect();
        self.set_brightness_many(id, targets)
    }

    /// The Timer key: start a countdown, or cancel the running one.
    fn timer_press(&mut self, id: &ContextId, owner: String, settings: &Settings) -> Outcome {
        if self.cancel_countdown(id, &owner) {
            return Outcome::report(outcome::CANCELLED);
        }
        let channel = Value::from(text(settings, "channel"));
        let sound = match text(settings, "sound") {
            cue if CUES.contains(&cue) => Some(sound_arguments("sound", cue, channel, None)),
            "custom" => Some(sound_arguments(
                "file",
                text(settings, "soundFile"),
                channel,
                None,
            )),
            _ => None,
        };
        let seconds = settings
            .get("duration")
            .and_then(Value::as_u64)
            .unwrap_or(30);
        self.start_countdown(
            id,
            owner,
            Duration::from_secs(seconds),
            sound,
            CountdownKind::TimerKey,
        );
        Outcome::default()
    }

    /// Clocks and World Clock: the state is the zone index shifted left one
    /// bit, for compatibility with stored state.
    fn clock(
        &mut self,
        id: &ContextId,
        kind: ActionKind,
        owner: String,
        settings: &Settings,
        state: u16,
        edge: Edge,
    ) -> Option<Outcome> {
        match edge {
            Edge::Down => {
                let next = next_zone(settings, state, 1);
                Some(if next == state {
                    Outcome::default()
                } else {
                    Outcome::state(next)
                })
            }
            Edge::Rotate { ticks, .. } => {
                self.clear_clock_done(id, &owner, None);
                let use_timer = kind == ActionKind::Clock
                    && settings.get("useTimer").and_then(Value::as_bool) == Some(true);
                if !use_timer {
                    return Some(Outcome::state(next_zone(settings, state, ticks)));
                }
                // One minute per step from the remaining time rounded to
                // whole minutes; at or below zero the timer stops.
                let remaining = self
                    .countdown_remaining(id, &owner)
                    .unwrap_or(Duration::ZERO);
                let minutes = (remaining.as_secs_f64() / 60.0).round_ties_even();
                let seconds = minutes * 60.0 + 60.0 * f64::from(ticks);
                if seconds <= 0.0 {
                    self.cancel_countdown(id, &owner);
                    return Some(Outcome::default());
                }
                let volume = settings
                    .get("volume")
                    .and_then(Value::as_f64)
                    .unwrap_or(20.0)
                    / 100.0;
                let sound = sound_arguments(
                    "sound",
                    CLOCK_TIMER_CUE,
                    settings
                        .get("channel")
                        .cloned()
                        .unwrap_or_else(|| Value::from("system")),
                    Some(volume),
                );
                self.start_countdown(
                    id,
                    owner,
                    Duration::from_secs_f64(seconds),
                    Some(sound),
                    CountdownKind::ClockDial,
                );
                Some(Outcome::default())
            }
            Edge::Touch { .. } => {
                self.clear_clock_done(id, &owner, None);
                Some(Outcome::state(next_zone(settings, state, 1)))
            }
            Edge::Up | Edge::Push | Edge::TouchHold { .. } => None,
        }
    }

    fn start_countdown(
        &mut self,
        id: &ContextId,
        owner: String,
        duration: Duration,
        sound: Option<Settings>,
        kind: CountdownKind,
    ) {
        self.cancel_countdown(id, &owner);
        self.clear_clock_done(id, &owner, None);
        let deadline = tokio::time::Instant::now() + duration;
        let duration_millis = i64::try_from(duration.as_millis()).unwrap_or(i64::MAX);
        let wall_deadline_unix_millis = self
            .services
            .capabilities
            .clock()
            .now_unix_millis()
            .saturating_add(duration_millis);
        let token = self.token();
        // clone: the ticker sends its ticks back to the actor.
        let inbox = self.inbox.clone();
        let context = id.to_owned();
        // clone: the ticker names its owner on every tick.
        let ticker_owner = owner.clone();
        let ticker = self.tasks.spawn(run_countdown_ticker(
            inbox,
            context,
            ticker_owner,
            token,
            deadline,
            kind,
        ));
        if let Some(context) = self.contexts.get_mut(id) {
            context.memory.countdowns.insert(
                owner,
                Countdown {
                    deadline,
                    wall_deadline_unix_millis,
                    token,
                    ticker,
                    sound,
                    show_done: kind == CountdownKind::ClockDial,
                },
            );
        }
    }

    /// Changes retained Timer countdowns between visible half-second ticks
    /// and one hidden deadline wake.
    pub(super) fn set_timer_countdowns_visible(&mut self, id: &ContextId, visible: bool) {
        let countdowns = self.contexts.get(id).map_or_else(Vec::new, |context| {
            context
                .memory
                .countdowns
                .iter()
                .filter(|(owner, _)| context.timer_owner(owner))
                .map(|(owner, countdown)| {
                    (
                        owner.clone(), // clone: the replacement ticker owns its countdown key.
                        countdown.token,
                        countdown.deadline,
                    )
                })
                .collect()
        });
        for (owner, token, deadline) in countdowns {
            let Some(countdown) = self
                .contexts
                .get_mut(id)
                .and_then(|context| context.memory.countdowns.get_mut(&owner))
            else {
                continue;
            };
            countdown.ticker.abort();
            // clone: the replacement ticker sends its ticks back to the actor.
            let inbox = self.inbox.clone();
            let context = id.to_owned();
            let kind = if visible {
                CountdownKind::TimerKey
            } else {
                CountdownKind::HiddenTimer
            };
            countdown.ticker = self.tasks.spawn(run_countdown_ticker(
                inbox, context, owner, token, deadline, kind,
            ));
        }
    }

    /// Stops `owner`'s countdown; whether one was running.
    fn cancel_countdown(&mut self, id: &ContextId, owner: &str) -> bool {
        let Some(context) = self.contexts.get_mut(id) else {
            return false;
        };
        match context.memory.countdowns.remove(owner) {
            Some(countdown) => {
                countdown.ticker.abort();
                true
            }
            None => false,
        }
    }

    pub(super) fn countdown_remaining(&self, id: &ContextId, owner: &str) -> Option<Duration> {
        self.countdown_remaining_at(
            id,
            owner,
            self.services.capabilities.clock().now_unix_millis(),
        )
    }

    /// The earlier of the monotonic and wall remainders at `wall_now`.
    fn countdown_remaining_at(
        &self,
        id: &ContextId,
        owner: &str,
        wall_now: i64,
    ) -> Option<Duration> {
        let countdown = self.contexts.get(id)?.memory.countdowns.get(owner)?;
        let monotonic = countdown
            .deadline
            .saturating_duration_since(tokio::time::Instant::now());
        let wall_millis = countdown
            .wall_deadline_unix_millis
            .saturating_sub(wall_now)
            .max(0);
        let wall = Duration::from_millis(u64::try_from(wall_millis).unwrap_or(u64::MAX));
        Some(monotonic.min(wall))
    }

    pub(super) fn clock_done(&self, id: &ContextId, owner: &str) -> bool {
        self.contexts
            .get(id)
            .is_some_and(|context| context.memory.clock_timer_done.contains_key(owner))
    }

    pub(super) fn clear_clock_done(&mut self, id: &ContextId, owner: &str, token: Option<u64>) {
        let Some(context) = self.contexts.get_mut(id) else {
            return;
        };
        if token.is_none_or(|token| context.memory.clock_timer_done.get(owner) == Some(&token)) {
            context.memory.clock_timer_done.remove(owner);
        }
    }

    pub(super) fn countdown_wall_deadline(&self, id: &ContextId, owner: &str) -> Option<i64> {
        Some(
            self.contexts
                .get(id)?
                .memory
                .countdowns
                .get(owner)?
                .wall_deadline_unix_millis,
        )
    }

    /// A countdown tick: at zero it ends and plays its sound.
    pub(super) fn countdown_tick(&mut self, id: &ContextId, owner: &str, token: u64) {
        let wall_now = self.services.capabilities.clock().now_unix_millis();
        let remaining = self.countdown_remaining_at(id, owner, wall_now);
        let bounded_deadline = wall_now.saturating_add(
            remaining
                .map(|left| i64::try_from(left.as_millis()).unwrap_or(i64::MAX))
                .unwrap_or_default(),
        );
        let current = self
            .contexts
            .get_mut(id)
            .and_then(|context| context.memory.countdowns.get_mut(owner))
            .filter(|countdown| countdown.token == token);
        let Some(current) = current else {
            return;
        };
        if current
            .wall_deadline_unix_millis
            .saturating_sub(bounded_deadline)
            > DEADLINE_REBASE_TOLERANCE_MILLIS
        {
            current.wall_deadline_unix_millis = bounded_deadline;
        }
        if remaining.is_none_or(|left| !left.is_zero()) {
            return;
        }
        let expired = self
            .contexts
            .get_mut(id)
            .and_then(|context| context.memory.countdowns.remove(owner))
            .map(|countdown| {
                countdown.ticker.abort();
                (countdown.sound, countdown.show_done)
            });
        let Some((sound, show_done)) = expired else {
            return;
        };
        self.finish_countdown(id, owner, sound, show_done);
    }

    fn finish_countdown(
        &mut self,
        id: &ContextId,
        owner: &str,
        sound: Option<Settings>,
        show_done: bool,
    ) {
        let who = self
            .contexts
            .get(id)
            .and_then(|context| countdown_owner(context, owner))
            .unwrap_or(Who::Top);
        if show_done {
            let timer_owner = owner.to_owned();
            let (done_token, _) = self.schedule(
                id,
                CLOCK_DONE,
                Timer::ClockDone {
                    // clone: the scheduled expiry and visible-done map own the same timer identity.
                    owner: timer_owner.clone(),
                },
            );
            if let Some(context) = self.contexts.get_mut(id) {
                context
                    .memory
                    .clock_timer_done
                    .insert(timer_owner, done_token);
            }
        }
        let Some(mut arguments) = sound else {
            self.cleanup_hidden_context(id);
            return;
        };
        // The channel is resolved when the sound plays; a timer whose sound
        // cannot play still ends.
        let wanted = arguments
            .get("channel")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let rows = self.services.rows();
        if !rows.connected {
            let reason = super::services::disconnected_text(&rows.error);
            self.apply(id, who, Err(reason));
            self.cleanup_hidden_context(id);
            return;
        }
        match super::soundboard::input_channel(&rows, &wanted) {
            Ok(channel) => {
                arguments.insert("channel".into(), Value::String(channel));
                arguments.insert(
                    "key".into(),
                    Value::String(super::soundboard::voice_key(
                        &self.device_of(id),
                        id,
                        owner,
                        "timer",
                    )),
                );
                let then = if show_done {
                    Then::Quiet
                } else {
                    if let Some(context) = self.contexts.get_mut(id) {
                        context.memory.pending_timer_sound = true;
                    }
                    Then::TimerSound
                };
                if !self.write(id, who, Service::Sound, ops::sound::PLAY, arguments, then) {
                    tracing::warn!("timer sound not queued: the write queue is full");
                    if show_done {
                        return;
                    }
                    if let Some(context) = self.contexts.get_mut(id) {
                        context.memory.pending_timer_sound = false;
                    }
                    self.apply(id, who, Err(String::from(outcome::ACTION_FAILED)));
                    self.cleanup_hidden_context(id);
                }
            }
            Err(reason) => {
                if show_done {
                    tracing::info!(reason, "clock timer sound did not play");
                } else {
                    self.apply(id, who, Err(String::from(reason)));
                    self.cleanup_hidden_context(id);
                }
            }
        }
    }
}

/// Volume: keys adjust by their step; a dial rotates by `step` (or
/// `fineStep` while pressed) and toggles mute on a touch tap, its key press.
/// The dial press is its alt press, which Volume does not declare.
pub(super) fn volume(settings: &Settings, edge: Edge) -> Planned {
    match edge {
        Edge::Down => {
            let mut arguments = target_of(settings);
            match text(settings, "action") {
                "increase" | "decrease" => {
                    let direction = if text(settings, "action") == "increase" {
                        1.0
                    } else {
                        -1.0
                    };
                    let step = settings.get("step").and_then(Value::as_f64).unwrap_or(0.05);
                    arguments.insert(
                        "delta".into(),
                        serde_json::Number::from_f64(direction * step)
                            .map_or(Value::Null, Value::Number),
                    );
                    Planned::Audio {
                        operation: ops::audio::ADJUST,
                        arguments,
                        ready: true,
                    }
                }
                "set" => {
                    arguments.insert(
                        "volume".into(),
                        settings
                            .get("level")
                            .cloned()
                            .unwrap_or_else(|| Value::from(0.5)),
                    );
                    Planned::Audio {
                        operation: ops::audio::SET_VOLUME,
                        arguments,
                        ready: true,
                    }
                }
                _ => Planned::Done(Err(String::from(outcome::UNSUPPORTED))),
            }
        }
        Edge::Rotate { ticks, fine } => {
            let key = if fine { "fineStep" } else { "step" };
            let step = settings.get(key).and_then(Value::as_f64).unwrap_or(0.01);
            // A batched turn can exceed the request's bound; the volume
            // range is far inside it, so clamping changes nothing audible.
            let delta = (step * f64::from(ticks)).clamp(-MAX_DELTA, MAX_DELTA);
            let mut arguments = target_of(settings);
            arguments.insert(
                "delta".into(),
                serde_json::Number::from_f64(delta).map_or(Value::Null, Value::Number),
            );
            Planned::Audio {
                operation: ops::audio::ADJUST,
                arguments,
                ready: true,
            }
        }
        Edge::Touch { .. } => Planned::Audio {
            operation: ops::audio::TOGGLE_MUTE,
            arguments: target_of(settings),
            ready: true,
        },
        Edge::Up | Edge::Push | Edge::TouchHold { .. } => Planned::Done(Ok(None)),
    }
}

/// `{target}` from canonical audio settings.
fn target_of(settings: &Settings) -> Map<String, Value> {
    settings
        .get("target")
        .and_then(Value::as_object)
        .map(target_arguments)
        .unwrap_or_default()
}

pub(super) fn text<'a>(settings: &'a Settings, key: &str) -> &'a str {
    settings
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn sound_arguments(source: &str, value: &str, channel: Value, volume: Option<f64>) -> Settings {
    let mut arguments = Map::new();
    arguments.insert(source.into(), Value::String(value.to_owned()));
    arguments.insert("channel".into(), channel);
    if let Some(volume) = volume.and_then(serde_json::Number::from_f64) {
        arguments.insert("volume".into(), Value::Number(volume));
    }
    arguments
}

/// The next time zone, clearing the retired date-toggle bit.
pub(crate) fn next_zone(settings: &Settings, state: u16, step: i32) -> u16 {
    let count = settings
        .get("zones")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    if count < 2 {
        return state;
    }
    let count = i64::try_from(count).unwrap_or(i64::MAX);
    let zone = (i64::from(state >> 1) + i64::from(step)).rem_euclid(count);
    let zone = u16::try_from(zone).unwrap_or_default();
    zone << 1
}

#[cfg(test)]
mod tests;
