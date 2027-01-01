//! Sandbox limits shared helpers: find a live helper by its command line and
//! read its cgroup limits from /sys/fs/cgroup while it lives.
#![cfg(target_os = "linux")]

use std::time::Duration;
/// Only the `test-runtime` poll below stamps instants.
#[cfg(feature = "test-runtime")]
use std::time::Instant;

/// PIDs whose command line contains `needle`. Only the `test-runtime`
/// scoped-tools tests below poll for helpers.
#[cfg(feature = "test-runtime")]
pub(crate) fn pids_with_cmdline(needle: &str) -> Vec<u32> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return found;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Ok(pid) = name.to_string_lossy().parse::<u32>() else {
            continue;
        };
        if pid == std::process::id() {
            continue;
        }
        let Ok(line) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        if String::from_utf8_lossy(&line).contains(needle) {
            found.push(pid);
        }
    }
    found.sort_unstable();
    found
}

/// Poll until a process with `needle` in its command line exists, or the
/// timeout passes. Returns whatever matched (possibly empty). Only the
/// `test-runtime` scoped-tools tests below poll.
#[cfg(feature = "test-runtime")]
pub(crate) fn poll_for_cmdline(needle: &str, timeout: Duration) -> Vec<u32> {
    let end = Instant::now() + timeout;
    loop {
        let found = pids_with_cmdline(needle);
        if !found.is_empty() || Instant::now() >= end {
            return found;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The cgroup path plus numeric `memory.max` and `pids.max` of a live pid,
/// read from /sys/fs/cgroup. `None` when the process or its cgroup is gone.
pub(crate) fn cgroup_limits_of(pid: u32) -> Option<(String, Option<u64>, Option<u64>)> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    let line = text.lines().next()?;
    let relative = line.strip_prefix("0::")?.trim_start_matches('/');
    let dir = std::path::Path::new("/sys/fs/cgroup").join(relative);
    let number = |name: &str| {
        std::fs::read_to_string(dir.join(name))
            .ok()?
            .trim()
            .parse::<u64>()
            .ok()
    };
    Some((
        dir.display().to_string(),
        number("memory.max"),
        number("pids.max"),
    ))
}

/// Whether these bubblewrap arguments are a confined host git start:
/// the one bwrap without a scope. It unshares everything and guests
/// prlimit (the parser also guests prlimit, but never with
/// --unshare-all). Judged from one read: a short start may already be
/// gone before a second read.
pub(crate) fn is_host_git_bwrap(args: &[&[u8]]) -> bool {
    args.contains(&b"--unshare-all".as_slice())
        && args
            .windows(2)
            .any(|w| w[0] == b"--" && w[1] == b"/usr/bin/prlimit")
}

/// Whether these bubblewrap arguments are the backend preflight's own
/// question: `verify_bubblewrap` runs `/usr/bin/true` in a minimal
/// sandbox to prove the backend works before a turn starts. Nothing of
/// an agent or a project runs inside, so it carries no scope and no
/// filter; the sweep allows exactly this argv and nothing else unnamed.
/// The network may stay shared or not; both shapes are the same start.
pub(crate) fn is_preflight_bwrap(args: &[&[u8]]) -> bool {
    let program = args.first().is_some_and(|program| {
        program.split(|byte| *byte == b'/').next_back() == Some(b"bwrap".as_slice())
    });
    if !program {
        return false;
    }
    // A command line ends at a NUL, so the split leaves one empty tail
    // argument; the start is named by its real arguments only.
    let tail: Vec<&[u8]> = args[1..]
        .iter()
        .filter(|arg| !arg.is_empty())
        .copied()
        .collect();
    let tail: &[&[u8]] = &tail;
    const PLAIN: &[&[u8]] = &[
        b"--die-with-parent",
        b"--unshare-pid",
        b"--ro-bind",
        b"/",
        b"/",
        b"--dev",
        b"/dev",
        b"--proc",
        b"/proc",
        b"--",
        b"/usr/bin/true",
    ];
    const ISOLATED: &[&[u8]] = &[
        b"--die-with-parent",
        b"--unshare-pid",
        b"--ro-bind",
        b"/",
        b"/",
        b"--dev",
        b"/dev",
        b"--proc",
        b"/proc",
        b"--unshare-net",
        b"--",
        b"/usr/bin/true",
    ];
    tail == PLAIN || tail == ISOLATED
}

/// Fail unless the live pid sits in a sandbox scope of this product.
/// The path check keeps the test red even on a host that limits every
/// process (a container): sharing the host cgroup is not a sandbox.
/// Scope placement is asynchronous, so the read settles briefly before
/// it fails; the failure names the command line to identify the start.
pub(crate) fn assert_own_scope(pid: u32, what: &str) {
    let mut cgroup = String::new();
    for _ in 0..20 {
        if let Some((found, _, _)) = cgroup_limits_of(pid) {
            cgroup = found;
            if cgroup.contains("wefton-bwrap-") {
                return;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let line = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    panic!(
        "{what}: pid {pid} is not in a sandbox scope: {cgroup}: {}",
        String::from_utf8_lossy(&line).replace('\0', " ")
    );
}

/// Fail unless the live pid runs under a syscall filter:
/// /proc/<pid>/status `Seccomp: 2` (filter mode). Read on the guest
/// process itself, never on its bwrap parent, which waits unfiltered.
pub(crate) fn assert_seccomp_filtered(pid: u32, what: &str) {
    let text = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
    let mode = text
        .lines()
        .find_map(|line| line.strip_prefix("Seccomp:"))
        .map(str::trim);
    assert_eq!(
        mode,
        Some("2"),
        "{what}: pid {pid} runs without a syscall filter: Seccomp {mode:?}"
    );
}

/// Fail unless the recorded command line names a seccomp filter fd: a
/// `--seccomp <fd>` pair in its argv. Judged from the same read that
/// classified the pid: a short start may already be gone before a
/// second read. For bwrap parents, whose guest already ran away; the
/// guest read is `assert_seccomp_filtered`.
pub(crate) fn assert_seccomp_argv(args: &[&[u8]], what: &str) {
    let mut pairs = args.windows(2);
    assert!(
        pairs.any(|w| w[0] == b"--seccomp"
            && !w[1].is_empty()
            && w[1].iter().all(|b| b.is_ascii_digit())),
        "{what}: command line carries no --seccomp <fd>: {}",
        args.iter()
            .map(|arg| String::from_utf8_lossy(arg))
            .collect::<Vec<_>>()
            .join(" "),
    );
}

/// Fail unless the live pid sits in a cgroup with numeric memory and
/// process caps. A shared cgroup (`max`) or a missing file fails.
pub(crate) fn assert_scoped(pid: u32, what: &str) {
    let Some((cgroup, memory, pids)) = cgroup_limits_of(pid) else {
        panic!("{what}: pid {pid} or its cgroup is gone before it could be read");
    };
    assert!(
        memory.is_some_and(|max| max > 0),
        "{what}: pid {pid} cgroup {cgroup} has no memory.max limit"
    );
    assert!(
        pids.is_some_and(|max| max > 0),
        "{what}: pid {pid} cgroup {cgroup} has no pids.max limit"
    );
}

/// True when this host can start a real scoped sandbox: bwrap with user
/// namespaces plus a systemd user scope. Loud when the REAL-BWRAP job
/// requires it.
pub(crate) fn real_scoped_bwrap_or_skip(reason: &str) -> bool {
    if !std::path::Path::new("/usr/bin/bwrap").is_file() {
        return complain(format!("/usr/bin/bwrap is missing ({reason})"));
    }
    // The probe target is dynamically linked: like every real sandbox
    // here it needs the lib dirs, not just /usr and /bin.
    let probe = std::process::Command::new("/usr/bin/bwrap")
        .args([
            "--die-with-parent",
            "--unshare-pid",
            "--ro-bind-try",
            "/usr",
            "/usr",
            "--ro-bind-try",
            "/lib",
            "/lib",
            "--ro-bind-try",
            "/lib64",
            "/lib64",
            "--ro-bind-try",
            "/bin",
            "/bin",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--",
            "/bin/true",
        ])
        .output();
    match probe {
        Ok(output) if output.status.success() => {}
        Ok(output) => {
            let detail = String::from_utf8_lossy(&output.stderr);
            let detail = detail.trim().chars().take(200).collect::<String>();
            return complain(format!("bwrap namespaces unavailable ({reason}): {detail}"));
        }
        Err(error) => return complain(format!("bwrap probe did not run ({reason}): {error}")),
    }
    let limits = wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("1g", 128, 1.0);
    let Ok(limits) = limits else {
        return false;
    };
    if wefton_isolation_backends::bwrap_launch::Scope::detect(limits, Duration::from_secs(10))
        .is_err()
    {
        return complain(format!("systemd user scope unavailable ({reason})"));
    }
    true
}

fn complain(reason: String) -> bool {
    if std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some_and(|v| v == "1") {
        panic!("WEFTON_REQUIRE_REAL_BWRAP=1 but {reason}");
    }
    eprintln!("SKIP sandbox_limits real scoped bubblewrap: {reason}");
    false
}

pub(crate) fn skip_unmapped_root() -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(metadata) = std::fs::metadata("/usr") else {
        return false;
    };
    if metadata.uid() == 0 {
        return false;
    }
    let Ok(map) = std::fs::read_to_string("/proc/self/uid_map") else {
        return false;
    };
    map.lines().any(|line| {
        let mut fields = line.split_whitespace();
        match (fields.next(), fields.next()) {
            (Some(inside), Some(outside)) => inside != "0" || outside != "0",
            _ => false,
        }
    })
}
