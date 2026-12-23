//! Live face tables and their decoded images.
//! `tests` holds face-cache tests by responsibility.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::time::{Duration, Instant};

use myxstream_ipc::dto::deck::common::DeviceId;
use myxstream_ipc::dto::deck::live::{LiveTouchPoints, LiveTriggerFeedback, LiveTriggerOutcome};
use myxstream_ipc::types::{Digest, Id, Revision};
use myxstream_widgets::deck::FaceImage;
use myxstream_widgets::deck::carousel::compose::FaceSpec;

use super::DrawnSlots;

const RECENT_FACE_LIMIT: usize = 64;
/// The Neo Infobar's slot key in a held table.
const INFOBAR_SLOT: &str = "infobar:0";
const FACE_READY_BOUND: Duration = Duration::from_millis(400);

/// One slot as a table draws it ([`FaceCache::drawn_view`]).
type DrawnSlot<'a> = (
    &'a str,
    Option<&'a Id>,
    Option<&'a Digest>,
    Option<LiveTouchPoints>,
    Option<LiveTriggerFeedback>,
);

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct FaceSlot {
    pub(super) control_id: Option<Id>,
    pub(super) fingerprint: Option<Digest>,
    /// Last decoded image for the same deployed control, retained while a
    /// replacement fingerprint is decoding, or carried while the deck
    /// reports the control without a fingerprint.
    pub(super) previous_fingerprint: Option<Digest>,
    /// The carried image reached its expiry bound on the shown page: the
    /// slot draws its text fallback, but the digest is kept as the slot's
    /// last good face for the page's next visit.
    pub(super) carry_expired: bool,
    /// The Infobar slot's touch points as deckd lights them
    /// (`touchPoints`); `None` on every other slot.
    pub(super) touch_points: Option<LiveTouchPoints>,
    /// A dial Action Trigger's one-shot answer signal.
    pub(super) trigger_feedback: Option<LiveTriggerFeedback>,
}

impl FaceSlot {
    /// The deck reports the control but no face yet
    /// (its provider has not presented), and the same control's last image
    /// on this page is carried in its place.
    fn carried(&self) -> bool {
        self.fingerprint.is_none()
            && self.control_id.is_some()
            && self.previous_fingerprint.is_some()
    }

    /// A carried image the canvas draws: within the bound of this visit.
    fn carry_shown(&self) -> bool {
        self.carried() && !self.carry_expired
    }
}

/// What a table was composed from and how the canvas draws it.
#[derive(Clone, Copy, Debug)]
pub(super) struct TableContext {
    /// The desk clock when the table is applied.
    pub(super) now: Instant,
    /// Its `composedRevision`.
    pub(super) composed: Revision,
    /// The slots the canvas draws for this device.
    pub(super) drawn: DrawnSlots,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum AcceptedBy {
    Frame,
    Deadline,
    #[default]
    None,
}

impl AcceptedBy {
    #[cfg(feature = "instrument")]
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Frame => "frame",
            Self::Deadline => "deadline",
            Self::None => "none",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct FaceReadyStatus {
    pub(super) held: bool,
    pub(super) complete: bool,
    pub(super) latched: bool,
    pub(super) accepted_by: AcceptedBy,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum DeadlineChange {
    Arm(Instant),
    Cancel,
    None,
}

/// The carry bound of the page whose tables the canvas shows: one visit at
/// a time, drawn slots only. It starts when
/// the page is shown with an awaiting drawn slot, or with its first such
/// table this visit, and resets when another page's table is applied or a
/// table settles live. Within it a carried image counts as resolved; it
/// ends 400 ms after it started, or at a second awaiting table of another
/// composition revision (a resend of the same composition is the same
/// table).
#[derive(Clone, Debug)]
struct Visit {
    page: String,
    since: Option<Instant>,
    revision: Option<Revision>,
    tables: u8,
    expired: bool,
}

#[derive(Debug, Default)]
struct Arrival {
    page: Option<String>,
    drawn: DrawnSlots,
    arrived_at: Option<Instant>,
    incomplete_table_seen: bool,
    timer_armed: bool,
    latched: bool,
    accepted_by: AcceptedBy,
}

#[derive(Clone, Debug)]
struct TriggerAnimation {
    control_id: Id,
    signal: LiveTriggerFeedback,
    started_at: Instant,
}

/// What the app last saw of one dial's Trigger signal: the deployed control
/// and its sequence, `None` while no answer is signalled.
#[derive(Clone, Debug, Eq, PartialEq)]
struct TriggerSeen {
    control_id: Option<Id>,
    seq: Option<myxstream_ipc::types::Count>,
}

/// The live state a Trigger baseline belongs to: the deck link's connection,
/// the device's connection generation and the live profile. A change of any
/// rebuilds the dials' live state, so their next signals are baselines.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct TriggerScope {
    link: Option<myxstream_ipc::client::Generation>,
    device: Option<myxstream_ipc::types::Count>,
    profile: Option<Id>,
}

impl TriggerScope {
    /// The scope of a live table `live` read on the deck link `link`'s
    /// current connection.
    pub(super) fn of(
        link: &crate::app::DeckLinkState,
        live: Option<&crate::model::deck::LiveFaces>,
    ) -> Self {
        Self {
            link: link.handle().map(crate::links::deck::Handle::generation),
            device: live.map(|faces| faces.generation),
            // clone: the baseline scope owns the live profile identity.
            profile: live.and_then(|faces| faces.profile_id.clone()),
        }
    }
}

/// One frame of a dial Trigger's answer as the mirror draws it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct TriggerSample {
    /// Left, press or right as 0, 1 or 2.
    pub(super) slot: u8,
    /// The device's scale percentage (100 at rest).
    pub(super) scale: u16,
    /// The device's offset in device pixels.
    pub(super) offset_x: i8,
}

/// One coherent cache for the device's published face tables and images.
#[derive(Debug, Default)]
pub(super) struct FaceCache {
    signature: String,
    device: Option<DeviceId>,
    images: HashMap<Digest, FaceImage>,
    current_slots: BTreeMap<String, FaceSlot>,
    slots_by_page: BTreeMap<String, BTreeMap<String, FaceSlot>>,
    /// Orders raster snapshots taken when a table arrives and after its faces decode.
    table_generations: BTreeMap<String, u64>,
    recency: VecDeque<Digest>,
    page: Option<String>,
    arrival: Arrival,
    reapply: bool,
    /// The newest table changed only resolved face fingerprints on the same
    /// controls. The live front can swap those slot images without rebuilding
    /// the held carousel plane.
    incremental: bool,
    decode_failures: BTreeSet<Digest>,
    visit: Option<Visit>,
    table_revisions: BTreeMap<String, Revision>,
    /// Held pages whose Infobar face draws a page context (display name,
    /// number, page count) that has changed since their table.
    stale_infobars: BTreeSet<String>,
    /// Held slots, by page, whose control or background the layout has
    /// changed since their page's table: their images show
    /// what the edit replaced.
    stale_slots: BTreeMap<String, BTreeSet<String>>,
    /// GUI-local Trigger animations, started only when a dial's one-shot
    /// sequence changes after the app has seen that dial.
    trigger_animations: BTreeMap<(String, String), TriggerAnimation>,
    /// The baseline of each dial's Trigger signal, by page and slot key.
    trigger_seen: BTreeMap<(String, String), TriggerSeen>,
    /// The live state [`Self::trigger_seen`] belongs to.
    trigger_scope: TriggerScope,
    #[cfg(test)]
    decoded_count: usize,
}

impl FaceCache {
    pub(super) fn begin(&mut self, device: DeviceId) -> bool {
        if self.device.as_ref() == Some(&device) {
            return false;
        }
        self.clear();
        self.device = Some(device);
        true
    }

    pub(super) fn signature_changed(&mut self, signature: &str) -> bool {
        if self.signature == signature {
            return false;
        }
        self.signature.clear();
        self.signature.push_str(signature);
        true
    }

    /// Applies the newest table immediately, before any missing PNGs decode.
    /// Returns whether what the page draws changed: a slot's control, or
    /// the image it renders (an unchanged page keeps
    /// its raster, so a moving plane is not re-warped for nothing).
    ///
    /// A slot the deck reports with its control but
    /// no fingerprint is unresolved, not blank. When this page's previous
    /// table had the same control there with a good image, that image is
    /// carried. A changed control carries nothing (the text fallback is the
    /// truth); a slot with neither control nor fingerprint clears as before.
    /// Carried images are drawn only within the visit's bound ([`Visit`]).
    pub(super) fn apply_table(
        &mut self,
        signature: &str,
        current: &BTreeSet<Digest>,
        mut slots: BTreeMap<String, FaceSlot>,
        page: Option<String>,
        table: TableContext,
    ) -> bool {
        if signature != self.signature {
            return false;
        }
        let awaits = Self::awaits(&slots, table.drawn);
        let expired = page
            .as_deref()
            .is_some_and(|page| self.visit_table(page, awaits, table));
        let previous = page
            .as_deref()
            .and_then(|page| self.slots_by_page.get(page));
        if let Some(previous) = previous {
            for (key, slot) in &mut slots {
                if slot.fingerprint.is_none() && slot.control_id.is_none() {
                    continue;
                }
                let same_control = previous
                    .get(key)
                    .filter(|previous| previous.control_id == slot.control_id);
                slot.previous_fingerprint = same_control
                    .and_then(|previous| self.last_good(previous))
                    .cloned();
                slot.carry_expired = expired && slot.fingerprint.is_none();
                // While the Infobar awaits a presentation
                // of the same control (a live edit re-announced it), the slot
                // keeps the touch-point colour last reported for that control
                // instead of falling back to the accent rule.
                if slot.fingerprint.is_none() && slot.touch_points.is_none() {
                    slot.touch_points = same_control.and_then(|previous| previous.touch_points);
                }
            }
        }
        let incremental = previous.is_some_and(|previous| {
            previous.len() == slots.len()
                && previous.iter().all(|(key, before)| {
                    slots.get(key).is_some_and(|after| {
                        let stable_blank = before.control_id.is_none()
                            && before.fingerprint.is_none()
                            && after.control_id.is_none()
                            && after.fingerprint.is_none();
                        before.control_id == after.control_id
                            && before.touch_points == after.touch_points
                            && before.trigger_feedback == after.trigger_feedback
                            && (stable_blank
                                || (before.fingerprint.is_some()
                                    && after.fingerprint.as_ref().is_some_and(|fingerprint| {
                                        !self.decode_failures.contains(fingerprint)
                                    })))
                    })
                })
                && previous.iter().any(|(key, before)| {
                    slots
                        .get(key)
                        .is_some_and(|after| before.fingerprint != after.fingerprint)
                })
        });
        // Both tables iterate in slot-key order; an absent slot and an
        // empty one without a face draw the same.
        let changed =
            previous.is_none_or(|previous| self.drawn_view(previous) != self.drawn_view(&slots));
        // A newly announced digest is not drawn until its PNG decodes, so
        // `changed` can still be false here. Preserve the table-level class
        // for the decode completion that makes the new slot image visible.
        self.incremental = incremental;
        if let Some(page) = page.as_deref() {
            self.record_trigger_edges(page, &slots, table.now);
        }
        self.current_slots.clone_from(&slots);
        self.page.clone_from(&page);
        if let Some(page) = page {
            // clone: the generation, revision and slot maps all own the page id.
            let generation = self.table_generations.entry(page.clone()).or_default();
            *generation = generation.saturating_add(1);
            // clone: as above.
            self.table_revisions.insert(page.clone(), table.composed);
            self.stale_infobars.remove(&page);
            self.stale_slots.remove(&page);
            self.slots_by_page.insert(page, slots);
        }
        self.evict(current);
        changed
    }

    /// Starts an animation for each dial whose signal changed since the app
    /// last saw that dial with the same control. The first sight of a dial,
    /// or of a newly deployed control on it, is only a baseline, as
    /// `busyPresses` is.
    fn record_trigger_edges(
        &mut self,
        page: &str,
        slots: &BTreeMap<String, FaceSlot>,
        now: Instant,
    ) {
        for (slot_key, slot) in slots {
            // clone: the baseline and animation indexes own the slot key beyond this table borrow.
            let key = (page.to_owned(), slot_key.clone());
            let seen = TriggerSeen {
                // clone: the baseline owns the deployed identity beyond this table.
                control_id: slot.control_id.clone(),
                seq: slot.trigger_feedback.map(|signal| signal.seq),
            };
            let edge = self.trigger_seen.get(&key).is_some_and(|before| {
                before.control_id == seen.control_id && seen.seq.is_some() && before.seq != seen.seq
            });
            match (slot.control_id.as_ref(), slot.trigger_feedback) {
                (Some(control_id), Some(signal)) if edge => {
                    self.trigger_animations.insert(
                        // clone: both indexes key the same dial.
                        key.clone(),
                        TriggerAnimation {
                            // clone: the animation verifies the authored identity on later draws.
                            control_id: control_id.clone(),
                            signal,
                            started_at: now,
                        },
                    );
                }
                (Some(control_id), Some(_))
                    if self
                        .trigger_animations
                        .get(&key)
                        .is_some_and(|animation| &animation.control_id == control_id) => {}
                _ => {
                    self.trigger_animations.remove(&key);
                }
            }
            self.trigger_seen.insert(key, seen);
        }
    }

    /// Forgets every Trigger baseline and animation when the live state they
    /// belong to is rebuilt: a reconnect, the device reconnecting, or a
    /// profile change (`triggerFeedback`).
    pub(super) fn trigger_scope(&mut self, scope: TriggerScope) {
        if self.trigger_scope != scope {
            self.forget_trigger_baselines();
            self.trigger_scope = scope;
        }
    }

    /// Forgets every Trigger baseline and animation: the app switched the
    /// device it shows.
    pub(super) fn forget_trigger_baselines(&mut self) {
        self.trigger_seen.clear();
        self.trigger_animations.clear();
    }

    /// Whether a drawn slot names a control without a fingerprint.
    fn awaits(slots: &BTreeMap<String, FaceSlot>, drawn: DrawnSlots) -> bool {
        slots.iter().any(|(key, slot)| {
            drawn.contains_cache_key(key) && slot.control_id.is_some() && slot.fingerprint.is_none()
        })
    }

    /// Advances the shown page's carry bound for one table; returns whether
    /// it has ended.
    fn visit_table(&mut self, page: &str, awaits: bool, table: TableContext) -> bool {
        if self.visit.as_ref().is_none_or(|visit| visit.page != page) {
            // Another page's table: the bound restarts with this visit.
            self.begin_visit(page, None);
        }
        let Some(visit) = self.visit.as_mut() else {
            return false;
        };
        if !awaits {
            // The page settles live: nothing awaits, the bound resets.
            visit.since = None;
            visit.revision = None;
            visit.tables = 0;
            visit.expired = false;
            return false;
        }
        let since = *visit.since.get_or_insert(table.now);
        if visit.revision != Some(table.composed) {
            visit.revision = Some(table.composed);
            visit.tables = visit.tables.saturating_add(1);
        }
        visit.expired |=
            visit.tables >= 2 || table.now.saturating_duration_since(since) >= FACE_READY_BOUND;
        visit.expired
    }

    /// Starts `page`'s visit: its kept faces may be carried again.
    fn begin_visit(&mut self, page: &str, since: Option<Instant>) {
        self.visit = Some(Visit {
            page: page.to_owned(),
            since,
            revision: None,
            tables: 0,
            expired: false,
        });
        if let Some(slots) = self.slots_by_page.get_mut(page) {
            for slot in slots.values_mut() {
                slot.carry_expired = false;
            }
        }
        if self.page.as_deref() == Some(page) {
            for slot in self.current_slots.values_mut() {
                slot.carry_expired = false;
            }
        }
    }

    /// The canvas shows `page` (an arrival): a held table with an awaiting
    /// drawn slot starts the bound now.
    fn show_page(&mut self, page: &str, drawn: DrawnSlots, now: Instant) {
        if self.visit.as_ref().is_some_and(|visit| visit.page == page) {
            return;
        }
        let awaits = self
            .slots_by_page
            .get(page)
            .is_some_and(|slots| Self::awaits(slots, drawn));
        self.begin_visit(page, awaits.then_some(now));
    }

    /// The slot's last good face: its own decoded image, else the one it
    /// carried or kept (even past the bound: it is kept for the next visit).
    fn last_good<'a>(&self, slot: &'a FaceSlot) -> Option<&'a Digest> {
        slot.fingerprint
            .as_ref()
            .filter(|digest| self.images.contains_key(*digest))
            .or_else(|| {
                slot.previous_fingerprint
                    .as_ref()
                    .filter(|digest| self.images.contains_key(*digest))
            })
    }

    /// Populates the digest cache even for a decode whose table is stale.
    pub(super) fn apply_decoded(
        &mut self,
        current: &BTreeSet<Digest>,
        decoded: HashMap<Digest, FaceImage>,
    ) {
        #[cfg(test)]
        {
            self.decoded_count = self.decoded_count.saturating_add(decoded.len());
        }
        for (digest, face) in decoded {
            self.recency.retain(|value| value != &digest);
            // clone: recency and the image map both own the cache key.
            self.recency.push_back(digest.clone());
            self.images.insert(digest, face);
        }
        self.evict(current);
    }

    fn evict(&mut self, current: &BTreeSet<Digest>) {
        let held = self
            .slots_by_page
            .values()
            .flat_map(BTreeMap::values)
            .flat_map(|slot| {
                [
                    slot.fingerprint.as_ref(),
                    slot.previous_fingerprint.as_ref(),
                ]
                .into_iter()
                .flatten()
            })
            .collect::<BTreeSet<_>>();
        let recent = self
            .recency
            .iter()
            .rev()
            .filter(|digest| !current.contains(*digest) && !held.contains(*digest))
            .take(RECENT_FACE_LIMIT)
            .cloned()
            .collect::<BTreeSet<_>>();
        self.images.retain(|digest, _| {
            current.contains(digest) || held.contains(digest) || recent.contains(digest)
        });
        self.recency
            .retain(|digest| self.images.contains_key(digest));
    }

    pub(super) fn retain_pages(&mut self, pages: &[&str]) {
        self.slots_by_page
            .retain(|page, _| pages.contains(&page.as_str()));
        self.table_revisions
            .retain(|page, _| pages.contains(&page.as_str()));
        self.stale_infobars
            .retain(|page| pages.contains(&page.as_str()));
        self.stale_slots
            .retain(|page, _| pages.contains(&page.as_str()));
        if self
            .visit
            .as_ref()
            .is_some_and(|visit| !pages.contains(&visit.page.as_str()))
        {
            self.visit = None;
        }
        self.table_generations
            .retain(|page, _| pages.contains(&page.as_str()));
        if self
            .page
            .as_deref()
            .is_some_and(|page| !pages.contains(&page))
        {
            self.current_slots.clear();
            self.page = None;
        }
    }

    /// Whether `page`'s held table names another control at `slot` than
    /// `authored`, the one the desk's layout puts there: an edit
    /// across pages (Copy to all other pages) replaced it, and deckd
    /// refreshes only the table of the page it shows. Such a slot's live
    /// face is gone (see [`Self::face`]); the page's other slots keep theirs.
    ///
    /// A held Infobar that draws a control is superseded too once its page
    /// context changed ([`Self::supersede_infobars`]), and any slot whose
    /// control or background the layout changed ([`Self::supersede_slots`]),
    /// until the page's next table.
    pub(super) fn superseded(&self, slot: &str, page: &str, authored: Option<&Id>) -> bool {
        self.slots_by_page.get(page).is_some_and(|slots| {
            let held = slots.get(slot).and_then(|held| held.control_id.as_ref());
            held != authored
                || (slot == INFOBAR_SLOT && held.is_some() && self.stale_infobars.contains(page))
                || self
                    .stale_slots
                    .get(page)
                    .is_some_and(|stale| stale.contains(slot))
        })
    }

    /// Marks `slots` of the held `page` superseded: the layout at stream
    /// revision `model` changed their control or the background beneath
    /// them, and deckd refreshes only the table of the page it shows
    /// (another client's edit, a copy across pages). A table
    /// composed at or after `model` already draws the change, so a page
    /// whose table outran the model is not marked.
    pub(super) fn supersede_slots(&mut self, page: &str, slots: &[String], model: Revision) {
        if slots.is_empty()
            || !self.slots_by_page.contains_key(page)
            || self
                .table_revisions
                .get(page)
                .is_some_and(|composed| *composed >= model)
        {
            return;
        }
        self.stale_slots
            .entry(page.to_owned())
            .or_default()
            .extend(slots.iter().cloned()); // clone: the marks own their slot keys.
    }

    /// Marks the held Infobars of `pages`, whose display name, number or
    /// page count changed, as drawn from a superseded context.
    pub(super) fn supersede_infobars(&mut self, pages: &[&str], model: Revision) {
        for page in pages {
            if self.slots_by_page.contains_key(*page)
                && self
                    .table_revisions
                    .get(*page)
                    .is_none_or(|composed| *composed < model)
            {
                self.stale_infobars.insert((*page).to_owned());
            }
        }
    }

    /// Marks every held slot on every page except the supplied deckd live
    /// page as superseded after the deck palette identity changes. `None`
    /// spares no page. The next table clears marks through [`Self::apply_table`].
    pub(super) fn supersede_pages(&mut self, except: Option<&str>) {
        for (page, slots) in &self.slots_by_page {
            if except == Some(page.as_str()) {
                continue;
            }
            self.stale_slots
                .entry(page.clone()) // clone: the stale map owns the held page identity.
                .or_default()
                .extend(slots.keys().cloned()); // clone: each mark owns its slot key.
        }
    }

    pub(super) fn clear_pages_and_invalidate(&mut self) -> bool {
        self.current_slots.clear();
        self.slots_by_page.clear();
        self.visit = None;
        self.table_revisions.clear();
        self.stale_infobars.clear();
        self.stale_slots.clear();
        self.trigger_animations.clear();
        self.trigger_seen.clear();
        self.table_generations.clear();
        self.signature.clear();
        self.page = None;
        self.reapply = true;
        self.reset_arrival()
    }

    pub(super) fn reset_arrival(&mut self) -> bool {
        let armed = self.arrival.timer_armed;
        self.arrival = Arrival::default();
        armed
    }

    pub(super) fn take_reapply(&mut self) -> bool {
        std::mem::take(&mut self.reapply)
    }

    /// Returns a decoded held face only while deployed and authored identities agree.
    pub(super) fn face(
        &self,
        slot: &str,
        page: &str,
        control_id: Option<&Id>,
    ) -> Option<&FaceImage> {
        let held = self.slots_by_page.get(page)?.get(slot)?;
        if held.control_id.as_ref() != control_id {
            return None;
        }
        self.rendered_fingerprint(held)
            .and_then(|digest| self.images.get(digest))
    }

    /// The slot's own decoded face only: never an image carried over an
    /// awaiting slot or retained while a new digest decodes. The
    /// editor tile takes this, so a stand-in can never pass for the edited
    /// control's live face.
    ///
    /// With it comes the `composedRevision` of the table that published the
    /// face, so the editor can tell its own edit's face.
    pub(super) fn resolved_face(
        &self,
        slot: &str,
        page: &str,
        control_id: Option<&Id>,
    ) -> Option<(&FaceImage, Revision)> {
        let held = self.slots_by_page.get(page)?.get(slot)?;
        if held.control_id.as_ref() != control_id {
            return None;
        }
        let face = held
            .fingerprint
            .as_ref()
            .and_then(|digest| self.images.get(digest))?;
        Some((face, *self.table_revisions.get(page)?))
    }

    pub(super) fn current_face(&self, slot: &str) -> Option<&FaceImage> {
        self.current_slots
            .get(slot)
            .and_then(|slot| self.rendered_fingerprint(slot))
            .and_then(|digest| self.images.get(digest))
    }

    /// What a table draws, slot by slot: control, rendered image and the
    /// Infobar's touch points (the composed bar lights them).
    fn drawn_view<'a>(&'a self, table: &'a BTreeMap<String, FaceSlot>) -> Vec<DrawnSlot<'a>> {
        table
            .iter()
            .map(|(key, slot)| {
                (
                    key.as_str(),
                    slot.control_id.as_ref(),
                    self.rendered_fingerprint(slot),
                    slot.touch_points,
                    slot.trigger_feedback,
                )
            })
            .filter(|(_, control, face, touch_points, trigger_feedback)| {
                control.is_some()
                    || face.is_some()
                    || touch_points.is_some()
                    || trigger_feedback.is_some()
            })
            .collect()
    }

    fn rendered_fingerprint<'a>(&self, slot: &'a FaceSlot) -> Option<&'a Digest> {
        let Some(fingerprint) = slot.fingerprint.as_ref() else {
            return slot
                .carry_shown()
                .then_some(slot.previous_fingerprint.as_ref())
                .flatten()
                .filter(|digest| self.images.contains_key(*digest));
        };
        if self.images.contains_key(fingerprint) {
            return Some(fingerprint);
        }
        (!self.decode_failures.contains(fingerprint))
            .then_some(slot.previous_fingerprint.as_ref())
            .flatten()
    }

    pub(super) fn evaluate(
        &mut self,
        page: &str,
        drawn: DrawnSlots,
        now: Instant,
        table_arrived: bool,
    ) -> DeadlineChange {
        let changed = self.arrival.page.as_deref() != Some(page) || self.arrival.drawn != drawn;
        let cancelled = changed && self.reset_arrival();
        if changed {
            self.show_page(page, drawn, now);
            self.arrival.page = Some(page.to_owned());
            self.arrival.drawn = drawn;
            self.arrival.arrived_at = Some(now);
        }
        if self.arrival.latched {
            return if cancelled {
                DeadlineChange::Cancel
            } else {
                DeadlineChange::None
            };
        }

        let held = self.held(page);
        let current = self.page.as_deref() == Some(page);
        let complete =
            drawn.is_empty() || (current && held && self.table_complete_for(page, drawn));
        if complete {
            self.arrival.latched = true;
            self.arrival.accepted_by = AcceptedBy::Frame;
            return self.disarm(cancelled);
        }
        if current && held && table_arrived {
            if self.arrival.incomplete_table_seen {
                self.arrival.latched = true;
                self.arrival.accepted_by = AcceptedBy::Frame;
                return self.disarm(cancelled);
            }
            self.arrival.incomplete_table_seen = true;
        }
        let arrived_at = self.arrival.arrived_at.unwrap_or(now);
        if now.saturating_duration_since(arrived_at) >= FACE_READY_BOUND {
            self.arrival.latched = true;
            self.arrival.accepted_by = AcceptedBy::Deadline;
            return self.disarm(cancelled);
        }

        if self.arrival.timer_armed {
            DeadlineChange::None
        } else {
            self.arrival.timer_armed = true;
            let deadline = arrived_at + FACE_READY_BOUND;
            DeadlineChange::Arm(deadline)
        }
    }

    fn disarm(&mut self, cancelled: bool) -> DeadlineChange {
        if self.arrival.timer_armed || cancelled {
            self.arrival.timer_armed = false;
            DeadlineChange::Cancel
        } else {
            DeadlineChange::None
        }
    }

    pub(super) fn status(&self, page: &str, drawn: DrawnSlots) -> FaceReadyStatus {
        let held = self.held(page);
        FaceReadyStatus {
            held,
            complete: drawn.is_empty()
                || (self.page.as_deref() == Some(page)
                    && held
                    && self.table_complete_for(page, drawn)),
            latched: self.arrival.page.as_deref() == Some(page) && self.arrival.latched,
            accepted_by: if self.arrival.page.as_deref() == Some(page) {
                self.arrival.accepted_by
            } else {
                AcceptedBy::None
            },
        }
    }

    fn table_complete_for(&self, page: &str, drawn: DrawnSlots) -> bool {
        self.slots_by_page.get(page).is_some_and(|slots| {
            slots.iter().all(|(key, slot)| {
                slot.control_id.is_none()
                    || !drawn.contains_cache_key(key)
                    || slot
                        .fingerprint
                        .as_ref()
                        .or_else(|| {
                            // A carried image resolves the slot.
                            slot.carry_shown()
                                .then_some(slot.previous_fingerprint.as_ref())
                                .flatten()
                        })
                        .is_some_and(|digest| self.images.contains_key(digest))
            })
        })
    }

    /// Ends the shown page's carry bound once 400 ms have passed since it
    /// started: its carried slots draw their honest text fallback. Only the
    /// shown page expires, and its digests are kept for the next visit.
    /// Returns the page whose faces changed.
    pub(super) fn expire_carries(&mut self, now: Instant) -> Vec<String> {
        let Some(visit) = self.visit.as_mut() else {
            return Vec::new();
        };
        let Some(since) = visit.since else {
            return Vec::new();
        };
        if visit.expired || now.saturating_duration_since(since) < FACE_READY_BOUND {
            return Vec::new();
        }
        visit.expired = true;
        // clone: the caller names the page whose faces changed.
        let page = visit.page.clone();
        if let Some(slots) = self.slots_by_page.get_mut(&page) {
            for slot in slots.values_mut().filter(|slot| slot.carried()) {
                slot.carry_expired = true;
            }
        }
        if self.page.as_deref() == Some(page.as_str()) {
            for slot in self
                .current_slots
                .values_mut()
                .filter(|slot| slot.carried())
            {
                slot.carry_expired = true;
            }
        }
        vec![page]
    }

    /// When the shown page's carry bound ends.
    pub(super) fn next_carry_deadline(&self) -> Option<Instant> {
        self.visit
            .as_ref()
            .filter(|visit| !visit.expired)
            .and_then(|visit| visit.since)
            .map(|since| since + FACE_READY_BOUND)
    }

    /// The text-fallback slots a composed page face draws because the deck
    /// reports their control awaiting its provider, on the shown page within
    /// its bound (`unresolved`). The face spec holds only the slots
    /// the canvas draws. A face that failed to decode, a slot whose deployed
    /// control differs, or an awaiting slot past the bound is not counted:
    /// its fallback is the truth and never pins a raster.
    pub(super) fn awaiting_fallbacks(&self, spec: &FaceSpec, page: &str) -> u8 {
        let Some(slots) = self.slots_by_page.get(page) else {
            return 0;
        };
        if self
            .visit
            .as_ref()
            .is_none_or(|visit| visit.page != page || visit.expired)
        {
            return 0;
        }
        let awaiting = |key: String| {
            slots
                .get(&key)
                .is_some_and(|slot| slot.control_id.is_some() && slot.fingerprint.is_none())
        };
        let keys = spec
            .keys
            .iter()
            .enumerate()
            .filter(|(index, key)| {
                !key.empty && key.face.is_none() && awaiting(format!("key:{index}"))
            })
            .count();
        let zones = spec.strip.as_ref().map_or(0, |strip| {
            strip
                .zones
                .iter()
                .enumerate()
                .filter(|(index, zone)| {
                    zone.occupied && zone.face.is_none() && awaiting(format!("dial:{index}"))
                })
                .count()
        });
        u8::try_from(keys.saturating_add(zones)).unwrap_or(u8::MAX)
    }

    /// The held table's control per slot for `page`, as one value: a raster
    /// composed from another control set may be replaced whatever its
    /// resolved-slot count.
    pub(super) fn control_signature(&self, page: &str) -> u64 {
        let mut hasher = DefaultHasher::new();
        if let Some(slots) = self.slots_by_page.get(page) {
            // An empty slot and an absent one hold the same (no) control.
            for (key, control) in slots
                .iter()
                .filter_map(|(key, slot)| slot.control_id.as_ref().map(|control| (key, control)))
            {
                key.hash(&mut hasher);
                control.as_str().hash(&mut hasher);
            }
        }
        hasher.finish()
    }

    /// Slots of the held table for `page` that draw a carried image.
    #[cfg(any(test, feature = "instrument"))]
    pub(super) fn carried_count(&self, page: &str) -> usize {
        self.slots_by_page.get(page).map_or(0, |slots| {
            slots
                .values()
                .filter(|slot| {
                    slot.carry_shown()
                        && slot
                            .previous_fingerprint
                            .as_ref()
                            .is_some_and(|digest| self.images.contains_key(digest))
                })
                .count()
        })
    }

    /// The touch points `page`'s held table reports for `slot` while it
    /// holds the authored control (the rule of [`Self::face`]).
    pub(super) fn touch_points(
        &self,
        slot: &str,
        page: &str,
        control_id: Option<&Id>,
    ) -> Option<LiveTouchPoints> {
        self.slots_by_page
            .get(page)?
            .get(slot)
            .filter(|slot| slot.control_id.as_ref() == control_id)?
            .touch_points
    }

    /// The sample a held dial's mirror draws now, while the animation
    /// still names the authored control. Reduce motion draws none.
    pub(super) fn trigger_feedback(
        &self,
        slot: &str,
        page: &str,
        control_id: Option<&Id>,
        now: Instant,
        reduced_motion: bool,
    ) -> Option<TriggerSample> {
        if reduced_motion {
            return None;
        }
        let animation = self
            .trigger_animations
            .get(&(page.to_owned(), slot.to_owned()))?;
        if Some(&animation.control_id) != control_id {
            return None;
        }
        let (scale, offset_x) = myxstream_actions::presentation::trigger_sample(
            animation.signal.outcome == LiveTriggerOutcome::Failure,
            now.saturating_duration_since(animation.started_at),
        )?;
        Some(TriggerSample {
            slot: animation.signal.slot,
            scale,
            offset_x,
        })
    }

    /// Whether any Trigger answer is still before its rest sample, so the
    /// desk keeps its animation frames running.
    pub(super) fn trigger_feedback_animating(&self, now: Instant) -> bool {
        self.trigger_animations.values().any(|animation| {
            myxstream_actions::presentation::trigger_sample(
                animation.signal.outcome == LiveTriggerOutcome::Failure,
                now.saturating_duration_since(animation.started_at),
            )
            .is_some()
        })
    }

    pub(super) fn held(&self, page: &str) -> bool {
        self.slots_by_page.contains_key(page)
    }

    pub(super) fn table_generation(&self, page: &str) -> Option<u64> {
        self.table_generations.get(page).copied()
    }

    pub(super) fn advance_decoded_generation(&mut self) {
        if let Some(generation) = self
            .page
            .as_ref()
            .and_then(|page| self.table_generations.get_mut(page))
        {
            *generation = generation.saturating_add(1);
        }
    }

    pub(super) fn contains_image(&self, digest: &Digest) -> bool {
        self.images.contains_key(digest)
    }

    pub(super) fn decode_failed(&self, digest: &Digest) -> bool {
        self.decode_failures.contains(digest)
    }

    pub(super) fn mark_decode_failed(&mut self, digest: Digest) -> bool {
        self.decode_failures.insert(digest)
    }

    pub(super) fn device(&self) -> Option<&DeviceId> {
        self.device.as_ref()
    }

    pub(super) fn signature(&self) -> &str {
        &self.signature
    }

    pub(super) const fn incremental(&self) -> bool {
        self.incremental
    }

    pub(super) fn current_page(&self) -> Option<&str> {
        self.page.as_deref()
    }

    fn clear(&mut self) {
        let timer_armed = self.arrival.timer_armed;
        let reapply = self.reapply;
        *self = Self::default();
        self.arrival.timer_armed = timer_armed;
        self.reapply = reapply;
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod impl_tests;
