//! Deck daemon argv dispatch. Tool mode is selected before any HID, socket
//! or plugin-process seam can be constructed.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::{self, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand, ValueEnum};
use myxstream_artwork::omarchy::OmarchyThemeFiles;
use myxstream_core::values::Id;
use myxstream_deck_hid::HidapiTransport;
use myxstream_deckd::lifecycle::{self, ProductSeams, SignalFlag};
use myxstream_deckd::omarchy_actions::OmarchyActions;
use myxstream_deckd::omarchy_desktop::OmarchyDesktop;
use myxstream_deckd::omarchy_theme::source as skin_source;
use myxstream_deckd::sound::SystemSound;
use myxstream_deckd::{BundledFaceGlyphs, SystemRuntimeClock, tool};
use myxstream_ipc::dto::deck::store::BackupStore;
use myxstream_render::{CacheLimits, Renderer, SystemFontLookup};
use myxstream_store::locks::PluginSettingsItem;
use myxstream_store::roots::Roots;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::prelude::*;

#[derive(Debug, Parser)]
#[command(name = "myxstream-deckd", args_conflicts_with_subcommands = true)]
struct Cli {
    /// enable debug service logging
    #[arg(long)]
    debug: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// validate deckd's stores and print one JSON report
    CheckConfig {
        /// print the report as JSON (the only output form)
        #[arg(long, required = true)]
        json: bool,
    },
    /// replace a backed-up settings file
    RestoreBackup {
        /// print the report as JSON (the only output form)
        #[arg(long, required = true)]
        json: bool,
        /// the store to restore
        store: StoreArg,
        /// item id, exactly for `device_settings` and `plugin_settings`
        item: Option<String>,
    },
    /// Print the SDK capability support table as Markdown.
    #[command(hide = true)]
    PluginSupport,
    /// Recover plugin groups for a stopped private virtual stack.
    #[cfg(feature = "dev-harness")]
    #[command(hide = true)]
    ReapPluginRuns,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum StoreArg {
    #[value(name = "deckd_presentation")]
    DeckdPresentation,
    #[value(name = "deckd_settings")]
    DeckdSettings,
    #[value(name = "deck_state")]
    DeckState,
    #[value(name = "device_settings")]
    DeviceSettings,
    #[value(name = "asset_index")]
    AssetIndex,
    #[value(name = "cache_index")]
    CacheIndex,
    #[value(name = "plugin_settings")]
    PluginSettings,
}

impl From<StoreArg> for BackupStore {
    fn from(value: StoreArg) -> Self {
        match value {
            StoreArg::DeckdPresentation => Self::DeckdPresentation,
            StoreArg::DeckdSettings => Self::DeckdSettings,
            StoreArg::DeckState => Self::DeckState,
            StoreArg::DeviceSettings => Self::DeviceSettings,
            StoreArg::AssetIndex => Self::AssetIndex,
            StoreArg::CacheIndex => Self::CacheIndex,
            StoreArg::PluginSettings => Self::PluginSettings,
        }
    }
}

const USAGE: u8 = 2;

fn main() -> ExitCode {
    myxstream_core::panic::install_abort_hook();
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            let _ = error.print();
            return ExitCode::from(u8::try_from(error.exit_code()).unwrap_or(USAGE));
        }
    };
    // Clap requires `--json` on the store subcommands.
    match cli.command {
        Some(Command::PluginSupport) => tool::plugin_support(),
        Some(Command::CheckConfig { .. }) => tool::check_config(),
        Some(Command::RestoreBackup { store, item, .. }) => {
            let store = BackupStore::from(store);
            let takes_item = matches!(
                store,
                BackupStore::DeviceSettings | BackupStore::PluginSettings
            );
            if item.is_some() != takes_item {
                let mut stderr = std::io::stderr().lock();
                let _ = stderr.write_all(
                    b"error: item id is required exactly for device_settings and plugin_settings\n",
                );
                return ExitCode::from(USAGE);
            }
            // The arity check above leaves an item only for these two stores.
            let valid_item = match (store, item.as_deref()) {
                (BackupStore::DeviceSettings, Some(item)) => Id::new(item).is_ok(),
                (BackupStore::PluginSettings, Some(item)) => {
                    PluginSettingsItem::from_user(item).is_ok()
                }
                _ => true,
            };
            if !valid_item {
                let mut stderr = std::io::stderr().lock();
                let _ = stderr.write_all(b"error: item id is not valid for this store\n");
                return ExitCode::from(USAGE);
            }
            tool::restore_backup(store, item.as_deref())
        }
        #[cfg(feature = "dev-harness")]
        Some(Command::ReapPluginRuns) => {
            if let Ok(Some(config)) = myxstream_deckd::harness::Config::from_env() {
                myxstream_deckd::harness::reap_plugin_runs(&config)
            } else {
                report(format_args!(
                    "myxstream-deckd: private harness root required"
                ));
                ExitCode::from(USAGE)
            }
        }
        None => serve(cli.debug),
    }
}

fn report(arguments: std::fmt::Arguments<'_>) {
    let _written = writeln!(io::stderr().lock(), "{arguments}");
}

fn serve(debug: bool) -> ExitCode {
    #[cfg(feature = "dev-harness")]
    let harness = match myxstream_deckd::harness::Config::from_env() {
        Ok(harness) => harness,
        Err(reason) => {
            report(format_args!(
                "myxstream-deckd: harness mode refused: {reason}"
            ));
            return ExitCode::from(USAGE);
        }
    };
    #[cfg(feature = "dev-harness")]
    if let Some(harness) = harness {
        let _ = debug;
        return myxstream_deckd::harness::serve(&harness, skin_source(theme_files()));
    }

    // deckd has no executable prerequisite gate: the required HID shared
    // library is the dynamic loader's pre-main gate, while every
    // process used by optional actions/plugins degrades at its call site.
    let roots = match Roots::from_env() {
        Ok(roots) => roots,
        Err(error) => {
            report(format_args!(
                "myxstream-deckd: could not resolve storage roots: {error}"
            ));
            return ExitCode::FAILURE;
        }
    };
    // Lock and early bind, then logging, then restore recovery before any store
    // load: one shared sequence with the harness (`lifecycle::prepare`).
    let prepared = match lifecycle::prepare(&roots, || init_service_logging(debug)) {
        Ok(prepared) => prepared,
        Err(failure) => {
            report(format_args!("myxstream-deckd: {failure}"));
            return ExitCode::from(failure.exit_code());
        }
    };
    let signals = match SignalFlag::install() {
        Ok(signals) => signals,
        Err(error) => {
            report(format_args!(
                "myxstream-deckd: could not build runtime or install signal handlers: {error}"
            ));
            return ExitCode::FAILURE;
        }
    };
    let renderer = match Renderer::new_with_face_glyphs(
        Box::new(SystemFontLookup::new()),
        CacheLimits::default(),
        Box::new(BundledFaceGlyphs),
    ) {
        Ok(renderer) => renderer,
        Err(error) => {
            report(format_args!(
                "myxstream-deckd: renderer unavailable: {error}"
            ));
            return ExitCode::FAILURE;
        }
    };
    // Every system seam is constructed here and nowhere else.
    let seams = ProductSeams::new(
        renderer,
        SystemRuntimeClock::new(),
        HidapiTransport::new(),
        Arc::new(OmarchyDesktop::system()),
        Arc::new(OmarchyActions::system()),
        Arc::new(myxstream_plugins::launch::SystemProcessSpawn),
        SystemSound::new(roots.resolved().cache_dir().to_path_buf()),
        skin_source(theme_files()),
    );
    let exit = lifecycle::run(prepared, seams, signals);
    tracing::info!("myxstream-deckd stopped");
    exit
}

fn theme_files() -> OmarchyThemeFiles {
    let values = ["XDG_STATE_HOME", "XDG_CONFIG_HOME"]
        .into_iter()
        .filter_map(|name| std::env::var_os(name).map(|value| (name.to_owned(), value)))
        .collect::<BTreeMap<String, OsString>>();
    let home = myxstream_core::roots::inventory::home_dir(
        std::env::var_os("HOME").as_deref(),
        std::env::home_dir,
    )
    .unwrap_or_else(|| PathBuf::from("/"));
    OmarchyThemeFiles::from_env(&values, &home)
}

/// journald when `JOURNAL_STREAM` names this process's stderr, otherwise
/// (or when journald is unavailable) plain text on stderr.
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
                return;
            }
            Err(error) => report(format_args!(
                "myxstream-deckd: journald logging unavailable: {error}"
            )),
        }
    }
    init_stderr_logging(filter);
}

fn init_stderr_logging(filter: EnvFilter) {
    let _installed = tracing_subscriber::fmt()
        .with_writer(myxstream_ipc::logging::non_fatal_stderr)
        .with_ansi(false)
        .with_env_filter(filter)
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
