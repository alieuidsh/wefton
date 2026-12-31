//! `setup` on Linux (moved verbatim from `n01_commands::imp`).
use std::io::Write;
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::WeftonError;

pub(crate) fn setup(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    super::setup_real::run(argv, context, out)
}
