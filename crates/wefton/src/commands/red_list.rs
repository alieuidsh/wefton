use super::{GroupEntry, WindowsState};

/// `red-list` manages the user's own red-list entries in the machine-wide
/// data dir. It runs on the host on every platform: sandboxed agents are
/// refused by the command itself, and entries are plain paths or globs
/// stored the same way everywhere. Linux sandbox launches hide them;
/// Windows launches do not apply them yet.
pub(super) fn entry() -> GroupEntry {
    GroupEntry {
        group: "red-list",
        linux: Some(crate::red_list_command::run),
        windows: Some(crate::red_list_command::run),
        windows_state: WindowsState::Native,
    }
}
