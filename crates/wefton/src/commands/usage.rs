use super::{GroupEntry, WindowsState};

#[cfg(any(target_os = "linux", windows))]
#[path = "../usage_command.rs"]
pub mod usage_command;
#[cfg(target_os = "linux")]
#[path = "usage_linux.rs"]
mod usage_linux;
#[cfg(any(target_os = "linux", windows))]
#[path = "usage_windows.rs"]
mod usage_windows;

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(usage_linux::usage as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    #[cfg(any(target_os = "linux", windows))]
    let windows = Some(usage_windows::usage as super::OutputHandler);
    #[cfg(not(any(target_os = "linux", windows)))]
    let windows = None;
    GroupEntry {
        group: "usage",
        linux,
        windows,
        windows_state: WindowsState::Native,
    }
}
