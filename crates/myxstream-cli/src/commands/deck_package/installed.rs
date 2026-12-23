//! Installed package consent and management.

use std::fmt::Write as _;
use std::io::{self, IsTerminal as _};

use myxstream_ipc::codec::NoParams;
use myxstream_ipc::dto::plugin::installed as wire;
use myxstream_ipc::dto::plugin::package::{ConfirmedPathParams, InspectParams};
use serde_json::{Map, Value};

use super::{Args, Done, admit, admit_and_call, call_once, done, object};
use crate::connect::Link;
use crate::errors::CliError;
use crate::output::{Noticed, Rendered, terminal};

pub(super) async fn run(
    args: &Args<'_, '_>,
    operation: &str,
    link: Link,
) -> Result<Done, CliError> {
    match operation {
        "inspect" => {
            let path = args.read_path("path").await?;
            let params = admit::<wire::Inspect>(object([("path", path)]))?;
            let result = call_once::<wire::Inspect>(link, &params).await?;
            let mut text = summary(&result, &params);
            if let Some(warning) = capability_warning(&result.summary) {
                let _ = write!(text, "\n{warning}");
            }
            done(&result, text)
        }
        "install" => install(args, link).await,
        "list" => {
            let result = call_once::<wire::List>(link, &NoParams {}).await?;
            let text = if result.plugins.is_empty() {
                "No installed plugins.".to_owned()
            } else {
                result
                    .plugins
                    .iter()
                    .map(listed_row)
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            done(&result, text)
        }
        "remove-preview" => {
            let params = object([("id", args.value("plugin_id")?)]);
            let result = admit_and_call::<wire::PreviewRemoval>(link, params).await?;
            let mut text = String::new();
            if result.assigned_controls.get() != 0 {
                let _ = writeln!(
                    text,
                    "{} assigned controls will stay in place and show Missing.",
                    result.assigned_controls.get(),
                );
            }
            text.push_str(result.settings_notice());
            for location in result.locations.as_slice() {
                let _ = write!(
                    text,
                    "\n{} ({}) · {} · {}",
                    show(&location.deck_name),
                    location.deck_id.as_str(),
                    show(&location.profile_name),
                    removal_location(location),
                );
            }
            let listed = u64::try_from(result.locations.as_slice().len()).unwrap_or(u64::MAX);
            let more = result.assigned_controls.get().saturating_sub(listed);
            if more > 0 {
                let _ = write!(text, "\nand {more} more");
            }
            let _ = write!(text, "\nPreview token: {}", result.preview_token);
            done(&result, text)
        }
        "remove" => {
            let params = object([
                ("id", args.value("plugin_id")?),
                ("previewToken", args.value("preview_token")?),
            ]);
            let result = admit_and_call::<wire::Remove>(link, params).await?;
            done(&result, "Plugin removed.".to_owned())
        }
        "enable" | "disable" => {
            let params = object([("id", args.value("plugin_id")?)]);
            let result = if operation == "enable" {
                admit_and_call::<wire::Enable>(link, params).await?
            } else {
                admit_and_call::<wire::Disable>(link, params).await?
            };
            done(&result, row(&result.plugin))
        }
        "restart" => {
            let params = object([("pluginId", args.value("plugin_id")?)]);
            let result = admit_and_call::<wire::Restart>(link, params).await?;
            done(&result, row(&result.plugin))
        }
        _ => Err(CliError::Internal(
            "unknown installed plugin command".to_owned(),
        )),
    }
}

/// The remove preview: plain positions start at zero.
fn removal_location(location: &wire::RemovalLocation) -> String {
    let page = match (location.page_number, location.page_name.as_deref()) {
        (Some(number), Some(name)) => format!("page {} ({})", number.saturating_sub(1), show(name)),
        (Some(number), None) => format!("page {}", number.saturating_sub(1)),
        (None, _) => "Unplaced".to_owned(),
    };
    let kind = location.kind.label().to_ascii_lowercase();
    let position = location.position.saturating_sub(1);
    format!(
        "{page} · {kind} {position} · {}",
        show(&location.action_name)
    )
}

async fn install(args: &Args<'_, '_>, link: Link) -> Result<Done, CliError> {
    let path = args.read_path("path").await?;
    let params = admit::<wire::Inspect>(object([("path", path)]))?;
    let result = link.call::<wire::Inspect>(&params).await?;
    let unattended = args.0.parsed.flag("yes");
    let json = args.0.json();
    let mut notices = Map::new();
    install_notice(json, &mut notices, "summary", summary(&result, &params));
    if result.summary.runtime == wire::Runtime::Unsupported {
        link.close();
        return Err(
            CliError::Local(wire::Status::Unsupported.label().to_owned()).with_data(notices),
        );
    }
    install_notice(json, &mut notices, "accessNotice", wire::CONSENT.to_owned());
    if let Some(warning) = capability_warning(&result.summary) {
        install_notice(json, &mut notices, "capabilityWarning", warning);
    }
    if !unattended {
        if !super::prompt_available(io::stdin().is_terminal(), io::stderr().is_terminal()) {
            link.close();
            return Err(CliError::Local(
                "Plugin installation requires a terminal or --yes.".to_owned(),
            )
            .with_data(notices));
        }
        for notice in notices.values().filter_map(Value::as_str) {
            terminal::stderr_line(notice);
        }
        terminal::stderr_line("Install this plugin? [y/N]");
        let accepted = tokio::task::spawn_blocking(confirmed)
            .await
            .map_err(|_| CliError::Internal("plugin confirmation worker failed".to_owned()))?;
        if !accepted {
            link.close();
            return if json {
                Rendered::new(
                    &Noticed {
                        result: &Option::<()>::None,
                        notices: &notices,
                    },
                    String::new(),
                )
                .map(Done::Always)
                .map_err(CliError::Internal)
            } else {
                Ok(Done::Reported(0))
            };
        }
    }
    let result = call_once::<wire::Install>(
        link,
        &ConfirmedPathParams {
            path: params.path,
            expected_sha256: result.sha256,
        },
    )
    .await;
    let result = match result {
        Ok(result) => result,
        Err(error) if unattended => return Err(error.with_data(notices)),
        Err(error) => return Err(error),
    };
    let installed = row(&result.plugin);
    if json && !unattended {
        terminal::stderr_line(&installed);
    }
    let rendered = if json {
        notices.insert("installedSummary".to_owned(), Value::from(installed));
        Rendered::new(
            &Noticed {
                result: &result,
                notices: &notices,
            },
            String::new(),
        )
    } else {
        Rendered::new(&result, installed)
    };
    rendered.map(Done::Always).map_err(CliError::Internal)
}

fn install_notice(json: bool, notices: &mut Map<String, Value>, name: &str, text: String) {
    if json {
        notices.insert(name.to_owned(), Value::from(text));
    } else {
        terminal::stderr_line(&text);
    }
}

fn confirmed() -> bool {
    let mut answer = String::new();
    io::stdin().read_line(&mut answer).is_ok()
        && matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

fn runtime(runtime: wire::Runtime) -> &'static str {
    match runtime {
        wire::Runtime::Native => "Native",
        wire::Runtime::Node => "Node.js",
        wire::Runtime::Unsupported => wire::Status::Unsupported.label(),
    }
}

fn show(text: &str) -> String {
    myxstream_ipc::client::sanitise_for_display(text).into_owned()
}

fn field(text: Option<&str>) -> String {
    text.map_or_else(|| "Unavailable".to_owned(), show)
}

fn summary(result: &wire::Inspection, params: &InspectParams) -> String {
    let package = &result.summary;
    let runtime = package.node_version.as_deref().map_or_else(
        || runtime(package.runtime).to_owned(),
        |version| format!("{} ({})", runtime(package.runtime), show(version)),
    );
    let mut out = format!(
        "{} ({})\nAuthor: {}\nVersion: {}\nFile: {}\nRuntime: {}\nEntry: {}\nSettings page: {}",
        field(package.name.as_deref()),
        package.id,
        field(package.author.as_deref()),
        field(package.version.as_deref()),
        show(params.path.as_str()),
        runtime,
        field(package.entry.as_deref()),
        if package.has_settings_page {
            "yes"
        } else {
            "no"
        },
    );
    if let Some(previous) = &result.previous_version {
        let _ = write!(out, "\nReplacing version {}", show(previous));
    }
    if let Some(reason) = &package.unsupported_reason {
        let _ = write!(out, "\n{}", show(reason));
    }
    for action in &package.actions {
        let _ = write!(
            out,
            "\n  {} ({}) · {}",
            field(action.name.as_deref()),
            field(action.uuid.as_deref()),
            show(&action.controllers.join(", "))
        );
    }
    for warning in &package.warnings {
        let _ = write!(out, "\n{}", show(warning));
    }
    for path in &package.skipped_links {
        let _ = write!(out, "\nSkipped link: {}", show(path));
    }
    out
}

fn capability_warning(summary: &wire::Summary) -> Option<String> {
    let notices = summary.unprovided_capabilities.as_slice();
    if summary.runtime == wire::Runtime::Unsupported || notices.is_empty() {
        return None;
    }
    let mut text = String::new();
    for notice in notices {
        let _ = writeln!(text, "{}", notice.label.as_str());
    }
    text.push_str(wire::CAPABILITY_WARNING);
    Some(text)
}

fn listed_row(plugin: &wire::Plugin) -> String {
    let mut text = row(plugin);
    for line in [
        wire::capability_line(plugin.unprovided_capabilities.as_slice(), false),
        wire::capability_line(plugin.used_unprovided_capabilities.as_slice(), true),
    ]
    .into_iter()
    .flatten()
    {
        let _ = write!(text, "\n  {line}");
    }
    text
}

pub(super) fn row(plugin: &wire::Plugin) -> String {
    format!(
        "{} ({}) · {} · {} · {} · {}{}{}",
        show(&plugin.name),
        plugin.id,
        show(&plugin.author),
        show(&plugin.version),
        runtime(plugin.runtime),
        plugin.status.label(),
        plugin
            .log_file
            .as_deref()
            .map_or_else(String::new, |path| format!(" · {}", show(path))),
        plugin
            .failure
            .as_deref()
            .map_or_else(String::new, |error| format!(" · {}", show(error)))
    )
}
