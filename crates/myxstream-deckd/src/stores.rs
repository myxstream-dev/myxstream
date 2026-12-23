//! Store validation shared by deckd startup and its offline tools.
//!
//! `builtin_policy` covers offline built-in provider data and stored control validation.
//! `tests` covers the module's test fixtures.

mod builtin_policy;

use builtin_policy::stored_actions;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};

use async_trait::async_trait;
use futures_core::Stream;
use myxstream_actions::events::{InputEvent, ProviderCommand};
use myxstream_actions::manifest::{ActionManifest, Catalogue, Manifest};
use myxstream_actions::provider::{ActionProvider, AuthoringState, CommandStream, Consumed};
use myxstream_actions::{
    ActionId, ContextId, Controller as ProviderController, Error as ActionError, ProviderId,
    Settings,
};
use myxstream_actions_builtin::policy::BuiltinActionCatalogue;
use myxstream_actions_builtin::validators::{StoredSettingsPolicy, mask_stored_settings};
use myxstream_core::roots::inventory::Store;
use myxstream_core::values::Id;
#[cfg(test)]
use myxstream_deck_model::codec::deck_state::Prepared;
use myxstream_deck_model::codec::deck_state::{
    Catalog, Collection, Control, ControlSite, DeckState, Layout,
};
use myxstream_deck_model::codec::device_settings::DeviceSettingsDocument;
use myxstream_deck_model::codec::{LoadError, LoadReason};
use myxstream_plugins::stores::settings::SettingsDocument;
use myxstream_store::FailureReason;
use myxstream_store::atomic::{AtomicConfig, Loaded};
use myxstream_store::locks::{LockSet, PluginSettingsItem};
use myxstream_store::roots::Roots;

use crate::engine::actions::{ActionContract, CatalogueReference, ProviderActions};
use crate::wire::{ControlPolicy, WireChecks};

/// Every deckd store, in `StoreName` / report order.
pub const STORES: [Store; 7] = [
    Store::DeckdPresentation,
    Store::DeckdSettings,
    Store::DeckState,
    Store::DeviceSettings,
    Store::PluginSettings,
    Store::AssetIndex,
    Store::CacheIndex,
];

/// One document that passed its codec and, for deck state, provider and
/// real-wire checks. Stores whose decoded value no caller reads carry no
/// payload: passing the decode is the whole check.
#[expect(
    clippy::large_enum_variant,
    reason = "a transient return value that each caller matches at once; boxing the catalogue would add an allocation per decode"
)]
#[derive(Debug)]
pub enum Decoded {
    /// `S/deckd-presentation.json`.
    DeckdPresentation,
    /// `S/deckd-settings.json`.
    DeckdSettings,
    /// `C/deck-state.json`.
    DeckState(Catalog),
    /// One `C/devices/<Id>.toml`.
    DeviceSettings(DeviceSettingsDocument),
    /// One `C/plugins/settings/<stem>.json`.
    PluginSettings(SettingsDocument),
    /// `D/assets/index.json`.
    AssetIndex,
    /// `K/index.json`.
    CacheIndex,
}

/// A store failure with an optional safe member path.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Failure {
    /// The report reason.
    pub reason: FailureReason,
    /// A codec-known member path, never opaque contents.
    pub at: Option<String>,
}

impl Failure {
    /// A failure without a member path.
    #[must_use]
    pub const fn reason(reason: FailureReason) -> Self {
        Self { reason, at: None }
    }

    fn deck(error: &LoadError) -> Self {
        Self {
            reason: load_reason(error.reason()),
            at: error.path().map(str::to_owned),
        }
    }
}

/// Reads an `AtomicConfig` primary under the caller's lock proof.
///
/// # Errors
///
/// Returns the store failure class when the primary cannot be loaded.
pub fn read(file: &AtomicConfig, locks: &LockSet) -> Result<Loaded, FailureReason> {
    file.load(locks).map_err(|error| error.failure_reason())
}

/// Runs the owning daemon's complete load validation for one stored file.
/// Startup, `check-config`, and `restore-backup` use this same entry point;
/// `roots` and `locks` supply any cross-store reads.
///
/// # Errors
///
/// Returns the first codec, wire-budget, or cross-store failure.
pub fn validate(
    _roots: &Roots,
    store: Store,
    item: Option<&str>,
    bytes: &[u8],
    _locks: &LockSet,
) -> Result<Decoded, Failure> {
    decode(store, item, bytes)
}

pub(crate) fn validate_catalog_file(
    store: Store,
    item: Option<&str>,
    bytes: &[u8],
) -> Result<Decoded, Failure> {
    debug_assert!(matches!(store, Store::DeckState | Store::DeviceSettings));
    decode(store, item, bytes)
}

/// Decodes one store file/item. `item` is required exactly for the five
/// multi-file stores and is the logical item id (a user-facing package id
/// or digest for plugin settings; `package/id` for packages).
///
/// # Errors
///
/// Returns the codec's store failure and safe member path, when available.
fn decode(store: Store, item: Option<&str>, bytes: &[u8]) -> Result<Decoded, Failure> {
    match store {
        Store::DeckdPresentation if item.is_none() => crate::presentation::validate(bytes)
            .map(|_| Decoded::DeckdPresentation)
            .map_err(Failure::reason),
        Store::DeckdSettings if item.is_none() => crate::deck_settings::validate(bytes)
            .map(|_| Decoded::DeckdSettings)
            .map_err(Failure::reason),
        Store::DeckState if item.is_none() => decode_deck_state(bytes),
        Store::DeviceSettings => {
            let id = item
                .and_then(|item| Id::new(item).ok())
                .ok_or_else(|| Failure::reason(FailureReason::Bounds))?;
            DeviceSettingsDocument::parse(bytes, &id)
                .map(Decoded::DeviceSettings)
                .map_err(|error| Failure::deck(&error))
        }
        Store::PluginSettings => {
            let item = item
                .ok_or_else(|| Failure::reason(FailureReason::Bounds))
                .and_then(|item| {
                    PluginSettingsItem::from_user(item)
                        .map_err(|error| Failure::reason(error.failure_reason()))
                })?;
            SettingsDocument::decode(bytes, &item)
                .map(Decoded::PluginSettings)
                .map_err(Failure::reason)
        }
        Store::AssetIndex if item.is_none() => {
            myxstream_deck_model::codec::assets::AssetIndex::decode(bytes)
                .map(|_| Decoded::AssetIndex)
                .map_err(|error| Failure::deck(&error))
        }
        Store::CacheIndex if item.is_none() => {
            myxstream_deck_model::codec::cache::CacheIndex::decode(bytes)
                .map(|_| Decoded::CacheIndex)
                .map_err(|error| Failure::deck(&error))
        }
        _ => Err(Failure::reason(FailureReason::Bounds)),
    }
}

fn decode_deck_state(bytes: &[u8]) -> Result<Decoded, Failure> {
    decode_retained_deck_state(bytes, myxstream_deck_model::codec::DECK_STATE_PARSE_BUDGET)
        .map(Decoded::DeckState)
}

pub(crate) fn decode_retained_deck_state(bytes: &[u8], budget: usize) -> Result<Catalog, Failure> {
    decode_retained_catalogue(bytes, budget, ReferenceScope::Live)
}

pub(crate) fn decode_retained_archive(
    bytes: &[u8],
    budget: usize,
    source_device: Option<&Id>,
) -> Result<Catalog, Failure> {
    decode_retained_catalogue(
        bytes,
        budget,
        ReferenceScope::Archive(source_device.cloned()),
    )
}

fn decode_retained_catalogue(
    bytes: &[u8],
    budget: usize,
    scope: ReferenceScope,
) -> Result<Catalog, Failure> {
    let decoded = DeckState::decode_stored(bytes, budget).map_err(|error| Failure::deck(&error))?;
    let policy = StoredControlPolicy::with_scope(decoded.state(), None, scope)?;
    let checks = WireChecks::new(policy);
    decoded
        .admit_stored(bytes, &checks)
        .map_err(|error| Failure::deck(&error))
}

/// The offline/startup provider policy available from persistent state.
/// Every action, including a stored external action whose runtime is not
/// started in tool mode, goes through the provider contract.
#[derive(Debug)]
pub(crate) struct StoredControlPolicy {
    actions: &'static ProviderActions,
    sites: HashMap<Id, CollectionSites>,
    devices: HashMap<Id, bool>,
    collections: BTreeMap<Id, Arc<Collection>>,
    scope: ReferenceScope,
}

#[derive(Debug)]
enum ReferenceScope {
    Live,
    /// A backup names one real device. A profile archive uses a synthetic one.
    Archive(Option<Id>),
}

impl ReferenceScope {
    fn checks_explicit_device(&self, id: &str) -> bool {
        match self {
            Self::Live => true,
            Self::Archive(source) => source.as_ref().is_some_and(|source| source.as_str() == id),
        }
    }
}

#[derive(Debug)]
struct CollectionSites {
    profiles: HashSet<String>,
    pages: HashMap<Id, HashSet<String>>,
}

impl StoredControlPolicy {
    pub(crate) fn for_commit(state: &DeckState, device: Option<&Id>) -> Result<Self, Failure> {
        Self::with_scope(state, device, ReferenceScope::Live)
    }

    fn with_scope(
        state: &DeckState,
        device: Option<&Id>,
        scope: ReferenceScope,
    ) -> Result<Self, Failure> {
        #[cfg(test)]
        STORED_POLICY_CONSTRUCTIONS.with(|counts| {
            let (full, single) = counts.get();
            counts.set((full + 1, single));
        });
        let actions = stored_actions()?;
        let sites = state
            .collections
            .iter()
            .filter(|(id, _)| device.is_none_or(|device| *id == device))
            .map(|(device, collection)| {
                let pages = collection
                    .profiles
                    .iter()
                    .map(|(profile, value)| {
                        // clone: each namespace owns its profile's lookup identity.
                        (profile.clone(), page_ids(&value.layout))
                    })
                    .collect();
                let profiles = profile_ids(collection);
                // clone: the index owns its device lookup identity.
                (device.clone(), CollectionSites { profiles, pages })
            })
            .collect();
        let devices = state
            .devices
            .iter()
            .filter(|(_, record)| record.invalid.is_none())
            .map(|(id, record)| (id.clone(), record.virtual_device)) // clone: the policy owns each device key.
            .collect();
        Ok(Self {
            actions,
            sites,
            devices,
            // clone: remote lookups share immutable collections without copying their layouts.
            collections: state.collections.clone(),
            scope,
        })
    }
}

impl ControlPolicy for StoredControlPolicy {
    fn normalise(&self, _site: &ControlSite<'_>, control: &mut Control) {
        self.actions.normalise_retired(control);
    }

    fn accepts(&self, site: &ControlSite<'_>, control: &Control) -> bool {
        self.accepts_at(site.device_id, site.profile_id, control)
    }

    fn stored_failure(
        &self,
        site: &ControlSite<'_>,
        control: &Control,
        path: &str,
    ) -> Option<LoadError> {
        let known = |reference: CatalogueReference<'_>| {
            self.reference_resolves(site.device_id, site.profile_id, reference)
        };
        if let Some(key) = self
            .actions
            .unavailable_catalogue_reference(control, &known)
        {
            return Some(LoadError::at(
                LoadReason::Reference,
                format!("{path}.settings.{key}"),
            ));
        }
        (!self.accepts(site, control)).then(|| LoadError::at(LoadReason::Bounds, path))
    }
}

impl StoredControlPolicy {
    fn reference_resolves(
        &self,
        device: &Id,
        profile: &Id,
        reference: CatalogueReference<'_>,
    ) -> bool {
        reference_resolves(
            &self.scope,
            &self.collections,
            &|id| self.devices.get(id).copied(),
            device,
            profile,
            reference,
        )
    }

    /// Check a candidate layout against the same reference namespace as the loader.
    pub(crate) fn accepts_at(&self, device: &Id, profile: &Id, control: &Control) -> bool {
        self.sites.get(device).is_some_and(|site| {
            site.pages.get(profile).is_some_and(|pages| {
                accepts_stored_control(self.actions, control, &site.profiles, pages)
                    && self
                        .actions
                        .catalogue_references_resolve(control, &|reference| {
                            self.reference_resolves(device, profile, reference)
                        })
            })
        })
    }
}

/// Check one edited control against the same settings and references as the loader.
pub(crate) fn accepts_control_at(
    state: &DeckState,
    device: &Id,
    profile: &Id,
    control: &Control,
) -> bool {
    #[cfg(test)]
    STORED_POLICY_CONSTRUCTIONS.with(|counts| {
        let (full, single) = counts.get();
        counts.set((full, single + 1));
    });
    let Ok(actions) = stored_actions() else {
        return false;
    };
    let Some(collection) = state.collections.get(device) else {
        return false;
    };
    collection.profiles.get(profile).is_some_and(|site| {
        accepts_stored_control(
            actions,
            control,
            &profile_ids(collection),
            &page_ids(&site.layout),
        ) && actions.catalogue_references_resolve(control, &|reference| {
            reference_resolves(
                &ReferenceScope::Live,
                &state.collections,
                &|id| {
                    state
                        .devices
                        .get(id)
                        .filter(|row| row.invalid.is_none())
                        .map(|row| row.virtual_device)
                },
                device,
                profile,
                reference,
            )
        })
    })
}

fn reference_resolves(
    scope: &ReferenceScope,
    collections: &BTreeMap<Id, Arc<Collection>>,
    device_type: &impl Fn(&Id) -> Option<bool>,
    holding_device: &Id,
    holding_profile: &Id,
    reference: CatalogueReference<'_>,
) -> bool {
    let (device, profile, id, page) = match reference {
        CatalogueReference::Device { id, virtual_only } => {
            return !scope.checks_explicit_device(id)
                || Id::new(id)
                    .ok()
                    .and_then(|id| device_type(&id))
                    .is_some_and(|virtual_device| !virtual_only || virtual_device);
        }
        CatalogueReference::Profile { device, id } => (device, None, id, false),
        CatalogueReference::Page {
            device,
            profile,
            id,
        } => (device, profile, id, true),
    };
    if device.is_some_and(|device| !scope.checks_explicit_device(device)) {
        return true;
    }
    let device = match device {
        Some(device) => match Id::new(device) {
            Ok(device) if device_type(&device).is_some() => Some(device),
            _ => return false,
        },
        None => None,
    };
    let target = device.as_ref().unwrap_or(holding_device);
    let Some(collection) = collections.get(target).filter(|row| row.invalid.is_none()) else {
        return false;
    };
    let Ok(id) = Id::new(id) else {
        return false;
    };
    if !page {
        return collection
            .profiles
            .get(&id)
            .is_some_and(|row| row.invalid.is_none());
    }
    let Ok(explicit_profile) = profile.map(Id::new).transpose() else {
        return false;
    };
    let profile = explicit_profile.as_ref().or_else(|| {
        if target == holding_device {
            Some(holding_profile)
        } else {
            collection.live_target().map(|(profile, _)| profile)
        }
    });
    profile
        .and_then(|profile| collection.profiles.get(profile))
        .is_some_and(|row| row.invalid.is_none() && row.layout.page(&id).is_some())
}

fn profile_ids(collection: &Collection) -> HashSet<String> {
    collection
        .profiles
        .keys()
        .filter(|id| {
            collection
                .profiles
                .get(*id)
                .is_some_and(|profile| profile.invalid.is_none())
        })
        .map(|id| id.as_str().to_owned())
        .collect()
}

fn page_ids(layout: &Layout) -> HashSet<String> {
    layout
        .pages
        .iter()
        .filter(|page| page.invalid.is_none())
        .map(|page| page.id.as_str().to_owned())
        .collect()
}

fn accepts_stored_control(
    actions: &ProviderActions,
    control: &Control,
    profiles: &HashSet<String>,
    pages: &HashSet<String>,
) -> bool {
    actions
        .publication_error(control, profiles, pages)
        .is_none()
}

/// A deck-model codec reason in the shared store vocabulary.
#[must_use]
pub const fn load_reason(reason: LoadReason) -> FailureReason {
    match reason {
        LoadReason::Syntax => FailureReason::Syntax,
        LoadReason::Version => FailureReason::Version,
        LoadReason::Size => FailureReason::Size,
        LoadReason::Identity => FailureReason::Identity,
        LoadReason::Reference => FailureReason::Reference,
        _ => FailureReason::Bounds,
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod impl_tests;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
use fixture_tests::STORED_POLICY_CONSTRUCTIONS;
#[cfg(test)]
pub(crate) use fixture_tests::stored_policy_constructions;
