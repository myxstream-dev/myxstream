//! Explicit host services available to action providers.

use std::pin::Pin;

use async_trait::async_trait;
use futures_core::Stream;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Error, Settings};

/// A measured audio source. Sends are distinct from inputs and outputs.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum LevelTarget {
    Input {
        #[serde(rename = "channelId")]
        channel_id: String,
    },
    Output {
        #[serde(rename = "mixId")]
        mix_id: String,
    },
    Send {
        #[serde(rename = "channelId")]
        channel_id: String,
        #[serde(rename = "mixId")]
        mix_id: String,
    },
}

/// One measured level update in linear full-scale units.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeasuredLevel {
    /// Measured RMS value for the target passed to `level`.
    pub rms: f32,
}

/// A narrow level subscription for exactly one target.
pub type LevelStream = Pin<Box<dyn Stream<Item = Result<MeasuredLevel, Error>> + Send>>;

/// A generic capability request used for non-streaming host operations.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CapabilityRequest {
    /// Capability-local operation name.
    pub operation: String,
    /// Operation arguments owned by the provider/capability pair.
    pub arguments: Settings,
}

/// Common request/reply surface for a named host service.
#[async_trait]
pub trait HostCapability: Send + Sync {
    /// Executes one declared, permission-checked operation.
    async fn invoke(&self, request: CapabilityRequest) -> Result<Value, Error>;
}

/// Audio controls and measured-level subscriptions.
#[async_trait]
pub trait AudioCapability: HostCapability {
    /// Subscribes only to the requested measured input, output, or send.
    async fn level(&self, target: LevelTarget) -> Result<LevelStream, Error>;
}

/// Desktop integration operations.
pub trait DesktopCapability: HostCapability {}
/// Clock and time operations.
pub trait ClockCapability: HostCapability {
    /// Current Unix time in milliseconds on the host's supplied wall clock.
    fn now_unix_millis(&self) -> i64;
}
/// Sound playback operations.
pub trait SoundCapability: HostCapability {}
/// Navigation operations.
pub trait NavigationCapability: HostCapability {}
/// Deck display/device operations.
pub trait DeckDisplayCapability: HostCapability {}

/// Named services supplied by the host with provider-specific permission gates.
pub trait HostCapabilities: Send + Sync {
    fn audio(&self) -> &dyn AudioCapability;
    fn desktop(&self) -> &dyn DesktopCapability;
    fn clock(&self) -> &dyn ClockCapability;
    fn sound(&self) -> &dyn SoundCapability;
    fn navigation(&self) -> &dyn NavigationCapability;
    fn deck_display(&self) -> &dyn DeckDisplayCapability;
}
