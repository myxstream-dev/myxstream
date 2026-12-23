//! Export completion and the profile sharing disclosure.

use myxstream_ipc::dto::deck::backup::{
    ExportProfile, ExportProfileParams, ExportProfileParts, ProfileArchiveSummary,
};
use myxstream_widgets::theme::Skin;

use super::{
    Arc, ClientPath, Column, DeviceId, Element, Event, Id, Length, OmScrollView, OmText,
    ProfileSummaryResult, State, Task, TextRole, View, Wrap,
};
use crate::links::deck::Handle;

impl State {
    pub(super) fn clear_export(&mut self) {
        self.export = None;
        if self.export_request.take().is_some() {
            self.busy = false;
        }
    }

    pub(super) fn select_profile(&mut self, profile: Option<Id>) {
        if self.selected != profile {
            self.clear_export();
            self.selected = profile;
        }
    }

    pub(super) fn begin_mutation(&mut self) {
        self.clear_export();
        self.busy = true;
    }

    pub(super) fn export_profile(
        &mut self,
        device_id: DeviceId,
        handle: &Handle,
        path: ClientPath,
    ) -> Task<Event> {
        // clone: the request owns the profile id.
        let Some(profile_id) = self.selected.clone() else {
            return Task::none();
        };
        let Ok(params) = ExportProfileParams::new(ExportProfileParts {
            device_id,
            profile_id,
            path,
            format: None,
            source: Some(View::Committed),
            include_unsupported: None,
        }) else {
            return Task::none();
        };
        self.clear_export();
        self.busy = true;
        self.error = None;
        self.export_generation = self.export_generation.wrapping_add(1);
        let generation = self.export_generation;
        self.export_request = Some(generation);
        Task::perform(handle.call_long::<ExportProfile>(params), move |result| {
            Event::ExportFinished(
                generation,
                result
                    .map(Arc::new)
                    .map_err(|error| Arc::from(error.to_string())),
            )
        })
    }

    pub(super) fn finish_export(
        &mut self,
        generation: u64,
        result: Result<Arc<ProfileSummaryResult>, Arc<str>>,
    ) {
        if self.export_request != Some(generation) {
            return;
        }
        self.export_request = None;
        self.busy = false;
        match result {
            Ok(summary) => self.export = Some(summary),
            Err(error) => self.error = Some(error.to_string()),
        }
    }
}

pub(super) fn view<'a>(summary: &'a ProfileArchiveSummary, skin: &'a Skin) -> Element<'a, Event> {
    let text = |value: String| {
        OmText::new(value, skin)
            .role(TextRole::BodySmall)
            .wrap(Wrap::Word)
    };
    let mut body = Column::new()
        .push(text(format!("Profile exported: {}", summary.name.as_str())))
        .push(text(summary.required_plugins_label()));
    let count = summary.redacted_control_count.get();
    if count > 0 {
        let noun = if count == 1 { "control" } else { "controls" };
        body = body.push(text(format!(
            "Sign-in details were left out of {count} {noun}. Enter them again after importing:"
        )));
        for row in summary.redacted_controls.as_slice() {
            body = body.push(text(row.label()));
        }
    }
    if let Some(more) = summary.more_redacted_controls_label() {
        body = body.push(text(more));
    }
    OmScrollView::new(body, skin).height(Length::Shrink).into()
}
