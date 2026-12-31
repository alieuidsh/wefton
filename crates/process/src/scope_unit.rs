//! The unit of one systemd scope after it ended. A scope started without
//! `--collect` stays listed when the kernel ended it for memory: the manager
//! still says why. Whoever reads that clears the unit at once; units whose
//! process ended before it could read them are cleared at the next start or
//! maintenance pass. Only units with this product's own name are touched.

use crate::bounded::{BoundedSpec, BoundedStdin, run_bounded};
use crate::space_observe::SCOPE_UNIT_PREFIX;
use std::path::Path;
use std::time::{Duration, Instant};

const SYSTEMCTL: &str = "/usr/bin/systemctl";

/// How long to wait for the manager to notice an ended scope.
const SETTLE: Duration = Duration::from_secs(2);

/// Why a scope ended, as far as the manager says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitEnd {
    /// The kernel ended it for its memory limit.
    MemoryKill,
    /// It ended for another reason, or by itself.
    Other,
    /// No manager, no `Result`, or no answer in time: the reason is not
    /// known. Never read this as an ordinary exit.
    Unreadable,
}

/// True for a unit name (without `.scope`) this product makes:
/// `wefton-bwrap-<owner pid>-...`.
pub fn is_own_unit(unit: &str) -> bool {
    unit.len() <= 128
        && unit.strip_prefix(SCOPE_UNIT_PREFIX).is_some_and(|rest| {
            !rest.is_empty()
                && rest
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        })
}

fn own_scope(scoped: &str) -> bool {
    scoped.strip_suffix(".scope").is_some_and(is_own_unit)
}

#[allow(unsafe_code)]
fn systemctl(program: &str, args: &[&str]) -> Option<String> {
    if !Path::new(program).is_file() {
        return None;
    }
    // SAFETY: geteuid only reads the process credential.
    let runtime = format!("/run/user/{}", unsafe { libc::geteuid() });
    let outcome = run_bounded(BoundedSpec {
        program: program.into(),
        args: std::iter::once("--user")
            .chain(args.iter().copied())
            .map(str::to_owned)
            .collect(),
        env: [("XDG_RUNTIME_DIR".into(), runtime)].into(),
        cwd: "/".into(),
        stdin: BoundedStdin::Null,
        timeout: Duration::from_secs(5),
        cleanup: Duration::from_secs(2),
        max_output: 64 * 1024,
        stdout_cap: 64 * 1024,
        stderr_cap: 4096,
        appcontainer_sid: None,
    });
    if outcome.timed_out || outcome.exit_code() != Some(0) {
        return None;
    }
    String::from_utf8(outcome.stdout).ok()
}

/// Forget one failed unit (`<name>.scope`) of ours. Never stops anything.
pub fn reset_failed(scoped: &str) {
    if own_scope(scoped) {
        let _ = systemctl(SYSTEMCTL, &["reset-failed", scoped]);
    }
}

/// Wait briefly for the manager to see the ended scope, read why it ended,
/// and clear it. Call only for a scope whose processes are gone or going.
pub fn settle(scoped: &str) -> UnitEnd {
    settle_with(SYSTEMCTL, scoped)
}

fn settle_with(program: &str, scoped: &str) -> UnitEnd {
    if !own_scope(scoped) {
        return UnitEnd::Unreadable;
    }
    let until = Instant::now() + SETTLE;
    loop {
        let Some(text) = systemctl(
            program,
            &[
                "show",
                "--property=Result",
                "--property=ActiveState",
                scoped,
            ],
        ) else {
            return UnitEnd::Unreadable;
        };
        let value = |key: &str| text.lines().find_map(|line| line.strip_prefix(key));
        let state = value("ActiveState=");
        if matches!(state, Some("failed" | "inactive")) {
            let end = match value("Result=") {
                Some("oom-kill") => UnitEnd::MemoryKill,
                Some(result) if !result.is_empty() => UnitEnd::Other,
                _ => UnitEnd::Unreadable,
            };
            if state == Some("failed") {
                let _ = systemctl(program, &["reset-failed", scoped]);
            }
            return end;
        }
        if Instant::now() >= until {
            return UnitEnd::Unreadable;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Clear failed units of ours left by a process that no longer lives. The
/// owner is the process id in the name; units of a live process are left.
pub fn sweep_dead_units() {
    let pattern = format!("{SCOPE_UNIT_PREFIX}*.scope");
    let Some(text) = systemctl(
        SYSTEMCTL,
        &[
            "list-units",
            "--state=failed",
            "--plain",
            "--full",
            "--no-legend",
            &pattern,
        ],
    ) else {
        return;
    };
    for scoped in text
        .lines()
        .filter_map(|line| line.split_whitespace().next())
    {
        let owner = scoped
            .strip_prefix(SCOPE_UNIT_PREFIX)
            .and_then(|rest| rest.split('-').next())
            .and_then(|pid| pid.parse::<u32>().ok());
        if owner.is_some_and(|pid| !Path::new(&format!("/proc/{pid}")).exists()) {
            reset_failed(scoped);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_manager_without_an_answer_is_not_an_ordinary_end() {
        let scoped = "wefton-bwrap-1-1-a.scope";
        assert_eq!(
            settle_with("/nonexistent/systemctl", scoped),
            UnitEnd::Unreadable
        );
        // Answers, but knows no `Result`.
        let dir = std::env::temp_dir().join(format!("wefton-unit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("systemctl");
        std::fs::write(&fake, "#!/bin/sh\necho ActiveState=inactive\n").unwrap();
        std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .unwrap();
        assert_eq!(
            settle_with(fake.to_str().unwrap(), scoped),
            UnitEnd::Unreadable
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    fn user(program: &str, args: &[&str]) -> std::process::Output {
        std::process::Command::new(program)
            .arg("--user")
            .args(args)
            .output()
            .expect(program)
    }

    /// Start a scope named for `owner`, let the kernel end it for memory,
    /// and leave it listed as failed.
    fn failed_unit(owner: u32, index: u32) -> String {
        let unit = format!(
            "{SCOPE_UNIT_PREFIX}{owner}-{index}-cap{}",
            std::process::id()
        );
        let name = format!("--unit={unit}");
        user(
            "/usr/bin/systemd-run",
            &[
                "--scope",
                "--quiet",
                &name,
                "--property=MemoryMax=32M",
                "--property=MemorySwapMax=0",
                "--property=OOMPolicy=kill",
                "--",
                "/bin/sh",
                "-c",
                "x=aaaaaaaaaaaaaaaa; while :; do x=\"$x$x\"; done",
            ],
        );
        format!("{unit}.scope")
    }

    fn is_failed(scoped: &str) -> bool {
        for _ in 0..100 {
            if user("/usr/bin/systemctl", &["is-failed", scoped])
                .status
                .success()
            {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn real_iso_units_of_twenty_killed_owners_are_gone_after_one_pass() {
        if !std::process::Command::new("/usr/bin/systemd-run")
            .args(["--user", "--scope", "--quiet", "true"])
            .status()
            .is_ok_and(|status| status.success())
        {
            eprintln!("SKIP unit cap: no user scope on this host");
            return;
        }
        let mut left = Vec::new();
        for index in 0..20 {
            // The owner stands for a wefton process: it is killed before it
            // could read its unit.
            let mut owner = std::process::Command::new("/bin/sleep")
                .arg("60")
                .spawn()
                .expect("owner");
            let scoped = failed_unit(owner.id(), index);
            assert!(is_failed(&scoped), "setup left {scoped} failed");
            owner.kill().expect("kill the owner");
            owner.wait().expect("reap the owner");
            left.push(scoped);
        }
        let live = failed_unit(std::process::id(), 99);
        assert!(is_failed(&live), "setup left {live} failed");
        sweep_dead_units();
        let still: Vec<&String> = left
            .iter()
            .filter(|scoped| {
                user("/usr/bin/systemctl", &["is-failed", scoped])
                    .status
                    .success()
            })
            .collect();
        let kept = user("/usr/bin/systemctl", &["is-failed", &live])
            .status
            .success();
        reset_failed(&live);
        assert!(still.is_empty(), "left after the pass: {still:?}");
        assert!(kept, "the unit of a live owner is not the pass's to clear");
    }
}
