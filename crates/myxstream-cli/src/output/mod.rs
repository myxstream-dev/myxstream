//! The output model: the single reporting primitive
//! ([`Reporter::report`]), the render decision ([`Rendered`]),
//! `explicit_summary`, JSON rendering through the
//! `myxstream-ipc` encoder and the generic human renderer.
//!
//! Every message the CLI produces after parsing goes through
//! [`Reporter::report`]: it is always logged to `cli.log` (logger
//! `myxstream.cli.dispatch`). Successful output is printed only when
//! `terminal_output` is set; errors are always printed so a daemon refusal
//! can never be reduced to an unexplained non-zero exit.

mod render;
pub(crate) mod terminal;
mod visibility;

pub(crate) use render::{PlainValue, render_generic};
pub(crate) use visibility::{explicit_summary, is_query, shows_report};

use serde::Serialize;
use serde_json::{Map, Value};

use crate::errors::CliError;

/// The logger name of every reported message.
pub(crate) const REPORT_TARGET: &str = "myxstream.cli.dispatch";

/// The reporting primitive `_report` with its `terminal_output`.
#[derive(Debug)]
pub(crate) struct Reporter {
    terminal_output: bool,
    json_errors: bool,
    command: String,
}

impl Reporter {
    pub(crate) fn new(terminal_output: bool, json_errors: bool, command: &str) -> Self {
        Self {
            terminal_output,
            json_errors,
            command: command.to_owned(),
        }
    }

    /// Logs `message` (ERROR when `error`, else INFO, as one record) and
    /// prints it, plus a newline, to stderr or stdout when terminal output is
    /// on (or it is an error) and the message is not empty.
    pub(crate) fn report(&self, message: &str, error: bool) {
        self.report_form(message, error, message);
    }

    /// Keeps the plain log summary while selecting the terminal error format.
    pub(crate) fn report_error(&self, error: &CliError) {
        let plain = error.message();
        let json = self
            .json_errors
            .then(|| error.json_message(&plain))
            .flatten();
        self.report_form(&plain, true, json.as_deref().unwrap_or(&plain));
    }

    fn report_form(&self, message: &str, error: bool, terminal_message: &str) {
        let summary = if error {
            message.replace(['\r', '\n'], " ")
        } else if message.is_empty() {
            String::from("no output")
        } else {
            format!("reported {} bytes", message.len())
        };
        if error {
            tracing::error!(
                target: REPORT_TARGET,
                "command={} outcome=error summary={summary}",
                self.command
            );
        } else {
            tracing::info!(
                target: REPORT_TARGET,
                "command={} outcome=success summary={summary}",
                self.command
            );
        }
        if (self.terminal_output || error) && !message.is_empty() {
            if error {
                terminal::stderr_line(terminal_message);
            } else {
                terminal::stdout_line(terminal_message);
            }
        }
    }
}

/// A complete daemon result with local JSON notices.
#[derive(Serialize)]
pub(crate) struct Noticed<'a, T> {
    pub(crate) result: &'a T,
    pub(crate) notices: &'a Map<String, Value>,
}

/// A successful result, in both renderings: the dispatcher picks
/// one when the leaf is a query or JSON mode is on, and drops it otherwise.
#[derive(Debug)]
pub(crate) struct Rendered {
    /// The pretty JSON.
    pub(crate) json: String,
    /// The human text (the generic renderer or a named renderer).
    pub(crate) human: String,
}

impl Rendered {
    /// A result whose `--json` form is `json_object` (the leaf's result
    /// object) and whose human form the caller already rendered.
    ///
    /// # Errors
    ///
    /// When the object cannot be encoded (a non-finite number; not possible
    /// for a decoded DTO).
    pub(crate) fn new<T: Serialize + ?Sized>(
        json_object: &T,
        human: String,
    ) -> Result<Self, String> {
        let json =
            myxstream_ipc::codec::encode_pretty(json_object).map_err(|error| error.to_string())?;
        Ok(Self { json, human })
    }

    /// A result rendered by the generic renderer from `human_input`.
    ///
    /// # Errors
    ///
    /// As [`Rendered::new`].
    pub(crate) fn generic<T: Serialize + ?Sized, H: Serialize + ?Sized>(
        json_object: &T,
        human_input: &H,
    ) -> Result<Self, String> {
        let human = render_generic(&PlainValue::from_daemon_dto(human_input)?);
        Self::new(json_object, human)
    }
}
