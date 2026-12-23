//! The installed plugin, Property Inspector and action catalogue wire contracts.

pub mod catalog;
pub mod errors;
pub mod inspector;
pub mod installed;
pub mod lifecycle;
pub mod notifications;
pub mod package;
mod text;
pub mod values;

#[cfg(test)]
mod tests;

pub use notifications::PluginNotification;
pub use text::PluginText;

use crate::client::{Method, Route};
use crate::dto::deck::{DeckTopic, Notification};

/// Every plugin method name.
pub const METHODS: [&str; 14] = [
    <installed::List as Method>::NAME,
    <installed::Inspect as Method>::NAME,
    <installed::Install as Method>::NAME,
    <installed::PreviewRemoval as Method>::NAME,
    <installed::Remove as Method>::NAME,
    <package::ListProfiles as Method>::NAME,
    <package::InstallProfile as Method>::NAME,
    <installed::Enable as Method>::NAME,
    <installed::Disable as Method>::NAME,
    <installed::Restart as Method>::NAME,
    <inspector::Open as Method>::NAME,
    <inspector::OpenUrl as Method>::NAME,
    <inspector::Close as Method>::NAME,
    <catalog::Catalog as Method>::NAME,
];

/// Every plugin notification with its route.
/// The owned-connection ones route as `Route::Owned`.
pub const NOTIFICATIONS: [(&str, Route<DeckTopic>); 6] = {
    use notifications as n;
    [
        (
            <n::PackageInvalidated as Notification>::NAME,
            <n::PackageInvalidated as Notification>::ROUTE,
        ),
        (
            <n::PackageRemoved as Notification>::NAME,
            <n::PackageRemoved as Notification>::ROUTE,
        ),
        (
            <n::LifecycleChanged as Notification>::NAME,
            <n::LifecycleChanged as Notification>::ROUTE,
        ),
        (
            <n::CatalogChanged as Notification>::NAME,
            <n::CatalogChanged as Notification>::ROUTE,
        ),
        (
            <n::InspectorProgress as Notification>::NAME,
            <n::InspectorProgress as Notification>::ROUTE,
        ),
        (
            <n::InspectorClosed as Notification>::NAME,
            <n::InspectorClosed as Notification>::ROUTE,
        ),
    ]
};
