//! `find` and `index` command groups (host debug surface). The names that
//! overlapped with them are not offered: document search is `library find`
//! on the host and `wefton_search` for agents.
use super::{GroupEntry, WindowsState};

pub(super) fn entries() -> [GroupEntry; 2] {
    [
        GroupEntry {
            group: "find",
            linux: Some(crate::code_index_command::find_run),
            windows: None,
            windows_state: WindowsState::Pending("not_registered"),
        },
        GroupEntry {
            group: "index",
            linux: Some(crate::code_index_command::index_run),
            windows: None,
            windows_state: WindowsState::Pending("not_registered"),
        },
    ]
}
