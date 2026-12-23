//! The desktop volume indicator for `mix output-volume --osd`,
//! behind the desktop seam: [`VolumeIndicator`]'s
//! program and icons live in the platform module.
//!
//! The program is found on `PATH`; absent, there is no indicator and no
//! error. It runs without a shell, stdin inherited, stdout and stderr
//! discarded; the CLI waits for it, ignores its status and swallows a
//! failure to start it. A `null` level (unreadable) shows nothing.

use crate::exec::Programs;
use crate::local::level::clamp;
use crate::number_syntax::round_half_even;

/// The desktop's volume indicator program (its values are in the platform
/// module).
#[derive(Debug)]
pub(super) struct VolumeIndicator;

/// Shows `volume` (a 0…1 device or fader level), when there is one.
pub(super) async fn show(programs: &'static dyn Programs, volume: Option<f64>) {
    let Some(volume) = volume else {
        return;
    };
    show_confirmed(programs, volume, volume <= 0.0).await;
}

/// Shows confirmed physical-sink state returned by `device.keyAction`.
pub(super) async fn show_state(programs: &'static dyn Programs, state: Option<(f64, bool)>) {
    let Some((volume, muted)) = state else {
        return;
    };
    show_confirmed(programs, volume, muted).await;
}

async fn show_confirmed(programs: &'static dyn Programs, volume: f64, muted: bool) {
    let Some(located) = programs.locate(VolumeIndicator::PROGRAM) else {
        return;
    };
    let program = located
        .to_str()
        .map_or_else(|| VolumeIndicator::PROGRAM.to_owned(), str::to_owned);
    let args = VolumeIndicator::args(muted || volume <= 0.0, &percent(volume));
    // Blocking work never runs on the async thread; the
    // outcome is ignored either way.
    let _ = tokio::task::spawn_blocking(move || {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        programs.run_quiet(&program, &args)
    })
    .await;
}

/// `round(clamp(volume, 0, 1) × 100)` (half to even) as decimal text.
fn percent(volume: f64) -> String {
    format!("{:.0}", round_half_even(clamp(volume, 0.0, 1.0) * 100.0))
}

#[cfg(test)]
mod tests;
