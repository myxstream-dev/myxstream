//! The installed plugin inventory and action catalogue.

use std::collections::BTreeMap;
use std::sync::Arc;

use myxstream_ipc::types::PackageId;
use myxstream_widgets::deck::FaceImage;

use myxstream_ipc::dto::plugin::catalog::ActionCatalog;
use myxstream_ipc::dto::plugin::installed::{Plugin, PluginList};

/// A snapshot and the decoded thumbnails that belong to its revision.
#[derive(Debug)]
pub struct Inventory {
    pub snapshot: PluginList,
    pub icons: BTreeMap<PackageId, Arc<FaceImage>>,
}

#[derive(Debug, Default)]
pub struct PluginModel {
    pub packages: Vec<Plugin>,
    pub loaded: bool,
    pub error: Option<String>,
    pub icons: BTreeMap<PackageId, Arc<FaceImage>>,
    pub catalog: Option<ActionCatalog>,
}

impl PluginModel {
    pub fn replace(&mut self, inventory: Inventory) {
        self.packages = inventory.snapshot.plugins;
        self.loaded = true;
        self.error = None;
        self.icons = inventory.icons;
    }

    pub fn set_catalog(&mut self, catalog: ActionCatalog) {
        self.catalog = Some(catalog);
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}
