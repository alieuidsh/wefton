use super::{GroupEntry, WindowsState};

#[cfg(any(target_os = "linux", windows))]
#[path = "../maintenance_command.rs"]
pub mod maintenance_command;

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(maintenance_command::maintenance as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    #[cfg(any(target_os = "linux", windows))]
    let windows = Some(maintenance_command::maintenance as super::OutputHandler);
    #[cfg(not(any(target_os = "linux", windows)))]
    let windows = None;
    GroupEntry {
        group: "maintenance",
        linux,
        windows,
        windows_state: WindowsState::Native,
    }
}
