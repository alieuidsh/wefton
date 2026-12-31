//! `project` on Linux: `limits` (Linux only), `checks` (shared with Windows; `refresh` needs Linux), `memory` and `open` (shared with Windows).
use crate::n01_commands::imp::usage;
use std::io::Write;
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::WeftonError;

pub(crate) fn project(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    if argv.get(1).map(String::as_str) == Some("limits") {
        return super::project_limits_command::limits(argv, context, out);
    }
    if argv.get(1).map(String::as_str) == Some("checks") {
        return crate::n01_commands::project_checks_command::checks(argv, context, out);
    }
    if argv.get(1).map(String::as_str) == Some("memory") {
        return crate::project_memory_command::memory(argv, context, out);
    }
    if argv.get(1).map(String::as_str) == Some("set-main-branch") {
        return super::project_open::set_main_branch(argv, context, out);
    }
    if argv.get(1).map(String::as_str) == Some("move") {
        return super::project_open::move_repo(argv, context, out);
    }
    if argv.get(1).map(String::as_str) != Some("open") {
        return Err(usage("unknown or missing project subcommand"));
    }
    super::project_open::open(argv, context, out)
}
