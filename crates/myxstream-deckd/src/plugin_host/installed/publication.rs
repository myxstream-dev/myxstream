//! Installed plugin views, action availability and lifecycle notifications.

use super::{
    Arc, BTreeSet, InstallationRemovedParams, InstalledActionOffers, LifecycleChangedParams,
    NodeRuntime, PackageChange, PackageId, Plugin, PluginNotification, Progress, PublishedPackage,
    Revision, RevisionParams, RpcError, RunFields, RuntimeKind, StartFailure, State, View,
    capability_notices, catalog, early_exit_text, errors, installation_id, launch,
    record_capability_use, wire,
};

impl State {
    pub(super) fn result(&self, id: &PackageId) -> Result<wire::PluginResult, RpcError> {
        self.plugins
            .get(id)
            .map(|plugin| {
                let fields = self.run_fields(plugin, &self.seams.sdk.installed_running());
                wire::PluginResult {
                    plugin: self.row(plugin, fields),
                }
            })
            .ok_or_else(wire::not_installed)
    }

    fn run_fields(&self, plugin: &Plugin, running: &BTreeSet<PackageId>) -> RunFields {
        let entry = &plugin.record;
        let needs_node = matches!(plugin.failure, Some(StartFailure::NeedsNode(_)));
        let blocked = self.host.is_blocked(&entry.id);
        let progress = self.host.progress(&entry.id);
        let status = if blocked || !entry.enabled {
            wire::Status::Stopped
        } else if matches!(plugin.runtime, RuntimeKind::Unsupported(_)) {
            wire::Status::Unsupported
        } else if needs_node {
            wire::Status::NeedsNode
        } else if plugin.supervision.keeps_failing {
            wire::Status::KeepsFailing
        } else {
            match progress {
                Some(Progress::Registered) => wire::Status::Running,
                Some(Progress::NotResponding) => wire::Status::NotResponding,
                Some(Progress::Starting) => wire::Status::Starting,
                None if running.contains(&entry.id) => wire::Status::Running,
                _ => wire::Status::Stopped,
            }
        };
        RunFields {
            used_unprovided_capabilities: capability_notices(
                entry.used_unprovided_capabilities.iter().copied(),
            ),
            status,
            failure: if blocked {
                Some(
                    "Its processes could not be confirmed stopped. Restart to try again."
                        .to_owned(),
                )
            } else if entry.enabled
                && matches!(progress, Some(Progress::Ending(Some(death)) | Progress::Finished(Some(death)))
                    if death.registered.is_none())
            {
                Some(early_exit_text())
            } else {
                entry
                    .enabled
                    .then(|| match plugin.failure {
                        Some(StartFailure::NeedsNode(version)) => {
                            let requirement = "Node.js 20 or newer is needed";
                            Some(version.map_or_else(
                                || requirement.to_owned(),
                                |version| format!("{requirement} (found {version})"),
                            ))
                        }
                        Some(StartFailure::Manifest) => {
                            Some("The installed plugin manifest could not be read.".to_owned())
                        }
                        Some(StartFailure::Launch) => {
                            Some("The plugin could not start.".to_owned())
                        }
                        Some(StartFailure::EarlyExit) if status != wire::Status::Running => {
                            Some(early_exit_text())
                        }
                        Some(StartFailure::EarlyExit) | None => None,
                    })
                    .flatten()
            },
        }
    }

    pub(super) fn row(&self, plugin: &Plugin, run: RunFields) -> wire::Plugin {
        let entry = &plugin.record;
        let needs_node = matches!(plugin.failure, Some(StartFailure::NeedsNode(_)));
        wire::Plugin {
            // clone: the record and its consumer each retain this identity data.
            id: entry.id.clone(),
            // clone: the wire reply owns this manifest or index field.
            name: entry.name.clone(),
            // clone: the wire reply owns this manifest or index field.
            author: entry.author.clone(),
            // clone: the wire reply owns this manifest or index field.
            version: entry.version.clone(),
            enabled: entry.enabled,
            installed_at: entry.installed_at.to_string(),
            // clone: the wire reply owns this manifest or index field.
            source_filename: entry.source_filename.clone(),
            runtime: launch::runtime(plugin.runtime),
            unprovided_capabilities: capability_notices(
                plugin.declared_capabilities.iter().copied(),
            ),
            used_unprovided_capabilities: run.used_unprovided_capabilities,
            // clone: the published row owns the optional thumbnail.
            icon: plugin.icons.thumbnail.clone(),
            status: run.status,
            failure: run.failure,
            log_file: (plugin.runtime == RuntimeKind::Native
                || (plugin.runtime == RuntimeKind::Node && !needs_node))
                .then(|| {
                    super::super::native::log_path(self.seams.roots.state_dir(), &entry.id)
                        .to_string_lossy()
                        .into_owned()
                }),
        }
    }

    pub(super) fn rows<'a>(
        &self,
        plugins: impl Iterator<Item = (&'a Plugin, RunFields)>,
    ) -> Vec<wire::Plugin> {
        // 4 MiB of the reply is reserved for non-icon fields.
        let mut icon_budget = 12_usize * 1024 * 1024;
        let mut rows: Vec<_> = plugins
            .map(|(plugin, fields)| self.row(plugin, fields))
            .collect();
        let mut icon_rows: Vec<_> = rows
            .iter_mut()
            .filter(|row| row.icon.is_some())
            .map(|row| (row.name.to_lowercase(), row))
            .collect();
        icon_rows.sort_unstable_by(|(name, row), (other_name, other)| {
            (name, &row.id).cmp(&(other_name, &other.id))
        });
        for (_, row) in icon_rows {
            if let Some(icon) = &row.icon {
                let wire_bytes = "data:image/png;base64,".len() + icon.png().len().div_ceil(3) * 4;
                if let Some(left) = icon_budget.checked_sub(wire_bytes) {
                    icon_budget = left;
                } else {
                    row.icon = None;
                    icon_budget = 0;
                }
            }
        }
        rows
    }

    pub(super) fn publish_view(&self) {
        let running = self.seams.sdk.installed_running();
        let plugins = self.rows(
            self.plugins
                .values()
                .map(|plugin| (plugin, self.run_fields(plugin, &running))),
        );
        self.views.send_replace(Arc::new(View {
            catalog: self.catalog(),
            list: wire::PluginList {
                revision: self.revision(),
                plugins,
            },
            node_version: self.node.as_ref().and_then(NodeRuntime::version),
            packages: Arc::new(
                self.plugins
                    .iter()
                    .map(|(id, plugin)| {
                        (
                            id.to_owned(),
                            PublishedPackage {
                                installation: plugin.id.clone(), // clone: the published profile view retains its own installation id.
                                // clone: the published listing shares immutable profile metadata.
                                profiles: plugin.profiles.clone(),
                            },
                        )
                    })
                    .collect(),
            ),
        }));
    }

    pub(super) fn catalog(&self) -> Result<catalog::ActionCatalog, RpcError> {
        let builtin =
            super::super::backend::builtin_catalog_provider().map_err(|error| error.error)?;
        let mut plugins = Vec::new();
        for plugin in self.plugins.values().filter(|plugin| plugin.record.enabled) {
            if let Some(row) = launch::catalogue_row(plugin)? {
                plugins.push(row);
            }
        }
        crate::wire::catalog::action_catalog(self.revision(), builtin, plugins)
            .map_err(|_| errors::report_too_large())
    }

    pub(super) fn revision(&self) -> Revision {
        self.seams.engine.committed().revision
    }

    pub(super) fn refresh(&mut self) {
        let mut inventory = InstalledActionOffers::default();
        for (id, plugin) in &self.plugins {
            let Some(manifest) = &plugin.manifest else {
                inventory.unreadable_plugins.insert(id.as_str().to_owned());
                continue;
            };
            for action in &manifest.actions {
                let key = (id.as_str().to_owned(), action.uuid.as_str().to_owned());
                if action.supported_in_multi_actions {
                    inventory
                        .container_controllers
                        // clone: the wire reply owns this manifest or index field.
                        .insert(key.to_owned(), action.controllers.clone());
                }
                inventory.offers.insert(key);
            }
        }
        self.seams.display.replace_direct_inventory(inventory);
        self.refresh_run_state(false);
        for plugin in self.plugins.values() {
            self.seams.runtime.provider_changed(&plugin.id);
        }
    }

    pub(super) fn refresh_run_state(&mut self, session_changed: bool) {
        let running = self.seams.sdk.installed_running();
        let current = self
            .plugins
            .keys()
            .filter(|id| {
                !running.contains(id)
                    || self.host.is_blocked(id)
                    || matches!(
                        self.host.progress(id),
                        Some(Progress::Ending(_) | Progress::Finished(_))
                    )
            })
            .map(PackageId::to_owned)
            .collect();
        let availability_changed = self.unavailable != current;
        if availability_changed {
            self.seams.display.replace_unavailable(&current);
            self.unavailable = current;
        }
        if availability_changed || session_changed {
            for plugin in self.plugins.values() {
                self.seams.runtime.provider_changed(&plugin.id);
            }
        }
    }

    pub(super) async fn publish_capability_use(&mut self) {
        record_capability_use(&self.disk, &mut self.plugins, false).await;
        self.publish_run_state().await;
    }

    pub(super) async fn publish_run_state(&self) {
        let before = Arc::clone(&self.views.borrow()); // clone: the read guard ends before the revision await.
        let running = self.seams.sdk.installed_running();
        // Change detection and publication use the same samples of host progress.
        let fields: Vec<_> = self
            .plugins
            .values()
            .map(|plugin| self.run_fields(plugin, &running))
            .collect();
        let changed_indices: Vec<_> = before
            .list
            .plugins
            .iter()
            .zip(&fields)
            .enumerate()
            .filter_map(|(index, (row, run))| run.differs_from(row).then_some(index))
            .collect();
        if changed_indices.is_empty() {
            return;
        }
        let plugins = self.rows(self.plugins.values().zip(fields));
        let Ok(revision) = self.seams.engine.advance_revision().await else {
            return;
        };
        let notifications: Vec<_> = changed_indices
            .into_iter()
            .filter_map(|index| plugins.get(index))
            .map(|plugin| LifecycleChangedParams {
                revision,
                id: plugin.id.clone(), // clone: the notification retains its id after publishing the view.
                enabled: plugin.enabled,
                status: plugin.status,
                // clone: the notification and snapshot both publish the disclosures.
                unprovided_capabilities: plugin.unprovided_capabilities.clone(),
                // clone: the notification and snapshot both publish the disclosures.
                used_unprovided_capabilities: plugin.used_unprovided_capabilities.clone(),
            })
            .collect();
        self.views.send_replace(Arc::new(View {
            // clone: both published views share the last catalogue projection.
            catalog: before.catalog.clone(),
            list: wire::PluginList { revision, plugins },
            node_version: before.node_version,
            // clone: a runtime-only update keeps the published package metadata.
            packages: Arc::clone(&before.packages),
        }));
        for params in notifications {
            self.seams
                .events
                .publish(None, PluginNotification::LifecycleChanged(params));
        }
    }

    pub(super) async fn changed(&mut self, id: &PackageId, change: PackageChange) {
        self.refresh();
        if let Ok(installation) = installation_id(id) {
            self.seams.runtime.provider_changed(&installation);
        }
        let revision = self.seams.engine.advance_revision().await;
        self.publish_view();
        if let Ok(revision) = revision {
            let params = RevisionParams { revision };
            match change {
                PackageChange::Installed => self
                    .seams
                    .events
                    .publish(None, PluginNotification::PackageInvalidated(params)),
                PackageChange::Removed => self.seams.events.publish(
                    None,
                    PluginNotification::PackageRemoved(InstallationRemovedParams {
                        revision,
                        installation_id: id.to_owned(),
                    }),
                ),
                PackageChange::Lifecycle => {}
            }
            let (enabled, status, unprovided_capabilities, used_unprovided_capabilities) =
                match self.result(id).map(|result| result.plugin) {
                    Ok(plugin) => (
                        plugin.enabled,
                        plugin.status,
                        plugin.unprovided_capabilities,
                        plugin.used_unprovided_capabilities,
                    ),
                    Err(_) => (
                        false,
                        wire::Status::Stopped,
                        wire::DeclaredCapabilities::default(),
                        wire::ObservedCapabilities::default(),
                    ),
                };
            self.seams.events.publish(
                None,
                PluginNotification::LifecycleChanged(LifecycleChangedParams {
                    revision,
                    id: id.to_owned(),
                    enabled,
                    status,
                    unprovided_capabilities,
                    used_unprovided_capabilities,
                }),
            );
            self.seams
                .events
                .publish(None, PluginNotification::CatalogChanged(params));
        }
    }
}
