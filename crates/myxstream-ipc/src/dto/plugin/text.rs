//! The plugin wire's fixed texts as one [`crate::text::FixedText`] set.

use crate::text::fixed_text_set;

fixed_text_set! {
    /// The plugin wire's per-site texts.
    pub enum PluginText {
        InvalidArchive => "Package archive is invalid.",
        ReportTooLarge => "Package report exceeds its size limit.",
        ChangedAfterInspection => "Package changed after inspection; inspect it again.",
        NotInstallable => "This package cannot be installed because it is unavailable or protected.",
        PackageDurabilityUncertain => "Package store durability is uncertain; refresh before retrying.",
        PackageStoreUnavailable => "Package store is unavailable.",
        NoSuchInspectorSession => "Unknown inspector session.",
        ProfileDoesNotMatch => "Package profile does not match this device.",
        ProfilesNotReleased => "Bundled profiles could not be released.",
        DeviceUnsupported => "Bundled profiles for this device are not yet supported.",
        BundledProfileUnavailable => "Bundled profile is unavailable.",
        NoLivePluginAction => "This control has no live plugin action.",
        PluginNotRunning => "The plugin is not running.",
        NoPropertyInspector => "This action has no Property Inspector.",
        InspectorAlreadyOpen => "An inspector is already open for this control.",
        TooManyInspectors => "Too many inspector sessions are open.",
        ForeignSession => "Inspector session belongs to another client.",
        NotSupportedInMyxstream => "Not supported in myXstream at this time.",
        InstalledStoreFull => "The installed plugin limit has been reached.",
        NotInstalled => "The plugin is not installed.",
        InstalledFolderOccupied => "The plugin folder is already occupied.",
        StaleInstalledRemoval => "The plugin removal preview has changed. Preview it again.",
        PackageOperationExpired => "The plugin package operation timed out.",
        ManifestNameRequired => "The plugin manifest requires Name.",
        ManifestAuthorRequired => "The plugin manifest requires Author.",
        ManifestVersionRequired => "The plugin manifest requires Version.",
        PluginDisabled => "The plugin is disabled.",
    }
}

impl PluginText {
    /// The site ids that use the text.
    #[must_use]
    pub const fn sites(self) -> &'static [&'static str] {
        match self {
            Self::InvalidArchive => &["PKG-10"],
            Self::ReportTooLarge => &["PKG-14"],
            Self::ChangedAfterInspection => &["INS-1"],
            Self::NotInstallable => &["INS-2"],
            Self::PackageDurabilityUncertain => &["INS-5"],
            Self::PackageStoreUnavailable => &["ST-1"],
            Self::NoSuchInspectorSession => &["NF-5"],
            Self::ProfileDoesNotMatch => &["NF-7"],
            Self::ProfilesNotReleased => &["RM-1"],
            Self::DeviceUnsupported => &["BP-1"],
            Self::BundledProfileUnavailable => &["BP-3"],
            Self::NoLivePluginAction => &["PI-1"],
            Self::PluginNotRunning => &["PI-2"],
            Self::NoPropertyInspector => &["PI-3"],
            Self::InspectorAlreadyOpen => &["PI-4"],
            Self::TooManyInspectors => &["PI-5"],
            Self::ForeignSession => &["PI-6"],
            Self::NotSupportedInMyxstream => &["IP-1"],
            Self::InstalledStoreFull => &["IP-2"],
            Self::NotInstalled => &["IP-3"],
            Self::InstalledFolderOccupied => &["IP-4"],
            Self::StaleInstalledRemoval => &["IP-5"],
            Self::PackageOperationExpired => &["IP-6"],
            Self::ManifestNameRequired => &["IP-7"],
            Self::ManifestAuthorRequired => &["IP-8"],
            Self::ManifestVersionRequired => &["IP-9"],
            Self::PluginDisabled => &["IP-10"],
        }
    }

    /// The first error-table site identifier that uses this text.
    #[must_use]
    pub const fn site(self) -> &'static str {
        match self.sites() {
            [first, ..] => first,
            [] => "",
        }
    }
}
