use super::{GroupEntry, WindowsState};

#[cfg(any(target_os = "linux", windows))]
#[path = "leader_linux.rs"]
mod leader_linux;
#[cfg(not(windows))]
#[path = "leader_windows.rs"]
pub(crate) mod leader_windows;

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(leader_linux::leader as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    #[cfg(windows)]
    let windows = Some(leader_linux::leader as super::OutputHandler);
    #[cfg(not(windows))]
    let windows = Some(leader_windows::leader_route as super::OutputHandler);
    GroupEntry {
        group: "leader",
        linux,
        windows,
        windows_state: WindowsState::Native,
    }
}
