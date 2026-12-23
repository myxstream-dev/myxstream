use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

use myxstream_ipc::codec::encode_pretty;
use myxstream_ipc::config_tool::{CheckReport, ReportPath, RestoreReport};
use myxstream_store::FailureReason;

use super::NoReport;

#[derive(Clone, Copy)]
pub(super) enum Report<'a> {
    Check(&'a CheckReport),
    Restore(&'a RestoreReport),
}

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
    if stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.write_all(b"\n"))
        .and_then(|()| stdout.flush())
        .is_ok()
    {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

pub(super) fn report_path(path: &Path) -> Result<ReportPath, NoReport> {
    let text = path.to_str().ok_or(NoReport::UnreportablePath)?;
    ReportPath::new(text).map_err(|_| NoReport::UnreportablePath)
}

pub(super) const fn reason_token(reason: FailureReason) -> &'static str {
    match reason {
        FailureReason::Syntax => "syntax",
        FailureReason::Version => "version",
        FailureReason::Size => "size",
        FailureReason::Bounds => "bounds",
        FailureReason::Identity => "identity",
        FailureReason::Reference => "reference",
        FailureReason::Permissions => "permissions",
        FailureReason::Ownership => "ownership",
        FailureReason::Io => "io",
        FailureReason::Conflict => "conflict",
        FailureReason::RecoveryNeeded => "recovery_needed",
    }
}
