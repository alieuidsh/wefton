//! Sandbox limits part 1, red first: the isolated code-index parser child
//! runs in a scoped sandbox. A stand-in parser stays alive long enough to
//! read its cgroup limits from /sys/fs/cgroup.
#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::time::{Duration, Instant};
use wefton_code_index::bounds::IndexBounds;
use wefton_code_index::parser_child::ChildParserRunner;

use crate::bwrap_probe;
use crate::support::ScratchDir;

/// A stand-in parser: stays alive for the cgroup read, then exits.
const STUB: &str = "#!/bin/sh\nsleep 5\nexit 0\n";

fn pids_with_cmdline(needle: &str) -> Vec<u32> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return found;
    };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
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

fn cgroup_of(pid: u32) -> Option<(String, Option<u64>, Option<u64>)> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    let relative = text
        .lines()
        .next()?
        .strip_prefix("0::")?
        .trim_start_matches('/');
    let dir = Path::new("/sys/fs/cgroup").join(relative);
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

fn scope_available() -> bool {
    let Ok(limits) =
        wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("1g", 128, 1.0)
    else {
        return false;
    };
    if wefton_isolation_backends::bwrap_launch::Scope::detect(limits, Duration::from_secs(10))
        .is_err()
    {
        if std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some_and(|v| v == "1") {
            panic!("WEFTON_REQUIRE_REAL_BWRAP=1 but no systemd user scope");
        }
        eprintln!("SKIP sandbox_limits parser scope: no systemd user scope");
        return false;
    }
    true
}

#[test]
fn real_iso_sandbox_limits_parser_child_runs_in_a_scoped_sandbox() {
    if !bwrap_probe::available() || !scope_available() {
        return;
    }
    assert!(Path::new("/usr/bin/prlimit").is_file());
    let dir = ScratchDir::new("sandbox_limits-parser");
    let root = dir.path.canonicalize().unwrap();
    let stub = root.join("parser-stub");
    std::fs::write(&stub, STUB).unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let bounds = IndexBounds::default();
    let runner = ChildParserRunner {
        child_exe: stub.clone(),
        child_args: Vec::new(),
        isolate_network: true,
        per_file_timeout: Duration::from_secs(30),
        child_mem_bytes: bounds.max_parser_child_mem_bytes,
        max_nesting: bounds.max_parser_nesting,
        grammar_version: "v1".to_string(),
    };
    let worker = std::thread::spawn(move || {
        runner.parse_isolated_with_bins_and_deadline(
            "x.rs",
            b"fn a() {}",
            Path::new("/usr/bin/bwrap"),
            Path::new("/usr/bin/prlimit"),
            None,
        )
    });
    let marker = root.to_string_lossy().into_owned();
    // The launcher starts in the caller's group and moves itself into the
    // scope: a busy host shows it before the move. Wait for the move, and
    // below judge what was there last.
    let end = Instant::now() + Duration::from_secs(20);
    let mut found = Vec::new();
    while Instant::now() < end {
        let now = pids_with_cmdline(&marker);
        if !now.is_empty() {
            let scoped = now.iter().all(|pid| {
                cgroup_of(*pid).is_some_and(|(cgroup, _, _)| cgroup.contains("wefton-bwrap-"))
            });
            found = now;
            if scoped {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!found.is_empty(), "the parser child never appeared");
    for pid in &found {
        let Some((cgroup, memory, pids)) = cgroup_of(*pid) else {
            panic!("parser child {pid} is gone before its cgroup could be read");
        };
        assert!(
            cgroup.contains("wefton-bwrap-"),
            "parser child {pid} is not in a sandbox scope: {cgroup}"
        );
        assert!(
            memory.is_some_and(|max| max > 0),
            "parser child {pid} cgroup {cgroup} has no memory.max limit"
        );
        assert!(
            pids.is_some_and(|max| max > 0),
            "parser child {pid} cgroup {cgroup} has no pids.max limit"
        );
        let line = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let args: Vec<&[u8]> = line.split(|byte| *byte == 0).collect();
        assert!(
            args.windows(2).any(|w| w[0] == b"--seccomp"
                && !w[1].is_empty()
                && w[1].iter().all(|b| b.is_ascii_digit())),
            "parser child {pid} carries no --seccomp <fd>: {}",
            String::from_utf8_lossy(&line).replace('\0', " ")
        );
    }
    let _ = worker.join().unwrap();
}
