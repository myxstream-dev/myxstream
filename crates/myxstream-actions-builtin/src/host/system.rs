//! The System family: Website, Hotkey Switch, Hotkey, Open, Open Application, Close, Text, Multimedia, Run Command,
//! the desktop integration actions and System information.
//!
//! Every desktop effect is one write to the desktop capability ([`ops::desktop`]);
//! deckd's desktop seam performs it. Multimedia sound playback uses the sound
//! capability. Readouts come from the host's [`DesktopSnapshot`] and the
//! per-control path probe.
//!
//! [`DesktopSnapshot`]: super::services::DesktopSnapshot

use std::collections::HashMap;
use std::sync::Arc;

use myxstream_actions::{
    ActionId, ContextId, Controller, Settings, events::StoredContextBinding,
    presentation::MultimediaState,
};
use serde_json::{Map, Value};

use super::{
    Actor, Edge, Request, Then, Who, Write,
    context::{Child, Context, Validity},
    gestures::child_of,
    outcome::{self, Outcome},
    present::Feedback,
    run::{Planned, is_audio, text},
    services::{ControlRows, HostSnapshot, Service, ops},
};
use crate::manifests::ActionKind;

/// A Hotkey dial sends at most this many hotkeys per rotation event.
const MAX_TICKS: i32 = 8;
const MEDIA_FLASH: std::time::Duration = std::time::Duration::from_millis(600);
/// A desktop write: its operation, arguments and outcome.
type Desktop = (&'static str, Map<String, Value>, Then);

impl Actor {
    /// One edge of a System action.
    #[expect(
        clippy::too_many_arguments,
        reason = "planning needs the selected control, state, edge, and sound owner"
    )]
    pub(super) fn plan_system(
        &mut self,
        id: &ContextId,
        who: Who,
        kind: ActionKind,
        settings: &Settings,
        state: u16,
        edge: Edge,
        owner: &str,
    ) -> Planned {
        if kind == ActionKind::Media && text(settings, "action") == "sound" {
            return Planned::Done(self.plan_sound(id, who, settings, owner, edge));
        }
        if kind == ActionKind::HotkeySwitch && edge == Edge::Down {
            let next = u16::from(state != 1);
            let slot = if state == 0 { "hotkey1" } else { "hotkey2" };
            let Some(hotkey) = hotkey(settings, slot) else {
                self.set_state(id, who, next);
                return Planned::Done(Ok(Some(Outcome::default())));
            };
            let write = Write::new(
                id,
                who,
                Service::Desktop,
                ops::desktop::HOTKEY,
                send(hotkey, 1),
                Then::State(next),
            );
            return Planned::Done(self.queue(write, Outcome::default()));
        }
        let (operation, arguments, then) = match Self::system_write(kind, settings, edge) {
            Ok(write) => write,
            Err(planned) => return planned,
        };
        // A Dial Stack's active member is a shown dial too, so its turn
        // carries the same transient as a standalone dial. Only a
        // turn has one.
        let shown_dial = who == Who::Top
            || (matches!(who, Who::Bank(_))
                && self
                    .contexts
                    .get(id)
                    .is_some_and(|context| context.kind == ActionKind::DialBank));
        if kind == ActionKind::Media
            && shown_dial
            && self.media.borrow().active.is_some()
            && let Edge::Rotate { ticks, .. } = edge
        {
            let face_state = if ticks > 0 {
                MultimediaState::Next
            } else {
                MultimediaState::Previous
            };
            let (token, _) = self.schedule(id, MEDIA_FLASH, super::Timer::MediaFlash);
            if let Some(context) = self.contexts.get_mut(id) {
                context.memory.media_flash = Some((face_state, token));
            }
        }
        let write = Write::new(id, who, Service::Desktop, operation, arguments, then);
        Planned::Done(self.queue(write, Outcome::default()))
    }

    pub(super) fn control_test_desktop(
        kind: ActionKind,
        settings: &Settings,
        initial_state: u16,
    ) -> Option<(&'static str, Settings)> {
        if kind == ActionKind::HotkeySwitch {
            let key = if initial_state == 1 {
                "hotkey2"
            } else {
                "hotkey1"
            };
            return hotkey(settings, key).map(|shortcut| (ops::desktop::HOTKEY, send(shortcut, 1)));
        }
        Self::system_write(kind, settings, Edge::Down)
            .ok()
            .map(|(operation, arguments, _)| (operation, arguments))
    }

    /// The desktop write an edge makes, or what it does instead.
    fn system_write(kind: ActionKind, settings: &Settings, edge: Edge) -> Result<Desktop, Planned> {
        let member = |key: &str| Value::from(text(settings, key));
        let down = edge == Edge::Down;
        Ok(match kind {
            ActionKind::Url if down => website(settings),
            ActionKind::Shortcut => return shortcut(settings, edge),
            ActionKind::File if down => (
                ops::desktop::OPEN_PATH,
                object([("path", member("path"))]),
                Then::Failure,
            ),
            ActionKind::Application if down => (
                ops::desktop::APPLICATION,
                object([
                    ("desktopId", member("desktopId")),
                    ("bringToFront", Value::Bool(flag(settings, "bringToFront"))),
                ]),
                Then::Failure,
            ),
            ActionKind::Close if down => (
                ops::desktop::CLOSE,
                object([
                    ("desktopId", member("desktopId")),
                    ("path", member("path")),
                    ("force", Value::Bool(flag(settings, "force"))),
                ]),
                Then::Closed,
            ),
            ActionKind::Text if down => (
                ops::desktop::TEXT,
                object([
                    ("text", member("text")),
                    ("mode", member("mode")),
                    ("pressEnter", Value::Bool(flag(settings, "pressEnter"))),
                ]),
                Then::Failure,
            ),
            ActionKind::Media => match Self::plan_media(settings, edge) {
                Media::Transport(operation, player) => (
                    ops::desktop::MEDIA,
                    object([
                        ("operation", Value::from(operation)),
                        ("player", Value::from(player)),
                    ]),
                    Then::Failure,
                ),
                Media::None => return Err(Planned::Done(Ok(None))),
            },
            ActionKind::Command if down => (
                ops::desktop::COMMAND,
                object([
                    ("executable", member("executable")),
                    (
                        "arguments",
                        // clone: the request owns its argument list.
                        settings.get("arguments").cloned().unwrap_or(Value::Null),
                    ),
                    ("startIn", member("startIn")),
                ]),
                Then::Text,
            ),
            ActionKind::DesktopIntegration if down => (
                ops::desktop::INTEGRATION,
                object([("operation", member("operation"))]),
                Then::Text,
            ),
            ActionKind::AiUsage if down => (
                ops::desktop::INTEGRATION,
                object([("operation", Value::from("agents"))]),
                Then::Text,
            ),
            // System information is passive; every other edge has no hook.
            _ => return Err(Planned::Done(Ok(None))),
        })
    }

    /// Plans Multimedia transport without any system-volume path. Every
    /// transport goes to the active player, named by the empty `player`.
    /// On a dial a touch tap, its key press,
    /// plays or pauses; the dial press is its alt press, which Multimedia
    /// does not declare.
    fn plan_media(settings: &Settings, edge: Edge) -> Media {
        match edge {
            Edge::Down => transport(text(settings, "action")).map_or(Media::None, |operation| {
                Media::Transport(operation, String::new())
            }),
            Edge::Rotate { ticks, .. } => {
                Media::Transport(if ticks > 0 { "next" } else { "previous" }, String::new())
            }
            Edge::Touch { .. } => Media::Transport("play-pause", String::new()),
            Edge::Up | Edge::Push | Edge::TouchHold { .. } => Media::None,
        }
    }

    /// Read paths in provider-owned tasks. Presses use the serial writer;
    /// neither it nor the provider actor waits for these observations.
    pub(super) fn probe(&mut self, id: &ContextId, who: Who) {
        let Some((owner, placement, _, arguments)) = self
            .contexts
            .get(id)
            .and_then(|context| path_placement(context, id, who))
        else {
            return;
        };
        let observed = self
            .path_observations
            .borrow()
            .get(placement.as_str())
            .filter(|previous| previous.arguments == arguments)
            .map(|previous| previous.probe);
        let owner = owner.to_owned();
        let token = self.token();
        let Some(context) = self.contexts.get_mut(id) else {
            return;
        };
        context
            .memory
            .probes
            .entry(owner)
            .or_insert((token, observed))
            .0 = token;
        let services = self.services.clone(); // clone: the probe task owns the host capability.
        let inbox = self.inbox.clone(); // clone: the task returns its observation to the actor.
        let context = id.to_owned();
        self.tasks.spawn(async move {
            let result = services
                .call(Service::Desktop, ops::desktop::PROBE, arguments)
                .await;
            let _ = inbox
                .send(Request::PathObserved {
                    context,
                    who,
                    token,
                    result,
                })
                .await;
        });
    }

    pub(super) fn record_probe(
        &mut self,
        id: &ContextId,
        who: Who,
        token: u64,
        result: &Result<Value, String>,
    ) {
        let Some(context) = self.contexts.get_mut(id) else {
            return;
        };
        let Some((owner, placement, kind, arguments)) = path_placement(context, id, who) else {
            return;
        };
        let owner = owner.to_owned();
        if let Some((pending, observed)) = context.memory.probes.get_mut(&owner)
            && *pending == token
        {
            let probe = PathProbe::of(kind, result);
            *observed = Some(probe);
            // Catalogue publication can precede the queued hide or redeploy.
            // A late reply for the old binding must not restore its cached mark.
            if self
                .stored_paths
                .as_ref()
                .is_some_and(|paths| paths.get(placement.as_str()) != Some(&arguments))
            {
                return;
            }
            self.path_observations.send_if_modified(|snapshot| {
                if probe.target_unavailable {
                    if snapshot
                        .get(placement.as_str())
                        .is_some_and(|previous| previous.arguments == arguments)
                    {
                        return false;
                    }
                    Arc::make_mut(snapshot).insert(
                        placement.0,
                        PathObservation {
                            context: id.to_owned(),
                            arguments,
                            probe,
                        },
                    );
                    true
                } else if snapshot.contains_key(placement.as_str()) {
                    Arc::make_mut(snapshot).remove(placement.as_str());
                    true
                } else {
                    false
                }
            });
        }
    }

    pub(super) fn probe_context_paths(&mut self, id: &ContextId, only_unavailable: bool) {
        let placements = self
            .contexts
            .get(id)
            .filter(|context| context.visible)
            .map(|context| {
                [Who::Top, Who::Double, Who::Hold]
                    .into_iter()
                    .chain((0..context.children.len()).map(Who::Child))
                    .chain((0..context.bank.len()).map(Who::Bank))
                    .filter(|&who| {
                        !only_unavailable
                            || observed_probe(
                                context,
                                child_of(context, who).map_or("", |child| child.id.as_str()),
                            )
                            .is_some_and(|probe| probe.target_unavailable)
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        for who in placements {
            self.probe(id, who);
        }
    }

    pub(super) fn forget_path_observations(&self, id: &ContextId) {
        self.path_observations.send_if_modified(|snapshot| {
            if !snapshot.values().any(|entry| &entry.context == id) {
                return false;
            }
            Arc::make_mut(snapshot).retain(|_, entry| &entry.context != id);
            true
        });
    }

    pub(super) fn retain_stored_path_observations(&mut self, stored: &[StoredContextBinding]) {
        let paths = stored
            .iter()
            .flat_map(|item| {
                let binding = &item.binding;
                let root = (
                    item.context.deployment_parts().1,
                    &binding.action,
                    binding.controller,
                    &binding.settings,
                );
                std::iter::once(root)
                    .chain(
                        binding
                            .composition
                            .children
                            .iter()
                            .chain(binding.composition.bank.iter())
                            .chain(binding.composition.double_press.iter())
                            .chain(binding.composition.hold.iter())
                            .map(|child| {
                                (
                                    child.id.as_str(),
                                    &child.action,
                                    child.controller,
                                    &child.settings,
                                )
                            }),
                    )
                    .map(|(id, action, controller, settings)| {
                        (binding.device.as_str(), id, action, controller, settings)
                    })
            })
            .filter_map(|(device, id, action, controller, settings)| {
                let arguments = self.stored_path_arguments(action, controller, settings)?;
                Some((ContextId::on_device(device, id).0, arguments))
            })
            .collect::<HashMap<_, _>>();
        self.path_observations.send_if_modified(|snapshot| {
            if snapshot
                .iter()
                .all(|(id, previous)| paths.get(id) == Some(&previous.arguments))
            {
                return false;
            }
            Arc::make_mut(snapshot)
                .retain(|id, previous| paths.get(id) == Some(&previous.arguments));
            true
        });
        self.stored_paths = Some(paths);
    }

    fn stored_path_arguments(
        &self,
        action: &ActionId,
        controller: Controller,
        settings: &Settings,
    ) -> Option<Settings> {
        if action.plugin.as_str() != crate::manifests::ids::PROVIDER {
            return None;
        }
        let kind = crate::manifests::classify(&action.action)?;
        if !matches!(kind, ActionKind::File | ActionKind::Command) {
            return None;
        }
        let validity = Validity::of_stored(
            &self.validators,
            &action.action,
            controller,
            settings,
            &*self.services.zones,
        );
        path_probe_arguments(kind, validity.settings()?)
    }
}

fn path_placement<'a>(
    context: &'a Context,
    id: &ContextId,
    who: Who,
) -> Option<(&'a str, ContextId, ActionKind, Settings)> {
    let (kind, settings, owner) = if let Some(child) = child_of(context, who) {
        (child.kind?, &child.settings, child.id.as_str())
    } else if who == Who::Top {
        (context.kind, &context.settings, "")
    } else {
        return None;
    };
    let arguments = path_probe_arguments(kind, settings.settings()?)?;
    let control = if owner.is_empty() {
        id.deployment_parts().1
    } else {
        owner
    };
    Some((
        owner,
        ContextId::on_device(context.device.as_str(), control),
        kind,
        arguments,
    ))
}

#[derive(Clone)]
pub(super) struct PathObservation {
    context: ContextId,
    pub(super) arguments: Settings,
    pub(super) probe: PathProbe,
}

pub(super) type PathObservations = HashMap<String, PathObservation>;

pub(super) fn path_probe_arguments(kind: ActionKind, settings: &Settings) -> Option<Settings> {
    match kind {
        ActionKind::File => Some(object([
            ("kind", Value::from("file")),
            ("path", Value::from(text(settings, "path"))),
        ])),
        ActionKind::Command => Some(object([
            ("kind", Value::from("command")),
            ("path", Value::from(text(settings, "executable"))),
            ("startIn", Value::from(text(settings, "startIn"))),
        ])),
        _ => None,
    }
}

/// The existing readout and whether the reply identified the configured
/// target itself. A transport failure still has the existing readout.
#[derive(Clone, Copy, Debug)]
pub(super) struct PathProbe {
    kind: ActionKind,
    status: Option<&'static str>,
    target_unavailable: bool,
}

impl PathProbe {
    pub(super) fn of(kind: ActionKind, result: &Result<Value, String>) -> Self {
        let answer = result.as_ref().ok();
        let (status, target_unavailable) = match (kind, answer) {
            (_, Some(Value::Bool(true))) => (None, false),
            (ActionKind::File, answer) => (
                Some(outcome::NO_FILE),
                answer.and_then(Value::as_bool) == Some(false),
            ),
            (ActionKind::Command, None) => (Some(outcome::NO_PROGRAM), false),
            (ActionKind::Command, Some(Value::Object(fields))) => {
                match (
                    fields.get("executable").and_then(Value::as_str),
                    fields.get("startIn").and_then(Value::as_str),
                ) {
                    (Some("ready"), Some("ready")) => (None, false),
                    (Some("missing" | "empty"), _) => (Some(outcome::NO_PROGRAM), true),
                    (Some("unknown"), _) => (Some(outcome::NO_PROGRAM), false),
                    (Some("ready"), start) => (
                        Some(outcome::NO_START_FOLDER),
                        matches!(start, Some("missing" | "notDirectory")),
                    ),
                    (executable, _) => (
                        Some(outcome::NOT_A_PROGRAM),
                        matches!(executable, Some("directory" | "notExecutable")),
                    ),
                }
            }
            _ => (None, false),
        };
        Self {
            kind,
            status,
            target_unavailable,
        }
    }
}

pub(super) fn observed_probe(context: &Context, owner: &str) -> Option<PathProbe> {
    context
        .memory
        .probes
        .get(owner)
        .and_then(|&(_, probe)| probe)
}

pub(super) fn application_missing(settings: &Settings, host: &HostSnapshot) -> Option<bool> {
    let id = text(settings, "desktopId");
    host.desktop
        .applications
        .as_ref()
        .map(|applications| !applications.iter().any(|known| known == id))
}

pub(super) fn virtual_deck_visibility(settings: &Settings, host: &HostSnapshot) -> Option<bool> {
    host.device(text(settings, "device"))
        .and_then(|deck| deck.virtual_visible)
}

pub(super) fn target_needs_attention(
    kind: Option<ActionKind>,
    settings: &Validity,
    host: &HostSnapshot,
    rows: &ControlRows,
    probe: Option<PathProbe>,
) -> bool {
    let Some(settings) = settings.settings() else {
        return false;
    };
    match kind {
        Some(ActionKind::File | ActionKind::Command) => {
            probe.is_some_and(|probe| probe.target_unavailable)
        }
        Some(ActionKind::Application) => application_missing(settings, host) == Some(true),
        Some(ActionKind::VirtualToggle) => {
            host.devices_listed
                && !text(settings, "device").is_empty()
                && virtual_deck_visibility(settings, host).is_none()
        }
        Some(kind) if is_audio(kind) => {
            rows.connected
                && settings
                    .get("target")
                    .and_then(Value::as_object)
                    .is_some_and(|target| rows.row(target).is_none())
        }
        _ => false,
    }
}

pub(super) fn child_target_unavailable(
    context: &Context,
    child: &Child,
    host: &HostSnapshot,
    rows: &ControlRows,
) -> bool {
    target_needs_attention(
        child.kind,
        &child.settings,
        host,
        rows,
        observed_probe(context, &child.id),
    )
}

pub(super) fn context_target_unavailable(
    context: &Context,
    host: &HostSnapshot,
    rows: &ControlRows,
) -> bool {
    target_needs_attention(
        Some(context.kind),
        &context.settings,
        host,
        rows,
        observed_probe(context, ""),
    ) || context
        .children
        .iter()
        .chain(context.bank.iter())
        .chain(context.double_press.iter())
        .chain(context.hold.iter())
        .any(|child| child_target_unavailable(context, child, host, rows))
}

/// What a Multimedia edge does.
enum Media {
    /// An MPRIS transport operation for `player`.
    Transport(&'static str, String),
    None,
}

/// Website: open the address, or call it in the background and report
/// `HTTP <code>`.
fn website(settings: &Settings) -> Desktop {
    let url = Value::from(text(settings, "url"));
    match text(settings, "openWith") {
        "get" => {
            let method = text(settings, "method");
            let mut arguments = object([
                ("url", url),
                (
                    "method",
                    Value::from(if method == "post" { "post" } else { "get" }),
                ),
            ]);
            if method == "post" {
                let content_type = match text(settings, "contentType") {
                    "form" => "application/x-www-form-urlencoded",
                    "text" => "text/plain; charset=utf-8",
                    _ => "application/json",
                };
                arguments.insert("contentType".into(), Value::from(content_type));
                arguments.insert("body".into(), Value::from(text(settings, "body")));
            }
            (ops::desktop::HTTP_GET, arguments, Then::Http)
        }
        browser => {
            let browser = if browser == "default" { "" } else { browser };
            (
                ops::desktop::OPEN_URL,
                object([("url", url), ("browser", Value::from(browser))]),
                Then::Failure,
            )
        }
    }
}

/// Hotkey: the key's hotkey; on a dial `rotateCw`/`rotateCcw` repeated
/// `min(|ticks|, 8)` times, and `press` on a push or tap.
fn shortcut(settings: &Settings, edge: Edge) -> Result<Desktop, Planned> {
    let (slot, repeat) = match edge {
        Edge::Down => ("hotkey", 1),
        Edge::Rotate { ticks, .. } => (
            if ticks > 0 { "rotateCw" } else { "rotateCcw" },
            ticks.saturating_abs().min(MAX_TICKS),
        ),
        Edge::Push | Edge::Touch { .. } => ("press", 1),
        Edge::Up | Edge::TouchHold { .. } => return Err(Planned::Done(Ok(None))),
    };
    match hotkey(settings, slot) {
        None if edge == Edge::Down => Err(Planned::Done(Ok(Some(Outcome::report(
            outcome::CONFIGURE_ACTION,
        ))))),
        None => Err(Planned::Done(Ok(None))),
        Some(hotkey) => Ok((ops::desktop::HOTKEY, send(hotkey, repeat), Then::Failure)),
    }
}

/// The settings value to the MPRIS operation.
fn transport(action: &str) -> Option<&'static str> {
    Some(match action {
        "playPause" => "play-pause",
        "next" => "next",
        "previous" => "previous",
        "stop" => "stop",
        _ => return None,
    })
}

fn hotkey(settings: &Settings, slot: &str) -> Option<Value> {
    settings.get(slot).filter(|value| !value.is_null()).cloned()
}

fn send(hotkey: Value, repeat: i32) -> Map<String, Value> {
    object([("hotkey", hotkey), ("repeat", Value::from(repeat))])
}

fn flag(settings: &Settings, key: &str) -> bool {
    settings.get(key).and_then(Value::as_bool) == Some(true)
}

fn object<const N: usize>(members: [(&str, Value); N]) -> Map<String, Value> {
    members
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

/// A System action's live readout.
pub(super) fn feedback(
    context: &Context,
    kind: ActionKind,
    settings: &Settings,
    host: &HostSnapshot,
) -> Feedback<'static> {
    let desktop = &host.desktop;
    let tool = |name: &str| desktop.tools.iter().any(|tool| tool == name);
    let virtual_keyboard = tool("virtual-keyboard");
    match kind {
        ActionKind::HotkeySwitch | ActionKind::Shortcut => {
            if virtual_keyboard {
                Feedback::new(true, "")
            } else {
                Feedback::new(false, outcome::WAYLAND_INPUT_UNAVAILABLE)
            }
        }
        ActionKind::Text => {
            let available = match text(settings, "mode") {
                "paste" => tool("wl-copy") && virtual_keyboard,
                "" | "type" => tool("wtype") && (!flag(settings, "pressEnter") || virtual_keyboard),
                _ => false,
            };
            if available {
                Feedback::new(true, "")
            } else {
                Feedback::new(false, outcome::WAYLAND_TEXT_UNAVAILABLE)
            }
        }
        ActionKind::File | ActionKind::Command => observed_probe(context, "")
            .filter(|probe| probe.kind == kind)
            .and_then(|probe| probe.status)
            .map_or_else(
                || Feedback::new(true, ""),
                |status| Feedback::new(false, status),
            ),
        ActionKind::Application => {
            if application_missing(settings, host) == Some(true) {
                Feedback::new(false, outcome::APPLICATION_UNAVAILABLE)
            } else {
                Feedback::new(true, "")
            }
        }
        ActionKind::DesktopIntegration => {
            let (available, status) = desktop.integration.readout(text(settings, "operation"));
            let live = status.ends_with(" on");
            Feedback::new(available, status).with_live(live)
        }
        _ => Feedback::new(true, ""),
    }
}

/// The System information readout for one metric.
fn system_information(metric: &str, mount: &str, host: &HostSnapshot) -> Feedback<'static> {
    let readings = &host.desktop.system;
    match metric {
        "memory" => readings.memory.map_or_else(
            || Feedback::new(false, outcome::UNAVAILABLE),
            |percent| Feedback::live(true, format!("{percent}%")),
        ),
        "swap" => readings.swap.as_ref().map_or_else(
            || Feedback::new(false, "NO SWAP"),
            |swap| {
                if swap.total_bytes == 0 {
                    Feedback::new(false, "NO SWAP")
                } else {
                    Feedback::live(true, format!("{}%", swap.percent))
                }
            },
        ),
        "disk" => readings.disks.get(mount).map_or_else(
            || Feedback::new(false, outcome::SAMPLING),
            |disk| Feedback::live(true, format!("{}%", disk.percent)),
        ),
        "temperature" => readings.temperature_celsius.map_or_else(
            || Feedback::new(false, outcome::UNAVAILABLE),
            |temperature| Feedback::live(true, format!("{temperature}°C")),
        ),
        "battery" => readings.battery.as_ref().map_or_else(
            || Feedback::new(false, "NO BATTERY"),
            |battery| Feedback::live(true, format!("{}%", battery.capacity)),
        ),
        _ => readings.cpu.map_or_else(
            || Feedback::new(false, outcome::SAMPLING),
            |percent| Feedback::live(true, format!("{percent}%")),
        ),
    }
}

pub(super) fn control_test_status(metric: &str, mount: &str, host: &HostSnapshot) -> String {
    if metric == "disk" {
        return host.desktop.system.disks.get(mount).map_or_else(
            || String::from(outcome::UNAVAILABLE),
            |disk| format!("{}%", disk.percent),
        );
    }
    system_information(metric, mount, host).status().to_owned()
}
