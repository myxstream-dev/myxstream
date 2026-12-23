//! Recover verified plugin groups before any installed plugin is launched.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read as _};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use myxstream_core::values::PackageId;
use rustix::fs::{Mode, OFlags, open, openat, readlinkat};
use rustix::io::Errno;
use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
use tokio::task::{JoinSet, spawn_blocking};
use tokio::time::{Instant, sleep};

use super::process::{
    GROUP_POLL, MAX_RECORD_BYTES, REAP_GRACE, Record, SOCKET_GRACE, TERM_GRACE, group_gone,
    parse_number, stat_fields,
};

pub(crate) enum Recovery {
    Discarded,
    Stopped,
    Blocked(Pid),
}

pub(crate) async fn reap(state: PathBuf, installed: PathBuf) -> BTreeMap<PackageId, Recovery> {
    let mut outcomes = BTreeMap::new();
    let entries = match spawn_blocking(move || scan(&state, &installed)).await {
        Ok(Ok(entries)) => entries,
        Ok(Err(error)) => {
            tracing::warn!(%error, "plugin run records could not be scanned");
            return outcomes;
        }
        Err(error) => {
            tracing::warn!(%error, "plugin run record scan did not finish");
            return outcomes;
        }
    };
    let mut pending = JoinSet::new();
    let mut owners = HashMap::new();
    for (id, path, orphan) in entries {
        if let Some(orphan) = orphan {
            let group = orphan.group;
            let task = pending.spawn(async move {
                orphan.stop().await?;
                discard(path).await;
                Ok::<_, io::Error>(())
            });
            owners.insert(task.id(), (id, group));
        } else {
            outcomes.insert(id, Recovery::Discarded);
        }
    }
    while let Some(stopped) = pending.join_next_with_id().await {
        let (task, result) = match stopped {
            Ok((task, result)) => (task, result),
            Err(error) => (error.id(), Err(io::Error::other(error))),
        };
        if let Some((id, group)) = owners.remove(&task) {
            let status = match result {
                Ok(()) => Recovery::Stopped,
                Err(error) => {
                    tracing::warn!(plugin = %id, %error, "orphan plugin group cleanup failed");
                    Recovery::Blocked(group)
                }
            };
            outcomes.insert(id, status);
        }
    }
    outcomes
}

fn scan(state: &Path, installed: &Path) -> io::Result<Vec<(PackageId, PathBuf, Option<Orphan>)>> {
    let runs = state.join("plugin-runs");
    let entries = match fs::symlink_metadata(&runs) {
        Ok(metadata) if metadata.is_dir() => fs::read_dir(runs)?,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
        Ok(_) => return Err(io::Error::other("plugin run directory is not a directory")),
    };
    let installed = installed.canonicalize();
    let mut records = Vec::new();
    for entry in entries {
        let path = match entry {
            Ok(entry) => entry.path(),
            Err(error) => {
                tracing::warn!(%error, "plugin run record entry could not be read");
                continue;
            }
        };
        let Some(id) = path
            .file_name()
            .and_then(|name| name.to_str()?.strip_suffix(".json"))
            .and_then(|id| PackageId::new(id).ok())
        else {
            continue;
        };
        let orphan = (|| {
            let Some(record) = read_record(&path)? else {
                return Ok(None);
            };
            let root = installed.as_ref().map_err(|error| {
                io::Error::new(error.kind(), "installed plugin root could not be resolved")
            })?;
            Orphan::verify(&record, &root.join(format!("{id}.sdPlugin")))
        })();
        let orphan = match orphan {
            Ok(orphan) => orphan,
            Err(error) => {
                tracing::warn!(plugin = %id, %error, "plugin run record could not be verified");
                None
            }
        };
        if orphan.is_none() {
            discard_record(&path);
        }
        records.push((id, path, orphan));
    }
    Ok(records)
}

fn discard_record(path: &Path) {
    let result = match fs::remove_file(path) {
        Err(error) if error.kind() == ErrorKind::IsADirectory => fs::remove_dir(path),
        result => result,
    };
    if let Err(error) = result
        && error.kind() != ErrorKind::NotFound
    {
        tracing::warn!(%error, "plugin run record could not be removed");
    }
}

pub(super) async fn discard(path: PathBuf) {
    let _ = spawn_blocking(move || discard_record(&path)).await;
}

fn read_record(path: &Path) -> io::Result<Option<Record>> {
    let file = match open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(file) => File::from(file),
        Err(Errno::LOOP | Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_RECORD_BYTES {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    file.take(MAX_RECORD_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_RECORD_BYTES {
        return Ok(None);
    }
    Ok(serde_json::from_slice(&bytes).ok())
}

struct Orphan {
    group: Pid,
    known: Vec<Member>,
}

impl Orphan {
    fn verify(record: &Record, folder: &Path) -> io::Result<Option<Self>> {
        if record.pid <= 1 || record.pid != record.pgid {
            return Ok(None);
        }
        let Some(group) = Pid::from_raw(record.pgid) else {
            return Ok(None);
        };
        match folder.canonicalize() {
            Ok(canonical) if canonical == folder => {}
            Ok(_) => return Ok(None),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        }
        let leader = recorded_leader(group, record.start_time_ticks)?;
        if matches!(leader, Leader::Live)
            && let Some(member) = Member::pin(group, group)?
            && member.identity() == Some(record.start_time_ticks)
            && member.in_folder(folder)
        {
            return Ok(Some(Self {
                group,
                known: vec![member],
            }));
        }
        if matches!(leader, Leader::Reused)
            || !matches!(
                recorded_leader(group, record.start_time_ticks)?,
                Leader::Gone
            )
        {
            return Ok(None);
        }
        // An in-folder member can anchor a leaderless group. Check again
        // after enumeration in case the numeric leader id was reused.
        let known = scan_members(group)?;
        let verified = known.iter().any(|member| {
            member.in_folder(folder)
                && member
                    .stat()
                    .is_some_and(|stat| !stat.dead && stat.start >= record.start_time_ticks)
        }) && matches!(
            recorded_leader(group, record.start_time_ticks)?,
            Leader::Gone
        );
        Ok(verified.then_some(Self { group, known }))
    }

    async fn stop(mut self) -> io::Result<()> {
        if !self.wait(SOCKET_GRACE, None).await? {
            self = spawn_blocking(move || self.update(Some(Signal::TERM))).await??;
            if !self.wait(TERM_GRACE, None).await? {
                // Include forks made after SIGTERM. A new member remains eligible
                // only while an already pinned member anchors this group id.
                self.wait(REAP_GRACE, Some(Signal::KILL)).await?;
            }
        }
        if group_gone(self.group)? {
            Ok(())
        } else {
            Err(io::Error::new(
                ErrorKind::TimedOut,
                "orphan plugin group survived cleanup",
            ))
        }
    }

    async fn wait(&mut self, grace: Duration, signal: Option<Signal>) -> io::Result<bool> {
        let deadline = Instant::now() + grace;
        while !group_gone(self.group)? {
            let group = self.group;
            let known = std::mem::take(&mut self.known);
            let updated = spawn_blocking(move || Self { group, known }.update(signal)).await??;
            self.known = updated.known;
            if Instant::now() >= deadline {
                return group_gone(self.group);
            }
            sleep(GROUP_POLL).await;
        }
        Ok(true)
    }

    fn update(mut self, signal: Option<Signal>) -> io::Result<Self> {
        let Some(anchor) = self.known.iter().find(|member| member.identity().is_some()) else {
            return Ok(self);
        };
        let members = scan_members(self.group)?;
        if anchor.identity().is_some() {
            self.known = members;
        }
        if let Some(signal) = signal {
            for member in &self.known {
                member.signal(signal)?;
            }
        }
        Ok(self)
    }
}

fn scan_members(group: Pid) -> io::Result<Vec<Member>> {
    let mut members = Vec::new();
    for entry in fs::read_dir("/proc")? {
        let name = entry?.file_name();
        let Some(id) = name
            .to_str()
            .and_then(|name| name.parse::<i32>().ok().filter(|pid| *pid > 0))
            .and_then(Pid::from_raw)
        else {
            continue;
        };
        if let Some(member) = Member::pin(id, group)? {
            members.push(member);
        }
    }
    Ok(members)
}

enum Leader {
    Live,
    Gone,
    Reused,
}

fn recorded_leader(group: Pid, recorded_ticks: u64) -> io::Result<Leader> {
    let Some(proc) = proc_dir(group)? else {
        return Ok(Leader::Gone);
    };
    Ok(match process_stat(&proc)? {
        Some(stat) if stat.group != group.as_raw_pid() || stat.start != recorded_ticks => {
            Leader::Reused
        }
        Some(stat) if !stat.dead => Leader::Live,
        _ => Leader::Gone,
    })
}

fn proc_dir(pid: Pid) -> io::Result<Option<OwnedFd>> {
    match open(
        format!("/proc/{pid}"),
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(proc) => Ok(Some(proc)),
        Err(Errno::NOENT | Errno::SRCH) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

struct Member {
    proc: OwnedFd,
    pidfd: OwnedFd,
    group: Pid,
}

impl Member {
    fn pin(pid: Pid, group: Pid) -> io::Result<Option<Self>> {
        let proc = match proc_dir(pid) {
            Ok(Some(proc)) => proc,
            Ok(None) => return Ok(None),
            Err(error) if error.kind() == ErrorKind::PermissionDenied => return Ok(None),
            Err(error) => return Err(error),
        };
        let Some(start) = process_stat(&proc)
            .ok()
            .flatten()
            .filter(|stat| stat.group == group.as_raw_pid())
            .map(|stat| stat.start)
        else {
            return Ok(None);
        };
        let pidfd = match pidfd_open(pid, PidfdFlags::empty()) {
            Ok(pidfd) => pidfd,
            Err(Errno::SRCH) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let member = Self { proc, pidfd, group };
        Ok((member.identity() == Some(start)).then_some(member))
    }

    fn identity(&self) -> Option<u64> {
        self.stat().map(|stat| stat.start)
    }

    fn stat(&self) -> Option<ProcStat> {
        process_stat(&self.proc)
            .ok()
            .flatten()
            .filter(|stat| stat.group == self.group.as_raw_pid())
    }

    fn in_folder(&self, folder: &Path) -> bool {
        ["exe", "cwd"].into_iter().any(|name| {
            readlinkat(&self.proc, name, Vec::new()).is_ok_and(|target| {
                Path::new(std::ffi::OsStr::from_bytes(target.as_bytes())).starts_with(folder)
            })
        })
    }

    fn signal(&self, signal: Signal) -> io::Result<()> {
        if self.identity().is_none() {
            return Ok(());
        }
        match pidfd_send_signal(&self.pidfd, signal) {
            Ok(()) | Err(Errno::SRCH) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

struct ProcStat {
    group: i32,
    start: u64,
    dead: bool,
}

fn process_stat(proc: &OwnedFd) -> io::Result<Option<ProcStat>> {
    let file = match openat(
        proc,
        "stat",
        OFlags::RDONLY | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(file) => file,
        Err(Errno::NOENT | Errno::SRCH) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut stat = Vec::new();
    if let Err(error) = File::from(file).take(4096).read_to_end(&mut stat) {
        return match error.raw_os_error().map(Errno::from_raw_os_error) {
            Some(Errno::NOENT | Errno::SRCH) => Ok(None),
            _ => Err(error),
        };
    }
    parse_stat(&stat)
        .map(Some)
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "invalid plugin process stat"))
}

fn parse_stat(bytes: &[u8]) -> Option<ProcStat> {
    let mut fields = stat_fields(bytes)?;
    let dead = matches!(fields.next()?, b"Z" | b"X");
    let group = fields.nth(1).and_then(parse_number)?;
    let start = fields.nth(16).and_then(parse_number)?;
    Some(ProcStat { group, start, dead })
}

#[cfg(test)]
mod tests;
