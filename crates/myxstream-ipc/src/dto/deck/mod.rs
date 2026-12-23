//! deckd's wire DTOs: the deck core. The plugin
//! wire is [`crate::dto::plugin`]; both
//! share one socket, one stream `revision` and this module's [`DeckTopic`]
//! allow-list.
//!
//! # How the DTOs encode the member rules
//!
//! As in [`crate::dto::audio`]:
//! - **Types carry the bounds** ([`crate::types`], [`common`], [`values`]);
//!   a violation is `-32602` with `data.path`, never a clamp.
//! - **Requests** (`…Params`, `…Input`, `…Spec`, `…Patch`) refuse unknown
//!   members at every level (`deny_unknown_fields`), except inside a
//!   `JsonObject`; **replies and notifications** ignore them.
//! - **Presence.** A member is never a bare `Option<T>`: an
//!   optional request member is `Option<T>` with `non_null`, a nullable
//!   reply member `Option<T>` with `nullable`, an optional nullable request
//!   member `Patch<T>` (`crate::types::fields`). The optional reply members
//!   (`Appearance`, `Background`, `Gestures`, `Created`,
//!   trigger descriptions) are absent when there is none, never `null`. A
//!   unit test scans this module and [`crate::dto::plugin`] for bare
//!   `Option` members.
//! - **Cross-member rules** (a control's `initialState`, a background's
//!   `sourceId` xor `asset`, the order of `DeckStatus.storeProblems` …) are
//!   checked by private-field wrappers whose constructor and decoding run
//!   the same check (the `ControlRow` precedent): a violation is reported
//!   with its reason at the DTO's own path.
//! - **Tagged unions** (`op`, gesture `kind`, identify `state`,
//!   `store.restoreBackup` `store`) decode with exact paths whatever the
//!   member order (`tagged`).
//! - **Enum values** are `snake_case` unless an external
//!   vocabulary (`Keypad`, `Sans`, registry ids, hotkey tokens) or the stored
//!   spelling applies; members are `lowerCamel`.
//! - **Methods** are marker types implementing [`Method`];
//!   **notifications** implement [`Notification`] with
//!   `ROUTE = DeckTopic::<Topic>.route()`.
//!
//! # Layout
//!
//! | Module | Contents |
//! |---|---|
//! | [`common`] | value types and DTOs both the deck core and the plugin wire use |
//! | [`topic`] | [`DeckTopic`], [`Notification`], [`DeckdNotification`] |
//! | [`values`] | deckd's local value types |
//! | [`layout`] | layout DTOs and `ControlSpec` |
//! | [`authoring`] | authoring DTOs, the edit union, `deck.authoring.*` |
//! | [`profile`] | `deck.profile.*`, `RemovalPreview` |
//! | [`device`] | device DTOs, `deck.device.*` |
//! | [`live`] | `LiveSlot` |
//! | [`status`] | `DeckStatus` |
//! | [`general`] | `deck.*`: snapshot and look-ups |
//! | [`store`] | `store.restoreBackup` |
//! | [`backup`] | `deck.backup.*` |
//! | [`asset`] | `deck.asset.*`, `deck.icon.*`, `deck.iconPack.*` |
//! | [`diagnostics`] | `diagnostics.get` |
//! | [`errors`] | one constructor per error site |
//! | [`notifications`] | the core notifications and [`notifications::DeckCoreNotification`] |
//! | `text` | [`DeckText`], action-settings [`ValidatorText`] and shared path and file-size refusals |
//!
//! # The socket as a whole
//!
//! [`DECKD_METHODS`] lists every deckd method (the deck core's, then the
//! plugin wire's), and [`DeckNotification`] is the socket's notification
//! set: this module's [`notifications::DeckCoreNotification`] combined with
//! [`crate::dto::plugin::PluginNotification`].

pub mod asset;
pub mod authoring;
pub mod backup;
pub mod common;
pub mod device;
pub mod diagnostics;
pub mod errors;
pub mod general;
pub mod layout;
pub mod live;
pub mod notifications;
pub mod profile;
pub mod settings;
pub mod sound;
pub mod status;
pub mod store;
mod tagged;
mod text;
pub mod topic;
pub mod values;

#[cfg(test)]
mod tests;

pub use text::{DeckText, ValidatorText, file_too_large, not_a_file, reserved_location};
pub use topic::{DeckTopic, DeckdNotification, Notification};

pub use crate::client::Method;

use crate::dto::plugin;

/// deckd's notification set: the deck core's and the plugin
/// wire's on one socket. A client of deckd decodes with this.
pub type DeckNotification =
    DeckdNotification<notifications::DeckCoreNotification, plugin::PluginNotification>;

/// Every deckd method name: the deck core's [`METHODS`] then
/// the plugin wire's [`plugin::METHODS`]. The core `system.*`
/// built-ins are the server's.
pub const DECKD_METHODS: [&str; METHODS.len() + plugin::METHODS.len()] = {
    let mut all = [""; METHODS.len() + plugin::METHODS.len()];
    // Evaluated at compile time: a length mismatch fails the build.
    let (core, plugins) = all.split_at_mut(METHODS.len());
    core.copy_from_slice(&METHODS);
    plugins.copy_from_slice(&plugin::METHODS);
    all
};

/// Every deckd core method name (the core `system.*`
/// built-ins are the server's).
pub const METHODS: [&str; 65] = [
    <general::Snapshot as Method>::NAME,
    <general::ListDesktopApplications as Method>::NAME,
    <general::ListHotkeyPresets as Method>::NAME,
    <store::RestoreBackup as Method>::NAME,
    <device::UpdateSettings as Method>::NAME,
    <device::SetBrightness as Method>::NAME,
    <device::SetDisplayPower as Method>::NAME,
    <device::ArmIdentify as Method>::NAME,
    <device::ArmIdentifySet as Method>::NAME,
    <device::SetupPreviewSet as Method>::NAME,
    <device::SetupPreviewClear as Method>::NAME,
    <device::CancelIdentify as Method>::NAME,
    <device::CancelIdentifySet as Method>::NAME,
    <device::Flash as Method>::NAME,
    <device::TestControl as Method>::NAME,
    <device::GetFrames as Method>::NAME,
    <device::SelectFrames as Method>::NAME,
    <device::CreateVirtual as Method>::NAME,
    <device::Remove as Method>::NAME,
    <device::Reset as Method>::NAME,
    <device::VirtualInputMethod as Method>::NAME,
    <device::ReshapeVirtual as Method>::NAME,
    <profile::Create as Method>::NAME,
    <profile::CreateAudioStarter as Method>::NAME,
    <profile::Duplicate as Method>::NAME,
    <profile::Rename as Method>::NAME,
    <profile::Move as Method>::NAME,
    <profile::Activate as Method>::NAME,
    <profile::Navigate as Method>::NAME,
    <profile::SetDefault as Method>::NAME,
    <profile::PreviewDelete as Method>::NAME,
    <profile::Delete as Method>::NAME,
    <profile::SetContextEnabled as Method>::NAME,
    <profile::AddContextRule as Method>::NAME,
    <profile::UpdateContextRule as Method>::NAME,
    <profile::RemoveContextRule as Method>::NAME,
    <device::GetContext as Method>::NAME,
    <authoring::Get as Method>::NAME,
    <authoring::Initialize as Method>::NAME,
    <authoring::Edit as Method>::NAME,
    <authoring::Publish as Method>::NAME,
    <authoring::LiveEdit as Method>::NAME,
    <authoring::PreviewPage as Method>::NAME,
    <authoring::PreviewKey as Method>::NAME,
    <authoring::PreviewOptions as Method>::NAME,
    <authoring::PreviewContained as Method>::NAME,
    <authoring::ProbeCommandPaths as Method>::NAME,
    <authoring::ValidateLiveEdit as Method>::NAME,
    <backup::ExportDevice as Method>::NAME,
    <backup::InspectDevice as Method>::NAME,
    <backup::RestoreDevice as Method>::NAME,
    <backup::ExportProfile as Method>::NAME,
    <backup::InspectProfile as Method>::NAME,
    <backup::ImportProfile as Method>::NAME,
    <asset::Import as Method>::NAME,
    <asset::IconList as Method>::NAME,
    <asset::PackList as Method>::NAME,
    <asset::PackImport as Method>::NAME,
    <asset::PackRemove as Method>::NAME,
    <diagnostics::Get as Method>::NAME,
    <sound::Preview as Method>::NAME,
    <sound::StopPreview as Method>::NAME,
    <sound::SystemCue as Method>::NAME,
    <sound::SetReducedMotion as Method>::NAME,
    <settings::Update as Method>::NAME,
];

/// Every deckd core notification with its topic.
pub const NOTIFICATIONS: [(&str, DeckTopic); 9] = {
    use notifications as n;
    const fn topic(route: crate::client::Route<DeckTopic>) -> DeckTopic {
        match route {
            crate::client::Route::Structural(topic) | crate::client::Route::Realtime(topic) => {
                topic
            }
            // Every deck core notification has a topic.
            crate::client::Route::Owned => DeckTopic::Deck,
        }
    }
    [
        (
            <n::DeckChanged as Notification>::NAME,
            topic(<n::DeckChanged as Notification>::ROUTE),
        ),
        (
            <n::DeviceChanged as Notification>::NAME,
            topic(<n::DeviceChanged as Notification>::ROUTE),
        ),
        (
            <n::DeviceRemoved as Notification>::NAME,
            topic(<n::DeviceRemoved as Notification>::ROUTE),
        ),
        (
            <n::AuthoringChanged as Notification>::NAME,
            topic(<n::AuthoringChanged as Notification>::ROUTE),
        ),
        (
            <n::IconPackChanged as Notification>::NAME,
            topic(<n::IconPackChanged as Notification>::ROUTE),
        ),
        (
            <n::IconPackRemoved as Notification>::NAME,
            topic(<n::IconPackRemoved as Notification>::ROUTE),
        ),
        (
            <n::DeviceFrame as Notification>::NAME,
            topic(<n::DeviceFrame as Notification>::ROUTE),
        ),
        (
            <n::ContainedFacesChanged as Notification>::NAME,
            topic(<n::ContainedFacesChanged as Notification>::ROUTE),
        ),
        (
            <n::ControlSettingsChanged as Notification>::NAME,
            topic(<n::ControlSettingsChanged as Notification>::ROUTE),
        ),
    ]
};
