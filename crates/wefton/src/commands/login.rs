use super::{GroupEntry, WindowsState};

pub(super) fn entry() -> GroupEntry {
    #[cfg(windows)]
    let windows = Some(crate::n01_commands::windows_login_command::run as super::OutputHandler);
    #[cfg(not(windows))]
    let windows = None;
    #[cfg(not(windows))]
    let linux = Some(crate::login_command::run as super::OutputHandler);
    #[cfg(windows)]
    let linux = None;
    GroupEntry {
        group: "login",
        linux,
        windows,
        windows_state: WindowsState::Native,
    }
}
