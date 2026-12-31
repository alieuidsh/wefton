use super::{GroupEntry, WindowsState};

#[cfg(any(target_os = "linux", windows))]
#[path = "../wait_command.rs"]
pub mod wait_command;

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(wait_command::run as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    #[cfg(any(target_os = "linux", windows))]
    let windows = Some(wait_command::run as super::OutputHandler);
    #[cfg(not(any(target_os = "linux", windows)))]
    let windows = None;
    GroupEntry {
        group: "wait",
        linux,
        windows,
        windows_state: WindowsState::Native,
    }
}
