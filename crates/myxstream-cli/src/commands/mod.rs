//! Dispatch: every leaf maps to a handler in its owning group module.
//!
//! - Audio leaves ([`audio`]) and `deck` leaves ([`deck_core`],
//!   [`deck_authoring`], [`deck_package`]) get their daemon's [`Link`],
//!   opened **before** any local validation (connecting precedes all local
//!   validation); the handler closes it before rendering.
//! - [`surfaces`] (`gui`, `bar`, `virtual-deck`, `doctor`, `diagnostics`, `config`)
//!   connect themselves when they need to. `diagnostics` samples both
//!   daemons, `virtual-deck show|hide|toggle` use deckd, and `config
//!   restore-backup` uses the owning daemon.
//!
//! A handler returns [`Done`]; the dispatcher renders a
//! [`Done::Result`] and reports every [`CliError`]. A leaf whose unit
//! has not built it yet returns [`not_built`]: exit 1, logged.

mod audio;
mod deck_authoring;
mod deck_core;
mod deck_package;
mod surfaces;
mod wire;

use std::collections::HashMap;
use std::path::PathBuf;

use myxstream_core::roots::Roots;
use myxstream_core::roots::inventory::home_dir;
use myxstream_ipc::client::Daemon;

use crate::arguments::Parsed;
use crate::connect::{Link, connect};
use crate::errors::CliError;
use crate::exec::{Programs, SYSTEM};
use crate::output::{Rendered, Reporter, is_query};

/// The process inputs a command reads, captured once.
#[derive(Debug)]
pub(crate) struct Environment {
    /// The XDG roots: `cli.log` under `state`, sockets under `R`.
    pub(crate) roots: Roots,
    /// Audio socket roots overridden by the generated compositor binding.
    audio_roots: Option<Roots>,
    /// `$HOME` (for `~` expansion).
    pub(crate) home: PathBuf,
    /// The working directory, when it can be read.
    pub(crate) cwd: Option<PathBuf>,
    /// The lossy text of every argv token that was not valid UTF-8: argv is
    /// read lossily (`main`), so a path argument is matched against these to
    /// refuse a non-UTF-8 path.
    pub(crate) non_utf8_args: Vec<String>,
}

impl Environment {
    /// Reads the environment, home directory and uid of this process.
    pub(crate) fn from_process(non_utf8_args: Vec<String>) -> Self {
        let mut env: HashMap<_, _> = [
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_STATE_HOME",
            "XDG_CACHE_HOME",
            "XDG_RUNTIME_DIR",
        ]
        .into_iter()
        .filter_map(|key| std::env::var_os(key).map(|value| (key.to_owned(), value)))
        .collect();
        // The one home rule the CLI shares with the daemons' tool modes
        // an empty `HOME` means `/`.
        let home = home_dir(std::env::var_os("HOME").as_deref(), std::env::home_dir)
            .unwrap_or_else(|| PathBuf::from("/"));
        let uid = rustix::process::getuid().as_raw();
        let roots = Roots::from_env(&env, &home, uid);
        let audio_roots = std::env::var_os("MYXSTREAM_AUDIO_RUNTIME_DIR")
            .filter(|runtime| !runtime.is_empty())
            .map(|runtime| {
                env.insert("XDG_RUNTIME_DIR".to_owned(), runtime);
                Roots::from_env(&env, &home, uid)
            });
        Self {
            roots,
            audio_roots,
            home,
            cwd: std::env::current_dir().ok(),
            non_utf8_args,
        }
    }
}

/// What a leaf handler sees.
#[derive(Debug)]
pub(crate) struct Context<'a> {
    pub(crate) parsed: &'a Parsed,
    pub(crate) env: &'a Environment,
    pub(crate) reporter: &'a Reporter,
    /// The external-command seam (`crate::exec`).
    pub(crate) programs: &'static dyn Programs,
}

impl Context<'_> {
    /// JSON mode (`_is_json`).
    pub(crate) fn json(&self) -> bool {
        self.parsed.json()
    }

    /// Opens a connection to `daemon`, e.g. the extra audio link
    /// of the deck commands that need audio targets.
    ///
    /// # Errors
    ///
    /// The daemon's unavailability class.
    pub(crate) async fn connect(&self, daemon: Daemon) -> Result<Link, CliError> {
        let roots = match daemon {
            Daemon::Audio => self.env.audio_roots.as_ref().unwrap_or(&self.env.roots),
            Daemon::Deck => &self.env.roots,
        };
        connect(daemon, roots).await
    }
}

/// How a handler finished.
#[derive(Debug)]
pub(crate) enum Done {
    /// A success the dispatcher renders only for `--json` or a query:
    /// JSON with `--json`, else the human text.
    Result(Rendered),
    /// A success that is always rendered (surface `status`, `diagnostics`;
    /// their own rules): JSON with `--json`, else the human text.
    Always(Rendered),
    /// The handler reported everything itself; exit with this status.
    Reported(u8),
}

/// Runs the parsed command on a current-thread runtime and returns the exit
/// status. The CLI is short-lived and sequential, so one thread suffices.
pub(crate) fn run(parsed: &Parsed, env: &Environment, reporter: &Reporter) -> u8 {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            let error = CliError::Internal(format!("could not start the runtime: {error}"));
            reporter.report_error(&error);
            return error.exit_code();
        }
    };
    let context = Context {
        parsed,
        env,
        reporter,
        programs: &SYSTEM,
    };
    let outcome = runtime.block_on(dispatch(&context));
    finish(&context, outcome)
}

/// Reports the outcome and returns the exit status.
fn finish(context: &Context<'_>, outcome: Result<Done, CliError>) -> u8 {
    let json = context.json();
    match outcome {
        Ok(Done::Result(rendered)) => {
            if json || is_query(&context.parsed.words()) {
                report_rendered(context, &rendered, json);
            }
            0
        }
        Ok(Done::Always(rendered)) => {
            report_rendered(context, &rendered, json);
            0
        }
        Ok(Done::Reported(code)) => code,
        Err(error) => {
            context.reporter.report_error(&error);
            error.exit_code()
        }
    }
}

fn report_rendered(context: &Context<'_>, rendered: &Rendered, json: bool) {
    let text = if json {
        &rendered.json
    } else {
        &rendered.human
    };
    context.reporter.report(text, false);
}

/// The group module that owns a leaf.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Owner {
    Audio,
    Surfaces,
    DeckCore,
    DeckAuthoring,
    DeckPackage,
}

fn owner(words: &[&str]) -> Owner {
    match words {
        [
            "gui" | "bar" | "virtual-deck" | "doctor" | "diagnostics" | "config",
            ..,
        ] => Owner::Surfaces,
        [
            "deck",
            "device" | "authoring" | "draft" | "live" | "published" | "context" | "asset" | "icon",
            ..,
        ] => Owner::DeckAuthoring,
        ["deck", "package", ..] => Owner::DeckPackage,
        ["deck", ..] => Owner::DeckCore,
        _ => Owner::Audio,
    }
}

async fn dispatch(context: &Context<'_>) -> Result<Done, CliError> {
    let words = context.parsed.words();
    tracing::debug!(leaf = context.parsed.leaf().id, "dispatch");
    match owner(&words) {
        Owner::Surfaces => surfaces::run(context, &words).await,
        Owner::Audio => {
            let link = context.connect(Daemon::Audio).await?;
            audio::run(context, &words, link).await
        }
        deck => {
            let link = context.connect(Daemon::Deck).await?;
            let result = match deck {
                Owner::DeckAuthoring => deck_authoring::run(context, &words, link).await,
                Owner::DeckPackage => deck_package::run(context, &words, link).await,
                _ => deck_core::run(context, &words, link).await,
            };
            result.map_err(|error| {
                crate::local::device::name_serial(error, context.parsed.str("serial"))
            })
        }
    }
}

/// The error of a leaf whose unit has not built it yet: exit 1, logged.
pub(crate) fn not_built(words: &[&str]) -> CliError {
    CliError::Internal(format!(
        "`myxstream {}` is not available in this build",
        words.join(" ")
    ))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod fixture_tests;
