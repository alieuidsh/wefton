//! Process-liveness helpers for the in-sandbox desktop engine: read the
//! kernel's word for a pid (alive, executable, starttime identity) so the
//! worker can tell its own display's processes from recycled pids. The host
//! keeps no display state here: host `status` reads only the host's own
//! session record, never the agent's state folder.

/// Base name of the program a pid executes, from its executable link, if
/// readable. Zombies and the dead read as absent.
pub fn proc_exe_name(pid: u32) -> Option<String> {
    std::fs::read_link(format!("/proc/{pid}/exe"))
        .ok()
        .and_then(|exe| {
            exe.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
}

/// Kernel identity of a pid: `(comm, starttime_ticks)`, if the pid is alive
/// and readable.
pub fn proc_identity(pid: u32) -> Option<(String, u64)> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, rest) = status.rsplit_once(')')?;
    let mut fields = rest.split_whitespace();
    let _state = fields.next()?;
    // Field 22 (starttime): 19 fields remain before it (4..=22).
    let start = fields.nth(18)?.parse::<u64>().ok()?;
    let comm = std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .ok()?
        .trim()
        .to_owned();
    Some((comm, start))
}

/// `true` iff the pid is alive and still the recorded process (kernel
/// starttime match, plus the expected program name when given). Zombies
/// never verify: same starttime, but the session they served is gone.
pub fn pid_verified(
    pid: u32,
    starts: &std::collections::BTreeMap<u32, u64>,
    comm: Option<&str>,
) -> bool {
    if !pid_alive(pid) {
        return false;
    }
    let Some(expected) = starts.get(&pid) else {
        return false;
    };
    let Some((actual_comm, actual_start)) = proc_identity(pid) else {
        return false;
    };
    if actual_start != *expected {
        return false;
    }
    if let Some(comm) = comm
        && actual_comm != comm
    {
        return false;
    }
    true
}

/// `true` iff `/proc/<pid>` exists.
/// Whether the process is actually running. An unreaped zombie (same-process
/// start followed by stop, where the starter never waits) counts as dead:
/// it holds no display, serves no socket, and the session init reaps the
/// production shape where the starter exits right away.
pub fn pid_alive(pid: u32) -> bool {
    if std::fs::symlink_metadata(format!("/proc/{pid}")).is_err() {
        return false;
    }
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    stat.rsplit_once(')')
        .and_then(|(_, rest)| rest.split_whitespace().next())
        != Some("Z")
}

// These tests inspect Linux procfs process identities.
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn live_pid_with_wrong_starttime_is_not_verified() {
        // Our own test process is alive, but a record claiming a different
        // starttime for it must not verify (the PID-reuse shape).
        let me = std::process::id();
        assert!(pid_alive(me));
        let mut starts = std::collections::BTreeMap::new();
        starts.insert(me, u64::MAX);
        assert!(!pid_verified(me, &starts, None));
        assert!(!pid_verified(me, &std::collections::BTreeMap::new(), None));
        if let Some((comm, start)) = proc_identity(me) {
            starts.insert(me, start);
            assert!(pid_verified(me, &starts, None));
            assert!(pid_verified(me, &starts, Some(&comm)));
            assert!(!pid_verified(me, &starts, Some("definitely-not-this-comm")));
        }
    }

    #[test]
    fn proc_identity_reads_starttime_field_22() {
        // Regression: the parse once read vsize (field 23), which drifts as
        // a process runs, so verified kills sporadically skipped. Pin field
        // 22 independently, and require stability: our own starttime never
        // changes, while our vsize does the moment we allocate.
        let me = std::process::id();
        let stat = std::fs::read_to_string(format!("/proc/{me}/stat")).unwrap();
        let after = stat.rsplit_once(')').unwrap().1;
        let fields: Vec<&str> = after.split_whitespace().collect();
        let field_22: u64 = fields[19].parse().unwrap();
        let (comm, start) = proc_identity(me).unwrap();
        assert_eq!(start, field_22);
        assert!(!comm.is_empty());
        let _ballast = vec![0u8; 8_000_000];
        let (_, again) = proc_identity(me).unwrap();
        assert_eq!(start, again, "identity must not drift with allocation");
    }
}
