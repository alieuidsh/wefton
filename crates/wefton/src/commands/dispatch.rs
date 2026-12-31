use super::{GroupEntry, WindowsState};

#[cfg(target_os = "linux")]
#[path = "../dispatch_command.rs"]
pub mod dispatch_command;

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(dispatch_command::dispatch as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    GroupEntry {
        group: "dispatch",
        linux,
        windows: None,
        windows_state: WindowsState::Pending("linux_only"),
    }
}
