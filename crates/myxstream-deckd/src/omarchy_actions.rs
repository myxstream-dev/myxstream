//! Omarchy desktop action implementation.
//!
//! Platform command names and process inspection stay in this module. The
//! executor depends on [`ProcessSeam`], which supplies process observations
//! and applies commands and signals.
//!
//! media_runtime owns MPRIS discovery, monitoring, and metadata.
//! process_runtime owns command and surface process seams.
//! action_execution owns desktop action dispatch.
//! desktop_runtime owns the capability seam and media refresh loop.
//! command_validation owns paths, URLs, hotkeys, and key symbols.
//! virtual_keyboard owns session-keymap lookup and bounded key injection.
//! tests groups desktop action tests by responsibility.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use myxstream_actions::Error as ActionError;
use myxstream_actions::capabilities::CapabilityRequest;
use myxstream_actions_builtin::host::{MediaPlayerSnapshot, MediaSnapshot};
use myxstream_store::locks::InstanceHolder;
use myxstream_store::virtual_deck::{
    LAUNCH_OVERRIDE, LAUNCH_SPAWN, Surface, UnitLoadState, unit_load_state, unit_name,
};
#[cfg(test)]
use serde_json::json;
use serde_json::{Map, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt as _, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

use crate::desktop::{
    ChildOutputError, DesktopActionSeam, DesktopHomes, HotkeyModifier, HotkeyPresetRow,
    wait_child_with_bounded_output,
};
use crate::desktop_http::{HttpGet, HttpMethod, UreqHttpGet};
use crate::omarchy_entries;

mod signal;
mod virtual_keyboard;

const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
const UNWRAPPED_LAUNCH_CHECK: Duration = Duration::from_millis(350);
/// Leaves one second inside the provider's five-second desktop capability
/// bound for reply delivery and scheduling. Scope setup is local and should
/// normally reach the exec shim in milliseconds.
const LAUNCH_PROOF_TIMEOUT: Duration = Duration::from_secs(4);
const MAX_OUTPUT: usize = 1024 * 1024;
const MAX_SIGNALS: usize = 32;
const MEDIA_MONITOR_RETRY: Duration = Duration::from_secs(1);
const PATH_PROBE_TIMEOUT: Duration = Duration::from_millis(250);
/// At most this many long-lived per-player `gdbus monitor` processes run
/// for the Multimedia action. Names beyond the sorted cap remain available to
/// press-time discovery and are reconsidered at the next full owner-monitor
/// subscription snapshot.
const MAX_MEDIA_PLAYER_WATCHERS: usize = 32;
const MAX_MEDIA_TEXT: usize = 256;
const MPRIS_PREFIX: &str = "org.mpris.MediaPlayer2.";
const SURFACE_START_TIMEOUT: Duration = Duration::from_secs(2);
const SURFACE_START_POLL: Duration = Duration::from_millis(100);

#[cfg(test)]
mod tests;

mod media_runtime;
#[cfg(test)]
use media_runtime::*;
use media_runtime::{
    MediaBus, MediaEvent, MediaMetadata, MediaMonitor, MediaRefresh, MediaTracker, PlaybackStatus,
    SystemMediaBus,
};
mod process_runtime;
#[cfg(test)]
use myxstream_core::launch_protocol::{LaunchProof, LaunchProofFailure};
pub use process_runtime::OmarchyActions;
#[cfg(test)]
pub(crate) use process_runtime::ProcessSnapshot;
#[cfg(test)]
pub(crate) use process_runtime::SurfaceProcess;
use process_runtime::SystemProcesses;
pub(crate) use process_runtime::{ProcessIdentity, ProcessOutput, ProcessSeam};
#[cfg(test)]
use process_runtime::{
    launch_command, run_command, unwrapped_launch_command, wait_for_launch_proof,
    wrapped_launch_command,
};
mod action_execution;
#[cfg(test)]
use action_execution::{
    encode_launch_word, helper_program, launch_app_name, launch_desktop_app_name,
};
mod command_validation;
mod desktop_runtime;
mod hotkey_presets;
#[cfg(test)]
use command_validation::keysym;
use command_validation::{
    ApplicationIdentity, TerminalProgram, checked_url, close_executable, expand_home_path,
    hotkey_stroke, identities, lexical_normalise, owned_argv, safe_directory, safe_executable,
    safe_file, status_uid, stroke, text, valid_address, without_deleted,
};
#[cfg(test)]
use desktop_runtime::refresh_media;
pub(crate) use virtual_keyboard::virtual_keyboard_available;
use virtual_keyboard::{HotkeyInjector, SystemHotkeyInjector};
