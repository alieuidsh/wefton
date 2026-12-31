use super::{GroupEntry, WindowsState};

#[cfg(windows)]
fn run(
    argv: &[String],
    context: &wefton_feature_ports::commands::GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    match argv.get(1).map(String::as_str) {
        Some("setup" | "space" | "revoke" | "prove") => {
            crate::win_sandbox_command::sandbox(argv, context, out)
        }
        _ => crate::sandbox_command::run(argv, context, out),
    }
}

pub(super) fn entry() -> GroupEntry {
    #[cfg(windows)]
    let windows = Some(run as super::OutputHandler);
    #[cfg(not(windows))]
    let windows = None;
    GroupEntry {
        group: "sandbox",
        linux: None,
        windows,
        windows_state: WindowsState::Native,
    }
}
