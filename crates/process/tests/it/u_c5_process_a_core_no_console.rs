trait SafeValue<T> {
    fn safe(self) -> T;
}

impl<T, E> SafeValue<T> for Result<T, E> {
    fn safe(self) -> T {
        match self {
            Ok(value) => value,
            Err(_) => panic!("fixture operation failed"),
        }
    }
}

impl<T> SafeValue<T> for Option<T> {
    fn safe(self) -> T {
        match self {
            Some(value) => value,
            None => panic!("fixture value missing"),
        }
    }
}

use std::process::Command;

use wefton_process::core_no_console::{apply_no_console, no_console_creation_flags};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn windows_flag() -> u32 {
    if cfg!(windows) { CREATE_NO_WINDOW } else { 0 }
}

fn exit_seven_command() -> Command {
    if cfg!(windows) {
        let mut command = Command::new("cmd");
        command.args(["/c", "exit 7"]);
        command
    } else {
        let mut command = Command::new("sh");
        command.args(["-c", "exit 7"]);
        command
    }
}

#[test]
fn f24_flags_default_hide_the_console() {
    assert_eq!(
        no_console_creation_flags(None),
        windows_flag(),
        "default CREATE_NO_WINDOW flag"
    );
}

#[test]
fn f24_flags_explicit_false_is_not_overridden() {
    assert_eq!(no_console_creation_flags(Some(false)), 0);
}

#[test]
fn f24_flags_explicit_true_hides_the_console() {
    assert_eq!(no_console_creation_flags(Some(true)), windows_flag());
}

#[test]
fn f24_apply_hides_console_window_on_windows() {
    if cfg!(windows) {
        let probe = r#"Add-Type -Namespace W -Name N -MemberDefinition '[DllImport("kernel32.dll")] public static extern System.IntPtr GetConsoleWindow(); [DllImport("user32.dll")] public static extern bool IsWindowVisible(System.IntPtr h);'; $h=[W.N]::GetConsoleWindow(); if ($h -eq [System.IntPtr]::Zero) { 'NOWINDOW' } elseif ([W.N]::IsWindowVisible($h)) { 'VISIBLE' } else { 'HIDDEN' }"#;
        let mut command = Command::new("powershell.exe");
        command.args(["-NoProfile", "-NonInteractive", "-Command", probe]);
        apply_no_console(&mut command, None);
        let output = command.output().safe();
        let reported = String::from_utf8_lossy(&output.stdout).trim().to_string();
        assert!(
            matches!(reported.as_str(), "NOWINDOW" | "HIDDEN"),
            "console probe reported unexpected visibility"
        );
    } else {
        let mut command = exit_seven_command();
        apply_no_console(&mut command, None);
        assert_eq!(command.status().safe().code(), Some(7));
    }
}

#[test]
fn f24_apply_keeps_child_exit_code() {
    let mut command = exit_seven_command();
    apply_no_console(&mut command, None);
    let status = command.status().safe();
    assert_eq!(status.code(), Some(7));
}

#[test]
fn apply_explicit_true_keeps_exit_code() {
    let mut command = exit_seven_command();
    apply_no_console(&mut command, Some(true));
    let status = command.status().safe();
    assert_eq!(status.code(), Some(7));
}

fn d9_command_program(program: &str) -> bool {
    let mut command = Command::new(program);
    apply_no_console(&mut command, None);
    command.get_program() == std::ffi::OsStr::new(program)
}

#[test]
fn edge_d9_command_empty_program() {
    assert!(d9_command_program(""));
}
#[test]
fn edge_d9_command_space_program() {
    assert!(d9_command_program(" "));
}
#[test]
fn edge_d9_command_unicode_program() {
    assert!(d9_command_program("資料"));
}
#[test]
fn edge_d9_command_empty_arguments() {
    let mut command = Command::new("fixture");
    apply_no_console(&mut command, None);
    assert_eq!(command.get_args().count(), 0);
}
#[test]
fn edge_d9_command_duplicate_arguments() {
    let mut command = Command::new("fixture");
    command.args(["same", "same"]);
    apply_no_console(&mut command, None);
    assert_eq!(command.get_args().count(), 2);
}
#[test]
fn edge_d9_command_missing_env() {
    let mut command = Command::new("fixture");
    apply_no_console(&mut command, None);
    assert_eq!(command.get_envs().count(), 0);
}
#[test]
fn edge_d9_command_extra_env() {
    let mut command = Command::new("fixture");
    command.env("D9", "x");
    apply_no_console(&mut command, None);
    assert_eq!(command.get_envs().count(), 1);
}
