//! The only module that writes to the terminal (CLI user output).
//! Everything goes through `std::io::Write` on the
//! locked handles instead of `print!`/`eprint!`, so a closed pipe (`EPIPE`)
//! is ignored rather than panicking the process; that is also why no
//! `clippy::print_stdout` expectation is needed here.

use std::io::Write;

/// Writes `text` to stdout as is.
pub(crate) fn stdout_text(text: &str) {
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(text.as_bytes());
    let _ = stdout.flush();
}

/// Writes `line` and a newline to stdout.
pub(crate) fn stdout_line(line: &str) {
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(line.as_bytes());
    let _ = stdout.write_all(b"\n");
    let _ = stdout.flush();
}

/// Writes `line` and a newline to stderr.
pub(crate) fn stderr_line(line: &str) {
    let mut stderr = std::io::stderr().lock();
    let _ = stderr.write_all(line.as_bytes());
    let _ = stderr.write_all(b"\n");
    let _ = stderr.flush();
}

/// Writes bounded offline-tool diagnostics to the `--debug` terminal only,
/// adding a separator newline when the tool did not provide one.
pub(crate) fn stderr_text(text: &[u8]) {
    write_stderr(text, !text.ends_with(b"\n"));
}

/// Writes a complete `--debug` log record (already newline-terminated) to
/// stderr.
pub(crate) fn stderr_record(record: &[u8]) {
    write_stderr(record, false);
}

fn write_stderr(bytes: &[u8], newline: bool) {
    let mut stderr = std::io::stderr().lock();
    let _ = stderr.write_all(bytes);
    if newline {
        let _ = stderr.write_all(b"\n");
    }
    let _ = stderr.flush();
}
