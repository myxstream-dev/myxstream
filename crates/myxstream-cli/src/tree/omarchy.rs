//! Help texts of the Omarchy desktop seam.

use super::DesktopText;

impl DesktopText {
    pub(super) const DESKTOP_MENU_ACTION: &'static str =
        myxstream_actions_builtin::manifests::omarchy::SYSTEM_OMARCHY;

    /// `mix output-volume --osd`.
    pub(crate) const OSD_HELP: &'static str = "Show the Omarchy volume indicator";

    /// `output device-key <device>`.
    pub(crate) const VOLUME_KEY_DEVICE: &'static str = "Paired compositor input device name from the output device-key entries in $XDG_CONFIG_HOME/myxstream/hypr/device-volume-keys.lua";

    pub(crate) const VIRTUAL_MONITOR_HELP: &'static str =
        "Output name (up to 256 characters), such as DP-1. Read name from hyprctl -j monitors";

    pub(crate) const VIRTUAL_WORKSPACE_HELP: &'static str = "Workspace name (up to 256 characters) on the chosen monitor. Read name from hyprctl -j workspaces. Use the name as shown, including for numbered workspaces";

    pub(crate) const CONTEXT_WORKSPACE_HELP: &'static str = "Workspace name (up to 256 characters) from decision.workspace in deck context show --json or name from hyprctl -j workspaces. Trims whitespace and ignores case. Omit to match any workspace";
}
