//! `diagnostics`: `show`, `export PATH` and `certify`.
//!
//! Argument checks run before any connection. One sample connects to both
//! daemons concurrently and calls `diagnostics.get` on each, with that
//! daemon's frame limits, then applies the redaction
//! gate. `diagnostics` is always printed (the literal token is in
//! `explicit_summary`).
//!
//! Per component: not running, went away or timed out → `{available:
//! false, reason: "not-running"}`; a daemon error object →
//! `diagnostics-unavailable`; a reply that does not decode (a shape
//! check) → `invalid <component> diagnostics response`, exit 1; a member name
//! the gate prohibits → `unsafe <component> diagnostics response`, exit 1.

use myxstream_ipc::client::{Daemon, Method, Reason};
use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::audio::diagnostics as audio_diagnostics;
use myxstream_ipc::dto::deck::diagnostics as deck_diagnostics;
use serde::Serialize;
use serde::ser::SerializeStruct;

use super::certify;
use super::writer::{expand_user, write_private};
use super::{Context, Done};
use crate::errors::CliError;
use crate::local::paths::refuse_non_utf8_arg;
use crate::output::PlainValue;
use crate::output::Rendered;

/// One component of a sample.
#[derive(Clone, Debug)]
pub(super) enum Component<D> {
    /// The decoded, gated DTO and its plain-value view.
    Available(D, PlainValue),
    /// `not-running` or `diagnostics-unavailable`.
    Unavailable(&'static str),
}

impl<D> Component<D> {
    /// The plain-value view of an available component.
    pub(super) const fn view(&self) -> Option<&PlainValue> {
        match self {
            Self::Available(_, view) => Some(view),
            Self::Unavailable(_) => None,
        }
    }
}

impl<D: Serialize> Serialize for Component<D> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut object = serializer.serialize_struct("Component", 2)?;
        match self {
            Self::Available(dto, _) => {
                object.serialize_field("available", &true)?;
                object.serialize_field("diagnostics", dto)?;
            }
            Self::Unavailable(reason) => {
                object.serialize_field("available", &false)?;
                object.serialize_field("reason", reason)?;
            }
        }
        object.end()
    }
}

/// `{audio, deck}`.
#[derive(Clone, Debug, Serialize)]
pub(super) struct Components {
    pub(super) audio: Component<audio_diagnostics::AudioDiagnostics>,
    pub(super) deck: Component<deck_diagnostics::DeckDiagnostics>,
}

/// One sample: the report of `diagnostics show`.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Report {
    schema_version: u8,
    generated_at: String,
    overall: &'static str,
    pub(super) components: Components,
}

/// The `diagnostics export` result.
#[derive(Debug, Serialize)]
struct Exported<'a> {
    path: &'a str,
    overall: &'static str,
}

pub(super) async fn run(context: &Context<'_>) -> Result<Done, CliError> {
    let parsed = context.parsed;
    let action = parsed.str("action").unwrap_or("show");
    let path = parsed.str("path");
    let output = parsed.str("output").filter(|output| !output.is_empty());
    let interval = parsed.float("interval").unwrap_or(0.5);
    let duration = parsed.float("duration");
    let soak = parsed.flag("soak");
    // Argument checks, before any connection.
    let refusal = match action {
        "show" if path.is_some() => Some("diagnostics show does not take a path"),
        "export" if path.is_none_or(str::is_empty) => Some("diagnostics export requires a path"),
        "certify" if path.is_some() => Some("diagnostics certify does not take a positional path"),
        _ => None,
    };
    if let Some(refusal) = refusal {
        return Err(CliError::Local(refusal.to_owned()));
    }
    #[expect(
        clippy::float_cmp,
        reason = "the argument default of 0.5 is compared exactly"
    )]
    let not_default_interval = interval != 0.5;
    if action != "certify"
        && (duration.is_some() || not_default_interval || soak || output.is_some())
    {
        return Err(CliError::Local(String::from(
            "certification options require diagnostics certify",
        )));
    }
    // A path the CLI writes itself must be the user's bytes, not a lossy
    // rendering of them (the shared path refusal).
    for raw in [path.filter(|_| action == "export"), output]
        .into_iter()
        .flatten()
    {
        refuse_non_utf8_arg(raw, &context.env.non_utf8_args)?;
    }
    match action {
        "certify" => {
            let options = certify::Options {
                duration,
                interval,
                soak,
                output: output.map(|output| expand_user(output, &context.env.home)),
            };
            certify::run(context, options).await
        }
        "export" => {
            let report = sample(context).await?;
            let destination = expand_user(path.unwrap_or_default(), &context.env.home);
            let json = encode(&report)?;
            let target = destination.clone(); // clone: the writer thread owns its path.
            super::blocking(move || write_private(&target, &json))
                .await?
                .map_err(CliError::Local)?;
            let text = destination.to_string_lossy();
            let exported = Exported {
                path: &text,
                overall: report.overall,
            };
            let rendered = Rendered::generic(&exported, &exported).map_err(CliError::Internal)?;
            Ok(report_always(context, &rendered, exit_of(&report)))
        }
        _ => {
            let report = sample(context).await?;
            let rendered = Rendered::new(&report, render(&report)).map_err(CliError::Internal)?;
            Ok(report_always(context, &rendered, exit_of(&report)))
        }
    }
}

/// 0, or 3 when neither daemon answered.
const fn exit_of(report: &Report) -> u8 {
    if matches!(
        (&report.components.audio, &report.components.deck),
        (Component::Unavailable(_), Component::Unavailable(_))
    ) {
        3
    } else {
        0
    }
}

/// Reports `rendered` (always printed) and exits with `code`.
pub(super) fn report_always(context: &Context<'_>, rendered: &Rendered, code: u8) -> Done {
    let text = if context.json() {
        &rendered.json
    } else {
        &rendered.human
    };
    context.reporter.report(text, false);
    Done::Reported(code)
}

/// The pretty JSON of a value the CLI built.
pub(super) fn encode<T: Serialize>(value: &T) -> Result<String, CliError> {
    myxstream_ipc::codec::encode_pretty(value)
        .map_err(|error| CliError::Internal(error.to_string()))
}

/// Takes one sample: both daemons concurrently.
pub(super) async fn sample(context: &Context<'_>) -> Result<Report, CliError> {
    let (audio, deck) = tokio::join!(
        component::<audio_diagnostics::Get>(context, Daemon::Audio, "audio"),
        component::<deck_diagnostics::Get>(context, Daemon::Deck, "deck"),
    );
    let components = Components {
        audio: audio?,
        deck: deck?,
    };
    let available = usize::from(components.audio.view().is_some())
        + usize::from(components.deck.view().is_some());
    Ok(Report {
        schema_version: 1,
        generated_at: utc_now_millis(),
        overall: match available {
            2 => "healthy",
            1 => "degraded",
            _ => "unavailable",
        },
        components,
    })
}

async fn component<M>(
    context: &Context<'_>,
    daemon: Daemon,
    name: &str,
) -> Result<Component<M::Result>, CliError>
where
    M: Method<Params = NoParams>,
    M::Result: Serialize,
{
    let link = match context.connect(daemon).await {
        Ok(link) => link,
        Err(CliError::Unavailable { .. }) => return Ok(Component::Unavailable("not-running")),
        Err(other) => return Err(other),
    };
    let result = link.call::<M>(&NoParams {}).await;
    link.close();
    match result {
        Ok(dto) => gate(dto, name),
        Err(CliError::Unavailable {
            reason: Reason::NotRunning | Reason::WentAway | Reason::Timeout,
            ..
        }) => Ok(Component::Unavailable("not-running")),
        Err(CliError::Unavailable { .. }) => Err(CliError::Local(format!(
            "invalid {name} diagnostics response"
        ))),
        Err(CliError::Daemon(_) | CliError::RequestTooLarge) => {
            Ok(Component::Unavailable("diagnostics-unavailable"))
        }
        Err(other) => Err(other),
    }
}

/// The redaction gate: the component must be
/// the expected one and no member name may contain a prohibited fragment.
fn gate<D: Serialize>(dto: D, name: &str) -> Result<Component<D>, CliError> {
    match myxstream_core::diagnostics::gate(&dto, name) {
        Ok(_) => {}
        Err(myxstream_core::diagnostics::GateError::Invalid) => {
            return Err(CliError::Local(format!(
                "invalid {name} diagnostics response"
            )));
        }
        Err(myxstream_core::diagnostics::GateError::Unsafe) => {
            return Err(CliError::Local(format!(
                "unsafe {name} diagnostics response"
            )));
        }
    }
    let view = PlainValue::from_daemon_dto(&dto).map_err(CliError::Internal)?;
    Ok(Component::Available(dto, view))
}

/// `datetime.now(UTC).isoformat(timespec="milliseconds")`:
/// `YYYY-MM-DDTHH:MM:SS.mmm+00:00`.
pub(super) fn utc_now_millis() -> String {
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

/// A number member as `f64` (`0` when absent or not a number).
pub(super) fn number(value: Option<&PlainValue>) -> f64 {
    match value {
        #[expect(
            clippy::cast_precision_loss,
            reason = "the displayed value deliberately loses precision when converted to a float"
        )]
        Some(PlainValue::Int(value)) => *value as f64,
        Some(PlainValue::Float(value)) => *value,
        _ => 0.0,
    }
}

/// A member's plain value, or the default for a missing member.
fn get_str(value: Option<&PlainValue>, name: &str, default: &str) -> String {
    value
        .and_then(|value| value.get(name))
        .map_or_else(|| default.to_owned(), PlainValue::display)
}

/// The diagnostics text.
fn render(report: &Report) -> String {
    let mut lines = vec![format!("myXstream diagnostics: {}", report.overall)];
    match &report.components.audio {
        Component::Unavailable(reason) => lines.push(format!("Audio Desk: unavailable ({reason})")),
        Component::Available(_, view) => {
            lines.push(connected_line("Audio Desk", view));
            let model = view.get("model");
            lines.push(format!(
                "  {} Input Channels · {} Output Channels · {} Mix Channels",
                get_str(model, "inputChannels", "0"),
                get_str(model, "outputChannels", "0"),
                get_str(model, "routes", "0"),
            ));
        }
    }
    match &report.components.deck {
        Component::Unavailable(reason) => {
            lines.push(format!("Control Desk: unavailable ({reason})"));
        }
        Component::Available(_, view) => {
            lines.push(connected_line("Control Desk", view));
            let connected = match view.get("devices") {
                Some(PlainValue::List(devices)) => devices
                    .iter()
                    .filter(|device| device.get("connected") == Some(&PlainValue::Bool(true)))
                    .count(),
                _ => 0,
            };
            let gauges = view
                .get("hardware")
                .and_then(|hardware| hardware.get("gauges"));
            lines.push(format!(
                "  {connected} device(s) · HID {} · queue {}/{}",
                get_str(view.get("state"), "backend", "unknown"),
                get_str(gauges, "pending", "0"),
                get_str(gauges, "capacity", "0"),
            ));
        }
    }
    lines.join("\n")
}

fn connected_line(title: &str, view: &PlainValue) -> String {
    let uptime = number(
        view.get("daemon")
            .and_then(|daemon| daemon.get("uptimeSeconds")),
    );
    format!("{title}: connected · uptime {uptime:.1}s")
}
