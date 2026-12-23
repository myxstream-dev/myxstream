//! The plugin wire's error sites: one constructor per site
//! that builds its (code, kind, fixed text, `data`) row.
//!
//! The shared user-chosen-file sites are deckd's:
//! `crate::dto::deck::{reserved_location, not_a_file, file_too_large}`.
//! `data` members follow each row in table order; values never include
//! paths, file bytes or archive member names.

use super::PluginText;
use super::inspector::SessionId;
use crate::error::{Backend, RpcError};
use crate::types::{Count, Revision};

/// A `limit` that is a fixed constant (always ≤ 2^53 − 1).
fn limit(value: u64) -> Count {
    Count::new(value).unwrap_or(Count::MAX)
}

fn refused(text: PluginText, reason: &'static str) -> RpcError {
    RpcError::refused(text).with("reason", reason)
}

fn storage(text: PluginText) -> RpcError {
    RpcError::unavailable(text)
        .with_backend(Backend::Storage)
        .with("store", "packages")
}

fn invalid_state(text: PluginText, state: &'static str) -> RpcError {
    RpcError::invalid_state(text).with("state", state)
}

/// `refused {reason: "invalid_archive"}`.
#[must_use]
pub fn invalid_archive() -> RpcError {
    refused(PluginText::InvalidArchive, "invalid_archive")
}

/// `limit_exceeded {entity: "package_report", limit: 131072}`.
#[must_use]
pub fn report_too_large() -> RpcError {
    RpcError::limit_exceeded(PluginText::ReportTooLarge, "package_report", limit(131_072))
}

/// `conflict {currentRevision}` (the stream revision): the archive
/// is not the confirmed `expectedSha256`.
#[must_use]
pub fn changed_after_inspection(current_revision: Revision) -> RpcError {
    RpcError::conflict(PluginText::ChangedAfterInspection, current_revision)
}

/// `refused {reason: "ineligible"}`.
#[must_use]
pub fn not_installable() -> RpcError {
    refused(PluginText::NotInstallable, "ineligible")
}

/// `unavailable {backend: "storage", store: "packages", status:
/// "unconfirmed"}`.
#[must_use]
pub fn package_durability_uncertain() -> RpcError {
    storage(PluginText::PackageDurabilityUncertain).with("status", "unconfirmed")
}

/// `unavailable {backend: "storage", store: "packages"}`.
#[must_use]
pub fn package_store_unavailable() -> RpcError {
    storage(PluginText::PackageStoreUnavailable)
}

/// `not_found {entity: "inspector_session", id}`.
#[must_use]
pub fn no_such_inspector_session(session_id: &SessionId) -> RpcError {
    RpcError::not_found(PluginText::NoSuchInspectorSession, "inspector_session")
        .with("id", session_id.as_str().to_owned())
}

/// `not_found {entity: "bundled_profile", name}` (the profile name the
/// request named).
#[must_use]
pub fn profile_does_not_match(profile_name: &str) -> RpcError {
    RpcError::not_found(PluginText::ProfileDoesNotMatch, "bundled_profile")
        .with("name", profile_name.to_owned())
}

/// `unavailable {backend: "storage", store: "packages"}`.
#[must_use]
pub fn profiles_not_released() -> RpcError {
    storage(PluginText::ProfilesNotReleased)
}

/// `refused {reason: "device_unsupported"}`.
#[must_use]
pub fn device_unsupported() -> RpcError {
    refused(PluginText::DeviceUnsupported, "device_unsupported")
}

/// `unavailable {backend: "storage", store: "packages"}`.
#[must_use]
pub fn bundled_profile_unavailable() -> RpcError {
    storage(PluginText::BundledProfileUnavailable)
}

/// `invalid_state {state: "no_live_plugin_action"}`.
#[must_use]
pub fn no_live_plugin_action() -> RpcError {
    invalid_state(PluginText::NoLivePluginAction, "no_live_plugin_action")
}

/// `invalid_state {state: "not_running"}`.
#[must_use]
pub fn plugin_not_running() -> RpcError {
    invalid_state(PluginText::PluginNotRunning, "not_running")
}

/// `refused {reason: "no_property_inspector"}`.
#[must_use]
pub fn no_property_inspector() -> RpcError {
    refused(PluginText::NoPropertyInspector, "no_property_inspector")
}

/// `invalid_state {state: "inspector_open"}`.
#[must_use]
pub fn inspector_already_open() -> RpcError {
    invalid_state(PluginText::InspectorAlreadyOpen, "inspector_open")
}

/// Which inspector-session limit is reported.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum InspectorLimit {
    /// One session per connection.
    PerConnection,
    /// 64 sessions per daemon.
    PerDaemon,
}

/// `limit_exceeded {entity: "inspector_sessions", limit}` (1 per
/// connection or 64 per daemon).
#[must_use]
pub fn too_many_inspectors(which: InspectorLimit) -> RpcError {
    let value = match which {
        InspectorLimit::PerConnection => 1,
        InspectorLimit::PerDaemon => 64,
    };
    RpcError::limit_exceeded(
        PluginText::TooManyInspectors,
        "inspector_sessions",
        limit(value),
    )
}

/// `refused {reason: "foreign_session"}`: the session belongs to
/// another connection.
#[must_use]
pub fn foreign_session() -> RpcError {
    refused(PluginText::ForeignSession, "foreign_session")
}
