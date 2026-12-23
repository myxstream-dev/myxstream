//! `C/deck-state.json`, the deck catalogue.
//!
//! [`DeckState::decode`](crate::codec::deck_state::DeckState::decode) runs the codec's part of the load in this order,
//! and the first failing step decides the `StoreStatus.reason`:
//!
//! 1. `size`: over the 64 MiB file cap;
//! 2. `syntax`: not one strict JSON text; `bounds` for nesting past 128;
//! 3. `version`: `schema_version` absent or not 1;
//! 4. types and values of every known member, record by record (`bounds`),
//!    and the key/`id` matches (`identity`);
//! 5. counts, cross-member rules and the container placement rules
//!    (`bounds`); unique ids and profile names (`identity`);
//! 6. each collection's compact encoding ≤ 12 MiB, and the whole file's
//!    re-encoding ≤ 64 MiB, so a loaded file can always be written back
//!    (`size`);
//! 7. references: collection keys, `profile_order`, selections, context
//!    rules, unplaced rows (`reference`).
//!
//! The result is a [`Decoded`](crate::codec::deck_state::Decoded) catalogue,
//! which cannot be persisted: deckd's steps 8 and 9 (provider rules and the
//! wire budgets, [`LoadChecks`](crate::codec::deck_state::LoadChecks)) run
//! in [`Decoded::admit`](crate::codec::deck_state::Decoded::admit), the only
//! way to a persistable [`Catalog`](crate::codec::deck_state::Catalog).
//!
//! The model applies every default, so it says what the file means; the
//! writer leaves defaults out and sorts members (the canonical form of
//! [`crate::codec`]). Unknown members are kept in each record's `extra`.
//!
//! `catalog` admits loads and prepares commits. `decode` reads the stored
//! tree, `encode` writes canonical bytes, `recovery` contains invalid
//! records, and `validate` checks structure and references.

use std::collections::BTreeMap;
use std::sync::Arc;

use myxstream_core::values::{
    Asset, ColorOrTheme, Digest, FaceBackground, HexColor, Id, PackageId,
};
use serde_json::{Map, Value};

use super::values::{ActionUuid, Fit, Int, Name, Revision, Text, rules, string_enum};
use super::{LoadError, LoadReason, WriteError};
use crate::containers::{ContainerData, Controller};
use crate::device::{self, DeviceDescriptor};

mod catalog;
mod decode;
mod encode;
mod recovery;
mod validate;

pub use catalog::{Catalog, CommitError, ControlSite, Decoded, LoadChecks, Prepared};
pub use recovery::{
    RetainedRecord, archive_profile_bytes, retained_control_markers, retention_markers_match,
};

pub use encode::archive_collection_bytes;
pub use validate::{control_settings_fit, normalise_control_resources};

#[cfg(test)]
mod tests;

/// The `C/deck-state.json` byte cap.
pub const DECK_STATE_MAX_BYTES: usize = 64 * 1024 * 1024;

/// At most this many devices, physical and virtual.
pub const MAX_DEVICES: usize = 64;

/// Largest key count admitted for a custom virtual grid. Kept with the
/// stored descriptor grammar so the catalogue and wire admission share one
/// bound.
pub const MAX_PAGE_KEYS: usize = myxstream_core::deck_geometry::MAX_PAGE_KEYS;

/// At most this many profiles per collection, bundled ones included.
pub const MAX_PROFILES: usize = 10;

/// At most this many context rules per collection.
pub const MAX_RULES: usize = 128;

/// A collection's compact encoding, unknown values included, is at most
/// this many bytes.
pub const MAX_COLLECTION_BYTES: usize = 12 * 1024 * 1024;

/// At most this many pages in a layout (stored
/// bounds equal the wire's).
pub const MAX_PAGES: usize = 256;

/// At most this many key or dial slots on a page, checked before the slots
/// are read: the largest geometry an observed descriptor can declare
/// (`key_cols × key_rows` ≤ 256; `dials` ≤ 64). The device geometry then
/// fixes the exact count.
pub const MAX_SLOTS: usize = 256;

/// Memory that validation and the writer hold beyond the typed catalogue,
/// charged once per load. The writer builds
/// layouts, pages and controls lazily, so at most one layout's unplaced
/// rows (≤ 4096 objects of ≤ 8 members at 48 bytes, about 1.6 MiB), one
/// page's slot list (≤ 320 entries) and one control's own members are
/// materialised at a time: 2 MiB.
pub(crate) const ENCODE_HEADROOM: usize = 2 * 1024 * 1024;

/// Charged per control: the entry validation adds to its id set.
pub(crate) const VALIDATE_PER_CONTROL: usize = 32;

/// At most this many unplaced rows in a layout.
pub const MAX_UNPLACED: usize = 4096;

/// At most this many children of one control.
pub const MAX_CHILDREN: usize = 64;

/// A control has 1…16 states.
pub const MAX_STATES: usize = 16;

/// A dial bank has 1…16 members.
pub const MAX_BANK_MEMBERS: usize = 16;

/// Provider settings nest at most this many levels, the object being level
/// 1 and scalars counting.
pub const MAX_SETTINGS_DEPTH: usize = 32;

/// The whole catalogue.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeckState {
    /// `revision`, the CAS scope `catalogRevision`.
    pub revision: Revision,
    /// `devices`: at most 64.
    pub devices: BTreeMap<Id, Device>,
    /// `collections`: one per device that has authoring data.
    /// Per-device authoring collections. Shared ownership makes a catalogue
    /// snapshot copy-on-write: a one-device commit clones only that
    /// collection, not every admitted control in the other 63 devices.
    pub collections: BTreeMap<Id, Arc<Collection>>,
    /// Unknown root members.
    pub extra: Map<String, Value>,
}

/// `serial`: ASCII `[A-Za-z0-9_-]{1,256}`.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Serial(String);

impl Serial {
    /// The serial, if it matches the grammar.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Option<Self> {
        let text = text.into();
        let valid = (1..=256).contains(&text.len())
            && text
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
        valid.then_some(Self(text))
    }

    /// The serial.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// `descriptor_id`: a registry id, or `unsupported-<vid4hex>-<pid4hex>`
/// for hardware the registry does not know.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct DescriptorId(String);

impl DescriptorId {
    /// The id, if it is a registry id or the unsupported form.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Option<Self> {
        let text = text.into();
        (device::by_id(&text).is_some() || is_unsupported(&text) || virtual_grid(&text).is_some())
            .then_some(Self(text))
    }

    /// The id of unsupported hardware with these USB ids.
    #[must_use]
    pub fn unsupported(vid: u16, pid: u16) -> Self {
        Self(format!("unsupported-{vid:04x}-{pid:04x}"))
    }

    /// The registry descriptor, `None` for unsupported hardware.
    #[must_use]
    pub fn registry(&self) -> Option<&'static DeviceDescriptor> {
        device::by_id(&self.0)
    }

    /// Custom virtual grid dimensions, or `None` for all other ids.
    #[must_use]
    pub fn virtual_grid(&self) -> Option<(usize, usize)> {
        virtual_grid(&self.0)
    }

    /// The id.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn is_unsupported(text: &str) -> bool {
    let hex4 = |part: &str| {
        part.len() == 4
            && part
                .bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
    };
    text.strip_prefix("unsupported-")
        .and_then(|rest| rest.split_once('-'))
        .is_some_and(|(vid, pid)| hex4(vid) && hex4(pid))
}

fn virtual_grid(text: &str) -> Option<(usize, usize)> {
    let (columns, rows) = text.strip_prefix("virtual-")?.split_once('x')?;
    let dimension = |value: &str| {
        let [digit @ b'1'..=b'8'] = value.as_bytes() else {
            return None;
        };
        Some(usize::from(*digit - b'0'))
    };
    let shape = (dimension(columns)?, dimension(rows)?);
    (shape.0 * shape.1 <= MAX_PAGE_KEYS).then_some(shape)
}

/// One known device. Its name and preferences live only in
/// its settings file.
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    /// A failed record retained from the catalogue.
    pub invalid: Option<RetainedRecord>,
    /// `serial`
    pub serial: Serial,
    /// `descriptor_id`
    pub descriptor_id: DescriptorId,
    /// `virtual`, default `false`.
    pub virtual_device: bool,
    /// `virtual_generation`, default zero. Runtime creation advances this
    /// persisted counter before exposing a virtual connection.
    pub virtual_generation: Revision,
    /// `observed_descriptor`: only for unsupported hardware, never
    /// overriding a registry entry.
    pub observed_descriptor: Option<ObservedDescriptor>,
    /// Unknown members.
    pub extra: Map<String, Value>,
}

/// Page slot counts of a device.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Geometry {
    /// Keys per page.
    pub keys: usize,
    /// Dials per page.
    pub dials: usize,
}

impl Device {
    /// The registry geometry; for unsupported hardware the observed
    /// descriptor's, else zero.
    #[must_use]
    pub fn geometry(&self) -> Geometry {
        if self.virtual_device
            && let Some((columns, rows)) = self.descriptor_id.virtual_grid()
        {
            return Geometry {
                keys: columns * rows,
                dials: 0,
            };
        }
        if let Some(descriptor) = self.descriptor_id.registry() {
            return Geometry {
                keys: descriptor.key_count(),
                dials: if self.virtual_device {
                    0
                } else {
                    usize::from(descriptor.dials)
                },
            };
        }
        self.observed_descriptor
            .as_ref()
            .map_or(Geometry { keys: 0, dials: 0 }, |observed| Geometry {
                keys: observed.key_cols.as_usize() * observed.key_rows.as_usize(),
                dials: observed.dials.as_usize(),
            })
    }

    /// Whether the device's descriptor has an independent window, so its
    /// pages carry the one `infobar` slot. Virtual decks are
    /// keys-only and never have one.
    #[must_use]
    pub fn has_window(&self) -> bool {
        !self.virtual_device
            && self
                .descriptor_id
                .registry()
                .is_some_and(|descriptor| descriptor.window_size.is_some())
    }
}

string_enum! {
    /// `observed_descriptor.key_image_format`.
    pub enum KeyImageFormat {
        /// `JPEG`
        Jpeg = "JPEG",
        /// `BMP`
        Bmp = "BMP",
        /// `none`
        None = "none",
    }
}

/// A USB id, 0…65535.
pub type UsbId = Int<0, 65535>;

/// `touchscreen_size` side, 1…16384.
pub type TouchscreenSide = Int<1, 16384>;

/// The typed registry descriptor of unsupported hardware.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the capability flags the stored format defines"
)]
#[derive(Clone, Debug, PartialEq)]
pub struct ObservedDescriptor {
    /// `id`
    pub id: Text<128>,
    /// `name`
    pub name: Name,
    /// `vid`
    pub vid: UsbId,
    /// `pid`
    pub pid: UsbId,
    /// `key_cols`: with `key_rows`, at most 256 keys.
    pub key_cols: Int<0, 256>,
    /// `key_rows`
    pub key_rows: Int<0, 256>,
    /// `key_px`
    pub key_px: Int<0, 4096>,
    /// `dials`
    pub dials: Int<0, 64>,
    /// `touch_strip`
    pub touch_strip: bool,
    /// `is_visual`
    pub is_visual: bool,
    /// `key_image_format`
    pub key_image_format: KeyImageFormat,
    /// `key_flip`: horizontal, vertical.
    pub key_flip_horizontal: bool,
    /// `key_flip`: vertical.
    pub key_flip_vertical: bool,
    /// `key_rotation`
    pub key_rotation: Int<0, 360>,
    /// `touchscreen_size`: width, height.
    pub touchscreen_size: Option<[TouchscreenSide; 2]>,
    /// Unknown members.
    pub extra: Map<String, Value>,
}

/// One device's authoring data.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Collection {
    /// A failed record retained from the catalogue.
    pub invalid: Option<RetainedRecord>,
    /// `profiles`: at most 10.
    pub profiles: BTreeMap<Id, Profile>,
    /// `profile_order`: an exact permutation of the profile ids (absent in
    /// the file means key order).
    pub profile_order: Vec<Id>,
    /// Original order and its issue, retained until this collection is edited.
    pub invalid_profile_order: Option<RetainedRecord>,
    /// `selected_profile_id`
    pub selected_profile_id: Option<Id>,
    /// `live_profile_id`
    pub live_profile_id: Option<Id>,
    /// `live_page_id`: a page of the live profile.
    pub live_page_id: Option<Id>,
    /// `context`
    pub context: Context,
    /// `infobar_filled`, default false: this collection's Infobar slots
    /// follow the model where an empty slot is blank: the
    /// one-off fill of its empty slots has run, or it was set up since, so
    /// a slot the user clears is never refilled.
    pub infobar_filled: bool,
    /// Unknown members.
    pub extra: Map<String, Value>,
}

impl Collection {
    /// The published target available to hardware, with the same fallback
    /// as a removed or replaced live profile or page.
    #[must_use]
    pub fn live_target(&self) -> Option<(&Id, &Id)> {
        if self.invalid.is_some() {
            return None;
        }
        let stored = self.live_profile_id.as_ref()?;
        let profile = self.profiles.get(stored)?;
        if profile.invalid.is_none()
            && let Some(page) = self
                .live_page_id
                .as_ref()
                .and_then(|id| profile.layout.page(id))
                .or_else(|| profile.layout.first_available_page())
        {
            return Some((stored, &page.id));
        }
        let fallback = self.effective_default_profile()?;
        let page = self.profiles.get(fallback)?.layout.first_available_page()?;
        Some((fallback, &page.id))
    }

    /// The effective context default: the stored one, else the live
    /// profile, else the first profile.
    #[must_use]
    pub fn effective_default_profile(&self) -> Option<&Id> {
        let available = |id: &&Id| {
            self.profiles.get(*id).is_some_and(|profile| {
                profile.invalid.is_none() && profile.layout.first_available_page().is_some()
            })
        };
        self.context
            .default_profile_id
            .as_ref()
            .filter(available)
            .or_else(|| self.live_profile_id.as_ref().filter(available))
            .or_else(|| self.profile_order.iter().find(available))
    }

    /// Records the effective default profile once when the stored default
    /// is missing or unknown. A valid stored default is stable across later
    /// profile activation.
    fn materialize_default_profile(&mut self) -> bool {
        if self.invalid.is_some() || self.context.invalid_default.is_some() {
            return false;
        }
        if self
            .context
            .default_profile_id
            .as_ref()
            .is_some_and(|profile| self.profiles.contains_key(profile))
        {
            return false;
        }
        let default = self.effective_default_profile().cloned(); // clone: the stored context owns the chosen profile identity.
        self.context.default_profile_id.clone_from(&default); // clone: rule filtering and the context both need the chosen identity.
        if let Some(default) = default {
            self.context
                .rules
                .retain(|rule| rule.invalid.is_some() || rule.profile_id != default);
        }
        true
    }
}

impl DeckState {
    fn materialize_default_profiles(&mut self) {
        for collection in self.collections.values_mut() {
            Arc::make_mut(collection).materialize_default_profile();
        }
    }
}

/// Context switching.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Context {
    /// The original default, when its settings are invalid.
    pub invalid_default: Option<RetainedRecord>,
    /// `enabled`, default `false`.
    pub enabled: bool,
    /// `default_profile_id`; missing or dangling input is materialised during
    /// load, and an empty collection stores `None`.
    pub default_profile_id: Option<Id>,
    /// `rules`: at most 128.
    pub rules: Vec<Rule>,
    /// Unknown members.
    pub extra: Map<String, Value>,
}

/// `priority`: −10000…10000.
pub type Priority = Int<-10_000, 10_000>;

/// One context rule.
#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    /// A failed record retained from the catalogue.
    pub invalid: Option<RetainedRecord>,
    /// `id`, unique in the collection.
    pub id: Id,
    /// `name`
    pub name: Name,
    /// `application_class`: trimmed, non-empty `Text(256)`; never
    /// myXstream's own class.
    pub application_class: Text<256, { rules::NON_EMPTY | rules::TRIMMED }>,
    /// `profile_id`: an existing profile, never the stored default one.
    pub profile_id: Id,
    /// `enabled`, default `true`.
    pub enabled: bool,
    /// `priority`, default 0.
    pub priority: Priority,
    /// `workspace`
    pub workspace: Option<Text<256>>,
    /// Unknown members.
    pub extra: Map<String, Value>,
}

/// One profile: its one committed layout.
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    /// A failed record retained from the catalogue.
    pub invalid: Option<RetainedRecord>,
    /// `name`, unique in the collection after trimmed Unicode case-folding.
    pub name: Name,
    /// `revision`: +1 when the committed layout changes.
    pub revision: Revision,
    /// `layout`
    pub layout: Layout,
    /// `bundle_source`: set for a plugin's bundled profile.
    pub bundle_source: Option<BundleSource>,
    /// Unknown members.
    pub extra: Map<String, Value>,
}

/// `device_type`: 0…13.
pub type DeviceType = Int<0, 13>;

/// Where a bundled profile came from.
#[derive(Clone, Debug, PartialEq)]
pub struct BundleSource {
    /// `installation_id`
    pub installation_id: Id,
    /// `profile_name`: non-empty `Text(512)`.
    pub profile_name: Text<512, { rules::NON_EMPTY }>,
    /// `device_type`
    pub device_type: DeviceType,
    /// `archive_sha256`
    pub archive_sha256: Digest,
    /// `readonly`, default `true`.
    pub readonly: bool,
    /// Unknown members.
    pub extra: Map<String, Value>,
}

/// A committed layout.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    /// `pages`: 1…256.
    pub pages: Vec<Page>,
    /// `unplaced`: controls a reflow displaced, never truncated.
    pub unplaced: Vec<Unplaced>,
    /// Unknown members.
    pub extra: Map<String, Value>,
}

impl Layout {
    /// The page with this id.
    #[must_use]
    pub fn page(&self, id: &Id) -> Option<&Page> {
        self.pages
            .iter()
            .find(|page| &page.id == id && page.invalid.is_none())
    }

    /// The first page that can be deployed.
    #[must_use]
    pub fn first_available_page(&self) -> Option<&Page> {
        self.pages.iter().find(|page| page.invalid.is_none())
    }
}

/// Address of a top-level tree in a layout.
#[derive(Clone, Copy, Debug)]
pub enum ControlRoot {
    /// Page index, surface and slot index.
    Placed(usize, SlotKind, usize),
    /// Index in the unplaced list.
    Unplaced(usize),
}

impl ControlRoot {
    /// Find the addressed top-level tree.
    pub fn get_mut(self, layout: &mut Layout) -> Option<&mut Control> {
        match self {
            Self::Placed(page, kind, slot) => layout
                .pages
                .get_mut(page)?
                .slots_mut(kind)
                .get_mut(slot)?
                .as_deref_mut(),
            Self::Unplaced(index) => Some(&mut layout.unplaced.get_mut(index)?.control),
        }
    }
}

/// One page.
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    /// A failed record retained from the catalogue.
    pub invalid: Option<RetainedRecord>,
    /// `id`, unique in the layout.
    pub id: Id,
    /// `name`, absent for a page the user has not renamed: such a page
    /// displays as "Page N" by its position (see
    /// [`Page::display_name`]). Page names need not be unique.
    pub name: Option<Name>,
    /// `keys`: one slot per device key; a control is boxed so an empty
    /// slot costs a pointer.
    pub keys: Vec<Option<Box<Control>>>,
    /// `dials`: one slot per device dial.
    pub dials: Vec<Option<Box<Control>>>,
    /// `infobar`: the Neo Infobar slot, only on a device with a window;
    /// `None` is an empty slot, a blank window.
    pub infobar: Option<Box<Control>>,
    /// `appearance`, default `{}`.
    pub appearance: Appearance,
    /// Unknown members.
    pub extra: Map<String, Value>,
}

impl Page {
    /// The name a page shows at this zero-based position: its stored name,
    /// else "Page N" with N its one-based position, so a
    /// page move never leaves a stale number.
    #[must_use]
    pub fn display_name(&self, position: usize) -> String {
        self.name.as_ref().map_or_else(
            || format!("Page {}", position.saturating_add(1)),
            |name| name.as_str().to_owned(),
        )
    }

    /// The slots of one kind: the infobar row has one slot, empty or not.
    #[must_use]
    pub fn slots(&self, kind: SlotKind) -> &[Option<Box<Control>>] {
        match kind {
            SlotKind::Key => &self.keys,
            SlotKind::Dial => &self.dials,
            SlotKind::Infobar => std::slice::from_ref(&self.infobar),
        }
    }

    /// The slots of one kind, mutably.
    pub fn slots_mut(&mut self, kind: SlotKind) -> &mut [Option<Box<Control>>] {
        match kind {
            SlotKind::Key => &mut self.keys,
            SlotKind::Dial => &mut self.dials,
            SlotKind::Infobar => std::slice::from_mut(&mut self.infobar),
        }
    }
}

/// Page backgrounds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Appearance {
    /// `keys`: never a `source_id` (touch strip only).
    pub keys: Option<Background>,
    /// `touch_strip`
    pub touch_strip: Option<Background>,
    /// Unknown members.
    pub extra: Map<String, Value>,
}

string_enum! {
    /// `Background.source_id` (touch strip only).
    pub enum TouchSource {
        /// `grid`
        Grid = "grid",
        /// `dither`
        Dither = "dither",
        /// `ramp`
        Ramp = "ramp",
        /// `scanlines`
        Scanlines = "scanlines",
        /// `dotmatrix`
        Dotmatrix = "dotmatrix",
        /// `tiles`
        Tiles = "tiles",
        /// `hatch`
        Hatch = "hatch",
        /// `bricks`
        Bricks = "bricks",
        /// `stars`
        Stars = "stars",
        /// `synthgrid`
        Synthgrid = "synthgrid",
        /// `follow`
        Follow = "follow",
    }
}

/// One background: `source_id` and `asset` exclude
/// each other; never a path.
#[derive(Clone, Debug, PartialEq)]
pub struct Background {
    /// `source_id`
    pub source_id: Option<TouchSource>,
    /// `asset`
    pub asset: Option<Asset>,
    /// `fit`, default `fill`.
    pub fit: Fit,
    /// `background`, default black.
    pub background: ColorOrTheme,
    /// Unknown members.
    pub extra: Map<String, Value>,
}

impl Default for Background {
    fn default() -> Self {
        Self {
            source_id: None,
            asset: None,
            fit: Fit::Fill,
            background: ColorOrTheme::Hex(black()),
            extra: Map::new(),
        }
    }
}

pub(crate) fn black() -> HexColor {
    HexColor::from_skin(myxstream_core::skin::Color::from_channels(0, 0, 0))
}

string_enum! {
    /// Which slot row a control belongs to.
    pub enum SlotKind {
        /// `key`
        Key = "key",
        /// `dial`
        Dial = "dial",
        /// `infobar`: the Neo Infobar slot, index 0.
        Infobar = "infobar",
    }
}

impl SlotKind {
    /// The controller of a control placed in this kind of slot.
    #[must_use]
    pub const fn controller(self) -> Controller {
        match self {
            Self::Key => Controller::Keypad,
            Self::Dial => Controller::Encoder,
            Self::Infobar => Controller::Neo,
        }
    }
}

/// `index`: 0…65535.
pub type SlotIndex = Int<0, 65_535>;

/// A control a reflow displaced.
#[derive(Clone, Debug, PartialEq)]
pub struct Unplaced {
    /// `page_id`: an existing page of the layout.
    pub page_id: Id,
    /// `kind`
    pub kind: SlotKind,
    /// `index`
    pub index: SlotIndex,
    /// `reason`: non-empty `Text(256)`.
    pub reason: Text<256, { rules::NON_EMPTY }>,
    /// `control`
    pub control: Control,
    /// Unknown members.
    pub extra: Map<String, Value>,
}

/// `{plugin, uuid}`: the provider and action identity.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct ActionRef {
    /// `plugin`
    pub plugin: PackageId,
    /// `uuid`
    pub uuid: ActionUuid,
    /// Unknown members.
    pub extra: Map<String, Value>,
}

/// A state index, 0…15.
pub type StateIndex = Int<0, 15>;

/// One stored control.
#[derive(Clone, Debug, PartialEq)]
pub struct Control {
    /// `id`, unique across the layout (unplaced rows, children, gesture
    /// and bank controls included).
    pub id: Id,
    /// `action`
    pub action: ActionRef,
    /// `controller`
    pub controller: Controller,
    /// `settings`: opaque provider settings, default `{}`.
    pub settings: Map<String, Value>,
    /// Package-relative resource paths, omitted when empty.
    pub resources: Map<String, Value>,
    /// `states`: 1…16, default one default [`State`].
    pub states: Vec<State>,
    /// `initial_state`, default 0: an index into `states`.
    pub initial_state: StateIndex,
    /// `children`: container children, at most 64.
    pub children: Vec<Control>,
    /// `gestures`, default `{}`.
    pub gestures: Gestures,
    /// `dial_bank`
    pub dial_bank: Option<DialBank>,
    /// `container`: only on a container child, never empty.
    pub container: Option<ContainerData>,
    /// A stored record that failed load validation. Its original bytes are
    /// retained separately from the inert controls shown to clients.
    pub invalid: Option<RetainedRecord>,
    /// Unknown members.
    pub extra: Map<String, Value>,
}

impl Control {
    /// A control with every optional member at its default.
    #[must_use]
    pub fn new(id: Id, action: ActionRef, controller: Controller) -> Self {
        Self {
            id,
            action,
            controller,
            settings: Map::new(),
            resources: Map::new(),
            states: vec![State::default()],
            initial_state: StateIndex::ZERO,
            children: Vec::new(),
            gestures: Gestures::default(),
            dial_bank: None,
            container: None,
            invalid: None,
            extra: Map::new(),
        }
    }

    /// The first invalid control in the tree, including this control.
    #[must_use]
    pub fn invalid_in_tree(&self) -> Option<&RetainedRecord> {
        self.invalid.as_ref().or_else(|| {
            self.children
                .iter()
                .chain(self.dial_bank.iter().flat_map(|bank| &bank.members))
                .chain(
                    self.gestures
                        .double_press
                        .iter()
                        .chain(&self.gestures.hold)
                        .filter_map(|gesture| match &gesture.kind {
                            GestureKind::Action { control } => Some(control.as_ref()),
                            GestureKind::Choice { .. } => None,
                        }),
                )
                .find_map(Self::invalid_in_tree)
        })
    }

    /// This control in its explicit stored form: every known member with
    /// its effective value (`dial_bank` and `container` only when present),
    /// as the provider policy reads it (`authoring::ActionPolicy`).
    ///
    /// # Errors
    ///
    /// [`super::WriteError`] when an unknown member has a known member's
    /// name.
    pub fn to_stored_value(&self) -> Result<Value, super::WriteError> {
        let node = encode::control(self, true)?;
        super::fields::check_tree(&node, 1)?;
        serde_json::to_value(&node).map_err(|_| super::WriteError::Encoding)
    }
}

impl StateIndex {
    /// State 0.
    pub const ZERO: Self = Self::clamped(0);
}

string_enum! {
    /// `font_family`.
    pub enum FontFamily {
        /// `Sans`, the default.
        Sans = "Sans",
        /// `Serif`
        Serif = "Serif",
        /// `Mono`
        Mono = "Mono",
    }
}

string_enum! {
    /// `alignment`.
    pub enum Alignment {
        /// `top`
        Top = "top",
        /// `middle`, the default.
        Middle = "middle",
        /// `bottom`
        Bottom = "bottom",
    }
}

/// `image`: `""`, an `Asset`, or `glyph:<id>:<role>[:<style>]` with a glyph
/// id of 1…48 `[a-z0-9-]` and `[a-z0-9_-]{1,64}` role and style; at most
/// 4096 characters (the wire `StateImage`).
#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub struct StateImage(String);

impl StateImage {
    /// The reference, if it has one of the three forms.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Option<Self> {
        let text = text.into();
        if text.chars().nth(4096).is_some() {
            return None;
        }
        let valid = if text.is_empty() {
            true
        } else if let Some(reference) = text.strip_prefix("glyph:") {
            glyph_reference(reference)
        } else {
            Asset::new(text.as_str()).is_ok()
        };
        valid.then_some(Self(text))
    }

    /// The reference.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// `<id>:<role>[:<style>]`.
fn glyph_reference(reference: &str) -> bool {
    let token = |part: &str| {
        (1..=64).contains(&part.len())
            && part.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
            })
    };
    let mut parts = reference.split(':');
    let glyph = parts.next().unwrap_or_default();
    let glyph_ok = (1..=48).contains(&glyph.len())
        && glyph
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    let role_ok = parts.next().is_some_and(token);
    let style_ok = parts.next().is_none_or(token);
    glyph_ok && role_ok && style_ok && parts.next().is_none()
}

/// `font_size`: 6…64.
pub type FontSize = Int<6, 64>;

/// `image_scale`: 1…200.
pub type ImageScale = Int<1, 200>;

/// `image_offset_x` / `image_offset_y`: -100…100.
pub type ImageOffset = Int<-100, 100>;

/// A state's free text, `Text(4096)`.
pub type StateText = Text<4096>;

/// The visible fallback for an unset dial text colour. Storage remains absent until edit.
pub const DIAL_TEXT_COLOUR_DEFAULT: HexColor = HexColor::from_grey(u8::MAX);

/// The visible fallback for an unset dial background colour. Storage remains absent until edit.
pub const DIAL_BACKGROUND_COLOUR_DEFAULT: HexColor = HexColor::from_grey(u8::MIN);

/// One control state; `""` colours follow the theme.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the appearance flags the stored format defines"
)]
#[derive(Clone, Debug, PartialEq)]
pub struct State {
    /// `title`, default `""`.
    pub title: StateText,
    /// `text`, default `""`.
    pub text: StateText,
    /// `show_title`, default `true`.
    pub show_title: bool,
    /// `show_image`, default `true`.
    pub show_image: bool,
    /// `show_readout`, default `true`.
    pub show_readout: bool,
    /// `colour`, default `""`.
    pub colour: ColorOrTheme,
    /// `background_colour`, default `""`.
    pub background_colour: FaceBackground,
    /// `font_family`, default `Sans`.
    pub font_family: FontFamily,
    /// `font_size`, default 18.
    pub font_size: FontSize,
    /// `bold`, default `false`.
    pub bold: bool,
    /// `italic`, default `false`.
    pub italic: bool,
    /// `inherit_background`, default `false`.
    pub inherit_background: bool,
    /// `alignment`, default `middle`.
    pub alignment: Alignment,
    /// `image`, default `""`.
    pub image: StateImage,
    /// `image_scale`, default 100.
    pub image_scale: ImageScale,
    /// `image_offset_x`, default 0.
    pub image_offset_x: ImageOffset,
    /// `image_offset_y`, default 0.
    pub image_offset_y: ImageOffset,
    /// Unknown members.
    pub extra: Map<String, Value>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            title: StateText::empty(),
            text: StateText::empty(),
            show_title: true,
            show_image: true,
            show_readout: true,
            colour: ColorOrTheme::Theme,
            background_colour: FaceBackground::default(),
            font_family: FontFamily::Sans,
            font_size: FontSize::clamped(18),
            bold: false,
            italic: false,
            inherit_background: false,
            alignment: Alignment::Middle,
            image: StateImage::default(),
            image_scale: ImageScale::clamped(100),
            image_offset_x: ImageOffset::clamped(0),
            image_offset_y: ImageOffset::clamped(0),
            extra: Map::new(),
        }
    }
}

/// A control's gestures.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Gestures {
    /// `double_press`
    pub double_press: Option<Gesture>,
    /// `hold`
    pub hold: Option<Gesture>,
    /// Unknown members.
    pub extra: Map<String, Value>,
}

impl Gestures {
    /// Whether there is no gesture and no unknown member.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.double_press.is_none() && self.hold.is_none() && self.extra.is_empty()
    }
}

/// One gesture.
#[derive(Clone, Debug, PartialEq)]
pub struct Gesture {
    /// `kind` and its members.
    pub kind: GestureKind,
    /// Unknown members.
    pub extra: Map<String, Value>,
}

/// What a gesture does; `choice` and `control` exclude each other.
#[derive(Clone, Debug, PartialEq)]
pub enum GestureKind {
    /// `kind: choice`: a choice the provider declares, with its settings.
    Choice {
        /// `choice`: `Text(128)`.
        choice: Text<128>,
        /// `settings`, default `{}`.
        settings: Map<String, Value>,
    },
    /// `kind: action`: a Keypad control under the Key Logic child rules
    /// holding no gestures, children, bank or container.
    Action {
        /// `control`
        control: Box<Control>,
    },
}

/// A Dial Stack bank (`DialBank`).
#[derive(Clone, Debug, PartialEq)]
pub struct DialBank {
    /// `members`: 0…16 (an empty Dial Stack stores `selected` 0) Encoder controls; not container children.
    pub members: Vec<Control>,
    /// `selected`, default 0: an index into `members`.
    pub selected: StateIndex,
    /// Unknown members.
    pub extra: Map<String, Value>,
}

/// Check rebuilt or retained catalogue bytes against the load budget and
/// structure before handing them to persistence.
fn ensure_commit_decode_budget(bytes: &[u8], state: &DeckState) -> Result<(), CommitError> {
    #[cfg(test)]
    COMMIT_READBACKS.with(|count| count.set(count.get() + 1));
    DeckState::decode_for_commit(bytes, state)
        .map(drop)
        .map_err(CommitError::Invalid)
}

impl DeckState {
    fn has_retained_records(&self) -> bool {
        self.devices.values().any(|device| device.invalid.is_some())
            || self
                .collections
                .values()
                .any(|collection| recovery::collection_has_retained_records(collection))
    }

    fn normalise_controls(&mut self, checks: &impl LoadChecks) {
        for (device_id, collection) in &mut self.collections {
            let collection = Arc::make_mut(collection);
            for (profile_id, profile) in &mut collection.profiles {
                normalise_layout(device_id, profile_id, &mut profile.layout, checks);
            }
        }
    }

    fn normalise_controls_for_device(&mut self, device_id: &Id, checks: &impl LoadChecks) {
        let Some(collection) = self.collections.get_mut(device_id) else {
            return;
        };
        for (profile_id, profile) in &mut Arc::make_mut(collection).profiles {
            normalise_layout(device_id, profile_id, &mut profile.layout, checks);
        }
    }

    /// The walk behind [`LoadChecks::check_control`]: every top-level
    /// stored control (a page slot's or an unplaced row's, with its
    /// children, gestures and bank), in collection, profile-order, page and
    /// slot order, unplaced rows after the pages.
    ///
    /// # Errors
    ///
    /// A `bounds` [`LoadError`] at the first refused control.
    pub(crate) fn check_controls(
        &self,
        mut check: impl FnMut(&ControlSite<'_>, &Control) -> bool,
    ) -> Result<(), LoadError> {
        for (device_id, collection) in &self.collections {
            let path = super::fields::join("collections", device_id.as_str());
            for profile_id in &collection.profile_order {
                let Some(profile) = collection.profiles.get(profile_id) else {
                    continue;
                };
                let path = super::fields::join(
                    &super::fields::join(&path, "profiles"),
                    profile_id.as_str(),
                );
                check_layout(device_id, profile_id, &profile.layout, &path, &mut check)?;
            }
        }
        Ok(())
    }

    fn check_controls_for_device(
        &self,
        device_id: &Id,
        mut check: impl FnMut(&ControlSite<'_>, &Control) -> bool,
    ) -> Result<(), LoadError> {
        let Some(collection) = self.collections.get(device_id) else {
            return Ok(());
        };
        let path = super::fields::join("collections", device_id.as_str());
        for profile_id in &collection.profile_order {
            let Some(profile) = collection.profiles.get(profile_id) else {
                continue;
            };
            let path =
                super::fields::join(&super::fields::join(&path, "profiles"), profile_id.as_str());
            check_layout(device_id, profile_id, &profile.layout, &path, &mut check)?;
        }
        Ok(())
    }
}

fn normalise_layout(
    device_id: &Id,
    profile_id: &Id,
    layout: &mut Layout,
    checks: &impl LoadChecks,
) {
    for page in &mut layout.pages {
        let page_id = page.id.clone(); // clone: the recursive walk owns the page identity alongside the mutable page.
        for kind in [SlotKind::Key, SlotKind::Dial, SlotKind::Infobar] {
            for (index, control) in page.slots_mut(kind).iter_mut().enumerate() {
                let Some(control) = control else { continue };
                if control.invalid.is_some() {
                    continue;
                }
                checks.normalise_control(
                    &ControlSite {
                        device_id,
                        profile_id,
                        page_id: &page_id,
                        kind,
                        index,
                        unplaced: false,
                    },
                    control,
                );
            }
        }
    }
    for row in &mut layout.unplaced {
        if row.control.invalid.is_some() {
            continue;
        }
        let page_id = row.page_id.clone(); // clone: the recursive walk owns the page identity alongside the mutable row.
        let index = row.index.as_usize();
        let kind = row.kind;
        checks.normalise_control(
            &ControlSite {
                device_id,
                profile_id,
                page_id: &page_id,
                kind,
                index,
                unplaced: true,
            },
            &mut row.control,
        );
    }
}

fn check_layout(
    device_id: &Id,
    profile_id: &Id,
    layout: &Layout,
    path: &str,
    check: &mut impl FnMut(&ControlSite<'_>, &Control) -> bool,
) -> Result<(), LoadError> {
    let pages = super::fields::join(&super::fields::join(path, "layout"), "pages");
    for (page_at, page) in layout.pages.iter().enumerate() {
        for (kind, name) in [
            (SlotKind::Key, "keys"),
            (SlotKind::Dial, "dials"),
            (SlotKind::Infobar, "infobar"),
        ] {
            for (index, control) in page.slots(kind).iter().enumerate() {
                let Some(control) = control else { continue };
                let site = ControlSite {
                    device_id,
                    profile_id,
                    page_id: &page.id,
                    kind,
                    index,
                    unplaced: false,
                };
                if control.invalid_in_tree().is_none() && !check(&site, control) {
                    let page_path = super::fields::index(&pages, page_at);
                    let slot_path = super::fields::join(&page_path, name);
                    return Err(LoadError::at(
                        LoadReason::Bounds,
                        if kind == SlotKind::Infobar {
                            slot_path
                        } else {
                            super::fields::index(&slot_path, index)
                        },
                    ));
                }
            }
        }
    }
    for (at, row) in layout.unplaced.iter().enumerate() {
        let site = ControlSite {
            device_id,
            profile_id,
            page_id: &row.page_id,
            kind: row.kind,
            index: row.index.as_usize(),
            unplaced: true,
        };
        if row.control.invalid_in_tree().is_none() && !check(&site, &row.control) {
            let rows = super::fields::join(&super::fields::join(path, "layout"), "unplaced");
            return Err(LoadError::at(
                LoadReason::Bounds,
                super::fields::join(&super::fields::index(&rows, at), "control"),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod commit_budget_tests;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
use fixture_tests::COMMIT_READBACKS;
#[cfg(test)]
use fixture_tests::commit_decode_budget_within;
