//! Project removal locations from the authoring snapshot bound to the token.

use std::collections::BTreeSet;

use myxstream_actions::manifest::Manifest;
use myxstream_core::roots::Roots;
use myxstream_core::values::{Id, PackageId};
use myxstream_deck_model::codec::deck_state::{Control, GestureKind, SlotKind};
use myxstream_deck_model::codec::values::Name;
use myxstream_ipc::dto::deck::common::DeviceId;
use myxstream_ipc::dto::plugin::errors;
use myxstream_ipc::dto::plugin::installed::{MAX_REMOVAL_LOCATIONS, RemovalKind, RemovalLocation};
use myxstream_ipc::error::RpcError;
use myxstream_ipc::types::{BoundedVec, Count, ExternalText};
use myxstream_plugins::stores::PluginStoreError;
use myxstream_plugins::stores::settings::SettingsStore;

use crate::engine::{Snapshot, assignments};

use super::super::native::NativeHost;
use super::State;

type Locations = BoundedVec<RemovalLocation, 0, MAX_REMOVAL_LOCATIONS>;

impl State {
    pub(super) async fn recover_removals(&self) {
        let pending = self
            .disk(|store| Ok(store.pending_removals().cloned().collect::<Vec<_>>()))
            .await;
        match pending {
            Ok(ids) => {
                for id in ids {
                    self.retry_removal(&id, true).await;
                }
            }
            Err(error) => tracing::warn!(?error, "pending plugin removals could not be read"),
        }
    }

    pub(super) async fn retry_removal(&self, id: &PackageId, startup: bool) {
        let files = {
            let Some((_work, publication)) = self.settings.transaction().await else {
                tracing::warn!(plugin = %id, "pending plugin cleanup could not acquire the settings fence");
                return;
            };
            let snapshot = self.seams.engine.committed();
            // Only the verified settings sweep deletes settings on startup.
            let retain = startup
                || !assignments::catalogue_armed(&snapshot)
                || assignments::referenced(&snapshot, id);
            drop(publication);
            self.purge_files(id, retain).await
        };
        let _ = self.purge_display(id, files).await;
    }

    pub(super) async fn purge_files(
        &self,
        id: &PackageId,
        retain_settings: bool,
    ) -> Result<Option<Result<(), RpcError>>, RpcError> {
        let target = id.to_owned();
        // clone: the cleanup worker owns its resolved roots.
        let roots = self.seams.roots.clone();
        self.disk(move |store| {
                let committed = store.removal_committed(&target).map_err(|error| {
                    tracing::warn!(plugin = %target, %error, "removed plugin index could not be synced");
                    errors::package_durability_uncertain()
                })?;
                Ok(committed.then(|| {
                    let files = files(&roots, &target, retain_settings);
                    let folder = store.remove_parked_folder(&target).map_err(|error| {
                        tracing::warn!(plugin = %target, %error, "removed plugin folder could not be purged");
                        errors::package_durability_uncertain()
                    });
                    files.and(folder)
                }))
            })
            .await
    }

    pub(super) async fn purge_display(
        &self,
        id: &PackageId,
        files: Result<Option<Result<(), RpcError>>, RpcError>,
    ) -> Result<(), RpcError> {
        let Some(files) = files? else {
            return Ok(());
        };
        let display_saved = self.seams.runtime.package_removed(id).await;
        self.seams.library.forget_plugin_picture_warnings(id);
        files?;
        if !display_saved {
            return Err(errors::package_durability_uncertain());
        }
        self.retire_removal(id).await
    }

    async fn retire_removal(&self, id: &PackageId) -> Result<(), RpcError> {
        let target = id.to_owned();
        self.disk(move |store| {
            store.finish_removal(&target).map_err(|error| {
                tracing::warn!(plugin = %target, %error, "removed plugin transaction could not be cleared");
                errors::package_durability_uncertain()
            })
        })
        .await
    }
}

fn files(roots: &Roots, id: &PackageId, retain_settings: bool) -> Result<(), RpcError> {
    let settings = if retain_settings {
        Ok(())
    } else {
        SettingsStore::remove_package(roots, id)
    };
    let run_files = NativeHost::remove_run_files(roots.state_dir(), id);
    let failures = [settings.err(), run_files.err().map(PluginStoreError::from)];
    for error in failures.iter().flatten() {
        tracing::warn!(plugin = %id, %error, "removed plugin files could not be purged");
    }
    if failures.iter().any(Option::is_some) {
        Err(errors::package_durability_uncertain())
    } else {
        Ok(())
    }
}

pub(super) fn locations(
    snapshot: &Snapshot,
    package: &PackageId,
    manifest: Option<&Manifest>,
) -> Result<(Count, Locations), RpcError> {
    let state = snapshot.catalog.state();
    let mut decks = state
        .collections
        .iter()
        .map(|(id, collection)| {
            let name = snapshot
                .settings
                .get(id)
                .and_then(|document| document.settings().name.as_ref())
                .map(|name| name.as_str().to_owned())
                .or_else(|| {
                    state
                        .devices
                        .get(id)
                        .map(|device| crate::wire::device_model(device).into_owned())
                })
                .unwrap_or_else(|| id.as_str().to_owned());
            (name, id, collection)
        })
        .collect::<Vec<_>>();
    decks.sort_by(|(name, id, _), (other_name, other_id, _)| {
        (name, id).cmp(&(other_name, other_id))
    });
    let mut preview = Preview {
        package,
        manifest,
        count: 0,
        rows: Vec::new(),
        seen: BTreeSet::new(),
    };
    for (name, id, collection) in decks {
        let mut profiles = collection.profiles.iter().collect::<Vec<_>>();
        profiles.sort_by(|(id, profile), (other_id, other)| {
            (profile.name.as_str(), id).cmp(&(other.name.as_str(), other_id))
        });
        let deck = DeviceId::new(id.to_owned());
        for (profile_id, profile) in profiles {
            preview.seen.clear();
            let site = Site {
                deck: &deck,
                deck_name: &name,
                profile_id,
                profile: profile.name.as_str(),
            };
            let layouts = assignments::current_layouts(snapshot, id, profile_id, &profile.layout)
                .collect::<Vec<_>>();
            let page_count = layouts
                .iter()
                .map(|layout| layout.pages.len())
                .max()
                .unwrap_or(0);
            for page_index in 0..page_count {
                let pages = layouts
                    .iter()
                    .filter_map(|layout| layout.pages.get(page_index))
                    .collect::<Vec<_>>();
                let number = u32::try_from(page_index + 1).ok();
                let slots = pages
                    .iter()
                    .map(|page| {
                        page.keys
                            .len()
                            .max(page.dials.len())
                            .max(usize::from(page.infobar.is_some()))
                    })
                    .max()
                    .unwrap_or(0);
                for position in 0..slots {
                    for kind in [SlotKind::Key, SlotKind::Dial, SlotKind::Infobar] {
                        for page in &pages {
                            if let Some(Some(control)) = page.slots(kind).get(position) {
                                let label = page.name.as_ref().map(Name::as_str);
                                let position = u32::try_from(position + 1).unwrap_or(u32::MAX);
                                preview.visit(control, &site, (number, label), kind, position);
                            }
                        }
                    }
                }
            }
            let mut unplaced = layouts
                .iter()
                .flat_map(|layout| &layout.unplaced)
                .collect::<Vec<_>>();
            unplaced.sort_by_key(|row| (row.index.get(), kind_order(row.kind)));
            for row in unplaced {
                let position = u32::try_from(row.index.get() + 1).unwrap_or(u32::MAX);
                preview.visit(&row.control, &site, (None, None), row.kind, position);
            }
        }
    }
    let rows = Locations::new(preview.rows).map_err(|_| errors::report_too_large())?;
    Ok((Count::new(preview.count).unwrap_or(Count::MAX), rows))
}

const fn kind_order(kind: SlotKind) -> u8 {
    match kind {
        SlotKind::Key => 0,
        SlotKind::Dial => 1,
        SlotKind::Infobar => 2,
    }
}

struct Site<'a> {
    deck: &'a DeviceId,
    deck_name: &'a str,
    profile_id: &'a Id,
    profile: &'a str,
}

struct Preview<'a> {
    package: &'a PackageId,
    manifest: Option<&'a Manifest>,
    count: u64,
    rows: Vec<RemovalLocation>,
    seen: BTreeSet<&'a Id>,
}

impl<'a> Preview<'a> {
    fn visit(
        &mut self,
        control: &'a Control,
        site: &Site<'_>,
        page: (Option<u32>, Option<&str>),
        kind: SlotKind,
        position: u32,
    ) {
        if &control.action.plugin == self.package && self.seen.insert(&control.id) {
            self.count += 1;
            if self.rows.len() < MAX_REMOVAL_LOCATIONS {
                let uuid = control.action.uuid.as_str();
                let name = self
                    .manifest
                    .and_then(|manifest| {
                        manifest
                            .actions
                            .iter()
                            .find(|action| action.uuid.as_str() == uuid)
                    })
                    .and_then(|action| ExternalText::<256>::new(action.name.trim()).ok())
                    .filter(|name| !name.as_str().is_empty())
                    .or_else(|| ExternalText::<256>::new(uuid.trim()).ok())
                    .map_or_else(|| "Unknown action".to_owned(), ExternalText::into_string);
                self.rows.push(RemovalLocation {
                    deck_id: site.deck.to_owned(),
                    deck_name: site.deck_name.to_owned(),
                    profile_id: site.profile_id.to_owned(),
                    profile_name: site.profile.to_owned(),
                    page_number: page.0,
                    page_name: page.1.map(str::to_owned),
                    kind: match kind {
                        SlotKind::Key => RemovalKind::Key,
                        SlotKind::Dial => RemovalKind::Dial,
                        SlotKind::Infobar => RemovalKind::Touch,
                    },
                    position,
                    action_name: name,
                });
            }
        }
        for child in &control.children {
            self.visit(child, site, page, kind, position);
        }
        for gesture in [&control.gestures.double_press, &control.gestures.hold]
            .into_iter()
            .flatten()
        {
            if let GestureKind::Action { control } = &gesture.kind {
                self.visit(control, site, page, kind, position);
            }
        }
        if let Some(bank) = &control.dial_bank {
            for child in &bank.members {
                self.visit(child, site, page, kind, position);
            }
        }
    }
}
