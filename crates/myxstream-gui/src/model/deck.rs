//! The Control Desk's typed mirror: `DeckStatus`, device types, devices, every device's
//! `AuthoringHead`, the authoring views fetched for shown devices, the icon
//! packs once listed, and the shown device's live faces (fingerprint →
//! image).
//!
//! As the audio mirror, every upsert and removal obeys the same per-entity
//! revision rule. Authoring views also use the daemon's revision to refuse a reply
//! older than the view shown. On a disconnect nothing
//! survives: [`DeckModel::clear`].

use std::collections::BTreeMap;

use myxstream_ipc::client::{EntityRevisions, Generation};
use myxstream_ipc::dto::deck::asset::{IconPackSummary, PackListResult};
use myxstream_ipc::dto::deck::authoring::{
    AuthoringResult, AuthoringState, CollectionHeader, ProfileState,
};
use myxstream_ipc::dto::deck::common::{AuthoringHead, DeviceId};
use myxstream_ipc::dto::deck::device::{DeviceState, DeviceType, FramesResult};
use myxstream_ipc::dto::deck::general::DeckSnapshot;
use myxstream_ipc::dto::deck::live::{FrameSource, LiveSlot};
use myxstream_ipc::dto::deck::notifications::DeckCoreNotification;
use myxstream_ipc::dto::deck::status::DeckStatus;
use myxstream_ipc::dto::deck::values::DialImage;
use myxstream_ipc::types::{Count, Digest, Id, PackageId, Revision};

use super::audio::upsert;

/// Which deck palette a GUI surface mirrors.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PaletteChoice {
    /// The live desktop theme's deck projection.
    Themed,
    /// The skin's constant neutral deck projection.
    Neutral,
}

/// Chooses the palette deckd uses for `device`.
///
/// Both inputs come from the same deckd snapshot or notification stream, so
/// previews never infer platform state or choose a colour themselves.
#[must_use]
pub fn palette_choice(status: Option<&DeckStatus>) -> PaletteChoice {
    if status.is_some_and(|status| status.parts().follow_theme && status.parts().desktop_theme) {
        PaletteChoice::Themed
    } else {
        PaletteChoice::Neutral
    }
}

/// An entity of the deck mirror, for the per-entity revision rule.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum DeckEntity {
    /// `DeckStatus`.
    Status,
    /// A device.
    Device(DeviceId),
    /// A device's `AuthoringHead`.
    Head(DeviceId),
    /// An icon pack.
    IconPack(PackageId),
}

/// One device's authoring view: the merge of its `deck.authoring.get`
/// replies and authoring mutation results.
///
/// Each part keeps the stream revision it was last taken from: the header
/// (collection, order, selections, context, catalogue revision) and every
/// profile on its own. A reply updates only the parts it is not older than
/// (per entity), so a head-change read of one
/// profile that a newer live edit of another overtook still lands, and
/// neither regresses the other.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AuthoringView {
    /// The newest stream revision merged into any part.
    pub revision: Revision,
    /// The deck configuration revision the header reflects.
    pub catalog_revision: Revision,
    /// The catalogue revision of the last content-bearing reply. A
    /// revision-only head advances the write baseline but not visible text.
    display_catalog_revision: Revision,
    /// The collection header, or `None` when the deck is not set up.
    pub collection: Option<CollectionHeader>,
    /// The profiles, in `profileOrder`.
    pub profiles: Vec<ProfileState>,
    header_revision: Revision,
    profile_revisions: BTreeMap<Id, Revision>,
    /// The head whose content the held header and profiles describe.
    content_head: Option<AuthoringHead>,
    /// The content-changing head a read is expected to satisfy.
    pending_head: Option<AuthoringHead>,
}

/// One authoring reply, as the view merges it.
struct Reply {
    revision: Revision,
    catalog_revision: Revision,
    collection: Option<CollectionHeader>,
    profiles: Vec<ProfileState>,
    removed: Vec<Id>,
}

impl AuthoringView {
    /// Advances only the catalogue metadata carried by a newer head. The
    /// held collection, profiles and all UI-owned state remain untouched.
    fn advance_head_revision(&mut self, catalog_revision: Revision) {
        self.catalog_revision = self.catalog_revision.max(catalog_revision);
    }

    fn observe_head(&mut self, head: &AuthoringHead) {
        if self
            .content_head
            .as_ref()
            .is_some_and(|held| same_head_content(held, head))
        {
            self.advance_head_revision(head.catalog_revision);
            // clone: the caller retains the authoritative notified head.
            self.content_head = Some(head.clone());
            self.pending_head = None;
        } else if !self
            .pending_head
            .as_ref()
            .is_some_and(|pending| same_head_content(pending, head))
        {
            // clone: the pending read and caller both retain the notified head.
            self.pending_head = Some(head.clone());
        }
    }

    /// Records which head the content of a read's reply corresponds to.
    ///
    /// `pending_head` is the first head of the run of heads that share the
    /// newest head's content. Every commit announces a head, so a reply computed at or after that first head, and
    /// before the newest one, holds the newest head's content and may take
    /// its revision. A reply older than the run waits for the run's own
    /// read. A reply newer than every head seen describes content no head
    /// has named yet, so no head may lend it a revision until one matches.
    fn accept_content_reply(&mut self, catalog_revision: Revision, current: &AuthoringHead) {
        if catalog_revision < self.display_catalog_revision {
            return;
        }
        if current.catalog_revision == catalog_revision {
            // clone: the model head and view content baseline are independent.
            self.content_head = Some(current.clone());
            self.pending_head = None;
            return;
        }
        if current.catalog_revision < catalog_revision {
            self.content_head = None;
            return;
        }
        let Some(pending) = self
            .pending_head
            .as_ref()
            .filter(|head| head.catalog_revision <= catalog_revision)
            .cloned()
        else {
            return;
        };
        // clone: comparison below still borrows the pending content candidate.
        self.content_head = Some(pending.clone());
        if same_head_content(&pending, current) {
            self.advance_head_revision(current.catalog_revision);
            // clone: the model head and view content baseline are independent.
            self.content_head = Some(current.clone());
            self.pending_head = None;
        }
    }

    /// A profile by id.
    #[must_use]
    pub fn profile(&self, id: &Id) -> Option<&ProfileState> {
        self.profiles
            .iter()
            .find(|profile| profile.parts().id == *id)
    }

    /// The content-bearing revision used by the control editor's echo
    /// matching. Metadata-only head advances do not change it.
    #[must_use]
    pub const fn display_catalog_revision(&self) -> Revision {
        self.display_catalog_revision
    }

    /// The stream revision `id` was last taken from.
    #[must_use]
    pub fn profile_revision(&self, id: &Id) -> Option<Revision> {
        self.profile_revisions.get(id).copied()
    }

    /// Merges `reply` part by part; `false` when it changed nothing because
    /// every part it carries is newer already.
    fn merge(&mut self, reply: Reply) -> bool {
        let Reply {
            revision,
            catalog_revision,
            collection,
            profiles,
            removed,
        } = reply;
        let mut changed = false;
        if revision >= self.header_revision {
            self.header_revision = revision;
            self.catalog_revision = self.catalog_revision.max(catalog_revision);
            self.display_catalog_revision = self.display_catalog_revision.max(catalog_revision);
            self.collection = collection;
            changed = true;
        }
        for id in removed {
            if self.profile_revision(&id).is_none_or(|own| revision >= own) {
                self.profiles.retain(|profile| profile.parts().id != id);
                self.profile_revisions.insert(id, revision);
                changed = true;
            }
        }
        let order: Vec<Id> = self
            .collection
            .as_ref()
            .map(|header| header.parts().profile_order.as_slice().to_vec())
            .unwrap_or_default();
        for profile in profiles {
            let id = &profile.parts().id;
            // A profile the current header no longer lists was removed by a
            // newer commit; an older reply cannot bring it back.
            if !order.contains(id) || self.profile_revision(id).is_some_and(|own| revision < own) {
                continue;
            }
            // clone: the revision table keys the profile by its id.
            self.profile_revisions.insert(id.clone(), revision);
            upsert(&mut self.profiles, profile, |row| &row.parts().id);
            changed = true;
        }
        self.profiles
            .retain(|profile| order.contains(&profile.parts().id));
        self.profiles.sort_by_key(|profile| {
            order
                .iter()
                .position(|id| *id == profile.parts().id)
                .unwrap_or(usize::MAX)
        });
        if changed && revision > self.revision {
            self.revision = revision;
        }
        changed
    }
}

/// The live faces of one device (`deck.device.getFrames`).
#[derive(Clone, Debug, PartialEq)]
pub struct LiveFaces {
    /// The stream revision of the reply.
    pub revision: Revision,
    /// The device's connection generation.
    pub generation: Count,
    /// The deployed profile.
    pub profile_id: Option<Id>,
    /// The deployed page.
    pub page_id: Option<Id>,
    /// What the table shows: the page, or a presentation over it
    /// (`source`).
    pub source: FrameSource,
    /// The structural revision the composition was built from
    /// (`composedRevision`).
    pub composed_revision: Revision,
    /// The resolved palette digest used for this composition.
    pub theme_digest: Digest,
    /// Keys then dials, by index (each slot's own `image` is dropped; see
    /// [`LiveFaces::image`]).
    pub slots: Vec<LiveSlot>,
    images: BTreeMap<Digest, DialImage>,
}

impl LiveFaces {
    /// The face of a slot, by its fingerprint.
    #[must_use]
    pub fn image(&self, slot: &LiveSlot) -> Option<&DialImage> {
        slot.parts()
            .fingerprint
            .as_ref()
            .and_then(|fingerprint| self.images.get(fingerprint))
    }

    /// The fingerprints held (exactly what the link sends as
    /// `knownFingerprints`, `links::deck::held_fingerprints`).
    pub fn fingerprints(&self) -> impl Iterator<Item = &Digest> {
        self.images.keys()
    }
}

/// What applying a notification did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Applied {
    /// The mirror changed.
    Changed,
    /// Older than the entity's applied state: ignored.
    Stale,
    /// Not model state here (realtime frames, which the link turns into
    /// `getFrames`; icon packs before the list is held).
    Ignored,
    /// A reply from another connection (generation): discarded.
    Discarded,
}

/// The Control Desk's mirror.
#[derive(Debug, Default)]
pub struct DeckModel {
    /// The revision of the applied `deck.snapshot`; `None` while
    /// disconnected (the header shows "deckd unavailable").
    pub revision: Option<Revision>,
    /// The newest deck configuration revision seen (the CAS scope).
    pub catalog_revision: Option<Revision>,
    /// Runtime gesture window announced by `deck.snapshot`.
    pub double_press_seconds: Option<f64>,
    /// Backend, audio peer, lock, theme digest, store problems.
    pub status: Option<DeckStatus>,
    /// The device registry.
    pub device_types: Vec<DeviceType>,
    /// Every known device, sorted by serial.
    pub devices: Vec<DeviceState>,
    /// Every device's authoring head.
    pub heads: Vec<AuthoringHead>,
    /// The authoring views fetched for shown devices.
    pub authoring: BTreeMap<DeviceId, AuthoringView>,
    /// The icon packs, once listed (`deck.iconPack.list`).
    pub icon_packs: Option<Vec<IconPackSummary>>,
    /// Live faces by device.
    pub faces: BTreeMap<DeviceId, LiveFaces>,
    /// The link generation of the applied snapshot; replies to RPCs sent
    /// on another connection are refused.
    pub generation: Option<Generation>,
    revisions: EntityRevisions<DeckEntity>,
}

impl DeckModel {
    /// Replaces status, registry, devices and heads with a `deck.snapshot`
    /// reply received on link `generation`. Authoring views, icon packs and
    /// faces have their own reads.
    pub fn replace(&mut self, generation: Generation, snapshot: DeckSnapshot) {
        let snapshot = snapshot.into_parts();
        self.generation = Some(generation);
        self.revision = Some(snapshot.revision);
        self.revisions.snapshot(snapshot.revision);
        self.catalog_revision = Some(snapshot.catalog_revision);
        self.double_press_seconds = Some(snapshot.double_press_seconds.get());
        self.status = Some(snapshot.status);
        self.device_types = snapshot.device_types.into_vec();
        self.devices = snapshot.devices.into_vec();
        self.heads = snapshot.authoring.into_vec();
        let known: Vec<&DeviceId> = self
            .devices
            .iter()
            .map(|device| &device.parts().device_id)
            .collect();
        self.authoring.retain(|device, _| known.contains(&device));
        self.faces.retain(|device, _| known.contains(&device));
    }

    /// Whether the link holds a snapshot (connected and synchronised).
    #[must_use]
    pub const fn is_connected(&self) -> bool {
        self.revision.is_some()
    }

    /// Applies one deck-core notification the link delivered.
    pub fn apply(&mut self, notification: DeckCoreNotification) -> Applied {
        use DeckCoreNotification as N;
        match notification {
            N::DeckChanged(value) => {
                if !self.revisions.admit(DeckEntity::Status, value.revision) {
                    return Applied::Stale;
                }
                self.status = Some(value.status);
                Applied::Changed
            }
            N::DeviceChanged(value) => {
                // clone: the revision table keys the entity by its id.
                let id = value.device.parts().device_id.clone();
                if !self.revisions.admit(DeckEntity::Device(id), value.revision) {
                    return Applied::Stale;
                }
                upsert(&mut self.devices, value.device, |row| {
                    &row.parts().device_id
                });
                self.devices
                    .sort_by(|first, second| first.parts().serial.cmp(&second.parts().serial));
                Applied::Changed
            }
            N::DeviceRemoved(value) => {
                // clone: the revision table keys the entity by its id.
                let entity = DeckEntity::Device(value.device_id.clone());
                if !self.revisions.admit(entity, value.revision) {
                    return Applied::Stale;
                }
                // Its authoring head goes with it.
                // clone: the head entity is keyed by the same id.
                let head = DeckEntity::Head(value.device_id.clone());
                let _head = self.revisions.admit(head, value.revision);
                self.devices
                    .retain(|row| row.parts().device_id != value.device_id);
                self.heads.retain(|head| head.device_id != value.device_id);
                self.authoring.remove(&value.device_id);
                self.faces.remove(&value.device_id);
                Applied::Changed
            }
            N::AuthoringChanged(value) => self.set_head(value.revision, value.authoring),
            N::IconPackChanged(value) => {
                // clone: the revision table keys the entity by its id.
                let entity = DeckEntity::IconPack(value.icon_pack.parts().id.clone());
                let Some(packs) = self.icon_packs.as_mut() else {
                    return Applied::Ignored;
                };
                if !self.revisions.admit(entity, value.revision) {
                    return Applied::Stale;
                }
                upsert(packs, value.icon_pack, |pack| &pack.parts().id);
                Applied::Changed
            }
            N::IconPackRemoved(value) => {
                let Some(packs) = self.icon_packs.as_mut() else {
                    return Applied::Ignored;
                };
                // clone: the revision table keys the entity by its id.
                let entity = DeckEntity::IconPack(value.id.clone());
                if !self.revisions.admit(entity, value.revision) {
                    return Applied::Stale;
                }
                packs.retain(|pack| pack.parts().id != value.id);
                Applied::Changed
            }
            N::ControlSettingsChanged(change) => {
                let Some(profile) = self.authoring.get_mut(&change.device_id).and_then(|view| {
                    view.profiles
                        .iter_mut()
                        .find(|profile| profile.parts().id == change.profile_id)
                }) else {
                    return Applied::Ignored;
                };
                if profile.apply_provider_settings(&change) {
                    Applied::Changed
                } else {
                    Applied::Ignored
                }
            }
            N::DeviceFrame(_) | N::ContainedFacesChanged(_) => Applied::Ignored,
        }
    }

    /// Applies the entity of an RPC reply sent on link `generation` (a device
    /// result as `DeviceChanged`, …) under the notification rules; a reply
    /// from another connection is discarded. Authoring
    /// mutation results use [`DeckModel::apply_authoring_result`].
    pub fn apply_reply(&mut self, generation: Generation, reply: DeckCoreNotification) -> Applied {
        if self.generation == Some(generation) {
            self.apply(reply)
        } else {
            Applied::Discarded
        }
    }

    /// Takes the `catalogRevision` a deck-configuration mutation replied
    /// with on link `generation`: the CAS scope becomes the
    /// newer of it and the one held, so it never moves back. A reply from
    /// another connection is refused. Removal needs this:
    /// its removal notification carries no catalogue revision, so without the
    /// reply every later mutation would send the pre-removal revision.
    pub fn advance_catalog_revision(&mut self, generation: Generation, revision: Revision) -> bool {
        if self.generation != Some(generation) {
            return false;
        }
        if self.catalog_revision.is_none_or(|shown| revision > shown) {
            self.catalog_revision = Some(revision);
        }
        true
    }

    /// Records a device's head (`deck.authoring.changed`, or the `head` of
    /// an authoring mutation result).
    fn set_head(&mut self, revision: Revision, head: AuthoringHead) -> Applied {
        // clone: the revision table keys the entity by its device.
        let entity = DeckEntity::Head(head.device_id.clone());
        if !self.revisions.admit(entity, revision) {
            return Applied::Stale;
        }
        if self
            .catalog_revision
            .is_none_or(|shown| head.catalog_revision > shown)
        {
            self.catalog_revision = Some(head.catalog_revision);
        }
        if let Some(view) = self.authoring.get_mut(&head.device_id) {
            view.observe_head(&head);
        }
        upsert(&mut self.heads, head, |row| &row.device_id);
        Applied::Changed
    }

    /// Merges a `deck.authoring.get` reply (the link's `DeckEvent::Authoring`,
    /// whatever its scope) for the device it names, part by part
    /// ([`AuthoringView`]); profiles its header no longer lists are dropped.
    /// Returns whether anything changed.
    pub fn apply_authoring(&mut self, state: AuthoringState) -> bool {
        let state = state.into_parts();
        let current = self.head(&state.device_id).cloned();
        let catalog_revision = state.catalog_revision;
        let view = self.authoring.entry(state.device_id).or_default();
        let changed = view.merge(Reply {
            revision: state.revision,
            catalog_revision,
            collection: state.collection,
            profiles: state.profiles.into_vec(),
            removed: Vec::new(),
        });
        if let Some(current) = current.as_ref() {
            view.accept_content_reply(catalog_revision, current);
        }
        changed
    }

    /// Applies an authoring mutation's reply (`AuthoringResult`)
    /// from link `generation`: its head, and the profiles it created,
    /// changed or removed, into the device's view when one is held. A reply
    /// from another connection is refused.
    pub fn apply_authoring_result(
        &mut self,
        generation: Generation,
        result: AuthoringResult,
    ) -> bool {
        if self.generation != Some(generation) {
            return false;
        }
        let AuthoringResult {
            revision,
            head,
            collection,
            profiles,
            removed_profile_ids,
            ..
        } = result;
        // clone: the view is looked up after the head moves into the model.
        let device = head.device_id.clone();
        let catalog_revision = head.catalog_revision;
        // clone: the view retains a content baseline after the model takes head.
        let content_head = head.clone();
        let head_applied = self.set_head(revision, head) == Applied::Changed;
        // clone: a newer head is reconciled after merging the older reply's content.
        let current = (!head_applied)
            .then(|| self.head(&device).cloned())
            .flatten();
        let Some(view) = self.authoring.get_mut(&device) else {
            return head_applied;
        };
        let merged = view.merge(Reply {
            revision,
            catalog_revision,
            collection,
            profiles: profiles.into_vec(),
            removed: removed_profile_ids.into_vec(),
        });
        if head_applied {
            view.content_head = Some(content_head);
            view.pending_head = None;
        } else if let Some(current) = &current {
            view.accept_content_reply(catalog_revision, current);
        }
        head_applied || merged
    }

    /// Installs the `deck.iconPack.list` reply; `deck.iconPack.*`
    /// notifications apply from now on.
    pub fn set_icon_packs(&mut self, list: PackListResult) {
        self.icon_packs = Some(list.packs.into_vec());
    }

    /// Merges a `deck.device.getFrames` reply: each slot's face is the
    /// reply's image, or the one already held for its fingerprint; faces no
    /// slot shows any more are dropped.
    pub fn apply_frames(&mut self, frames: FramesResult) {
        let previous = self.faces.remove(&frames.device_id);
        let mut held = previous.map(|faces| faces.images).unwrap_or_default();
        let mut images = BTreeMap::new();
        let mut slots = Vec::new();
        for slot in frames.slots.into_parts().into_vec() {
            let mut parts = slot.into_parts();
            if let Some(fingerprint) = &parts.fingerprint {
                if let Some(image) = parts.image.take() {
                    // clone: the image map keys faces by fingerprint.
                    images.insert(fingerprint.clone(), image);
                } else if let Some(image) = held.remove(fingerprint) {
                    // clone: the image map keys faces by fingerprint.
                    images.insert(fingerprint.clone(), image);
                }
            }
            parts.image = None;
            if let Ok(slot) = LiveSlot::new(parts) {
                slots.push(slot);
            }
        }
        self.faces.insert(
            frames.device_id,
            LiveFaces {
                revision: frames.revision,
                generation: frames.generation,
                profile_id: frames.profile_id,
                page_id: frames.page_id,
                source: frames.source,
                composed_revision: frames.composed_revision,
                theme_digest: frames.theme_digest,
                slots,
                images,
            },
        );
    }

    /// A device by id.
    #[must_use]
    pub fn device(&self, id: &DeviceId) -> Option<&DeviceState> {
        self.devices.iter().find(|row| row.parts().device_id == *id)
    }

    /// A device's head.
    #[must_use]
    pub fn head(&self, id: &DeviceId) -> Option<&AuthoringHead> {
        self.heads.iter().find(|head| head.device_id == *id)
    }

    /// The link closed: no deck state survives.
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

fn same_head_content(first: &AuthoringHead, second: &AuthoringHead) -> bool {
    first.device_id == second.device_id
        && first.prepared == second.prepared
        && first.selected_profile_id == second.selected_profile_id
        && first.live_profile_id == second.live_profile_id
        && first.live_page_id == second.live_page_id
        && first.context_digest == second.context_digest
        && first.profiles == second.profiles
}
