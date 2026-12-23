//! Application construction, shared state and screen contexts.

use super::{
    App, Arc, AudioLinkState, BTreeSet, Boot, BundledIcons, Clock, DEFAULT_SIZE, DeckLinkState,
    DeckTheme, DeskFocus, DeviceId, DragHost, EditorHostState, EditorSlot, EntryId, FocusModel,
    FooterState, Instant, Layout, Lifecycle, Logo, Message, Motion, OverlayEntry, OverlayOwners,
    OverlayStack, Prefs, RootCtx, ScreenDefaultActions, ScreenKey, ScreenShortcutState, Screens,
    ShortcutContext, ShortcutTable, Size, Skin, SkinSubscription, TITLE, Task, Theme, Toasts,
    Tokens, VecDeque, Workspace, a11y, inspector, keyboard, scope_stream, scratch,
};
#[cfg(any(test, feature = "test-support"))]
use super::{Element, KeyRoute, LiveAction, SettingsSlot, ShellSlot, ViewCtx, ViewProbe};

impl App {
    /// Reinitialises the registered control editor in a headless harness.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn register_editor_for_test(&mut self) {
        self.screens.editor = EditorSlot::Registered(Box::default());
        self.control_editor_owned = false;
    }

    /// Hosts editor harnesses in the same Control workspace as product.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn select_control_for_test(&mut self) {
        self.workspace = Workspace::Control;
    }

    /// The registered control editor, when a headless test opted in.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn editor_for_test(&self) -> Option<&crate::screens::control_editor::State> {
        match &self.screens.editor {
            EditorSlot::Registered(editor) => Some(editor),
            EditorSlot::Unregistered => None,
        }
    }

    /// The registered control editor, when a headless test opted in.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn editor_for_test_mut(
        &mut self,
    ) -> Option<&mut crate::screens::control_editor::State> {
        match &mut self.screens.editor {
            EditorSlot::Registered(editor) => Some(editor),
            EditorSlot::Unregistered => None,
        }
    }

    /// The initial state: Audio workspace, default size, the
    /// theme already applied.
    pub fn new(boot: Boot) -> (Self, Task<Message>) {
        let screens = Screens {
            editor: EditorSlot::Registered(Box::default()),
            ..Screens::default()
        };
        let inspector_spec = inspector::Spec {
            endpoint: boot.links.deck_endpoint(),
            // clone: the inspector actor owns its handle on each seam.
            launcher: Arc::clone(&boot.platform.inspector),
            // clone: as above.
            placement: Arc::clone(&boot.platform.placement),
        };
        let deck_art = Arc::new(boot.skin.as_ref().map_or_else(
            || DeckTheme::from_snapshot(&boot.platform.skin.read()),
            SkinSubscription::deck_theme,
        ));
        let skin = (boot.platform.build_skin)(
            boot.tokens,
            boot.prefs.settings().reduced_motion,
            deck_art.keys,
        );
        let app = Self {
            workspace: Workspace::Audio,
            layout: Layout::for_size(DEFAULT_SIZE),
            window: None,
            window_size: DEFAULT_SIZE,
            scale_factor: 1.0,
            skin,
            logo: boot.logo,
            deck_art,
            focus: FocusModel::default(),
            modifiers: keyboard::Modifiers::default(),
            text_input_focused: false,
            overlays: OverlayStack::default(),
            file_dialogs_open: 0,
            shortcuts: ShortcutTable,
            pending_keys: VecDeque::new(),
            key_check_in_flight: None,
            key_check_generation: 0,
            toasts: Toasts::default(),
            audio_connected: false,
            audio: AudioLinkState::default(),
            deck: DeckLinkState::default(),
            inspector_spec,
            inspector: None,
            inspector_context: super::InspectorContext::OtherDesk,
            inspector_state: EditorHostState::Closed,
            inspector_refusal: None,
            #[cfg(any(test, feature = "test-support"))]
            inspector_requests: Vec::new(),
            drag: DragHost::default(),
            drag_icons: BundledIcons::default(),
            prefs: boot.prefs,
            platform: boot.platform,
            links: boot.links,
            roots: boot.roots,
            skin_follow: boot.skin,
            clipboard_has_image: false,
            placement_tracking: false,
            deadlines: Vec::new(),
            virtual_surface_polls: BTreeSet::new(),
            scope_stream: scope_stream::ScopeStream::default(),
            window_hidden: false,
            clock: boot.clock,
            lifecycle: Lifecycle::Running,
            screens,
            control_editor_owned: false,
            editor_notice: None,
            screen_shortcuts: ScreenShortcutState::default(),
            default_actions: ScreenDefaultActions::default(),
            footer: FooterState::default(),
            desk_focus: DeskFocus::default(),
            overlay_desk: None,
            a11y: a11y::Adapter::default(),
            #[cfg(feature = "instrument")]
            instrument: boot.instrument,
            #[cfg(any(test, feature = "test-support"))]
            probe: ViewProbe::default(),
            #[cfg(any(test, feature = "test-support"))]
            control_probe: None,
            #[cfg(any(test, feature = "test-support"))]
            fired: Vec::new(),
            #[cfg(any(test, feature = "test-support"))]
            routed: Vec::new(),
            #[cfg(any(test, feature = "test-support"))]
            probe_inputs: Vec::new(),
        };
        let sweep = app.sweep_scratch();
        (app, sweep)
    }

    /// At start, remove the scratch directories of GUI
    /// processes that are gone.
    pub(super) fn sweep_scratch(&self) -> Task<Message> {
        let Some(roots) = self.roots.as_ref() else {
            return Task::none();
        };
        let roots = Arc::clone(roots); // clone: the sweep owns a handle.
        Task::future(async move {
            match scratch::sweep_stale(&roots, std::process::id()).await {
                Ok(0) => {}
                Ok(removed) => tracing::debug!(removed, "stale scratch directories removed"),
                Err(error) => tracing::debug!(%error, "stale scratch directories not swept"),
            }
        })
        .discard()
    }

    /// `Program::title`.
    #[must_use]
    pub fn title(&self) -> String {
        TITLE.to_owned()
    }

    /// `Program::theme`: the token-derived iced theme.
    #[must_use]
    pub fn theme(&self) -> Theme {
        // clone: iced takes the theme by value each frame; it shares its palette.
        self.skin.theme().clone()
    }

    /// The renderer clears the alpha-channel window transparently; the
    /// root and its regions paint the ground tiers themselves.
    #[must_use]
    pub fn style(&self, _theme: &Theme) -> iced::theme::Style {
        iced::theme::Style {
            background_color: iced::Color::TRANSPARENT,
            text_color: self.skin.roles().text_body,
        }
    }

    #[must_use]
    pub const fn workspace(&self) -> Workspace {
        self.workspace
    }

    #[must_use]
    pub const fn layout(&self) -> Layout {
        self.layout
    }

    #[must_use]
    pub const fn window_size(&self) -> Size {
        self.window_size
    }

    #[must_use]
    pub const fn skin(&self) -> &Skin {
        &self.skin
    }

    #[must_use]
    pub const fn tokens(&self) -> &Arc<Tokens> {
        self.skin.shared_tokens()
    }

    #[must_use]
    pub const fn logo(&self) -> &Logo {
        &self.logo
    }

    #[must_use]
    pub const fn motion(&self) -> Motion {
        self.skin.motion()
    }

    #[must_use]
    pub const fn focus(&self) -> &FocusModel {
        &self.focus
    }

    #[must_use]
    pub const fn overlays(&self) -> &OverlayStack {
        &self.overlays
    }

    /// Opens an overlay entry as a screen would (`RootCtx::open_overlay`).
    pub fn open_overlay(&mut self, entry: OverlayEntry) -> (EntryId, Task<Message>) {
        let (id, requests) = {
            let mut ctx = self.ctx(entry.owner);
            let id = ctx.open_overlay(entry);
            (id, ctx.requests)
        };
        let task = self.process_requests(requests);
        self.sync_inspector_context();
        (id, task)
    }

    #[must_use]
    pub const fn toasts(&self) -> &Toasts {
        &self.toasts
    }

    #[must_use]
    pub const fn drag(&self) -> &DragHost {
        &self.drag
    }

    #[must_use]
    pub const fn prefs(&self) -> &Prefs {
        &self.prefs
    }

    #[must_use]
    pub const fn audio_connected(&self) -> bool {
        self.audio_connected
    }

    /// The audio link's mirror, handle and error.
    #[must_use]
    pub const fn audio(&self) -> &AudioLinkState {
        &self.audio
    }

    /// The deck link's mirrors, handle, selection and error.
    #[must_use]
    pub const fn deck(&self) -> &DeckLinkState {
        &self.deck
    }

    /// The control editor's live-configuration state.
    #[must_use]
    pub const fn inspector_state(&self) -> EditorHostState {
        self.inspector_state
    }

    /// The Property Inspector actor's handle, once it started.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn inspector_handle(&self) -> Option<inspector::Handle> {
        // clone: the caller owns its handle.
        self.inspector.clone()
    }

    /// Root requests emitted by real screen paths (headless evidence).
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn inspector_requests(&self) -> &[inspector::Request] {
        &self.inspector_requests
    }

    /// The Property Inspector actor's inputs, for a test that runs the
    /// actor itself (the harness runs no subscriptions).
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn inspector_spec(&self) -> inspector::Spec {
        // clone: the actor owns its inputs.
        self.inspector_spec.clone()
    }

    /// Shows `device` on the Control Desk link, as a screen does through
    /// [`RootCtx::show_device`].
    pub fn show_device(&mut self, device: Option<DeviceId>) {
        self.deck.show_device(device);
    }

    #[must_use]
    pub const fn clipboard_has_image(&self) -> bool {
        self.clipboard_has_image
    }

    /// Whether the orderly quit has started.
    #[must_use]
    pub fn shutting_down(&self) -> bool {
        self.lifecycle == Lifecycle::ShuttingDown
    }

    /// The shortcut guard inputs: the root's own, and the
    /// screens' ([`RootCtx::shortcut_state`]). `text_entry_focused` is the
    /// iced focus read for the last key press.
    #[must_use]
    pub fn shortcut_context(&self) -> ShortcutContext {
        let screens = self.screen_shortcuts;
        ShortcutContext {
            workspace: self.workspace,
            audio_small: self.layout.audio_small(),
            overlay_open: self.overlays.background_blocked(),
            control_visible: self.workspace == Workspace::Control && !self.layout.audio_small(),
            control_modal_open: screens.control_modal_open,
            text_entry_focused: self.text_input_focused,
            control_drag_active: self.drag.is_dragging(),
            undo_available: screens.undo_available,
            redo_available: screens.redo_available,
            inspector_pinned: screens.inspector_pinned,
            audio_drawer_inspector: screens.audio_drawer_inspector,
        }
    }

    /// The overlay stack, as a screen's file chooser drives it (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub const fn overlays_mut(&mut self) -> &mut OverlayStack {
        &mut self.overlays
    }

    /// The desks' footer reports, as a desk sets them (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub const fn footer_mut(&mut self) -> &mut FooterState {
        &mut self.footer
    }

    /// The bare root: the shell's slot emptied, so a root test sees only
    /// its own probe content (test support).
    #[cfg(any(test, feature = "test-support"))]
    pub fn unregister_shell(&mut self) {
        self.screens.shell = ShellSlot::Unregistered;
    }

    /// Emulates an unregistered Settings slot for registration/refusal tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn unregister_settings(&mut self) {
        self.screens.settings = SettingsSlot::Unregistered;
    }

    /// Installs test content ([`ViewProbe`]).
    #[cfg(any(test, feature = "test-support"))]
    pub const fn set_probe(&mut self, probe: ViewProbe) {
        self.probe = probe;
    }

    /// Installs test content in the Control Desk's place (with a
    /// registered shell).
    #[cfg(any(test, feature = "test-support"))]
    pub const fn set_control_probe(
        &mut self,
        body: Option<for<'a> fn(&ViewCtx<'a>) -> Element<'a, Message>>,
    ) {
        self.control_probe = body;
    }

    /// The live shortcuts that fired, in order (tests).
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn fired_shortcuts(&self) -> &[LiveAction] {
        &self.fired
    }

    /// The probe messages received, in order (tests).
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn probe_inputs(&self) -> &[String] {
        &self.probe_inputs
    }

    /// The key routes handed to the screens, in order (tests).
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn routed_keys(&self) -> &[KeyRoute] {
        &self.routed
    }

    /// The accessibility adapter.
    #[must_use]
    pub const fn a11y(&self) -> &a11y::Adapter {
        &self.a11y
    }

    /// The screens' shortcut state, as a screen sets it (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub const fn screen_shortcuts_mut(&mut self) -> &mut ScreenShortcutState {
        &mut self.screen_shortcuts
    }

    /// The harness dropped the tasks of a message: work they would have
    /// finished never will, so its in-flight markers are cleared.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn forget_dropped_tasks(&mut self) {
        // The harness answers a dropped focus check itself (`TestApp::key`).
        self.a11y.forget_collect();
        #[cfg(feature = "instrument")]
        if let Some(instrument) = self.instrument.as_mut() {
            instrument.end();
        }
    }

    pub(super) fn now(&self) -> Instant {
        match self.clock {
            Clock::System => Instant::now(),
            Clock::Manual(now) => now,
        }
    }

    /// Advances a manual clock (tests); the system clock is unaffected.
    pub fn advance_clock(&mut self, by: std::time::Duration) -> Instant {
        if let Clock::Manual(now) = &mut self.clock {
            *now += by;
        }
        self.now()
    }

    /// The check the headless harness must answer after dropping its task.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) const fn key_check_generation(&self) -> Option<u64> {
        self.key_check_in_flight
    }

    fn ctx(&mut self, screen: ScreenKey) -> RootCtx<'_> {
        self.split(screen).1
    }

    /// The screen slots and a [`RootCtx`] for `screen`, borrowed together:
    /// a registered slot arm calls its screen with the context
    /// (`let (screens, mut ctx) = self.split(ScreenKey::Audio);`), then
    /// hands `ctx.requests` to `process_requests`.
    pub(super) fn split(&mut self, screen: ScreenKey) -> (&mut Screens, RootCtx<'_>) {
        let owners = OverlayOwners::of(&self.screens);
        // The test probe draws entries for unregistered screens.
        #[cfg(any(test, feature = "test-support"))]
        let owners = if self.probe.overlay.is_some() {
            OverlayOwners::ALL
        } else {
            owners
        };
        let focused_editor_draft = match &self.screens.editor {
            EditorSlot::Registered(editor) => self
                .focus
                .focused()
                .is_some_and(|id| editor.has_field_draft(id, self.deck.plugins().catalog.as_ref())),
            EditorSlot::Unregistered => false,
        };
        let ctx = RootCtx {
            screen,
            focused_editor_draft,
            owners,
            workspace: self.workspace,
            layout: self.layout,
            window_size: self.window_size,
            scale_factor: self.scale_factor,
            now: match self.clock {
                Clock::System => Instant::now(),
                Clock::Manual(now) => now,
            },
            modifiers: self.modifiers,
            audio_connected: self.audio_connected,
            skin: &self.skin,
            deck_art: &self.deck_art,
            focus: &mut self.focus,
            overlays: &mut self.overlays,
            toasts: &mut self.toasts,
            drag: &mut self.drag,
            audio: &mut self.audio,
            deck: &mut self.deck,
            shortcuts: &mut self.screen_shortcuts,
            default_actions: &mut self.default_actions,
            footer: &mut self.footer,
            prefs: self.prefs.settings(),
            platform: &self.platform,
            roots: self.roots.as_deref(),
            inspector: self.inspector_state,
            requests: Vec::new(),
        };
        (&mut self.screens, ctx)
    }
}

#[cfg(test)]
mod impl_tests;
