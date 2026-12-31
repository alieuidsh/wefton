use super::{GroupEntry, WindowsState};

#[cfg(target_os = "linux")]
use crate::n01_commands::fast_read;

#[cfg(target_os = "linux")]
#[path = "skill_linux.rs"]
mod skill_linux;

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(skill_linux::skill as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    GroupEntry {
        group: "skill",
        linux,
        windows: None,
        windows_state: WindowsState::Pending("not_registered"),
    }
}
