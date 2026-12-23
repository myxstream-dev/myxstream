//! Argument grammar and exit codes for the launch shim.

use std::ffi::{OsStr, OsString};

/// Malformed invocation.
pub(crate) const EXIT_USAGE: u8 = 64;
/// Could not decode, change directory or exec.
pub(crate) const EXIT_OS_ERROR: u8 = 70;

const LAUNCH_SHIM: &str = "launch-shim";
const SAME_DIR: &str = "--same-dir";
const WORKING_DIRECTORY: &str = "--working-directory";
const COMMAND_SEPARATOR: &str = "--";

/// `launch-shim (--same-dir | --working-directory <hex>) -- <hex>…`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LaunchArgs {
    /// Lowercase-hex bytes; `None` preserves the inherited directory.
    pub(crate) encoded_working_directory: Option<OsString>,
    /// Lowercase-hex executable and arguments; never an empty vector.
    pub(crate) encoded_command: Vec<OsString>,
}

/// Any argument the grammar refuses (exit [`EXIT_USAGE`]).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct UsageError;

/// Parses the launch-shim invocation after `argv[0]`.
pub(crate) fn parse(
    arguments: impl IntoIterator<Item = OsString>,
) -> Result<LaunchArgs, UsageError> {
    let mut words = arguments.into_iter();
    if words.next().as_deref() != Some(OsStr::new(LAUNCH_SHIM)) {
        return Err(UsageError);
    }
    let encoded_working_directory = match words.next().as_deref() {
        Some(flag) if flag == OsStr::new(SAME_DIR) => None,
        Some(flag) if flag == OsStr::new(WORKING_DIRECTORY) => {
            Some(words.next().ok_or(UsageError)?)
        }
        _ => return Err(UsageError),
    };
    if words
        .next()
        .is_none_or(|separator| separator != OsStr::new(COMMAND_SEPARATOR))
    {
        return Err(UsageError);
    }
    let encoded_command = words.collect::<Vec<_>>();
    if encoded_command.is_empty() {
        return Err(UsageError);
    }
    Ok(LaunchArgs {
        encoded_working_directory,
        encoded_command,
    })
}

#[cfg(test)]
mod tests;
