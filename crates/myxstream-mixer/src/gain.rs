//! Frozen fader and gain laws.

use myxstream_core::limits::SEND_LEVEL_MAX;

use crate::spa;

/// Convert the product fader position to its pre-squared stream gain.
#[must_use]
pub fn perceptual_to_linear(value: f64) -> f64 {
    value.clamp(0.0, SEND_LEVEL_MAX)
}

/// Convert decibels to a linear amplitude multiplier.
#[must_use]
pub fn db_to_linear(db: f64) -> f64 {
    10.0_f64.powf(db / 20.0)
}

/// The exact left/right amplitudes written by `SetStreamGain`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StereoGain {
    pub left: f64,
    pub right: f64,
}

/// Apply the squared gain law and one-sided balance attenuation.
#[must_use]
pub fn stream_gain(gain: f64, balance: i64) -> StereoGain {
    let value = gain.clamp(0.0, SEND_LEVEL_MAX);
    let clamped = i16::try_from(balance.clamp(-100, 100)).unwrap_or(0);
    let pan = f64::from(clamped) / 100.0;
    let energy = value * value;
    StereoGain {
        left: energy * (1.0 - pan).min(1.0),
        right: energy * (1.0 + pan).min(1.0),
    }
}

/// The inverse of [`perceptual_to_linear`] on its range.
#[must_use]
fn linear_to_perceptual(value: f64) -> f64 {
    value.clamp(0.0, SEND_LEVEL_MAX)
}

/// The Input Channel fader that adopts an external level on its
/// input sink. The sink stage (`in`) sits in front of the strip, whose
/// amplitude is `p2l(v)²`, so the effective level is
/// `p2l(v)² · in`. Returning the sink to unity with
/// `v' = l2p(p2l(v) · sqrt(in))` never increases either side, where `in`
/// is the quieter side (Input Channel strips are centred). The result is
/// bounded to the channel range `[0, 1]`, so a clamp can only make the
/// channel quieter. `None` for a non-finite or negative read.
#[must_use]
pub fn adopted_channel_volume(volume: f64, input_sink: StereoGain) -> Option<f64> {
    if !(volume.is_finite()
        && input_sink.left.is_finite()
        && input_sink.right.is_finite()
        && input_sink.left >= 0.0
        && input_sink.right >= 0.0)
    {
        return None;
    }
    let amplitude = input_sink.left.min(input_sink.right);
    let adopted = perceptual_to_linear(volume) * amplitude.sqrt();
    Some(linear_to_perceptual(adopted).clamp(0.0, 1.0))
}

/// Render the exact SPA Props text used for a stream gain write.
#[must_use]
pub fn stream_gain_props(gain: f64, balance: i64) -> String {
    let channels = stream_gain(gain, balance);
    format!(
        "{{ volume: 1.0, channelVolumes: [ {}, {} ] }}",
        spa::float(channels.left),
        spa::float(channels.right)
    )
}

/// Effective send gain including mute and transient ducking.
#[must_use]
pub fn send_gain(volume: f64, muted: bool, reduction_db: f64) -> f64 {
    // `stream_gain` squares this pre-SPA value. Convert half the requested
    // reduction here so the channelVolumes amplitude receives the requested
    // dB reduction exactly once.
    perceptual_to_linear(if muted { 0.0 } else { volume }) * db_to_linear(-reduction_db / 2.0)
}

#[cfg(test)]
mod tests;
