//! Local processing shared by several commands.
//!
//! - [`level`]: level, adjustment and number parsing.
//! - [`slug`]: slug ids.
//! - [`params`]: draft parameter input (`--params`/`--params-file`).
//! - [`paths`]: paths passed to the daemon (`ClientPath`).
//! - [`device`]: `serial` → `deviceId`.
//!
//! Every failure is a [`crate::errors::CliError::Local`] with a fixed
//! text (`myxstream: …`, exit 1), raised after the connection is made.
//! The remaining local rules stay with their owning leaves; the native
//! validators live in `commands::deck_core::native`.

pub(crate) mod device;
pub(crate) mod level;
pub(crate) mod params;
pub(crate) mod paths;
pub(crate) mod slug;
