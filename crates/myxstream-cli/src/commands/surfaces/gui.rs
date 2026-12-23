//! `gui`: the GUI's systemd user unit.
//!
//! Exact argv through the external-command seam, no shell, no timeout:
//! `systemctl --user show myxstream-gui.service --property=LoadState
//! --property=ActiveState --property=SubState --property=MainPID` and
//! `systemctl --user start|restart|stop myxstream-gui.service`. Before
//! `start`/`restart` the debug hand-off file `R/myxstream-gui.env` is written
//! (parsed `--debug`) or deleted, and it is deleted again after the call.
//! `R` is the runtime root, so a set-but-empty `XDG_RUNTIME_DIR`
//! counts as unset.

use std::collections::HashMap;
use std::path::Path;

use serde::Serialize;

use super::{Context, Done, action, blocking, finish_action, finish_status, stripped};
use crate::errors::CliError;
use crate::exec::Programs;
use crate::number_syntax::parse_int;

const UNIT: &str = "myxstream-gui.service";

/// The `gui status` object.
#[derive(Clone, Debug, Serialize)]
pub(super) struct GuiStatus {
    surface: &'static str,
    installed: bool,
    running: bool,
    state: String,
    pid: Option<i64>,
}

impl GuiStatus {
    /// The success sentence with a PID when known. With `--json`
    /// the action sentence includes the missing PID marker.
    fn action_message(&self, summary: &str, json: bool) -> String {
        match self.pid {
            Some(pid) => format!("{summary} (pid {pid})"),
            None if json => format!("{summary} (pid None)"),
            None => summary.to_owned(),
        }
    }
}

pub(super) async fn run(context: &Context<'_>) -> Result<Done, CliError> {
    let programs = context.programs;
    let hand_off = context.env.roots.runtime_dir().join("myxstream-gui.env");
    let debug = context.parsed.debug();
    let json = context.json();
    match action(context) {
        "status" => finish_status(blocking(move || status(programs)).await?),
        "stop" => finish_action(context, blocking(move || stop(programs)).await?),
        "restart" => finish_action(
            context,
            blocking(move || restart(programs, &hand_off, debug, json)).await?,
        ),
        _ => finish_action(
            context,
            blocking(move || start(programs, &hand_off, debug, json)).await?,
        ),
    }
}

/// `systemctl --user <args>`: success and the stripped stderr (else stdout),
/// or the exec failure text.
fn systemctl(programs: &dyn Programs, args: &[&str]) -> (bool, String) {
    let mut command = vec!["--user"];
    command.extend_from_slice(args);
    match programs.capture("systemctl", &command) {
        Err(error) => (
            false,
            format!("could not contact the systemd user manager: {error}"),
        ),
        Ok(captured) => {
            let detail = if captured.stderr.is_empty() {
                &captured.stdout
            } else {
                &captured.stderr
            };
            (captured.code == Some(0), stripped(detail))
        }
    }
}

/// The GUI unit's status.
fn status(programs: &dyn Programs) -> Result<GuiStatus, String> {
    let (ok, payload) = systemctl(
        programs,
        &[
            "show",
            UNIT,
            "--property=LoadState",
            "--property=ActiveState",
            "--property=SubState",
            "--property=MainPID",
        ],
    );
    if !ok {
        return Err(if payload.is_empty() {
            String::from("could not inspect the GUI service")
        } else {
            payload
        });
    }
    let properties: HashMap<&str, &str> = payload
        .lines()
        .filter_map(|line| line.split_once('='))
        .collect();
    let pid = parse_int(properties.get("MainPID").copied().unwrap_or("0"))
        .and_then(|pid| pid.as_i64())
        .filter(|pid| *pid != 0);
    let installed = properties.get("LoadState") == Some(&"loaded");
    Ok(GuiStatus {
        surface: "gui",
        installed,
        running: installed && properties.get("ActiveState") == Some(&"active"),
        state: properties
            .get("SubState")
            .copied()
            .unwrap_or("unknown")
            .to_owned(),
        pid,
    })
}

/// Writes `content` to `path` with mode `0600`, also when
/// a file was left there.
fn write_private(path: &Path, content: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    file.write_all(content)
}

/// Writes (`debug`) or deletes the hand-off file.
fn set_hand_off(path: &Path, debug: bool) -> Result<(), String> {
    let result = if debug {
        path.parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| write_private(path, b"MYXSTREAM_GUI_DEBUG=1\n"))
    } else {
        match std::fs::remove_file(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    };
    result.map_err(|error| format!("could not configure GUI logging: {error}"))
}

/// Runs one GUI action: hand-off, `systemctl --user <action>`, hand-off removed
/// (success or not), then a status query for the pid.
fn job(
    programs: &dyn Programs,
    hand_off: &Path,
    verb: &str,
    debug: bool,
    json: bool,
) -> Result<String, String> {
    set_hand_off(hand_off, debug)?;
    let (ok, detail) = systemctl(programs, &[verb, UNIT]);
    // `Type=exec` keeps the job open until the GUI has read the file, so the
    // one-shot hand-off can go now; a failure to delete it is not reported.
    let _ = set_hand_off(hand_off, false);
    if !ok {
        return Err(if detail.is_empty() {
            format!("systemd could not {verb} the GUI")
        } else {
            detail
        });
    }
    let status = status(programs)?;
    let summary = if verb == "start" {
        "GUI started"
    } else {
        "GUI restarted"
    };
    Ok(status.action_message(summary, json))
}

/// `gui start`.
fn start(
    programs: &dyn Programs,
    hand_off: &Path,
    debug: bool,
    json: bool,
) -> Result<String, String> {
    let status = status(programs)?;
    if !status.installed {
        return Err(String::from("GUI service is not installed"));
    }
    if status.running {
        return Ok(status.action_message("GUI already running", json));
    }
    job(programs, hand_off, "start", debug, json)
}

/// `gui stop`.
fn stop(programs: &dyn Programs) -> Result<String, String> {
    let status = status(programs)?;
    if !status.installed || !status.running {
        return Ok(String::from("GUI is not running"));
    }
    let (ok, detail) = systemctl(programs, &["stop", UNIT]);
    if !ok {
        return Err(if detail.is_empty() {
            String::from("systemd could not stop the GUI")
        } else {
            detail
        });
    }
    Ok(String::from("GUI stopped"))
}

/// `gui restart`.
fn restart(
    programs: &dyn Programs,
    hand_off: &Path,
    debug: bool,
    json: bool,
) -> Result<String, String> {
    let status = status(programs)?;
    if !status.installed {
        return Err(String::from("GUI service is not installed"));
    }
    job(programs, hand_off, "restart", debug, json)
}
