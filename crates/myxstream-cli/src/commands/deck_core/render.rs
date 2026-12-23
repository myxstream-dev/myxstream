//! Named renderers of the deck core leaves: identify, control test, plugin
//! actions, unplaced, history and interchange. The authoring block of
//! `deck profile import` is rendered by `deck_authoring::render`.
//!
//! Every input is a [`PlainValue`] built from a decoded DTO, so daemon strings
//! are already sanitised. Fields use the plain format.

use std::fmt::Write as _;

use myxstream_ipc::dto::deck::backup::{
    ProfileArchiveSummary, ProfileContainerStep, RedactedControl,
};

use crate::output::PlainValue;

/// A member's plain value, or `default` when the member is missing.
fn get_or(value: &PlainValue, name: &str, default: &str) -> String {
    value
        .get(name)
        .map_or_else(|| default.to_owned(), PlainValue::display)
}

/// `{x}` of a member that is always present on the fresh wire (`''` if not).
fn field(value: &PlainValue, name: &str) -> String {
    get_or(value, name, "")
}

/// The items of a list member (empty when missing or not a list).
fn items<'a>(value: &'a PlainValue, name: &str) -> &'a [PlainValue] {
    match value.get(name) {
        Some(PlainValue::List(items)) => items,
        _ => &[],
    }
}

/// The identify text of one `IdentifyState`.
pub(super) fn identify(state: &PlainValue) -> String {
    match state.get("state").map(PlainValue::display).as_deref() {
        Some("armed") => format!("Identify: armed until {}", field(state, "expiresAt")),
        Some("captured") => {
            let kind = field(state, "kind");
            format!(
                "Identify: captured {kind} {} · live action suppressed",
                field(state, "index")
            )
        }
        _ => String::from("Identify: idle"),
    }
}

/// The control test text of a `ControlTestResult`.
pub(super) fn control_test(result: &PlainValue) -> String {
    format!(
        "Control Test: {} · {}",
        field(result, "outcome"),
        field(result, "summary")
    )
}

/// The plugin actions text over `action.catalog` `plugins[]`: one block per
/// `actions[]` row in catalogue order, blocks joined by a blank line.
pub(super) fn plugin_actions(plugins: &PlainValue) -> String {
    let PlainValue::List(providers) = plugins else {
        return String::from("No verified public plugin actions are currently available.");
    };
    let mut blocks = Vec::new();
    for provider in providers {
        for action in items(provider, "actions") {
            let controllers: Vec<String> = items(action, "controllers")
                .iter()
                .map(PlainValue::display)
                .collect();
            let inspector = if matches!(
                action.get("propertyInspector"),
                Some(PlainValue::Bool(true))
            ) {
                "available"
            } else {
                "none"
            };
            blocks.push(format!(
                "Action: {}\nIdentity: {} · {}\nController: {}\nInspector: {inspector}\nInstallation: {}\nState: verified · enabled · assignable",
                field(action, "name"),
                field(provider, "plugin"),
                field(action, "uuid"),
                controllers.join(", "),
                field(provider, "installationId"),
            ));
        }
    }
    if blocks.is_empty() {
        String::from("No verified public plugin actions are currently available.")
    } else {
        blocks.join("\n\n")
    }
}

/// The editing view of a `ProfileState`: `session.draft ?? layout`.
fn editing_view(profile: &PlainValue) -> Option<&PlainValue> {
    profile
        .get("session")
        .and_then(|session| session.get("draft"))
        .filter(|draft| !matches!(draft, PlainValue::Null))
        .or_else(|| profile.get("layout"))
}

/// The unplaced text over a `deck.authoring.get {profileIds: [profile]}`
/// result; `profile` is the CLI's argument (the heading when the reply holds
/// no such profile).
pub(super) fn unplaced(state: &PlainValue, profile: &str) -> String {
    let found = items(state, "profiles").first();
    let rows = found
        .and_then(editing_view)
        .map_or(&[][..], |view| items(view, "unplaced"));
    let profile_id = found.map_or_else(|| profile.to_owned(), |found| field(found, "id"));
    let mut lines = vec![
        format!("Unplaced controls: {}", rows.len()),
        format!(
            "Profile: {profile_id} · revision {}",
            field(state, "catalogRevision")
        ),
    ];
    for row in rows {
        let control = row.get("control").unwrap_or(&PlainValue::Null);
        let state_title = match (control.get("states"), control.get("initialState")) {
            (Some(PlainValue::List(states)), Some(PlainValue::Int(initial))) => {
                usize::try_from(*initial)
                    .ok()
                    .and_then(|initial| states.get(initial))
                    .and_then(|state| state.get("title"))
            }
            _ => None,
        };
        let action = control.get("action").and_then(|action| action.get("uuid"));
        let label = match (state_title, action) {
            (Some(title), _) if title.is_truthy() => title.display(),
            (_, Some(action)) if action.is_truthy() => action.display(),
            _ => String::from("Untitled control"),
        };
        let page = row
            .get("pageId")
            .filter(|page| page.is_truthy())
            .map_or_else(String::new, |page| format!(" · page {}", page.display()));
        lines.push(format!(
            "{}  {label}  {} {}{page}  {}",
            field(control, "id"),
            field(row, "kind"),
            field(row, "index"),
            field(row, "reason"),
        ));
    }
    lines.join("\n")
}

/// The history text over a `deck.authoring.get {profileIds: [profile]}`
/// result: `session.undo` (direction `undo`) then `session.redo` (`redo`).
pub(super) fn history(state: &PlainValue) -> String {
    let profile = items(state, "profiles")
        .first()
        .unwrap_or(&PlainValue::Null);
    let session = profile.get("session").unwrap_or(&PlainValue::Null);
    let entries: Vec<(&PlainValue, &str)> = items(session, "undo")
        .iter()
        .map(|entry| (entry, "undo"))
        .chain(items(session, "redo").iter().map(|entry| (entry, "redo")))
        .collect();
    let mut lines = vec![
        format!("Profile history: {}", field(profile, "name")),
        format!(
            "Current draft revision: {} · catalogue revision {}",
            field(session, "draftRevision"),
            field(state, "catalogRevision")
        ),
        format!("Restorable states: {}", entries.len()),
    ];
    for (entry, direction) in entries {
        lines.push(format!(
            "{}  {}  draft revision {}  {direction}  pages {} · controls {} · unplaced {}",
            field(entry, "historyId"),
            field(entry, "mode"),
            field(entry, "sourceDraftRevision"),
            field(entry, "pageCount"),
            field(entry, "controlCount"),
            field(entry, "unplacedCount"),
        ));
    }
    lines.join("\n")
}

/// The interchange text of an export: `{revision, summary}`.
pub(super) fn interchange_export(summary: &ProfileArchiveSummary) -> String {
    use myxstream_ipc::dto::deck::values::View;

    let branch = match summary.source {
        Some(View::Draft) => "draft",
        Some(View::Committed) => "published",
        None => "",
    };
    let name = myxstream_ipc::client::sanitise_for_display(summary.name.as_str());
    let mut lines = vec![
        format!("Profile: {name}"),
        format!("Branch: {branch}"),
        format!("Resources: {}", summary.resource_count.get()),
        format!("Unsupported controls: {}", summary.unsupported_count.get()),
        format!("Archive bytes: {}", summary.bytes.get()),
        summary.required_plugins_label(),
    ];
    if let Some(count) = summary.needs_setup_count {
        lines.push(format!(
            "Switch Profile keys needing a target: {}",
            count.get()
        ));
    }
    lines.extend(
        summary
            .redacted_controls
            .as_slice()
            .iter()
            .map(redacted_control_label),
    );
    lines.extend(summary.more_redacted_controls_label());
    lines.join("\n")
}

/// Convert the one-based disclosure positions
/// to CLI indexes. The archive summary used for JSON keeps the wire values.
fn redacted_control_label(control: &RedactedControl) -> String {
    let mut label = control.page_number.map_or_else(
        || String::from("Unplaced"),
        |page| format!("page {}", page.get().saturating_sub(1)),
    );
    let kind = control.kind.label().to_ascii_lowercase();
    let _ = write!(
        label,
        " · {kind} {}",
        control.position.get().saturating_sub(1)
    );
    for step in control.container_path.as_slice() {
        match step {
            ProfileContainerStep::Child { position } => {
                let _ = write!(label, " · Child {}", position.get().saturating_sub(1));
            }
            ProfileContainerStep::DialBankMember { position } => {
                let _ = write!(
                    label,
                    " · Dial bank member {}",
                    position.get().saturating_sub(1)
                );
            }
            ProfileContainerStep::DoublePress => label.push_str(" · Double press"),
            ProfileContainerStep::Hold => label.push_str(" · Hold"),
        }
    }
    let count = control.value_count.get();
    let values = if count == 1 { "value" } else { "values" };
    let _ = write!(label, " · {count} {values} replaced");
    label
}

/// The interchange text of an inspection: `{revision, summary}`.
pub(super) fn interchange_inspect(result: &PlainValue) -> String {
    let summary = result.get("summary").unwrap_or(&PlainValue::Null);
    let mut lines = vec![
        format!("Profile: {}", field(summary, "name")),
        format!("Pages: {}", get_or(summary, "pageCount", "0")),
        format!("Controls: {}", get_or(summary, "controlCount", "0")),
        format!("Resources: {}", get_or(summary, "resourceCount", "0")),
        format!(
            "Unsupported controls: {}",
            get_or(summary, "unsupportedCount", "0")
        ),
        format!("Archive bytes: {}", get_or(summary, "bytes", "0")),
    ];
    if let Some(count) = summary.get("needsSetupCount") {
        lines.push(format!(
            "Switch Profile keys needing a target: {}",
            count.display()
        ));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests;
