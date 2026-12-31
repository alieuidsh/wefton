use super::{GroupEntry, WindowsState};

/// `home` opens and closes home paths for sandboxed agents. It runs on the
/// host; sandboxed agents are refused by the command itself.
pub(super) fn entry() -> GroupEntry {
    GroupEntry {
        group: "home",
        linux: Some(crate::home_openings::run),
        windows: Some(crate::home_openings::run),
        windows_state: WindowsState::Native,
    }
}
