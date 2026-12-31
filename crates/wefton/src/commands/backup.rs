//! `backup`: the handler is supplied by the binary (`installed(backup, task)`).
use super::{GroupEntry, WindowsState};

pub(super) fn entry() -> GroupEntry {
    GroupEntry {
        group: "backup",
        linux: None,
        windows: None,
        windows_state: WindowsState::Native,
    }
}
