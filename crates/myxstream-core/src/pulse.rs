//! Shared timing for the unconfigured-deck wash.

use std::time::Duration;

use crate::skin::Color;

/// One complete wash cycle.
pub const WASH_PERIOD: Duration = Duration::from_millis(1_500);

/// Hardware presentation cadence: twelve visible levels per cycle.
pub const WASH_STEP: Duration = Duration::from_millis(125);

/// The semantic skin tokens assigned to the four cycling wash slots.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WashPalette {
    pub accent: Color,
    pub warning: Color,
    pub ok: Color,
    pub critical: Color,
}

impl WashPalette {
    /// Resolve a slot through the one GUI/deckd slot-to-token mapping.
    #[must_use]
    pub const fn colour(self, slot: u8) -> Color {
        match slot % 4 {
            0 => self.accent,
            1 => self.warning,
            2 => self.ok,
            _ => self.critical,
        }
    }
}

/// The 72–100% wash envelope at `elapsed` from deckd's published epoch.
#[must_use]
pub fn wash_strength(elapsed: Duration) -> f32 {
    // Reduce to one cycle in whole nanoseconds before any float maths: an
    // f32 of the whole elapsed time resolves only 62.5 ms six days after the
    // epoch and a whole second after 194, so the phase would step.
    let within = elapsed.as_nanos() % WASH_PERIOD.as_nanos();
    let within = Duration::from_nanos(u64::try_from(within).unwrap_or_default());
    let phase = within.as_secs_f32() / WASH_PERIOD.as_secs_f32();
    0.86 + 0.14 * (phase * std::f32::consts::TAU).cos()
}

#[cfg(test)]
mod tests;
