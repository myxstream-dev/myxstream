//! `doctor`: the prerequisite manifest (`myxstream-core::prereqs`)
//! and the settings-file check of both
//! daemon programs. No daemon connection.
//!
//! Only the bounded Node.js prerequisite probe starts a process:
//! - a binary: a `PATH` lookup through the external-command seam;
//! - an LV2 bundle (`lsp-plugins-lv2` → `lsp-plugins.lv2`, `x42-plugins-lv2`
//!   → `dpl.lv2`): a directory on `LV2_PATH`, else on lilv's default
//!   `~/.lv2:/usr/local/lib/lv2:/usr/lib/lv2`;
//! - a LADSPA library (`cmt` → `cmt.so`): a file on `LADSPA_PATH`, else on
//!   `/usr/lib64/ladspa:/usr/lib/ladspa:/usr/local/lib64/ladspa:/usr/local/lib/ladspa`;
//! - `realtime-for-myxstream` (optional): the `RTKit` service file
//!   `org.freedesktop.RealtimeKit1.service` in the system bus's fixed
//!   service directories `/usr/share/dbus-1/system-services` and
//!   `/usr/local/share/dbus-1/system-services` (the system bus does not read
//!   `XDG_DATA_DIRS`), the service the scoped mechanism uses,
//!   **and** `PipeWire`'s stock `/usr/share/pipewire/client.conf`, from which
//!   audiod builds the child-only private client tree. Without it audiod
//!   refuses managed loopbacks and reports `realtime: unavailable` in
//!   `status`;
//! - `bar-plugin-source`: the bar plugin source the desktop seam resolves
//!   (`manifest.json` present; no validating subprocess).

use std::path::{Path, PathBuf};

use myxstream_core::prereqs::{
    NodeVersion, OPTIONAL, PrerequisiteKind, PrerequisiteSpec, REQUIRED_AUDIO, service_search_path,
};
use serde::Serialize;

use super::config::{Settings, check_settings};
use super::{Context, Desktop, Done, blocking};
use crate::errors::CliError;
use crate::exec::Programs;
use crate::output::Rendered;

/// One prerequisite row of the JSON report.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    name: &'static str,
    kind: &'static str,
    present: bool,
    provided_by: Option<&'static str>,
    fix: Option<String>,
    required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
}

/// `{prerequisites, allPresent, settings}`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    prerequisites: Vec<Row>,
    all_present: bool,
    settings: Settings,
}

pub(super) async fn run(context: &Context<'_>) -> Result<Done, CliError> {
    let programs = context.programs;
    let home = context.env.home.clone(); // clone: the probe thread owns it.
    let node = programs.node_version(service_search_path(&home)).await;
    let rows = blocking(move || probe_all(programs, &home, node)).await?;
    let settings = check_settings().await?;
    let all_present = rows.iter().all(|row| row.present || !row.required);
    let failed = !all_present || !settings.doctor_valid();
    let human = render(&rows, all_present, &settings);
    let report = Report {
        prerequisites: rows,
        all_present,
        settings,
    };
    let rendered = Rendered::new(&report, human).map_err(CliError::Internal)?;
    let text = if context.json() {
        &rendered.json
    } else {
        &rendered.human
    };
    // The report is a result reported with `error = failed`:
    // stdout when it passes, stderr when it fails.
    context.reporter.report(text, failed);
    Ok(Done::Reported(u8::from(failed)))
}

fn probe_all(programs: &dyn Programs, home: &Path, node: Option<NodeVersion>) -> Vec<Row> {
    REQUIRED_AUDIO
        .iter()
        .chain(OPTIONAL)
        .map(|spec| probe_row(spec, programs, home, node))
        .collect()
}

fn probe_row(
    spec: &PrerequisiteSpec,
    programs: &dyn Programs,
    home: &Path,
    node: Option<NodeVersion>,
) -> Row {
    let node_row = spec.name == "node";
    let present = if node_row {
        node.is_some_and(NodeVersion::is_supported)
    } else {
        probe(spec, programs, home)
    };
    Row {
        name: spec.name,
        kind: kind_word(spec.kind),
        present,
        provided_by: spec.provided_by,
        fix: spec.fix_package().map(Desktop::fix_for),
        required: spec.required,
        version: node.filter(|_| node_row).map(|version| version.to_string()),
    }
}

const fn kind_word(kind: PrerequisiteKind) -> &'static str {
    match kind {
        PrerequisiteKind::Binary => "binary",
        PrerequisiteKind::Package => "package",
        PrerequisiteKind::ScopedCapability => "capability",
    }
}

fn probe(spec: &PrerequisiteSpec, programs: &dyn Programs, home: &Path) -> bool {
    match (spec.kind, spec.name) {
        (PrerequisiteKind::Binary, name) => programs.locate(name).is_some(),
        (_, "lsp-plugins-lv2") => on_path(&lv2_path(home), "lsp-plugins.lv2", Path::is_dir),
        (_, "x42-plugins-lv2") => on_path(&lv2_path(home), "dpl.lv2", Path::is_dir),
        (_, "cmt") => on_path(&ladspa_path(), "cmt.so", Path::is_file),
        (_, "realtime-for-myxstream") => realtime_for_myxstream(
            &[
                PathBuf::from("/usr/share/dbus-1/system-services"),
                PathBuf::from("/usr/local/share/dbus-1/system-services"),
            ],
            Path::new("/usr/share/pipewire/client.conf"),
        ),
        (_, "bar-plugin-source") => Desktop::plugin_source().is_some(),
        _ => false,
    }
}

/// A colon-separated search path from `variable` when set and non-empty,
/// else `default`.
fn search_path(variable: &str, default: &[PathBuf]) -> Vec<PathBuf> {
    match std::env::var_os(variable).filter(|value| !value.is_empty()) {
        Some(value) => std::env::split_paths(&value)
            .filter(|path| !path.as_os_str().is_empty())
            .collect(),
        None => default.to_vec(),
    }
}

fn lv2_path(home: &Path) -> Vec<PathBuf> {
    search_path(
        "LV2_PATH",
        &[
            home.join(".lv2"),
            PathBuf::from("/usr/local/lib/lv2"),
            PathBuf::from("/usr/lib/lv2"),
        ],
    )
}

fn ladspa_path() -> Vec<PathBuf> {
    search_path(
        "LADSPA_PATH",
        &[
            PathBuf::from("/usr/lib64/ladspa"),
            PathBuf::from("/usr/lib/ladspa"),
            PathBuf::from("/usr/local/lib64/ladspa"),
            PathBuf::from("/usr/local/lib/ladspa"),
        ],
    )
}

/// Realtime for myXstream's own children needs both the
/// `RTKit` service and the stock client config the private tree links to.
fn realtime_for_myxstream(service_dirs: &[PathBuf], stock_client_config: &Path) -> bool {
    on_path(
        service_dirs,
        "org.freedesktop.RealtimeKit1.service",
        Path::is_file,
    ) && stock_client_config.is_file()
}

fn on_path(directories: &[PathBuf], name: &str, test: fn(&Path) -> bool) -> bool {
    directories
        .iter()
        .any(|directory| test(&directory.join(name)))
}

fn render_prerequisite_rows(rows: &[Row]) -> Vec<String> {
    let mut lines = Vec::new();
    for row in rows {
        let state = if row.present {
            "ok"
        } else if row.required {
            "MISSING"
        } else {
            "absent"
        };
        let kind = if row.required {
            row.kind.to_owned()
        } else {
            format!("{}, optional", row.kind)
        };
        let provided = row
            .provided_by
            .map(|package| format!(" -- provided by {package}"))
            .unwrap_or_default();
        let version = row
            .version
            .as_ref()
            .map_or_else(String::new, |version| format!(" ({version})"));
        lines.push(format!(
            "[{state:<7}] {} ({kind}){provided}{version}",
            row.name
        ));
        if row.name == "node" && !row.present {
            let directories =
                service_search_path(Path::new("~")).map(|path| path.to_string_lossy().into_owned());
            lines.push(format!("           searched: {}", directories.join(", ")));
        }
        if !row.present
            && let Some(fix) = &row.fix
        {
            lines.push(format!("           fix: {fix}"));
        }
    }
    lines
}

/// The doctor text with the settings-file lines.
fn render(rows: &[Row], all_present: bool, settings: &Settings) -> String {
    let mut lines = render_prerequisite_rows(rows);
    lines.push(String::new());
    lines.push(String::from(if all_present {
        "All prerequisites present."
    } else {
        "One or more prerequisites are missing; myxstream-audiod will refuse to start until they are installed (or started with --skip-prereq-check)."
    }));
    lines.push(String::new());
    lines.extend(settings.doctor_lines());
    lines.push(String::new());
    lines.push(settings.doctor_summary().to_owned());
    lines.join("\n")
}

#[cfg(test)]
mod tests;
