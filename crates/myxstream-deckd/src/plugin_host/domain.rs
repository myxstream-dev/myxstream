//! Installed bundled profiles, device presentation and inspector context lookup.

#[path = "domain/operations.rs"]
mod operations;
#[path = "domain/presentation.rs"]
mod presentation;

#[cfg(test)]
#[path = "domain/tests.rs"]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

use myxstream_core::values::{Id, PackageId};
use myxstream_deck_model::codec::values as stored_values;
use myxstream_deck_model::device::{DeviceDescriptor, descriptors};
use myxstream_ipc::dto::deck::common::{BundledProfileName, DeviceId, SdkDeviceType, SlotKind};
use myxstream_ipc::dto::plugin::{errors, package};
use myxstream_ipc::error::RpcError;
use myxstream_ipc::types::{BoundedVec, Name};
use myxstream_plugins::package::manifest::{self, Member};
use myxstream_plugins::package::report::BundledProfile;
use myxstream_plugins::sdk_provider::SdkProvider;
use myxstream_plugins::sdk_provider::resources::ActionResourceStore;
use myxstream_store::atomic::read_regular_file;
use serde_json::Map;

use presentation::supports_sdk_device_type;
pub(crate) use presentation::{plugin_image_size, sdk_device_type};

use crate::assets::Library;
use crate::engine::Handle;

/// Real profile/package domain implementation. Serve start-up constructs it
/// with the already-loaded engine and asset library.
#[derive(Clone, Debug)]
pub(crate) struct RealPluginDomain {
    engine: Handle,
    assets: Library,
    resources: Arc<ActionResourceStore>,
    sdk: Arc<SdkProvider>,
}

impl RealPluginDomain {
    #[must_use]
    pub(crate) const fn new(
        engine: Handle,
        assets: Library,
        resources: Arc<ActionResourceStore>,
        sdk: Arc<SdkProvider>,
    ) -> Self {
        Self {
            engine,
            assets,
            resources,
            sdk,
        }
    }
}

#[cfg_attr(test, derive(Clone))]
pub(super) struct InstalledPackage {
    pub(super) id: PackageId,
    pub(super) installation: Id,
    pub(super) folder: PathBuf,
}

/// Read the effective installed manifest using the package loader's overlay rules.
pub(super) fn profiles(folder: &Path) -> Result<Vec<BundledProfile>, RpcError> {
    use myxstream_plugins::package::archive::{MAX_MANIFEST_BYTES, normalise_package_path};

    let read = |name: &str| {
        read_regular_file(folder, &folder.join(name), MAX_MANIFEST_BYTES)
            .map_err(|_| errors::bundled_profile_unavailable())
    };
    let raw = read("manifest.json")?.ok_or_else(errors::bundled_profile_unavailable)?;
    let overlay = read("manifest.linux.json")?;
    let name = folder
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .ok_or_else(errors::bundled_profile_unavailable)?;
    let effective = manifest::project(&raw, overlay.as_deref(), name)
        .map_err(|_| errors::bundled_profile_unavailable())?;
    if effective.overlay_changed_identity {
        return Err(errors::bundled_profile_unavailable());
    }
    let document = serde_json::to_value(effective.document)
        .map_err(|_| errors::bundled_profile_unavailable())?;
    let Some(rows) = Member::Profiles
        .get(&document)
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(Vec::new());
    };
    if rows.len() > package::MAX_BUNDLED_PROFILES {
        return Err(errors::report_too_large());
    }
    let mut seen = BTreeSet::new();
    let mut result = Vec::new();
    for row in rows {
        let Some(name) = Member::ProfileName
            .get(row)
            .and_then(serde_json::Value::as_str)
        else {
            continue;
        };
        let Some(device_type) = Member::ProfileDeviceType
            .get(row)
            .and_then(serde_json::Value::as_u64)
        else {
            continue;
        };
        let Ok(device_type) = u8::try_from(device_type) else {
            continue;
        };
        if device_type > 13
            || name.ends_with(".streamDeckProfile")
            || normalise_package_path(name).as_deref() != Some(name)
            || BundledProfileName::new(name.to_owned()).is_err()
            || !seen.insert((name, device_type))
        {
            continue;
        }
        let flag = |member: Member| {
            member
                .get(row)
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
        };
        result.push(BundledProfile {
            name: name.to_owned(),
            device_type,
            readonly: flag(Member::ProfileReadonly),
            dont_auto_switch_when_installed: flag(Member::ProfileSwitchPreference),
            auto_install: manifest::profile_auto_install(row),
        });
    }
    Ok(result)
}
