//! Shared numeric presentation rules used by more than one widget family.

/// Maps `value` onto a clamped 0…1 fraction of `minimum`…`maximum`.
#[must_use]
pub fn fraction(value: f64, minimum: f64, maximum: f64) -> f64 {
    if value.is_finite() && minimum.is_finite() && maximum.is_finite() && maximum > minimum {
        ((value - minimum) / (maximum - minimum)).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Minus glyph used by a dB readout.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MinusSign {
    Ascii,
    Unicode,
}

/// Formats a dB-family value without ever exposing a rounded negative zero.
#[must_use]
pub fn format_db(value: f64, decimals: usize, unit: &str, sign: MinusSign) -> String {
    let scale = 10_f64.powi(i32::try_from(decimals).unwrap_or(i32::MAX));
    let rounded = if value.is_finite() {
        (value * scale).round() / scale
    } else {
        0.0
    };
    let normalised = if rounded.abs().to_bits() == 0 {
        0.0
    } else {
        rounded
    };
    let mut number = format!("{normalised:.decimals$}");
    if sign == MinusSign::Unicode && number.starts_with('-') {
        number.replace_range(..1, "−");
    }
    format!("{number} {unit}")
}

/// As [`format_db`], trimming insignificant decimal zeroes.
#[must_use]
pub fn format_db_compact(value: f64, decimals: usize, unit: &str, sign: MinusSign) -> String {
    let mut formatted = format_db(value, decimals, unit, sign);
    let suffix = format!(" {unit}");
    let number_len = formatted.len().saturating_sub(suffix.len());
    let mut number = formatted[..number_len].to_owned();
    if number.contains('.') {
        while number.ends_with('0') {
            number.pop();
        }
        if number.ends_with('.') {
            number.pop();
        }
    }
    formatted.replace_range(..number_len, &number);
    formatted
}

#[cfg(test)]
mod tests;
