//! The Diagnostics dialogue and the Advanced **Export diagnostics…** report.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use iced::widget::{Column, Space, column, container, row};
use iced::{Alignment, Element, Length, Task};
use myxstream_ipc::client::{ClientError, Reason};
use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::audio::diagnostics::{
    AudioDiagnostics, Get as AudioGet, SessionDiagnostics,
};
use myxstream_ipc::dto::deck::diagnostics::{DeckDiagnostics, Get as DeckGet};
use myxstream_widgets::focus::FocusId;
use myxstream_widgets::om::{ButtonVariant, OmButton, OmDialog, OmDivider, OmScrim, OmScrollView};
use myxstream_widgets::text::{OmSectionLabel, OmText, TextRole};

use super::{DIAGNOSTICS_ENTRY, SETTINGS_ENTRY};
use crate::app::{RootCtx, ViewCtx};
use crate::models::overlay::{EntryId, OverlayEntry, OverlayKind};
use crate::models::toasts::Severity;
use crate::platform::files::write_private_diagnostics;
use crate::screens::{OverlayContent, Placement, ScreenDue, ScreenKey};

/// The `serde` wire spelling of a unit enum. A macro, not a generic
/// function, so the GUI names no `serde` bound (`serde` is an optional
/// dependency of the harness and instrument features).
macro_rules! wire {
    ($value:expr) => {
        serde_json::to_value($value)
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_else(|| "Unknown".to_owned())
    };
}

/// `min(720, window − 36) × min(590, window − 36)`.
const WIDTH: f32 = 720.0;
const HEIGHT: f32 = 590.0;
/// The reason when the portal refuses the save request.
pub const SAVE_REFUSED: &str = "the save request was refused";
/// The `Refreshing…` indicator stays at least this long.
const MIN_REFRESH: Duration = Duration::from_millis(1_000);
/// Recent activity keeps the latest 20 rows.
const RECENT_ROWS: usize = 20;

pub mod ids {
    pub const REFRESH: &str = "diagnosticsRefresh";
    pub const CLOSE: &str = "diagnosticsClose";
    pub const INDICATOR: &str = "diagnosticsRefreshIndicator";
    pub const ROW: &str = "diagnosticsRow";
}

#[derive(Clone, Debug)]
pub enum Event {
    Open,
    Refresh,
    Audio(Arc<Result<AudioDiagnostics, String>>),
    Deck(Arc<Result<DeckDiagnostics, String>>),
    MinimumElapsed,
    Close,
    Exported(Result<(PathBuf, &'static str), Arc<str>>),
}

/// The dialogue keeps the last diagnostics; a refresh replaces them
/// as each daemon answers.
#[derive(Clone, Debug, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the pending flags and indicator visibility are independent states"
)]
pub struct State {
    audio: Option<AudioDiagnostics>,
    deck: Option<DeckDiagnostics>,
    audio_pending: bool,
    deck_pending: bool,
    minimum_running: bool,
    indicator: bool,
    export_feedback: Option<String>,
    /// The entry the dialogue opens above (the Settings sheet or a Control Desk device
    /// sheet); `None` is the Settings sheet.
    owner: Option<EntryId>,
}

impl State {
    /// Opens the dialogue above `owner` (both Devices hosts).
    pub fn open_for(&mut self, owner: EntryId, ctx: &mut RootCtx<'_>) -> Task<Event> {
        self.owner = Some(owner);
        self.update(Event::Open, ctx)
    }

    pub fn update(&mut self, event: Event, ctx: &mut RootCtx<'_>) -> Task<Event> {
        match event {
            // `show()`: refresh, then open.
            Event::Open => {
                let refresh = self.refresh(ctx);
                let _opened = ctx.try_open_overlay(
                    OverlayEntry::new(
                        EntryId::new(DIAGNOSTICS_ENTRY),
                        ScreenKey::Settings,
                        OverlayKind::Dialog,
                    )
                    .route("settings.diagnostics")
                    .owner_entry(
                        self.owner
                            .clone() // clone: the entry names its owner; the state keeps it.
                            .unwrap_or_else(|| EntryId::new(SETTINGS_ENTRY)),
                    )
                    .initial_focus(FocusId(ids::REFRESH.to_owned())),
                );
                return refresh;
            }
            Event::Refresh => {
                if !self.indicator {
                    return self.refresh(ctx);
                }
            }
            Event::Audio(result) => {
                self.audio_pending = false;
                // clone: the paired refresh may retain the shared reply.
                match
                    // clone: another view may retain the shared reply.
                    Arc::try_unwrap(result).unwrap_or_else(|shared| (*shared).clone())
                {
                    Ok(value) => self.audio = Some(value),
                    Err(error) => ctx.notify(
                        "settings-diagnostics-audio",
                        "Diagnostics",
                        format!("Couldn't refresh audio diagnostics: {error}"),
                        Severity::Error,
                        false,
                    ),
                }
                self.settle();
            }
            Event::Deck(result) => {
                self.deck_pending = false;
                // clone: the paired refresh may retain the shared reply.
                match
                    // clone: another view may retain the shared reply.
                    Arc::try_unwrap(result).unwrap_or_else(|shared| (*shared).clone())
                {
                    Ok(value) => self.deck = Some(value),
                    Err(error) => ctx.notify(
                        "settings-diagnostics-deck",
                        "Diagnostics",
                        format!("Couldn't refresh Control Deck diagnostics: {error}"),
                        Severity::Error,
                        false,
                    ),
                }
                self.settle();
            }
            Event::MinimumElapsed => {
                self.minimum_running = false;
                self.settle();
            }
            Event::Close => ctx.close_overlay(EntryId::new(DIAGNOSTICS_ENTRY)),
            Event::Exported(result) => {
                let (text, severity) = match result {
                    Ok((path, overall)) => (
                        format!(
                            "Diagnostics saved to {}. Overall status: {overall}.",
                            path.display()
                        ),
                        Severity::Info,
                    ),
                    Err(reason) => (
                        format!("Couldn't save diagnostics: {reason}."),
                        Severity::Error,
                    ),
                };
                ctx.announce(text.clone()); // clone: the live region and notification each own it.
                ctx.notify(
                    "settings-diagnostics-export",
                    "Diagnostics",
                    text,
                    severity,
                    false,
                );
                self.export_feedback = None;
            }
        }
        Task::none()
    }

    /// `refresh()`.
    fn refresh(&mut self, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let audio = ctx.audio().handle().cloned();
        let deck = ctx.deck().handle().cloned();
        self.audio_pending = audio.is_some();
        self.deck_pending = deck.is_some();
        self.indicator = true;
        self.minimum_running = true;
        let now = ctx.now();
        ctx.schedule(now + MIN_REFRESH, ScreenDue::SettingsDiagnosticsMinimum);
        let audio = audio.map_or_else(Task::none, |handle| {
            Task::perform(handle.call::<AudioGet>(NoParams {}), |result| {
                Event::Audio(Arc::new(result.map_err(|error| error.to_string())))
            })
        });
        let deck = deck.map_or_else(Task::none, |handle| {
            Task::perform(handle.call::<DeckGet>(NoParams {}), |result| {
                Event::Deck(Arc::new(result.map_err(|error| error.to_string())))
            })
        });
        Task::batch([audio, deck])
    }

    /// `settleRefreshIndicator()`.
    fn settle(&mut self) {
        if !self.audio_pending && !self.deck_pending && !self.minimum_running {
            self.indicator = false;
        }
    }

    /// Return/Enter/Space or an AT Click on the dialogue's buttons.
    pub fn activate(&mut self, id: &str, ctx: &mut RootCtx<'_>) -> Option<Task<Event>> {
        match id {
            ids::REFRESH => Some(self.update(Event::Refresh, ctx)),
            ids::CLOSE => Some(self.update(Event::Close, ctx)),
            _ => None,
        }
    }

    /// The bare R and C shortcuts while the dialogue is open.
    pub fn bare_key(&mut self, letter: char, ctx: &mut RootCtx<'_>) -> Option<Task<Event>> {
        match letter {
            'r' => Some(self.update(Event::Refresh, ctx)),
            'c' => Some(self.update(Event::Close, ctx)),
            _ => None,
        }
    }

    /// Both daemons are read *after* the destination is chosen,
    /// gated by the CLI's own gate (`myxstream_core::diagnostics::gate`),
    /// and written as the diagnostics report. A cancelled chooser does nothing
    /// (the platform seam reports cancel and refusal alike).
    pub fn export_path(path: Option<PathBuf>, ctx: &mut RootCtx<'_>) -> Task<Event> {
        let Some(path) = path else {
            return Task::none();
        };
        let audio = ctx.audio().handle().cloned();
        let deck = ctx.deck().handle().cloned();
        let reported = path.clone(); // clone: the feedback names the saved path.
        Task::perform(
            async move {
                let audio_call = async {
                    match audio {
                        Some(handle) => handle.call::<AudioGet>(NoParams {}).await.map(Some),
                        None => Ok(None),
                    }
                };
                let deck_call = async {
                    match deck {
                        Some(handle) => handle.call::<DeckGet>(NoParams {}).await.map(Some),
                        None => Ok(None),
                    }
                };
                let (audio, deck) = tokio::join!(audio_call, deck_call);
                let audio =
                    export_component(audio.map(|reply| reply.map(serde_json::to_value)), "audio")?;
                let deck =
                    export_component(deck.map(|reply| reply.map(serde_json::to_value)), "deck")?;
                let up = |component: &serde_json::Value| {
                    usize::from(component.get("available") == Some(&serde_json::Value::Bool(true)))
                };
                let available = up(&audio) + up(&deck);
                let overall = match available {
                    2 => "healthy",
                    1 => "degraded",
                    _ => "unavailable",
                };
                let report = serde_json::json!({
                    "schemaVersion": 1,
                    "generatedAt": utc_now_millis(),
                    "overall": overall,
                    "components": {"audio": audio, "deck": deck},
                });
                let encoded = serde_json::to_string_pretty(&report)
                    .map_err(|_| String::from("the diagnostics response was invalid"))?;
                tokio::task::spawn_blocking(move || write_private_diagnostics(&path, &encoded))
                    .await
                    .map_err(|_| String::from("the file could not be written"))??;
                Ok::<&'static str, String>(overall)
            },
            move |result| {
                Event::Exported(result.map(|overall| (reported, overall)).map_err(Arc::from))
            },
        )
    }

    pub fn export_feedback(&self) -> Option<&str> {
        self.export_feedback.as_deref()
    }

    pub fn view<'a>(&'a self, ctx: &ViewCtx<'a>) -> OverlayContent<'a, Event> {
        let skin = ctx.skin;
        let roles = skin.roles();
        let refresh_id = FocusId(ids::REFRESH.to_owned());
        let close_id = FocusId(ids::CLOSE.to_owned());
        let mut header_row = row![
            column![
                OmText::new("Diagnostics", skin)
                    .role(TextRole::Title)
                    .bold(),
                OmText::new(
                    "Local, bounded support data · no telemetry or authored content",
                    skin,
                )
                .role(TextRole::BodySmall)
                .color(roles.text_secondary),
            ]
            .spacing(skin.metrics().space(4.0))
            .width(Length::Fill),
        ]
        .spacing(skin.metrics().space(12.0))
        .align_y(Alignment::Center)
        .padding(skin.metrics().space(20.0));
        if self.indicator {
            header_row = header_row.push(
                OmText::new("Refreshing…", skin)
                    .role(TextRole::BodySmall)
                    .color(roles.text_secondary)
                    .object_name(ids::INDICATOR),
            );
        }
        header_row = header_row.push(
            OmButton::new("Refresh", skin)
                .compact(true)
                .variant(ButtonVariant::Outline)
                .enabled_action(!self.indicator)
                .object_name(ids::REFRESH)
                .focus(refresh_id.clone(), ctx.focus.is_focused(&refresh_id)) // clone: the button owns its focus id.
                .ring_visible(ctx.focus.shows_ring(&refresh_id))
                .on_press(Event::Refresh),
        );
        let header = column![header_row, OmDivider::new(skin)];
        let footer = column![
            OmDivider::new(skin),
            row![
                OmText::new(
                    "R refreshes · Escape closes · Full safe JSON: myxstream diagnostics --json",
                    skin,
                )
                .role(TextRole::BodySmall)
                .color(roles.text_secondary)
                .width(Length::Fill),
                OmButton::new("Close", skin)
                    .compact(true)
                    .variant(ButtonVariant::Outline)
                    .object_name(ids::CLOSE)
                    .focus(close_id.clone(), ctx.focus.is_focused(&close_id)) // clone: the button owns its focus id.
                    .ring_visible(ctx.focus.shows_ring(&close_id))
                    .on_press(Event::Close),
            ]
            .align_y(Alignment::Center)
            .padding(skin.metrics().space(16.0)),
        ];
        let body = OmScrollView::new(
            container(self.groups(ctx))
                .padding(skin.metrics().space(20.0))
                .width(Length::Fill),
            skin,
        )
        .focus_reveal_id("settingsDiagnosticsScroll");
        let dialog = OmDialog::new(body, skin)
            .component_type("DiagnosticsDialog")
            .object_name(DIAGNOSTICS_ENTRY)
            .title("Diagnostics")
            .width(WIDTH.min((ctx.window_size.width - 36.0).max(0.0)))
            .height(HEIGHT.min((ctx.window_size.height - 36.0).max(0.0)))
            .header(header)
            .footer(footer)
            .dismiss_on_outside(true)
            .native_child(ctx.overlays.swallows_keys())
            .on_dismiss(|_| Event::Close);
        OverlayContent::new(dialog, Placement::Centered).backdrop(OmScrim::new(skin))
    }

    /// The groups: SERVICES always; AUDIO
    /// with an audio sample; CONTROL HARDWARE and PUBLIC PLUGINS
    /// with a deck sample; RECENT ACTIVITY when any.
    #[expect(
        clippy::too_many_lines,
        reason = "one projection keeps the five diagnostic groups in display order"
    )]
    fn groups<'a>(&'a self, ctx: &ViewCtx<'a>) -> Element<'a, Event> {
        let skin = ctx.skin;
        let mut rows = Rows::new(ctx);
        let audio_value = if !ctx.audio_connected {
            "Disconnected"
        } else if self.audio.is_some() {
            "Connected"
        } else {
            "Loading…"
        };
        let deck_value = if ctx.deck.handle().is_none() {
            "Disconnected"
        } else if self.deck.is_some() {
            "Connected"
        } else {
            "Loading…"
        };
        let mut body = Column::new()
            .push(OmSectionLabel::new("SERVICES", skin))
            .push(rows.row("Audio Desk", audio_value))
            .push(rows.row("Control Desk", deck_value));
        if let Some(audio) = &self.audio {
            body = body
                .push(Space::new().height(Length::Fixed(skin.metrics().space(20.0))))
                .push(OmSectionLabel::new("AUDIO", skin))
                .push(rows.row(
                    "Mixer",
                    format!(
                        "{} inputs · {} outputs · {} mix channels",
                        audio.model.input_channels.get(),
                        audio.model.output_channels.get(),
                        audio.model.routes.get()
                    ),
                ))
                .push(rows.row(
                    "Meter watches / scope taps",
                    format!(
                        "{} / {}",
                        gauge(&audio.daemon, "meterWatches"),
                        gauge(&audio.daemon, "scopeTaps")
                    ),
                ));
            if let Some(omitted) = non_zero_gauge(&audio.daemon, "deviceRowsOmitted") {
                body = body.push(rows.row("Device rows omitted", omitted));
            }
            body = body.push(rows.row(
                "Pin reconciliation p95",
                timing(&audio.daemon, "pinReconcile"),
            ));
        }
        if let Some(deck) = self.deck.as_ref().map(DeckDiagnostics::parts) {
            body = body
                .push(Space::new().height(Length::Fixed(skin.metrics().space(20.0))))
                .push(OmSectionLabel::new("CONTROL HARDWARE", skin))
                .push(rows.row("HID state", wire!(&deck.state.backend)))
                .push(rows.row(
                    "Display queue",
                    format!(
                        "{} pending · {} active · capacity {}",
                        gauge(&deck.hardware, "pending"),
                        gauge(&deck.hardware, "inflight"),
                        gauge(&deck.hardware, "capacity")
                    ),
                ))
                .push(rows.row(
                    "HID write / native dispatch p95",
                    format!(
                        "{} / {}",
                        timing(&deck.hardware, "write"),
                        timing(&deck.runtime, "dispatch")
                    ),
                ));
            for device in deck.devices.parts().as_slice() {
                let usb = device.usb.map_or_else(
                    || "0000:0000".to_owned(),
                    |usb| format!("{:04x}:{:04x}", usb.vid.get(), usb.pid.get()),
                );
                let firmware = device.firmware.as_ref().map_or_else(
                    || " · FW unavailable".to_owned(),
                    |value| format!(" · FW {value}"),
                );
                body = body.push(rows.row(
                    device.id.as_str(),
                    format!(
                        "{} · {usb}{firmware}{}",
                        device.model,
                        if device.connected {
                            " · connected"
                        } else {
                            " · offline"
                        }
                    ),
                ));
            }
            body = body
                .push(Space::new().height(Length::Fixed(skin.metrics().space(20.0))))
                .push(OmSectionLabel::new("PUBLIC PLUGINS", skin))
                .push(rows.row(
                    "Installed / runtime state",
                    if deck.plugins.available {
                        format!(
                            "{} installed · {}",
                            deck.plugins.installed.get(),
                            state_counts(&deck.plugins.states)
                        )
                    } else {
                        "Unavailable".to_owned()
                    },
                ));
        }
        let activity = self.activity();
        if !activity.is_empty() {
            body = body
                .push(Space::new().height(Length::Fixed(skin.metrics().space(20.0))))
                .push(OmSectionLabel::new("RECENT ACTIVITY", skin));
            for (name, outcome) in activity {
                body = body.push(rows.row(name, outcome));
            }
        }
        body.width(Length::Fill).into()
    }

    /// `activity()`: audio daemon, deck
    /// daemon, hardware, runtime, audio bridge, in that order; the last 20,
    /// newest first.
    fn activity(&self) -> Vec<(String, String)> {
        let mut sessions: Vec<&SessionDiagnostics> = Vec::new();
        if let Some(audio) = &self.audio {
            sessions.push(&audio.daemon);
        }
        if let Some(deck) = self.deck.as_ref().map(DeckDiagnostics::parts) {
            sessions.extend([
                &deck.daemon,
                &deck.hardware,
                &deck.runtime,
                &deck.audio_peer,
            ]);
        }
        let rows: Vec<(String, String)> = sessions
            .into_iter()
            .flat_map(|session| session.recent_activity.as_slice().iter())
            .map(|item| {
                (
                    format!("{} · {}", item.component.as_str(), item.code.as_str()),
                    item.outcome.as_str().to_owned(),
                )
            })
            .collect();
        let start = rows.len().saturating_sub(RECENT_ROWS);
        rows.into_iter().skip(start).rev().collect()
    }
}

/// `DiagnosticRow`: a secondary name and
/// a heading value, numbered object names in order.
struct Rows<'c, 'a> {
    ctx: &'c ViewCtx<'a>,
    next: usize,
}

impl<'c, 'a> Rows<'c, 'a> {
    const fn new(ctx: &'c ViewCtx<'a>) -> Self {
        Self { ctx, next: 0 }
    }

    fn row(&mut self, name: impl Into<String>, value: impl Into<String>) -> Element<'a, Event> {
        let skin = self.ctx.skin;
        let index = self.next;
        self.next += 1;
        row![
            OmText::new(name.into(), skin)
                .color(skin.roles().text_secondary)
                .width(Length::Fill),
            OmText::new(value.into(), skin).object_name(format!("{}_{index}", ids::ROW)),
        ]
        .spacing(skin.metrics().space(20.0))
        .into()
    }
}

/// A gauge, 0 when absent (`|| 0`).
fn gauge(session: &SessionDiagnostics, name: &str) -> String {
    session
        .gauges
        .as_slice()
        .iter()
        .find(|(key, _)| key.as_str() == name)
        .map_or_else(|| "0".to_owned(), |(_, value)| value.get().to_string())
}

/// A present non-zero gauge, for diagnostics rows that are omitted at zero.
fn non_zero_gauge(session: &SessionDiagnostics, name: &str) -> Option<String> {
    session
        .gauges
        .as_slice()
        .iter()
        .find(|(key, value)| key.as_str() == name && value.get() > 0.0)
        .map(|(_, value)| value.get().to_string())
}

/// `timing()`: p95 to one decimal, or
/// "Not sampled".
fn timing(session: &SessionDiagnostics, name: &str) -> String {
    session
        .timings
        .as_slice()
        .iter()
        .find(|(key, _)| key.as_str() == name)
        .map_or_else(
            || "Not sampled".to_owned(),
            |(_, value)| format!("{:.1} ms", value.p95_ms.get()),
        )
}

/// `stateCounts()`: `"<count> <state>"` by
/// state name, or "none running".
fn state_counts(
    states: &myxstream_ipc::dto::audio::values::BoundedMap<
        myxstream_ipc::dto::plugin::lifecycle::LifecycleState,
        myxstream_ipc::types::Count,
        5,
    >,
) -> String {
    let mut rows: Vec<(String, u64)> = states
        .as_slice()
        .iter()
        .map(|(state, count)| (wire!(state), count.get()))
        .collect();
    if rows.is_empty() {
        return "none running".to_owned();
    }
    rows.sort();
    rows.into_iter()
        .map(|(state, count)| format!("{count} {state}"))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// One component of the diagnostics report, through the CLI's gate
/// (`myxstream_core::diagnostics::gate`); the reasons follow a fixed table.
fn export_component(
    result: Result<Option<Result<serde_json::Value, serde_json::Error>>, ClientError>,
    component: &str,
) -> Result<serde_json::Value, String> {
    match result {
        Ok(Some(Ok(dto))) => myxstream_core::diagnostics::gate(&dto, component)
            .map(|diagnostics| {
                serde_json::json!({
                    "available": true,
                    "diagnostics": diagnostics,
                })
            })
            .map_err(|_| String::from("the diagnostics response was invalid")),
        Ok(None)
        | Err(ClientError::DaemonUnavailable(
            Reason::NotRunning | Reason::WentAway | Reason::Timeout,
        )) => Ok(serde_json::json!({
            "available": false,
            "reason": "not-running",
        })),
        Err(ClientError::Rpc(_)) => Ok(serde_json::json!({
            "available": false,
            "reason": "diagnostics-unavailable",
        })),
        Ok(Some(Err(_))) | Err(_) => Err(String::from("the diagnostics response was invalid")),
    }
}

/// `datetime.now(UTC).isoformat(timespec="milliseconds")`, as
/// `myxstream diagnostics export` writes it.
fn utc_now_millis() -> String {
    let now = time::OffsetDateTime::now_utc();
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}+00:00",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second(),
        now.millisecond()
    )
}
