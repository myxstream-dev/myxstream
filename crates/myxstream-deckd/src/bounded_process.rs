//! Bounded subprocess output collection for deckd-owned tools.

use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt as _};
use tokio::process::{Child, Command};

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Error {
    Spawn,
    Read,
    Timeout,
    OutputLimit,
}

#[derive(Debug)]
pub(crate) struct Output {
    pub(crate) status: ExitStatus,
    pub(crate) stdout: Vec<u8>,
}

pub(crate) async fn run(
    command: &mut Command,
    timeout: Duration,
    stdout_limit: usize,
    stderr_limit: Option<usize>,
) -> Result<Output, Error> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(if stderr_limit.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|_| Error::Spawn)?;
    let stdout = child.stdout.take().ok_or(Error::Spawn)?;
    let stderr = child.stderr.take();
    let execution = async {
        let wait = async { child.wait().await.map_err(|_| Error::Read) };
        let read_stdout = read(stdout, stdout_limit);
        let read_stderr = async {
            match (stderr, stderr_limit) {
                (Some(stderr), Some(limit)) => read(stderr, limit).await,
                _ => Ok(Vec::new()),
            }
        };
        let (status, stdout, _stderr) = tokio::try_join!(wait, read_stdout, read_stderr)?;
        Ok(Output { status, stdout })
    };
    match tokio::time::timeout(timeout, execution).await {
        Ok(Ok(output)) => Ok(output),
        Ok(Err(error)) => {
            kill_and_reap(&mut child).await;
            Err(error)
        }
        Err(_) => {
            kill_and_reap(&mut child).await;
            Err(Error::Timeout)
        }
    }
}

async fn read(reader: impl AsyncRead + Unpin, limit: usize) -> Result<Vec<u8>, Error> {
    let read_limit = limit.checked_add(1).ok_or(Error::OutputLimit)?;
    let mut bytes = Vec::with_capacity(read_limit.min(8 * 1024));
    reader
        .take(u64::try_from(read_limit).map_err(|_| Error::OutputLimit)?)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| Error::Read)?;
    if bytes.len() > limit {
        return Err(Error::OutputLimit);
    }
    Ok(bytes)
}

async fn kill_and_reap(child: &mut Child) {
    if child.try_wait().ok().flatten().is_none() {
        let _killed = child.start_kill();
    }
    let _reaped = child.wait().await;
}

#[cfg(test)]
mod tests;
