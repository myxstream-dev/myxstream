//! Keyboard, overlay and file routing for settings sheets hosted by the Control Desk.

use super::{
    DismissReason, EntryId, FileDialogKind, KeyRoute, Message, OverlayContent, OverlayEntry,
    RootCtx, Settings, Task, ViewCtx, devices, plugins,
};

impl Settings {
    pub(crate) fn legacy_key(
        &mut self,
        route: &KeyRoute,
        ctx: &mut RootCtx<'_>,
    ) -> Option<Task<Message>> {
        if let Some(state) = self.legacy.devices.as_mut() {
            let task = match route {
                KeyRoute::Activate { target, .. } => state.activate(&target.0, ctx),
                KeyRoute::Mnemonic { letter, scope } => {
                    state.mnemonic(*letter, scope.as_ref(), ctx)
                }
                KeyRoute::Key { chord, .. } => state.key(chord, ctx),
                KeyRoute::SetValue { target, text } => {
                    // clone: the route stays with the caller.
                    state.set_value(&target.0, text.clone(), ctx)
                } // clone: the route stays with the caller.
                KeyRoute::Escape | KeyRoute::Roved { .. } => None,
            };
            if let Some(task) = task {
                return Some(task.map(Message::LegacyDevices));
            }
        }
        if let Some(state) = self.legacy.plugins.as_mut() {
            let task = match route {
                KeyRoute::Activate { target, .. } => state.activate(&target.0, ctx),
                KeyRoute::Mnemonic { letter, scope } => {
                    state.mnemonic(*letter, scope.as_ref(), ctx)
                }
                KeyRoute::Key { chord, .. } => state.key(chord, ctx),
                KeyRoute::SetValue { .. } | KeyRoute::Escape | KeyRoute::Roved { .. } => None,
            };
            if let Some(task) = task {
                return Some(task.map(Message::LegacyPlugins));
            }
        }
        None
    }

    pub(crate) fn legacy_overlay<'a>(
        &'a self,
        entry: &OverlayEntry,
        ctx: &ViewCtx<'a>,
    ) -> Option<OverlayContent<'a, Message>> {
        if let Some(state) = self.legacy.devices.as_ref() {
            if entry.id.as_str() == devices::ids::ROUTE {
                return Some(state.route_sheet(ctx).map(Message::LegacyDevices));
            }
            if let Some(content) = state.overlay(entry, ctx) {
                return Some(content.map(Message::LegacyDevices));
            }
        }
        if let Some(state) = self.legacy.plugins.as_ref() {
            if entry.id.as_str() == plugins::ids::ROUTE {
                return Some(state.route_sheet(ctx).map(Message::LegacyPlugins));
            }
            if let Some(content) = state.overlay(entry, ctx) {
                return Some(content.map(Message::LegacyPlugins));
            }
        }
        None
    }

    pub(crate) fn legacy_dismissed(
        &mut self,
        entry: &EntryId,
        reason: DismissReason,
        ctx: &mut RootCtx<'_>,
    ) -> Option<Task<Message>> {
        if entry.as_str() == devices::ids::ROUTE {
            self.legacy.devices = None;
            return Some(Task::none());
        }
        if entry.as_str() == plugins::ids::ROUTE {
            self.legacy.plugins = None;
            return Some(Task::none());
        }
        if let Some(state) = self.legacy.devices.as_mut() {
            return Some(
                state
                    .dismissed(entry, reason, ctx)
                    .map(Message::LegacyDevices),
            );
        }
        if let Some(state) = self.legacy.plugins.as_mut() {
            return Some(
                state
                    .dismissed(entry, reason, ctx)
                    .map(Message::LegacyPlugins),
            );
        }
        None
    }

    pub(crate) fn legacy_file(
        &mut self,
        kind: FileDialogKind,
        path: Option<std::path::PathBuf>,
        refused: bool,
        ctx: &mut RootCtx<'_>,
    ) -> Option<Task<Message>> {
        if kind == FileDialogKind::PluginPackage {
            return self.legacy.plugins.as_mut().map(|state| {
                state
                    .file_chosen(path, refused, ctx)
                    .map(Message::LegacyPlugins)
            });
        }
        if let Some(state) = self.legacy.devices.as_mut() {
            return Some(
                state
                    .file_chosen(kind, path, ctx)
                    .map(Message::LegacyDevices),
            );
        }
        None
    }
}
