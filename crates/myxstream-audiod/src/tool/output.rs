//! The tool's one stdout writer and the report-member conversions.
//!
//! The report goes through `std::io::Write` on the locked stdout rather
//! than `print!`, so a failed write (a closed pipe) is exit status 1, never a
//! panic ("no report could be produced"); this is also why no
//! `clippy::print_stdout` expectation is needed.

use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

use myxstream_ipc::codec::encode_pretty;
use myxstream_ipc::config_tool::{CheckReport, ReportPath, RestoreReport};

use super::NoReport;

/// One tool report.
#[derive(Clone, Copy, Debug)]
pub(super) enum Report<'a> {
    /// `check-config`.
    Check(&'a CheckReport),
    /// `restore-backup`.
    Restore(&'a RestoreReport),
}

/// Writes `report` in the product's pretty form and a
/// final newline to stdout. Exit status 0 once it is written, whatever it
/// says; 1 when it cannot be encoded or written.
pub(super) fn emit(report: Report<'_>) -> ExitCode {
    let encoded = match report {
        Report::Check(report) => encode_pretty(report),
        Report::Restore(report) => encode_pretty(report),
    };
    let Ok(text) = encoded else {
        tracing::error!(reason = "encode", "the report could not be encoded");
        return ExitCode::FAILURE;
    };
    let mut stdout = std::io::stdout().lock();
    let written = stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.write_all(b"\n"))
        .and_then(|()| stdout.flush());
    match written {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(kind = %error.kind(), "the report could not be written to stdout");
            ExitCode::FAILURE
        }
    }
}

/// A derived path as a report `path` (absolute, UTF-8, at most 4096 bytes).
pub(super) fn report_path(path: &Path) -> Result<ReportPath, NoReport> {
    let text = path.to_str().ok_or(NoReport::UnreportablePath)?;
    ReportPath::new(text).map_err(|_| NoReport::UnreportablePath)
}
