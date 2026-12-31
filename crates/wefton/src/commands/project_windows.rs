//! `project` on Windows: `memory`, `open` and `checks` run the handlers Linux
//! runs (`checks refresh` needs Linux); `limits` is not served on Windows yet.
use crate::win_check::is_project_state_route;
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::WeftonError;

pub fn project_route(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    if argv.get(1).map(String::as_str) == Some("memory") {
        return crate::project_memory_command::memory(argv, context, out);
    }
    if argv.get(1).map(String::as_str) == Some("checks") {
        return crate::n01_commands::project_checks_command::checks(argv, context, out);
    }
    if argv.get(1).map(String::as_str) == Some("set-main-branch") {
        return super::project_open::set_main_branch(argv, context, out);
    }
    if argv.get(1).map(String::as_str) == Some("move") {
        return super::project_open::move_repo(argv, context, out);
    }
    if !is_project_state_route(argv) {
        return crate::n01_commands::linux_only(argv, context, out);
    }
    #[cfg(any(target_os = "linux", windows))]
    {
        super::project_open::open(argv, context, out)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        crate::n01_commands::linux_only(argv, context, out)
    }
}
