//! Level, adjustment and finite decimal number parsing.

use crate::errors::CliError;
use crate::input_quoting::str_repr;
use crate::number_syntax::parse_float;
use myxstream_core::limits::SEND_LEVEL_MAX;

/// The largest volume of a channel, mix or output volume.
pub(crate) const MAX_VOLUME: f64 = 1.0;
/// The largest route level.
pub(crate) const MAX_ROUTE_LEVEL: f64 = SEND_LEVEL_MAX;
/// The bound of the wire's `Delta`.
pub(crate) const MAX_DELTA: f64 = 2.0;

/// Parses a decimal argument, refusing invalid syntax and
/// non-finite results (`inf`, `nan`, an overflow such as `1e999`).
///
/// # Errors
///
/// `invalid <context>: <repr(raw)> is not a number` /
/// `… is not a finite number`.
pub(crate) fn to_float(raw: &str, context: &str) -> Result<f64, CliError> {
    match parse_float(raw) {
        None => Err(CliError::InvalidValue(format!(
            "invalid {context}: {} is not a number",
            str_repr(raw)
        ))),
        Some(value) if !value.is_finite() => Err(CliError::InvalidValue(format!(
            "invalid {context}: {} is not a finite number",
            str_repr(raw)
        ))),
        Some(value) => Ok(value),
    }
}

/// Whether `raw` is a relative value: it starts with `+` or `-` (decided
/// on the raw first character, so `" +5"` is absolute).
pub(crate) fn is_relative(raw: &str) -> bool {
    raw.starts_with(['+', '-'])
}

/// `clamp(value, low, high)` as `max(low, min(high,
/// value))`: each keeps its first argument unless the other is strictly
/// beyond it, so `-0.0` clamped to `[0, 1]` is `0.0` (`f64::min`/`max`
/// leave the sign of a zero unspecified).
pub(crate) const fn clamp(value: f64, low: f64, high: f64) -> f64 {
    let below = if value < high { value } else { high };
    if below > low { below } else { low }
}

/// An absolute percentage: `clamp(to_float(raw, "level") / 100, 0, maximum)`.
///
/// # Errors
///
/// As [`to_float`] with context `level`.
pub(crate) fn absolute_percent(raw: &str, maximum: f64) -> Result<f64, CliError> {
    Ok(clamp(to_float(raw, "level")? / 100.0, 0.0, maximum))
}

/// The relative step sent to `control.adjust`:
/// `delta = clamp(to_float(raw, "adjustment") / 100, −2, 2)`.
///
/// # Errors
///
/// As [`to_float`] with context `adjustment`.
pub(crate) fn delta(raw: &str) -> Result<f64, CliError> {
    Ok(clamp(
        to_float(raw, "adjustment")? / 100.0,
        -MAX_DELTA,
        MAX_DELTA,
    ))
}

/// A relative step applied on the client (the leaves that still read a
/// list: `mix set --volume`, `mix delay`, `route set`):
/// `clamp(current + to_float(raw, "adjustment") / 100, 0, maximum)`.
///
/// # Errors
///
/// As [`to_float`] with context `adjustment`.
pub(crate) fn relative_percent(raw: &str, current: f64, maximum: f64) -> Result<f64, CliError> {
    Ok(clamp(
        current + to_float(raw, "adjustment")? / 100.0,
        0.0,
        maximum,
    ))
}

#[cfg(test)]
mod tests;
