//! `diagnostics certify`: the sampling loop and the pure evaluation of
//! the certification checks, over the plain-value view of each sample.
//!
//! On the wire every gauge is a finite number, so `display-queue-bound`
//! accepts a whole, non-negative number (`64` or `64.0`).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::Duration;

use serde::Serialize;

use super::diagnostics::{Report, encode, report_always, sample, utc_now_millis};
use super::writer::write_private;
use super::{Context, Done, blocking};
use crate::errors::CliError;
use crate::output::PlainValue;
use crate::output::Rendered;

/// The parsed certification options.
#[derive(Debug)]
pub(super) struct Options {
    pub(super) duration: Option<f64>,
    pub(super) interval: f64,
    pub(super) soak: bool,
    /// The `~`-expanded `--output` path.
    pub(super) output: Option<PathBuf>,
}

/// One check of the result.
#[derive(Clone, Debug, Serialize)]
pub(super) struct Check {
    id: &'static str,
    status: &'static str,
    detail: String,
}

/// The certification result.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Certification {
    schema_version: u8,
    outcome: &'static str,
    samples: usize,
    duration_seconds: f64,
    checks: Vec<Check>,
    generated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    output: Option<String>,
}

const EIGHT_HOURS: f64 = 28_800.0;

pub(super) async fn run(context: &Context<'_>, options: Options) -> Result<Done, CliError> {
    let duration = options
        .duration
        .unwrap_or(if options.soak { EIGHT_HOURS } else { 5.0 });
    let interval = options.interval;
    let duration_ok = duration.is_finite() && (0.01..=86_400.0).contains(&duration);
    let interval_ok = interval.is_finite() && (0.01..=60.0).contains(&interval);
    if !duration_ok || !interval_ok {
        return Err(CliError::InvalidValue(String::from(
            "duration must be 0.01-86400 seconds and interval 0.01-60 seconds",
        )));
    }
    let started = tokio::time::Instant::now();
    let mut samples = Samples::default();
    let (last, elapsed) = loop {
        let report = sample(context).await?;
        let remaining = duration - started.elapsed().as_secs_f64();
        if remaining <= 0.0 {
            let elapsed = started.elapsed().as_secs_f64();
            samples.observe(&report);
            break (report, elapsed);
        }
        // The interval starts at receipt, including time spent examining the sample.
        let delay = tokio::time::sleep(Duration::from_secs_f64(interval.min(remaining)));
        samples.observe(&report);
        drop(report);
        delay.await;
    };
    let mut result = evaluate(&samples, &last, elapsed, options.soak);
    result.generated_at = utc_now_millis();
    if let Some(path) = &options.output {
        let json = encode(&result)?;
        let target = path.clone(); // clone: the writer thread owns its path.
        blocking(move || write_private(&target, &json))
            .await?
            .map_err(CliError::Local)?;
        result.output = Some(path.to_string_lossy().into_owned());
    }
    let code = u8::from(result.outcome != "passed");
    let rendered = Rendered::new(&result, render(&result)).map_err(CliError::Internal)?;
    Ok(report_always(context, &rendered, code))
}

/// The certification text.
fn render(result: &Certification) -> String {
    let mut lines = vec![
        format!("myXstream certification: {}", result.outcome),
        format!(
            "{} samples over {:.1}s",
            result.samples, result.duration_seconds
        ),
    ];
    for check in &result.checks {
        lines.push(format!(
            "[{:<7}] {} · {}",
            check.status.to_uppercase(),
            check.id,
            check.detail
        ));
    }
    if let Some(output) = &result.output {
        lines.push(format!("Report: {output}"));
    }
    lines.join("\n")
}

/// `value` rounded to three places (correctly rounded, as `{:.3}` formats).
fn round3(value: f64) -> f64 {
    format!("{value:.3}").parse().unwrap_or(value)
}

fn check(id: &'static str, pass: bool, detail: impl Into<String>) -> Check {
    Check {
        id,
        status: if pass { "pass" } else { "fail" },
        detail: detail.into(),
    }
}

#[derive(Default)]
struct DisplayQueue {
    peak: Option<(f64, f64)>,
    exceeded: Option<(f64, f64)>,
    invalid: bool,
}

impl DisplayQueue {
    fn observe(&mut self, deck: Option<&PlainValue>) {
        let gauges = deck
            .and_then(|view| view.get("hardware"))
            .and_then(|hardware| hardware.get("gauges"));
        let (Some(pending), Some(capacity)) = (
            gauges.and_then(|gauges| gauges.get("pending")),
            gauges.and_then(|gauges| gauges.get("capacity")),
        ) else {
            return;
        };
        let (Some(pending), Some(capacity)) = (whole(Some(pending)), whole(Some(capacity))) else {
            self.invalid = true;
            return;
        };
        if self.peak.is_none_or(|(previous, bound)| {
            pending > previous || (pending >= previous && capacity < bound)
        }) {
            self.peak = Some((pending, capacity));
        }
        if pending > capacity {
            self.exceeded.get_or_insert((pending, capacity));
        }
    }

    fn check(&self) -> Check {
        const ID: &str = "display-queue-bound";
        let Some((pending, capacity)) = self.peak else {
            return if self.invalid {
                check(
                    ID,
                    false,
                    "pending and capacity must be whole, non-negative numbers",
                )
            } else {
                Check {
                    id: ID,
                    status: "not-run",
                    detail: String::from("not measured (no paired pending and capacity gauges)"),
                }
            };
        };
        let mut detail = format!("peak pending display work {pending:.0}, bound {capacity:.0}");
        if let Some((over, bound)) = self.exceeded.filter(|_| pending <= capacity) {
            let _ = write!(
                detail,
                ". Another sample had {over:.0} pending, bound {bound:.0}"
            );
        }
        if self.invalid {
            detail.push_str(". Pending and capacity must be whole, non-negative numbers");
        }
        check(ID, self.exceeded.is_none() && !self.invalid, detail)
    }
}

/// The two components' plain-value views of a sample, audio first.
fn views(report: &Report) -> [Option<&PlainValue>; 2] {
    [
        report.components.audio.view(),
        report.components.deck.view(),
    ]
}

/// Every available component's `daemon`, `hardware`,
/// `runtime` and `audioPeer` section that has a `counters` object.
fn sections(report: &Report) -> impl Iterator<Item = &PlainValue> {
    views(report).into_iter().flatten().flat_map(|view| {
        ["daemon", "hardware", "runtime", "audioPeer"]
            .into_iter()
            .filter_map(|name| view.get(name))
            .filter(|section| matches!(section.get("counters"), Some(PlainValue::Dict(_))))
    })
}

fn int(value: Option<&PlainValue>) -> Option<i64> {
    match value {
        Some(PlainValue::Int(value)) => Some(*value),
        _ => None,
    }
}

/// A whole, non-negative gauge (`64` or `64.0`).
fn whole(value: Option<&PlainValue>) -> Option<f64> {
    match value {
        #[expect(clippy::cast_precision_loss, reason = "gauges are small counts")]
        Some(PlainValue::Int(value)) if *value >= 0 => Some(*value as f64),
        Some(PlainValue::Float(value))
            if value.is_finite() && *value >= 0.0 && value.fract() == 0.0 =>
        {
            Some(*value)
        }
        _ => None,
    }
}

fn members(value: Option<&PlainValue>) -> &[(String, PlainValue)] {
    match value {
        Some(PlainValue::Dict(members)) => members,
        _ => &[],
    }
}

/// Last values at each section position, across missing samples and counters.
#[derive(Default)]
struct CounterContinuity {
    previous: HashMap<usize, HashMap<String, i64>>,
    broken: bool,
}

impl CounterContinuity {
    fn observe<'a>(&mut self, sections: impl IntoIterator<Item = &'a PlainValue>) {
        for (index, section) in sections.into_iter().enumerate() {
            let previous = self.previous.entry(index).or_default();
            for (name, value) in members(section.get("counters")) {
                let Some(value) = int(Some(value)).filter(|value| *value >= 0) else {
                    self.broken = true;
                    continue;
                };
                if let Some(last) = previous.get_mut(name) {
                    self.broken |= value < *last;
                    *last = value;
                } else {
                    // clone: a new counter name outlives this sample.
                    previous.insert(name.clone(), value);
                }
            }
        }
    }
}

fn within_bounds(section: &PlainValue) -> bool {
    let bounds = section.get("bounds");
    let (Some(timing_limit), Some(activity_limit)) = (
        int(bounds.and_then(|bounds| bounds.get("timingSamplesPerMetric"))),
        int(bounds.and_then(|bounds| bounds.get("recentActivity"))),
    ) else {
        return false;
    };
    let activity = match section.get("recentActivity") {
        Some(PlainValue::List(items)) => items.len(),
        _ => 0,
    };
    i64::try_from(activity).unwrap_or(i64::MAX) <= activity_limit
        && members(section.get("timings")).iter().all(|(_, timing)| {
            let window = match timing.get("windowCount") {
                None => Some(0.0),
                #[expect(clippy::cast_precision_loss, reason = "a bounded count")]
                Some(PlainValue::Int(count)) => Some(*count as f64),
                Some(PlainValue::Float(count)) => Some(*count),
                _ => None,
            };
            #[expect(clippy::cast_precision_loss, reason = "a bounded count")]
            let over = window.is_none_or(|window| window > timing_limit as f64);
            matches!(timing, PlainValue::Dict(_)) && !over
        })
}

fn is_failure_counter(name: &str) -> bool {
    let folded = name.to_lowercase();
    ["failed", "failures", "refused"]
        .iter()
        .any(|fragment| folded.contains(fragment))
}

#[derive(Default)]
struct Samples {
    count: usize,
    incomplete: bool,
    unbounded: bool,
    display: DisplayQueue,
    continuity: CounterContinuity,
    first_failures: Vec<Vec<(String, Option<i64>)>>,
}

impl Samples {
    fn observe(&mut self, report: &Report) {
        let [audio, deck] = views(report);
        self.incomplete |= audio.is_none() || deck.is_none();
        self.unbounded |= !sections(report).all(within_bounds);
        self.display.observe(deck);
        self.continuity.observe(sections(report));
        if self.count == 0 {
            self.first_failures = sections(report)
                .map(|section| {
                    members(section.get("counters"))
                        .iter()
                        .filter(|(name, _)| is_failure_counter(name))
                        // clone: the first sample's failure counter names survive sampling.
                        .map(|(name, value)| (name.clone(), int(Some(value))))
                        .collect()
                })
                .collect();
        }
        self.count += 1;
    }

    fn new_failures(&self, last: &Report) -> i64 {
        if self.count < 2 {
            return 0;
        }
        let mut failures: i64 = 0;
        for (first, last) in self.first_failures.iter().zip(sections(last)) {
            for (name, value) in members(last.get("counters")) {
                if !is_failure_counter(name) {
                    continue;
                }
                let earlier = first
                    .iter()
                    .find(|(key, _)| key == name)
                    .map_or(Some(0), |(_, value)| *value);
                if let (Some(after), Some(earlier)) = (int(Some(value)), earlier) {
                    failures = failures.saturating_add(after.saturating_sub(earlier).max(0));
                }
            }
        }
        failures
    }
}

fn final_health(last: &Report) -> bool {
    let [audio, deck] = views(last);
    let audio_healthy = audio.is_none_or(|audio| {
        audio.get("state").and_then(|state| state.get("running")) == Some(&PlainValue::Bool(true))
    });
    let deck_healthy = deck.is_none_or(|deck| {
        let state = deck.get("state");
        let gauges = deck.get("daemon").and_then(|daemon| daemon.get("gauges"));
        let zero = |name| match gauges.and_then(|gauges| gauges.get(name)) {
            None | Some(PlainValue::Int(0)) => true,
            Some(PlainValue::Float(value)) => *value == 0.0,
            Some(_) => false,
        };
        state.and_then(|state| state.get("running")) == Some(&PlainValue::Bool(true))
            && state.and_then(|state| state.get("backendProblemPresent"))
                == Some(&PlainValue::Bool(false))
            && zero("renderErrors")
            && zero("hardwareFailures")
    });
    audio_healthy && deck_healthy
}

fn evaluate(samples: &Samples, last: &Report, duration_seconds: f64, soak: bool) -> Certification {
    let failures = samples.new_failures(last);
    let healthy = final_health(last);
    let mut checks = vec![
        check(
            "complete-product",
            !samples.incomplete,
            if samples.incomplete {
                "one or both daemons were unavailable during sampling"
            } else {
                "both daemons answered every sample"
            },
        ),
        check(
            "bounded-diagnostics",
            !samples.unbounded,
            "all timing and activity windows stayed within their declared bounds",
        ),
        samples.display.check(),
        check(
            "counter-continuity",
            !samples.continuity.broken,
            if samples.continuity.broken {
                "a counter reset or decreased during sampling"
            } else {
                "session counters remained monotonic"
            },
        ),
        check(
            "new-operational-failures",
            failures == 0,
            format!("{failures} new failure/refusal event(s)"),
        ),
        check(
            "final-health",
            healthy,
            if healthy {
                "no active daemon, render or hardware error"
            } else {
                "the final snapshot contains an active error"
            },
        ),
    ];

    let full_soak = soak && duration_seconds >= EIGHT_HOURS;
    checks.push(Check {
        id: "eight-hour-soak",
        status: if full_soak { "pass" } else { "not-run" },
        detail: String::from(if full_soak {
            "eight-hour bounded sampling completed"
        } else {
            "run an explicit eight-hour soak before making an eight-hour stability claim"
        }),
    });
    for (id, status, detail) in [
        (
            "dispatch-load-target",
            "not-run",
            "requires the defined all-display live load",
        ),
        (
            "audio-continuity",
            "manual",
            "confirm playback and meters remained continuous",
        ),
        (
            "physical-feedback",
            "manual",
            "confirm the attached device remained responsive",
        ),
    ] {
        checks.push(Check {
            id,
            status,
            detail: String::from(detail),
        });
    }

    let failed = checks.iter().any(|check| check.status == "fail");
    Certification {
        schema_version: 1,
        outcome: if failed { "failed" } else { "passed" },
        samples: samples.count,
        duration_seconds: round3(duration_seconds),
        checks,
        generated_at: String::new(),
        output: None,
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
use fixture_tests::counters_monotonic;
