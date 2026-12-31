//! `task`: the handler is supplied by the binary (`installed(backup, task)`).
use super::{GroupEntry, WindowsState};

#[cfg(any(target_os = "linux", windows))]
#[path = "../worker_cli_wire.rs"]
pub mod worker_cli_wire;

pub(super) fn entry() -> GroupEntry {
    GroupEntry {
        group: "task",
        linux: None,
        windows: None,
        windows_state: WindowsState::Native,
    }
}
