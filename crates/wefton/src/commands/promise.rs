use super::{GroupEntry, WindowsState};

#[cfg(any(target_os = "linux", windows))]
#[path = "../promise_command.rs"]
mod command;

pub(super) fn entry() -> GroupEntry {
    #[cfg(any(target_os = "linux", windows))]
    let handler = Some(command::run as super::OutputHandler);
    #[cfg(not(any(target_os = "linux", windows)))]
    let handler = None;
    GroupEntry {
        group: "promise",
        linux: handler,
        windows: handler,
        windows_state: WindowsState::Native,
    }
}
