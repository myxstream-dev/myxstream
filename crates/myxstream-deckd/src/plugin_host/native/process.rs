//! A direct child and the process group whose identity it pins.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rustix::io::Errno;
use rustix::process::{
    Pid, Signal, WaitId, WaitIdOptions, kill_process_group, test_kill_process_group, waitid,
};
use serde::{Deserialize, Serialize};
use tokio::process::Child;
use tokio::signal::unix::{Signal as ChildSignal, SignalKind, signal};
use tokio::task::spawn_blocking;
use tokio::time::{sleep, timeout};

pub(super) const SOCKET_GRACE: Duration = Duration::from_secs(1);
pub(super) const TERM_GRACE: Duration = Duration::from_secs(2);
pub(super) const REAP_GRACE: Duration = Duration::from_secs(1);
pub(super) const GROUP_POLL: Duration = Duration::from_millis(25);
pub(super) const MAX_RECORD_BYTES: u64 = 512;

pub(super) struct Group {
    child: Child,
    id: Pid,
    pinned: bool,
    child_signals: ChildSignal,
}

impl Group {
    pub(super) fn new(child: Child, child_signals: ChildSignal) -> io::Result<Self> {
        let id = child
            .id()
            .and_then(|pid| i32::try_from(pid).ok().and_then(Pid::from_raw))
            .ok_or_else(|| io::Error::other("plugin child has no process id"))?;
        Ok(Self {
            child,
            id,
            pinned: true,
            child_signals,
        })
    }

    pub(super) async fn exited(&mut self) -> io::Result<()> {
        loop {
            match waitid(
                WaitId::Pid(self.id),
                WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
            ) {
                Ok(Some(_)) => return Ok(()),
                Ok(None) => {
                    if self.child_signals.recv().await.is_none() {
                        return Err(io::Error::other("plugin exit notifications closed"));
                    }
                }
                Err(Errno::INTR) => {}
                Err(Errno::CHILD) => {
                    self.pinned = false;
                    return Err(Errno::CHILD.into());
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    pub(super) fn watch_exits() -> io::Result<ChildSignal> {
        signal(SignalKind::child())
    }

    pub(super) const fn id(&self) -> Pid {
        self.id
    }

    pub(super) async fn write_record(&self, root: PathBuf, path: PathBuf) -> io::Result<()> {
        let id = self.id.as_raw_pid();
        spawn_blocking(move || {
            let stat = fs::read(format!("/proc/{id}/stat"))?;
            let stat = stat_fields(&stat)
                .and_then(|mut fields| fields.nth(19))
                .and_then(parse_number::<u64>)
                .ok_or_else(|| io::Error::other("plugin process start time is unavailable"))?;
            let record = Record {
                pid: id,
                pgid: id,
                start_time_ticks: stat,
            };
            let bytes = serde_json::to_vec(&record)?;
            myxstream_store::atomic::publish_recovery_copy(&root, &path, &bytes, MAX_RECORD_BYTES)
                .map_err(io::Error::other)
        })
        .await?
    }

    pub(super) async fn stop(&mut self) -> io::Result<()> {
        if !self.wait_group(SOCKET_GRACE).await? {
            self.signal(Signal::TERM)?;
            if !self.wait_group(TERM_GRACE).await? {
                self.signal(Signal::KILL)?;
            }
        }

        // This is the first reaping operation. There can be no group
        // signal after this point, even if a subsequent check fails.
        let reaped = timeout(REAP_GRACE, self.child.wait()).await?;
        self.pinned = false;
        reaped?;

        timeout(REAP_GRACE, async {
            while !group_gone(self.id)? {
                sleep(GROUP_POLL).await;
            }
            Ok(())
        })
        .await?
    }

    async fn wait_group(&mut self, grace: Duration) -> io::Result<bool> {
        let id = self.id.as_raw_pid();
        let complete = async {
            self.exited().await?;
            while spawn_blocking(move || group_has_live_descendants(id)).await?? {
                sleep(GROUP_POLL).await;
            }
            Ok(true)
        };
        timeout(grace, complete).await.unwrap_or(Ok(false))
    }

    fn signal(&self, signal: Signal) -> io::Result<()> {
        match kill_process_group(self.id, signal) {
            Ok(()) | Err(Errno::SRCH) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

pub(super) fn group_gone(group: Pid) -> io::Result<bool> {
    match test_kill_process_group(group) {
        Err(Errno::SRCH) => Ok(true),
        Err(error) => Err(error.into()),
        Ok(()) => Ok(false),
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        if self.pinned {
            // The unreaped leader still pins this exact group on cancellation.
            let _ = self.signal(Signal::KILL);
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Record {
    pub(super) pid: i32,
    pub(super) pgid: i32,
    pub(super) start_time_ticks: u64,
}

// /proc stat includes a parenthesised comm with arbitrary bytes, including
// spaces and ')'. The last ')' ends comm. Field 3 is the first field here.
pub(super) fn stat_fields(stat: &[u8]) -> Option<impl Iterator<Item = &[u8]>> {
    let fields = stat.rsplit(|byte| *byte == b')').next()?;
    Some(
        fields
            .split(u8::is_ascii_whitespace)
            .filter(|field| !field.is_empty()),
    )
}

pub(super) fn parse_number<T: std::str::FromStr>(bytes: &[u8]) -> Option<T> {
    std::str::from_utf8(bytes).ok()?.parse().ok()
}

fn group_has_live_descendants(group: i32) -> io::Result<bool> {
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|name| name.parse::<i32>().ok()) else {
            continue;
        };
        if id == group {
            continue;
        }
        let stat = match fs::read(entry.path().join("stat")) {
            Ok(stat) => stat,
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::NotFound | ErrorKind::PermissionDenied
                ) || error.raw_os_error() == Some(Errno::SRCH.raw_os_error()) =>
            {
                continue;
            }
            Err(error) => return Err(error),
        };
        let Some(mut fields) = stat_fields(&stat) else {
            continue;
        };
        let dead = matches!(fields.next(), Some(b"Z" | b"X"));
        if !dead && fields.nth(1).and_then(parse_number::<i32>) == Some(group) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) async fn finish_record(
    stopped: io::Result<()>,
    path: Option<PathBuf>,
) -> io::Result<()> {
    stopped?;
    if let Some(path) = path {
        spawn_blocking(move || fs::remove_file(path)).await??;
    }
    Ok(())
}

pub(super) fn kernel_release() -> io::Result<String> {
    Ok(fs::read_to_string(Path::new("/proc/sys/kernel/osrelease"))?
        .trim()
        .to_owned())
}
