//! `WpctlDevices`: the real [`DeviceTool`]. Device volume, mute and the `WirePlumber`
//! setting stay `wpctl` subprocesses, each bounded by 5 s; the test click is
//! `pw-play`, bounded by 2 s.

use std::fs::OpenOptions;
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use myxstream_mixer::Error;
use myxstream_mixer::backend::{DeviceState, StepOutcome};
use myxstream_mixer::spa::float;

use super::DeviceTool;
use crate::programs::{Finished, Programs, RunFailure, run};

/// Every `wpctl` call is bounded.
const WPCTL_TIMEOUT: Duration = Duration::from_secs(5);
/// The test click is waited for up to 2 s.
const CLICK_TIMEOUT: Duration = Duration::from_secs(2);
/// A relative step spans at most this much.
const MAX_STEP: f64 = 2.0;

/// Distinguishes this process's concurrent click files.
static CLICK_SERIAL: AtomicU64 = AtomicU64::new(0);

/// `wpctl` and `pw-play`, resolved through [`Programs`].
#[derive(Debug)]
pub struct WpctlDevices {
    programs: Programs,
    /// Where the temporary click WAV is written (audiod passes its runtime
    /// directory).
    scratch_dir: PathBuf,
    wpctl_timeout: Duration,
    click_timeout: Duration,
}

impl WpctlDevices {
    /// The product device tool.
    #[must_use]
    pub fn new(programs: Programs, scratch_dir: PathBuf) -> Self {
        Self {
            programs,
            scratch_dir,
            wpctl_timeout: WPCTL_TIMEOUT,
            click_timeout: CLICK_TIMEOUT,
        }
    }

    /// Run `wpctl args`, bounded. A spawn failure, a timeout or a wait
    /// failure is an error naming `what`.
    async fn wpctl(&self, args: &[&str], capture: bool, what: &str) -> Result<Finished, Error> {
        let mut command = self.programs.command("wpctl")?;
        command.args(args);
        run(command, capture, self.wpctl_timeout)
            .await
            .map_err(|failure| failure_error("wpctl", what, &failure))
    }

    /// `wpctl args` that must exit 0.
    async fn wpctl_ok(&self, args: &[&str], what: &str) -> Result<(), Error> {
        let finished = self.wpctl(args, false, what).await?;
        if finished.status.success() {
            Ok(())
        } else {
            Err(Error::Backend(format!("wpctl could not {what}")))
        }
    }
}

fn failure_error(program: &str, what: &str, failure: &RunFailure) -> Error {
    match failure {
        RunFailure::Spawn(error) => {
            Error::Backend(format!("{program} could not start to {what}: {error}"))
        }
        RunFailure::TimedOut => Error::Backend(format!("{program} timed out trying to {what}")),
        RunFailure::Io(error) => Error::Backend(format!("{program} failed to {what}: {error}")),
    }
}

/// `DeviceState`: stdout, stripped of ASCII whitespace, must be
/// exactly `Volume: <n>` or `Volume: <n> [MUTED]` with `<n>` =
/// `[0-9]+(\.[0-9]+)?`; the volume is clamped to `[0, 1]`.
pub(crate) fn parse_volume(stdout: &[u8]) -> Option<DeviceState> {
    let text = std::str::from_utf8(stdout.trim_ascii()).ok()?;
    let rest = text.strip_prefix("Volume: ")?;
    let (number, muted) = match rest.strip_suffix(" [MUTED]") {
        Some(number) => (number, true),
        None => (rest, false),
    };
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    if !digits(whole) || (number.contains('.') && !digits(fraction)) {
        return None;
    }
    let volume: f64 = number.parse().ok()?;
    Some(DeviceState {
        volume: volume.clamp(0.0, 1.0),
        muted,
    })
}

/// The click WAV (2 channels, 16-bit, 48 kHz, 7200 frames), with
/// sample `round(4000 · (1 − e^(−650t)) · e^(−33t) · sin(2π·880·t))` on both
/// channels, rounded half to even.
pub(crate) fn click_wav() -> Vec<u8> {
    const FRAMES: u32 = 7200;
    const RATE: u32 = 48_000;
    let data_len = FRAMES * 4;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&2_u16.to_le_bytes());
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 4).to_le_bytes());
    out.extend_from_slice(&4_u16.to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for index in 0..FRAMES {
        let t = f64::from(index) / f64::from(RATE);
        let envelope = (1.0 - (-t * 650.0).exp()) * (-t * 33.0).exp();
        let value =
            (4000.0 * envelope * (2.0 * std::f64::consts::PI * 880.0 * t).sin()).round_ties_even();
        #[expect(
            clippy::cast_possible_truncation,
            reason = "the envelope bounds every sample to ±4000, well inside i16"
        )]
        let sample = (value as i16).to_le_bytes();
        out.extend_from_slice(&sample);
        out.extend_from_slice(&sample);
    }
    out
}

/// The click file on disk, unlinked when dropped: after playback, on any
/// error, and when the playing future is cancelled. A failed unlink is
/// logged.
#[derive(Debug)]
struct ClickFile {
    path: PathBuf,
}

impl Drop for ClickFile {
    fn drop(&mut self) {
        match std::fs::remove_file(&self.path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(path = %self.path.display(), %error, "could not remove the test click file");
            }
        }
    }
}

/// Write the click to a new private file in `dir`. The guard exists from
/// the moment the file does, so a failed write also removes it.
fn write_click(dir: &Path) -> std::io::Result<ClickFile> {
    let serial = CLICK_SERIAL.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!(
        "myxstream-test-click-{}-{serial}.wav",
        std::process::id()
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    let click = ClickFile { path };
    file.write_all(&click_wav())?;
    file.sync_all()?;
    Ok(click)
}

fn id_text(id: u32) -> String {
    id.to_string()
}

#[async_trait]
impl DeviceTool for WpctlDevices {
    async fn state(&self, id: u32) -> Result<DeviceState, Error> {
        let id_arg = id_text(id);
        let what = format!("read state for sink {id}");
        let finished = self.wpctl(&["get-volume", &id_arg], true, &what).await?;
        if !finished.status.success() {
            return Err(Error::Backend(format!("wpctl could not {what}")));
        }
        parse_volume(&finished.stdout)
            .ok_or_else(|| Error::Backend(format!("wpctl returned an invalid state for sink {id}")))
    }

    async fn set_volume(&self, id: u32, volume: f64) -> Result<(), Error> {
        let value = float(volume.clamp(0.0, 1.0));
        let id_arg = id_text(id);
        self.wpctl_ok(
            &["set-volume", &id_arg, &value],
            &format!("set volume for node {id}"),
        )
        .await
    }

    /// `wpctl set-volume -l 1.0 <id> <m>±`, `m` = `min(|δ|, 2)` with six
    /// decimals. Exit > 0: refused (nothing written); a signal: an error.
    async fn step_volume(&self, id: u32, delta: f64) -> Result<StepOutcome, Error> {
        if !delta.is_finite() {
            return Err(Error::Backend(format!("invalid volume step for node {id}")));
        }
        let magnitude = delta.abs().min(MAX_STEP);
        if magnitude == 0.0 {
            return Ok(StepOutcome::Applied);
        }
        let sign = if delta > 0.0 { '+' } else { '-' };
        let argument = format!("{magnitude:.6}{sign}");
        let id_arg = id_text(id);
        let what = format!("step volume for node {id}");
        let finished = self
            .wpctl(
                &["set-volume", "-l", "1.0", &id_arg, &argument],
                false,
                &what,
            )
            .await?;
        match finished.status.code() {
            Some(0) => Ok(StepOutcome::Applied),
            Some(code) if code > 0 => Ok(StepOutcome::Refused),
            _ => Err(Error::Backend(format!(
                "wpctl was stopped while stepping volume for node {id}"
            ))),
        }
    }

    async fn set_mute(&self, id: u32, muted: bool) -> Result<(), Error> {
        let id_arg = id_text(id);
        self.wpctl_ok(
            &["set-mute", &id_arg, if muted { "1" } else { "0" }],
            &format!("set mute for node {id}"),
        )
        .await
    }

    async fn set_setting(&self, key: &str, value: &str) -> Result<(), Error> {
        self.wpctl_ok(
            &["settings", key, value, "--save"],
            &format!("save WirePlumber setting {key}"),
        )
        .await
    }

    /// Runs after the backend verified `sink` against `ListSinks`.
    async fn play_test_click(&self, sink: &str) -> Result<(), Error> {
        // clone: the blocking writer owns its directory.
        let dir = self.scratch_dir.clone();
        // If this future is dropped while the writer runs, the writer's
        // returned guard is dropped with the task output and unlinks the file.
        let click = tokio::task::spawn_blocking(move || write_click(&dir))
            .await
            .map_err(|error| Error::Backend(format!("test click write did not finish: {error}")))?
            .map_err(|error| Error::Backend(format!("could not write the test click: {error}")))?;
        let result = async {
            let mut command = self.programs.command("pw-play")?;
            command
                .arg("--target")
                .arg(sink)
                .arg("--properties")
                .arg(
                    "{ node.dont-fallback = true node.dont-move = true myxstream.managed = \"1\" }",
                )
                .arg("--latency")
                .arg("20ms")
                .arg(&click.path);
            match run(command, false, self.click_timeout).await {
                Ok(finished) if finished.status.success() => Ok(()),
                Ok(_) => Err(Error::Backend(String::from(
                    "output test click could not reach the selected device",
                ))),
                Err(RunFailure::TimedOut) => {
                    Err(Error::Backend(String::from("output test click timed out")))
                }
                Err(failure) => Err(failure_error("pw-play", "play the test click", &failure)),
            }
        }
        .await;
        drop(click);
        result
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod impl_tests;
