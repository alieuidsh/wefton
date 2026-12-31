use super::{GroupEntry, WindowsState};

/// `scorecard` ships one handler on both targets: the runner reads the
/// same host run turn records on Linux and on Windows, so a field that
/// cannot be filled names its reason instead of printing null.
pub(super) fn entry() -> GroupEntry {
    GroupEntry {
        group: "scorecard",
        linux: Some(crate::n01_commands::scorecard_status::run),
        windows: Some(crate::n01_commands::scorecard_status::run),
        windows_state: WindowsState::Native,
    }
}
