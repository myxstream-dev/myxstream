//! USB audio device-owned volume keys.
//!
//! Discovery is deliberately limited to world-readable sysfs. Compositor
//! binding generation and application live behind [`AudioKeyDesktop`].

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use myxstream_ipc::dto::audio::device::VolumeKeyAction;
use myxstream_mixer::backend::DeviceState;
use tokio::sync::{mpsc, oneshot, watch};

use crate::engine;

const DISCOVERY_INTERVAL: Duration = Duration::from_secs(1);
const MUTE_DEBOUNCE: Duration = Duration::from_millis(250);
const ACTION_QUEUE: usize = 32;

const KEY_Q: usize = 16;
const KEY_P: usize = 25;
const KEY_A: usize = 30;
const KEY_L: usize = 38;
const KEY_Z: usize = 44;
const KEY_M: usize = 50;
const KEY_VOLUMEDOWN: usize = 114;
const KEY_VOLUMEUP: usize = 115;
const BTN_MOUSE_START: usize = 0x110;
const BTN_MOUSE_END: usize = 0x117;
const BTN_JOYSTICK_START: usize = 0x120;
const BTN_DIGI_END: usize = 0x14f;

/// One compositor input device whose volume keys belong to a physical sink.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct DesktopDevice {
    /// The compositor-normalised input device name.
    pub name: String,
}

/// Desktop effects of device-owned volume keys.
#[async_trait]
pub trait AudioKeyDesktop: Send + Sync + fmt::Debug {
    /// Make the desktop bindings match `devices`; `enabled = false` removes
    /// every generated artefact and restores the desktop defaults.
    async fn reconcile(&self, devices: &[DesktopDevice], enabled: bool) -> io::Result<bool>;
}

#[async_trait]
trait SinkControl: Send + Sync + fmt::Debug {
    async fn step(&self, sink: &str, delta: f64) -> Result<DeviceState, String>;
    async fn toggle_mute(&self, sink: &str) -> Result<DeviceState, String>;
}

#[async_trait]
impl SinkControl for engine::Handle {
    async fn step(&self, sink: &str, delta: f64) -> Result<DeviceState, String> {
        self.device_key_step(sink, delta)
            .await
            .map(|observed| observed.state)
            .map_err(|error| error.to_string())
    }

    async fn toggle_mute(&self, sink: &str) -> Result<DeviceState, String> {
        self.device_key_toggle_mute(sink)
            .await
            .map(|observed| observed.state)
            .map_err(|error| error.to_string())
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Pairing {
    sink: String,
    device: String,
    event: String,
}

fn pairing_log_rows(pairs: &BTreeMap<String, Pairing>) -> Vec<(&str, &str)> {
    pairs
        .values()
        .map(|pair| (pair.device.as_str(), pair.sink.as_str()))
        .collect()
}

fn log_pairing_set(pairs: &BTreeMap<String, Pairing>) {
    tracing::info!(
        paired = ?pairing_log_rows(pairs),
        "device-volume-key paired set changed"
    );
}

#[derive(Clone, Debug)]
struct SinkCard {
    sink: String,
    card: u32,
}

#[derive(Clone, Debug)]
struct LinuxDiscovery {
    sysfs: PathBuf,
}

impl LinuxDiscovery {
    fn system() -> Self {
        Self {
            sysfs: PathBuf::from("/sys"),
        }
    }

    fn discover(&self, sinks: &[SinkCard]) -> BTreeSet<Pairing> {
        let mut usb_sinks = BTreeMap::new();
        for sink in sinks {
            let device = self
                .sysfs
                .join("class/sound")
                .join(format!("card{}", sink.card))
                .join("device");
            if let Ok(resolved) = fs::canonicalize(device)
                && let Some(usb) = usb_device_ancestor(&resolved)
            {
                usb_sinks.insert(usb, sink.sink.clone()); // clone: the USB lookup owns the sink name after discovery input is released.
            }
        }

        let mut pairs = BTreeSet::new();
        let Ok(entries) = fs::read_dir(self.sysfs.join("class/input")) else {
            return pairs;
        };
        let mut entries = entries.flatten().collect::<Vec<_>>();
        entries.sort_by_key(std::fs::DirEntry::file_name);
        let mut used_sinks = BTreeSet::new();
        let mut used_devices = BTreeSet::new();
        for entry in entries {
            let Some(event) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !event.starts_with("event") {
                continue;
            }
            let base = entry.path().join("device");
            let Ok(resolved) = fs::canonicalize(&base) else {
                continue;
            };
            let Some(usb) = usb_device_ancestor(&resolved) else {
                continue;
            };
            let Some(sink) = usb_sinks.get(&usb) else {
                continue;
            };
            let Some(name) = read_line(&base.join("name")) else {
                continue;
            };
            let Some(keys) = read_bitmap(&base.join("capabilities/key")) else {
                continue;
            };
            let rel = read_bitmap(&base.join("capabilities/rel")).unwrap_or_default();
            let abs = read_bitmap(&base.join("capabilities/abs")).unwrap_or_default();
            if !eligible(&keys, &rel, &abs) {
                continue;
            }
            let device = compositor_device_name(&name);
            if device.is_empty() {
                continue;
            }
            let new_sink = used_sinks.insert(sink.clone()); // clone: filter and pair both own the sink.
            let new_device = used_devices.insert(device.clone()); // clone: filter and pair both own the device name.
            if !new_sink || !new_device {
                continue;
            }
            pairs.insert(Pairing {
                sink: sink.clone(), // clone: the pairing owns the sink name held by the USB lookup.
                device,
                event,
            });
        }
        pairs
    }
}

fn read_line(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|value| value.trim_end_matches(['\r', '\n']).to_owned())
}

/// Parse Linux input's sysfs bitmap: most-significant word first.
fn read_bitmap(path: &Path) -> Option<BTreeSet<usize>> {
    let text = fs::read_to_string(path).ok()?;
    let words = text.split_ascii_whitespace().collect::<Vec<_>>();
    let mut result = BTreeSet::new();
    let mut offset = 0_usize;
    for word in words.into_iter().rev() {
        let value = u64::from_str_radix(word, 16).ok()?;
        let width = usize::BITS as usize;
        for bit in 0..width {
            if value & (1_u64 << bit) != 0 {
                result.insert(offset + bit);
            }
        }
        offset = offset.checked_add(width)?;
    }
    Some(result)
}

fn usb_device_ancestor(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .find(|ancestor| {
            ancestor.join("idVendor").is_file() && ancestor.join("idProduct").is_file()
        })
        .map(Path::to_path_buf)
}

fn eligible(keys: &BTreeSet<usize>, rel: &BTreeSet<usize>, abs: &BTreeSet<usize>) -> bool {
    let in_range = |start, end| keys.range(start..=end).next().is_some();
    let has_volume = keys.contains(&KEY_VOLUMEUP) || keys.contains(&KEY_VOLUMEDOWN);
    let keyboard = in_range(KEY_Q, KEY_P) || in_range(KEY_A, KEY_L) || in_range(KEY_Z, KEY_M);
    let pointer = !rel.is_empty() || !abs.is_empty() || in_range(BTN_MOUSE_START, BTN_MOUSE_END);
    let joystick_or_touch = in_range(BTN_JOYSTICK_START, BTN_DIGI_END);
    has_volume && !keyboard && !pointer && !joystick_or_touch
}

/// Compositor input naming for the names exposed by its device inventory.
#[must_use]
fn compositor_device_name(name: &str) -> String {
    name.to_lowercase().replace(' ', "-")
}

#[derive(Debug)]
struct ActionRequest {
    device: String,
    action: VolumeKeyAction,
    reply: oneshot::Sender<Result<ActionOutcome, ActionError>>,
}

/// Classification retained across the device-key actor boundary.
#[derive(Debug)]
pub(crate) enum ActionError {
    /// The feature is disabled or the compositor name is not currently paired.
    Unavailable(&'static str),
    /// The admitted sink mutation failed.
    Apply(String),
}

impl fmt::Display for ActionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(message) => formatter.write_str(message),
            Self::Apply(message) => formatter.write_str(message),
        }
    }
}

/// Result of an admitted compositor binding action.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ActionOutcome {
    pub(crate) device: String,
    pub(crate) sink: String,
    pub(crate) applied: bool,
    /// Confirmed sink state, absent only for a debounced mute press.
    pub(crate) state: Option<DeviceState>,
}

/// Narrow front door used only by `device.keyAction`.
#[derive(Clone, Debug)]
pub(crate) struct ActionHandle {
    sender: mpsc::Sender<ActionRequest>,
}

impl ActionHandle {
    pub(crate) async fn apply(
        &self,
        device: String,
        action: VolumeKeyAction,
    ) -> Result<ActionOutcome, ActionError> {
        let (reply, outcome) = oneshot::channel();
        self.sender
            .send(ActionRequest {
                device,
                action,
                reply,
            })
            .await
            .map_err(|_| ActionError::Apply(String::from("device-key actor stopped")))?;
        outcome
            .await
            .map_err(|_| ActionError::Apply(String::from("device-key actor dropped its reply")))?
    }
}

/// Owned device-key task.
#[derive(Debug)]
pub(crate) struct Running {
    stop: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl Running {
    pub(crate) async fn stop(self) {
        self.stop.send_replace(true);
        let mut task = self.task;
        if tokio::time::timeout(Duration::from_secs(3), &mut task)
            .await
            .is_err()
        {
            tracing::error!("device-key actor stop timed out");
            task.abort();
            let _aborted = task.await;
        }
    }
}

/// Start sysfs discovery and desktop reconciliation.
pub(crate) fn spawn(
    handle: engine::Handle,
    desktop: Arc<dyn AudioKeyDesktop>,
) -> (Running, ActionHandle) {
    let (stop, stopping) = watch::channel(false);
    let (sender, actions) = mpsc::channel(ACTION_QUEUE);
    let task = tokio::spawn(run(
        Arc::new(handle),
        desktop,
        LinuxDiscovery::system(),
        actions,
        stopping,
    ));
    (Running { stop, task }, ActionHandle { sender })
}

async fn run(
    control: Arc<engine::Handle>,
    desktop: Arc<dyn AudioKeyDesktop>,
    discovery: LinuxDiscovery,
    mut actions: mpsc::Receiver<ActionRequest>,
    mut stopping: watch::Receiver<bool>,
) {
    let mut tick = tokio::time::interval(DISCOVERY_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut pairs = BTreeMap::<String, Pairing>::new();
    let mut last_mute = BTreeMap::<String, tokio::time::Instant>::new();
    let mut warned = false;
    let mut empty_debugged = false;
    loop {
        tokio::select! {
            biased;
            changed = stopping.changed() => {
                if changed.is_err() || *stopping.borrow() {
                    break;
                }
            }
            Some(request) = actions.recv() => {
                handle_action(request, &pairs, &mut last_mute, &control).await;
            }
            // Engine state changes are not watched: each one-second scan
            // reads the latest snapshot.
            () = control.closed() => break,
            _ = tick.tick() => {
                match reconcile(&control, &discovery, &*desktop).await {
                    Ok((enabled, found)) => {
                        if pairs != found {
                            log_pairing_set(&found);
                        }
                        if enabled && found.is_empty() && !empty_debugged {
                            empty_debugged = true;
                            tracing::debug!("device-volume-key discovery found no pairs");
                        }
                        pairs = found;
                        last_mute.retain(|device, _| pairs.contains_key(device));
                    }
                    Err(error) => {
                        if !pairs.is_empty() {
                            log_pairing_set(&BTreeMap::new());
                        }
                        pairs.clear();
                        last_mute.clear();
                        if !warned {
                            warned = true;
                            tracing::warn!(%error, health_hint = "check the desktop binding configuration is a writable regular file; original volume bindings remain active", "device-volume-key desktop integration unavailable");
                        }
                    }
                }
            }
        }
    }
    if let Err(error) = desktop.reconcile(&[], false).await {
        tracing::warn!(%error, health_hint = "remove the myXstream marker line from the desktop binding configuration and reload the compositor", "device-volume-key desktop cleanup failed");
    }
}

async fn reconcile(
    handle: &engine::Handle,
    discovery: &LinuxDiscovery,
    desktop: &dyn AudioKeyDesktop,
) -> io::Result<(bool, BTreeMap<String, Pairing>)> {
    let snapshot = handle.snapshot();
    let enabled = snapshot.audio.device_volume_keys;
    let found = if enabled {
        let reader = handle.reader();
        // A hidden device is not paired, so its own
        // buttons keep the desktop default until it is made available.
        let names = snapshot
            .observed_devices
            .iter()
            .filter(|device| !snapshot.is_hidden(&device.name))
            .map(|device| device.name.clone()) // clone: discovery owns names after releasing the engine snapshot.
            .collect::<Vec<_>>();
        let mut sinks = Vec::new();
        for sink in names {
            if let Ok(Some(card)) = reader.physical_alsa_card(&sink).await {
                sinks.push(SinkCard { sink, card });
            }
        }
        let scan = discovery.clone(); // clone: the blocking scan owns its sysfs root.
        tokio::task::spawn_blocking(move || scan.discover(&sinks))
            .await
            .map_err(io::Error::other)?
    } else {
        BTreeSet::new()
    };
    let devices = found
        .iter()
        .map(|pair| DesktopDevice {
            name: pair.device.clone(), // clone: desktop reconciliation and action admission share the compositor name.
        })
        .collect::<Vec<_>>();
    desktop.reconcile(&devices, enabled).await?;
    Ok((
        enabled,
        found
            .into_iter()
            .map(|pair| (pair.device.clone(), pair)) // clone: the action lookup key and pairing both retain the compositor name.
            .collect(),
    ))
}

async fn handle_action(
    request: ActionRequest,
    pairs: &BTreeMap<String, Pairing>,
    last_mute: &mut BTreeMap<String, tokio::time::Instant>,
    control: &engine::Handle,
) {
    let outcome = if control.snapshot().audio.device_volume_keys {
        apply_action(&request.device, request.action, pairs, last_mute, control).await
    } else {
        Err(ActionError::Unavailable("device volume keys are disabled"))
    };
    let _sent = request.reply.send(outcome);
}

async fn apply_action(
    device: &str,
    action: VolumeKeyAction,
    pairs: &BTreeMap<String, Pairing>,
    last_mute: &mut BTreeMap<String, tokio::time::Instant>,
    control: &dyn SinkControl,
) -> Result<ActionOutcome, ActionError> {
    let pair = pairs
        .get(device)
        .ok_or(ActionError::Unavailable("audio key device is not paired"))?;
    if action == VolumeKeyAction::MuteToggle {
        let now = tokio::time::Instant::now();
        if last_mute
            .get(device)
            .is_some_and(|previous| now.saturating_duration_since(*previous) < MUTE_DEBOUNCE)
        {
            return Ok(ActionOutcome {
                device: device.to_owned(),
                sink: pair.sink.clone(), // clone: the RPC result owns the paired sink name.
                applied: false,
                state: None,
            });
        }
        last_mute.insert(device.to_owned(), now);
    }
    let state = match action {
        VolumeKeyAction::Raise => control.step(&pair.sink, 0.05).await,
        VolumeKeyAction::Lower => control.step(&pair.sink, -0.05).await,
        VolumeKeyAction::RaisePrecise => control.step(&pair.sink, 0.01).await,
        VolumeKeyAction::LowerPrecise => control.step(&pair.sink, -0.01).await,
        VolumeKeyAction::MuteToggle => control.toggle_mute(&pair.sink).await,
    }
    .map_err(ActionError::Apply)?;
    Ok(ActionOutcome {
        device: device.to_owned(),
        sink: pair.sink.clone(), // clone: the RPC result owns the paired sink name.
        applied: true,
        state: Some(state),
    })
}

#[cfg(test)]
mod tests;
