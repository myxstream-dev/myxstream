//! The actor behind [`super::run`]: one attempt at a time, each a deck
//! session and a helper process (module docs in
//! [`super`]).

use std::pin::pin;
use std::time::Duration;

use futures::{FutureExt as _, SinkExt as _};
use myxstream_ipc::client::{ClientError, Peer, PeerEvent, PeerEvents, PeerOptions, Reason};
use myxstream_ipc::dto::inspector_channel::{
    self as helper, BlockedCount, ChromeParams, ContentHeight, Empty, FocusParams, FocusState,
    HelperNotification, HelperSession, HelperSessionFields, InspectorTokens, LogicalSize,
    OpenParams, StatusParams, StatusState,
};
use myxstream_ipc::dto::plugin::notifications::InspectorClosedReason;
use myxstream_ipc::error::Kind;
use myxstream_ipc::types::Count;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};

use super::area::{HELPER_MISSING, HELPER_START_FAILED};
use super::look::{FallbackCache, PageKey};
use super::{Command, EditorHostState, Event, OpenRequest, Spec, slot_input};
use crate::links::inspector::{
    InspectorEvent, InspectorLink, InspectorReceiver, InspectorSender, MAX_BLOCKED,
    open_inspector_connection,
};
use crate::platform::inspector::{EXIT_GRACE, HelperLaunchError, HelperProcess, LaunchedHelper};
use crate::platform::placement::CompanionPlacement;

/// Helper lifecycle and chrome requests queued at most.
const HELPER_QUEUE: usize = 64;
/// As many in-flight requests as the helper's own browser notice queue.
const BROWSER_QUEUE: usize = 32;

/// How long the release waits for the helper channel to flush and stop.
const RELEASE_WAIT: Duration = Duration::from_secs(2);

/// How an attempt ended.
#[derive(Debug)]
enum Next {
    /// The host closed; the editor area is closed.
    Closed,
    /// No helper window is left: the editor area shows unavailable.
    Unavailable(Option<String>),
    /// The helper's **Retry**: a fresh attempt.
    Retry,
    /// Continue in the same window with a different selected control.
    Retarget(Box<super::Target>),
    /// The GUI quits.
    Quit,
}

type Output = futures::channel::mpsc::Sender<Event>;

pub(super) struct Actor {
    spec: Spec,
    output: Output,
    commands: mpsc::Receiver<Command>,
    cache: FallbackCache,
    attempt: u64,
    /// The latest skin values.
    tokens: Option<InspectorTokens>,
    editor_pane: watch::Receiver<Option<iced::Rectangle<i32>>>,
    /// The request whose attempt left the unavailable state, for Retry.
    failed: Option<OpenRequest>,
}

impl Actor {
    pub(super) fn new(
        spec: Spec,
        output: Output,
        commands: mpsc::Receiver<Command>,
        editor_pane: watch::Receiver<Option<iced::Rectangle<i32>>>,
    ) -> Self {
        Self {
            spec,
            output,
            commands,
            cache: FallbackCache::default(),
            attempt: 0,
            tokens: None,
            editor_pane,
            failed: None,
        }
    }

    pub(super) async fn run(mut self) {
        while let Some(command) = self.commands.recv().await {
            let request = match command {
                Command::Open(request) => {
                    // clone: the actor keeps the latest skin for retries.
                    self.tokens.clone_from(&request.tokens);
                    self.failed = None;
                    *request
                }
                Command::Retry => match self.failed.take() {
                    Some(request) => request,
                    None => continue,
                },
                Command::Close => {
                    if let Some(request) = self.failed.take() {
                        self.publish(Event::State(EditorHostState::Closed)).await;
                        self.closed(&request).await;
                    }
                    continue;
                }
                Command::Restyle(tokens) => {
                    self.tokens = tokens.map(|tokens| *tokens);
                    continue;
                }
                Command::Quit => return,
                Command::Retarget(_) => {
                    if self.failed.take().is_some() {
                        self.publish(Event::State(EditorHostState::Closed)).await;
                    }
                    continue;
                }
                Command::Present
                | Command::Place
                | Command::Deadline(_)
                | Command::ConnectionLost => continue,
            };
            if !self.serve(request).await {
                return;
            }
        }
    }

    /// Attempts until the host closes or fails; `false` when the GUI quits.
    async fn serve(&mut self, mut request: OpenRequest) -> bool {
        loop {
            // clone: each attempt starts from the latest skin.
            request.tokens.clone_from(&self.tokens);
            match self.attempt(&mut request).await {
                Next::Closed => {
                    // Repeated when the session already published it before
                    // releasing its helper; a close before the session
                    // existed publishes it here.
                    self.publish(Event::State(EditorHostState::Closed)).await;
                    self.closed(&request).await;
                    return true;
                }
                Next::Unavailable(reason) => {
                    self.publish(
                        reason.map_or(Event::State(EditorHostState::Unavailable), Event::Refused),
                    )
                    .await;
                    self.failed = Some(request);
                    return true;
                }
                Next::Retry => {}
                Next::Retarget(target) => request.target = *target,
                Next::Quit => {
                    self.publish(Event::State(EditorHostState::Closed)).await;
                    return false;
                }
            }
        }
    }

    /// Focus returns to **Configure action…** (01a host contract).
    async fn closed(&mut self, request: &OpenRequest) {
        self.publish(Event::Closed {
            // clone: the request may be retried; the event owns its anchor.
            opener: request.target.opener.clone(),
        })
        .await;
    }

    async fn publish(&mut self, event: Event) {
        // The app is gone when this fails; the next command read ends us.
        let _ = self.output.send(event).await;
    }

    async fn attempt(&mut self, request: &mut OpenRequest) -> Next {
        self.attempt = self.attempt.wrapping_add(1);
        self.publish(Event::State(EditorHostState::Opening)).await;
        let (page, pending, sender, receiver) = match self.connect_page(request).await {
            Ok(page) => page,
            Err(next) => return next,
        };
        // clone: the live session keeps the current skin while the actor keeps it for Retry.
        let tokens = self.tokens.clone();
        if tokens.is_none() {
            tracing::warn!("no usable skin values: the page keeps its own styling");
        }
        let editor = *self.editor_pane.borrow();
        companion_map_rule(&self.spec, true, editor).await;
        let next = self
            .serve_helper(request, page, pending, tokens, (sender, receiver))
            .await;
        companion_map_rule(&self.spec, false, None).await;
        next
    }

    async fn serve_helper(
        &mut self,
        request: &mut OpenRequest,
        page: PageKey,
        pending: Pending,
        tokens: Option<InspectorTokens>,
        (sender, receiver): (InspectorSender, InspectorReceiver),
    ) -> Next {
        let LaunchedHelper { stream, process } = match launch(&self.spec).await {
            Ok(launched) => launched,
            Err(reason) => {
                close_orphan(sender).await;
                return Next::Unavailable(Some(reason.to_owned()));
            }
        };
        let stream = match tokio::net::UnixStream::from_std(stream) {
            Ok(stream) => stream,
            Err(error) => {
                tracing::warn!(%error, "Property Inspector channel unavailable");
                finish_process(process).await;
                close_orphan(sender).await;
                return Next::Unavailable(Some(HELPER_START_FAILED.to_owned()));
            }
        };
        let pid = process.pid();
        // clone: the blocking operation owns the desktop seam until it returns.
        let placement = std::sync::Arc::clone(&self.spec.placement);
        let _tracked = tokio::task::spawn_blocking(move || placement.companion_process(pid)).await;
        let (peer, events) = Peer::spawn(
            stream,
            PeerOptions::inspector_helper(),
            helper::is_helper_request,
        );
        let mut live = Live::new(
            self.attempt,
            page,
            tokens,
            pending,
            (sender, receiver),
            (peer, events, process),
            self.spec.placement.supports_companion_resize(),
        );
        let next = self.follow(&mut live, request).await;
        live.release().await;
        next
    }

    async fn follow(&mut self, live: &mut Live, request: &mut OpenRequest) -> Next {
        let mut next = live.run(self).await;
        loop {
            let Next::Retarget(target) = next else {
                return next;
            };
            if request.target == *target && live.sender.is_some() {
                next = live.run(self).await;
                continue;
            }
            request.target = *target;
            if !live.finish_page().await {
                if matches!(live.window, Window::None) {
                    return Next::Closed;
                }
                live.push_status();
                next = live.run(self).await;
                continue;
            }
            self.attempt = self.attempt.wrapping_add(1);
            match self.connect_page(request).await {
                Ok((page, pending, sender, receiver)) => {
                    live.replace(self, page, pending, sender, receiver);
                    next = live.run(self).await;
                }
                Err(Next::Unavailable(reason)) if live.window_open() => {
                    // Keep the current companion as the failure surface. Retry
                    // uses the newly selected target.
                    if let Some(reason) = reason {
                        tracing::debug!(%reason, "selected Property Inspector page refused");
                    }
                    live.push_status();
                    next = live.run(self).await;
                }
                Err(other) => next = other,
            }
        }
    }

    async fn connect_page(
        &mut self,
        request: &OpenRequest,
    ) -> Result<(PageKey, Pending, InspectorSender, InspectorReceiver), Next> {
        let (session, sender, receiver) = self.connect(request).await?.split();
        self.publish(Event::HostCreated(self.attempt)).await;
        let fields = session.get();
        let page = PageKey {
            package: fields.package_id.as_str().to_owned(),
            installation: fields.installation_id.as_str().to_owned(),
        };
        let session = match HelperSessionFields::from_session(session, request.target.page) {
            Ok(session) => session,
            Err(error) => {
                tracing::warn!(?error, "Property Inspector session not usable");
                close_orphan(sender).await;
                return Err(Next::Unavailable(None));
            }
        };
        Ok((
            page,
            Pending {
                session,
                logical_size: request.logical_size,
            },
            sender,
            receiver,
        ))
    }

    /// The dedicated connection and `plugin.inspector.open`. A Close or the
    /// quit while it is pending drops it, which closes any session deckd
    /// made.
    async fn connect(&mut self, request: &OpenRequest) -> Result<InspectorLink, Next> {
        let mut open = pin!(open_inspector_connection(
            &self.spec.endpoint,
            slot_input(&request.target.slot),
            // clone: the asynchronous open owns the optional child context.
            request.target.context.clone(),
            // clone: the asynchronous open owns its profile and page guard.
            request.target.deployment.clone(),
        ));
        loop {
            tokio::select! {
                result = &mut open => {
                    return result.map_err(|error| {
                        tracing::warn!(%error, "Property Inspector session not opened");
                        let reason = matches!(error, myxstream_ipc::client::ClientError::Rpc(_))
                            .then(|| crate::links::deck_error_text(&error));
                        Next::Unavailable(reason)
                    });
                }
                command = self.commands.recv() => match command {
                    Some(Command::Close | Command::ConnectionLost) => return Err(Next::Closed),
                    Some(Command::Quit) | None => return Err(Next::Quit),
                    Some(Command::Restyle(tokens)) => self.tokens = tokens.map(|tokens| *tokens),
                    Some(Command::Retarget(target)) => return Err(Next::Retarget(target)),
                    Some(
                        Command::Open(_)
                        | Command::Retry
                        | Command::Present
                        | Command::Place
                        | Command::Deadline(_),
                    ) => {}
                },
            }
        }
    }
}

async fn companion_map_rule(spec: &Spec, enabled: bool, editor: Option<iced::Rectangle<i32>>) {
    // clone: the blocking rule request owns its seam handle.
    let placement = std::sync::Arc::clone(&spec.placement);
    let _rule =
        tokio::task::spawn_blocking(move || placement.companion_map_rule(enabled, editor)).await;
}

/// Launches the helper on the blocking pool (fail-secure: any failure is
/// the unavailable state).
async fn launch(spec: &Spec) -> Result<LaunchedHelper, &'static str> {
    // clone: the blocking launch owns its handle on the seam.
    let seam = std::sync::Arc::clone(&spec.launcher);
    match tokio::task::spawn_blocking(move || seam.launch()).await {
        Ok(Ok(launched)) => Ok(launched),
        Ok(Err(error)) => {
            tracing::warn!(%error, "Property Inspector helper not started");
            Err(match error {
                HelperLaunchError::Missing => HELPER_MISSING,
                HelperLaunchError::Start(_) => HELPER_START_FAILED,
            })
        }
        Err(error) => {
            tracing::warn!(%error, "Property Inspector helper launch failed");
            Err(HELPER_START_FAILED)
        }
    }
}

/// Closes a session no helper will host (`blockedRequests` 0).
async fn close_orphan(sender: InspectorSender) {
    if let Err(error) = sender.close(0).await {
        tracing::debug!(%error, "orphaned Property Inspector session not confirmed closed");
    }
}

/// Reaps the helper on the blocking pool.
async fn finish_process(mut process: Box<dyn HelperProcess>) {
    match tokio::task::spawn_blocking(move || process.finish(EXIT_GRACE)).await {
        Ok(Ok(status)) => tracing::debug!(%status, "Property Inspector helper ended"),
        Ok(Err(error)) => tracing::warn!(%error, "Property Inspector helper not reaped"),
        Err(error) => tracing::warn!(%error, "Property Inspector helper reaper failed"),
    }
}

/// `inspector.open` before `inspector.ready`.
struct Pending {
    session: HelperSession,
    logical_size: LogicalSize,
}

/// The helper window's stage.
enum Window {
    /// Waiting for `inspector.ready`.
    Waiting(Box<Pending>),
    /// `inspector.open` sent; its reply pending.
    Opening(oneshot::Receiver<bool>, bool),
    /// The window exists.
    Open,
    /// Refused or gone.
    None,
}

/// Registration progress (loaded and the first registered reply).
#[derive(Clone, Copy, Debug, Default)]
struct Progress {
    loaded: bool,
    registered: bool,
    /// The root was told ([`Event::Registered`]).
    announced: bool,
}

/// GUI → helper requests, run in order by the helper worker.
#[derive(Debug)]
enum HelperCommand {
    Open(Box<OpenParams>, oneshot::Sender<bool>, bool),
    /// "The status changed": the worker sends the latest value when it
    /// reaches this marker. At most one is queued ([`StatusMarker`]), so a
    /// status change keeps its place before later requests and a flood of
    /// changes cannot starve them.
    Status,
    Chrome(Box<ChromeParams>),
    Drain(oneshot::Sender<bool>),
    Focus,
    Close,
}

/// One attempt with a helper.
struct Live {
    attempt: u64,
    page: PageKey,
    /// The GUI's current skin values.
    tokens: Option<InspectorTokens>,
    /// The values the helper last received (open or chrome): theme
    /// outcomes are cached under these.
    applied: Option<InspectorTokens>,
    /// The close RPC in flight, joined at release.
    closing: Option<JoinHandle<bool>>,
    browser_calls: JoinSet<()>,
    window: Window,
    progress: Progress,
    sender: Option<InspectorSender>,
    receiver: Option<InspectorReceiver>,
    helper: Option<mpsc::Sender<HelperCommand>>,
    /// The latest status for the helper (the GUI owns it).
    status_tx: watch::Sender<Option<StatusParams>>,
    /// Whether a [`HelperCommand::Status`] marker is queued.
    status_queued: StatusMarker,
    worker: Option<JoinHandle<()>>,
    events: PeerEvents,
    process: Option<Box<dyn HelperProcess>>,
    placement: Option<JoinHandle<(u64, Option<ContentHeight>, CompanionPlacement)>>,
    desktop_resize: bool,
    desired_height: Option<ContentHeight>,
    applied_height: Option<ContentHeight>,
    placement_supported: bool,
    placement_timer: tokio::time::Interval,
    messages: u64,
    helper_blocked: u32,
    status: Option<StatusParams>,
}

impl Live {
    fn new(
        attempt: u64,
        page: PageKey,
        tokens: Option<InspectorTokens>,
        pending: Pending,
        (sender, receiver): (InspectorSender, InspectorReceiver),
        (peer, events, process): (Peer, PeerEvents, Box<dyn HelperProcess>),
        desktop_resize: bool,
    ) -> Self {
        let (status_tx, status_rx) = watch::channel(None);
        let status_queued = StatusMarker::default();
        // clone: the worker clears the flag the session sets.
        let (helper, worker) = helper_worker(peer, status_rx, status_queued.clone());
        Self {
            attempt,
            page,
            tokens,
            applied: None,
            closing: None,
            browser_calls: JoinSet::new(),
            window: Window::Waiting(Box::new(pending)),
            progress: Progress::default(),
            sender: Some(sender),
            receiver: Some(receiver),
            helper: Some(helper),
            status_tx,
            status_queued,
            worker: Some(worker),
            events,
            process: Some(process),
            placement: None,
            desktop_resize,
            desired_height: None,
            applied_height: None,
            placement_supported: true,
            placement_timer: tokio::time::interval(Duration::from_millis(250)),
            messages: 0,
            helper_blocked: 0,
            status: None,
        }
    }

    async fn run(&mut self, actor: &mut Actor) -> Next {
        loop {
            let next = tokio::select! {
                _ = self.placement_timer.tick(), if self.window_open() && self.placement_supported => {
                    self.dock(actor).await;
                    None
                }
                accepted = open_reply(&mut self.window) => match accepted {
                    Some(accepted) => self.opened(accepted, actor).await,
                    None => Some(self.helper_gone()),
                },
                event = self.events.recv() => self.helper_event(event, actor).await,
                event = deck_event(&mut self.receiver) => self.deck_event(event, actor).await,
                command = actor.commands.recv() => self.command(command, actor).await,
                _ = self.browser_calls.join_next(), if !self.browser_calls.is_empty() => None,
            };
            if let Some(next) = next {
                return next;
            }
        }
    }

    async fn dock(&mut self, actor: &Actor) {
        if self
            .placement
            .as_ref()
            .is_some_and(|job| !job.is_finished())
        {
            return;
        }
        if let Some(job) = self.placement.take()
            && let Ok((attempt, height, result)) = job.await
        {
            self.placement_supported = result != CompanionPlacement::Unsupported;
            if result == CompanionPlacement::Applied
                && attempt == self.attempt
                && let Some(height) = height
            {
                self.applied_height = Some(height);
            }
        }
        if let Some(process) = self.process.as_ref().filter(|_| self.placement_supported) {
            // clone: the blocking placement call owns a seam handle.
            let placement = std::sync::Arc::clone(&actor.spec.placement);
            let pid = process.pid();
            let editor = *actor.editor_pane.borrow();
            let attempt = self.attempt;
            let height = self
                .desired_height
                .filter(|height| Some(*height) != self.applied_height);
            self.placement = Some(tokio::task::spawn_blocking(move || {
                let logical_height = height.and_then(|height| u32::try_from(height.get()).ok());
                (
                    attempt,
                    height,
                    placement.dock_companion(pid, editor, logical_height),
                )
            }));
        }
    }

    const fn window_open(&self) -> bool {
        matches!(self.window, Window::Open)
    }

    fn send(&self, command: HelperCommand) {
        if let Some(helper) = &self.helper
            && helper.try_send(command).is_err()
        {
            tracing::warn!("Property Inspector helper queue full; request dropped");
        }
    }

    // ---- helper ------------------------------------------------------

    async fn opened(&mut self, accepted: bool, actor: &mut Actor) -> Option<Next> {
        if !accepted {
            // A replace refusal retains the native window for Retry.
            self.window = if matches!(self.window, Window::Opening(_, true)) {
                Window::Open
            } else {
                Window::None
            };
            return self.fail(true);
        }
        self.window = Window::Open;
        if self.sender.is_some() {
            actor
                .publish(Event::State(EditorHostState::LiveConfigurationOpen))
                .await;
        }
        // The skin changed while the window was opening: the helper shows
        // what `inspector.open` carried, so it gets the current one now.
        if self.applied != self.tokens {
            self.restyle_helper(&actor.cache);
        }
        self.push_status();
        None
    }

    async fn helper_event(&mut self, event: Option<PeerEvent>, actor: &mut Actor) -> Option<Next> {
        let (method, params) = match event {
            Some(PeerEvent::Notification { method, params }) => (method, params),
            Some(PeerEvent::Request(request)) => {
                // The GUI's method table is empty: the peer answered -32601.
                tracing::debug!(method = %request.method(), "helper request refused");
                return None;
            }
            Some(PeerEvent::Closed(reason)) => {
                tracing::warn!(%reason, "Property Inspector helper exited mid-session");
                return Some(self.helper_gone());
            }
            None => {
                tracing::warn!("Property Inspector helper channel ended");
                return Some(self.helper_gone());
            }
        };
        match HelperNotification::decode(&method, &params) {
            Ok(Some(notification)) => self.notification(notification, actor).await,
            // An unknown notification is ignored.
            Ok(None) => None,
            Err(error) => {
                tracing::warn!(%error, "invalid Property Inspector helper notification");
                Some(self.helper_gone())
            }
        }
    }

    async fn notification(
        &mut self,
        notification: HelperNotification,
        actor: &mut Actor,
    ) -> Option<Next> {
        match notification {
            HelperNotification::Ready => {
                self.ready(&actor.cache);
                None
            }
            HelperNotification::Loaded => {
                self.progress.loaded = true;
                self.registration(actor).await;
                self.push_status();
                None
            }
            HelperNotification::OpenUrl(params) => {
                if let Some(sender) = &self.sender {
                    if self.browser_calls.len() >= BROWSER_QUEUE {
                        tracing::debug!("Property Inspector browser request queue full");
                    } else {
                        match sender.open_url(params.url).await {
                            Ok(reply) => {
                                self.browser_calls.spawn(async move {
                                    if let Err(error) = reply.await {
                                        tracing::debug!(%error, "Property Inspector navigation was refused");
                                    }
                                });
                            }
                            Err(error) => {
                                tracing::debug!(%error, "Property Inspector navigation was refused");
                            }
                        }
                    }
                }
                None
            }
            HelperNotification::ContentHeight(params) => {
                if self.desktop_resize && matches!(self.window, Window::Open | Window::Opening(..))
                {
                    self.desired_height = Some(params.height);
                }
                None
            }
            HelperNotification::Blocked(params) => {
                self.set_blocked(params);
                self.push_status();
                None
            }
            HelperNotification::ThemeOutcome(params) => {
                // Accepted race: an outcome for the
                // previous skin that crosses an `inspector.chrome` on the
                // channel is cached under the new one. It only changes the
                // look (themed or not) for that plugin version and skin, for
                // this GUI session, and the next skin change re-checks it.
                if let Some(applied) = &self.applied {
                    actor.cache.record(&self.page, applied, params.outcome);
                }
                None
            }
            HelperNotification::LoadFailed(params) => {
                tracing::debug!(reason = %params.reason.as_str(), "Property Inspector page failed");
                self.fail(true)
            }
            HelperNotification::CloseRequested => Some(self.close(actor, true).await),
            HelperNotification::RetryRequested => {
                self.end_deck(true);
                Some(Next::Retry)
            }
        }
    }

    /// `inspector.ready`: send the first open with the cached page theme.
    fn ready(&mut self, cache: &FallbackCache) {
        if !matches!(self.window, Window::Waiting(_)) {
            tracing::debug!("repeated inspector.ready ignored");
            return;
        }
        let Window::Waiting(pending) = std::mem::replace(&mut self.window, Window::None) else {
            return;
        };
        self.open_page(*pending, cache, false);
    }

    fn open_page(&mut self, pending: Pending, cache: &FallbackCache, replace: bool) {
        let Pending {
            session,
            logical_size,
        } = pending;
        let params = OpenParams {
            session,
            logical_size,
            desktop_resize: self.desktop_resize,
            // clone: the session keeps its tokens for restyles and outcomes.
            tokens: self.tokens.clone(),
            page_theme: cache.page_theme(&self.page, self.tokens.as_ref()),
        };
        // clone: as above; these are what the helper now shows.
        self.applied.clone_from(&self.tokens);
        let (reply, receiver) = oneshot::channel();
        self.window = Window::Opening(receiver, replace);
        self.send(HelperCommand::Open(Box::new(params), reply, replace));
    }

    async fn finish_page(&mut self) -> bool {
        self.desired_height = None;
        let flushed = self.drain_page().await;
        self.end_deck(true);
        let closed = match self.closing.take() {
            Some(closing) => closing.await.unwrap_or(false),
            None => true,
        };
        self.progress = Progress::default();
        flushed && closed
    }

    async fn drain_page(&mut self) -> bool {
        let has_page = !matches!(self.window, Window::Waiting(_) | Window::None);
        let had_deck = self.sender.is_some();
        let flushed = if has_page {
            let (reply, drained) = oneshot::channel();
            self.send(HelperCommand::Drain(reply));
            drained.await.unwrap_or(false)
        } else {
            true
        };
        let mut old_loaded = self.progress.loaded;
        let mut terminal = false;
        if has_page {
            // The drain reply is ordered after old page notifications.
            while let Some(Some(event)) = self.events.recv().now_or_never() {
                match event {
                    PeerEvent::Closed(_) => terminal = true,
                    PeerEvent::Notification { method, params } => {
                        match HelperNotification::decode(&method, &params) {
                            Ok(Some(HelperNotification::Loaded)) => old_loaded = true,
                            Ok(Some(HelperNotification::CloseRequested)) => terminal = true,
                            Ok(Some(HelperNotification::Blocked(params))) => {
                                self.set_blocked(params);
                            }
                            _ => {}
                        }
                    }
                    PeerEvent::Request(_) => {}
                }
            }
        }
        if terminal {
            self.window = Window::None;
            return false;
        }
        // A page must load before it receives an SDK ticket and can write settings.
        flushed || !old_loaded || !had_deck
    }

    fn replace(
        &mut self,
        actor: &Actor,
        page: PageKey,
        pending: Pending,
        sender: InspectorSender,
        receiver: InspectorReceiver,
    ) {
        self.attempt = actor.attempt;
        self.desired_height = None;
        self.applied_height = None;
        self.page = page;
        self.progress = Progress::default();
        self.sender = Some(sender);
        self.receiver = Some(receiver);
        self.messages = 0;
        self.helper_blocked = 0;
        self.status = None;
        // clone: companion and actor each retain the latest skin.
        self.tokens.clone_from(&actor.tokens);
        match self.window {
            Window::Waiting(_) => self.window = Window::Waiting(Box::new(pending)),
            _ => self.open_page(pending, &actor.cache, true),
        }
    }

    /// The helper exited or broke its protocol: deckd is told (as a load
    /// failure) and no window is left.
    fn helper_gone(&mut self) -> Next {
        let startup_failed = matches!(self.window, Window::Waiting(_) | Window::Opening(_, false));
        self.window = Window::None;
        self.end_deck(true);
        Next::Unavailable(startup_failed.then(|| HELPER_START_FAILED.to_owned()))
    }

    fn set_blocked(&mut self, params: helper::BlockedParams) {
        self.helper_blocked = u32::try_from(params.count.get())
            .unwrap_or(MAX_BLOCKED)
            .min(MAX_BLOCKED);
    }

    // ---- deckd --------------------------------------------------------

    async fn deck_event(
        &mut self,
        event: Option<InspectorEvent>,
        actor: &mut Actor,
    ) -> Option<Next> {
        match event {
            Some(InspectorEvent::Progress(params)) => {
                self.messages = params.messages.get();
                self.progress.registered |= params.registered;
                self.registration(actor).await;
                self.push_status();
                None
            }
            Some(InspectorEvent::Closed(closed)) => match closed.reason {
                // deckd ended a failed registration: unavailable, no echo.
                InspectorClosedReason::RegistrationFailed => self.fail(false),
                InspectorClosedReason::PageDisconnected if !self.progress.loaded => {
                    self.fail(false)
                }
                InspectorClosedReason::ContextRetired
                | InspectorClosedReason::PageDisconnected
                | InspectorClosedReason::BacklogOverflow => Some(self.close(actor, false).await),
            },
            Some(InspectorEvent::Lost | InspectorEvent::Disconnected(_)) | None => {
                Some(self.close(actor, false).await)
            }
        }
    }

    async fn registration(&mut self, actor: &mut Actor) {
        let progress = &mut self.progress;
        if progress.loaded && progress.registered && !progress.announced {
            progress.announced = true;
            actor.publish(Event::Registered(self.attempt)).await;
        }
    }

    // ---- commands -----------------------------------------------------

    async fn command(&mut self, command: Option<Command>, actor: &mut Actor) -> Option<Next> {
        match command {
            Some(Command::Open(_)) => {
                tracing::debug!("a Property Inspector host exists; the open is ignored");
                None
            }
            Some(Command::Retarget(target)) => Some(Next::Retarget(target)),
            Some(Command::Close) => Some(self.close(actor, true).await),
            Some(Command::ConnectionLost) => Some(self.close(actor, false).await),
            Some(Command::Quit) | None => {
                // The helper is told, then `closed` is the close
                // path's last RPC (sent before the release joins the close task).
                self.send(HelperCommand::Close);
                self.end_deck(true);
                Some(Next::Quit)
            }
            Some(Command::Retry) => None,
            Some(Command::Place) => {
                if self.window_open() && self.placement_supported {
                    self.dock(actor).await;
                }
                None
            }
            Some(Command::Present) => {
                if self.window_open() {
                    self.send(HelperCommand::Focus);
                }
                None
            }
            Some(Command::Deadline(attempt)) => {
                let progress = self.progress;
                if attempt == self.attempt
                    && self.sender.is_some()
                    && !(progress.loaded && progress.registered)
                {
                    tracing::debug!("Property Inspector registration deadline expired");
                    return self.fail(true);
                }
                None
            }
            Some(Command::Restyle(tokens)) => {
                self.tokens = tokens.map(|tokens| *tokens);
                // clone: the actor and the session both keep the skin.
                actor.tokens.clone_from(&self.tokens);
                if self.window_open() {
                    self.restyle_helper(&actor.cache);
                }
                None
            }
        }
    }

    // ---- ends ---------------------------------------------------------

    /// A load or registration failure: deckd's session ends (told when
    /// `notify`); the helper window, if any, stays with the unavailable
    /// status, Retry and Close. No window → the editor area is unavailable.
    fn fail(&mut self, notify: bool) -> Option<Next> {
        self.end_deck(notify);
        if self.window_open() {
            self.push_status();
            None
        } else {
            Some(Next::Unavailable(None))
        }
    }

    /// Close both sides, giving a loaded page time to flush its pending
    /// settings before deckd ends the session.
    async fn close(&mut self, actor: &mut Actor, notify: bool) -> Next {
        actor.publish(Event::State(EditorHostState::Closed)).await;
        if notify && self.progress.loaded && self.sender.is_some() {
            let _ = self.drain_page().await;
        }
        self.send(HelperCommand::Close);
        self.end_deck(notify);
        Next::Closed
    }

    /// Ends deckd's session and optionally sends the explicit close RPC.
    fn end_deck(&mut self, notify: bool) {
        self.receiver = None;
        self.browser_calls.abort_all();
        if let Some(sender) = self.sender.take()
            && notify
        {
            let blocked = self.helper_blocked;
            self.closing = Some(tokio::spawn(async move {
                match sender.close(blocked).await {
                    Ok(_) => true,
                    // The socket close may already have retired the session
                    // and queued its disappear, before this request arrived.
                    Err(ClientError::Rpc(error)) if error.kind() == Kind::NotFound => true,
                    Err(error) => {
                        tracing::debug!(%error, "Property Inspector session not confirmed closed");
                        false
                    }
                }
            }));
        }
    }

    /// Sends the current skin to the open helper (`inspector.chrome`) and
    /// records it as applied.
    fn restyle_helper(&mut self, cache: &FallbackCache) {
        let params = ChromeParams {
            // clone: the session keeps its tokens.
            tokens: self.tokens.clone(),
            page_theme: cache.page_theme(&self.page, self.tokens.as_ref()),
        };
        // clone: as above; these are what the helper now shows.
        self.applied.clone_from(&self.tokens);
        self.send(HelperCommand::Chrome(Box::new(params)));
    }

    /// Pushes the complete status when it changed (the GUI owns
    /// it).
    fn push_status(&mut self) {
        if !self.window_open() {
            return;
        }
        let state = if self.sender.is_none() {
            StatusState::Unavailable
        } else if self.progress.loaded && self.progress.registered {
            StatusState::Connected
        } else {
            StatusState::Loading
        };
        let blocked = self.helper_blocked;
        let (Some(messages), Some(blocked)) = (
            Count::new(self.messages),
            BlockedCount::new(i64::from(blocked)),
        ) else {
            return;
        };
        let status = StatusParams {
            state,
            messages,
            blocked,
        };
        if self.status.as_ref() != Some(&status) {
            self.status = Some(status);
            self.status_tx.send_replace(Some(status));
            if self.status_queued.set()
                && let Some(helper) = &self.helper
                && helper.try_send(HelperCommand::Status).is_err()
            {
                // Full: the next change queues it again.
                self.status_queued.clear();
                tracing::warn!("Property Inspector helper queue full; status deferred");
            }
        }
    }

    /// Releases the helper: `inspector.close` was sent on every closing
    /// path; the channel is shut, which the helper takes as EOF, and the
    /// process is reaped.
    async fn release(&mut self) {
        self.end_deck(false);
        if let Some(mut closing) = self.closing.take()
            && tokio::time::timeout(RELEASE_WAIT, &mut closing)
                .await
                .is_err()
        {
            closing.abort();
        }
        self.helper = None;
        if let Some(mut worker) = self.worker.take()
            && tokio::time::timeout(RELEASE_WAIT, &mut worker)
                .await
                .is_err()
        {
            worker.abort();
        }
        if let Some(mut placement) = self.placement.take()
            && tokio::time::timeout(RELEASE_WAIT, &mut placement)
                .await
                .is_err()
        {
            placement.abort();
        }
        if let Some(process) = self.process.take() {
            finish_process(process).await;
        }
    }
}

async fn open_reply(window: &mut Window) -> Option<bool> {
    match window {
        Window::Opening(reply, _) => reply.await.ok(),
        Window::Waiting(_) | Window::Open | Window::None => std::future::pending().await,
    }
}

async fn deck_event(receiver: &mut Option<InspectorReceiver>) -> Option<InspectorEvent> {
    match receiver {
        Some(receiver) => receiver.recv().await,
        None => std::future::pending().await,
    }
}

/// One "status queued" flag shared by the session (which sets it when it
/// queues a [`HelperCommand::Status`]) and the helper worker (which clears
/// it when it takes the marker, before it reads the latest value). An
/// atomic flag, not a channel: it only bounds the queue to one marker.
#[derive(Clone, Debug, Default)]
struct StatusMarker(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl StatusMarker {
    /// Marks a marker queued; `true` when none was.
    fn set(&self) -> bool {
        !self.0.swap(true, std::sync::atomic::Ordering::SeqCst)
    }

    fn clear(&self) {
        self.0.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Runs helper requests in order; at a status marker, sends the latest
/// status. Ends (shutting the channel, which the helper reads as EOF) when
/// the session drops its sender.
fn helper_worker(
    peer: Peer,
    mut status: watch::Receiver<Option<StatusParams>>,
    queued: StatusMarker,
) -> (mpsc::Sender<HelperCommand>, JoinHandle<()>) {
    let (commands, mut receiver) = mpsc::channel(HELPER_QUEUE);
    let worker = tokio::spawn(async move {
        while let Some(command) = receiver.recv().await {
            let outcome = match command {
                HelperCommand::Status => {
                    // Cleared first: a change after this read queues a
                    // new marker.
                    queued.clear();
                    let latest = *status.borrow_and_update();
                    match latest {
                        Some(params) => peer
                            .call::<helper::Status>(&params)
                            .await
                            .map(|Empty {}| ()),
                        None => Ok(()),
                    }
                }
                HelperCommand::Open(params, reply, replace) => {
                    let accepted = if replace {
                        peer.call::<helper::Replace>(&params).await
                    } else {
                        peer.call::<helper::Open>(&params).await
                    };
                    // When the channel has closed, dropping the reply keeps
                    // this outcome equivalent to the peer's closed event.
                    if !matches!(
                        accepted,
                        Err(ClientError::DaemonUnavailable(
                            Reason::WentAway | Reason::InvalidReply
                        ))
                    ) {
                        let _ = reply.send(accepted.is_ok());
                    }
                    accepted.map(|Empty {}| ())
                }
                HelperCommand::Drain(reply) => {
                    let drained = peer
                        .call::<helper::Drain>(&myxstream_ipc::codec::NoParams {})
                        .await;
                    let _ = reply.send(drained.is_ok());
                    drained.map(|Empty {}| ())
                }
                HelperCommand::Chrome(params) => peer
                    .call::<helper::Chrome>(&params)
                    .await
                    .map(|Empty {}| ()),
                HelperCommand::Focus => peer
                    .call::<helper::Focus>(&FocusParams {
                        state: FocusState::In,
                    })
                    .await
                    .map(|Empty {}| ()),
                HelperCommand::Close => peer
                    .call::<helper::Close>(&myxstream_ipc::codec::NoParams {})
                    .await
                    .map(|Empty {}| ()),
            };
            if let Err(error) = outcome {
                tracing::debug!(%error, "Property Inspector helper request failed");
            }
        }
        peer.shutdown().await;
    });
    (commands, worker)
}
