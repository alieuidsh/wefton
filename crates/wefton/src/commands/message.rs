use super::{GroupEntry, WindowsState};

#[cfg(any(target_os = "linux", windows))]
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

// Both normal test hosts enable every module. Check the declarations
// too, since the dispatcher needs both siblings on every compilation
// target where it is present.
#[test]
fn message_modules_share_the_same_targets() {
    let declarations = include_str!("message.rs")
        .split("pub(super) fn entry")
        .next()
        .unwrap();
    for module in ["message_command", "message_resend", "message_send"] {
        let name = format!("mod {module}");
        let (before, _) = declarations.split_once(&name).unwrap();
        let attributes = before.rsplit(';').next().unwrap();
        assert!(
            attributes.contains(r#"#[cfg(any(target_os = "linux", windows))]"#),
            "{module}"
        );
    }
}
