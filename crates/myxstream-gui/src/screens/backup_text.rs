//! Device backup feedback in Settings and Control Desk.

use myxstream_ipc::dto::deck::backup::{BackupPluginIds, RestoreDeviceResult};
use myxstream_ipc::types::PackageId;

pub(super) fn created(mut summary: String, packages: &BackupPluginIds) -> String {
    if !packages.as_slice().is_empty() {
        summary.push_str("\nPlugin settings: ");
        summary.push_str(&package_ids(packages));
        summary.push_str("\nThis backup contains plugin settings that can include sign-in details for the plugins listed, so keep the file private.");
    }
    summary
}

pub(super) fn restored(reply: &RestoreDeviceResult) -> String {
    format!(
        "Plugin settings newly written: {}\nPlugin settings replaced: {}\nPlugin settings failed: {}",
        package_ids(&reply.plugin_settings_restored),
        package_ids(&reply.plugin_settings_replaced),
        package_ids(&reply.plugin_settings_failed),
    )
}

fn package_ids(packages: &BackupPluginIds) -> String {
    let packages = packages.as_slice();
    if packages.is_empty() {
        "none".to_owned()
    } else {
        packages
            .iter()
            .map(PackageId::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    }
}
