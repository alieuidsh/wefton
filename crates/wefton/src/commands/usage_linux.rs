//! `usage` on Linux (moved verbatim from `n01_commands`).
use crate::n01_commands::usage_status;

#[cfg(target_os = "linux")]
pub(crate) fn usage(
    argv: &[String],
    context: &wefton_feature_ports::commands::GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    if argv.get(1).map(String::as_str) == Some("status") {
        usage_status::run(argv, context, out)
    } else {
        crate::usage_command::run(argv, context, out)
    }
}
