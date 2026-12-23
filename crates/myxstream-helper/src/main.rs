//! The user-program exec-proof shim.

#![deny(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

mod cli;
mod launch_shim;
#[cfg(test)]
mod watchdog;

use std::process::ExitCode;
/// Mirrors `myxstream_core::panic::install_abort_hook` while the helper stays
/// dependency-free.
fn install_abort_hook() {
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        report(info);
        std::process::abort();
    }));
}

fn main() -> ExitCode {
    install_abort_hook();
    ExitCode::from(match cli::parse(std::env::args_os().skip(1)) {
        Ok(args) => launch_shim::run(args),
        Err(cli::UsageError) => cli::EXIT_USAGE,
    })
}

#[cfg(test)]
mod panic_tests;
