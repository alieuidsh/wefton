use super::{GroupEntry, WindowsState};

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(crate::mcp_server_command::mcp_server as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    GroupEntry {
        group: "mcp-server",
        linux,
        windows: None,
        windows_state: WindowsState::Pending("not_registered"),
    }
}
