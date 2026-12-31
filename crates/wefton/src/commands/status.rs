use super::{GroupEntry, WindowsState};

#[cfg(target_os = "linux")]
use crate::n01_commands::fast_read;

#[cfg(target_os = "linux")]
#[path = "status_linux.rs"]
mod status_linux;
#[path = "status_windows.rs"]
pub(crate) mod status_windows;

// Only an explicit scope selects the runner. A project default must
// leave the global status view intact.
fn runner_args(argv: &[String]) -> Option<Vec<String>> {
    argv.iter()
        .any(|word| word == "--project" || word.starts_with("--project="))
        .then(|| {
            std::iter::once("runner".to_owned())
                .chain(argv.iter().cloned())
                .collect()
        })
}

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(status_linux::status as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    GroupEntry {
        group: "status",
        linux,
        windows: Some(status_windows::status_check),
        windows_state: WindowsState::Native,
    }
}
