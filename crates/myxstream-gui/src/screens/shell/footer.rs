//! `XFooter`.
//!
//! One line: the focused-scope key hint on the left (right elision). Control
//! keeps non-notification status on the right; errors and notices belong only
//! to the shell notification stack. The bar is
//! 40 px docked in `full` and 36 px floating below 1280 px.
//! There is no "Live" marker, so the marker column is never shown.
//!
//! Hint copy comes from the shared shortcut registry and the current focus
//! scope. Desks report their
//! state through [`FooterState`]; Audio supplies the daemon-reported dirty
//! profile and Control supplies the right-hand status.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use iced::font::Weight;
use iced::widget::{Space, column, container, row};
use iced::{Alignment, Element, Font, Length};
use myxstream_widgets::focus::FocusId;
use myxstream_widgets::om::{OmDivider, OmSurface};
use myxstream_widgets::semantics::{Node, Role, SemanticTree, SemanticWidget, Semantics};
use myxstream_widgets::text::{Elide, OmText};
use myxstream_widgets::theme::Skin;
use unicode_segmentation::UnicodeSegmentation as _;

use super::Message;
use crate::app::{Layout, ViewCtx, Workspace};
use crate::models::shortcuts::{
    FooterOutputTab, FooterScope, FooterState as ShortcutFooterState, ShortcutTable,
};
use crate::screens::ScreenKey;

fn surface<'a>(content: impl Into<Element<'a, Message>>, skin: &Skin) -> Element<'a, Message> {
    OmSurface::new(content, skin).into()
}

/// The docked footer height: 40 px.
pub const DOCKED_HEIGHT: f32 = 40.0;
/// The floating footer (window width below 1280 px).
pub const FLOATING_HEIGHT: f32 = 36.0;
/// The activity ticker's share of the footer.
pub const ACTIVITY_SHARE: f32 = 0.35;
/// The ticker shows only while `footer.width - marker.width - 44 >= 160`;
/// the marker is never shown.
pub const ACTIVITY_MIN_FOOTER: f32 = 204.0;

/// What the footer shows for the Audio Desk.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum AudioHint {
    /// Nothing selected.
    #[default]
    Grid,
    /// An input or output channel is selected.
    Channel { name: String },
    /// A mix cell is selected.
    Cell { input: String, output: String },
    /// The focused or selected Output Channel's desired node is absent.
    Unavailable { node: String },
    /// The inspector has focus.
    Inspector {
        /// `<in> → <out>` for a cell, else the selected channel's name.
        name: String,
        pane: InspectorPane,
    },
}

/// The inspector pane the hint describes (`audioDeskBody.inspectorFocusTarget`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InspectorPane {
    /// A mix cell: the ducking editor open, else routed or not.
    Cell {
        ducking_open: bool,
        routed: bool,
        ducking_bound: bool,
    },
    /// An output channel on one of its tabs.
    Output {
        tab: OutputTab,
        align_available: bool,
        test_available: bool,
        reset_available: bool,
    },
    /// An input channel.
    Input { deletable: bool },
}

/// The output inspector's tab (`pane.outputTab`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum OutputTab {
    #[default]
    General,
    Timing,
    Effects,
    Deck,
}

impl AudioHint {
    /// Context detail, with every chord and
    /// action projected from a shortcut registration.
    #[must_use]
    pub fn text(&self) -> String {
        let shortcuts = ShortcutTable;
        match self {
            Self::Grid => shortcuts.footer_hint(FooterScope::AudioGrid),
            Self::Channel { name } => format!(
                "{name} · {}",
                shortcuts.footer_hint(FooterScope::AudioCursor)
            ),
            Self::Cell { input, output } => format!(
                "{input} → {output} · {}",
                shortcuts.footer_hint(FooterScope::AudioCursor)
            ),
            Self::Unavailable { node } => format!("Unavailable - {node}"),
            Self::Inspector { name, pane } => {
                let state = match pane {
                    InspectorPane::Cell {
                        ducking_open,
                        routed,
                        ducking_bound,
                    } => ShortcutFooterState::Cell {
                        ducking_open: *ducking_open,
                        routed: *routed,
                        ducking_bound: *ducking_bound,
                    },
                    InspectorPane::Input { deletable } => ShortcutFooterState::Input {
                        deletable: *deletable,
                    },
                    InspectorPane::Output {
                        tab,
                        align_available,
                        test_available,
                        reset_available,
                    } => ShortcutFooterState::Output {
                        tab: match tab {
                            OutputTab::General => FooterOutputTab::General,
                            OutputTab::Timing => FooterOutputTab::Timing,
                            OutputTab::Effects => FooterOutputTab::Effects,
                            OutputTab::Deck => FooterOutputTab::Deck,
                        },
                        align_available: *align_available,
                        test_available: *test_available,
                        reset_available: *reset_available,
                    },
                };
                format!("{name} · {}", shortcuts.footer_hint_state(state))
            }
        }
    }
}

/// The Control Desk's footer (`ControlDesk.footerHint`, `.footerStatus`).
#[derive(Clone, Debug)]
pub(crate) struct TransitionOpacity(Arc<AtomicU32>);

impl TransitionOpacity {
    pub(crate) fn set(&self, opacity: f32) {
        self.0.store(opacity.to_bits(), Ordering::Release);
    }

    pub(crate) fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Acquire))
    }
}

impl Default for TransitionOpacity {
    fn default() -> Self {
        Self(Arc::new(AtomicU32::new(1.0_f32.to_bits())))
    }
}

impl PartialEq for TransitionOpacity {
    fn eq(&self, other: &Self) -> bool {
        self.0.load(Ordering::Acquire) == other.0.load(Ordering::Acquire)
    }
}

impl Eq for TransitionOpacity {}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ControlFooter {
    pub hint: String,
    pub status: String,
    pub(crate) activity: Box<ControlActivity>,
    pub scope: FooterScope,
    /// Workbench landing/reverse chrome opacity.
    pub(crate) opacity: TransitionOpacity,
}

/// Typed Control Desk activity. Profile names remain values until fitting;
/// no footer path recovers them from already-formatted copy.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct ControlActivity {
    pub(crate) state: ControlActivityState,
    pub(crate) autoswitch: Option<AutoswitchActivity>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) enum ControlActivityState {
    #[default]
    Empty,
    Status(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct AutoswitchActivity {
    pub(crate) profile: String,
    pub(crate) application: String,
}

impl ControlActivity {
    fn state_text(&self) -> String {
        match &self.state {
            ControlActivityState::Empty => String::new(),
            ControlActivityState::Status(status) => status.clone(), // clone: the rendered footer owns its text.
        }
    }

    pub(crate) fn text(&self) -> String {
        let state = self.state_text();
        match self.autoswitch.as_ref() {
            Some(autoswitch) if state.is_empty() => format!(
                "Deck shows “{}” (Profile Autoswitch: {})",
                autoswitch.profile, autoswitch.application
            ),
            Some(autoswitch) => format!(
                "Deck shows “{}” (Profile Autoswitch: {}) · {state}",
                autoswitch.profile, autoswitch.application
            ),
            None => state,
        }
    }
}

/// The Audio Desk's typed right-hand footer state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AudioActivity {
    /// The active daemon profile differs from its saved snapshot.
    UnsavedChanges { profile: String },
}

/// What the desks report to the footer (root state, `RootCtx::footer`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FooterState {
    /// The Audio Desk's selection and inspector state.
    pub audio: AudioHint,
    /// The Audio Desk's state-only activity. The value is a profile name,
    /// never pre-built notice or error copy.
    pub audio_activity: Option<AudioActivity>,
    /// The Control Desk's hint and status; `None` until it
    /// reports, when the footer shows the idle hint and the deck link's
    /// error as the Control Desk does outside authoring.
    pub control: Option<ControlFooter>,
    /// The accessible name of the focused control, read from the live
    /// semantic tree, with the id it was read for.
    /// `Some((id, None))` records that `id` has no name, so the root does
    /// not collect the tree for it again. Boxed: the root holds this state
    /// by value, and the record must not grow every future that holds the
    /// app.
    pub(super) focus_label: Option<Box<(FocusId, Option<String>)>>,
}

impl FooterState {
    /// Records `focused`'s accessible name from `tree`. The footer names a
    /// focused editor field by the label it shows a screen reader: a
    /// schema field's label from its schema, an appearance
    /// field's from the editor, with no second list to drift.
    /// A group without a name of its own (the editor's tabs) is named by
    /// its named members, joined as footer segments.
    pub fn note_focus_label(&mut self, tree: &SemanticTree, focused: Option<&FocusId>) {
        self.focus_label = focused.map(|id| {
            let name = find_focus_node(&tree.roots, id).and_then(node_label);
            // clone: the footer keeps the id the name was read for.
            Box::new((id.clone(), name))
        });
    }

    /// The recorded accessible name of `focused`, if it was read for it.
    #[must_use]
    pub fn focus_label(&self, focused: &FocusId) -> Option<&str> {
        self.focus_label
            .as_deref()
            .filter(|(id, _)| id == focused)
            .and_then(|(_, name)| name.as_deref())
    }

    /// Forgets the recorded name, so the next focus on an editor control
    /// reads it again (the editor began showing another slot).
    pub fn clear_focus_label(&mut self) {
        self.focus_label = None;
    }

    /// Claims the tree read for `focused` when it has not been looked up
    /// yet, so a burst of updates asks for one collection, not one each.
    /// `true` when the caller must collect the tree.
    pub fn claim_focus_label(&mut self, focused: &FocusId) -> bool {
        if self
            .focus_label
            .as_deref()
            .is_some_and(|(id, _)| id == focused)
        {
            return false;
        }
        // clone: the footer keeps the id the pending read is for.
        self.focus_label = Some(Box::new((focused.clone(), None)));
        true
    }
}

fn find_focus_node<'a>(nodes: &'a [Node], focused: &FocusId) -> Option<&'a Node> {
    nodes.iter().find_map(|node| {
        if node.semantics.focus.as_ref() == Some(focused) {
            Some(node)
        } else {
            find_focus_node(&node.children, focused)
        }
    })
}

fn node_label(node: &Node) -> Option<String> {
    if let Some(name) = node
        .semantics
        .name
        .as_deref()
        .filter(|name| !name.is_empty())
    {
        return Some(name.to_owned());
    }
    let members: Vec<&str> = node
        .children
        .iter()
        .filter_map(|child| child.semantics.name.as_deref())
        .filter(|name| !name.is_empty())
        .collect();
    (!members.is_empty()).then(|| members.join(SEGMENT_SEPARATOR))
}

/// The footer's height in `layout` (floating below
/// 1280 px, which is every layout but `full`; the footer is hidden in
/// `recovery`).
#[must_use]
pub const fn height(layout: Layout) -> f32 {
    if matches!(layout, Layout::Full) {
        DOCKED_HEIGHT
    } else {
        FLOATING_HEIGHT
    }
}

/// The footer's segment separator.
const SEGMENT_SEPARATOR: &str = " · ";

/// The hint's local segments and its trailing global segment: the scope's
/// copy (itself `·`-separated) and the workspace switch, which every scope
/// but the header tabs ends with.
fn hint_segments(ctx: &ViewCtx<'_>) -> (String, Option<String>) {
    let scope = footer_scope(ctx);
    if scope == FooterScope::HeaderTabs {
        return (ShortcutTable.footer_hint(scope), None);
    }
    let local = match (ctx.workspace, scope) {
        (Workspace::Audio, FooterScope::AudioGrid) => ctx.footer.audio.text(),
        (Workspace::Control, FooterScope::Control) => ctx.footer.control.as_ref().map_or_else(
            || ShortcutTable.footer_hint(scope),
            |footer| footer.hint.clone(), // clone: the rendered footer owns its hint.
        ),
        _ => ShortcutTable.footer_hint(scope),
    };
    let global =
        (!ctx.drag.is_dragging()).then(|| ShortcutTable.footer_hint(FooterScope::Workspace));
    (local, global)
}

/// The hint that fits `available` px at `pixels`: whole local segments are
/// dropped from the end until the line fits, never split and never the
/// global segment, which always ends the line. With nothing left to drop
/// the line elides.
#[must_use]
pub(crate) fn fit_hint(local: &str, global: Option<&str>, available: f32, pixels: f32) -> String {
    let mut segments: Vec<&str> = local
        .split(SEGMENT_SEPARATOR)
        .filter(|segment| !segment.is_empty())
        .collect();
    let join = |segments: &[&str]| {
        segments
            .iter()
            .copied()
            .chain(global)
            .collect::<Vec<_>>()
            .join(SEGMENT_SEPARATOR)
    };
    // Without a global segment the last local one is the whole hint.
    let keep = usize::from(global.is_none());
    let mut hint = join(&segments);
    while segments.len() > keep
        && myxstream_widgets::deck::nodes::text_width(&hint, pixels) > available
    {
        segments.pop();
        hint = join(&segments);
    }
    hint
}

fn protected_hint_width(local: &str, global: Option<&str>, pixels: f32) -> Option<f32> {
    let first = local.split(SEGMENT_SEPARATOR).next()?;
    if !first.starts_with("Action ") || !first.contains(" is missing") {
        return None;
    }
    let protected = global.map_or_else(
        || first.to_owned(),
        |global| format!("{first}{SEGMENT_SEPARATOR}{global}"),
    );
    Some(myxstream_widgets::deck::nodes::text_width(
        &protected, pixels,
    ))
}

/// The hint and activity texts.
#[must_use]
pub fn texts(ctx: &ViewCtx<'_>) -> (String, String) {
    let (local, global) = hint_segments(ctx);
    let hint = global.map_or_else(
        || local.clone(), // clone: the header-tab hint is the whole line.
        |global| {
            if local.is_empty() {
                global
            } else {
                format!("{local}{SEGMENT_SEPARATOR}{global}")
            }
        },
    );
    let activity = activity(ctx).map_or_else(String::new, Activity::text);
    (hint, activity)
}

#[derive(Clone, Copy)]
enum Activity<'a> {
    Audio(&'a str),
    Control(&'a ControlActivity),
}

impl Activity<'_> {
    fn text(self) -> String {
        match self {
            Self::Audio(profile) => format!("Unsaved changes to “{profile}” · Ctrl+S saves"),
            Self::Control(activity) => activity.text(),
        }
    }
}

fn activity<'a>(ctx: &'a ViewCtx<'_>) -> Option<Activity<'a>> {
    match ctx.workspace {
        Workspace::Audio => ctx
            .footer
            .audio_activity
            .as_ref()
            .map(|activity| match activity {
                AudioActivity::UnsavedChanges { profile } => Activity::Audio(profile),
            }),
        Workspace::Control => ctx
            .footer
            .control
            .as_ref()
            .map(|footer| footer.activity.as_ref())
            .filter(|activity| is_control_status(activity))
            .map(Activity::Control),
    }
}

fn is_control_status(activity: &ControlActivity) -> bool {
    if activity.autoswitch.as_ref().is_some_and(|autoswitch| {
        autoswitch.profile.is_empty() || autoswitch.application.is_empty()
    }) {
        return false;
    }
    let ControlActivityState::Status(state) = &activity.state else {
        return true;
    };
    matches!(
        state.as_str(),
        "" | "Editing…"
            | "Invalid"
            | "Saving…"
            | "Awaiting echo…"
            | "Conflict"
            | "Offline"
            // Busy notice.
            | "Actions still being executed, please wait."
            // An undo that changed nothing, for 3 s.
            | "Nothing to undo."
            | "Saved"
    ) || (state.starts_with("Saved to “") && state.ends_with("”"))
        || state.ends_with(" · Ctrl+Z undoes")
        || (state.starts_with("Copied ")
            && state.ends_with(" · Ctrl+V pastes it after the selection"))
        // A page control's copy: `Copied Mute`.
        || (state.starts_with("Copied ") && !state.contains(" · "))
        // The line a tray's Close leaves.
        || (state.starts_with("Closed ") && state.ends_with(" · click the key to open it again"))
}

#[derive(Clone, Debug)]
struct ActivityFit {
    prefix: Option<String>,
    prefix_width: f32,
    state: String,
    state_width: f32,
}

impl ActivityFit {
    fn empty() -> Self {
        Self {
            prefix: None,
            prefix_width: 0.0,
            state: String::new(),
            state_width: 0.0,
        }
    }
}

#[derive(Debug, PartialEq)]
struct ActivityFitKey {
    activity: ActivityFitValue,
    limit: u32,
    font: Font,
    pixels: u32,
    scale: u32,
}

#[derive(Debug, Eq, PartialEq)]
enum ActivityFitValue {
    Audio(String),
    Control(ControlActivity),
}

impl Activity<'_> {
    fn fit_value(self) -> ActivityFitValue {
        match self {
            Self::Audio(profile) => ActivityFitValue::Audio(profile.to_owned()),
            Self::Control(activity) => ActivityFitValue::Control(activity.clone()), // clone: the process cache owns its typed key.
        }
    }
}

static ACTIVITY_FIT_CACHE: OnceLock<Mutex<VecDeque<(ActivityFitKey, ActivityFit)>>> =
    OnceLock::new();

fn shaped_width(text: &str, font: Font, pixels: f32) -> f32 {
    myxstream_widgets::text::shaped_text_width(text, font, pixels)
}

fn elided_name<F>(name: &str, room: f32, font: Font, pixels: f32, build: F) -> Option<(String, f32)>
where
    F: Fn(&str) -> String,
{
    let ends = name
        .grapheme_indices(true)
        .map(|(index, grapheme)| index + grapheme.len())
        .collect::<Vec<_>>();
    let mut low = 0;
    let mut high = ends.len() + 1;
    let mut best = None;
    while high - low > 1 {
        let count = low + (high - low) / 2;
        let Some(end) = ends.get(count - 1).copied() else {
            return best;
        };
        let kept = name.get(..end).unwrap_or_default().trim_end();
        let candidate = build(&format!("{kept}…"));
        let width = shaped_width(&candidate, font, pixels);
        if width <= room {
            low = count;
            if !kept.is_empty() {
                best = Some((candidate, width));
            }
        } else {
            high = count;
        }
    }
    best
}

fn compute_activity_fit(
    activity: Activity<'_>,
    available: f32,
    font: Font,
    pixels: f32,
) -> ActivityFit {
    if let Activity::Audio(profile) = activity {
        return fit_audio_activity(profile, available, font, pixels);
    }
    let Activity::Control(activity) = activity else {
        return ActivityFit::empty();
    };
    let (state, state_width) = match &activity.state {
        ControlActivityState::Empty => (String::new(), 0.0),
        ControlActivityState::Status(state) => {
            let width = shaped_width(state, font, pixels);
            (state.clone(), width) // clone: the fit owns the visible state.
        }
    };
    let Some(autoswitch) = &activity.autoswitch else {
        return ActivityFit {
            prefix: None,
            prefix_width: 0.0,
            state,
            state_width,
        };
    };
    let profile = autoswitch.profile.as_str();
    let application = autoswitch.application.as_str();
    let separator = if state.is_empty() { "" } else { " · " };
    let full_prefix =
        format!("Deck shows “{profile}” (Profile Autoswitch: {application}){separator}");
    let prefix_room = (available - state_width).max(0.0);
    let full_prefix_width = shaped_width(&full_prefix, font, pixels);
    if full_prefix_width <= prefix_room {
        return ActivityFit {
            prefix: Some(full_prefix),
            prefix_width: full_prefix_width,
            state,
            state_width,
        };
    }

    if let Some((prefix, prefix_width)) =
        elided_name(application, prefix_room, font, pixels, |application| {
            format!("Deck shows “{profile}” (Profile Autoswitch: {application}){separator}")
        })
    {
        return ActivityFit {
            prefix: Some(prefix),
            prefix_width,
            state,
            state_width,
        };
    }

    let profile_prefix = format!("Deck shows “{profile}”{separator}");
    let profile_prefix_width = shaped_width(&profile_prefix, font, pixels);
    if profile_prefix_width <= prefix_room {
        return ActivityFit {
            prefix: Some(profile_prefix),
            prefix_width: profile_prefix_width,
            state,
            state_width,
        };
    }

    let prefix = elided_name(profile, prefix_room, font, pixels, |profile| {
        format!("Deck shows “{profile}”{separator}")
    });
    let (prefix, prefix_width) =
        prefix.map_or((None, 0.0), |(prefix, width)| (Some(prefix), width));
    ActivityFit {
        prefix,
        prefix_width,
        state,
        state_width,
    }
}

fn fit_audio_activity(profile: &str, available: f32, font: Font, pixels: f32) -> ActivityFit {
    let full = format!("Unsaved changes to “{profile}” · Ctrl+S saves");
    let full_width = shaped_width(&full, font, pixels);
    if full_width <= available {
        return ActivityFit {
            prefix: None,
            prefix_width: 0.0,
            state: full,
            state_width: full_width,
        };
    }
    let without_shortcut = format!("Unsaved changes to “{profile}”");
    let without_shortcut_width = shaped_width(&without_shortcut, font, pixels);
    if without_shortcut_width <= available {
        return ActivityFit {
            prefix: None,
            prefix_width: 0.0,
            state: without_shortcut,
            state_width: without_shortcut_width,
        };
    }
    if let Some((state, state_width)) = elided_name(profile, available, font, pixels, |profile| {
        format!("Unsaved changes to “{profile}”")
    }) {
        return ActivityFit {
            prefix: None,
            prefix_width: 0.0,
            state,
            state_width,
        };
    }
    let state = String::from("Unsaved changes");
    let state_width = shaped_width(&state, font, pixels);
    ActivityFit {
        prefix: None,
        prefix_width: 0.0,
        state,
        state_width,
    }
}

fn fitted_activity(
    activity: Activity<'_>,
    available: f32,
    font: Font,
    pixels: f32,
    scale: f32,
) -> ActivityFit {
    let key = ActivityFitKey {
        activity: activity.fit_value(),
        limit: available.to_bits(),
        font,
        pixels: pixels.to_bits(),
        scale: scale.to_bits(),
    };
    // A process-wide memo of immutable fitted text: no actor owns it, and
    // the lock is held only to look up or insert one entry, never while the
    // renderer shapes text.
    let cache = ACTIVITY_FIT_CACHE.get_or_init(|| Mutex::new(VecDeque::new()));
    let cached = cache
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|(candidate, _)| candidate == &key)
        .map(|(_, fit)| fit.clone()); // clone: the caller owns a fit independently of the cache.
    if let Some(fit) = cached {
        return fit;
    }
    let fit = compute_activity_fit(activity, available, font, pixels);
    let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, cached)) = cache.iter().find(|(candidate, _)| candidate == &key) {
        return cached.clone(); // clone: another frame filled the immutable entry while shaping.
    }
    // This is a retained-entry bound, not a visual metric or product setting.
    let cache_limit = 128;
    if cache.len() >= cache_limit {
        cache.pop_front();
    }
    cache.push_back((key, fit.clone())); // clone: the cache and current frame each own the fit.
    fit
}

fn fitted_optional_activity(
    activity: Option<Activity<'_>>,
    available: f32,
    font: Font,
    pixels: f32,
    scale: f32,
) -> ActivityFit {
    activity.map_or_else(ActivityFit::empty, |activity| {
        fitted_activity(activity, available, font, pixels, scale)
    })
}

fn activity_width(fit: &ActivityFit) -> f32 {
    fit.prefix_width + fit.state_width
}

fn footer_scope(ctx: &ViewCtx<'_>) -> FooterScope {
    let focused = ctx.focus.focused().map_or("", |id| id.0.as_str());
    if focused == super::ids::HEADER_TABS {
        return FooterScope::HeaderTabs;
    }
    if is_number_field(focused) {
        return FooterScope::NumberField;
    }
    if is_text_field(focused) {
        return FooterScope::TextField;
    }
    if let Some(top) = ctx.overlays.top() {
        return if top.owner == ScreenKey::Settings && top.id.as_str() == super::ids::SETTINGS_SHEET
        {
            FooterScope::Settings
        } else {
            FooterScope::Dialog
        };
    }
    if ctx.workspace == Workspace::Control {
        return ctx
            .footer
            .control
            .as_ref()
            .map_or(FooterScope::Control, |control| control.scope);
    }
    if ctx.focus.scope_root().is_some_and(|root| {
        root.starts_with("audio") || (root.starts_with("live") && root.ends_with("Inspector"))
    }) {
        // The active pane's registry projection is carried by `AudioHint`.
        FooterScope::AudioGrid
    } else if matches!(
        focused,
        "audioProfileSelect"
            | "audioProfileSave"
            | "audioProfileSaveAs"
            | "audioProfileDelete"
            | "audioApplications"
            | "audioAddInput"
            | "audioAddOutput"
    ) {
        FooterScope::AudioToolbar
    } else {
        FooterScope::AudioGrid
    }
}

fn is_text_field(id: &str) -> bool {
    id.ends_with("Name")
        || id.ends_with("Search")
        || id.ends_with("Filter")
        || id.ends_with("Background")
}

fn is_number_field(id: &str) -> bool {
    id.ends_with("Level")
        || id.ends_with("Balance")
        || id.ends_with("Threshold")
        || id.ends_with("Attenuation")
        || id.ends_with("Attack")
        || id.ends_with("Hold")
        || id.ends_with("Release")
        || id.ends_with("Delay")
        || id.ends_with("Boost")
        || id.ends_with("Ceiling")
        || id.ends_with("Target")
        || id.contains("EffectParameter:")
}

fn activity_line(
    skin: &Skin,
    prefix: Option<String>,
    state: String,
    accessible: String,
    opacity: f32,
    limit: f32,
    state_width: f32,
) -> Element<'_, Message> {
    let roles = skin.roles();
    let mut segments = row![];
    if let Some(prefix) = prefix {
        segments = segments.push(
            container(
                OmText::new(prefix, skin)
                    .color(roles.text_secondary)
                    .semantic_transition_opacity(opacity)
                    .object_name("footerActivityPrefix"),
            )
            .max_width((limit - state_width).max(0.0)),
        );
    }
    segments = segments.push(
        OmText::new(state, skin)
            .color(roles.text_secondary)
            .semantic_transition_opacity(opacity)
            .object_name("footerActivityState"),
    );
    let mut semantics = Semantics::new("OmText", Role::Text);
    semantics.object_name = Some("footerActivity".to_owned());
    semantics.name = Some(accessible.clone()); // clone: accessible name and text each own the full status.
    semantics.state.text = Some(accessible);
    semantics.state.opacity = f64::from(opacity);
    container(SemanticWidget::new(semantics, segments))
        .max_width(limit)
        .into()
}

fn activity_limit(
    skin: &Skin,
    width: f32,
    edge: f32,
    local: &str,
    global: Option<&str>,
    activity: Option<Activity<'_>>,
) -> f32 {
    #[expect(
        clippy::cast_precision_loss,
        reason = "theme font sizes are small integral pixel tokens"
    )]
    let pixels = skin.typography().body as f32;
    let font = skin.font(Weight::Normal);
    let share = (width * ACTIVITY_SHARE).max(0.0);
    let Some(protected) = protected_hint_width(local, global, pixels) else {
        return share;
    };
    let minimum = activity.map_or(0.0, |activity| match activity {
        Activity::Audio(_) => 0.0,
        Activity::Control(activity) => match &activity.state {
            ControlActivityState::Status(state) => shaped_width(state, font, pixels),
            ControlActivityState::Empty => 0.0,
        },
    });
    let after_hint = (width - 2.0 * edge - skin.metrics().space(16.0) - protected).max(0.0);
    after_hint.max(minimum).min(share)
}

/// The footer bar.
#[must_use]
pub fn view<'a>(ctx: &ViewCtx<'a>) -> Element<'a, Message> {
    let skin = ctx.skin;
    let roles = skin.roles();
    let width = (ctx.window_size.width - 2.0 * super::FRAME_INSET).max(0.0);
    let activity = activity(ctx);
    let activity_text = activity.map_or_else(String::new, Activity::text);
    let (local, global) = hint_segments(ctx);
    let edge = skin.metrics().space(14.0);
    let activity_shown = !activity_text.is_empty() && width >= ACTIVITY_MIN_FOOTER;
    #[expect(
        clippy::cast_precision_loss,
        reason = "theme font sizes are small integral pixel tokens"
    )]
    let pixels = skin.typography().body as f32;
    let font = skin.font(Weight::Normal);
    let activity_limit = activity_limit(skin, width, edge, &local, global.as_deref(), activity);
    let activity_fit =
        fitted_optional_activity(activity, activity_limit, font, pixels, ctx.scale_factor);
    let visible_activity_width = activity_width(&activity_fit);
    let reserved = if activity_shown {
        visible_activity_width.min(activity_limit) + edge + skin.metrics().space(16.0)
    } else {
        edge
    };
    let hint = fit_hint(&local, global.as_deref(), width - edge - reserved, pixels);
    let opacity = if ctx.workspace == Workspace::Control {
        ctx.footer
            .control
            .as_ref()
            .map_or(1.0, |footer| footer.opacity.get())
    } else {
        1.0
    };
    // The global segment is its own text that never elides;
    // only the local part before it can, inside the width the global leaves.
    let global_text = global
        .as_deref()
        .filter(|global| hint.ends_with(*global))
        .map(str::to_owned);
    let local_text = global_text
        .as_deref()
        .and_then(|global| hint.strip_suffix(global))
        .unwrap_or(&hint)
        .to_owned();
    let global_width = global_text.as_deref().map_or(0.0, |global| {
        myxstream_widgets::deck::nodes::text_width(global, pixels)
    });
    let mut segments = row![
        container(
            OmText::new(local_text, skin)
                .elide(Elide::Right)
                .color(roles.text_secondary)
                .semantic_transition_opacity(opacity)
                .object_name("footerHintLocal"),
        )
        .max_width((width - edge - reserved - global_width).max(0.0)),
    ]
    .align_y(Alignment::Center);
    if let Some(global) = global_text {
        segments = segments.push(
            OmText::new(global, skin)
                .color(roles.text_secondary)
                .semantic_transition_opacity(opacity)
                .object_name("footerHintGlobal"),
        );
    }
    let mut semantics = Semantics::new("OmText", Role::Text);
    semantics.object_name = Some("footerHint".to_owned());
    semantics.name = Some(hint.clone()); // clone: the accessible name and the text each own the hint.
    semantics.state.text = Some(hint);
    semantics.state.opacity = f64::from(opacity);
    semantics.focus = Some(myxstream_widgets::focus::FocusId("footerHint".to_owned()));
    let hint_line: Element<'a, Message> =
        SemanticWidget::new(semantics, container(segments).width(Length::Fill)).into();
    let mut line = row![
        Space::new().width(Length::Fixed(skin.metrics().space(14.0))),
        hint_line,
    ]
    .align_y(Alignment::Center)
    .height(Length::Fill);
    if activity_shown {
        line = line
            .push(Space::new().width(Length::Fixed(skin.metrics().space(14.0))))
            .push(activity_line(
                skin,
                activity_fit.prefix,
                activity_fit.state,
                activity_text,
                opacity,
                activity_limit,
                activity_fit.state_width,
            ))
            .push(Space::new().width(Length::Fixed(skin.metrics().space(16.0))));
    } else {
        line = line.push(Space::new().width(Length::Fixed(skin.metrics().space(14.0))));
    }
    let bar = column![OmDivider::new(skin), line]
        .width(Length::Fill)
        .height(Length::Fixed(height(ctx.layout)));
    let mut semantics = Semantics::new("XFooter", Role::Group);
    semantics.object_name = Some("appFooter".to_owned());
    semantics.state.clip = true;
    surface(SemanticWidget::new(semantics, bar), skin)
}

#[cfg(test)]
mod tests;
