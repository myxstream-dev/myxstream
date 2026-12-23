//! The physical-device tool seam, implemented by [`WpctlDevices`]
//! with `wpctl` (5 s timeout) and `pw-play`. Node ids come from the registry mirror; this seam never
//! resolves names.

mod wpctl;

pub use wpctl::WpctlDevices;

use async_trait::async_trait;
use myxstream_mixer::Error;
use myxstream_mixer::backend::{DeviceState, StepOutcome};

/// `WirePlumber` device operations by resolved node id.
#[async_trait]
pub trait DeviceTool: Send + Sync + std::fmt::Debug + 'static {
    /// `DeviceState`: `wpctl get-volume <id>`.
    async fn state(&self, id: u32) -> Result<DeviceState, Error>;
    /// `SetDeviceNodeGain`: `wpctl set-volume <id> <v>`; `volume` is in `[0, 1]`.
    async fn set_volume(&self, id: u32, volume: f64) -> Result<(), Error>;
    /// `StepDeviceGain`: `wpctl set-volume -l 1.0 <id> <m>±`; `delta` is finite and non-zero.
    async fn step_volume(&self, id: u32, delta: f64) -> Result<StepOutcome, Error>;
    /// `SetDeviceMute`: `wpctl set-mute <id> 1|0`.
    async fn set_mute(&self, id: u32, muted: bool) -> Result<(), Error>;
    /// `SetWirePlumberSetting`: `wpctl settings <key> <value> --save`.
    async fn set_setting(&self, key: &str, value: &str) -> Result<(), Error>;
    /// `PlayTestClick` to an already verified sink.
    async fn play_test_click(&self, sink: &str) -> Result<(), Error>;
}
