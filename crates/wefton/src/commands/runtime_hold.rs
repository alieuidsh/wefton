use super::{GroupEntry, WindowsState};

#[cfg(any(target_os = "linux", windows))]
#[path = "../runtime_hold_command.rs"]
pub mod runtime_hold_command;

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(runtime_hold_command::run as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    #[cfg(any(target_os = "linux", windows))]
    let windows = Some(runtime_hold_command::run as super::OutputHandler);
    #[cfg(not(any(target_os = "linux", windows)))]
    let windows = None;
    GroupEntry {
        group: "runtime-hold",
        linux,
        windows,
        windows_state: WindowsState::Native,
    }
}
