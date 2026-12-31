use std::path::Path;

use super::{OwnerIdentity, OwnerState};

pub(super) fn platform_current_owner() -> Option<OwnerIdentity> {
    let pid = std::process::id();
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let start = proc_start_time(&text)?;
    Some(OwnerIdentity {
        pid,
        creation: start,
    })
}

fn platform_pid_absent(pid: u32) -> bool {
    !Path::new(&format!("/proc/{pid}")).exists()
}

pub(super) fn platform_process_creation(pid: u32) -> Option<u64> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    proc_start_time(&text)
}

#[cfg(unix)]
fn proc_start_time(stat: &str) -> Option<u64> {
    let end = stat.rfind(')')?;
    let mut fields = stat[end + 1..].split_whitespace();
    let start = fields.nth(19)?;
    start.parse::<u64>().ok().filter(|v| *v != 0)
}

#[cfg(not(unix))]
fn proc_start_time(_stat: &str) -> Option<u64> {
    None
}

pub(super) fn owner_state(owner: &OwnerIdentity) -> OwnerState {
    let text = std::fs::read_to_string(format!("/proc/{}/stat", owner.pid)).unwrap_or_default();
    if text.is_empty() {
        return if platform_pid_absent(owner.pid) {
            OwnerState::Dead
        } else {
            OwnerState::Unknown
        };
    }
    match proc_start_time(&text) {
        Some(start) if start == owner.creation => OwnerState::Live,
        Some(_) => OwnerState::Dead,
        None => OwnerState::Unknown,
    }
}
