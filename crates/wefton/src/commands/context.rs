use super::{GroupEntry, WindowsState};

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(crate::n01_commands::context_dispatch as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    GroupEntry {
        group: "context",
        linux,
        windows: Some(crate::n01_commands::context_dispatch),
        windows_state: WindowsState::Native,
    }
}
