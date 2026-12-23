//! The Omarchy implementations behind the CLI's desktop seams: the bar host
//! (`omarchy` plugin commands and the Quickshell plugin registration) and the
//! Arch entry of the per-distro prerequisite table (`doctor` fix strings).

use std::path::{Path, PathBuf};
use std::time::Duration;

use myxstream_core::roots::Roots;
use serde_json::Value;

use super::bar::{BarHost, BarStatus};
use super::{Desktop, stripped};
use crate::exec::Programs;

/// The bar plugin's Omarchy id.
const PLUGIN_ID: &str = "app.myxstream";
/// Where the bar package installs the plugin (no
/// checkout fallback in a compiled binary).
const PLUGIN_SYSTEM_PATH: &str = "/usr/share/myxstream/quickshell";
/// The environment override of the plugin source.
const PLUGIN_OVERRIDE: &str = "MYXSTREAM_QUICKSHELL_PLUGIN";
/// Discovery polls after a rescan.
const POLL_ATTEMPTS: u32 = 40;
const POLL_INTERVAL: Duration = Duration::from_millis(50);

impl Desktop {
    /// The Arch fix string of a prerequisite (`sudo pacman -S <package>`).
    pub(super) fn fix_for(package: &str) -> String {
        format!("sudo pacman -S {package}")
    }

    /// The bar plugin source: `$MYXSTREAM_QUICKSHELL_PLUGIN` when set and
    /// non-empty, else the packaged tree; only a directory holding
    /// `manifest.json` counts.
    pub(super) fn plugin_source() -> Option<PathBuf> {
        let candidate = std::env::var_os(PLUGIN_OVERRIDE)
            .filter(|value| !value.is_empty())
            .map_or_else(|| PathBuf::from(PLUGIN_SYSTEM_PATH), PathBuf::from);
        candidate
            .join("manifest.json")
            .is_file()
            .then_some(candidate)
    }

    /// The bar host of this desktop.
    pub(super) fn bar_host(
        programs: &'static dyn Programs,
        roots: &Roots,
    ) -> impl BarHost + Send + 'static {
        OmarchyBar::new(programs, roots)
    }
}

/// The Omarchy bar host: `omarchy plugin …` and `omarchy-shell`, resolved on
/// `PATH` through the external-command seam, without a shell or timeout.
#[derive(Debug)]
struct OmarchyBar {
    programs: &'static dyn Programs,
    /// `$XDG_CONFIG_HOME` (default `~/.config`).
    config_home: PathBuf,
}

impl OmarchyBar {
    fn new(programs: &'static dyn Programs, roots: &Roots) -> Self {
        let config_home = roots
            .config_dir()
            .parent()
            .map_or_else(|| roots.config_dir().to_path_buf(), Path::to_path_buf);
        Self {
            programs,
            config_home,
        }
    }

    /// `omarchy <args>`: its stripped stdout, or the failure text.
    fn omarchy(&self, args: &[&str]) -> Result<String, String> {
        let captured = self
            .programs
            .capture("omarchy", args)
            .map_err(|error| format!("could not control the Omarchy bar: {error}"))?;
        if captured.code == Some(0) {
            return Ok(stripped(&captured.stdout));
        }
        let detail = stripped(if captured.stderr.is_empty() {
            &captured.stdout
        } else {
            &captured.stderr
        });
        Err(if detail.is_empty() {
            String::from("Omarchy rejected the bar command")
        } else {
            detail
        })
    }

    /// `omarchy-shell <args>`: its stripped stdout, or the failure text.
    fn shell(&self, args: &[&str], rejected: &str) -> Result<String, String> {
        let captured = self
            .programs
            .capture("omarchy-shell", args)
            .map_err(|error| format!("could not contact the Omarchy shell: {error}"))?;
        if captured.code == Some(0) {
            return Ok(stripped(&captured.stdout));
        }
        let detail = stripped(if captured.stderr.is_empty() {
            &captured.stdout
        } else {
            &captured.stderr
        });
        Err(if detail.is_empty() {
            rejected.to_owned()
        } else {
            detail
        })
    }

    /// `omarchy-shell shell rescanPlugins`.
    fn rescan(&self) -> Result<(), String> {
        self.shell(
            &["shell", "rescanPlugins"],
            "Omarchy shell rejected the plugin rescan",
        )
        .map(|_| ())
    }

    fn list(&self) -> Result<String, String> {
        self.omarchy(&["plugin", "list", "--json"])
    }

    /// `$XDG_CONFIG_HOME/omarchy/plugins/app.myxstream`.
    fn target(&self) -> PathBuf {
        self.config_home
            .join("omarchy")
            .join("plugins")
            .join(PLUGIN_ID)
    }
}

/// The listed row of the plugin, when the payload is a JSON array that has
/// one.
fn listed_plugin(payload: &str) -> Option<Value> {
    match serde_json::from_str::<Value>(payload).ok()? {
        Value::Array(rows) => rows.into_iter().find(|row| {
            row.as_object()
                .and_then(|object| object.get("id"))
                .and_then(Value::as_str)
                == Some(PLUGIN_ID)
        }),
        _ => None,
    }
}

/// Truthiness of a JSON value: absent, `null`, `false`, zero and empty
/// strings, arrays and objects are false.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|value| value != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(members)) => !members.is_empty(),
    }
}

/// Whether `kinds` holds `"bar-widget"`: list membership, substring of
/// a string, key of an object; anything else is not a widget.
fn has_bar_widget(kinds: Option<&Value>) -> bool {
    match kinds {
        Some(Value::Array(items)) => items.iter().any(|item| item.as_str() == Some("bar-widget")),
        Some(Value::String(text)) => text.contains("bar-widget"),
        Some(Value::Object(members)) => members.contains_key("bar-widget"),
        _ => false,
    }
}

/// Polls the host's plugin list after a rescan, cleaning up only a path this
/// registration created. The wait and removal are passed in so the complete
/// failure path is tested without spending two seconds on a clock or touching
/// the user's plugin directory.
fn poll_for_plugin(
    mut list: impl FnMut() -> Result<String, String>,
    mut wait: impl FnMut(Duration),
    created: bool,
    mut remove_created: impl FnMut(),
) -> Result<(), String> {
    for attempt in 0..POLL_ATTEMPTS {
        match list() {
            Ok(payload) if listed_plugin(&payload).is_some() => return Ok(()),
            Ok(_) => {}
            Err(detail) => {
                if created {
                    remove_created();
                }
                return Err(detail);
            }
        }
        if attempt + 1 < POLL_ATTEMPTS {
            wait(POLL_INTERVAL);
        }
    }
    if created {
        remove_created();
    }
    Err(String::from(
        "Omarchy did not discover the myXstream plugin",
    ))
}

impl BarHost for OmarchyBar {
    fn ensure_registered(&self) -> Result<(), String> {
        let payload = self.list()?;
        if listed_plugin(&payload).is_some() {
            return Ok(());
        }
        let source = Desktop::plugin_source().ok_or_else(|| {
            String::from(
                "myXstream's Quickshell plugin is not installed; install the bar package or set MYXSTREAM_QUICKSHELL_PLUGIN",
            )
        })?;
        let source_text = source.to_string_lossy().into_owned();
        self.omarchy(&["plugin", "validate", &source_text])?;

        // Never replace an existing path, not even a dangling symlink.
        let target = self.target();
        let mut created = false;
        if std::fs::symlink_metadata(&target).is_err() {
            let resolved = std::fs::canonicalize(&source).unwrap_or(source);
            target
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::os::unix::fs::symlink(&resolved, &target))
                .map_err(|error| format!("could not register the Quickshell plugin: {error}"))?;
            created = true;
        }
        let remove_created = || {
            let _ = std::fs::remove_file(&target);
        };

        if let Err(detail) = self.rescan() {
            if created {
                remove_created();
            }
            return Err(detail);
        }
        poll_for_plugin(|| self.list(), std::thread::sleep, created, remove_created)
    }

    fn enable(&self) -> Result<String, String> {
        self.omarchy(&["plugin", "enable", PLUGIN_ID])
    }

    fn disable(&self) -> Result<String, String> {
        self.omarchy(&["plugin", "disable", PLUGIN_ID])
    }

    fn open(&self) -> Result<String, String> {
        let reply = self.shell(
            &["shell", "summon", PLUGIN_ID, "{}"],
            "Omarchy shell rejected the bar open command",
        )?;
        if reply == "ok" {
            Ok(String::new())
        } else {
            Err(String::from(
                "Omarchy shell did not open the desktop bar panel",
            ))
        }
    }

    fn toggle(&self) -> Result<String, String> {
        let reply = self.shell(
            &["shell", "toggle", PLUGIN_ID, "{}"],
            "Omarchy shell rejected the bar toggle command",
        )?;
        if reply.is_empty() || reply == "ok" {
            Ok(String::new())
        } else {
            Err(String::from(
                "Omarchy shell did not toggle the desktop bar panel",
            ))
        }
    }

    fn status(&self) -> Result<BarStatus, String> {
        let payload = self.list()?;
        if !matches!(serde_json::from_str::<Value>(&payload), Ok(Value::Array(_))) {
            return Err(String::from("Omarchy returned invalid plugin status data"));
        }
        // Omarchy's own `active` flag concerns whole-bar plugins; an enabled
        // `bar-widget` is the active panel.
        let plugin = listed_plugin(&payload);
        let row = plugin.as_ref();
        let enabled = truthy(row.and_then(|row| row.get("enabled")));
        Ok(BarStatus {
            surface: "bar",
            installed: plugin.is_some(),
            enabled,
            active: enabled && has_bar_widget(row.and_then(|row| row.get("kinds"))),
        })
    }
}

#[cfg(test)]
mod tests;
