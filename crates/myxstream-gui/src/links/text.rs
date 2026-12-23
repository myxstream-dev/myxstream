//! The frozen link texts and the display rule for
//! daemon messages.

use myxstream_ipc::client::{ClientError, sanitise_for_display};
use myxstream_ipc::error::{Code, DataValue, RpcError};

/// Shown before the audio link's first answer.
pub const AUDIO_CONNECTING: &str = "Connecting to the audio daemon…";

/// Shown while audiod is unavailable.
pub const AUDIO_NOT_RUNNING: &str =
    "The audio daemon is not running. Start myxstream-audiod, then retry.";

/// An audio error with no message.
pub const AUDIO_REFUSED_FALLBACK: &str = "The audio daemon did not accept that change.";

/// Shown before the deck link's first answer.
pub const DECK_CONNECTING: &str = "Connecting to the Control Desk service…";

/// Shown while deckd is unavailable.
pub const DECK_NOT_RUNNING: &str =
    "The Control Desk service is not running. Start myxstream-deckd, then retry.";

/// A deck error with no message.
pub const DECK_REFUSED_FALLBACK: &str = "The Control Desk service did not accept that change.";

/// The text the Audio Desk shows for a failed call: any unavailability is
/// the not-running text; a daemon
/// error shows its `message` with control and bidirectional characters
/// replaced.
#[must_use]
pub fn audio_error_text(error: &ClientError) -> String {
    error_text(error, AUDIO_NOT_RUNNING, AUDIO_REFUSED_FALLBACK)
}

/// The Control Desk's text for a failed call, with the same rules as [`audio_error_text`].
#[must_use]
pub fn deck_error_text(error: &ClientError) -> String {
    let shown = error_text(error, DECK_NOT_RUNNING, DECK_REFUSED_FALLBACK);
    let ClientError::Rpc(rpc) = error else {
        return shown;
    };
    image_dimension_limit_text(rpc, &shown)
        .or_else(|| file_limit_text(rpc, &shown))
        .or_else(|| unavailable_value_text(rpc, &shown))
        .unwrap_or(shown)
}

fn unavailable_value_text(rpc: &RpcError, shown: &str) -> Option<String> {
    if rpc.code() != Code::InvalidValue
        || !matches!(
            rpc.data().get("rule"),
            Some(DataValue::Text(rule)) if rule.as_ref() == "action_settings"
        )
    {
        return None;
    }
    let Some(DataValue::Text(value)) = rpc.data().get("value") else {
        return None;
    };
    let value = sanitise_for_display(value);
    if value.trim().is_empty() {
        return None;
    }
    let message = shown.strip_suffix('.').unwrap_or(shown);
    Some(format!("{message} '{value}'."))
}

fn image_dimension_limit_text(rpc: &RpcError, shown: &str) -> Option<String> {
    if rpc.code() != Code::InvalidValue
        || !matches!(
            rpc.data().get("rule"),
            Some(DataValue::Text(rule)) if rule.as_ref() == "file_content"
        )
        || !matches!(
            rpc.data().get("check"),
            Some(DataValue::Text(check)) if check.as_ref() == "image_dimensions"
        )
    {
        return None;
    }
    let Some(DataValue::Int(max_side)) = rpc.data().get("maxSide") else {
        return None;
    };
    let Some(DataValue::Int(max_pixels)) = rpc.data().get("maxPixels") else {
        return None;
    };
    if *max_side <= 0 || *max_pixels <= 0 {
        return None;
    }
    let message = shown.strip_suffix('.').unwrap_or(shown);
    Some(format!(
        "{message} ({max_side} px a side, {} MP)",
        decimal_millions(*max_pixels)
    ))
}

fn decimal_millions(value: i64) -> String {
    const MILLION: i64 = 1_000_000;
    let whole = value / MILLION;
    let remainder = value % MILLION;
    if remainder == 0 {
        whole.to_string()
    } else {
        let tenth = (remainder * 10 + MILLION / 2) / MILLION;
        match tenth {
            0 => whole.to_string(),
            10 => (whole + 1).to_string(),
            _ => format!("{whole}.{tenth}"),
        }
    }
}

fn file_limit_text(rpc: &RpcError, shown: &str) -> Option<String> {
    if rpc.code() != Code::LimitExceeded
        || !matches!(
            rpc.data().get("entity"),
            Some(DataValue::Text(entity)) if entity.as_ref() == "file_bytes"
        )
    {
        return None;
    }
    let Some(DataValue::Int(limit)) = rpc.data().get("limit") else {
        return None;
    };
    let limit = u64::try_from(*limit).ok().filter(|limit| *limit > 0)?;
    let message = shown.strip_suffix('.').unwrap_or(shown);
    Some(format!("{message} ({})", binary_size(limit)))
}

fn binary_size(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = KIB * KIB;
    let (unit, suffix) = if bytes >= MIB {
        (MIB, "MiB")
    } else {
        (KIB, "KiB")
    };
    if bytes.is_multiple_of(unit) {
        format!("{} {suffix}", bytes / unit)
    } else {
        let mut whole = bytes / unit;
        let mut tenth = ((bytes % unit) * 10 + unit / 2) / unit;
        if tenth == 10 {
            whole += 1;
            tenth = 0;
        }
        if unit == KIB && whole == KIB {
            "1 MiB".to_owned()
        } else if tenth == 0 {
            format!("{whole} {suffix}")
        } else {
            format!("{whole}.{tenth} {suffix}")
        }
    }
}

fn error_text(error: &ClientError, unavailable: &str, fallback: &str) -> String {
    match error {
        ClientError::DaemonUnavailable(_) => unavailable.to_owned(),
        ClientError::Rpc(rpc) => {
            let shown = sanitise_for_display(rpc.message_text());
            if shown.trim().is_empty() {
                fallback.to_owned()
            } else {
                shown.into_owned()
            }
        }
        // `ClientError` is non-exhaustive; a future kind is still an error.
        _ => fallback.to_owned(),
    }
}
