//! `PipeWire`-sourced values on the wire: the ingest rules for
//! `PipeWire`-sourced text, and the output device, input source, hidden
//! device, stream and latency report rows.
//!
//! - **Identifiers** (`NodeName`, `Stream.app`) are never altered. A value
//!   that fails its full type is not listed (the caller logs it once).
//! - **Display texts** (`ObservedText`) follow the five ingest steps:
//!   character check, substitution by the identifier, trim, truncation at a
//!   character boundary at or below 256 bytes, then the identifier again for
//!   an empty result.
//! - A mix's desired output is a `Text(4096)`; the wire's
//!   `attachedOutput` is a `NodeName` of at most 256 bytes. Only a desired
//!   output that [`attachable`] admits may be attached: no listed sink can
//!   have any other name, so another value names nothing `PipeWire` reports.

use myxstream_ipc::dto::audio::model::{
    DeviceKind, HiddenDevice, InputSource, LatencyReport, OutputDevice, Stream,
};
use myxstream_ipc::dto::audio::values::{LatencyMs, NodeName, ObservedText, StreamApp, Unit};
use myxstream_ipc::types::is_forbidden_external;

use myxstream_mixer::model::Mix;
use myxstream_store::app_settings::{HiddenEntry, HiddenKind};

use super::FieldError;
use super::entity::audio_id;
use crate::error::AudioError;

/// The most UTF-8 bytes of an `ObservedText`.
const OBSERVED_MAX_BYTES: usize = 256;

/// `raw` as a `NodeName`, exactly as reported, if it belongs to the type
/// (no excluded character, no surrounding whitespace, non-empty, at most 256
/// UTF-8 bytes). Never trimmed or truncated: a changed name would address a
/// different node.
pub(crate) fn node_name(raw: &str) -> Option<NodeName> {
    NodeName::new(raw).ok()
}

/// Whether a mix may attach `desired_output`: only a valid `NodeName` can be
/// a listed sink. `Profiles::snapshot_for_restore` requires it as its
/// `attachable` filter, so the model never attaches a name the
/// wire cannot carry, even when restore cannot read the sink set.
pub(crate) fn attachable(desired_output: &str) -> bool {
    node_name(desired_output).is_some()
}

/// The sink `mix.playTestClick` plays to: the mix's attached output. The refusal for an attached
/// sink that is no longer listed therefore always names a `NodeName`.
///
/// # Errors
///
/// No physical output when the mix has no attached output. A desired output
/// that is not [`attachable`] is never attached, so such a mix refuses with
/// no physical output too, never `-32603`.
pub(crate) fn test_click_device(mix: &Mix) -> Result<NodeName, AudioError> {
    mix.outputs
        .first()
        .and_then(|output| node_name(&output.node_name))
        .ok_or_else(|| AudioError::NoPhysicalOutput {
            mix_id: mix.id.as_str().to_owned(),
        })
}

/// `raw` as an `ObservedText` by the ingest steps, with
/// `identifier` (an already valid `NodeName` or `Stream.app`) as the
/// substitute. `None` for an absent value is substituted too.
pub(crate) fn observed_text(raw: Option<&str>, identifier: &str) -> Option<ObservedText> {
    let substitute = || ObservedText::new(identifier).ok();
    let Some(raw) = raw else {
        return substitute();
    };
    // Step 1–2: a value with any excluded character is replaced whole.
    if raw.chars().any(is_forbidden_external) {
        return substitute();
    }
    // Step 3–4: trim, then cut at the last boundary at or below 256 bytes,
    // then trim again.
    let trimmed = raw.trim();
    let cut = trimmed
        .get(..trimmed.floor_char_boundary(OBSERVED_MAX_BYTES))
        .unwrap_or("")
        .trim();
    // Step 5: an empty result is replaced.
    if cut.is_empty() {
        return substitute();
    }
    ObservedText::new(cut).ok().or_else(substitute)
}

/// One unmanaged sink's row, or `Ok(None)` when
/// its `node.name` is not a `NodeName` (not listed).
///
/// `volume` is `WirePlumber`'s volume and `muted` its mute, `None` when it
/// could not be read; a finite volume is clamped to 0…1, a
/// non-finite one is unreadable. `mix_id` is the attached Output Channel.
///
/// # Errors
///
/// `mixId` when `mix_id` is not an `AudioId` (a defect: model ids are).
pub(crate) fn output_device(
    name: &str,
    description: Option<&str>,
    volume: Option<f64>,
    muted: Option<bool>,
    mix_id: Option<&str>,
) -> Result<Option<OutputDevice>, FieldError> {
    let Some(node) = node_name(name) else {
        return Ok(None);
    };
    let Some(description) = observed_text(description, node.as_str()) else {
        return Ok(None);
    };
    let volume = volume
        .filter(|value| value.is_finite())
        .and_then(|value| Unit::new(value.clamp(0.0, 1.0)));
    let mix_id = mix_id.map(|id| audio_id(id, "mixId")).transpose()?;
    Ok(Some(OutputDevice {
        name: node,
        description,
        volume,
        muted,
        mix_id,
    }))
}

/// One hardware capture source's row, or `None`
/// when its `node.name` is not a `NodeName` (not listed).
pub(crate) fn input_source(name: &str, description: Option<&str>) -> Option<InputSource> {
    let node = node_name(name)?;
    let description = observed_text(description, node.as_str())?;
    Some(InputSource {
        name: node,
        description,
    })
}

/// One connected hidden device's row, or
/// `None` when its `node.name` is not a `NodeName` (not listed).
pub(crate) fn hidden_device(
    name: &str,
    description: Option<&str>,
    kind: DeviceKind,
    connected: bool,
) -> Option<HiddenDevice> {
    let node = node_name(name)?;
    let description = observed_text(description, node.as_str())?;
    Some(HiddenDevice {
        name: node,
        kind,
        description,
        connected,
    })
}

/// The most bytes the rows of remembered hidden devices take, encoded.
pub(crate) const REMEMBERED_ROWS_MAX_BYTES: usize = 61_440;

/// The bytes the remembered entries' `HiddenDevice` rows take in the
/// compact encoding, each with its comma: the members and
/// punctuation, `connected: false` (the longer value), and the two texts
/// as JSON strings. An entry with nothing remembered has no such row.
pub(crate) fn remembered_rows_len(entries: &[HiddenEntry]) -> usize {
    use myxstream_core::toml_doc::json_string_size;

    entries
        .iter()
        .filter_map(|entry| {
            let seen = entry.seen.as_ref()?;
            let kind = match seen.kind {
                HiddenKind::Output => "output",
                HiddenKind::Input => "input",
            };
            // `{"name":` `,"kind":"` `"` `,"description":`
            // `,"connected":false}` and the comma.
            Some(
                8 + 9
                    + kind.len()
                    + 1
                    + 15
                    + 19
                    + 1
                    + json_string_size(&entry.name)
                    + json_string_size(&seen.description),
            )
        })
        .sum()
}

/// One application identity's row, or `Ok(None)` when
/// `app` (already normalised: lower-cased, stripped) fails the
/// full `Stream.app` type (not listed).
///
/// # Errors
///
/// `channelId` when `channel_id` is not an `AudioId` (a defect).
pub(crate) fn stream(
    app: &str,
    name: Option<&str>,
    channel_id: Option<&str>,
) -> Result<Option<Stream>, FieldError> {
    let Ok(key) = StreamApp::new(app) else {
        return Ok(None);
    };
    let Some(name) = observed_text(name, key.as_str()) else {
        return Ok(None);
    };
    let channel_id = channel_id.map(|id| audio_id(id, "channelId")).transpose()?;
    Ok(Some(Stream {
        app: key,
        name,
        channel_id,
    }))
}

/// A sink's playback latency: accepted
/// only when `0 < minimum ≤ maximum ≤ 2000` ms, then reported rounded to
/// 0.1 ms. `None` when not accepted, or when the minimum rounds to 0 (the
/// wire's `minimumMs` is positive).
pub(crate) fn latency_report(minimum_ms: f64, maximum_ms: f64) -> Option<LatencyReport> {
    let accepted = minimum_ms > 0.0 && minimum_ms <= maximum_ms && maximum_ms <= 2000.0;
    if !accepted {
        return None;
    }
    LatencyReport::new(LatencyMs::round(minimum_ms)?, LatencyMs::round(maximum_ms)?).ok()
}
