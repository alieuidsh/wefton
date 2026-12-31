use super::{GroupEntry, WindowsState};

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(crate::library_command::run as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    GroupEntry {
        group: "library",
        linux,
        windows: Some(crate::library_command::run),
        windows_state: WindowsState::Native,
    }
}
