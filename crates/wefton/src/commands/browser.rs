//! `wefton browser open|snap|find|act|shot|close|batch` and its
//! Windows refusal for this slice.
use super::{GroupEntry, WindowsState};

#[cfg(target_os = "linux")]
#[path = "browser_linux.rs"]
mod browser_linux;

#[cfg(target_os = "linux")]
pub(crate) use browser_linux::in_sandbox as run_in_sandbox;

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(browser_linux::browser as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    GroupEntry {
        group: "browser",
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
