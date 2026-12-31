use super::{GroupEntry, WindowsState};

#[cfg(target_os = "linux")]
use crate::n01_commands::setup_real;

#[cfg(target_os = "linux")]
#[path = "setup_linux.rs"]
mod setup_linux;

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(setup_linux::setup as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    GroupEntry {
        group: "setup",
        linux,
        windows: Some(crate::win_check::setup_check),
        windows_state: WindowsState::Native,
    }
}
