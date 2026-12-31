use super::{GroupEntry, WindowsState};

#[path = "review_windows.rs"]
pub(crate) mod review_windows;

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(crate::n01_commands::imp::review as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    #[cfg(windows)]
    let windows = Some(crate::n01_commands::review_commands::review as super::OutputHandler);
    #[cfg(not(windows))]
    let windows = Some(review_windows::review_route as super::OutputHandler);
    GroupEntry {
        group: "review",
        linux,
        windows,
        windows_state: WindowsState::Native,
    }
}
