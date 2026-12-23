//! Chosen archives and bundled profile DTOs.

use serde::{Deserialize, Serialize};

use super::values::{Checked, Rules, rule, unique_by};
use crate::dto::audio::method;
use crate::dto::deck::common::{AuthoringHead, BundledProfileName, DeviceId, SdkDeviceType};
use crate::error::Reason;
use crate::types::{
    BoundedVec, ClientPath, Digest, ExternalText, Id, Name, PackageId, Revision, non_null,
};

/// Bundled profiles per installed plugin.
pub const MAX_BUNDLED_PROFILES: usize = 128;

fn profiles_unique<T>(profiles: &[T], key: impl Fn(&T) -> (&str, i64)) -> bool {
    unique_by(profiles, |first, second| key(first).cmp(&key(second)))
}

/// Whether a bundled profile can be imported on the device type.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportSupport {
    /// Device type 7 (Stream Deck +).
    Eligible,
    /// Any other device type.
    UnsupportedDevice,
}

/// A device holding a profile with a matching `bundleSource`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledProfile {
    /// The device.
    pub device_id: DeviceId,
    /// The profile.
    pub profile_id: Id,
    /// The profile's name.
    pub name: Name,
}

/// `BundledProfile`: a report profile row plus its import
/// support and the devices holding it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BundledProfile {
    /// The profile name.
    pub name: BundledProfileName,
    /// The Elgato device type.
    pub device_type: SdkDeviceType,
    /// Manifest `ReadOnly`.
    pub readonly: bool,
    /// Manifest `DontAutoSwitchWhenInstalled`.
    pub dont_auto_switch_when_installed: bool,
    /// Manifest `AutoInstall`.
    pub auto_install: bool,
    /// Whether it can be imported.
    pub import_support: ImportSupport,
    /// Devices holding it (≤ 64, unique `deviceId`).
    pub installed: BoundedVec<InstalledProfile, 0, 64>,
}

/// The members of a [`BundledProfileListing`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BundledProfileListingFields {
    /// The installation.
    pub installation_id: PackageId,
    /// Its bundled profiles (≤ 128), unique by (`name`, `deviceType`).
    pub profiles: BoundedVec<BundledProfile, 0, MAX_BUNDLED_PROFILES>,
}

impl Rules for BundledProfileListingFields {
    fn check(&self) -> Result<(), Reason> {
        let profiles = self.profiles.as_slice();
        let devices_unique = profiles.iter().all(|profile| {
            unique_by(profile.installed.as_slice(), |first, second| {
                first.device_id.cmp(&second.device_id)
            })
        });
        rule(
            devices_unique
                && profiles_unique(profiles, |profile| {
                    (profile.name.as_str(), profile.device_type.get())
                }),
            Reason::Duplicate,
        )
    }
}

/// `BundledProfileListing`.
pub type BundledProfileListing = Checked<BundledProfileListingFields>;

/// `{path}` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InspectParams {
    /// The archive the user chose.
    pub path: ClientPath,
}

/// `{path, expectedSha256}` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfirmedPathParams {
    /// The archive the user chose.
    pub path: ClientPath,
    /// The digest the user confirmed.
    pub expected_sha256: Digest,
}

/// `{installationId}` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstallationParams {
    /// The installation.
    pub installation_id: PackageId,
}

/// `plugin.package.listProfiles` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ListProfilesResult {
    /// The stream revision.
    pub revision: Revision,
    /// The listing.
    pub listing: BundledProfileListing,
}

/// `plugin.package.installProfile` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstallProfileParams {
    /// The installation.
    pub installation_id: PackageId,
    /// The device.
    pub device_id: DeviceId,
    /// The bundled profile's name.
    pub profile_name: ExternalText<512>,
    /// Compared with `catalogRevision` only when present.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_revision: Option<Revision>,
}

/// The members of an [`InstallProfileResult`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallProfileFields {
    /// The stream revision.
    pub revision: Revision,
    /// The deck configuration CAS revision after the commit.
    pub catalog_revision: Revision,
    /// The installation.
    pub installation_id: PackageId,
    /// The device.
    pub device_id: DeviceId,
    /// The bundled profile's name.
    pub profile_name: BundledProfileName,
    /// The installed (or reused) profile.
    pub profile_id: Id,
    /// Its name.
    pub name: Name,
    /// `false` when an existing profile with the same `bundleSource` was
    /// reused.
    pub installed: bool,
    /// The device's authoring head (`deck.authoring.changed` payload).
    pub head: AuthoringHead,
}

impl Rules for InstallProfileFields {
    fn check(&self) -> Result<(), Reason> {
        rule(self.head.device_id == self.device_id, Reason::BadFormat)
    }
}

/// `plugin.package.installProfile` result: `head` is the named device's.
pub type InstallProfileResult = Checked<InstallProfileFields>;

method!(
    /// `plugin.package.listProfiles`.
    ListProfiles,
    "plugin.package.listProfiles",
    InstallationParams,
    ListProfilesResult
);
method!(
    /// `plugin.package.installProfile`.
    InstallProfile,
    "plugin.package.installProfile",
    InstallProfileParams,
    InstallProfileResult
);
