//! The sole direct-signalling exception for desktop close-by-path.
//!
//! The candidate is pinned before `/proc` is re-read. A reused numeric PID
//! can therefore never redirect the signal: after `pidfd_open`, the signal
//! targets only that pinned process, while all admission reads use one held
//! `/proc/<pid>` directory descriptor.

use std::ffi::OsStr;
use std::fs::File;
use std::io::Read as _;
use std::os::fd::{AsFd, AsRawFd as _, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::path::Path;

use rustix::fs::{Mode, OFlags};

use super::{lexical_normalise, status_uid, without_deleted};

const MAX_PROC_READ: u64 = 64 * 1024;

pub(super) fn signal_path(pid: u32, expected: &Path, force: bool) -> Result<(), String> {
    let pinned = pin(pid)?;
    verify_and_send(&pinned, pid, expected, force)
}

fn pin(pid: u32) -> Result<PinnedProcess, String> {
    let raw = i32::try_from(pid).map_err(|_| String::from("process signal failed"))?;
    if raw <= 1 || pid == std::process::id() {
        return Err(String::from("process signal failed"));
    }
    let target = rustix::process::Pid::from_raw(raw).ok_or("process signal failed")?;
    let pidfd = rustix::process::pidfd_open(target, rustix::process::PidfdFlags::empty())
        .map_err(|_| String::from("process signal failed"))?;
    if !pidfd_names(&pidfd, pid) {
        return Err(String::from("process signal failed"));
    }
    Ok(PinnedProcess(pidfd))
}

fn verify_and_send(
    pinned: &impl PinnedTarget,
    pid: u32,
    expected: &Path,
    force: bool,
) -> Result<(), String> {
    let proc_dir = rustix::fs::openat(
        rustix::fs::CWD,
        format!("/proc/{pid}"),
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .map_err(|_| String::from("process signal failed"))?;

    let executable = rustix::fs::readlinkat(&proc_dir, "exe", Vec::new())
        .map_err(|_| String::from("process signal failed"))?;
    let executable = without_deleted(Path::new(OsStr::from_bytes(executable.as_bytes())));
    if lexical_normalise(&executable) != lexical_normalise(expected)
        || is_myxstream(&executable, &read_at(&proc_dir, "cmdline")?)
        || owner_uid(&read_at(&proc_dir, "status")?) != Some(rustix::process::getuid().as_raw())
        || !pinned.still_names(pid)
    {
        return Err(String::from("process signal failed"));
    }

    pinned.send(if force {
        rustix::process::Signal::KILL
    } else {
        rustix::process::Signal::TERM
    })
}

trait PinnedTarget {
    fn still_names(&self, pid: u32) -> bool;
    fn send(&self, signal: rustix::process::Signal) -> Result<(), String>;
}

struct PinnedProcess(OwnedFd);

impl PinnedTarget for PinnedProcess {
    fn still_names(&self, pid: u32) -> bool {
        pidfd_names(&self.0, pid)
    }

    fn send(&self, signal: rustix::process::Signal) -> Result<(), String> {
        rustix::process::pidfd_send_signal(&self.0, signal)
            .map_err(|_| String::from("process signal failed"))
    }
}

/// Linux changes `Pid:` in fdinfo to `-1` once the pidfd's task exits. The
/// check before opening the held proc directory and the check immediately
/// before sending prove that a same-number replacement was never inspected.
fn pidfd_names(pidfd: &impl AsFd, expected: u32) -> bool {
    let path = format!("/proc/self/fdinfo/{}", pidfd.as_fd().as_raw_fd());
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    text.lines().any(|line| {
        line.strip_prefix("Pid:")
            .and_then(|value| value.trim().parse::<u32>().ok())
            == Some(expected)
    })
}

fn read_at(dir: &impl AsFd, name: &str) -> Result<Vec<u8>, String> {
    let fd = rustix::fs::openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .map_err(|_| String::from("process signal failed"))?;
    let mut bytes = Vec::new();
    File::from(fd)
        .take(MAX_PROC_READ)
        .read_to_end(&mut bytes)
        .map_err(|_| String::from("process signal failed"))?;
    Ok(bytes)
}

fn owner_uid(status: &[u8]) -> Option<u32> {
    status_uid(&String::from_utf8_lossy(status))
}

fn is_myxstream(executable: &Path, cmdline: &[u8]) -> bool {
    let executable = executable.to_string_lossy().to_ascii_lowercase();
    executable.contains("myxstream")
        || cmdline.split(|byte| *byte == 0).any(|argument| {
            String::from_utf8_lossy(argument)
                .to_ascii_lowercase()
                .contains("myxstream")
        })
}

#[cfg(test)]
mod tests;
