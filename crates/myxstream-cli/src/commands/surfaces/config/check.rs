//! `config check` and the settings-file lines of `doctor`: both
//! programs' `check-config --json`, concurrently; never a daemon connection.

use myxstream_ipc::config_tool::{
    BackupState, CheckState, FailureReport, StoreCheck, ToolComponent, decode_check_report,
};
use serde::Serialize;

use std::path::PathBuf;

use super::tools::{Located, Program, RunFailure, locate, run_tools};
use super::{INDENT, quoted, reason_words, shown};
use crate::commands::surfaces::blocking;
use crate::errors::CliError;

/// `ComponentCheck.state`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ComponentState {
    Checked,
    NotInstalled,
    Failed,
}

/// `ComponentCheck.failure`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Failure {
    Start,
    Timeout,
    InvalidReport,
    MissingHidLibrary,
    /// The token is one word.
    #[serde(rename = "missing_turbojpeg_library")]
    MissingTurboJpegLibrary,
}

/// One program's result.
#[derive(Clone, Debug, Serialize)]
struct ComponentCheck {
    component: ToolComponent,
    program: &'static str,
    state: ComponentState,
    failure: Option<Failure>,
    stores: Vec<StoreCheck>,
    #[serde(skip)]
    which: Program,
}

/// `{valid, components}`: the `config check --json` object, and `doctor`'s
/// `settings` member.
#[derive(Clone, Debug, Serialize)]
pub(in crate::commands::surfaces) struct Settings {
    valid: bool,
    components: Vec<ComponentCheck>,
}

/// Runs both checks concurrently.
pub(in crate::commands::surfaces) async fn check_settings() -> Result<Settings, CliError> {
    let programs = [Program::Audio, Program::Deck];
    let located = blocking(move || programs.map(locate)).await?;
    let jobs: Vec<(PathBuf, Vec<String>)> = located
        .iter()
        .filter_map(|located| match located {
            Located::Found(path) => Some((
                path.clone(), // clone: the job owns its path.
                vec![String::from("check-config"), String::from("--json")],
            )),
            _ => None,
        })
        .collect();
    let mut ran = run_tools(jobs).await?.into_iter();
    let components = programs
        .into_iter()
        .zip(located)
        .map(|(program, located)| {
            let outcome = match located {
                Located::NotInstalled => Err(None),
                Located::Unknown => Err(Some(Failure::Start)),
                Located::Found(_) => match ran.next() {
                    Some(Ok(stdout)) => match decode_check_report(&stdout) {
                        Ok(report) if report.component() == program.component() => {
                            Ok(report.stores().to_vec())
                        }
                        Ok(_) | Err(_) => Err(Some(Failure::InvalidReport)),
                    },
                    Some(Err(RunFailure::Start)) | None => Err(Some(Failure::Start)),
                    Some(Err(RunFailure::Timeout)) => Err(Some(Failure::Timeout)),
                    Some(Err(RunFailure::Invalid)) => Err(Some(Failure::InvalidReport)),
                    Some(Err(RunFailure::MissingSharedLibrary)) => Err(Some(match program {
                        Program::Deck => Failure::MissingHidLibrary,
                        Program::Audio => Failure::InvalidReport,
                    })),
                    Some(Err(RunFailure::MissingTurboJpeg)) => Err(Some(match program {
                        Program::Deck => Failure::MissingTurboJpegLibrary,
                        Program::Audio => Failure::InvalidReport,
                    })),
                },
            };
            component(program, outcome)
        })
        .collect();
    let mut settings = Settings {
        valid: false,
        components,
    };
    settings.valid = !settings.failed_store() && !settings.unchecked();
    Ok(settings)
}

fn component(
    program: Program,
    outcome: Result<Vec<StoreCheck>, Option<Failure>>,
) -> ComponentCheck {
    let (state, failure, stores) = match outcome {
        Ok(stores) => (ComponentState::Checked, None, stores),
        Err(None) => (ComponentState::NotInstalled, None, Vec::new()),
        Err(Some(failure)) => (ComponentState::Failed, Some(failure), Vec::new()),
    };
    ComponentCheck {
        component: program.component(),
        program: program.name(),
        state,
        failure,
        stores,
        which: program,
    }
}

impl Settings {
    /// Exit 0 (`valid`).
    pub(in crate::commands::surfaces) const fn valid(&self) -> bool {
        self.valid
    }

    /// Doctor grades the machine-owned deck presentation copy as advisory
    /// whether it failed or was busy: it prints the row, while the next GUI
    /// connection reconciles the copy.
    pub(in crate::commands::surfaces) fn doctor_valid(&self) -> bool {
        !self.failed_component() && !self.stores().any(doctor_fatal)
    }

    fn stores(&self) -> impl Iterator<Item = &StoreCheck> {
        self.components
            .iter()
            .flat_map(|component| &component.stores)
    }

    /// Some store failed.
    fn failed_store(&self) -> bool {
        self.stores().any(|store| store.state == CheckState::Failed)
    }

    /// Some component failed, or some store is busy.
    fn unchecked(&self) -> bool {
        self.failed_component() || self.stores().any(|store| store.state == CheckState::Busy)
    }

    fn failed_component(&self) -> bool {
        self.components
            .iter()
            .any(|component| component.state == ComponentState::Failed)
    }

    /// The summary line, shared with `doctor`.
    pub(in crate::commands::surfaces) fn summary(&self) -> &'static str {
        if self.failed_store() {
            "One or more settings files are not valid."
        } else if self.unchecked() {
            "One or more settings files could not be checked."
        } else if self
            .components
            .iter()
            .any(|component| component.state == ComponentState::Checked)
        {
            "All settings files are valid."
        } else {
            "No settings files were checked."
        }
    }

    /// Doctor's summary line: `config check`'s, except that an advisory
    /// store alone never reads as invalid or unchecked.
    pub(in crate::commands::surfaces) fn doctor_summary(&self) -> &'static str {
        let fatal_failed = self
            .stores()
            .any(|store| store.state == CheckState::Failed && doctor_fatal(store));
        let fatal_busy = self
            .stores()
            .any(|store| store.state == CheckState::Busy && doctor_fatal(store));
        if fatal_failed {
            "One or more settings files are not valid."
        } else if self.failed_component() || fatal_busy {
            "One or more settings files could not be checked."
        } else if self.stores().any(doctor_advisory) {
            "All settings files are valid apart from the deck's copy of Reduce motion."
        } else {
            self.summary()
        }
    }

    /// The `config check` human output.
    pub(super) fn render_check(&self) -> String {
        let mut lines = Vec::new();
        for component in &self.components {
            let (title, name) = (component.which.title(), component.program);
            match (component.state, component.failure) {
                (ComponentState::Checked, _) => {
                    lines.push(format!("{title} stores ({name}):"));
                    for store in &component.stores {
                        store_lines(store, &mut lines);
                    }
                }
                (ComponentState::NotInstalled, _) => lines.push(format!(
                    "{title} stores were not checked: the program {name} is not installed."
                )),
                (ComponentState::Failed, Some(Failure::MissingHidLibrary)) => lines.push(format!(
                    "{title} stores could not be checked: the Stream Deck HID library is missing."
                )),
                (ComponentState::Failed, Some(Failure::MissingTurboJpegLibrary)) => {
                    lines.push(format!(
                        "{title} stores could not be checked: the TurboJPEG library is missing."
                    ));
                }
                (ComponentState::Failed, failure) => lines.push(format!(
                    "{title} stores could not be checked: the program {name} {}",
                    failure_ending(failure)
                )),
            }
        }
        lines.push(String::new());
        lines.push(self.summary().to_owned());
        lines.join("\n")
    }

    /// The settings-file lines `doctor` appends, without the
    /// leading empty line and the summary.
    pub(in crate::commands::surfaces) fn doctor_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for component in &self.components {
            let (title, name) = (component.which.title(), component.program);
            match component.state {
                ComponentState::NotInstalled => lines.push(format!(
                    "[absent ] {title} settings files ({name} is not installed; not checked)"
                )),
                ComponentState::Failed => {
                    if component.failure == Some(Failure::MissingHidLibrary) {
                        lines.push(format!(
                            "[FAILED ] {title} settings files (the Stream Deck HID library is missing)"
                        ));
                    } else if component.failure == Some(Failure::MissingTurboJpegLibrary) {
                        lines.push(format!(
                            "[FAILED ] {title} settings files (the TurboJPEG library is missing)"
                        ));
                    } else {
                        lines.push(format!(
                            "[FAILED ] {title} settings files ({name} could not check them)"
                        ));
                    }
                    lines.push(format!("{INDENT}Run myxstream config check."));
                }
                ComponentState::Checked => {
                    let troubled: Vec<&StoreCheck> = component
                        .stores
                        .iter()
                        .filter(|store| {
                            matches!(store.state, CheckState::Failed | CheckState::Busy)
                                || !store.warnings.is_empty()
                        })
                        .collect();
                    if troubled.is_empty() {
                        lines.push(format!("[ok     ] {title} settings files ({name})"));
                        continue;
                    }
                    let fatal = troubled.iter().any(|store| {
                        matches!(store.state, CheckState::Failed | CheckState::Busy)
                            && !doctor_advisory(store)
                    });
                    lines.push(format!(
                        "[{}] {title} settings files ({name})",
                        if fatal { "FAILED " } else { "ok     " }
                    ));
                    for store in troubled {
                        doctor_store_lines(store, &mut lines);
                    }
                }
            }
        }
        lines
    }
}

/// A troubled `deckd_presentation`: reported, but never failing doctor.
fn doctor_advisory(store: &StoreCheck) -> bool {
    store.store == myxstream_ipc::types::StoreName::DeckdPresentation
        && matches!(store.state, CheckState::Failed | CheckState::Busy)
}

/// A failed or busy store that fails doctor.
fn doctor_fatal(store: &StoreCheck) -> bool {
    matches!(store.state, CheckState::Failed | CheckState::Busy) && !doctor_advisory(store)
}

const fn failure_ending(failure: Option<Failure>) -> &'static str {
    match failure {
        Some(Failure::Timeout) => "did not finish in time.",
        Some(Failure::InvalidReport) => "returned an invalid report.",
        Some(Failure::MissingHidLibrary) => "is missing its HID library.",
        Some(Failure::MissingTurboJpegLibrary) => "is missing its TurboJPEG library.",
        Some(Failure::Start) | None => "could not be started.",
    }
}

/// Whether `failure` concerns a whole multi-file store.
fn store_level(store: &StoreCheck, failure: &FailureReport) -> bool {
    store.store.is_multi_file() && failure.item_id.is_none()
}

/// How many failures are not listed.
fn unlisted(store: &StoreCheck) -> u64 {
    let listed = u64::try_from(store.failures.len()).unwrap_or(u64::MAX);
    store.failed_count.get().saturating_sub(listed)
}

fn store_lines(store: &StoreCheck, lines: &mut Vec<String>) {
    let name = store.store.token();
    let path = shown(store.path.as_str());
    let multi = store.store.is_multi_file();
    if !store.warnings.is_empty() {
        warning_lines(store, lines);
        return;
    }
    match store.state {
        CheckState::Valid if multi => {
            let items = store.items.get();
            let noun = if items == 1 { "item" } else { "items" };
            lines.push(format!("[ok     ] {name}  {path} ({items} {noun})"));
        }
        CheckState::Valid => lines.push(format!("[ok     ] {name}  {path}")),
        CheckState::FirstRun if multi => {
            lines.push(format!("[ok     ] {name}  {path} (no items yet)"));
        }
        CheckState::FirstRun => lines.push(format!("[ok     ] {name}  {path} (not created yet)")),
        CheckState::Busy => {
            lines.push(format!("[busy   ] {name}  {path}"));
            lines.push(format!(
                "{INDENT}This store was in use and was not checked; run the command again."
            ));
        }
        CheckState::Failed => {
            for failure in &store.failures {
                lines.push(format!(
                    "[FAILED ] {name}  {}: {}",
                    shown(failure.path.as_str()),
                    reason_words(failure.reason)
                ));
                let hint = if store_level(store, failure) {
                    String::from("This failure concerns the whole store; repair it by hand.")
                } else {
                    match failure.backup {
                        BackupState::Valid => format!(
                            "A valid backup exists; run myxstream config restore-backup {} to restore it.",
                            quoted(failure.path.as_str())
                        ),
                        BackupState::Invalid => format!(
                            "The backup is not valid either ({}); repair the file by hand.",
                            failure.backup_reason.map_or("", reason_words)
                        ),
                        BackupState::Absent => {
                            String::from("There is no backup; repair the file by hand.")
                        }
                        BackupState::NotKept => String::from("This store keeps no backup."),
                    }
                };
                lines.push(format!("{INDENT}{hint}"));
            }
            let more = unlisted(store);
            if more > 0 {
                lines.push(format!(
                    "{INDENT}{more} more failed items in this store are not listed."
                ));
            }
        }
    }
}

fn doctor_store_lines(store: &StoreCheck, lines: &mut Vec<String>) {
    warning_lines(store, lines);
    let name = store.store.token();
    if store.state == CheckState::Busy {
        lines.push(format!(
            "{INDENT}{name}: {} (in use; not checked)",
            shown(store.path.as_str())
        ));
        lines.push(format!("{INDENT}Run myxstream config check again."));
        return;
    }
    let keeps = store.store.keeps_backup();
    for failure in &store.failures {
        lines.push(format!(
            "{INDENT}{name}: {} ({})",
            shown(failure.path.as_str()),
            reason_words(failure.reason)
        ));
        let hint = if doctor_advisory(store) {
            String::from(
                "The app rewrites this copy from its Reduce motion setting when it connects.",
            )
        } else if store_level(store, failure) {
            String::from(
                "This failure concerns the whole store; run myxstream config check and repair it by hand.",
            )
        } else if keeps {
            format!(
                "Run myxstream config check, then myxstream config restore-backup {} to restore its backup.",
                quoted(failure.path.as_str())
            )
        } else {
            String::from("Run myxstream config check.")
        };
        lines.push(format!("{INDENT}{hint}"));
    }
    let more = unlisted(store);
    if more > 0 {
        lines.push(format!(
            "{INDENT}{more} more failed items in this store are not listed."
        ));
    }
}

fn warning_lines(store: &StoreCheck, lines: &mut Vec<String>) {
    if store.warnings.is_empty() {
        return;
    }
    let name = store.store.token();
    let count = u64::try_from(store.warnings.as_slice().len())
        .unwrap_or(u64::MAX)
        .saturating_add(store.more_warnings.get());
    let controls =
        store.warnings.as_slice().iter().all(|issue| {
            issue.level == myxstream_ipc::dto::deck::common::StoredIssueLevel::Control
        });
    let noun = match (controls, count == 1) {
        (true, true) => "control",
        (true, false) => "controls",
        (false, true) => "record",
        (false, false) => "records",
    };
    lines.push(format!(
        "[warning] {name}  {} (usable with {count} invalid {noun})",
        shown(store.path.as_str())
    ));
    for issue in store.warnings.as_slice() {
        lines.push(format!(
            "{INDENT}{} {} ({})",
            issue.level.label(),
            issue.path.as_str(),
            reason_words(issue.reason)
        ));
    }
    if !store.more_warnings.is_zero() {
        lines.push(format!(
            "{INDENT}{} more invalid records",
            store.more_warnings.get()
        ));
    }
}

#[cfg(test)]
mod tests;
