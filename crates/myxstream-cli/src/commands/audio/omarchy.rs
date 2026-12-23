//! The Omarchy volume indicator (a desktop seam).

use super::osd::VolumeIndicator;

impl VolumeIndicator {
    /// The program, looked up on `PATH`.
    pub(super) const PROGRAM: &'static str = "omarchy-osd";

    /// `-i volume-muted -p <P>` at or below 0, else `-i volume-high -p <P>`.
    pub(super) fn args(muted: bool, percent: &str) -> Vec<String> {
        let icon = if muted { "volume-muted" } else { "volume-high" };
        vec![
            String::from("-i"),
            String::from(icon),
            String::from("-p"),
            percent.to_owned(),
        ]
    }
}
