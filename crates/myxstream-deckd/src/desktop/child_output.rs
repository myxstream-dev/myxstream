//! Bounded collection of subprocess pipes and exit status.

use super::{Arc, Child, Duration, JoinHandle, Mutex, mpsc};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A child result collected without waiting indefinitely for descendants
/// which inherited its output pipes. Stderr is drained under the same bound
/// as stdout but not kept: no caller reads it.
pub(crate) struct BoundedChildOutput {
    pub(crate) status: std::process::ExitStatus,
    pub(crate) stdout: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ChildOutputError {
    Input,
    Wait,
    Timeout,
    TooMuchOutput,
}

async fn read_child_pipe(
    mut pipe: impl tokio::io::AsyncRead + Unpin,
    bytes: Arc<Mutex<Vec<u8>>>,
    maximum: usize,
) -> Result<(), ChildOutputError> {
    let mut chunk = [0_u8; 8 * 1024];
    loop {
        let count = match pipe.read(&mut chunk).await {
            Ok(0) => return Ok(()),
            Ok(count) => count,
            Err(_) => return Err(ChildOutputError::Wait),
        };
        let mut output = bytes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if output.len().saturating_add(count) > maximum {
            return Err(ChildOutputError::TooMuchOutput);
        }
        let read = chunk.get(..count).ok_or(ChildOutputError::Wait)?;
        output.extend_from_slice(read);
    }
}

#[derive(Clone, Copy, Debug)]
enum ChildIoEvent {
    Stdout(Result<(), ChildOutputError>),
    Stderr(Result<(), ChildOutputError>),
    Stdin(Result<(), ChildOutputError>),
}

/// Which of the three concurrent pipe tasks have reported their end.
#[derive(Debug)]
struct PipesDone {
    stdout: bool,
    stderr: bool,
    stdin: bool,
}

impl PipesDone {
    /// Marks the reporting pipe done and passes on its result.
    fn record(&mut self, event: ChildIoEvent) -> Result<(), ChildOutputError> {
        let (done, result) = match event {
            ChildIoEvent::Stdout(result) => (&mut self.stdout, result),
            ChildIoEvent::Stderr(result) => (&mut self.stderr, result),
            ChildIoEvent::Stdin(result) => (&mut self.stdin, result),
        };
        *done = true;
        result
    }

    const fn all(&self) -> bool {
        self.stdout && self.stderr && self.stdin
    }
}

/// Owns the pipe tasks and aborts every one of them however the wait ends
/// (no task outlives its owner).
struct PipeTasks(Vec<JoinHandle<()>>);

impl Drop for PipeTasks {
    fn drop(&mut self) {
        for task in &self.0 {
            task.abort();
        }
    }
}

/// Wait for the direct child, draining bounded output concurrently. Once the
/// child exits, an inherited pipe held by a grandchild gets only a short
/// grace period and can never extend the command timeout.
pub(crate) async fn wait_child_with_bounded_output(
    child: &mut Child,
    input: Option<Vec<u8>>,
    command_timeout: Duration,
    maximum: usize,
) -> Result<BoundedChildOutput, ChildOutputError> {
    const PIPE_GRACE: Duration = Duration::from_millis(100);
    let stdout = child.stdout.take().ok_or(ChildOutputError::Wait)?;
    let stderr = child.stderr.take().ok_or(ChildOutputError::Wait)?;
    let stdout_bytes = Arc::new(Mutex::new(Vec::new()));
    let stderr_bytes = Arc::new(Mutex::new(Vec::new()));
    let (events_tx, mut events) = mpsc::channel(3);
    let mut tasks = PipeTasks(Vec::with_capacity(3));
    let stdout_events = events_tx.clone(); // clone: each concurrent I/O task reports one terminal event.
    let stdout_buffer = Arc::clone(&stdout_bytes); // clone: the collector retains partial direct-child output after a pipe grace timeout.
    tasks.0.push(tokio::spawn(async move {
        let result = read_child_pipe(stdout, stdout_buffer, maximum).await;
        let _ = stdout_events.send(ChildIoEvent::Stdout(result)).await;
    }));
    let stderr_events = events_tx.clone(); // clone: stderr reports independently of stdout and stdin.
    let stderr_buffer = Arc::clone(&stderr_bytes); // clone: the reader task counts stderr against the output bound.
    tasks.0.push(tokio::spawn(async move {
        let result = read_child_pipe(stderr, stderr_buffer, maximum).await;
        let _ = stderr_events.send(ChildIoEvent::Stderr(result)).await;
    }));
    let mut done = PipesDone {
        stdout: false,
        stderr: false,
        stdin: input.is_none(),
    };
    if let Some(bytes) = input {
        let mut stdin = child.stdin.take().ok_or(ChildOutputError::Input)?;
        let stdin_events = events_tx.clone(); // clone: input completion races output and direct-child exit under one deadline.
        tasks.0.push(tokio::spawn(async move {
            let result = stdin
                .write_all(&bytes)
                .await
                .map_err(|_| ChildOutputError::Input);
            let _ = stdin_events.send(ChildIoEvent::Stdin(result)).await;
        }));
    }
    drop(events_tx);

    let deadline = tokio::time::Instant::now() + command_timeout;
    let timeout = tokio::time::sleep_until(deadline);
    tokio::pin!(timeout);
    let mut events_open = true;
    let status = loop {
        tokio::select! {
            biased;
            event = events.recv(), if events_open => {
                let Some(event) = event else {
                    events_open = false;
                    continue;
                };
                if let Err(error) = done.record(event) {
                    let _ = child.kill().await;
                    return Err(error);
                }
            }
            result = child.wait() => match result {
                Ok(status) => break status,
                Err(_) => return Err(ChildOutputError::Wait),
            },
            () = &mut timeout => {
                let _ = child.kill().await;
                return Err(ChildOutputError::Timeout);
            }
        }
    };

    let pipe_deadline = std::cmp::min(deadline, tokio::time::Instant::now() + PIPE_GRACE);
    while !done.all() {
        let Ok(Some(event)) = tokio::time::timeout_at(pipe_deadline, events.recv()).await else {
            break;
        };
        done.record(event)?;
    }
    drop(tasks);
    let stdout = std::mem::take(
        &mut *stdout_bytes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    Ok(BoundedChildOutput { status, stdout })
}
