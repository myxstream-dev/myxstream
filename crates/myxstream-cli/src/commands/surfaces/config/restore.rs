//! `config restore-backup`.
//!
//! 1. Resolve `file` to `(store, itemId, path)` (`myxstream-core::roots`
//!    inventory; the path is canonicalised here).
//! 2. `lstat` the resolved path.
//! 3. Route to the owner: `store.restoreBackup` on its socket (60 s client
//!    timeout), or, when it is `NotRunning`, its offline `restore-backup`
//!    tool.
//! 4. Output: the resolved path on both routes; `--json` prints the object
//!    this leaf builds.
//!
//! Every refusal of steps 1 and 2 happens before any connection or tool run.

use std::path::{Path, PathBuf};

use myxstream_core::roots::Roots;
use myxstream_core::roots::inventory::{
    Owner, Refusal, SettingsFile, inventory_directories, normalise, resolve_name, resolve_path,
    working_dir,
};
use myxstream_ipc::client::Reason;
use myxstream_ipc::config_tool::{RestoreOutcome, decode_restore_report};
use myxstream_ipc::dto::audio::store as audio_store;
use myxstream_ipc::dto::deck::store as deck_store;
use myxstream_ipc::types::{Revision, StoreItemId, StoreName, StoreState, StoreStatus};
use serde::Serialize;
use serde_json::{Map, Value};

use super::shown;
use super::tools::{Located, Program, RunFailure, locate, run_tools};
use crate::commands::surfaces::{Context, Done, blocking};
use crate::commands::wire::admit;
use crate::errors::CliError;
use crate::local::paths::is_non_utf8_arg;
use crate::output::Rendered;

/// The object `--json` prints.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Restored {
    store: &'static str,
    item_id: Option<String>,
    path: String,
    route: &'static str,
    revision: Option<Revision>,
    daemon_path: Option<String>,
    directory_mismatch: bool,
    store_state: Option<StoreState>,
}

pub(in crate::commands::surfaces) async fn restore_backup(
    context: &Context<'_>,
) -> Result<Done, CliError> {
    let raw = context.parsed.str("file").unwrap_or_default().to_owned();
    // An argument that was not UTF-8 names
    // no settings file.
    let non_utf8 = is_non_utf8_arg(&raw, &context.env.non_utf8_args);
    let cwd = working_dir(context.env.cwd.as_deref()).to_path_buf();
    let roots = context.env.roots.absolute(&cwd);
    let home = context.env.home.clone(); // clone: the resolver thread owns its inputs.
    let (file, path) = blocking(move || {
        if non_utf8 {
            return Err(refusal_text(Refusal::NotSettingsFile).to_owned());
        }
        resolve(&raw, &roots, &home, &cwd)
    })
    .await?
    .map_err(CliError::Local)?;
    let program = match file.store.owner() {
        Owner::Audio => Program::Audio,
        Owner::Deck => Program::Deck,
    };
    let path_text = path.to_string_lossy().into_owned();
    let restored = match context.connect(program.daemon()).await {
        Ok(link) => {
            let reply = match program {
                Program::Audio => audio_restore(&link, &file).await,
                Program::Deck => deck_restore(&link, &file).await,
            };
            link.close();
            let (revision, status) = reply?;
            socket_result(&file, path_text, revision, &status)
        }
        Err(CliError::Unavailable {
            reason: Reason::NotRunning,
            ..
        }) => offline(program, &file, path_text).await?,
        Err(other) => return Err(other),
    };
    let human = human(&restored, program);
    Rendered::new(&restored, human)
        .map(Done::Always)
        .map_err(CliError::Internal)
}

/// Steps 1 and 2: the resolved file and its inventory path.
fn resolve(
    raw: &str,
    roots: &Roots,
    home: &Path,
    cwd: &Path,
) -> Result<(SettingsFile, PathBuf), String> {
    let file = if raw.contains('/') {
        resolve_argument_path(raw, roots, home, cwd)
    } else {
        resolve_name(raw)
    }
    .map_err(|refusal| refusal_text(refusal).to_owned())?;
    if file.store.owner() == Owner::Deck
        && myxstream_ipc::dto::deck::values::DeckStore::of(file.store.into()).is_none()
    {
        return Err(refusal_text(Refusal::NotSettingsFile).to_owned());
    }
    let path = roots.store_path(file.store, file.item.as_deref());
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(String::from(
            "The settings file is a symbolic link; nothing was changed.",
        )),
        Ok(meta) if !meta.is_file() => Err(String::from(
            "The settings file is not a regular file; nothing was changed.",
        )),
        Ok(_) => Ok((file, path)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok((file, path)),
        Err(_) => Err(String::from(
            "The settings file could not be inspected; nothing was changed.",
        )),
    }
}

/// Step 1c: a path argument.
fn resolve_argument_path(
    raw: &str,
    roots: &Roots,
    home: &Path,
    cwd: &Path,
) -> Result<SettingsFile, Refusal> {
    let expanded = if raw == "~" {
        home.to_path_buf()
    } else if let Some(rest) = raw.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(raw)
    };
    let path = normalise(&expanded, cwd);
    match path.to_str() {
        Some(text) if text.len() <= 4096 && !text.contains('\0') => {}
        _ => return Err(Refusal::NotSettingsFile),
    }
    match resolve_path(&path, roots) {
        Err(Refusal::NotSettingsFile) => {
            canonical_match(&path, roots).unwrap_or(Err(Refusal::NotSettingsFile))
        }
        other => other,
    }
}

/// Step 1c.4: match on (canonical parent, final name), only after the byte
/// comparison found nothing. The final component is never resolved.
fn canonical_match(path: &Path, roots: &Roots) -> Option<Result<SettingsFile, Refusal>> {
    let name = path.file_name()?;
    let parent = std::fs::canonicalize(path.parent()?).ok()?;
    for directory in inventory_directories(roots) {
        let Ok(canonical) = std::fs::canonicalize(&directory) else {
            continue;
        };
        if canonical == parent {
            match resolve_path(&directory.join(name), roots) {
                Err(Refusal::NotSettingsFile) => {}
                found => return Some(found),
            }
        }
    }
    None
}

const fn refusal_text(refusal: Refusal) -> &'static str {
    match refusal {
        Refusal::NeedsItem => "Add the item id to the store name, for example device_settings:ID.",
        Refusal::InvalidItem => "The item id is not valid.",
        Refusal::NoItem => "This store has no item id.",
        Refusal::AmbiguousName => {
            "Two stores use this file name; give the full path or the store name."
        }
        Refusal::Backup => "Name the settings file, not its backup.",
        Refusal::NotSettingsFile => {
            "This is not a myXstream settings file. Run myxstream config check to see them."
        }
    }
}

/// An id the resolver already validated; a failure here is a defect.
fn invalid_item() -> CliError {
    CliError::Internal(String::from("a resolved item id does not validate"))
}

/// The `store.restoreBackup` params `{store, itemId?}`, built through the
/// daemon's own request decoding (`commands::wire::admit`).
fn restore_params(file: &SettingsFile) -> Map<String, Value> {
    let mut params = Map::new();
    params.insert(String::from("store"), Value::from(file.store.token()));
    if let Some(item) = &file.item {
        // clone: the request object owns its members.
        params.insert(String::from("itemId"), Value::from(item.clone()));
    }
    params
}

async fn audio_restore(
    link: &crate::connect::Link,
    file: &SettingsFile,
) -> Result<(Revision, StoreStatus), CliError> {
    let params = admit::<audio_store::RestoreBackup>(restore_params(file))?;
    let reply = link.call::<audio_store::RestoreBackup>(&params).await?;
    // clone: the reply's status outlives the reply.
    Ok((reply.revision, reply.status.get().clone()))
}

async fn deck_restore(
    link: &crate::connect::Link,
    file: &SettingsFile,
) -> Result<(Revision, StoreStatus), CliError> {
    let params = admit::<deck_store::RestoreBackup>(restore_params(file))?;
    let reply = link.call::<deck_store::RestoreBackup>(&params).await?;
    // clone: the reply's status outlives the reply.
    Ok((reply.revision, reply.status.get().clone()))
}

/// The socket route's object (step 4).
fn socket_result(
    file: &SettingsFile,
    path: String,
    revision: Revision,
    status: &StoreStatus,
) -> Restored {
    let resolved = Path::new(&path);
    let daemon = Path::new(status.path());
    let mismatch = if file.store.is_multi_file() {
        let daemon_dir = if status.item_id().is_none() {
            Some(daemon)
        } else {
            daemon.parent()
        };
        daemon_dir != resolved.parent()
    } else {
        daemon != resolved
    };
    Restored {
        store: file.store.token(),
        item_id: file.item.clone(), // clone: the object owns its members.
        path,
        route: "daemon",
        revision: Some(revision),
        daemon_path: Some(status.path().to_owned()),
        directory_mismatch: mismatch,
        store_state: Some(status.state()),
    }
}

/// The offline route: the owner's `restore-backup` tool.
async fn offline(
    program: Program,
    file: &SettingsFile,
    path: String,
) -> Result<Restored, CliError> {
    let name = program.name();
    let tool = match locate(program) {
        Located::Found(tool) => tool,
        Located::NotInstalled => {
            return Err(CliError::Local(format!(
                "The program {name} is not installed; nothing was changed."
            )));
        }
        Located::Unknown => {
            return Err(CliError::Local(format!(
                "The program {name} could not be started; nothing was changed."
            )));
        }
    };
    let store = file.store.token();
    let mut argv: Vec<String> = ["restore-backup", "--json", "--", store]
        .into_iter()
        .map(String::from)
        .collect();
    // clone: the tool's argv owns the item id.
    argv.extend(file.item.clone());
    let ran = run_tools(vec![(tool, argv)])
        .await?
        .pop()
        .unwrap_or(Err(RunFailure::Start));
    let invalid = || {
        CliError::Local(format!(
            "The program {name} returned an invalid report; run myxstream config check to see the result."
        ))
    };
    let stdout = match ran {
        Ok(stdout) => stdout,
        Err(RunFailure::Start) => {
            return Err(CliError::Local(format!(
                "The program {name} could not be started; nothing was changed."
            )));
        }
        Err(RunFailure::Timeout) => return Err(tool_timeout(name)),
        Err(RunFailure::MissingSharedLibrary) if program == Program::Deck => {
            return Err(CliError::Local(String::from(
                "The Stream Deck HID library is missing; nothing was changed.",
            )));
        }
        Err(RunFailure::MissingTurboJpeg) if program == Program::Deck => {
            return Err(CliError::Local(String::from(
                "The TurboJPEG library is missing; nothing was changed.",
            )));
        }
        Err(
            RunFailure::MissingSharedLibrary | RunFailure::MissingTurboJpeg | RunFailure::Invalid,
        ) => return Err(invalid()),
    };
    let report = decode_restore_report(&stdout).map_err(|_| invalid())?;
    let expected_item = file
        .item
        .as_deref()
        .map(StoreItemId::new)
        .transpose()
        .map_err(|_| invalid_item())?;
    if report.component() != program.component()
        || report.store() != StoreName::from(file.store)
        || report.item_id() != expected_item.as_ref()
    {
        return Err(invalid());
    }
    let word = program.word();
    match (report.outcome(), report.error()) {
        (RestoreOutcome::Restored, _) => Ok(Restored {
            store,
            item_id: file.item.clone(), // clone: the object owns its members.
            path,
            route: "offline",
            revision: None,
            daemon_path: None,
            directory_mismatch: false,
            store_state: None,
        }),
        (RestoreOutcome::Refused, Some(error)) => Err(CliError::Daemon(error.clone())), // clone: the report is dropped.
        (RestoreOutcome::Refused, None) => Err(invalid()),
        (RestoreOutcome::DaemonRunning, _) => Err(CliError::Local(format!(
            "The {word} daemon or another restore is running; nothing was changed. Run the command again."
        ))),
        (RestoreOutcome::LockFailed, _) => Err(CliError::Local(format!(
            "The restore could not take the {word} daemon's instance lock; nothing was changed."
        ))),
        // Published, but its durability or reload was not confirmed.
        (RestoreOutcome::Unconfirmed, _) => Err(CliError::Local(String::from(
            "The backup was restored, but it could not be confirmed on disk; run myxstream config check.",
        ))),
    }
}

fn tool_timeout(name: &str) -> CliError {
    CliError::Local(format!(
        "The program {name} did not finish in time; run myxstream config check to see the result."
    ))
}

/// The human lines of step 4.
fn human(restored: &Restored, program: Program) -> String {
    let mut lines = vec![format!(
        "Restored {} from its backup.",
        shown(&restored.path)
    )];
    if restored.route == "daemon" {
        if restored.store_state != Some(StoreState::Armed) {
            lines.push(String::from(
                "Other files in this store still fail; run myxstream config check.",
            ));
        }
        if restored.directory_mismatch {
            lines.push(format!(
                "The running {} daemon uses a different settings directory; it restored the file in its own directory.",
                program.word()
            ));
        }
    } else {
        lines.push(format!(
            "The {} daemon is not running; it loads the restored file when started (systemctl --user start {}).",
            program.word(),
            program.name()
        ));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests;
