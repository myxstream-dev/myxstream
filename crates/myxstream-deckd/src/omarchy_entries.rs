//! XDG desktop entries for the Omarchy desktop: the
//! walk of each data root's `applications` directory, the `[Desktop Entry]`
//! parse and the visibility rule shared by the host snapshot
//! and the desktop actions. Each caller keeps its
//! shadowing and ordering.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

/// Every `*.desktop` file below each root's `applications` directory, root
/// by root in the given order, with its desktop-file id: the path relative
/// to that directory with its components joined by `-`. Each root is walked
/// only when the iteration reaches it.
pub(crate) fn files(roots: &[PathBuf]) -> impl Iterator<Item = (OsString, PathBuf)> + '_ {
    roots.iter().flat_map(|root| {
        let base = root.join("applications");
        let files = desktop_files(&base);
        files.into_iter().filter_map(move |path| {
            // Every walked path is `base` joined with its descendants, so
            // the prefix is always present.
            let relative = path.strip_prefix(&base).ok()?;
            let mut id = OsString::new();
            for (index, part) in relative.components().enumerate() {
                if index > 0 {
                    id.push("-");
                }
                id.push(part.as_os_str());
            }
            Some((id, path))
        })
    })
}

/// The `[Desktop Entry]` group's `key=value` lines; `None` when the file
/// cannot be read as UTF-8 text.
pub(crate) fn read(path: &Path) -> Option<BTreeMap<String, String>> {
    let text = fs::read_to_string(path).ok()?;
    let mut entry = BTreeMap::new();
    let mut section = false;
    for line in text.lines() {
        if line.starts_with('[') {
            section = line == "[Desktop Entry]";
        } else if section && let Some((key, value)) = line.split_once('=') {
            entry.insert(key.to_owned(), value.to_owned());
        }
    }
    Some(entry)
}

/// A launchable, shown application: `Type=Application`, neither `Hidden`
/// nor `NoDisplay`, a non-blank `Name`, and a `TryExec` (when set) that
/// `tool_available` finds. `tool_available` is asked only when every
/// other condition holds.
pub(crate) fn visible(
    entry: &BTreeMap<String, String>,
    tool_available: impl FnOnce(&str) -> bool,
) -> bool {
    let try_exec = entry.get("TryExec").map_or("", |value| value.trim());
    entry.get("Type").map(String::as_str) == Some("Application")
        && !entry.get("Hidden").is_some_and(|value| truthy(value))
        && !entry.get("NoDisplay").is_some_and(|value| truthy(value))
        && !entry
            .get("Name")
            .map_or("", |value| value.trim())
            .is_empty()
        && (try_exec.is_empty() || tool_available(try_exec))
}

fn truthy(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes"
    )
}

/// Depth-first walk returning every `*.desktop` path, sorted.
fn desktop_files(root: &Path) -> Vec<PathBuf> {
    let mut pending = vec![root.to_path_buf()];
    let mut files = Vec::new();
    while let Some(directory) = pending.pop() {
        let mut entries = fs::read_dir(directory)
            .into_iter()
            .flatten()
            .flatten()
            .collect::<Vec<_>>();
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.as_os_str().as_encoded_bytes().ends_with(b".desktop") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

#[cfg(test)]
mod tests;
