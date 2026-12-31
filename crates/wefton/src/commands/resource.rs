use super::{GroupEntry, WindowsState};

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(crate::context_command::resource_dispatch as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    GroupEntry {
        group: "resource",
        linux,
        windows: Some(crate::context_command::resource_dispatch),
        windows_state: WindowsState::Native,
    }
}
