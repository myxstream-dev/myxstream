//! `myxstream-inspector`: the floating Property Inspector window
//! and its end of the GUI's private helper channel.
//!
//! The GUI starts one helper per page with its private socket on fd 0.
//! The page connects directly to the installed-plugin endpoint.
//!
//! Threads: `main` is the one current-thread tokio runtime
//! and runs only the channel I/O ([`channel`]); the named `inspector-gtk`
//! thread runs the tao/GTK event loop and owns every GTK and `WebKit` object
//! ([`ui`]).

mod channel;
mod chrome;
mod limits;
mod menu;
mod protocol;
mod root;
mod shim;
mod state;
mod theme;
mod ui;

use std::ffi::OsStr;
use std::io;
use std::os::fd::AsFd as _;
use std::process::ExitCode;

use anyhow::Context as _;
use myxstream_ipc::client::{Peer, PeerOptions};
use myxstream_ipc::dto::inspector_channel::is_gui_request;
use rustix::fs::FileType;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, watch};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::prelude::*;

use crate::channel::{Outcome, UiLink};
use crate::ui::UiConfig;

/// How long the channel loop waits for the window thread to end after
/// `Quit`. A thread still running then dies with the
/// process.
const WINDOW_EXIT_TIMEOUT: Duration = Duration::from_secs(5);

/// Environment variables that load code into the process, GTK or `WebKit`
/// (or swap `WebKit`'s helper executables), open the `WebKit` inspector, or
/// switch the web-process sandbox off. The helper refuses to start with any
/// of them set; the GUI's launcher clears the environment to an allowlist.
const REFUSED_EXACT: [&str; 7] = [
    "GTK_MODULES",
    "GIO_EXTRA_MODULES",
    "GTK_PATH",
    "GDK_PIXBUF_MODULE_FILE",
    "LD_PRELOAD",
    "WEBKIT_EXEC_PATH",
    "WEBKIT_INJECTED_BUNDLE_PATH",
];
/// Refused variable-name prefixes (see [`REFUSED_EXACT`]).
const REFUSED_PREFIXES: [&str; 2] = ["WEBKIT_INSPECTOR_", "WEBKIT_DISABLE_SANDBOX_"];

/// The refused variables among `names`, sorted.
fn refused_variables<'a>(names: impl IntoIterator<Item = &'a OsStr>) -> Vec<String> {
    let mut refused: Vec<String> = names
        .into_iter()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| {
            REFUSED_EXACT.contains(&name.as_str())
                || REFUSED_PREFIXES
                    .iter()
                    .any(|prefix| name.starts_with(prefix))
        })
        .collect();
    refused.sort();
    refused
}

fn main() -> ExitCode {
    myxstream_core::panic::install_abort_hook();
    #[expect(
        clippy::expect_used,
        reason = "keeps #[tokio::main]'s runtime-build panic, which the panic hook turns into an abort"
    )]
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("Failed building the Runtime");
    runtime.block_on(async_main())
}

async fn async_main() -> ExitCode {
    init_logging();
    match run_logged(run()).await {
        Ok(outcome) => match outcome {
            Outcome::Closed => ExitCode::SUCCESS,
            Outcome::Failed => ExitCode::FAILURE,
        },
        Err(error) => {
            tracing::error!(error = %format!("{error:#}"), "myxstream-inspector failed");
            ExitCode::FAILURE
        }
    }
}

async fn run_logged(run: impl Future<Output = anyhow::Result<Outcome>>) -> anyhow::Result<Outcome> {
    tracing::info!("myxstream-inspector starting");
    let result = run.await;
    if matches!(result, Ok(Outcome::Closed)) {
        tracing::info!("myxstream-inspector exiting");
    }
    result
}

async fn run() -> anyhow::Result<Outcome> {
    // S3: before anything touches GTK or WebKit.
    let names: Vec<std::ffi::OsString> = std::env::vars_os().map(|(name, _)| name).collect();
    let refused = refused_variables(names.iter().map(std::ffi::OsString::as_os_str));
    if !refused.is_empty() {
        tracing::error!(
            ?refused,
            "refusing to start with these environment variables set"
        );
        return Ok(Outcome::Failed);
    }
    let stream = take_channel().context("fd 0 is not the helper channel")?;
    let stream = tokio::net::UnixStream::from_std(stream)
        .context("cannot register the helper channel with the runtime")?;
    let roots = myxstream_store::roots::Roots::from_env()
        .context("cannot resolve the myXstream data directory")?;
    let packages = roots.data_dir().join("plugins");

    let (started, started_rx) = oneshot::channel();
    let (notices_tx, notices) = mpsc::unbounded_channel();
    let (urls_tx, urls) = mpsc::channel(32);
    let (blocked_tx, blocked) = watch::channel(0);
    let (height_tx, height) = watch::channel(None);
    let config = UiConfig {
        packages,
        started,
        notices: notices_tx,
        urls: urls_tx,
        blocked: blocked_tx,
        height: height_tx,
    };
    let thread = std::thread::Builder::new()
        .name("inspector-gtk".to_owned())
        .spawn(move || ui::run(config))
        .context("cannot start the window thread")?;
    let (peer, events) = Peer::spawn(stream, PeerOptions::inspector_helper(), is_gui_request);
    // `None` when GTK did not start; the loop then reports the failure.
    let sink = started_rx.await.ok();
    let mut link = UiLink {
        sink,
        notices,
        urls,
        blocked,
        height,
    };
    let outcome = channel::serve(peer, events, &mut link).await;
    finish_window(thread).await;
    Ok(outcome)
}

/// The notice sender can drop while GTK is still tearing down.
async fn finish_window(thread: std::thread::JoinHandle<()>) {
    let ended = tokio::time::timeout(WINDOW_EXIT_TIMEOUT, async {
        while !thread.is_finished() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    if ended.is_err() {
        tracing::warn!("the window thread did not end in time");
    } else if thread.join().is_err() {
        tracing::error!("the window thread panicked");
    }
}

/// Takes fd 0 as the helper channel: it must be a socket. The
/// channel is duplicated (close-on-exec) and fd 0 is pointed at
/// `/dev/null`, so `WebKit`'s child processes never hold the GUI's socket
/// and the GUI sees EOF as soon as this process exits.
fn take_channel() -> io::Result<std::os::unix::net::UnixStream> {
    let stdin = io::stdin();
    let stat = rustix::fs::fstat(stdin.as_fd())?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::Socket {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "standard input is not a socket",
        ));
    }
    let channel = stdin.as_fd().try_clone_to_owned()?;
    let null = std::fs::File::open("/dev/null")?;
    rustix::stdio::dup2_stdin(&null)?;
    let stream = std::os::unix::net::UnixStream::from(channel);
    stream.set_nonblocking(true)?;
    Ok(stream)
}

/// Logs to journald when `JOURNAL_STREAM` names our stderr,
/// otherwise plain text on stderr; `RUST_LOG`, default `info`.
fn init_logging() {
    let filter = || EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    if journal_stream_matches_stderr(std::env::var_os("JOURNAL_STREAM").as_deref())
        && let Ok(journal) = tracing_journald::layer()
    {
        let _installed = tracing_subscriber::registry()
            .with(filter())
            .with(journal)
            .try_init();
        return;
    }
    let _installed = tracing_subscriber::fmt()
        .with_writer(myxstream_ipc::logging::non_fatal_stderr)
        .with_ansi(false)
        .with_env_filter(filter())
        .try_init();
}

fn journal_stream_matches_stderr(value: Option<&OsStr>) -> bool {
    let Some((device, inode)) = value.and_then(OsStr::to_str).and_then(|value| {
        let (device, inode) = value.split_once(':')?;
        Some((device.parse::<u64>().ok()?, inode.parse::<u64>().ok()?))
    }) else {
        return false;
    };
    rustix::fs::fstat(io::stderr()).is_ok_and(|stat| stat.st_dev == device && stat.st_ino == inode)
}

#[cfg(test)]
mod tests;
