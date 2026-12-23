//! Bundled profile metadata from a package manifest.

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BundledProfile {
    /// The extensionless member path.
    pub name: String,
    /// Elgato device type, 0…13.
    pub device_type: u8,
    /// `Readonly`.
    pub readonly: bool,
    /// `DontAutoSwitchWhenInstalled`.
    pub dont_auto_switch_when_installed: bool,
    /// `AutoInstall`.
    pub auto_install: bool,
}
