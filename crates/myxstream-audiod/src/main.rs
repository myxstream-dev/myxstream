//! Audio daemon process entry point: the argv dispatch.
//!
//! The whole command line is parsed first. An unknown subcommand, flag or
//! store is a usage error (exit 2) before any serving or tool code runs.

use std::fs;
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use myxstream_audiod::{serve, tool};
use myxstream_core::prereqs::{PrerequisiteKind, REQUIRED_AUDIO};
use myxstream_ipc::dto::audio::model::AudioStore;
use myxstream_ipc::server::{PrepareError, prepare_socket};
use myxstream_mixer::backend::RealtimePath;
use myxstream_pw::{
    NodeHostSupervisor, ProcessSeams, Programs, PwBackend, PwMeters, SupervisorPaths, WpctlDevices,
};
use myxstream_store::StoreError;
use myxstream_store::locks::{InstanceLock, foreign_holder};
use myxstream_store::roots::Roots;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::prelude::*;

mod omarchy;

/// myXstream audio daemon. Without a subcommand it serves; the subcommands
/// are the offline tool mode that `myxstream config` runs.
#[derive(Debug, Parser)]
#[command(name = "myxstream-audiod", args_conflicts_with_subcommands = true)]
struct Cli {
    /// skip the required-audio-program check
    #[arg(long)]
    skip_prereq_check: bool,
    /// enable debug service logging
    #[arg(long)]
    debug: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// validate audiod's settings files and print one JSON report
    CheckConfig {
        /// print the report as JSON (the only output form)
        #[arg(long, required = true)]
        json: bool,
    },
    /// replace a settings file with its validated backup and print one JSON report
    RestoreBackup {
        /// print the report as JSON (the only output form)
        #[arg(long, required = true)]
        json: bool,
        /// the store to restore
        store: StoreArg,
    },
}

/// audiod's `StoreName`s, spelled as on the wire.
#[derive(Clone, Copy, Debug, ValueEnum)]
enum StoreArg {
    /// `C/mixer.toml`
    #[value(name = "mixer")]
    Mixer,
    /// `C/mixer-profiles.toml`
    #[value(name = "mixer_profiles")]
    MixerProfiles,
    /// `C/app.toml`
    #[value(name = "app_settings")]
    AppSettings,
}

impl From<StoreArg> for AudioStore {
    fn from(store: StoreArg) -> Self {
        match store {
            StoreArg::Mixer => Self::Mixer,
            StoreArg::MixerProfiles => Self::MixerProfiles,
            StoreArg::AppSettings => Self::AppSettings,
        }
    }
}

/// clap's usage-error status: 2 on a usage error.
const USAGE: u8 = 2;

fn report(arguments: std::fmt::Arguments<'_>) {
    let _written = writeln!(io::stderr().lock(), "{arguments}");
}

fn main() -> ExitCode {
    myxstream_core::panic::install_abort_hook();
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            // `--help` prints to stdout and exits 0; a usage error prints to
            // stderr and exits 2.
            let _ = error.print();
            return ExitCode::from(u8::try_from(error.exit_code()).unwrap_or(USAGE));
        }
    };
    match cli.command {
        Some(Command::CheckConfig { json: true }) => tool::check_config(),
        Some(Command::RestoreBackup { json: true, store }) => {
            tool::restore_backup(AudioStore::from(store))
        }
        // `--json` is required, so clap has already refused its absence.
        Some(Command::CheckConfig { json: false } | Command::RestoreBackup { json: false, .. }) => {
            ExitCode::from(USAGE)
        }
        None => serve(cli.skip_prereq_check, cli.debug),
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "startup remains one auditable lifecycle sequence across product and harness adapters"
)]
fn serve(skip_prereq_check: bool, debug: bool) -> ExitCode {
    #[cfg(feature = "dev-harness")]
    let harness = match myxstream_audiod::harness::Config::from_env() {
        Ok(harness) => harness,
        Err(reason) => {
            report(format_args!(
                "myxstream-audiod: harness mode refused: {reason}"
            ));
            return ExitCode::from(USAGE);
        }
    };

    let programs = Programs::from_env();
    if !skip_prereq_check {
        let missing: Vec<_> = REQUIRED_AUDIO
            .iter()
            .filter(|item| {
                item.required
                    && item.kind == PrerequisiteKind::Binary
                    && !programs.is_available(item.name)
            })
            .collect();
        if !missing.is_empty() {
            let details = missing
                .iter()
                .map(|item| {
                    let package = item.fix_package().unwrap_or(item.name);
                    format!(
                        "{} (install: {})",
                        item.name,
                        omarchy::install_hint(package)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            report(format_args!(
                "myxstream-audiod: refusing to start: missing prerequisite(s): {details}. Run `myxstream doctor` for the full report, or pass --skip-prereq-check to start anyway (operations that need what's missing will fail loudly, not silently)."
            ));
            return ExitCode::from(serve::EXIT_PREREQUISITES);
        }
    }

    let roots = match Roots::from_env() {
        Ok(roots) => roots,
        Err(error) => {
            report(format_args!(
                "myxstream-audiod: could not resolve storage roots: {error}"
            ));
            return ExitCode::FAILURE;
        }
    };
    let lock_path = roots.audio_lock_path();
    let (lock, socket) = match prepare_socket(&roots.audio_socket_path(), || {
        InstanceLock::acquire(&lock_path)
    }) {
        Ok(prepared) => prepared,
        Err(PrepareError::Lock(StoreError::LockContended)) => {
            report(format_args!(
                "myxstream-audiod: another myxstream-audiod is already running; refusing to start. Stop it first (systemctl --user stop myxstream-audiod) or use the running one."
            ));
            return ExitCode::from(serve::EXIT_ALREADY_RUNNING);
        }
        Err(error) => {
            report(format_args!(
                "myxstream-audiod: socket preparation failed: {error}"
            ));
            return ExitCode::FAILURE;
        }
    };
    let signals = match serve::SignalFlag::install() {
        Ok(signals) => signals,
        Err(error) => {
            let _closed = socket.close();
            report(format_args!(
                "myxstream-audiod: could not build runtime or install signal handlers: {error}"
            ));
            return ExitCode::FAILURE;
        }
    };
    init_service_logging(debug);

    #[cfg(feature = "dev-harness")]
    let fake_parts = harness.map(myxstream_audiod::harness::Config::into_parts);
    #[cfg(feature = "dev-harness")]
    let harness_active = fake_parts.is_some();
    #[cfg(feature = "dev-harness")]
    if fake_parts.is_some() {
        tracing::warn!("harness mode: adapters are fakes");
    }

    #[cfg(feature = "dev-harness")]
    let (backend, meters): (
        Box<dyn myxstream_mixer::backend::AudioBackend>,
        Box<dyn myxstream_pw::MeterPlane>,
    ) = match fake_parts {
        Some((backend, meters)) => (Box::new(backend), Box::new(meters)),
        None => product_adapters(&roots, programs, lock_path),
    };
    #[cfg(not(feature = "dev-harness"))]
    let (backend, meters) = product_adapters(&roots, programs, lock_path);
    #[cfg(feature = "dev-harness")]
    let desktop = (!harness_active).then(|| omarchy::audio_keys(roots.resolved()));
    #[cfg(not(feature = "dev-harness"))]
    let desktop = Some(omarchy::audio_keys(roots.resolved()));
    let exit = serve::run(
        roots.resolved().clone(), // clone: serve owns resolved roots while main retains the store wrapper through lock teardown.
        socket,
        backend,
        meters,
        desktop,
        signals,
    );
    drop(lock); // The instance lock is released after every teardown and socket unlink.
    exit
}

fn product_adapters(
    roots: &Roots,
    programs: Programs,
    lock_path: PathBuf,
) -> (
    Box<dyn myxstream_mixer::backend::AudioBackend>,
    Box<dyn myxstream_pw::MeterPlane>,
) {
    let seams = ProcessSeams::system(Box::new(move || foreign_holder(&lock_path)));
    let stock = Path::new(PIPEWIRE_DATA_DIR).join("client.conf");
    let (client_config, realtime) = private_client_config(roots.runtime_dir(), &stock);
    let hosts = NodeHostSupervisor::new(
        SupervisorPaths {
            config_dir: roots.pipewire_config_dir().to_path_buf(),
            client_config,
            realtime,
        },
        programs.clone(), // clone: hosts and the device tool share the captured PATH.
        seams,
    );
    let devices = WpctlDevices::new(programs, roots.runtime_dir().to_path_buf());
    (
        Box::new(PwBackend::new(hosts, devices)),
        Box::new(PwMeters::new()),
    )
}

const PRIVATE_RT_FRAGMENT: &str =
    "module.rt.args = {\n    rtportal.enabled = false\n    rtkit.enabled = true\n}\n";
const PRIVATE_NO_RT_FRAGMENT: &str = "context.properties = {\n    module.rt = false\n}\n";
const PIPEWIRE_DATA_DIR: &str = "/usr/share/pipewire";

/// The child-only private client config and
/// the realtime path it gives, reported by `status` and `diagnostics`.
fn private_client_config(runtime_dir: &Path, stock: &Path) -> (Option<PathBuf>, RealtimePath) {
    if !stock.is_file() {
        tracing::warn!(
            path = %stock.display(),
            "PipeWire's stock client config is unavailable; managed pw-loopback children will be refused"
        );
        return (None, RealtimePath::Unavailable);
    }
    match generate_private_client_config(runtime_dir, stock, "pipewire", PRIVATE_RT_FRAGMENT) {
        Ok(path) => (Some(path), RealtimePath::Scoped),
        Err(error) => {
            tracing::warn!(%error, "could not generate the scoped realtime PipeWire client tree; trying a no-realtime private tree");
            match generate_private_client_config(
                runtime_dir,
                stock,
                "pipewire-no-rt",
                PRIVATE_NO_RT_FRAGMENT,
            ) {
                Ok(path) => (Some(path), RealtimePath::Disabled),
                Err(fallback_error) => {
                    tracing::warn!(
                        %fallback_error,
                        "could not generate a safe no-realtime PipeWire client tree; managed pw-loopback children will be refused"
                    );
                    (None, RealtimePath::Unavailable)
                }
            }
        }
    }
}

fn ensure_private_dir(path: &Path, uid: u32) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::DirBuilder::new().mode(0o700).create(path)?;
            fs::symlink_metadata(path)?
        }
        Err(error) => return Err(error),
    };
    if metadata.file_type().is_dir()
        && metadata.uid() == uid
        && metadata.mode().trailing_zeros() >= 6
    {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("unsafe private PipeWire directory: {}", path.display()),
        ))
    }
}

fn generate_private_client_config(
    runtime_dir: &Path,
    stock: &Path,
    tree_name: &str,
    fragment_text: &str,
) -> io::Result<PathBuf> {
    let uid = rustix::process::geteuid().as_raw();
    ensure_private_dir(runtime_dir, uid)?;
    let product = runtime_dir.join("myxstream");
    ensure_private_dir(&product, uid)?;
    let root = product.join(tree_name);
    ensure_private_dir(&root, uid)?;
    let fragments = root.join("myxstream-client.conf.d");
    ensure_private_dir(&fragments, uid)?;

    let config = root.join("myxstream-client.conf");
    match fs::symlink_metadata(&config) {
        Ok(metadata) if metadata.file_type().is_symlink() && fs::read_link(&config)? == stock => {}
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("refusing to replace {}", config.display()),
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => symlink(stock, &config)?,
        Err(error) => return Err(error),
    }

    let fragment = fragments.join(FRAGMENT_NAME);
    match fs::symlink_metadata(&fragment) {
        Ok(metadata) if metadata.file_type().is_file() && metadata.uid() == uid => {
            let current = metadata.mode().trailing_zeros() >= 6
                && fs::read(&fragment)? == fragment_text.as_bytes();
            if !current {
                // Our own stale fragment (an upgrade changed the text, or
                // its mode drifted) inside the verified 0700 directory:
                // replace it atomically rather than lose realtime until
                // the runtime directory is cleared.
                install_fragment(&fragments, &fragment, fragment_text, true)?;
            }
        }
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("refusing to replace {}", fragment.display()),
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            install_fragment(&fragments, &fragment, fragment_text, false)?;
        }
        Err(error) => return Err(error),
    }
    Ok(config)
}

const FRAGMENT_NAME: &str = "90-myxstream-rt.conf";

/// Write `text` to a new 0600 temporary file in the verified directory
/// `dir`, then move it to `target`: `rename` replaces our stale regular
/// file; a hard link never replaces anything that appeared meanwhile. The
/// temporary file is removed on every path.
fn install_fragment(dir: &Path, target: &Path, text: &str, replace: bool) -> io::Result<()> {
    let temporary = dir.join(format!(".{FRAGMENT_NAME}.{}.tmp", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&temporary)?;
    let installed = file
        .write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
        .and_then(|()| {
            if replace {
                fs::rename(&temporary, target)
            } else {
                fs::hard_link(&temporary, target)
            }
        });
    drop(file);
    if installed.is_err() || !replace {
        // After a rename the name is gone; otherwise it is ours to remove.
        if let Err(error) = fs::remove_file(&temporary)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::debug!(%error, path = %temporary.display(), "could not remove a temporary fragment");
        }
    }
    installed
}

fn init_service_logging(debug: bool) {
    let fallback = if debug { "debug" } else { "info" };
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(fallback));
    if journal_stream_matches_stderr(std::env::var_os("JOURNAL_STREAM").as_deref()) {
        match tracing_journald::layer() {
            Ok(journal) => {
                let _installed = tracing_subscriber::registry()
                    .with(filter)
                    .with(journal)
                    .try_init();
            }
            Err(error) => {
                report(format_args!(
                    "myxstream-audiod: journald logging unavailable: {error}"
                ));
                let filter =
                    EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(fallback));
                let _installed = tracing_subscriber::fmt()
                    .with_writer(myxstream_ipc::logging::non_fatal_stderr)
                    .with_ansi(false)
                    .with_env_filter(filter)
                    .try_init();
            }
        }
    } else {
        let _installed = tracing_subscriber::fmt()
            .with_writer(myxstream_ipc::logging::non_fatal_stderr)
            .with_ansi(false)
            .with_env_filter(filter)
            .try_init();
    }
}

fn journal_stream_matches_stderr(value: Option<&std::ffi::OsStr>) -> bool {
    let Some((device, inode)) = value.and_then(std::ffi::OsStr::to_str).and_then(|value| {
        let (device, inode) = value.split_once(':')?;
        Some((device.parse::<u64>().ok()?, inode.parse::<u64>().ok()?))
    }) else {
        return false;
    };
    rustix::fs::fstat(std::io::stderr())
        .is_ok_and(|stat| stat.st_dev == device && stat.st_ino == inode)
}

#[cfg(test)]
mod tests;
