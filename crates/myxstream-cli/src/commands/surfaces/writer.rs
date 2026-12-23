//! The private atomic writer of `diagnostics export PATH` and `diagnostics
//! certify --output PATH`.
//!
//! 1. `lstat(dest)`: an error other than "not found" is
//!    `cannot inspect diagnostics destination: …`; a symlink is refused.
//! 2. The parent must resolve and be a directory.
//! 3. A fresh `.<name>.<random>.tmp` beside it, mode `0600`, the pretty JSON
//!    plus `\n`, flush, `fsync`, rename over `dest`; on any error the
//!    temporary file is removed (`could not export diagnostics: …`).
//!
//! The steps live in `myxstream_store::private_file`, shared with the GUI;
//! an existing destination that is not a regular file is refused
//! (`diagnostics destination must be a regular file`).
//!
//! The `<OSError text>` of these messages is the Rust `io::Error` text.

use std::path::{Path, PathBuf};

/// Expands `~` and `~/…` to the user's own home;
/// `~user` is kept as typed (no account lookup).
pub(super) fn expand_user(raw: &str, home: &Path) -> PathBuf {
    if raw == "~" {
        home.to_path_buf()
    } else if let Some(rest) = raw.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(raw)
    }
}

/// Writes `json` and a newline to `dest` privately and atomically, through
/// the writer the CLI shares with the GUI (`myxstream_store::private_file`).
///
/// # Errors
///
/// The error message (without `myxstream: `).
pub(super) fn write_private(dest: &Path, json: &str) -> Result<(), String> {
    use myxstream_store::private_file::{PrivateWriteError as E, write_private_json};
    write_private_json(dest, json).map_err(|error| match error {
        E::Symlink => String::from("diagnostics destination must not be a symlink"),
        // Only a regular file is replaced.
        E::NotRegular => String::from("diagnostics destination must be a regular file"),
        E::Inspect(error) => format!("cannot inspect diagnostics destination: {error}"),
        E::MissingParent => String::from("diagnostics destination directory does not exist"),
        E::ParentNotDirectory => String::from("diagnostics destination parent must be a directory"),
        E::Write(error) => format!("could not export diagnostics: {error}"),
    })
}

#[cfg(test)]
mod tests;
