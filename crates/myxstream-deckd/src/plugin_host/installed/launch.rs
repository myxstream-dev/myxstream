//! Translate an installed manifest into the SDK provider and action catalogue.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use myxstream_core::prereqs::NodeVersion;
use myxstream_core::values::{Id, PackageId};
use myxstream_ipc::dto::plugin::values::PluginIcon;
use myxstream_ipc::dto::plugin::{catalog, errors, installed as wire};
use myxstream_ipc::error::RpcError;
use myxstream_plugins::package::archive::MAX_MANIFEST_BYTES;
use myxstream_plugins::package::manifest::{
    Member, installed_resource_path, load_installed, project,
};
use myxstream_plugins::package::unpack::{InspectionSummary, RuntimeKind};
use myxstream_plugins::sdk_provider::InstallationProfile;
use myxstream_plugins::sdk_provider::display::FeedbackLayouts;
use myxstream_plugins::stores::installed::Entry;
use myxstream_store::atomic::read_regular_file;

use crate::assets::{ImportedPluginPicture, Library, PluginSvgSource};

use super::{Plugin, Supervision};

#[derive(Default)]
pub(super) struct Icons {
    package: Option<PluginIcon>,
    pub(super) thumbnail: Option<wire::PackageIcon>,
    category: Option<PluginIcon>,
    actions: HashMap<String, PluginIcon>,
    svg_sources: Vec<Arc<PluginSvgSource>>,
}

pub(super) async fn load(
    library: &Library,
    folder: PathBuf,
    record: Entry,
    id: Id,
) -> io::Result<Plugin> {
    let decoder = library.clone(); // clone: the blocking worker retains the artwork decoder.
    let (installed, folder, profiles, thumbnail) = tokio::task::spawn_blocking(move || {
        let installed = load_installed(&folder).map_err(io::Error::other)?;
        let profiles = super::super::domain::profiles(&folder).map(Arc::from);
        let thumbnail = package_icon(&decoder, &folder, &installed.manifest.icon);
        Ok::<_, io::Error>((installed, folder, profiles, thumbnail))
    })
    .await??;
    let mut manifest = installed.manifest;
    let mut assets = HashMap::new();
    let mut icons = Icons {
        thumbnail,
        ..Icons::default()
    };
    if let Some(asset) = image_asset(library, &folder, &mut assets, &manifest.icon).await {
        icons.package = library.plugin_icon(asset).await;
    }
    if let Some(name) = manifest.category_icon.as_deref()
        && let Some(asset) = image_asset(library, &folder, &mut assets, name).await
    {
        icons.category = library.plugin_icon(asset).await;
    }
    for action in &mut manifest.actions {
        let default = image_asset(library, &folder, &mut assets, &action.icon).await;
        // clone: each consumer retains the same immutable artwork.
        if let Some(asset) = default.clone()
            && let Some(icon) = library.plugin_icon(asset).await
        {
            icons.actions.insert(action.uuid.as_str().to_owned(), icon);
        }
        for state in &mut action.states {
            state.image = image_asset(library, &folder, &mut assets, &state.image)
                .await
                // clone: each consumer retains the same immutable artwork.
                .or_else(|| default.clone())
                .unwrap_or_default();
        }
    }
    icons.svg_sources = assets
        .into_values()
        .flatten()
        .filter_map(|art| art.svg)
        .collect();
    Ok(Plugin {
        record,
        id,
        manifest: Some(manifest),
        entry: installed.entry,
        runtime: installed.runtime,
        declared_capabilities: installed.unprovided_capabilities,
        observations: super::CapabilityUse::default(),
        capability_retry: None,
        icons,
        profiles,
        failure: None,
        supervision: Supervision::default(),
    })
}

async fn image_asset(
    library: &Library,
    folder: &Path,
    cache: &mut HashMap<String, Option<ImportedPluginPicture>>,
    reference: &str,
) -> Option<String> {
    if reference.is_empty() {
        return None;
    }
    if let Some(artwork) = cache.get(reference) {
        // clone: each manifest consumer owns the shared content address.
        return artwork.as_ref().map(|artwork| artwork.asset.clone());
    }
    let artwork = library.import_plugin_picture(folder, reference).await;
    // clone: the manifest and setup cache both retain the artwork address.
    let asset = artwork.as_ref().map(|artwork| artwork.asset.clone());
    cache.insert(reference.to_owned(), artwork);
    asset
}

/// Choose the manifest image before selecting its decoder.
/// Extensionless paths may contain dots in the state name.
fn manifest_image_path(folder: &Path, reference: &str) -> Option<(PathBuf, bool)> {
    if let Some(extension) = Path::new(reference).extension() {
        let svg = extension.eq_ignore_ascii_case("svg");
        if svg || extension.eq_ignore_ascii_case("png") {
            return installed_resource_path(folder, reference).map(|path| (path, svg));
        }
    }
    [(".svg", true), ("@2x.png", false), (".png", false)]
        .into_iter()
        .find_map(|(suffix, svg)| {
            installed_resource_path(folder, &format!("{reference}{suffix}")).map(|path| (path, svg))
        })
}

/// Icon for a private staging folder. Use the effective manifest, including
/// its Linux overlay, without requiring the installed action projection.
pub(super) fn inspect_icon(library: &Library, folder: &Path) -> Option<wire::PackageIcon> {
    let manifest =
        read_regular_file(folder, &folder.join("manifest.json"), MAX_MANIFEST_BYTES).ok()??;
    let overlay = read_regular_file(
        folder,
        &folder.join("manifest.linux.json"),
        MAX_MANIFEST_BYTES,
    )
    .ok()
    .flatten();
    let name = folder.file_name()?.to_str()?;
    let projected = project(&manifest, overlay.as_deref(), name).ok()?;
    let myxstream_core::json::Value::String(reference) =
        Member::PluginIcon.member(&projected.document)?
    else {
        return None;
    };
    package_icon(library, folder, reference)
}

/// Read the chosen image within the package and the decoder's source limit.
fn package_icon(library: &Library, folder: &Path, reference: &str) -> Option<wire::PackageIcon> {
    if reference.is_empty() {
        return None;
    }
    let folder = folder.canonicalize().ok()?;
    let (path, svg) = manifest_image_path(&folder, reference)?;
    let limit = if svg {
        myxstream_render::MAX_PLUGIN_SVG_BYTES
    } else {
        crate::assets::MAX_FILE_BYTES
    };
    let bytes = read_regular_file(&folder, &path, u64::try_from(limit).ok()?).ok()??;
    library.package_thumbnail(&bytes, svg)
}

pub(super) fn profile(plugin: &Plugin, directory: &Path) -> Option<InstallationProfile> {
    let manifest = plugin.manifest.as_ref()?.to_owned();
    let admitted = manifest
        .actions
        .iter()
        .flat_map(|action| {
            action
                .controllers
                .iter()
                .map(|controller| (action.uuid.as_str().to_owned(), *controller))
        })
        .collect();
    Some(InstallationProfile {
        // clone: the record and its consumer each retain this identity data.
        installation: plugin.id.clone(),
        // clone: the record and its consumer each retain this identity data.
        package: plugin.record.id.clone(),
        manifest,
        admitted,
        package_root: directory.join(format!("{}.sdPlugin", plugin.record.id)),
        layouts: FeedbackLayouts::default(),
        language: String::from("en"),
        platform_version: String::new(),
    })
}

pub(super) fn catalogue_row(plugin: &Plugin) -> Result<Option<catalog::PluginProvider>, RpcError> {
    // clone: the source retains its manifest while this projection changes it.
    let Some(mut manifest) = plugin.manifest.clone() else {
        return Ok(None);
    };
    manifest.uuid = Some(myxstream_actions::PluginUuid::new(
        plugin.record.id.as_str(),
    ));
    manifest
        .actions
        .retain(|action| action.visible_in_actions_list);
    crate::wire::catalog::plugin_provider_with_icons(
        &plugin.id,
        &manifest,
        // clone: each consumer retains the same immutable artwork.
        plugin.icons.package.clone(),
        // clone: each consumer retains the same immutable artwork.
        plugin.icons.category.clone(),
        &|uuid| plugin.icons.actions.get(uuid),
    )
    .map_err(|_| errors::report_too_large())
}

pub(super) const fn runtime(kind: RuntimeKind) -> wire::Runtime {
    match kind {
        RuntimeKind::Native => wire::Runtime::Native,
        RuntimeKind::Node => wire::Runtime::Node,
        _ => wire::Runtime::Unsupported,
    }
}

pub(super) fn summary(
    summary: InspectionSummary,
    node_version: Option<NodeVersion>,
    icon: Option<wire::PackageIcon>,
) -> Result<wire::Summary, RpcError> {
    Ok(wire::Summary {
        id: PackageId::new(summary.id).map_err(|_| errors::not_installable())?,
        name: summary.name,
        author: summary.author,
        version: summary.version,
        runtime: runtime(summary.runtime),
        node_version: node_version
            .filter(|_| summary.runtime == RuntimeKind::Node)
            .map(|version| version.to_string()),
        entry: summary
            .entry_point
            .map(|entry| entry.to_string_lossy().into_owned()),
        unsupported_reason: match summary.runtime {
            RuntimeKind::Unsupported(reason) => Some(reason.to_string()),
            _ => None,
        },
        icon,
        actions: summary
            .actions
            .into_iter()
            .map(|action| wire::Action {
                uuid: action.uuid,
                name: action.name,
                controllers: action.controllers,
            })
            .collect(),
        has_settings_page: summary.has_settings_page,
        unprovided_capabilities: super::capability_notices(summary.unprovided_capabilities),
        warnings: summary.warnings.into_iter().map(str::to_owned).collect(),
        skipped_links: summary
            .skipped_links
            .into_iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect(),
    })
}
