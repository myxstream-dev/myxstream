//! `myxstream-gui`: the Audio Desk and Control Desk window.
//!
//! Startup: configure logging; resolve the roots; load the
//! presentation preferences; read and apply the theme before the window
//! paints; then hand the root model to iced. The daemon links, models and
//! shell projections are the library (`myxstream_gui::{links, model, vm}`).
//! iced's executor is the tokio runtime: this
//! binary creates none. Exit status 0 is an orderly quit or a window close;
//! 1 means the window or renderer could not be created.

use std::ffi::OsStr;
use std::io::{self, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use myxstream_gui::app::{self, App, Boot, Clock};
use myxstream_gui::links::{Links, SocketLinks};
use myxstream_gui::platform::Platform;
use myxstream_gui::platform::prefs::Prefs;
use myxstream_gui::platform::skin::{LogoWriter, SkinSubscription, packaged_logo};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

fn main() -> ExitCode {
    myxstream_core::panic::install_abort_hook();
    init_logging();
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    if !arguments.is_empty() {
        if let [mode, device] = arguments.as_slice()
            && mode == OsStr::new("--virtual-deck")
        {
            let Some(device) = device.to_str() else {
                tracing::error!("virtual deck device id is not UTF-8");
                return ExitCode::from(2);
            };
            let device = match myxstream_ipc::dto::deck::common::DeviceId::parse(device) {
                Ok(device) => device,
                Err(error) => {
                    tracing::error!(%error, "invalid virtual deck device id");
                    return ExitCode::from(2);
                }
            };
            tracing::info!(%device, "myXstream virtual deck starting");
            let platform = Platform::system();
            return match myxstream_gui::vdeck::run(device, &platform) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    print_virtual_deck_error(error.message());
                    ExitCode::from(error.exit_code())
                }
            };
        }
        tracing::error!("usage: myxstream-gui [--virtual-deck DEVICE_ID]");
        return ExitCode::from(2);
    }
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        "myXstream GUI starting"
    );

    let roots = match myxstream_store::roots::Roots::from_env() {
        Ok(roots) => Some(Arc::new(roots.resolved().clone())), // clone: the app shares one immutable copy.
        Err(error) => {
            tracing::warn!(%error, "no home directory: preferences and the workspace hand-off are off");
            None
        }
    };
    let prefs = roots.as_deref().map_or_else(Prefs::default, Prefs::load);
    let platform = Platform::system();

    // The first theme read happens before the window paints.
    let (skin, tokens, logo) = match roots.as_deref() {
        Some(roots) => {
            let (follow, tokens, logo) = SkinSubscription::first_read(
                Arc::clone(&platform.skin), // clone: the subscription keeps its own handle.
                LogoWriter::new(roots.theme_logo_path()),
            );
            (Some(follow), tokens, logo)
        }
        None => (
            None,
            Arc::new(platform.skin.read().mapping.gui),
            packaged_logo(),
        ),
    };

    let boot = Boot {
        platform,
        links: links(roots.as_deref()),
        roots,
        prefs,
        tokens,
        logo,
        skin,
        clock: Clock::System,
        #[cfg(feature = "instrument")]
        instrument: myxstream_gui::instrument::Instrument::from_env(),
    };
    // `BootFn` is `Fn`; iced calls it once, and the boot data moves in then.
    let boot = std::cell::Cell::new(Some(boot));
    let application = iced::application(
        move || match boot.take() {
            Some(boot) => App::new(boot),
            None => (headless_app(), iced::Task::none()),
        },
        App::update,
        App::view,
    )
    .title(App::title)
    .theme(App::theme);
    let result = myxstream_widgets::theme::with_application_style(application, App::style)
        .subscription(App::subscription)
        .window(app::window_settings())
        .run();
    match result {
        Ok(()) => {
            tracing::info!("myXstream GUI stopped");
            ExitCode::SUCCESS
        }
        Err(error) => {
            tracing::error!(%error, "the window or renderer could not be created");
            ExitCode::from(1)
        }
    }
}

fn print_virtual_deck_error(error: &str) {
    let _written = writeln!(io::stderr().lock(), "{error}");
}

/// A second boot of the same process (iced boots once; kept total).
fn headless_app() -> App {
    let platform = Platform::system();
    let tokens = Arc::new(platform.skin.read().mapping.gui);
    App::new(Boot {
        platform,
        links: links(None),
        roots: None,
        prefs: Prefs::default(),
        tokens,
        logo: packaged_logo(),
        skin: None,
        clock: Clock::System,
        #[cfg(feature = "instrument")]
        instrument: None,
    })
    .0
}

/// The two daemon links. Without roots (no home directory)
/// there are no socket paths: both links then report their daemon as not
/// running, which is what the user can act on.
fn links(roots: Option<&myxstream_core::roots::Roots>) -> Box<dyn Links> {
    Box::new(roots.map_or_else(
        || SocketLinks::new(PathBuf::new(), PathBuf::new()),
        SocketLinks::from_roots,
    ))
}

/// Journald under systemd (`JOURNAL_STREAM` names
/// our stderr), else plain text to stderr; `RUST_LOG`, default `info`, or
/// `debug` with `MYXSTREAM_GUI_DEBUG=1`. `log` records from iced, winit and
/// wgpu are bridged by `tracing-log`.
fn init_logging() {
    let debug = std::env::var_os("MYXSTREAM_GUI_DEBUG").as_deref() == Some(OsStr::new("1"));
    let fallback = if debug { "debug" } else { "info" };
    let filter = || EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(fallback));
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

/// `JOURNAL_STREAM` is `<device>:<inode>` of the journal stream; it applies
/// only when it is our stderr.
fn journal_stream_matches_stderr(value: Option<&OsStr>) -> bool {
    let Some((device, inode)) = value.and_then(OsStr::to_str).and_then(|value| {
        let (device, inode) = value.split_once(':')?;
        Some((device.parse::<u64>().ok()?, inode.parse::<u64>().ok()?))
    }) else {
        return false;
    };
    rustix::fs::fstat(io::stderr()).is_ok_and(|stat| stat.st_dev == device && stat.st_ino == inode)
}
