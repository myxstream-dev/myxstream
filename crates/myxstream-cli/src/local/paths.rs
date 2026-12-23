//! Path arguments become absolute `ClientPath`s before sending.
//! The daemon still applies every rule of its own
//! (`O_NOFOLLOW`, size caps, reserved roots, never overwrite).

use std::path::{Component, Path, PathBuf};

use crate::errors::CliError;

/// The local refusal of a path that is not valid UTF-8.
const NOT_UTF8: &str = "The path is not valid UTF-8.";

/// Whether the daemon reads the file or creates it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Access {
    /// An existing file the daemon reads: canonicalised.
    Read,
    /// A destination the daemon creates (`deck profile export`, `deck device
    /// backup create`): the parent is canonicalised and the name appended.
    Write,
}

/// The path to send for the user's `raw` argument:
///
/// 1. a leading `~` (alone or `~/…`) becomes `home`; `~user` is kept;
/// 2. a relative result is joined to `cwd`;
/// 3. a read path is canonicalised, a write path's parent is;
/// 4. when that fails, the lexically normalised absolute path (no empty,
///    `.` or `..` segments), which the daemon then refuses with its own site.
pub(crate) fn client_path(raw: &str, access: Access, home: &Path, cwd: Option<&Path>) -> PathBuf {
    let expanded = if raw == "~" {
        home.to_path_buf()
    } else if let Some(rest) = raw.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(raw)
    };
    let absolute = match cwd {
        Some(cwd) if expanded.is_relative() => cwd.join(expanded),
        _ => expanded,
    };
    let resolved = match access {
        Access::Read => std::fs::canonicalize(&absolute).ok(),
        Access::Write => match (absolute.parent(), absolute.file_name()) {
            (Some(parent), Some(name)) => std::fs::canonicalize(parent)
                .ok()
                .map(|parent| parent.join(name)),
            _ => None,
        },
    };
    resolved.unwrap_or_else(|| normalise(&absolute))
}

/// [`client_path`] as the UTF-8 text the CLI sends. A `ClientPath` is
/// UTF-8, and a lossy conversion would name a different file, so a path is
/// refused locally when the argument itself was not valid UTF-8 (`raw` is
/// one of `non_utf8_args`, the lossy forms of such argv tokens, or the value
/// of such an `--option=value` token) or when the resolved path is not
/// (a non-UTF-8 working directory, home or symlink target).
///
/// # Errors
///
/// `myxstream: The path is not valid UTF-8.`, exit 1.
pub(crate) fn client_path_text(
    raw: &str,
    access: Access,
    home: &Path,
    cwd: Option<&Path>,
    non_utf8_args: &[String],
) -> Result<String, CliError> {
    refuse_non_utf8_arg(raw, non_utf8_args)?;
    client_path(raw, access, home, cwd)
        .into_os_string()
        .into_string()
        .map_err(|_| CliError::InvalidValue(NOT_UTF8.to_owned()))
}

/// Whether `raw` came from an argv token that was not valid UTF-8 (`raw` is
/// one of `non_utf8_args`, or the value of such an `--option=value` token).
pub(crate) fn is_non_utf8_arg(raw: &str, non_utf8_args: &[String]) -> bool {
    non_utf8_args.iter().any(|token| {
        token == raw
            || token
                .strip_suffix(raw)
                .is_some_and(|head| head.ends_with('='))
    })
}

/// The shared local refusal of a path argument that was not valid UTF-8.
///
/// # Errors
///
/// `myxstream: The path is not valid UTF-8.`, exit 1.
pub(crate) fn refuse_non_utf8_arg(raw: &str, non_utf8_args: &[String]) -> Result<(), CliError> {
    if is_non_utf8_arg(raw, non_utf8_args) {
        Err(CliError::InvalidValue(NOT_UTF8.to_owned()))
    } else {
        Ok(())
    }
}

/// Lexical normalisation: drops `.` and empty segments and resolves `..`
/// against the preceding segment (never above the root).
fn normalise(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                if !out.pop() || out.as_os_str().is_empty() {
                    out.push(Component::RootDir);
                }
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests;
