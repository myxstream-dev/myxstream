//! Startup recovery, garbage collection, and reference discovery.

use super::{
    Asset, BTreeMap, BTreeSet, BoundSocket, Catalog, Control, Digest, Duration, EXIT_FAILURE,
    EXIT_OK, GestureKind, Id, PackageId, StoreName,
};

use myxstream_deck_model::codec::device_settings::DeviceSettingsDocument;
use myxstream_ipc::types::StoreState;

/// A stop that arrived while the startup store worker runs. The blocking
/// worker cannot be cancelled, so it gets `bound` to
/// finish its crash-safe store work while the instance lock is held. If it
/// overruns, `exit` ends the process here, still holding the lock, as the
/// HID and catalogue stop timeouts do: returning would let `run` release the
/// lock while the worker thread may still write a store. `exit` returns only
/// in tests.
pub(super) async fn stop_during_startup<T>(
    worker: tokio::task::JoinHandle<T>,
    bound: Duration,
    close_socket: impl FnOnce(),
    exit: impl FnOnce(u8),
) -> u8 {
    if tokio::time::timeout(bound, worker).await.is_err() {
        tracing::error!(
            "startup store worker did not finish within the stop bound; exiting before releasing the instance lock"
        );
        close_socket();
        exit(EXIT_FAILURE);
        return EXIT_FAILURE;
    }
    close_socket();
    EXIT_OK
}

/// Ends the process with the instance lock still held. No destructor runs,
/// so the kernel releases the lock only at exit teardown, once every thread
/// of the process is gone.
pub(super) fn exit_holding_lock(status: u8) {
    std::process::exit(i32::from(status));
}

pub(super) fn startup_failed(socket: BoundSocket, error: std::fmt::Arguments<'_>) -> u8 {
    tracing::error!("deckd startup failed: {error}");
    let _closed = socket.close();
    EXIT_FAILURE
}

type ResourceReferences = BTreeMap<PackageId, BTreeSet<Id>>;
type AssetReferences = BTreeSet<Digest>;
type AssetResourceReferences = BTreeSet<(Id, Id)>;

/// Which startup GC sweeps may run (under the relevant locks). A
/// sweep runs only when every reference source it reads was admitted: a
/// failed source would make live references look orphaned.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct StartupGc {
    /// Action-resource instances are referenced only from the catalog.
    pub(crate) resources: bool,
    /// Asset blobs are referenced from the catalogue, every device-settings
    /// screensaver and the asset index itself.
    pub(crate) assets: bool,
}

impl StartupGc {
    pub(crate) fn decide(
        problems: &[myxstream_ipc::dto::deck::status::DeckStoreStatus],
        asset_index_degraded: bool,
    ) -> Self {
        let failed = |store: StoreName| {
            problems.iter().any(|problem| {
                problem.get().store() == store && problem.get().state() == StoreState::Failed
            })
        };
        let catalog = !failed(StoreName::DeckState);
        Self {
            resources: catalog,
            assets: catalog && !failed(StoreName::DeviceSettings) && !asset_index_degraded,
        }
    }
}

pub(crate) fn catalog_references(
    catalog: &Catalog,
    settings: &BTreeMap<Id, DeviceSettingsDocument>,
) -> (ResourceReferences, AssetReferences, AssetResourceReferences) {
    let mut resources = BTreeMap::<PackageId, BTreeSet<Id>>::new();
    let mut assets = BTreeSet::new();
    let mut asset_resources = BTreeSet::new();
    for collection in catalog.state().collections.values() {
        for profile in collection.profiles.values() {
            for page in &profile.layout.pages {
                for background in [
                    page.appearance.keys.as_ref(),
                    page.appearance.touch_strip.as_ref(),
                ]
                .into_iter()
                .flatten()
                {
                    if let Some(asset) = &background.asset {
                        insert_asset(&mut assets, asset);
                    }
                }
                for control in page.keys.iter().chain(&page.dials).flatten() {
                    control_references(
                        control,
                        profile
                            .bundle_source
                            .as_ref()
                            .map(|source| &source.installation_id),
                        &mut resources,
                        &mut assets,
                        &mut asset_resources,
                    );
                }
            }
            for row in &profile.layout.unplaced {
                control_references(
                    &row.control,
                    profile
                        .bundle_source
                        .as_ref()
                        .map(|source| &source.installation_id),
                    &mut resources,
                    &mut assets,
                    &mut asset_resources,
                );
            }
        }
    }
    for document in settings.values() {
        for asset in [
            document.settings().screensaver.asset.as_ref(),
            document.settings().screensaver.touch_asset.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            insert_asset(&mut assets, asset);
        }
    }
    // Profile archives conservatively treat every syntactically valid
    // `asset:<digest>` string in the admitted catalogue as a reference,
    // including opaque provider settings and forward-compatible members.
    if let Ok(bytes) = catalog.encode()
        && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes)
    {
        collect_json_assets(&value, &mut assets);
    }
    (resources, assets, asset_resources)
}

fn collect_json_assets(value: &serde_json::Value, assets: &mut BTreeSet<Digest>) {
    match value {
        serde_json::Value::String(text) => {
            if let Ok(asset) = Asset::new(text.as_str()) {
                insert_asset(assets, &asset);
            }
        }
        serde_json::Value::Array(values) => {
            for value in values {
                collect_json_assets(value, assets);
            }
        }
        serde_json::Value::Object(values) => {
            for value in values.values() {
                collect_json_assets(value, assets);
            }
        }
        serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {}
    }
}

fn control_references(
    control: &Control,
    installation: Option<&Id>,
    resources: &mut ResourceReferences,
    assets: &mut AssetReferences,
    asset_resources: &mut AssetResourceReferences,
) {
    resources
        .entry(control.action.plugin.clone()) // clone: the reference index owns its package key.
        .or_default()
        .insert(control.id.clone()); // clone: the reference set owns its control identity.
    if let Some(installation) = installation {
        asset_resources.insert((
            installation.clone(), // clone: the resource reference owns both tuple identities.
            control.id.clone(),   // clone: the resource reference owns both tuple identities.
        ));
    }
    for state in &control.states {
        if let Ok(asset) = Asset::new(state.image.as_str()) {
            insert_asset(assets, &asset);
        }
    }
    for child in &control.children {
        control_references(child, installation, resources, assets, asset_resources);
    }
    for gesture in [&control.gestures.double_press, &control.gestures.hold]
        .into_iter()
        .flatten()
    {
        if let GestureKind::Action { control } = &gesture.kind {
            control_references(control, installation, resources, assets, asset_resources);
        }
    }
    if let Some(bank) = &control.dial_bank {
        for member in &bank.members {
            control_references(member, installation, resources, assets, asset_resources);
        }
    }
}

fn insert_asset(assets: &mut BTreeSet<Digest>, asset: &Asset) {
    if let Ok(digest) = Digest::new(asset.digest()) {
        assets.insert(digest);
    }
}
