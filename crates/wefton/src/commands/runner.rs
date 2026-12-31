use super::{GroupEntry, WindowsState};

#[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
#[path = "../runner_board.rs"]
pub(crate) mod runner_board;

#[cfg(all(target_os = "linux", feature = "stall-zero-c"))]
#[path = "../runner_board_ext.rs"]
pub(crate) mod runner_board_ext;

#[cfg(all(target_os = "linux", feature = "stall-zero-b"))]
#[path = "../runner_watchdog.rs"]
pub(crate) mod runner_watchdog;

#[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
#[path = "../runner_command.rs"]
pub mod runner_command;

#[path = "runner_windows.rs"]
pub(crate) mod runner_windows;

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(runner_command::runner as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    GroupEntry {
        group: "runner",
        linux,
        windows: Some(runner_windows::runner_route),
        // `runner run` and `runner status` are served on Windows; `start`,
        // `stop` and `watchdog` still answer `linux_only`.
        windows_state: WindowsState::Pending("linux_only"),
    }
}

fn machine_concurrency(mib: u64, cpus: u32) -> u64 {
    (mib / 2048).min(u64::from(cpus)).clamp(4, 64)
}

pub(crate) fn concurrency(_caps: &wefton_foundation::core_error::JsonValue) -> (u64, &'static str) {
    #[cfg(target_os = "linux")]
    if let n @ 1..=100 = runner_command::runner_cap(_caps, "maxConcurrent", 0) {
        return (n, "project");
    }
    if cfg!(windows) {
        return (1, "Windows data-root scope");
    }
    let mib = crate::app_entry::meaning_detect::detect_total_memory_mb().unwrap_or(0);
    let cpus = wefton_foundation::fs_probe::host_logical_cpus();
    (machine_concurrency(mib, cpus), "machine")
}

#[test]
fn manyseats_machine_bounds() {
    let cases = [(8, 4), (16, 8), (128, 32), (1, 1), (256, 128), (20, 32)];
    assert_eq!(
        cases.map(|(gib, cpus)| machine_concurrency(gib * 1024, cpus)),
        [4, 8, 32, 4, 64, 10]
    );
}
