use super::{GroupEntry, WindowsState};

#[path = "../message_command.rs"]
pub mod message_command;
#[cfg(any(target_os = "linux", windows))]
#[allow(missing_docs)]
#[path = "../message_resend.rs"]
mod message_resend;
#[cfg(any(target_os = "linux", windows))]
#[allow(missing_docs)]
#[path = "../message_send.rs"]
mod message_send;

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(message_command::run as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    #[cfg(any(target_os = "linux", windows))]
    let windows = Some(message_command::run as super::OutputHandler);
    #[cfg(not(any(target_os = "linux", windows)))]
    let windows = None;
    GroupEntry {
        group: "message",
        linux,
        windows,
        windows_state: WindowsState::Native,
    }
}
