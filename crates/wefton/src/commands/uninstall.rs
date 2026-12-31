//! `uninstall`: offered on Linux; not on Windows yet.
use super::{GroupEntry, WindowsState};

pub(super) fn entry() -> GroupEntry {
    #[cfg(not(windows))]
    let linux = Some(crate::uninstall_command::run as super::OutputHandler);
    #[cfg(windows)]
    let linux = None;
    GroupEntry {
        group: "uninstall",
        linux,
        windows: None,
        windows_state: WindowsState::NotOffered,
    }
}
