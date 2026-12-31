//! `models`: served on Linux.
use super::{GroupEntry, WindowsState};

#[cfg(target_os = "linux")]
#[path = "../models_command.rs"]
mod models_command;

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(models_command::run as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    GroupEntry {
        group: "models",
        linux,
        windows: None,
        windows_state: WindowsState::Pending("models_linux_only"),
    }
}
