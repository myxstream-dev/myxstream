//! Product soundboard process owner.
//!
//! Plays `sound.play`. One task owns each
//! `pw-play` child, modes are keyed by control identity, fades use
//! `pw-dump -N` plus `pw-cli set-param`, and shutdown kills and reaps every
//! child. Construction is inert so only the product `main` chooses this
//! system seam; [`SystemSound::start`] runs after the Tokio runtime exists.
//!
//! `admission` covers sound request validation, file admission and the built-in sound cache.
//! `tests` covers the module's test fixtures.

mod admission;

pub(crate) use admission::admit_preview;
use admission::{failure, parse};

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use myxstream_actions::Error as ActionError;
use myxstream_actions::capabilities::{CapabilityRequest, HostCapability, SoundCapability};
use myxstream_ipc::codec::JsonPointer;
use myxstream_ipc::dto::deck::sound::PreviewParams;
use myxstream_ipc::error::{Reason, RpcError};
use myxstream_store::StoreError;
use myxstream_store::atomic::{publish_recovery_copy, read_regular_file, replace_regular_file};
use serde_json::Value;
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::bounded_process;

const MAX_VOICES: usize = 16;
const START_GRACE: Duration = Duration::from_millis(300);
const TERMINATE_TIMEOUT: Duration = Duration::from_secs(2);
const TOOL_TIMEOUT: Duration = Duration::from_secs(2);
const FADE_STEP: Duration = Duration::from_millis(50);
const FIRST_LOOKUP_DELAY: Duration = Duration::from_millis(150);
const LOOKUP_INTERVAL: Duration = Duration::from_millis(250);
const MAX_LOOKUP_ATTEMPTS: usize = 8;
const MAX_DUMP_BYTES: usize = 32 * 1024 * 1024;
const MAX_TOOL_OUTPUT: usize = 64 * 1024;

#[async_trait]
pub(crate) trait SoundOwner: Send + Sync + std::fmt::Debug {
    async fn shutdown(&self);
}

#[async_trait]
pub(crate) trait SoundPreview: Send + Sync + std::fmt::Debug {
    async fn preview(&self, owner: u64, params: PreviewParams) -> Result<(), RpcError>;
    async fn stop_preview(&self) -> Result<(), RpcError>;
    fn connection_closed(&self, owner: u64);
}

#[async_trait]
pub(crate) trait SystemCue: Send + Sync + std::fmt::Debug {
    async fn play_pop(&self) -> bool;
}

pub(crate) struct StartedSound {
    pub(crate) capability: Arc<dyn SoundCapability>,
    pub(crate) preview: Arc<dyn SoundPreview>,
    pub(crate) cue: Arc<dyn SystemCue>,
    pub(crate) owner: Arc<dyn SoundOwner>,
}

pub(crate) trait LifecycleSound: Send + std::fmt::Debug {
    fn start(self: Box<Self>) -> StartedSound;
}

/// Inert choice of the product process seam. Only deckd's product main may
/// call [`Self::new`].
#[derive(Debug)]
pub struct SystemSound {
    cache_dir: PathBuf,
}

impl SystemSound {
    #[must_use]
    pub fn new(cache_dir: PathBuf) -> Self {
        Self { cache_dir }
    }

    #[must_use]
    pub(crate) fn start(self) -> Arc<SoundService> {
        let Self { cache_dir } = self;
        let (commands, receiver) = mpsc::channel(64);
        // Unbounded: at most one event per closed IPC connection (≤ 128 open,
        // `myxstream-ipc` server `Bounds::max_connections`), polled every actor
        // turn; sends fail once the actor has stopped.
        let (connections, connection_events) = mpsc::unbounded_channel();
        Arc::new(SoundService {
            commands,
            connections,
            task: Mutex::new(Some(tokio::spawn(actor_with(
                receiver,
                connection_events,
                Arc::new(SystemPreviewTools),
            )))),
            cache_dir,
        })
    }
}

impl LifecycleSound for SystemSound {
    fn start(self: Box<Self>) -> StartedSound {
        let service = (*self).start();
        StartedSound {
            capability: Arc::<SoundService>::clone(&service), // clone: actions and lifecycle shutdown share one actor.
            preview: Arc::<SoundService>::clone(&service), // clone: RPC preview and lifecycle share the actor.
            cue: Arc::<SoundService>::clone(&service), // clone: app cues use the same bounded sound actor.
            owner: service,
        }
    }
}

#[derive(Debug)]
pub(crate) struct SoundService {
    commands: mpsc::Sender<Request>,
    connections: mpsc::UnboundedSender<ConnectionClosed>,
    task: Mutex<Option<JoinHandle<()>>>,
    cache_dir: PathBuf,
}

impl SoundService {
    pub(crate) async fn shutdown(&self) {
        let (reply, done) = oneshot::channel();
        let _sent = tokio::time::timeout(
            Duration::from_secs(1),
            self.commands.send(Request::Shutdown(reply)),
        )
        .await;
        let _done = tokio::time::timeout(Duration::from_secs(5), done).await;
        let task = self
            .task
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(mut task) = task
            && tokio::time::timeout(Duration::from_secs(1), &mut task)
                .await
                .is_err()
        {
            task.abort();
            let _aborted = task.await;
        }
    }
}

#[async_trait]
impl SoundOwner for SoundService {
    async fn shutdown(&self) {
        SoundService::shutdown(self).await;
    }
}

#[async_trait]
impl SoundPreview for SoundService {
    async fn preview(&self, owner: u64, params: PreviewParams) -> Result<(), RpcError> {
        // clone: blocking admission owns the directory while the service retains it.
        let cache_dir = self.cache_dir.clone();
        let path = tokio::task::spawn_blocking(move || admit_preview(params, &cache_dir))
            .await
            .map_err(|_| RpcError::internal())??;
        let (reply, answer) = oneshot::channel();
        self.commands
            .send(Request::Preview { owner, path, reply })
            .await
            .map_err(|_| RpcError::internal())?;
        answer.await.map_err(|_| RpcError::internal())?
    }

    async fn stop_preview(&self) -> Result<(), RpcError> {
        let (reply, answer) = oneshot::channel();
        self.commands
            .send(Request::StopPreview(reply))
            .await
            .map_err(|_| RpcError::internal())?;
        answer.await.map_err(|_| RpcError::internal())?
    }

    fn connection_closed(&self, owner: u64) {
        // The unbounded close lane is owned and drained by the sound actor. It
        // cannot park a detached task behind the bounded request queue; if the
        // actor has already stopped, its final cleanup has stopped the preview.
        let _sent = self.connections.send(ConnectionClosed {
            owner,
            completed: None,
        });
    }
}

#[async_trait]
impl HostCapability for SoundService {
    async fn invoke(&self, request: CapabilityRequest) -> Result<Value, ActionError> {
        let (reply, answer) = oneshot::channel();
        let command = match request.operation.as_str() {
            "sound.play" => {
                let cache_dir = self.cache_dir.clone(); // clone: the blocking admission worker owns its cache path.
                let play = tokio::task::spawn_blocking(move || parse(&request, &cache_dir))
                    .await
                    .map_err(|_| failure("Sound request admission failed"))??;
                Request::Play(play, reply)
            }
            _ => return Err(failure("Unsupported sound action")),
        };
        self.commands
            .send(command)
            .await
            .map_err(|_| failure("Soundboard is closed"))?;
        answer.await.map_err(|_| failure("Soundboard is closed"))?
    }
}

impl SoundCapability for SoundService {}

#[async_trait]
impl SystemCue for SoundService {
    async fn play_pop(&self) -> bool {
        let arguments = serde_json::json!({
            "sound": "pop",
            "key": "app-notification",
            "channel": "system",
            "volume": 1.0,
            "mode": "play-overlap",
            "fade": "none",
            "fadeSeconds": 1
        });
        HostCapability::invoke(
            self,
            CapabilityRequest {
                operation: String::from("sound.play"),
                arguments: arguments.as_object().cloned().unwrap_or_default(),
            },
        )
        .await
        .is_ok()
    }
}

#[derive(Debug)]
struct Play {
    key: String,
    file: PathBuf,
    channel: String,
    volume: f64,
    mode: Mode,
    fade: Fade,
    fade_seconds: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mode {
    Stop,
    Overlap,
    Restart,
    Loop,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Fade {
    None,
    In,
    Out,
    InOut,
}

#[async_trait]
trait VoiceTools: Send + Sync {
    fn spawn(&self, play: &Play, node: &str, level: f64) -> Result<Child, &'static str>;
    fn start_lookup(&self, node: String) -> JoinHandle<Option<i64>>;
    async fn set_volume(&self, id: i64, level: f64) -> bool;
}

trait PreviewTools: Send + Sync {
    fn spawn(&self, file: &Path) -> Result<Child, ()>;
}

#[derive(Debug)]
struct SystemPreviewTools;

impl PreviewTools for SystemPreviewTools {
    fn spawn(&self, file: &Path) -> Result<Child, ()> {
        Command::new("pw-play")
            .arg(file)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| ())
    }
}

#[derive(Debug)]
struct SystemVoiceTools;

#[async_trait]
impl VoiceTools for SystemVoiceTools {
    fn spawn(&self, play: &Play, node: &str, level: f64) -> Result<Child, &'static str> {
        spawn_system(play, node, level)
    }

    fn start_lookup(&self, node: String) -> JoinHandle<Option<i64>> {
        tokio::spawn(resolve_playback_node(node))
    }

    async fn set_volume(&self, id: i64, level: f64) -> bool {
        set_volume_system(id, level).await.is_ok()
    }
}

#[derive(Debug)]
enum PlaybackNode {
    Disabled,
    Pending(Option<JoinHandle<Option<i64>>>),
    Resolved(i64),
    Failed,
}

impl PlaybackNode {
    fn start(node: &str, fade: Fade, tools: &Arc<dyn VoiceTools>) -> Self {
        if fade == Fade::None {
            return Self::Disabled;
        }
        Self::Pending(Some(tools.start_lookup(node.to_owned())))
    }

    async fn refresh(&mut self) -> Option<i64> {
        if let Self::Resolved(id) = self {
            return Some(*id);
        }
        if !matches!(self, Self::Pending(Some(task)) if task.is_finished()) {
            return None;
        }
        let Self::Pending(task) = self else {
            return None;
        };
        let task = task.take()?;
        if let Ok(Some(id)) = task.await {
            *self = Self::Resolved(id);
            Some(id)
        } else {
            *self = Self::Failed;
            None
        }
    }

    fn failed(&self) -> bool {
        matches!(self, Self::Failed)
    }

    fn resolved(&self) -> bool {
        matches!(self, Self::Resolved(_))
    }
}

impl Drop for PlaybackNode {
    fn drop(&mut self) {
        if let Self::Pending(Some(task)) = self {
            task.abort();
        }
    }
}

enum Request {
    Play(Play, oneshot::Sender<Result<Value, ActionError>>),
    Preview {
        owner: u64,
        path: PathBuf,
        reply: oneshot::Sender<Result<(), RpcError>>,
    },
    StopPreview(oneshot::Sender<Result<(), RpcError>>),
    Shutdown(oneshot::Sender<()>),
}

struct ConnectionClosed {
    owner: u64,
    completed: Option<oneshot::Sender<()>>,
}

enum ActorEvent {
    Request(Request),
    ConnectionClosed(ConnectionClosed),
}

struct Voice {
    key: String,
    stop: Option<oneshot::Sender<bool>>,
    task: JoinHandle<()>,
}

struct ActivePreview {
    owner: u64,
    child: Child,
}

/// Every playback child's node number. One process-wide counter keeps a
/// loop repeat or a fallback restart from taking a later voice's node name.
static NODE_SERIAL: AtomicU64 = AtomicU64::new(0);

fn next_node_serial() -> u64 {
    NODE_SERIAL
        .fetch_add(1, Ordering::Relaxed)
        .saturating_add(1)
}

async fn actor_with(
    mut requests: mpsc::Receiver<Request>,
    mut connections: mpsc::UnboundedReceiver<ConnectionClosed>,
    preview_tools: Arc<dyn PreviewTools>,
) {
    let mut voices = VecDeque::<Voice>::new();
    let mut preview: Option<ActivePreview> = None;
    loop {
        let event = if let Some(active) = preview.as_mut() {
            tokio::select! {
                request = requests.recv() => request.map(ActorEvent::Request),
                closed = connections.recv() => closed.map(ActorEvent::ConnectionClosed),
                _status = active.child.wait() => {
                    preview = None;
                    continue;
                }
            }
        } else {
            tokio::select! {
                request = requests.recv() => request.map(ActorEvent::Request),
                closed = connections.recv() => closed.map(ActorEvent::ConnectionClosed),
            }
        };
        let Some(event) = event else {
            break;
        };
        reap(&mut voices).await;
        match event {
            ActorEvent::ConnectionClosed(closed) => {
                if preview
                    .as_ref()
                    .is_some_and(|active| active.owner == closed.owner)
                {
                    stop_active_preview(&mut preview).await;
                }
                if let Some(completed) = closed.completed {
                    let _sent = completed.send(());
                }
            }
            ActorEvent::Request(request) => match request {
                Request::Play(play, reply) => {
                    let active = voices.iter().any(|voice| voice.key == play.key);
                    if active && matches!(play.mode, Mode::Stop | Mode::Loop) {
                        stop_key(&mut voices, &play.key, true).await;
                        let _sent = reply.send(Ok(Value::String(String::from("Stopped"))));
                        continue;
                    }
                    let restarted = active && play.mode == Mode::Restart;
                    if restarted {
                        stop_key(&mut voices, &play.key, true).await;
                    }
                    while voices.len() >= MAX_VOICES {
                        if let Some(mut oldest) = voices.pop_front() {
                            stop_voice(&mut oldest, false).await;
                        }
                    }
                    match start_voice(play, next_node_serial()).await {
                        Ok(voice) => {
                            voices.push_back(voice);
                            let status = if restarted { "Restarted" } else { "Playing" };
                            let _sent = reply.send(Ok(Value::String(String::from(status))));
                        }
                        Err(error) => {
                            let _sent = reply.send(Err(failure(error)));
                        }
                    }
                }
                Request::Preview { owner, path, reply } => {
                    stop_active_preview(&mut preview).await;
                    match start_preview(path.as_path(), preview_tools.as_ref()).await {
                        Ok(child) => {
                            preview = Some(ActivePreview { owner, child });
                            let _sent = reply.send(Ok(()));
                        }
                        Err(()) => {
                            let _sent = reply.send(Err(RpcError::internal()));
                        }
                    }
                }
                Request::StopPreview(reply) => {
                    stop_active_preview(&mut preview).await;
                    let _sent = reply.send(Ok(()));
                }
                Request::Shutdown(reply) => {
                    stop_active_preview(&mut preview).await;
                    stop_all(&mut voices, false).await;
                    let _sent = reply.send(());
                    break;
                }
            },
        }
    }
    stop_active_preview(&mut preview).await;
    stop_all(&mut voices, false).await;
}

async fn stop_active_preview(preview: &mut Option<ActivePreview>) {
    if let Some(mut active) = preview.take() {
        terminate(&mut active.child).await;
    }
}

async fn start_preview(file: &Path, tools: &dyn PreviewTools) -> Result<Child, ()> {
    let mut child = tools.spawn(file)?;
    tokio::select! {
        status = child.wait() => {
            if status.is_ok_and(|status| status.success()) { Ok(child) } else { Err(()) }
        }
        () = tokio::time::sleep(START_GRACE) => Ok(child),
    }
}

async fn reap(voices: &mut VecDeque<Voice>) {
    let mut retained = VecDeque::with_capacity(voices.len());
    while let Some(voice) = voices.pop_front() {
        if voice.task.is_finished() {
            let _joined = voice.task.await;
        } else {
            retained.push_back(voice);
        }
    }
    *voices = retained;
}

async fn stop_key(voices: &mut VecDeque<Voice>, key: &str, fade: bool) {
    let mut retained = VecDeque::with_capacity(voices.len());
    while let Some(mut voice) = voices.pop_front() {
        if voice.key == key {
            stop_voice(&mut voice, fade).await;
        } else {
            retained.push_back(voice);
        }
    }
    *voices = retained;
}

async fn stop_all(voices: &mut VecDeque<Voice>, fade: bool) {
    while let Some(mut voice) = voices.pop_front() {
        stop_voice(&mut voice, fade).await;
    }
}

async fn stop_voice(voice: &mut Voice, fade: bool) {
    if let Some(stop) = voice.stop.take() {
        let _sent = stop.send(fade);
    }
    if tokio::time::timeout(Duration::from_secs(5), &mut voice.task)
        .await
        .is_err()
    {
        voice.task.abort();
        let _aborted = (&mut voice.task).await;
    }
}

async fn start_voice(play: Play, serial: u64) -> Result<Voice, &'static str> {
    let key = play.key.clone(); // clone: lifecycle index and task own the slot identity.
    let (stop, stopped) = oneshot::channel();
    let (started, ready) = oneshot::channel();
    let task = tokio::spawn(run_voice(play, serial, stopped, started));
    match ready.await {
        Ok(Ok(())) => Ok(Voice {
            key,
            stop: Some(stop),
            task,
        }),
        Ok(Err(error)) => {
            let _joined = task.await;
            Err(error)
        }
        Err(_) => {
            let _joined = task.await;
            Err("Playback could not start")
        }
    }
}

async fn run_voice(
    play: Play,
    serial: u64,
    stopped: oneshot::Receiver<bool>,
    started: oneshot::Sender<Result<(), &'static str>>,
) {
    run_voice_with(play, serial, stopped, started, Arc::new(SystemVoiceTools)).await;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ChildResult {
    Finished { failed: bool },
    FadeInLookupFailed,
    Stopped { lookup_failed: bool },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RampResult {
    Complete,
    ChildExited { failed: bool },
    LookupFailed,
}

async fn run_voice_with(
    play: Play,
    mut serial: u64,
    mut stopped: oneshot::Receiver<bool>,
    started: oneshot::Sender<Result<(), &'static str>>,
    tools: Arc<dyn VoiceTools>,
) {
    let mut first = Some(started);
    let mut warned = false;
    loop {
        let result = run_child(
            &play,
            play.fade,
            serial,
            &mut stopped,
            &mut first,
            Arc::clone(&tools), // clone: each child owns the shared testable process seam.
        )
        .await;
        let result = match result {
            ChildResult::FadeInLookupFailed => {
                warn_lookup_once(&mut warned);
                serial = next_node_serial();
                run_child(
                    &play,
                    Fade::None,
                    serial,
                    &mut stopped,
                    &mut first,
                    Arc::clone(&tools), // clone: the one no-fade restart owns the shared seam.
                )
                .await
            }
            other => other,
        };
        match result {
            ChildResult::Finished { failed } => {
                if failed || play.mode != Mode::Loop {
                    return;
                }
            }
            ChildResult::Stopped { lookup_failed } => {
                if lookup_failed {
                    warn_lookup_once(&mut warned);
                }
                return;
            }
            ChildResult::FadeInLookupFailed => unreachable!("a fallback child performs no lookup"),
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        serial = next_node_serial();
    }
}

fn warn_lookup_once(warned: &mut bool) {
    if !*warned {
        tracing::warn!("fade node lookup failed; using the bounded fallback");
        *warned = true;
    }
}

async fn run_child(
    play: &Play,
    fade: Fade,
    serial: u64,
    stopped: &mut oneshot::Receiver<bool>,
    first: &mut Option<oneshot::Sender<Result<(), &'static str>>>,
    tools: Arc<dyn VoiceTools>,
) -> ChildResult {
    let node = format!("myxstream_sfx_{serial}");
    let initial = launch_level(fade, play.volume);
    let mut child = match tools.spawn(play, &node, initial) {
        Ok(child) => child,
        Err(error) => {
            if let Some(started) = first.take() {
                let _sent = started.send(Err(error));
            }
            return ChildResult::Finished { failed: true };
        }
    };
    let mut playback_node = PlaybackNode::start(&node, fade, &tools);
    let grace = tokio::time::sleep(START_GRACE);
    tokio::pin!(grace);
    tokio::select! {
        status = child.wait() => {
            let failed = status.map_or(true, |status| !status.success());
            if let Some(started) = first.take() {
                let _sent = started.send(if failed { Err("Playback could not start") } else { Ok(()) });
            }
            return ChildResult::Finished { failed };
        }
        () = &mut grace => {
            if let Some(started) = first.take() {
                let _sent = started.send(Ok(()));
            }
        }
        fade_requested = &mut *stopped => {
            let lookup_failed = if let Ok(true) = fade_requested {
                !fade_out(fade, play, &mut playback_node, &mut child, tools.as_ref()).await
            } else {
                false
            };
            terminate(&mut child).await;
            return ChildResult::Stopped { lookup_failed };
        }
    }

    if matches!(fade, Fade::In | Fade::InOut) {
        match ramp(
            &mut playback_node,
            &mut child,
            0.0,
            play.volume,
            play.fade_seconds,
            true,
            tools.as_ref(),
        )
        .await
        {
            RampResult::Complete => {}
            RampResult::ChildExited { failed } => return ChildResult::Finished { failed },
            RampResult::LookupFailed => {
                terminate(&mut child).await;
                return ChildResult::FadeInLookupFailed;
            }
        }

        while !playback_node.resolved() {
            tokio::select! {
                status = child.wait() => {
                    return ChildResult::Finished {
                        failed: status.map_or(true, |status| !status.success()),
                    };
                }
                fade_requested = &mut *stopped => {
                    let lookup_failed = if let Ok(true) = fade_requested {
                        !fade_out(fade, play, &mut playback_node, &mut child, tools.as_ref()).await
                    } else {
                        false
                    };
                    terminate(&mut child).await;
                    return ChildResult::Stopped { lookup_failed };
                }
                () = tokio::time::sleep(FADE_STEP) => {
                    // The ramp has ended, so the level due is the target.
                    if let Some(id) = playback_node.refresh().await {
                        let _applied = tools.set_volume(id, play.volume).await;
                    }
                    if playback_node.failed() {
                        terminate(&mut child).await;
                        return ChildResult::FadeInLookupFailed;
                    }
                }
            }
        }
    }

    tokio::select! {
        status = child.wait() => ChildResult::Finished {
            failed: status.map_or(true, |status| !status.success()),
        },
        fade_requested = &mut *stopped => {
            let lookup_failed = if let Ok(true) = fade_requested {
                !fade_out(fade, play, &mut playback_node, &mut child, tools.as_ref()).await
            } else {
                false
            };
            terminate(&mut child).await;
            ChildResult::Stopped { lookup_failed }
        }
    }
}

fn launch_level(fade: Fade, volume: f64) -> f64 {
    if matches!(fade, Fade::In | Fade::InOut) {
        0.0
    } else {
        volume
    }
}

fn spawn_system(play: &Play, node: &str, level: f64) -> Result<Child, &'static str> {
    let target = format!("myxstream_in_{}", play.channel);
    let properties = format!(
        "{{ node.name = {node} media.role = Notification node.dont-fallback = true node.dont-reconnect = true }}"
    );
    Command::new("pw-play")
        .args([
            "--target",
            target.as_str(),
            "--volume",
            format!("{level:.3}").as_str(),
            "-P",
            properties.as_str(),
        ])
        .arg(&play.file)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                "pw-play is unavailable"
            } else {
                "Playback could not start"
            }
        })
}

async fn fade_out(
    fade: Fade,
    play: &Play,
    playback_node: &mut PlaybackNode,
    child: &mut Child,
    tools: &dyn VoiceTools,
) -> bool {
    if matches!(fade, Fade::Out | Fade::InOut) {
        let _completed = ramp(
            playback_node,
            child,
            play.volume,
            0.0,
            play.fade_seconds,
            false,
            tools,
        )
        .await;
        playback_node.resolved()
    } else {
        true
    }
}

async fn ramp(
    playback_node: &mut PlaybackNode,
    child: &mut Child,
    from: f64,
    to: f64,
    seconds: u8,
    fallback_on_failure: bool,
    tools: &dyn VoiceTools,
) -> RampResult {
    let steps = u32::from(seconds).saturating_mul(20).max(1);
    let origin = tokio::time::Instant::now();
    for step in 1..=steps {
        tokio::time::sleep_until(origin + FADE_STEP.saturating_mul(step)).await;
        if let Some(status) = child.try_wait().ok().flatten() {
            return RampResult::ChildExited {
                failed: !status.success(),
            };
        }
        let fraction = f64::from(step) / f64::from(steps);
        let level = from + (to - from) * fraction;
        if let Some(id) = playback_node.refresh().await {
            let _applied = tools.set_volume(id, level).await;
        } else if fallback_on_failure && playback_node.failed() {
            return RampResult::LookupFailed;
        }
    }
    RampResult::Complete
}

async fn resolve_playback_node(node: String) -> Option<i64> {
    let mut command = || {
        let mut command = Command::new("pw-dump");
        command.arg("-N");
        command
    };
    find_playback_node_scheduled_with(
        &mut command,
        &node,
        MAX_DUMP_BYTES,
        TOOL_TIMEOUT,
        FIRST_LOOKUP_DELAY,
        LOOKUP_INTERVAL,
        MAX_LOOKUP_ATTEMPTS,
    )
    .await
}

async fn find_playback_node_scheduled_with(
    command: &mut impl FnMut() -> Command,
    node: &str,
    output_limit: usize,
    timeout: Duration,
    first_delay: Duration,
    interval: Duration,
    attempts: usize,
) -> Option<i64> {
    let attempt_timeout = timeout.min(interval);
    tokio::time::sleep(first_delay).await;
    for attempt in 0..attempts {
        let started = tokio::time::Instant::now();
        if let Ok(id) =
            find_playback_node_with(&mut command(), node, output_limit, attempt_timeout).await
        {
            return Some(id);
        }
        if attempt.saturating_add(1) < attempts {
            tokio::time::sleep_until(started + interval).await;
        }
    }
    None
}

#[derive(Debug, Eq, PartialEq)]
enum FadeToolError {
    Process(bounded_process::Error),
    InvalidOutput,
}

async fn find_playback_node_with(
    command: &mut Command,
    node: &str,
    output_limit: usize,
    timeout: Duration,
) -> Result<i64, FadeToolError> {
    let output = bounded_process::run(command, timeout, output_limit, None)
        .await
        .map_err(FadeToolError::Process)?;
    if !output.status.success() {
        return Err(FadeToolError::InvalidOutput);
    }
    let rows = serde_json::from_slice::<Vec<Value>>(&output.stdout)
        .map_err(|_| FadeToolError::InvalidOutput)?;
    let id = rows.iter().find_map(|row| {
        (row.get("type")?.as_str()? == "PipeWire:Interface:Node"
            && row.get("info")?.get("props")?.get("node.name")?.as_str()? == node)
            .then(|| row.get("id")?.as_i64())
            .flatten()
    });
    id.ok_or(FadeToolError::InvalidOutput)
}

async fn set_volume_system(id: i64, level: f64) -> Result<(), ()> {
    let id = id.to_string();
    let props = format!("{{ volume: {level:.3} }}");
    let mut command = Command::new("pw-cli");
    command.args(["set-param", id.as_str(), "Props", props.as_str()]);
    let output = bounded_process::run(&mut command, TOOL_TIMEOUT, MAX_TOOL_OUTPUT, None)
        .await
        .map_err(|_| ())?;
    output.status.success().then_some(()).ok_or(())
}

async fn terminate(child: &mut Child) {
    if child.try_wait().ok().flatten().is_some() {
        return;
    }
    let _sent = child.start_kill();
    if tokio::time::timeout(TERMINATE_TIMEOUT, child.wait())
        .await
        .is_err()
    {
        let _killed = child.start_kill();
        let _reaped = tokio::time::timeout(TERMINATE_TIMEOUT, child.wait()).await;
    }
}

#[cfg(test)]
mod tests;
