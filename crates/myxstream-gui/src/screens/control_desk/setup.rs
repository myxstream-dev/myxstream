//! Deck set-up choices, transitions, motion and landing geometry.

use super::*;
use myxstream_ipc::dto::deck::common::AuthoringHead;

pub(super) const STARTER_CHANGED: &str =
    "The starter profile was changed elsewhere. Finish set-up in the workbench.";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SetupChoice {
    #[default]
    Audio,
    Blank,
    Import,
    /// A `.myxbackup` made on this model.
    Restore,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SetupOperation {
    Inspect,
    Initialize,
    Create,
    Publish,
    /// Recover the discarded Audio starter before retrying Publish.
    RestoreStarter,
    Import,
    Activate,
    /// `deck.backup.restoreDevice`, which also sets the deck up.
    Restore,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SetupRotationSource {
    User,
    Automatic,
}

#[derive(Clone, Debug)]
pub(super) struct SetupChooser {
    /// The deck whose turn has landed. Caption, dot and primary action all
    /// project this index until the next turn completes.
    pub(super) index: usize,
    /// The destination of the current turn, equal to `index` at rest.
    pub(super) target_index: usize,
    pub(super) order: Vec<DeviceId>,
    pub(super) position_from: f32,
    pub(super) position_target: f32,
    pub(super) rest_since: Instant,
    /// No automatic turn may begin until a complete dwell after entry.
    pub(super) entry_started: Instant,
    /// Start and owner of the in-flight turn. A user arrow takes over an
    /// automatic destination instead of appending another step.
    pub(super) rotation_started: Option<(Instant, SetupRotationSource)>,
    /// A full deck step takes 900 ms; returning from a partial turn scales
    /// that duration to the angle still between the ring and the landed deck.
    pub(super) rotation_duration: Duration,
    pub(super) hovered: bool,
    pub(super) pointer_resume_focus_revision: Option<u64>,
    pub(super) token: Option<myxstream_ipc::dto::deck::values::IdentifyToken>,
    pub(super) token_observed: bool,
    pub(super) focus: Option<(DeviceId, Instant, usize)>,
}

/// One `armIdentifySet` at a time (`ControlDesk::setup_arm`).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct SetupArm {
    /// A request is unanswered.
    pub(super) in_flight: bool,
    /// Another arm was asked for meanwhile; its reply supersedes the
    /// in-flight one, so that reply's token is never kept.
    pub(super) rearm: bool,
}

#[derive(Clone, Debug)]
pub(super) struct SetupTarget {
    pub(super) name: String,
    pub(super) value: ControlTargetInput,
    pub(super) selected: bool,
}

/// The set-up audio list's groups, in display order
/// (OUTPUTS, INPUTS, MIXES).
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum SetupTargetGroup {
    Outputs,
    Inputs,
    Mixes,
}

impl SetupTargetGroup {
    pub(super) fn of(target: &myxstream_ipc::dto::audio::target::ControlTarget) -> Self {
        use myxstream_ipc::dto::audio::target::ControlTarget;
        match target {
            ControlTarget::Output { .. } => Self::Outputs,
            ControlTarget::Input { .. } => Self::Inputs,
            ControlTarget::Mix { .. } => Self::Mixes,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Outputs => "OUTPUTS",
            Self::Inputs => "INPUTS",
            Self::Mixes => "MIXES",
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct SetupConfigure {
    pub(super) device: DeviceId,
    pub(super) display_name: String,
    pub(super) choice: SetupChoice,
    pub(super) targets: Vec<SetupTarget>,
    pub(super) preview_target_count: usize,
    pub(super) loading_targets: bool,
    pub(super) targets_arrived_at: Option<Instant>,
    /// Why the chosen backup cannot be restored on this deck.
    pub(super) restore_error: Option<String>,
    /// The restore inspection in flight; only its reply applies.
    pub(super) restore_request: Option<u64>,
    /// The inspected backup waiting for confirmation of its plugin settings.
    pub(super) restore_confirmation: Option<SetupRestoreConfirmation>,
}

#[derive(Clone, Debug)]
pub(super) struct SetupRestoreConfirmation {
    pub(super) path: ClientPath,
    pub(super) digest: Digest,
    pub(super) plugins: String,
}

#[derive(Clone, Debug)]
pub(super) struct SetupProgress {
    pub(super) device: DeviceId,
    pub(super) display_name: String,
    pub(super) choice: SetupChoice,
    pub(super) completed: usize,
    pub(super) failed: Option<SetupOperation>,
    pub(super) error: String,
    pub(super) targets: Vec<SetupTarget>,
    pub(super) path: Option<ClientPath>,
    pub(super) digest: Option<Digest>,
    pub(super) profile: Option<Id>,
    /// The starter's head after discard. Undo applies only to that history.
    pub(super) discarded_starter: Option<Digest>,
    pub(super) restore_status: Option<String>,
    pub(super) activation_confirmed_at: Option<Instant>,
    pub(super) frames_before_activation: Option<(Revision, myxstream_ipc::types::Count)>,
    /// When the hero first showed the live composition (`completed >= 3`):
    /// the chassis fill fades from there.
    pub(super) live_since: Option<Instant>,
}

impl SetupProgress {
    /// Undo is safe only against the starter head it discarded.
    pub(super) fn starter_changed(&self, head: Option<&AuthoringHead>) -> bool {
        self.discarded_starter.as_ref().is_some_and(|digest| {
            head.is_none_or(|head| {
                !head.profiles.as_slice().iter().any(|profile| {
                    Some(&profile.id) == self.profile.as_ref() && &profile.digest == digest
                })
            })
        })
    }

    /// Marks `completed` steps done at `now`; the first step that makes the
    /// hero live starts the chassis fill fade.
    pub(super) fn complete(&mut self, completed: usize, now: Instant) {
        self.completed = completed.min(4);
        if self.completed >= SETUP_LIVE_STEP && self.live_since.is_none() {
            self.live_since = Some(now);
        }
    }

    /// Whether `frames` confirm this set-up's activation: a fresh `page`
    /// composition of the created profile with at least one face. A
    /// screensaver, brand wall, set-up window or empty table is never the
    /// activated page (`source`).
    pub(super) fn activated_by(&self, frames: &crate::model::deck::LiveFaces) -> bool {
        // A restore brings the backup's own live profile.
        let profile_matches = frames.profile_id.as_ref() == self.profile.as_ref()
            || (self.choice == SetupChoice::Restore && self.profile.is_none());
        frames.source == FrameSource::Page
            && profile_matches
            && self.frames_before_activation != Some((frames.revision, frames.generation))
            && frames.slots.iter().any(|slot| frames.image(slot).is_some())
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct SetupWashClock {
    pub(super) epoch: myxstream_ipc::types::Timestamp,
    pub(super) observed: Instant,
    pub(super) elapsed_at_observed: Duration,
}

/// The busy-press counts the busy notice compares deckd's next map with:
/// one link generation and shown device, non-zero counts by
/// control id; a missing control counts zero.
#[derive(Clone, Debug)]
pub(super) struct BusyPressBaseline {
    pub(super) generation: Generation,
    pub(super) device: DeviceId,
    pub(super) counts: BTreeMap<Id, Count>,
}

impl BusyPressBaseline {
    pub(super) fn is_for(&self, generation: Generation, device: &DeviceId) -> bool {
        self.generation == generation && self.device == *device
    }

    /// Whether any control's count in `counts` is higher than here.
    pub(super) fn rises(&self, counts: &BTreeMap<Id, Count>) -> bool {
        counts.iter().any(|(control, count)| {
            *count > self.counts.get(control).copied().unwrap_or(Count::ZERO)
        })
    }
}

#[derive(Clone, Debug)]
pub(super) struct SetupLandingFaces<'a> {
    pub(super) keys: Vec<Option<&'a FaceImage>>,
    pub(super) strip: Vec<Option<&'a FaceImage>>,
    pub(super) info_bar: Option<&'a FaceImage>,
    pub(super) touch_tint: [bool; 2],
    pub(super) touch_colour: Option<iced::Color>,
}

#[derive(Clone, Debug)]
pub(super) struct SetupLandingFacesSnapshot {
    pub(super) keys: Vec<Option<FaceImage>>,
    pub(super) strip: Vec<Option<FaceImage>>,
    pub(super) info_bar: Option<FaceImage>,
    pub(super) touch_tint: [bool; 2],
    pub(super) touch_colour: Option<iced::Color>,
}

impl SetupLandingFaces<'_> {
    pub(super) fn snapshot(&self) -> SetupLandingFacesSnapshot {
        SetupLandingFacesSnapshot {
            keys: self
                .keys
                .iter()
                .map(|face| face.map(Clone::clone))
                .collect(),
            strip: self
                .strip
                .iter()
                .map(|face| face.map(Clone::clone))
                .collect(),
            info_bar: self.info_bar.cloned(),
            touch_tint: self.touch_tint,
            touch_colour: self.touch_colour,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct SetupLandingFaceOverlay {
    pub(super) keys: Vec<bool>,
    pub(super) strip: Vec<bool>,
    pub(super) info_bar: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum WorkbenchFront<'a> {
    Live,
    Raster(&'a FaceRaster),
    Chassis,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct WorkbenchLandingState<'a> {
    pub(super) front: WorkbenchFront<'a>,
    pub(super) front_hidden: bool,
    pub(super) chrome_alpha: f32,
    pub(super) affordances_alpha: f32,
    pub(super) page_controls_alpha: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum WorkbenchFrontSource {
    Live,
    Raster,
    Chassis,
}

impl WorkbenchFront<'_> {
    pub(super) const fn source(self) -> WorkbenchFrontSource {
        match self {
            Self::Live => WorkbenchFrontSource::Live,
            Self::Raster(_) => WorkbenchFrontSource::Raster,
            Self::Chassis => WorkbenchFrontSource::Chassis,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) enum SetupTransitionRoute {
    Enter {
        chooser: SetupChooser,
    },
    Back {
        chooser: SetupChooser,
    },
    Column,
    Workbench {
        device: Option<DeviceId>,
        glide: bool,
        #[cfg_attr(
            not(test),
            expect(dead_code, reason = "state tests inspect the pinned Ready source")
        )]
        ready_front: Option<WorkbenchFrontSource>,
        ready_faces: Option<SetupLandingFacesSnapshot>,
    },
    Chooser {
        workbench_kind: DeckHeroKind,
    },
    Next {
        advanced: bool,
    },
}

#[derive(Clone, Debug)]
pub(super) struct SetupTransition {
    pub(super) route: SetupTransitionRoute,
    pub(super) started: Instant,
}

/// How far each sidebar is in: 0 beyond the window's right edge (the
/// panel: its rail), 1 in its place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SidebarPresence {
    pub(super) editor: f32,
    pub(super) panel: f32,
}

impl SidebarPresence {
    pub(super) const HIDDEN: Self = Self {
        editor: 0.0,
        panel: 0.0,
    };

    pub(super) fn of(editor: bool, panel: bool) -> Self {
        Self {
            editor: f32::from(editor),
            panel: f32::from(panel),
        }
    }

    pub(super) fn mix(self, to: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self {
            editor: self.editor + (to.editor - self.editor) * t,
            panel: self.panel + (to.panel - self.panel) * t,
        }
    }
}

/// What times a sidebar change.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum DockTiming {
    /// The motion's own curve: 700 ms ease-out cubic, or the 150 ms linear
    /// cross-fade with reduced motion.
    Own,
    /// The tray's deck glide, counted from where the glide was when the
    /// door was taken, so the sidebars arrive with the deck.
    Tray { open: bool, glide_from: f32 },
}

/// The sidebars' motion: each change runs from where the editor and the
/// actions panel are drawn to where the new state puts them.
#[derive(Debug)]
pub(super) struct DockMotion {
    /// Runs from 0 to 1 over a change timed by [`DockTiming::Own`].
    pub(super) animation: iced::Animation<bool>,
    pub(super) timing: DockTiming,
    pub(super) animating: bool,
    /// The change's progress at the last frame.
    pub(super) progress: f32,
    pub(super) from: SidebarPresence,
    pub(super) to: SidebarPresence,
}

impl DockMotion {
    pub(super) fn settled(presence: SidebarPresence) -> Self {
        Self {
            animation: iced::Animation::new(true),
            timing: DockTiming::Own,
            animating: false,
            progress: 1.0,
            from: presence,
            to: presence,
        }
    }

    pub(super) fn presence(&self) -> SidebarPresence {
        self.from.mix(self.to, self.progress)
    }

    /// The editor and the panel trade places: the panel stays drawn in its
    /// place while the editor slides over it or off it.
    pub(super) fn swaps(&self) -> bool {
        (self.to.editor > self.from.editor && self.to.panel < self.from.panel)
            || (self.to.editor < self.from.editor && self.to.panel > self.from.panel)
    }

    pub(super) fn progress_at(&self, now: Instant, tray: &ContainerMotion) -> f32 {
        if !self.animating {
            return 1.0;
        }
        match self.timing {
            DockTiming::Own => self.animation.interpolate(0.0_f32, 1.0_f32, now),
            DockTiming::Tray { open, glide_from } => {
                let glide = tray_stage(tray.at(now), false).deck_glide;
                let done = if open {
                    (1.0 - glide_from > f32::EPSILON)
                        .then(|| (glide - glide_from) / (1.0 - glide_from))
                } else {
                    (glide_from > f32::EPSILON).then(|| (glide_from - glide) / glide_from)
                };
                done.unwrap_or(1.0).clamp(0.0, 1.0)
            }
        }
    }

    pub(super) fn is_animating(&self, now: Instant, tray: &ContainerMotion) -> bool {
        self.animating
            && match self.timing {
                DockTiming::Own => self.animation.is_animating(now),
                DockTiming::Tray { .. } => tray.is_animating(now),
            }
    }
}

/// The tray's whole motion: open or close, end to end (also the set-up
/// flow's Choose to Configure step, `setup_enter_frame`).
pub(crate) const TRAY_MOTION: Duration = Duration::from_millis(700);
/// Reduced motion's linear cross-fade.
pub(crate) const TRAY_REDUCED_MOTION: Duration = Duration::from_millis(150);
/// How far the tray rises as it fades.
pub(super) const TRAY_RISE: f32 = 8.0;

/// Container-tray motion. It is separate from
/// the editor/actions dock: one linear timeline from closed (0) to open
/// (1), run over [`TRAY_MOTION`], or [`TRAY_REDUCED_MOTION`] with reduced
/// motion. A reversal continues from where the timeline is, at the same
/// rate, so a door out during the motion plays it back from that frame.
#[derive(Debug)]
pub(super) struct ContainerMotion {
    /// The end the timeline runs to.
    pub(super) open: bool,
    /// The timeline's value when this run started.
    pub(super) from: f32,
    pub(super) started: Option<Instant>,
    pub(super) duration: Duration,
    pub(super) animating: bool,
    /// The timeline's value at the last frame.
    pub(super) progress: f32,
    /// The deck's chassis at the end the current run left, captured when
    /// it started; the other end is the live layout.
    pub(super) anchor: Option<Rectangle>,
    /// For a close that reverses an opening still under way: the deck's
    /// chassis where that opening started and the glide at the reversal.
    /// The deck's home blends from that place to the live home as the glide
    /// runs back, as the sidebars do (`DockTiming::Tray`), so a home that
    /// moved with the reversal (the actions panel returning to its rail)
    /// never makes the deck jump.
    pub(super) returning_from: Option<(Rectangle, f32)>,
}

impl ContainerMotion {
    pub(super) fn settled(open: bool) -> Self {
        Self {
            open,
            from: f32::from(open),
            started: None,
            duration: TRAY_MOTION,
            animating: false,
            progress: f32::from(open),
            anchor: None,
            returning_from: None,
        }
    }

    /// The timeline's value at `now`.
    pub(super) fn at(&self, now: Instant) -> f32 {
        let Some(started) = self.started else {
            return self.from;
        };
        let step = now.saturating_duration_since(started).as_secs_f32()
            / self.duration.as_secs_f32().max(f32::EPSILON);
        if self.open {
            (self.from + step).min(1.0)
        } else {
            (self.from - step).max(0.0)
        }
    }

    pub(super) fn is_animating(&self, now: Instant) -> bool {
        let at = self.at(now);
        self.started.is_some() && if self.open { at < 1.0 } else { at > 0.0 }
    }

    /// Runs the timeline towards `open` from where it is at `now`.
    pub(super) fn go(&mut self, open: bool, now: Instant, duration: Duration) {
        self.from = self.at(now);
        self.progress = self.from;
        self.open = open;
        self.started = Some(now);
        self.duration = duration;
        self.animating = true;
    }
}

/// What the deck's settled place depends on besides the window and the
/// tray: whether the editor is pinned, the actions panel's tab and how far
/// each sidebar is in. The desk records them as each message arrives, so
/// the tray motion can start from where the deck was before the message
/// moved anything.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct DeckPlaceInputs {
    pub(super) pinned: bool,
    pub(super) action_tab: ActionTab,
    pub(super) presence: SidebarPresence,
    /// How far the deck has gone from its place without sidebars towards
    /// its place beside them: the sidebars' change, run on their curve.
    pub(super) reach: f32,
}

/// What the tray motion draws at one value of its timeline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TrayStage {
    /// 0 is the deck's place without the tray, 1 its tray-open place.
    pub(super) deck_glide: f32,
    pub(super) tray_alpha: f32,
    /// How far below its place the tray still is, in logical px.
    pub(super) tray_rise: f32,
}

/// The tray motion at `progress` of its timeline. The deck glides over
/// 160-600 ms and the tray fades in and rises 8 px over 350-700 ms.
/// Closing runs the same timeline back.
/// Reduced motion is a linear cross-fade with every end place drawn.
pub(super) fn tray_stage(progress: f32, reduced: bool) -> TrayStage {
    let progress = progress.clamp(0.0, 1.0);
    if reduced {
        return TrayStage {
            deck_glide: 1.0,
            tray_alpha: progress,
            tray_rise: 0.0,
        };
    }
    let elapsed = TRAY_MOTION.mul_f32(progress);
    let tray_alpha = ease_out_cubic(unit_between(elapsed, 350, 700));
    TrayStage {
        deck_glide: ease_out_cubic(unit_between(elapsed, 160, 600)),
        tray_alpha,
        tray_rise: TRAY_RISE * (1.0 - tray_alpha),
    }
}

#[derive(Debug)]
pub(super) struct PartMotion {
    pub(super) target: Option<String>,
    pub(super) animation: iced::Animation<bool>,
    pub(super) animating: bool,
    pub(super) progress: f32,
}

impl Default for PartMotion {
    fn default() -> Self {
        Self {
            target: None,
            animation: iced::Animation::new(false),
            animating: false,
            progress: 0.0,
        }
    }
}

#[derive(Debug)]
pub(super) struct NewTileMotion {
    pub(super) index: usize,
    pub(super) animation: iced::Animation<bool>,
    pub(super) progress: f32,
    pub(super) started: Instant,
    pub(super) reduced: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SetupStageFrame {
    pub(super) hero: Rectangle,
    pub(super) other_decks_opacity: f32,
    pub(super) caption_opacity: f32,
    pub(super) column_opacity: f32,
    pub(super) panels_opacity: f32,
    pub(super) affordances_opacity: f32,
    pub(super) flatten: f32,
}

pub(super) fn unit_between(elapsed: Duration, from_ms: u64, to_ms: u64) -> f32 {
    let offset = elapsed.saturating_sub(Duration::from_millis(from_ms));
    let span = Duration::from_millis(to_ms.saturating_sub(from_ms).max(1));
    (offset.as_secs_f32() / span.as_secs_f32()).clamp(0.0, 1.0)
}

pub(super) fn ease_out_cubic(value: f32) -> f32 {
    1.0 - (1.0 - value.clamp(0.0, 1.0)).powi(3)
}

pub(super) fn ease_in_cubic(value: f32) -> f32 {
    value.clamp(0.0, 1.0).powi(3)
}

pub(super) fn mix_rect(from: Rectangle, to: Rectangle, fraction: f32) -> Rectangle {
    let mix = |a: f32, b: f32| a + (b - a) * fraction;
    Rectangle::new(
        Point::new(mix(from.x, to.x), mix(from.y, to.y)),
        Size::new(mix(from.width, to.width), mix(from.height, to.height)),
    )
}

pub(super) fn setup_enter_frame(
    elapsed: Duration,
    chooser: Rectangle,
    configured: Rectangle,
    reduced: bool,
) -> SetupStageFrame {
    let glide = if reduced {
        1.0
    } else {
        ease_out_cubic(unit_between(elapsed, 160, 600))
    };
    let column = if reduced {
        unit_between(elapsed, 0, 150)
    } else {
        ease_out_cubic(unit_between(elapsed, 350, 700))
    };
    SetupStageFrame {
        hero: mix_rect(chooser, configured, glide),
        other_decks_opacity: if reduced {
            0.0
        } else {
            1.0 - unit_between(elapsed, 0, 250)
        },
        caption_opacity: 1.0 - unit_between(elapsed, 0, if reduced { 150 } else { 200 }),
        column_opacity: column,
        panels_opacity: 0.0,
        affordances_opacity: 0.0,
        flatten: glide,
    }
}

pub(super) fn setup_back_frame(
    elapsed: Duration,
    configured: Rectangle,
    chooser: Rectangle,
    reduced: bool,
) -> SetupStageFrame {
    let glide = if reduced {
        1.0
    } else {
        ease_out_cubic(unit_between(elapsed, 100, 550))
    };
    let ring = if reduced {
        unit_between(elapsed, 0, 150)
    } else {
        ease_out_cubic(unit_between(elapsed, 350, 700))
    };
    let column = 1.0
        - if reduced {
            unit_between(elapsed, 0, 150)
        } else {
            ease_out_cubic(unit_between(elapsed, 0, 250))
        };
    SetupStageFrame {
        hero: mix_rect(configured, chooser, glide),
        other_decks_opacity: ring,
        caption_opacity: ring,
        column_opacity: column,
        panels_opacity: 0.0,
        affordances_opacity: 0.0,
        flatten: 1.0 - glide,
    }
}

pub(super) fn setup_exit_frame(
    elapsed: Duration,
    stage: Rectangle,
    workbench: Rectangle,
    glide: bool,
) -> SetupStageFrame {
    let moved = if glide {
        ease_out_cubic(unit_between(elapsed, 80, 440))
    } else {
        1.0
    };
    SetupStageFrame {
        hero: mix_rect(stage, workbench, moved),
        other_decks_opacity: 0.0,
        caption_opacity: 0.0,
        column_opacity: 1.0 - unit_between(elapsed, 0, 120),
        panels_opacity: unit_between(elapsed, 280, 560),
        affordances_opacity: unit_between(elapsed, 440, 600),
        flatten: 1.0,
    }
}

pub(super) fn setup_return_frame(
    elapsed: Duration,
    workbench: Rectangle,
    chooser: Rectangle,
    reduced: bool,
) -> SetupStageFrame {
    if reduced {
        return SetupStageFrame {
            hero: chooser,
            other_decks_opacity: 1.0,
            caption_opacity: 1.0,
            column_opacity: 0.0,
            panels_opacity: 0.0,
            affordances_opacity: 0.0,
            flatten: 1.0,
        };
    }
    let moved = ease_in_cubic(unit_between(elapsed, 160, 520));
    SetupStageFrame {
        hero: mix_rect(workbench, chooser, moved),
        other_decks_opacity: unit_between(elapsed, 320, 600),
        caption_opacity: unit_between(elapsed, 520, 600),
        column_opacity: 0.0,
        panels_opacity: 1.0 - unit_between(elapsed, 40, 320),
        affordances_opacity: 1.0 - unit_between(elapsed, 0, 160),
        flatten: moved,
    }
}

pub(super) fn setup_return_face_opacities(elapsed: Duration) -> (f32, f32) {
    (
        1.0 - unit_between(elapsed, 160, 340),
        unit_between(elapsed, 340, 520),
    )
}

#[cfg(test)]
mod impl_tests;
