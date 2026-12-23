//! Text formatting shared by `PipeWire` SPA property and effect-graph output,
//! and by the node-host argv.

/// Return the shortest binary64 spelling required by the external SPA text contract.
#[must_use]
pub fn float(value: f64) -> String {
    if value.is_nan() {
        return String::from("NaN");
    }
    if value.is_infinite() {
        return if value > 0.0 {
            String::from("Infinity")
        } else {
            String::from("-Infinity")
        };
    }
    let sign = if value.is_sign_negative() { "-" } else { "" };
    if value == 0.0 {
        return format!("{sign}0.0");
    }
    let shortest = format!("{:e}", value.abs());
    let shortest_digits = shortest
        .split_once('e')
        .map_or(shortest.as_str(), |(mantissa, _)| mantissa)
        .bytes()
        .filter(u8::is_ascii_digit)
        .count();
    let rounded = format!("{:.*e}", shortest_digits.saturating_sub(1), value.abs());
    let scientific = if rounded.parse::<f64>().ok() == Some(value.abs()) {
        rounded
    } else {
        shortest
    };
    let (mantissa, exponent) = scientific
        .split_once('e')
        .unwrap_or((scientific.as_str(), "0"));
    let exponent = exponent.parse::<i32>().unwrap_or(0);
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let decimal_point = exponent + 1;
    let digit_count = i32::try_from(digits.len()).unwrap_or(i32::MAX);
    if decimal_point <= -4 || decimal_point > 16 {
        let (first, rest) = digits.split_at(1.min(digits.len()));
        let fraction = if rest.is_empty() {
            String::new()
        } else {
            format!(".{rest}")
        };
        let exponent_sign = if exponent < 0 { '-' } else { '+' };
        format!(
            "{sign}{first}{fraction}e{exponent_sign}{:02}",
            exponent.unsigned_abs()
        )
    } else if decimal_point <= 0 {
        let zeroes = "0".repeat(usize::try_from(-decimal_point).unwrap_or(0));
        format!("{sign}0.{zeroes}{digits}")
    } else if decimal_point < digit_count {
        let (integer, fraction) = digits.split_at(usize::try_from(decimal_point).unwrap_or(0));
        format!("{sign}{integer}.{fraction}")
    } else {
        let zeroes = "0".repeat(usize::try_from(decimal_point - digit_count).unwrap_or(0));
        format!("{sign}{digits}{zeroes}.0")
    }
}
