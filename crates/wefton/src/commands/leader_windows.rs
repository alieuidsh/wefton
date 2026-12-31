//! `leader` refusal route for non-Windows non-Linux builds.
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::WeftonError;

pub fn leader_route(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    crate::n01_commands::linux_only(argv, context, out)
}
