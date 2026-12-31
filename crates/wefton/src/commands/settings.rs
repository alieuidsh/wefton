//! `settings`: served on Linux.
use super::{GroupEntry, WindowsState};

#[cfg(target_os = "linux")]
#[path = "../settings_command.rs"]
mod settings_command;

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(settings_command::run as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    GroupEntry {
        group: "settings",
        linux,
        windows: None,
        windows_state: WindowsState::Pending("settings_linux_only"),
    }
}
