//! `wefton web fetch` and its Windows refusal for this slice.
use super::{GroupEntry, WindowsState};

#[cfg(target_os = "linux")]
#[path = "web_linux.rs"]
mod web_linux;

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(web_linux::web as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    GroupEntry {
        group: "web",
        linux,
        windows: Some(windows_refusal),
        windows_state: WindowsState::Pending("linux_only"),
    }
}

fn windows_refusal(
    argv: &[String],
    context: &wefton_feature_ports::commands::GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    crate::n01_commands::linux_only(argv, context, out)
}
