//! The reaper's system implementation reads `/proc` and signals through pidfds.
//! Only audiod's entry point constructs it.

use std::io;
use std::os::unix::fs::MetadataExt as _;

use super::{LockProbe, OrphanSignal, ProcSource, ProcessSeams, Signaller, signal_pinned};

impl ProcessSeams {
    /// The system pair: the real `/proc` and pidfd signals. **Only
    /// `myxstream-audiod`'s product `main` may call this**, after taking the instance lock.
    /// `foreign_lock_holder` probes that lock (fail closed).
    #[must_use]
    pub fn system(foreign_lock_holder: Box<LockProbe>) -> Self {
        Self::new(
            Box::new(SystemProc),
            Box::new(SystemSignaller),
            std::process::id(),
            rustix::process::getuid().as_raw(),
            foreign_lock_holder,
        )
    }
}

/// The real `/proc`.
#[derive(Debug)]
struct SystemProc;

impl ProcSource for SystemProc {
    fn pids(&self) -> io::Result<Vec<u32>> {
        Ok(std::fs::read_dir("/proc")?
            .filter_map(Result::ok)
            .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
            .collect())
    }

    fn cmdline(&self, pid: u32) -> Option<Vec<u8>> {
        std::fs::read(format!("/proc/{pid}/cmdline")).ok()
    }

    fn owner_uid(&self, pid: u32) -> Option<u32> {
        std::fs::metadata(format!("/proc/{pid}"))
            .ok()
            .map(|metadata| metadata.uid())
    }
}

/// Pidfd signals, re-checked after the process is pinned.
#[derive(Debug)]
struct SystemSignaller;

impl Signaller for SystemSignaller {
    fn signal(
        &self,
        pid: u32,
        signal: OrphanSignal,
        still_ours: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        signal_pinned(pid, signal, still_ours)
    }
}
