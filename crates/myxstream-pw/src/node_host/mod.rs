//! The node-host supervisor. The [`NodeHosts`] seam is implemented by
//! [`NodeHostSupervisor`]; the backend composes it with the control thread.
//!
//! This module is the only place in
//! `myxstream-pw` that sends signals (the tracked-child stop and the reaper).

mod config;
mod files;
mod reaper;
mod supervisor;

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use myxstream_mixer::Error;
use myxstream_mixer::backend::{BackendEventSink, RealtimePath};
use myxstream_mixer::model::{Channel, Mix};

pub use reaper::{LockProbe, OrphanSignal, ProcSource, ProcessSeams, Signaller};
pub use supervisor::{NodeHostSupervisor, SupervisorPaths};

/// A supervisor key. At most one process is tracked per key.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum HostKey {
    /// `strip:<ch>`: `pipewire -c myxstream-strip-<ch>.conf`.
    Strip(String),
    /// `mix:<mix>`: `pipewire -c myxstream-mix-<mix>.conf`.
    Mix(String),
    /// `cell:<name>`: a `pw-loopback` cell or output transport.
    Cell(String),
    /// `source:<name>`: a `pw-loopback` physical-source transport.
    Source(String),
}

impl fmt::Display for HostKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Strip(id) => write!(formatter, "strip:{id}"),
            Self::Mix(id) => write!(formatter, "mix:{id}"),
            Self::Cell(name) => write!(formatter, "cell:{name}"),
            Self::Source(name) => write!(formatter, "source:{name}"),
        }
    }
}

/// The state of the process tracked under a key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostStatus {
    /// Running with this pid.
    Running(u32),
    /// Tracked, but it has exited.
    Exited,
    /// Nothing is tracked under the key.
    Untracked,
}

/// `StartLoopback` arguments.
#[derive(Clone, Debug, PartialEq)]
pub struct LoopbackSpec {
    /// `--name`, also the `cell:` key.
    pub name: String,
    /// `--capture`.
    pub capture: String,
    /// The playback `target.object`.
    pub playback: String,
    /// The spawn-time fader position (perceptual).
    pub volume: f64,
    /// `--delay` in milliseconds, before clamping.
    pub delay_ms: i64,
    /// The playback `node.name`, when it differs from `name`.
    pub playback_node_name: Option<String>,
}

/// `StartInputSource` arguments.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InputSourceSpec {
    /// `myxstream_mic_<ch>`, also the `source:` key.
    pub name: String,
    /// The physical capture source `node.name`.
    pub capture: String,
    /// `myxstream_in_<ch>`.
    pub playback: String,
}

/// Supervised node-host processes.
#[async_trait]
pub trait NodeHosts: Send + Sync {
    /// Route `HostExited` events to `sink`. Called once by the
    /// backend's `attach_events`, before any host starts.
    fn attach_events(&mut self, _sink: Arc<dyn BackendEventSink>) {}
    /// `StartNode(strip, …)`: write the configs, stop the key, spawn.
    /// Returns the new process id. It does not wait for registration.
    async fn start_strip(&mut self, channel: &Channel) -> Result<u32, Error>;
    /// `StartNode(mix, …)`.
    async fn start_mix(&mut self, mix: &Mix) -> Result<u32, Error>;
    /// `StartLoopback`.
    async fn start_loopback(&mut self, spec: &LoopbackSpec) -> Result<u32, Error>;
    /// `StartInputSource`.
    async fn start_input_source(&mut self, spec: &InputSourceSpec) -> Result<u32, Error>;
    /// `StopKey`.
    async fn stop(&mut self, key: &HostKey) -> Result<(), Error>;
    /// `StopNode`: `StopKey`, then remove both config files.
    async fn stop_node(&mut self, key: &HostKey) -> Result<(), Error>;
    /// The process tracked under `key`.
    fn status(&self, key: &HostKey) -> HostStatus;
    /// A signal that turns `true` when the process now tracked under `key`
    /// exits; `None` when nothing is tracked. Writes race it, so a host that
    /// dies while its node is awaited fails the write at once.
    fn exit_watch(&self, key: &HostKey) -> Option<tokio::sync::watch::Receiver<bool>>;
    /// Every tracked key, in insertion order.
    fn tracked(&self) -> Vec<HostKey>;
    /// The realtime path of the managed children.
    fn realtime(&self) -> RealtimePath {
        RealtimePath::Scoped
    }
    /// Reap orphaned managed processes (startup only).
    async fn reap_orphans(&mut self) -> Result<(), Error>;
    /// Sweep orphaned managed configs.
    async fn sweep_configs(&mut self) -> Result<(), Error>;
    /// Stop every tracked process in insertion order, each
    /// guarded (a failure is logged and the next key proceeds).
    async fn stop_all(&mut self);
}
