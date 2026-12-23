//! The orphan reaper.
//!
//! Three parts:
//! - a `/proc` source ([`ProcSource`]) that lists pids and reads one pid's
//!   NUL-split `cmdline` and owner uid;
//! - the pure matcher [`managed_label`];
//! - a signaller ([`Signaller`]); before each signal the reaper re-reads the
//!   process through the same source (the pid-reuse re-check).
//!
//! The reaper uses only the pair it was given ([`ProcessSeams`]). Only
//! audiod's product `main` constructs the system pair
//! ([`ProcessSeams::system`]); every test passes an in-memory, scoped or
//! refusing pair.

use std::collections::BTreeSet;
use std::fmt;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use myxstream_mixer::Error;

/// Orphans get this long to honour SIGTERM.
const ORPHAN_TERMINATE_POLLS: u32 = 30;
/// The poll interval while waiting for orphans to exit.
const ORPHAN_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// The process table, as the reaper sees it.
pub trait ProcSource: Send + Sync + fmt::Debug {
    /// Every pid in the table.
    ///
    /// # Errors
    /// A failed scan; the reaper then reaps nothing.
    fn pids(&self) -> io::Result<Vec<u32>>;
    /// The raw NUL-separated `cmdline`, or `None` when it cannot be read
    /// (the process exited).
    fn cmdline(&self, pid: u32) -> Option<Vec<u8>>;
    /// The uid owning the process, or `None` when it cannot be read.
    fn owner_uid(&self, pid: u32) -> Option<u32>;
}

/// The two signals the reaper sends.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OrphanSignal {
    /// `SIGTERM`.
    Term,
    /// `SIGKILL`.
    Kill,
}

/// Sends a signal to one verified orphan.
pub trait Signaller: Send + Sync + fmt::Debug {
    /// Pin the process now numbered `pid` (the system signaller opens a
    /// pidfd), then call `still_ours`, and signal the pinned process only if
    /// it returns `true`. This closes the window between the re-check and
    /// the signal. A process that is gone, or no longer ours, is not an
    /// error.
    ///
    /// # Errors
    /// The process could not be pinned or signalled.
    fn signal(
        &self,
        pid: u32,
        signal: OrphanSignal,
        still_ours: &dyn Fn() -> bool,
    ) -> io::Result<()>;
}

/// Answers the precondition: does a *different* live process hold
/// the audiod instance lock? It must fail closed (`true` when unsure).
pub type LockProbe = dyn Fn() -> bool + Send + Sync;

/// The `/proc` source, the signaller and the facts the reaper checks them
/// against. Injected into the supervisor; never constructed by it.
pub struct ProcessSeams {
    source: Box<dyn ProcSource>,
    signaller: Box<dyn Signaller>,
    own_pid: u32,
    own_uid: u32,
    foreign_lock_holder: Box<LockProbe>,
}

impl fmt::Debug for ProcessSeams {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProcessSeams")
            .field("source", &self.source)
            .field("signaller", &self.signaller)
            .field("own_pid", &self.own_pid)
            .field("own_uid", &self.own_uid)
            .finish_non_exhaustive()
    }
}

impl ProcessSeams {
    /// A pair over the given source and signaller, for a daemon whose pid
    /// is `daemon` running as `uid`.
    #[must_use]
    pub fn new(
        source: Box<dyn ProcSource>,
        signaller: Box<dyn Signaller>,
        daemon: u32,
        uid: u32,
        foreign_lock_holder: Box<LockProbe>,
    ) -> Self {
        Self {
            source,
            signaller,
            own_pid: daemon,
            own_uid: uid,
            foreign_lock_holder,
        }
    }

    /// Whether `pid` is still one of ours to reap: a predicate match owned by
    /// this uid (the re-check before every signal).
    fn still_managed(&self, pid: u32) -> bool {
        self.source
            .cmdline(pid)
            .is_some_and(|cmdline| managed_label(&cmdline).is_some())
            && self.source.owner_uid(pid) == Some(self.own_uid)
    }

    /// Predicate matches of this uid that are neither this
    /// daemon nor one of its own children.
    fn orphans(&self, owned: &BTreeSet<u32>) -> io::Result<Vec<Orphan>> {
        let mut found = Vec::new();
        for pid in self.source.pids()? {
            if pid == self.own_pid || owned.contains(&pid) {
                continue;
            }
            let Some(label) = self
                .source
                .cmdline(pid)
                .and_then(|cmdline| managed_label(&cmdline))
            else {
                continue;
            };
            if self.source.owner_uid(pid) != Some(self.own_uid) {
                continue;
            }
            found.push(Orphan { pid, label });
        }
        Ok(found)
    }

    /// Signal `orphan` only if, once pinned, it is still one of ours.
    fn signal(&self, orphan: &Orphan, signal: OrphanSignal) {
        let still_ours = || self.still_managed(orphan.pid);
        if let Err(error) = self.signaller.signal(orphan.pid, signal, &still_ours) {
            tracing::error!(pid = orphan.pid, label = %orphan.label, ?signal, %error, "could not signal an orphan");
        }
    }
}

/// One orphaned managed process.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Orphan {
    pid: u32,
    label: String,
}

/// The matcher: the label of a process this product starts, or `None`.
/// `basename(argv[0])` is `pipewire` with a `-c` immediately followed by a
/// value starting `myxstream-`, or `pw-loopback` with a `--name` immediately
/// followed by a value starting `myxstream_`. Nothing else ever matches.
pub(crate) fn managed_label(cmdline: &[u8]) -> Option<String> {
    let argv: Vec<&[u8]> = cmdline
        .split(|byte| *byte == 0)
        .filter(|argument| !argument.is_empty())
        .collect();
    let program = argv.first()?;
    let basename = program.rsplit(|byte| *byte == b'/').next()?;
    let (flag, prefix): (&[u8], &[u8]) = match basename {
        b"pipewire" => (b"-c", b"myxstream-"),
        b"pw-loopback" => (b"--name", b"myxstream_"),
        _ => return None,
    };
    argv.windows(2).find_map(|pair| match pair {
        [candidate, value] if *candidate == flag && value.starts_with(prefix) => {
            Some(String::from_utf8_lossy(value).into_owned())
        }
        _ => None,
    })
}

/// The reaper (startup only). `owned` are the pids of this supervisor's
/// own children. Refuses when another process holds the instance lock; a
/// failed scan reaps nothing and is not an error. Returns how many orphans
/// are gone.
pub(crate) async fn reap(seams: &Arc<ProcessSeams>, owned: BTreeSet<u32>) -> Result<usize, Error> {
    if (seams.foreign_lock_holder)() {
        return Err(Error::Backend(String::from(
            "refusing to reap: another myxstream-audiod holds the instance lock and owns the managed nodes",
        )));
    }
    // clone: the blocking scan owns its handle to the seams.
    let scanner = Arc::clone(seams);
    let scan = tokio::task::spawn_blocking(move || scanner.orphans(&owned)).await;
    let orphans = match scan {
        Ok(Ok(orphans)) => orphans,
        Ok(Err(error)) => {
            tracing::error!(%error, "orphan scan failed; continuing without reaping");
            return Ok(0);
        }
        Err(error) => {
            tracing::error!(%error, "orphan scan did not finish; continuing without reaping");
            return Ok(0);
        }
    };
    if orphans.is_empty() {
        return Ok(0);
    }
    let labels: Vec<&str> = orphans.iter().map(|orphan| orphan.label.as_str()).collect();
    tracing::warn!(count = orphans.len(), labels = ?labels, "found orphaned client processes from a previous run");
    for orphan in &orphans {
        seams.signal(orphan, OrphanSignal::Term);
    }
    for _ in 0..ORPHAN_TERMINATE_POLLS {
        if !orphans.iter().any(|orphan| seams.still_managed(orphan.pid)) {
            break;
        }
        tokio::time::sleep(ORPHAN_POLL_INTERVAL).await;
    }
    for orphan in &orphans {
        if seams.still_managed(orphan.pid) {
            tracing::warn!(pid = orphan.pid, label = %orphan.label, "orphan ignored SIGTERM; sending SIGKILL");
            seams.signal(orphan, OrphanSignal::Kill);
        }
    }
    let reaped = orphans
        .iter()
        .filter(|orphan| !seams.still_managed(orphan.pid))
        .count();
    tracing::info!(
        reaped,
        found = orphans.len(),
        "reaped orphaned client processes"
    );
    Ok(reaped)
}

/// A single process id: refuses 0 and 1 (a process group or init) and values
/// outside `pid_t`.
fn target(pid: u32) -> io::Result<rustix::process::Pid> {
    i32::try_from(pid)
        .ok()
        .filter(|raw| *raw > 1)
        .and_then(rustix::process::Pid::from_raw)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "refusing to signal this pid"))
}

fn raw_signal(signal: OrphanSignal) -> rustix::process::Signal {
    match signal {
        OrphanSignal::Term => rustix::process::Signal::TERM,
        OrphanSignal::Kill => rustix::process::Signal::KILL,
    }
}

/// Send `signal` to the supervisor's own un-waited child `pid` (its pid
/// cannot have been reused). A vanished process is not an
/// error.
pub(super) fn send_to_own_child(pid: u32, signal: OrphanSignal) -> io::Result<()> {
    match rustix::process::kill_process(target(pid)?, raw_signal(signal)) {
        Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Pin `pid` with a pidfd, re-check it with `still_ours`, then signal the
/// pinned process. If the pid was reused before the pidfd was opened, the
/// re-check sees the new process; if afterwards, the signal reaches only the
/// (exited) pinned process. A vanished process is not an error.
pub(super) fn signal_pinned(
    pid: u32,
    signal: OrphanSignal,
    still_ours: &dyn Fn() -> bool,
) -> io::Result<()> {
    let pidfd =
        match rustix::process::pidfd_open(target(pid)?, rustix::process::PidfdFlags::empty()) {
            Ok(pidfd) => pidfd,
            Err(rustix::io::Errno::SRCH) => return Ok(()),
            Err(error) => return Err(error.into()),
        };
    if !still_ours() {
        return Ok(());
    }
    match rustix::process::pidfd_send_signal(&pidfd, raw_signal(signal)) {
        Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

mod system;

#[cfg(test)]
mod tests;
