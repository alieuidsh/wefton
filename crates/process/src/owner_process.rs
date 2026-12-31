use wefton_contracts::platform_records::PlatformDeadline;
use wefton_execution_ports::owner_process::OwnerProcessStatus;

pub fn start_identity(pid: u32) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
        let idx = stat.iter().rposition(|&b| b == b')')?;
        let rest = std::str::from_utf8(&stat[idx + 1..]).ok()?;
        let fields: Vec<_> = rest.split_whitespace().collect();
        let ticks = fields.get(19)?.parse::<u64>().ok()?;
        let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
        Some(format!("linux:{}:{ticks}", boot.trim()))
    }
    #[cfg(windows)]
    {
        Some(format!(
            "windows:{}",
            crate::win_process::identity::live_creation(pid).ok()??
        ))
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let time = crate::process_identity::query_process_start_time(pid)?;
        Some(format!(
            "unix-ms:{}",
            time.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis()
        ))
    }
}

pub(crate) fn probe(pid: u32, expected: &str, deadline: &PlatformDeadline) -> OwnerProcessStatus {
    if deadline.remaining_ms == 0
        || pid == 0
        || deadline
            .absolute_not_after_utc
            .is_some_and(|end| crate::wall_now() >= end)
    {
        return OwnerProcessStatus::Unconfirmed;
    }
    #[cfg(target_os = "linux")]
    {
        let started = std::time::Instant::now();
        let path = format!("/proc/{pid}/stat");
        let read = || match std::fs::read(&path) {
            Ok(_) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(OwnerProcessStatus::Dead),
            Err(_) => Err(OwnerProcessStatus::Unconfirmed),
        };
        if let Err(status) = read() {
            return status;
        }
        let actual = start_identity(pid);
        if started.elapsed().as_millis() >= u128::from(deadline.remaining_ms) {
            return OwnerProcessStatus::Unconfirmed;
        }
        if let Err(status) = read() {
            return status;
        }
        match actual {
            Some(actual) if actual == expected => OwnerProcessStatus::AliveMatch,
            Some(_) if valid_linux_identity(expected) => OwnerProcessStatus::IdentityMismatch,
            _ => OwnerProcessStatus::Unconfirmed,
        }
    }
    #[cfg(windows)]
    {
        match crate::win_process::identity::live_creation(pid) {
            Ok(None) => OwnerProcessStatus::Dead,
            Ok(Some(actual)) => match expected
                .strip_prefix("windows:")
                .and_then(|value| value.parse::<u64>().ok())
            {
                Some(value) if value == actual => OwnerProcessStatus::AliveMatch,
                Some(_) => OwnerProcessStatus::IdentityMismatch,
                None => OwnerProcessStatus::Unconfirmed,
            },
            Err(_) => OwnerProcessStatus::Unconfirmed,
        }
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = expected;
        OwnerProcessStatus::Unconfirmed
    }
}

#[cfg(target_os = "linux")]
fn valid_linux_identity(identity: &str) -> bool {
    let mut fields = identity.split(':');
    matches!((fields.next(), fields.next(), fields.next(), fields.next()),
        (Some("linux"), Some(boot), Some(ticks), None)
        if boot.len() == 36 && boot.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
            && ticks.parse::<u64>().is_ok())
}
