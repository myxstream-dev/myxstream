//! Mixer-profile toolbar operations and dirty-profile load confirmation.

use iced::Task;
use myxstream_core::values::AudioId;

use super::{AudioDesk, Dialog, Message, OpenDialog, ProfileBusy, rpc};
use crate::app::RootCtx;
use crate::model::audio::AudioModel;

/// The two profile identities captured when a dirty-profile load is chosen.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ProfileLoad {
    pub(super) active_id: AudioId,
    pub(super) chosen_id: AudioId,
}

impl AudioDesk {
    pub(super) fn start_profile_operation(&mut self, busy: ProfileBusy) -> u64 {
        self.busy_serial = self.busy_serial.wrapping_add(1);
        self.busy = Some(busy);
        self.pending_profile_load = None;
        self.busy_serial
    }

    pub(super) fn profile_load_is_current(model: &AudioModel, load: &ProfileLoad) -> bool {
        model.active_profile_id.as_ref() == Some(&load.active_id)
            && model
                .profiles
                .iter()
                .any(|profile| profile.id == load.active_id)
            && model
                .profiles
                .iter()
                .any(|profile| profile.id == load.chosen_id)
    }

    /// Only a different profile loads, and nothing while a profile
    /// operation runs.
    pub(super) fn load_profile(&mut self, id: &str, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let model = ctx.audio().model();
        if self.busy.is_some()
            || model
                .active_profile_id
                .as_ref()
                .is_some_and(|active| active.as_str() == id)
            || !model.profiles.iter().any(|row| row.id.as_str() == id)
        {
            return Task::none();
        }
        let Some(chosen) = model.profiles.iter().find(|row| row.id.as_str() == id) else {
            return Task::none();
        };
        if let Some(active_id) = model.active_profile_id.as_ref()
            && let Some(active) = model.profiles.iter().find(|row| row.id == *active_id)
            && active.dirty
        {
            let load = Box::new(ProfileLoad {
                active_id: active.id.clone(), // clone: the dialog owns the captured active identity.
                chosen_id: chosen.id.clone(), // clone: the dialog owns the selected identity.
            });
            self.open_dialog(Dialog::ProfileLoad(load), ctx);
            return Task::none();
        }
        let id = chosen.id.clone(); // clone: the RPC owns the selected profile identity.
        let serial = self.start_profile_operation(ProfileBusy::Loading);
        rpc::load_profile(ctx.audio().handle(), id, serial)
    }

    pub(super) fn confirm_profile_load_save(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some(OpenDialog {
            dialog: Dialog::ProfileLoad(load),
            ..
        }) = &self.dialog
        else {
            return Task::none();
        };
        if !Self::profile_load_is_current(ctx.audio().model(), load) {
            self.close_dialog(ctx);
            return Task::none();
        }
        let Some(active_name) = ctx
            .audio()
            .model()
            .profiles
            .iter()
            .find(|profile| profile.id == load.active_id)
            // clone: the save RPC owns the live name after the model borrow ends.
            .map(|profile| profile.name.clone())
        else {
            self.close_dialog(ctx);
            return Task::none();
        };
        let load = load.clone(); // clone: the continuation survives the closed dialog and save call.
        self.close_dialog(ctx);
        let serial = self.start_profile_operation(ProfileBusy::Saving);
        let task = rpc::save_profile(
            ctx.audio().handle(),
            load.active_id.clone(), // clone: the pending load retains the active identity.
            active_name,
            serial,
        );
        self.pending_profile_load = Some(load);
        task
    }

    pub(super) fn confirm_profile_load_discard(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        let Some(OpenDialog {
            dialog: Dialog::ProfileLoad(load),
            ..
        }) = &self.dialog
        else {
            return Task::none();
        };
        if !Self::profile_load_is_current(ctx.audio().model(), load) {
            self.close_dialog(ctx);
            return Task::none();
        }
        let chosen_id = load.chosen_id.clone(); // clone: the load call owns the captured choice.
        self.close_dialog(ctx);
        let serial = self.start_profile_operation(ProfileBusy::Loading);
        rpc::load_profile(ctx.audio().handle(), chosen_id, serial)
    }

    /// "Save": `profile.save {id, name}` of the active profile.
    pub(super) fn save_profile(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        if self.busy.is_some() {
            return Task::none();
        }
        let model = ctx.audio().model();
        let Some(active) = model.active_profile_id.as_ref() else {
            return Task::none();
        };
        let Some((id, name)) = model
            .profiles
            .iter()
            .find(|row| row.id == *active)
            // clone: the call owns the identity after the model borrow ends.
            .map(|row| (row.id.clone(), row.name.clone()))
        else {
            return Task::none();
        };
        let serial = self.start_profile_operation(ProfileBusy::Saving);
        rpc::save_profile(ctx.audio().handle(), id, name, serial)
    }

    /// "Delete": asks for a confirmation before the
    /// `profile.remove {id}` flow. The button and accelerator call
    /// this same entry point, only with an active profile and more than one.
    pub(super) fn request_delete_profile(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        if self.busy.is_some() {
            return Task::none();
        }
        let model = ctx.audio().model();
        if model.profiles.len() <= 1 {
            return Task::none();
        }
        let Some(active) = model.active_profile_id.as_ref() else {
            return Task::none();
        };
        let Some((id, name)) = model
            .profiles
            .iter()
            .find(|profile| profile.id == *active)
            // clone: the pending dialogue owns profile identity after this model borrow ends.
            .map(|profile| (profile.id.clone(), profile.name.as_str().to_owned()))
        else {
            return Task::none();
        };
        self.open_dialog(Dialog::ProfileDelete { id, name }, ctx);
        Task::none()
    }

    /// The affirmative button is the only path from the confirmation to
    /// `profile.remove`; it consumes the identity captured when it opened.
    pub(super) fn confirm_delete_profile(&mut self, ctx: &mut RootCtx<'_>) -> Task<Message> {
        if self.busy.is_some() {
            return Task::none();
        }
        let Some(OpenDialog {
            dialog: Dialog::ProfileDelete { id, .. },
            ..
        }) = &self.dialog
        else {
            return Task::none();
        };
        let id = id.clone(); // clone: the RPC owns the captured profile id.
        self.close_dialog(ctx);
        let serial = self.start_profile_operation(ProfileBusy::Loading);
        rpc::remove_profile(ctx.audio().handle(), id, serial)
    }
}
