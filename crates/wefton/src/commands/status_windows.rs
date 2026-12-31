//! `status` on Windows (moved verbatim from `win_check`).
use crate::win_check::{status_allows_full, win_status_full};
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::WeftonError;

pub fn status_check(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    if let Some(args) = super::runner_args(argv) {
        return crate::commands::runner::runner_windows::runner_route(&args, context, out);
    }
    if !status_allows_full(argv) {
        return crate::n01_commands::linux_only(argv, context, out);
    }
    win_status_full(argv, context, out)
}
