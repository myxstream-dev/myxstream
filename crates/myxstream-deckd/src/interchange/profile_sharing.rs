//! Profile export disclosures and settings substitution.

use std::collections::BTreeSet;

use myxstream_core::values::PackageId;
use myxstream_deck_model::codec::deck_state::{Control, Layout, SlotKind};
use myxstream_ipc::dto::deck::backup::{
    BackupPluginIds, MAX_REDACTED_CONTROLS, ProfileArchiveSummary, ProfileContainerStep,
    RedactedControl,
};
use myxstream_ipc::dto::deck::errors::FileCheck;
use myxstream_ipc::dto::plugin::installed::RemovalKind;
use myxstream_ipc::types::BoundedVec;
use serde_json::{Map, Value};

use crate::engine::actions::nested_controls;
use crate::error::DeckError;
use crate::wire::{ControlLocation, layout_controls, stored_slot_kind};

use super::{plugin_settings, summary::count};

const PLACEHOLDER: &str = "Enter this again after import";

pub(super) struct Sharing {
    pub(super) required_plugins: BackupPluginIds,
    pub(super) redactions: Redactions,
}

impl Sharing {
    pub(super) fn new(layout: &Layout) -> Result<Self, DeckError> {
        fn visit<'a>(control: &'a Control, packages: &mut BTreeSet<&'a PackageId>) {
            let package = &control.action.plugin;
            if package.as_str() != myxstream_actions_builtin::manifests::ids::PROVIDER {
                packages.insert(package);
            }
            for child in nested_controls(control) {
                visit(child, packages);
            }
        }

        let mut packages = BTreeSet::new();
        for (_, control) in layout_controls(layout) {
            visit(control, &mut packages);
        }
        Ok(Self {
            required_plugins: plugin_settings::ids(packages.into_iter().cloned().collect())?,
            redactions: Redactions::default(),
        })
    }

    /// Edit only known settings fields in the detached archive projection.
    pub(super) fn redact_native(
        &mut self,
        profile: &mut Value,
        layout: &Layout,
    ) -> Result<(), DeckError> {
        for (location, _) in layout_controls(layout) {
            let (pointer, site) = match location {
                ControlLocation::Placed { page, kind, index } => {
                    let kind = stored_slot_kind(kind);
                    let slot = match kind {
                        SlotKind::Key => format!("keys/{index}"),
                        SlotKind::Dial => format!("dials/{index}"),
                        SlotKind::Infobar => "infobar".to_owned(),
                    };
                    (
                        format!("/layout/pages/{page}/{slot}"),
                        Site {
                            page_number: Some(page + 1),
                            kind: removal_kind(kind),
                            position: index + 1,
                        },
                    )
                }
                ControlLocation::Unplaced(index) => {
                    let row = layout
                        .unplaced
                        .get(index)
                        .ok_or(DeckError::FileContent(FileCheck::ProfileLayout))?;
                    (
                        format!("/layout/unplaced/{index}/control"),
                        Site {
                            page_number: None,
                            kind: removal_kind(row.kind),
                            position: row.index.as_usize() + 1,
                        },
                    )
                }
            };
            let control = profile
                .pointer_mut(&pointer)
                .ok_or(DeckError::FileContent(FileCheck::ProfileLayout))?;
            self.redact_control(control, site, &mut Vec::new())?;
        }
        Ok(())
    }

    fn redact_control(
        &mut self,
        control: &mut Value,
        site: Site,
        path: &mut Vec<ProfileContainerStep>,
    ) -> Result<(), DeckError> {
        let mut replaced = redact_field(control);
        for gesture in ["double_press", "hold"] {
            let Some(gesture) = control
                .get_mut("gestures")
                .and_then(|value| value.get_mut(gesture))
            else {
                continue;
            };
            if gesture["kind"] == "choice" {
                replaced += redact_field(gesture);
            }
        }
        self.redactions.record(site, path, replaced)?;

        if let Some(children) = control.get_mut("children").and_then(Value::as_array_mut) {
            for (index, child) in children.iter_mut().enumerate() {
                path.push(ProfileContainerStep::Child {
                    position: count(index + 1)?,
                });
                self.redact_control(child, site, path)?;
                path.pop();
            }
        }
        for (pointer, step) in [
            (
                "/gestures/double_press/control",
                ProfileContainerStep::DoublePress,
            ),
            ("/gestures/hold/control", ProfileContainerStep::Hold),
        ] {
            if let Some(child) = control.pointer_mut(pointer) {
                path.push(step);
                self.redact_control(child, site, path)?;
                path.pop();
            }
        }
        if let Some(members) = control
            .pointer_mut("/dial_bank/members")
            .and_then(Value::as_array_mut)
        {
            for (index, member) in members.iter_mut().enumerate() {
                path.push(ProfileContainerStep::DialBankMember {
                    position: count(index + 1)?,
                });
                self.redact_control(member, site, path)?;
                path.pop();
            }
        }
        Ok(())
    }
}

#[derive(Debug, Default)]
pub(super) struct Redactions {
    pub(super) rows: Vec<RedactedControl>,
    total: usize,
}

impl Redactions {
    pub(super) fn record(
        &mut self,
        site: Site,
        path: &[ProfileContainerStep],
        replaced: usize,
    ) -> Result<(), DeckError> {
        if replaced == 0 {
            return Ok(());
        }
        self.total += 1;
        if self.rows.len() < MAX_REDACTED_CONTROLS {
            self.rows.push(RedactedControl {
                page_number: site.page_number.map(count).transpose()?,
                kind: site.kind,
                position: count(site.position)?,
                container_path: BoundedVec::new(path.to_vec())
                    .map_err(|_| DeckError::FileContent(FileCheck::ProfileLayout))?,
                value_count: count(replaced)?,
            });
        }
        Ok(())
    }

    pub(super) fn apply(self, summary: &mut ProfileArchiveSummary) -> Result<(), DeckError> {
        summary.redacted_control_count = count(self.total)?;
        summary.redacted_controls = BoundedVec::new(self.rows)
            .map_err(|_| DeckError::FileContent(FileCheck::ArchiveLimits))?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(super) struct Site {
    pub(super) page_number: Option<usize>,
    pub(super) kind: RemovalKind,
    pub(super) position: usize,
}

const fn removal_kind(kind: SlotKind) -> RemovalKind {
    match kind {
        SlotKind::Key => RemovalKind::Key,
        SlotKind::Dial => RemovalKind::Dial,
        SlotKind::Infobar => RemovalKind::Touch,
    }
}

fn redact_field(control: &mut Value) -> usize {
    control
        .get_mut("settings")
        .and_then(Value::as_object_mut)
        .map_or(0, redact_settings)
}

pub(super) fn redact_settings(settings: &mut Map<String, Value>) -> usize {
    settings
        .iter_mut()
        .map(|(key, value)| {
            if matches!(
                myxstream_deck_model::casefold::casefold(key).as_str(),
                "password"
                    | "secret"
                    | "token"
                    | "access_token"
                    | "refresh_token"
                    | "api_key"
                    | "apikey"
                    | "authorization"
            ) {
                if value.as_str() != Some(PLACEHOLDER) {
                    *value = Value::String(PLACEHOLDER.to_owned());
                }
                1
            } else {
                redact_value(value)
            }
        })
        .sum()
}

fn redact_value(value: &mut Value) -> usize {
    match value {
        Value::Array(items) => items.iter_mut().map(redact_value).sum(),
        Value::Object(items) => redact_settings(items),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => 0,
    }
}
