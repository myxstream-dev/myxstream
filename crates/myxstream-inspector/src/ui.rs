//! The owned GTK event loop, native chrome and package page.

mod dialogs;
mod page;

use std::cell::Cell;
use std::os::fd::{AsFd as _, OwnedFd};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc as local_mpsc;
use std::time::Duration;

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use javascriptcore::ValueExt as _;
use myxstream_ipc::dto::inspector_channel::{
    ChromeParams, ContentHeight, InspectorTokens, OpenParams, PageTheme, StatusParams, StatusState,
    ThemeOutcome,
};
use myxstream_ipc::dto::plugin::inspector::PageUrl;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::platform::run_return::EventLoopExtRunReturn as _;
use tao::platform::unix::{EventLoopBuilderExtUnix as _, WindowExtUnix as _};
use tao::window::{Window, WindowBuilder};
use tokio::sync::{mpsc, oneshot, watch};
use webkit2gtk::{
    SecurityManagerExt as _, URISchemeRequest, URISchemeRequestExt as _, URISchemeResponse,
    URISchemeResponseExt as _, UserContentInjectedFrames, UserContentManagerExt as _,
    UserStyleLevel, UserStyleSheet, WebContext, WebContextExt as _, WebView, WebViewExt as _,
};

use self::dialogs::{Dialogs, LocalEvent, LocalSender, Shown};
use crate::chrome;
use crate::protocol::{self, Answer};
use crate::root::{self, RootRefusal};
use crate::shim;
use crate::theme;

/// The saturation point of the blocked count.
const MAX_BLOCKED: u32 = 1_000_000;
/// The fixed `inspector.loadFailed` reason.
pub const LOAD_FAILED_REASON: &str = "The inspector document could not be loaded.";
/// The program name GTK3 turns into the Wayland `app_id`, which the GUI's
/// placement seam matches.
pub const PROGRAM_NAME: &str = "myxstream-inspector";
/// Control notices from the window thread to the channel loop. They travel
/// on their own channel and are never dropped.
#[derive(Debug)]
pub enum Notice {
    /// GTK and the `WebKit` context are ready.
    Ready,
    /// The fail-secure start failed; the thread has ended.
    InitFailed,
    /// The main document loaded.
    Loaded,
    /// The main document failed to load (fixed reason text).
    LoadFailed(&'static str),
    /// Close or Escape (not consumed by `WebKit`), the window's own close, or
    /// the page closing its socket.
    CloseRequested,
    /// Retry in the unavailable chrome.
    RetryRequested,
    /// A themed page's outcome.
    ThemeOutcome(ThemeOutcome),
}

/// Content and viewport heights sampled together, in CSS pixels.
#[derive(Clone, Copy, Debug)]
pub struct PageMeasurement {
    content: i32,
    viewport: i32,
}

/// Suppress window-driven layout changes, allowing for rounding.
fn tracks_viewport(previous: PageMeasurement, current: PageMeasurement) -> bool {
    let viewport_delta = i64::from(current.viewport) - i64::from(previous.viewport);
    let content_delta = i64::from(current.content) - i64::from(previous.content);
    viewport_delta != 0 && content_delta != 0 && viewport_delta.abs_diff(content_delta) <= 1
}

/// Refresh the viewport when the last reported extent holds steady.
fn should_fit_page(last: &mut Option<PageMeasurement>, current: PageMeasurement) -> bool {
    let Some(previous) = last else { return true };
    if previous.content == current.content {
        previous.viewport = current.viewport;
    }
    !tracks_viewport(*previous, current)
}

fn admits_page_event(
    current: u64,
    incoming: u64,
    draining: bool,
    measure_drained_status: bool,
    event: &LoopEvent,
) -> bool {
    incoming == current
        && (!draining
            || matches!(event, LoopEvent::RetryRequested)
            || measure_drained_status && matches!(event, LoopEvent::MeasureStatus))
}

fn toolkit_needs_resize(
    height_changed: bool,
    desktop_resize: bool,
    actual: (i32, i32),
    requested: (i32, i32),
) -> bool {
    height_changed && !desktop_resize && actual != requested
}

/// Why an open was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OpenFailure {
    /// The inspector content root is not allowed.
    Root(RootRefusal),
    /// The window or page could not be created.
    Window,
}

/// Events the loop handles: commands from the channel loop and callbacks
/// from GTK and `WebKit`.
#[derive(Debug)]
pub enum LoopEvent {
    /// `inspector.open`, already admitted by the state machine.
    Open {
        /// The session and size.
        params: Box<OpenParams>,
        /// Keep the existing native window when loading another page.
        replace: bool,
        /// The outcome, answered once the window exists.
        reply: oneshot::Sender<Result<(), OpenFailure>>,
    },
    /// Finish the registered page's WebSocket sends.
    Drain(oneshot::Sender<bool>),
    /// `inspector.status`.
    Status(StatusParams),
    /// `inspector.chrome`.
    Chrome(Box<ChromeParams>),
    /// `inspector.focus {state: "in"}`.
    Present,
    /// `inspector.close`.
    Close,
    /// The channel closed: close everything and end the loop.
    Quit,
    /// A navigation for the platform opener.
    OpenUrl(PageUrl),
    /// The session document finished loading.
    DocumentLoaded,
    /// The fixed post-load check point of a themed document: the check
    /// belongs to one document or restyle.
    ThemeCheck(u64),
    /// The session document failed to load.
    DocumentFailed,
    /// Another document committed in the main frame (`page`).
    Escaped,
    /// One blocked request, navigation, popup or download.
    Blocked,
    /// Close from the chrome or an unconsumed key.
    CloseRequested,
    /// Retry from the chrome.
    RetryRequested,
    /// The readability script's answer for `document`.
    Readability { document: u64, readable: bool },
    /// A callback from a particular page, discarded after a switch.
    Page(u64, Box<LoopEvent>),
    /// An intrinsic document height, in CSS pixels.
    Measured(PageMeasurement, i32),
    /// Measure the intrinsic height of the visible status row.
    MeasureStatus,
    /// Thread-local events are waiting ([`dialogs::LocalSender`]).
    Local,
}

/// What the window thread needs.
#[derive(Debug)]
pub struct UiConfig {
    /// `D/plugins`.
    pub packages: PathBuf,
    /// Receives the loop's proxy once the event loop exists.
    pub started: oneshot::Sender<EventLoopProxy<LoopEvent>>,
    /// Control notices to the channel loop. Unbounded: each notice is one
    /// user action (Close, Retry, a key), one document load or the start
    /// outcome, and the channel loop drains it continuously.
    pub notices: mpsc::UnboundedSender<Notice>,
    /// Bounded browser-open requests from `WebKit`.
    pub urls: mpsc::Sender<PageUrl>,
    /// The latest blocked count.
    pub blocked: watch::Sender<u32>,
    /// The latest measured companion height.
    pub height: watch::Sender<Option<ContentHeight>>,
}

/// Runs the window thread until [`LoopEvent::Quit`] or a failed start.
pub fn run(config: UiConfig) {
    let UiConfig {
        packages,
        started,
        notices,
        urls,
        blocked,
        height,
    } = config;
    let config = LoopConfig {
        packages,
        notices,
        urls,
        blocked,
        height,
    };
    // Before GTK init, so GTK3 derives the app_id from it.
    glib::set_prgname(Some(PROGRAM_NAME));
    if gtk::init().is_err() {
        tracing::error!("GTK could not initialise");
        notify(&config.notices, Notice::InitFailed);
        return;
    }
    let mut builder = EventLoopBuilder::<LoopEvent>::with_user_event();
    // The loop runs on this named thread, not the process's main thread,
    // which belongs to the channel runtime.
    builder.with_any_thread(true);
    let mut event_loop = builder.build();
    let proxy = event_loop.create_proxy();
    // clone: the channel loop holds an independent proxy handle.
    if started.send(proxy.clone()).is_err() {
        return;
    }
    let chrome = chrome_provider();
    let mut state = UiLoop::new(config, proxy, chrome);
    notify(&state.config.notices, Notice::Ready);
    let _exit = event_loop.run_return(move |event, target, control_flow| {
        *control_flow = ControlFlow::Wait;
        if state.handle(event, target) {
            *control_flow = ControlFlow::Exit;
        }
    });
}

fn page_context() -> WebContext {
    let context = WebContext::new_ephemeral();
    // WebKit implements this API on Linux. Check the effective engine setting.
    #[cfg(target_os = "linux")]
    context.set_sandbox_enabled(true);
    if !context.is_sandbox_enabled() {
        tracing::debug!("WebKit web-process sandbox is unavailable");
    }
    context
}

/// Expose the scheme to Fetch without marking the origin as HTTPS-equivalent.
fn configure_context(context: &WebContext, proxy: &PageEvents) {
    if let Some(manager) = context.security_manager() {
        manager.register_uri_scheme_as_cors_enabled(protocol::SCHEME);
    }
    // clone: the download callback posts its own blocked events.
    let download_proxy = proxy.clone();
    context.connect_download_started(move |_, download| {
        webkit2gtk::DownloadExt::cancel(download);
        download_proxy.post(LoopEvent::Blocked);
    });
}

fn notify(notices: &mpsc::UnboundedSender<Notice>, notice: Notice) {
    if notices.send(notice).is_err() {
        tracing::debug!("inspector notice after the channel loop ended");
    }
}

fn request_close(notices: &mpsc::UnboundedSender<Notice>) {
    notify(notices, Notice::CloseRequested);
}

fn post(proxy: &EventLoopProxy<LoopEvent>, event: LoopEvent) {
    // A closed loop has nobody left to tell.
    let _posted = proxy.send_event(event);
}

#[derive(Clone, Debug)]
struct PageEvents {
    proxy: EventLoopProxy<LoopEvent>,
    generation: u64,
}

impl PageEvents {
    fn post(&self, event: LoopEvent) {
        post(
            &self.proxy,
            LoopEvent::Page(self.generation, Box::new(event)),
        );
    }
}

/// The one chrome style provider, installed for the screen once; each skin
/// replaces its content ([`apply_chrome`]).
fn chrome_provider() -> gtk::CssProvider {
    let provider = gtk::CssProvider::new();
    if let Some(screen) = gtk::gdk::Screen::default() {
        gtk::StyleContext::add_provider_for_screen(
            &screen,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
    provider
}

/// Restyles the native chrome from the GUI's skin values; without
/// them it keeps the GTK theme's colours and its
/// own spacing ([`theme::FALLBACK_CHROME_CSS`]).
fn apply_chrome(provider: &gtk::CssProvider, tokens: Option<&InspectorTokens>) {
    let css = tokens.map_or_else(|| theme::FALLBACK_CHROME_CSS.to_owned(), theme::chrome_css);
    if let Err(error) = provider.load_from_data(css.as_bytes()) {
        tracing::warn!(%error, "inspector chrome style not loaded");
    }
}

/// What the loop keeps of its configuration.
struct LoopConfig {
    packages: PathBuf,
    notices: mpsc::UnboundedSender<Notice>,
    urls: mpsc::Sender<PageUrl>,
    blocked: watch::Sender<u32>,
    height: watch::Sender<Option<ContentHeight>>,
}

/// The loop's state: the one owner of every GTK object.
struct UiLoop {
    config: LoopConfig,
    generation: u64,
    proxy: EventLoopProxy<LoopEvent>,
    local_events: local_mpsc::Receiver<LocalEvent>,
    session: Option<Session>,
    draining: bool,
    /// A failed retarget has selected the old window as its status surface.
    measure_drained_status: bool,
    blocked: u32,
    chrome: gtk::CssProvider,
}

impl UiLoop {
    fn new(config: LoopConfig, proxy: EventLoopProxy<LoopEvent>, chrome: gtk::CssProvider) -> Self {
        let (_, local_events) = local_mpsc::channel();
        Self {
            config,
            generation: 0,
            proxy,
            local_events,
            session: None,
            draining: false,
            measure_drained_status: false,
            blocked: 0,
            chrome,
        }
    }

    /// Handles one event; `true` ends the loop.
    fn handle(
        &mut self,
        event: Event<'_, LoopEvent>,
        target: &EventLoopWindowTarget<LoopEvent>,
    ) -> bool {
        let quit = match event {
            Event::UserEvent(event) => self.user_event(event, target),
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                // The window's own close (window manager): the GUI closes
                // both sides.
                request_close(&self.config.notices);
                false
            }
            _ => false,
        };
        while let Ok(event) = self.local_events.try_recv() {
            self.local_event(event);
        }
        quit
    }

    fn user_event(&mut self, event: LoopEvent, target: &EventLoopWindowTarget<LoopEvent>) -> bool {
        let event = match event {
            LoopEvent::Page(generation, event)
                if admits_page_event(
                    self.generation,
                    generation,
                    self.draining,
                    self.measure_drained_status,
                    &event,
                ) =>
            {
                *event
            }
            LoopEvent::Page(..) => return false,
            event => event,
        };
        match event {
            LoopEvent::Local => false,
            LoopEvent::Open {
                params,
                reply,
                replace,
            } => {
                let outcome = self.open(&params, target, replace);
                if let Err(failure) = outcome {
                    tracing::warn!(?failure, "inspector open refused");
                }
                // A channel loop that stopped waiting needs no answer.
                let _answered = reply.send(outcome);
                false
            }
            LoopEvent::Drain(reply) => {
                self.draining = true;
                self.measure_drained_status = false;
                if let Some(session) = self.session.as_mut() {
                    session.last_height = None;
                    session.last_page_measurement = None;
                }
                if let Some(session) = self.session.as_ref().filter(|session| session.loaded) {
                    session.view.call_async_javascript_function(
                        "const drain = window.__myxstreamDrainInspector; return drain ? await drain() : true;",
                        None,
                        None,
                        None,
                        None::<&gio::Cancellable>,
                        move |result| {
                            let drained =
                                result.is_ok_and(|value| value.is_boolean() && value.to_boolean());
                            let _answered = reply.send(drained);
                        },
                    );
                } else {
                    let _answered = reply.send(true);
                }
                false
            }
            LoopEvent::Status(status) => {
                self.measure_drained_status = status.state == StatusState::Unavailable;
                if let Some(session) = self.session.as_mut() {
                    session.status(status);
                }
                false
            }
            LoopEvent::Chrome(params) => {
                apply_chrome(&self.chrome, params.tokens.as_ref());
                if let Some(session) = self.session.as_mut() {
                    session.restyle(params.tokens.as_ref(), params.page_theme);
                }
                false
            }
            LoopEvent::Present => {
                if let Some(session) = &self.session {
                    session.window.set_focus();
                }
                false
            }
            LoopEvent::Close => {
                self.session = None;
                false
            }
            LoopEvent::Quit => {
                self.session = None;
                true
            }
            page_event => {
                self.page_event(page_event);
                false
            }
        }
    }

    fn page_event(&mut self, event: LoopEvent) {
        match event {
            LoopEvent::Measured(measurement, inset) => {
                if let Some(session) = self
                    .session
                    .as_mut()
                    .filter(|session| session.view.is_visible())
                {
                    if session.close.margin_start() != inset {
                        session.close.set_margin_start(inset);
                    }
                    if should_fit_page(&mut session.last_page_measurement, measurement)
                        && session.request_height(measurement.content, &self.config.height)
                    {
                        session.last_page_measurement = Some(measurement);
                    }
                }
            }
            LoopEvent::MeasureStatus => {
                if let Some(session) = self
                    .session
                    .as_mut()
                    .filter(|session| session.status_row.is_visible())
                {
                    let (_, height) = session.status_row.preferred_height();
                    session.request_height(height, &self.config.height);
                }
            }
            LoopEvent::OpenUrl(url) => {
                if self.session.is_some() && self.config.urls.try_send(url).is_err() {
                    self.count_blocked();
                }
            }
            LoopEvent::DocumentLoaded => {
                self.document_loaded();
            }
            LoopEvent::ThemeCheck(document) => {
                if let Some(session) = self.session.as_ref() {
                    session.theme_check(document);
                }
            }
            LoopEvent::Readability { document, readable } => {
                if let Some(session) = self.session.as_mut()
                    && let Some(outcome) = session.readability(document, readable)
                {
                    notify(&self.config.notices, Notice::ThemeOutcome(outcome));
                }
            }
            LoopEvent::DocumentFailed => {
                self.document_failed();
            }
            LoopEvent::Escaped => {
                self.escaped();
            }
            LoopEvent::Blocked => {
                self.count_blocked();
            }
            LoopEvent::CloseRequested => {
                request_close(&self.config.notices);
            }
            LoopEvent::RetryRequested => {
                notify(&self.config.notices, Notice::RetryRequested);
            }
            _ => {}
        }
    }

    /// Dialog requests and responses (`dialogs`). Without a session a
    /// request is dismissed at once.
    fn local_event(&mut self, event: LocalEvent) {
        let session = self.session.as_mut().filter(|_| !self.draining);
        let shown = match (session, event) {
            (Some(session), LocalEvent::Script(request)) => {
                session.dialogs.script(request, &session.local)
            }
            (Some(session), LocalEvent::FileChooser(request)) => {
                session.dialogs.file(request, &session.local)
            }
            (Some(session), LocalEvent::ColourChooser(request)) => {
                session.dialogs.colour(request, &session.local)
            }
            (Some(session), LocalEvent::Response { id, response }) => {
                session.dialogs.respond(id, response);
                Shown::Shown
            }
            (None, LocalEvent::Script(request)) => {
                dialogs::dismiss_script(&request);
                Shown::Shown
            }
            (None, LocalEvent::FileChooser(request)) => {
                webkit2gtk::FileChooserRequestExt::cancel(&request);
                Shown::Shown
            }
            (None, LocalEvent::ColourChooser(request)) => {
                webkit2gtk::ColorChooserRequestExt::cancel(&request);
                Shown::Shown
            }
            (None, LocalEvent::Response { .. }) => Shown::Shown,
        };
        if shown == Shown::Dismissed {
            self.count_blocked();
        }
    }

    /// Report a refusal in the helper's cumulative blocked count.
    fn count_blocked(&mut self) {
        self.blocked = self.blocked.saturating_add(1).min(MAX_BLOCKED);
        self.config.blocked.send_replace(self.blocked);
    }

    /// Reports a load failure once, even if `WebKit` finishes the load later.
    fn document_failed(&mut self) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        if session.failed {
            return;
        }
        session.failed = true;
        notify(&self.config.notices, Notice::LoadFailed(LOAD_FAILED_REASON));
    }

    /// Another document committed in the main frame: it never holds the
    /// channel (the user scripts' allow-list), and the session fails
    /// closed. The web process ends; the GUI sees the document as failed
    /// and offers Retry.
    fn escaped(&mut self) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        tracing::warn!("the inspector page left its document");
        session.view.terminate_web_process();
        session.view.set_visible(false);
        if !session.failed {
            session.failed = true;
            notify(&self.config.notices, Notice::LoadFailed(LOAD_FAILED_REASON));
        }
    }

    fn document_loaded(&mut self) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        if session.failed {
            return;
        }
        if !session.loaded {
            session.loaded = true;
            session.status_row.hide();
            session.view.show();
        }
        notify(&self.config.notices, Notice::Loaded);
        let document = session.look.loaded();
        session.run_script(&session.register);
        if session.look.themed() {
            schedule_theme_check(&session.events, document);
        }
    }

    /// Validates the root and builds the window and page (both
    /// complete before the `{}` reply).
    fn open(
        &mut self,
        params: &OpenParams,
        target: &EventLoopWindowTarget<LoopEvent>,
        replace: bool,
    ) -> Result<(), OpenFailure> {
        if self.session.is_some() != replace {
            return Err(OpenFailure::Window);
        }
        let fields = params.session.get();
        let root = root::admit(
            Path::new(fields.content_root.as_str()),
            &self.config.packages,
            fields.package_id.as_str(),
        )
        .map_err(OpenFailure::Root)?;
        let register = shim::register_call(&fields.registration, &fields.info, &fields.action_info)
            .map_err(|_| OpenFailure::Window)?;
        let context = page_context();
        self.generation = self.generation.wrapping_add(1);
        let events = PageEvents {
            // clone: callbacks own the proxy for this page.
            proxy: self.proxy.clone(),
            generation: self.generation,
        };
        configure_context(&context, &events);
        // clone: the scheme handler owns the event route for this page.
        register_scheme(&context, root, events.clone());
        let size = LogicalSize::new(
            i32::try_from(params.logical_size.width.get()).unwrap_or(440),
            i32::try_from(params.logical_size.height.get()).unwrap_or(160),
        );
        let window = if let Some(previous) = self.session.take() {
            // clone: keep the native window alive while dismantling the page.
            let window = Rc::clone(&previous.window);
            drop(previous);
            window
        } else {
            let window = WindowBuilder::new()
                .with_title(chrome::window_title(fields.action_name.as_str()))
                .with_inner_size(size)
                .with_decorations(false)
                .with_visible(false)
                .build(target)
                .map_err(|error| {
                    tracing::error!(%error, "inspector window not created");
                    OpenFailure::Window
                })?;
            window.gtk_window().set_focus_on_map(false);
            let vbox = window.default_vbox().ok_or(OpenFailure::Window)?;
            vbox.style_context().add_class("myxstream-window");
            // A window built hidden leaves its container hidden; showing
            // the window alone would map an empty surface.
            vbox.show();
            // clone: the native window's Escape binding lasts for all its pages.
            let key_proxy = self.proxy.clone();
            // Bound after the window's own key handling: the focused page
            // sees the key first, and the binding also holds when focus is
            // on the window with no widget focused (the window maps without
            // focus).
            window
                .gtk_window()
                .connect_local("key-press-event", true, move |values| {
                    let close = values
                        .get(1)
                        .and_then(|value| value.get::<gtk::gdk::Event>().ok())
                        .and_then(|event| event.downcast::<gtk::gdk::EventKey>().ok())
                        .and_then(|event| event.keyval().name())
                        .is_some_and(|name| chrome::is_close_key(name.as_str()));
                    if close {
                        post(&key_proxy, LoopEvent::CloseRequested);
                    }
                    Some(close.to_value())
                });
            Rc::new(window)
        };
        apply_chrome(&self.chrome, params.tokens.as_ref());
        window.set_title(&chrome::window_title(fields.action_name.as_str()));
        let (local, local_events) = local_mpsc::channel();
        self.local_events = local_events;
        let session = Session::build(
            window,
            &context,
            events,
            // clone: the new page's dialogues wake the loop through their own proxy.
            LocalSender::new(local, self.proxy.clone()),
            &self.config.notices,
            &SessionText {
                package_name: fields.package_name.as_str(),
                action_name: fields.action_name.as_str(),
                inspector_path: fields.inspector_path.as_str(),
                sdk_port: u16::try_from(fields.registration.port.get())
                    .map_err(|_| OpenFailure::Window)?,
            },
            register,
            params.tokens.as_ref(),
            params.page_theme,
            size,
            params.desktop_resize,
        )?;
        if !replace {
            show_settings_window(session.window.gtk_window(), size, params.desktop_resize);
        }
        self.draining = false;
        if replace {
            self.blocked = 0;
            self.config.blocked.send_replace(0);
        }
        self.session = Some(session);
        Ok(())
    }
}

/// The page's user stylesheet for `tokens` (user origin,
/// every frame).
fn page_style_sheet(tokens: &InspectorTokens) -> UserStyleSheet {
    UserStyleSheet::new(
        &theme::page_css(tokens),
        UserContentInjectedFrames::AllFrames,
        UserStyleLevel::User,
        &[],
        &[],
    )
}

/// Posts the check point of `document` after [`theme::CHECK_DELAY`].
fn schedule_theme_check(events: &PageEvents, document: u64) {
    let events = events.clone(); // clone: the timer owns the page event route.
    let _check = glib::timeout_add_local_once(theme::CHECK_DELAY, move || {
        events.post(LoopEvent::ThemeCheck(document));
    });
}

/// Whether the page carries the user stylesheet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Styling {
    /// Themed; `reported` once the current document's outcome was sent.
    Themed { reported: bool },
    /// The plugin's own styling.
    Plain,
}

/// The page's theming state. Pure bookkeeping; the
/// `WebKit` calls are [`Session`]'s.
#[derive(Debug)]
struct PageLook {
    styling: Styling,
    /// The current document or restyle; older checks are stale.
    document: u64,
}

impl PageLook {
    const fn new(themed: bool) -> Self {
        Self {
            styling: Self::styling(themed),
            document: 0,
        }
    }

    const fn styling(themed: bool) -> Styling {
        if themed {
            Styling::Themed { reported: false }
        } else {
            Styling::Plain
        }
    }

    const fn themed(&self) -> bool {
        matches!(self.styling, Styling::Themed { .. })
    }

    /// A document finished loading; returns its number.
    const fn loaded(&mut self) -> u64 {
        self.styling = Self::styling(self.themed());
        self.document = self.document.wrapping_add(1);
        self.document
    }

    /// A new stylesheet (or none) on the live document; returns the
    /// check's number.
    const fn restyled(&mut self, themed: bool) -> u64 {
        self.styling = Self::styling(themed);
        self.document = self.document.wrapping_add(1);
        self.document
    }

    const fn reported(&mut self) {
        if self.themed() {
            self.styling = Styling::Themed { reported: true };
        }
    }

    /// Whether a check or answer for `document` still matters.
    const fn pending(&self, document: u64) -> bool {
        matches!(self.styling, Styling::Themed { reported: false }) && document == self.document
    }
}

/// Registers `myx-pi:` on the context, resolving beneath the held root.
/// Responses declare a UTF-8 charset for text and `nosniff` (S9).
fn register_scheme(context: &WebContext, root: OwnedFd, proxy: PageEvents) {
    context.register_uri_scheme(protocol::SCHEME, move |request: &URISchemeRequest| {
        let uri = request.uri().map(|uri| uri.to_string()).unwrap_or_default();
        match protocol::answer(root.as_fd(), &uri) {
            Answer::Serve(served) => {
                let length = i64::try_from(served.body.len()).unwrap_or(i64::MAX);
                let stream =
                    gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(served.body));
                let response = URISchemeResponse::new(&stream, length);
                response.set_status(200, None);
                let content_type = protocol::response_content_type(served.content_type);
                response.set_content_type(&content_type);
                // S9: no MIME sniffing. The header set repeats the content
                // type, so the response's type never depends on which of
                // the two WebKit reads.
                let headers = soup::MessageHeaders::new(soup::MessageHeadersType::Response);
                headers.append("Content-Type", &content_type);
                headers.append("X-Content-Type-Options", "nosniff");
                response.set_http_headers(headers);
                request.finish_with_response(&response);
            }
            Answer::Refuse => {
                tracing::debug!("inspector request refused");
                proxy.post(LoopEvent::Blocked);
                let mut error = glib::Error::new(gio::IOErrorEnum::NotFound, "not found");
                request.finish_error(&mut error);
            }
        }
    });
}

/// The text one session shows.
struct SessionText<'a> {
    package_name: &'a str,
    action_name: &'a str,
    inspector_path: &'a str,
    sdk_port: u16,
}

/// One open window: the chrome, the page and its dialogs.
struct Session {
    // Dropped first: open dialogues are completed before the window goes.
    dialogs: Dialogs,
    window: Rc<Window>,
    panel: gtk::Box,
    header: gtk::Box,
    local: LocalSender,
    events: PageEvents,
    size: LogicalSize<i32>,
    measurement: Option<glib::SourceId>,
    desktop_resize: bool,
    loaded: bool,
    last_height: Option<ContentHeight>,
    last_page_measurement: Option<PageMeasurement>,
    view: WebView,
    status: gtk::Label,
    retry: gtk::Button,
    close: gtk::Button,
    status_row: gtk::Box,
    register: String,
    /// The page's theming state.
    look: PageLook,
    /// The document has failed. Suppress subsequent load notifications.
    failed: bool,
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(measurement) = self.measurement.take() {
            measurement.remove();
        }
        self.view.stop_loading();
        if let Some(vbox) = self.window.default_vbox() {
            vbox.remove(&self.panel);
        }
    }
}

fn starting_size(requested: LogicalSize<i32>, work_area: &gtk::gdk::Rectangle) -> LogicalSize<i32> {
    LogicalSize::new(
        requested.width.min(work_area.width().max(1)),
        requested.height.min(work_area.height().max(1)),
    )
}

fn content_size(
    baseline: LogicalSize<i32>,
    content: i32,
    strip: i32,
    close: i32,
    work_area: &gtk::gdk::Rectangle,
) -> LogicalSize<i32> {
    starting_size(
        LogicalSize::new(
            baseline.width,
            baseline
                .height
                .max(content.saturating_add(strip).saturating_add(close)),
        ),
        work_area,
    )
}

fn fit_and_report(
    baseline: LogicalSize<i32>,
    (page, strip, close): (i32, i32, i32),
    work_area: &gtk::gdk::Rectangle,
    last: &mut Option<ContentHeight>,
    notices: &watch::Sender<Option<ContentHeight>>,
) -> (LogicalSize<i32>, bool) {
    let size = content_size(baseline, page, strip, close, work_area);
    (size, report_height(last, size, notices))
}

/// Publish a new measurement once, irrespective of the window's actual size.
fn report_height(
    last: &mut Option<ContentHeight>,
    size: LogicalSize<i32>,
    notices: &watch::Sender<Option<ContentHeight>>,
) -> bool {
    let height = ContentHeight::new(i64::from(size.height));
    if height.is_none() || *last == height {
        return false;
    }
    *last = height;
    notices.send_replace(height);
    true
}

fn show_settings_window(
    window: &gtk::ApplicationWindow,
    requested: LogicalSize<i32>,
    desktop_resize: bool,
) {
    let display = gtk::prelude::WidgetExt::display(window);
    // With one output the work area is known before the first frame.
    if display.n_monitors() == 1
        && let Some(monitor) = display.monitor(0)
    {
        let size = starting_size(requested, &monitor.workarea());
        window.set_default_size(size.width, size.height);
    } else if !desktop_resize {
        // With several outputs, use the one the compositor selects. Apply
        // the cap once, leaving subsequent resize requests to the user.
        let pending = Cell::new(Some(requested));
        window.connect_configure_event(move |window, _| {
            if let Some(request) = pending.get()
                && let Some(surface) = window.window()
                && let Some(monitor) = display.monitor_at_window(&surface)
            {
                pending.set(None);
                let size = starting_size(request, &monitor.workarea());
                if size != request {
                    window.resize(size.width, size.height);
                }
            }
            false
        });
    }
    window.show();
}

impl Session {
    #[expect(
        clippy::too_many_arguments,
        reason = "construction keeps GTK owners and the typed open fields explicit"
    )]
    fn build(
        window: Rc<Window>,
        context: &WebContext,
        events: PageEvents,
        local: LocalSender,
        notices: &mpsc::UnboundedSender<Notice>,
        text: &SessionText<'_>,
        register: String,
        tokens: Option<&InspectorTokens>,
        page_theme: PageTheme,
        size: LogicalSize<i32>,
        desktop_resize: bool,
    ) -> Result<Self, OpenFailure> {
        let vbox = window.default_vbox().ok_or(OpenFailure::Window)?;
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
        panel.style_context().add_class("myxstream-content");

        // The companion strip names the plugin and action.
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        header.style_context().add_class("myxstream-chrome");
        let badge = label(text.package_name);
        badge.style_context().add_class("myxstream-badge");
        let action = label(text.action_name);
        action.style_context().add_class("myxstream-action");
        header.pack_start(&badge, false, false, 0);
        header.pack_start(&action, true, true, 0);

        // No or foreign tokens, the plugin's styling.
        let page_theme_css = tokens
            .filter(|tokens| page_theme == PageTheme::Themed && theme::template_matches(tokens))
            .map(theme::page_css);
        let themed = page_theme_css.is_some();
        let view = page::page_view(
            context,
            &events,
            &local,
            text.inspector_path,
            page_theme_css.as_deref(),
            text.sdk_port,
        );
        set_page_background(&view, &panel, tokens);
        // clone: the dialogues are parented on the inspector window.
        let dialogs = Dialogs::new(window.gtk_window().clone(), text.package_name);

        // Status strip: connection state; Retry only when unavailable.
        let status_row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        status_row.style_context().add_class("myxstream-chrome");
        let status = label(chrome::LOADING_TEXT);
        let retry = gtk::Button::with_label(chrome::RETRY_LABEL);
        retry.set_no_show_all(true);
        // clone: the Retry button posts to this page's event route.
        let retry_events = events.clone();
        retry.connect_clicked(move |_| retry_events.post(LoopEvent::RetryRequested));
        status_row.pack_start(&status, true, true, 0);
        status_row.pack_end(&retry, false, false, 0);

        status_row.set_no_show_all(true);
        // The page and Close share a column. Give the WebView the remaining
        // height so its own scroll area leaves Close reachable at the cap.
        let close = gtk::Button::with_label(chrome::CLOSE_LABEL);
        close.style_context().add_class("myxstream-close");
        close.set_halign(gtk::Align::Start);
        // clone: native Close keeps its own notice route until its session ends.
        let close_notices = notices.clone();
        close.connect_clicked(move |_| request_close(&close_notices));

        panel.pack_start(&header, false, false, 0);
        panel.pack_start(&view, true, true, 0);
        panel.pack_start(&status_row, true, true, 0);
        panel.pack_start(&close, false, false, 0);
        vbox.pack_start(&panel, true, true, 0);
        panel.show_all();
        status.show();
        view.hide();
        status_row.show_all();
        status_row.show();
        view.load_uri(&protocol::session_url(text.inspector_path));
        let measurement = measure_content(&view, &events);
        Ok(Self {
            dialogs,
            window,
            panel,
            header,
            local,
            events,
            size,
            measurement: Some(measurement),
            desktop_resize,
            loaded: false,
            last_height: None,
            last_page_measurement: None,
            view,
            status,
            retry,
            close,
            status_row,
            register,
            look: PageLook::new(themed),
            failed: false,
        })
    }

    fn run_script(&self, script: &str) {
        // Evaluate in the page's own world without a source URL.
        self.view
            .evaluate_javascript(script, None, None, None::<&gio::Cancellable>, |result| {
                if result.is_err() {
                    tracing::debug!("inspector script did not complete");
                }
            });
    }

    /// A new skin on the live page (`inspector.chrome`): the stylesheet
    /// is added, replaced or removed, never by a reload. A themed page is
    /// checked for readability again.
    fn restyle(&mut self, tokens: Option<&InspectorTokens>, page_theme: PageTheme) {
        set_page_background(&self.view, &self.panel, tokens);
        let Some(content) = self.view.user_content_manager() else {
            return;
        };
        content.remove_all_style_sheets();
        let themed = tokens
            .filter(|tokens| page_theme == PageTheme::Themed && theme::template_matches(tokens));
        let document = self.look.restyled(themed.is_some());
        if let Some(tokens) = themed {
            content.add_style_sheet(&page_style_sheet(tokens));
            schedule_theme_check(&self.events, document);
        }
    }

    /// Tests readability on the live document so styling cannot spend its ticket.
    fn theme_check(&self, document: u64) {
        if self.failed || !self.look.pending(document) {
            return;
        }
        let events = self.events.clone(); // clone: the script callback owns its page route.
        self.view.evaluate_javascript(
            theme::READABILITY_SCRIPT,
            None,
            None,
            None::<&gio::Cancellable>,
            move |result| {
                let readable = result.is_ok_and(|value| value.is_boolean() && value.to_boolean());
                events.post(LoopEvent::Readability { document, readable });
            },
        );
    }

    /// The readability script's answer: an unreadable page loses the
    /// stylesheet live.
    fn readability(&mut self, document: u64, readable: bool) -> Option<ThemeOutcome> {
        if self.failed || !self.look.pending(document) {
            return None;
        }
        if readable {
            self.look.reported();
            return Some(ThemeOutcome::Themed);
        }
        if let Some(content) = self.view.user_content_manager() {
            content.remove_all_style_sheets();
        }
        self.look.styling = Styling::Plain;
        Some(ThemeOutcome::Unreadable)
    }

    fn request_height(
        &mut self,
        height: i32,
        notices: &watch::Sender<Option<ContentHeight>>,
    ) -> bool {
        let window = self.window.gtk_window();
        let display = gtk::prelude::WidgetExt::display(window);
        let monitor = window
            .window()
            .and_then(|surface| display.monitor_at_window(&surface));
        let Some(monitor) = monitor else { return false };
        let (_, strip) = self.header.preferred_height();
        let (_, close) = self.close.preferred_height();
        let (size, changed) = fit_and_report(
            self.size,
            (height, strip, close),
            &monitor.workarea(),
            &mut self.last_height,
            notices,
        );
        if toolkit_needs_resize(
            changed,
            self.desktop_resize,
            window.size(),
            (size.width, size.height),
        ) {
            window.resize(size.width, size.height);
        }
        changed
    }

    fn status(&mut self, status: StatusParams) {
        let messages = status.messages.get();
        let blocked = u64::try_from(status.blocked.get()).unwrap_or(0);
        self.status
            .set_text(&chrome::status_text(status.state, messages, blocked));
        self.retry.set_visible(chrome::shows_retry(status.state));
        let show_page = self.loaded && status.state != StatusState::Unavailable;
        if !show_page {
            self.last_page_measurement = None;
        }
        self.status_row.set_visible(!show_page);
        self.view.set_visible(show_page);
    }
}

fn set_page_background(view: &WebView, panel: &gtk::Box, tokens: Option<&InspectorTokens>) {
    let colour = tokens
        .and_then(|tokens| gtk::gdk::RGBA::parse(&theme::colour(tokens.surface)).ok())
        .or_else(|| panel.style_context().lookup_color("theme_bg_color"));
    if let Some(colour) = colour {
        view.set_background_color(&colour);
    }
}

/// Measure laid-out content independently of the viewport floor imposed by scrollHeight.
const CONTENT_HEIGHT: &str = include_str!("ui/content_height.js");

fn measure_content(view: &WebView, events: &PageEvents) -> glib::SourceId {
    let view = view.downgrade();
    // clone: the timer owns its page event route.
    let events = events.clone();
    let pending = Rc::new(Cell::new(false));
    glib::timeout_add_local(Duration::from_millis(200), move || {
        let Some(view) = view.upgrade() else {
            return glib::ControlFlow::Break;
        };
        if !view.is_visible() {
            events.post(LoopEvent::MeasureStatus);
        } else if !pending.replace(true) {
            // clone: the WebKit reply releases the timer's single-flight guard.
            let pending = Rc::clone(&pending);
            // clone: the WebKit reply belongs to the page that scheduled it.
            let events = events.clone();
            view.evaluate_javascript(
                CONTENT_HEIGHT,
                Some("myxstream-layout"),
                None,
                None::<&gio::Cancellable>,
                move |result| {
                    pending.set(false);
                    if let Ok(value) = result
                        && value.is_array()
                        && let Some(content) = value
                            .object_get_property_at_index(0)
                            .filter(javascriptcore::ValueExt::is_number)
                        && let Some(viewport) = value
                            .object_get_property_at_index(1)
                            .filter(javascriptcore::ValueExt::is_number)
                    {
                        let inset = value
                            .object_get_property_at_index(2)
                            .filter(javascriptcore::ValueExt::is_number)
                            .map_or(0, |inset| inset.to_int32().max(0));
                        events.post(LoopEvent::Measured(
                            PageMeasurement {
                                content: content.to_int32().max(0),
                                viewport: viewport.to_int32().max(0),
                            },
                            inset,
                        ));
                    }
                },
            );
        }
        glib::ControlFlow::Continue
    })
}

fn label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label
}

#[cfg(test)]
mod display_tests;

#[cfg(test)]
mod page_look_tests;
