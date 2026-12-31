use super::{GroupEntry, WindowsState};

#[cfg(target_os = "linux")]
use crate::n01_commands::project_limits_command;

#[cfg(any(target_os = "linux", windows))]
#[path = "project_open.rs"]
mod project_open;

#[cfg(target_os = "linux")]
#[path = "project_linux.rs"]
pub(crate) mod project_linux;
#[path = "project_windows.rs"]
pub(crate) mod project_windows;

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(project_linux::project as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    GroupEntry {
        group: "project",
        linux,
        windows: Some(project_windows::project_route),
        windows_state: WindowsState::Pending("linux_only"),
    }
}
