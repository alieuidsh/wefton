//! `api-route`: a person's API key and model route, Linux only.
use super::{GroupEntry, WindowsState};

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(crate::api_route_command::run as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    GroupEntry {
        group: "api-route",
        linux,
        windows: None,
        windows_state: WindowsState::Pending("linux_only"),
    }
}
