//! Desktop and audio peer observations applied to the runtime.

use super::{
    AI_USAGE_INTERVAL, Arc, BTreeSet, DesktopRuntime, DesktopSnapshot, DesktopSnapshotNeeds,
    DeviceRuntime, RuntimeControl, status,
};

impl DesktopRuntime for DeviceRuntime {
    fn desktop_snapshot_needs(&self) -> DesktopSnapshotNeeds {
        let needs = self.mutable().map_or_else(
            |_| BTreeSet::new(),
            |state| {
                state
                    .snapshot_needs
                    .values()
                    .flat_map(|needs| needs.iter())
                    .cloned()
                    .collect()
            },
        );
        DesktopSnapshotNeeds {
            applications: needs.contains("applications"),
            integration_operations: needs
                .iter()
                .filter_map(|need| need.strip_prefix("integration:").map(str::to_owned))
                .collect(),
            system_metrics: needs
                .iter()
                .filter(|need| *need == "system" || need.starts_with("system:"))
                .cloned()
                .collect(),
            disk_mounts: needs
                .iter()
                .filter_map(|need| need.strip_prefix("system:disk:").map(str::to_owned))
                .collect(),
            ai_usage: needs.contains("ai-usage"),
        }
    }

    fn session_lock_changed(&self, status: status::SessionLock) {
        let _queued_or_stopping = self.controls.send(RuntimeControl::SessionLock(status));
    }

    fn sleep_on_lock(&self) {
        let _queued_or_stopping = self.controls.send(RuntimeControl::SleepOnLock);
    }

    fn wake_on_unlock(&self) {
        let _queued_or_stopping = self.controls.send(RuntimeControl::WakeOnUnlock);
    }

    fn reload_theme(&self, force: bool) {
        let _queued_or_stopping = self.controls.send(RuntimeControl::ReloadTheme(force));
    }

    fn system_wake(&self) {
        let _queued_or_stopping = self.controls.send(RuntimeControl::SystemWake);
    }

    fn desktop_snapshot_changed(&self, mut snapshot: DesktopSnapshot) {
        let mut changed = BTreeSet::new();
        if let Some(host) = &self.host {
            host.send_if_modified(|current| {
                if current.desktop.tools != snapshot.tools {
                    changed.insert(String::from("tools"));
                }
                if current.desktop.applications != snapshot.applications {
                    changed.insert(String::from("applications"));
                }
                if current.desktop.system != snapshot.system {
                    changed.insert(String::from("system"));
                }
                let previous = &current.desktop.ai_usage;
                let usage = &mut snapshot.ai_usage;
                if previous.agents != usage.agents
                    || (!usage.agents.is_empty()
                        && usage.observed_at_unix.abs_diff(previous.observed_at_unix)
                            >= AI_USAGE_INTERVAL.as_secs())
                {
                    changed.insert(String::from("ai-usage"));
                } else {
                    // Keep the reset and stale clock on its own cadence when another need changes.
                    usage.observed_at_unix = previous.observed_at_unix;
                }
                if current.desktop.integration != snapshot.integration
                    && let Ok(state) = self.mutable()
                {
                    changed.extend(
                        state
                            .snapshot_needs
                            .values()
                            .flat_map(|needs| needs.iter())
                            .filter(|need| need.starts_with("integration:"))
                            .cloned(),
                    );
                }
                if changed.is_empty() {
                    return false;
                }
                Arc::make_mut(current).desktop = snapshot;
                true
            });
        }
        if !changed.is_empty() {
            let _queued_or_stopping = self.controls.send(RuntimeControl::DesktopChanged(changed));
        }
    }
}

impl crate::audio_peer::PeerRuntime for DeviceRuntime {
    fn publish_audio_link(&self, status: crate::audio_peer::LinkStatus) {
        if let Ok(mut state) = self.mutable() {
            state.audio_link = status.link;
        }
    }

    fn replace_audio_controls(&self, _controls: Arc<myxstream_actions_builtin::host::ControlRows>) {
        // The built-in provider owns a receiver from AudioPeer's same watch
        // channel, so replacing it there is already the single source of
        // truth. This hook exists to keep the runtime's generation edge in
        // the same ordered bridge transaction.
    }

    fn replace_audio_targets(&self, targets: Arc<myxstream_actions_builtin::host::AudioTargets>) {
        let Some(host) = &self.host else {
            return;
        };
        let changed = host.send_if_modified(|current| {
            if current.audio_targets == *targets {
                false
            } else {
                // clone: the host watch owns its mutable target snapshot after this callback returns.
                Arc::make_mut(current)
                    .audio_targets
                    .clone_from(targets.as_ref());
                true
            }
        });
        if changed {
            let sink = self.frame_sink.borrow().clone(); // clone: release the watch borrow before notifying the RPC sink.
            if let Some(sink) = sink {
                sink.contained_faces_changed();
            }
        }
    }

    fn invalidate_audio(&self) {
        // Generation checks live in AudioPeerHandle, so outstanding and
        // queued capability operations are refused there. Pressed controls
        // remain runtime-owned and are deliberately not released here.
    }

    fn replace_audio_diagnostics(
        &self,
        diagnostics: myxstream_ipc::dto::audio::diagnostics::SessionDiagnostics,
    ) {
        if let Ok(mut state) = self.mutable() {
            state.audio_diagnostics = Some(diagnostics);
        }
    }
}
