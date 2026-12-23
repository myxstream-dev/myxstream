//! `myxstream`: the command-line daemon client.
//!
//! [`run`] is the entry point's order of operations: the literal
//! `--debug` scan, logging before any parsing (so even `--help` creates
//! `cli.log`), then parsing and dispatch on a current-thread runtime. Terminal
//! visibility combines raw and parsed query intent.

mod arguments;
mod commands;
mod connect;
mod errors;
mod exec;
mod help;
mod input_quoting;
mod local;
mod localtime;
mod log;
mod number_syntax;
mod output;
mod tree;
mod unicode_classes;

use std::process::ExitCode;

use arguments::Stop;
use output::{Reporter, terminal};

fn main() -> ExitCode {
    myxstream_core::panic::install_abort_hook();
    let mut non_utf8_args = Vec::new();
    let argv: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|token| {
            token.into_string().unwrap_or_else(|raw| {
                let lossy = raw.to_string_lossy().into_owned();
                // clone: parsing and path validation both need the token's spelling.
                non_utf8_args.push(lossy.clone());
                lossy
            })
        })
        .collect();
    ExitCode::from(run(&argv, non_utf8_args))
}

/// Runs one invocation with `argv[1:]` and returns the exit status.
fn run(argv: &[String], non_utf8_args: Vec<String>) -> u8 {
    // Only the literal token counts.
    let debug = argv.iter().any(|token| token == "--debug");
    let env = commands::Environment::from_process(non_utf8_args);
    // Step 2: logging before parsing.
    log::install(&env.roots, debug);
    // Step 3's raw-token compatibility predicate is completed after parsing
    // so every read/query can actually show its human rendering.
    let explicit_summary = output::explicit_summary(argv);
    let parsed = match arguments::parse(argv) {
        Ok(parsed) => parsed,
        Err(Stop::Help(nodes)) => {
            terminal::stdout_text(&help::render_help(&nodes));
            return 0;
        }
        Err(Stop::Version) => {
            terminal::stdout_line(concat!("myxstream ", env!("CARGO_PKG_VERSION")));
            return 0;
        }
        Err(Stop::Error { nodes, message }) => {
            let usage = help::render_usage(&nodes);
            terminal::stderr_line(&usage);
            let prog = arguments::prog(&nodes);
            terminal::stderr_line(&format!("{prog}: error: {message}"));
            terminal::stderr_line(&format!("For more information, try '{prog} --help'."));
            return 2;
        }
    };
    let words = parsed.words();
    let terminal_output =
        debug || explicit_summary || output::is_query(&words) || output::shows_report(&words);
    let json_errors =
        parsed.json() && !matches!(words.as_slice(), ["doctor"] | ["config", "check"]);
    let reporter = Reporter::new(terminal_output, json_errors, &words.join(" "));
    commands::run(&parsed, &env, &reporter)
}
