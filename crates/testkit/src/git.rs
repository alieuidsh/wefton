//! Build `git` commands that never schedule background maintenance.
//!
//! A test-spawned `git` that schedules auto-maintenance forks a detached
//! `git maintenance run --auto` grandchild. That grandchild keeps its
//! working directory busy after the test's temp dir is dropped, so every
//! git invocation in tests goes through this helper. The opt-out rides on
//! `-c` flags rather than `GIT_CONFIG_*` environment pairs: flags need no
//! `GIT_CONFIG_COUNT` index juggling, cannot clobber pairs the caller
//! already exported, and keep working where the rest of argv is
//! caller-controlled, because global flags stay valid ahead of any
//! subcommand. A caller `-c` for the same keys, appended later, still wins.

use std::ffi::OsStr;
use std::process::Command;

/// `-c` flags prepended to every git argv: no detached auto-maintenance,
/// no auto-gc. Splice these right after the constructor when a call site
/// builds on an existing [`Command`] instead of [`command`].
pub const OPT_OUT_ARGS: [&str; 4] = ["-c", "maintenance.auto=false", "-c", "gc.auto=0"];

/// `git` found via `PATH`, with the maintenance opt-out prepended.
pub fn command() -> Command {
    command_with("git")
}

/// `git` at an explicit program path, with the maintenance opt-out
/// prepended. For suites that locate their own git binary.
pub fn command_with(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    command.args(OPT_OUT_ARGS);
    command
}

/// Run `git` in `dir` with a fixed test identity, and return the trimmed standard output.
/// Panics when git fails. For unit tests in crates whose layer forbids naming
/// `std::process` directly.
pub fn run(dir: &std::path::Path, args: &[&str]) -> String {
    let output = command()
        .current_dir(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .expect("spawn git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// Write `bytes` to `path`, creating parent folders. For unit tests in crates whose
/// layer forbids naming `std::fs` directly.
pub fn write_file(path: &std::path::Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("fixture parent");
    }
    std::fs::write(path, bytes).expect("fixture file");
}

#[cfg(test)]
mod tests {
    #[test]
    fn helper_disables_maintenance_and_gc() {
        for (key, want) in [("maintenance.auto", "false"), ("gc.auto", "0")] {
            let output = super::command()
                .args(["config", "--get", key])
                .output()
                .expect("git config runs");
            assert!(
                output.status.success(),
                "git config --get {key} failed: {output:?}"
            );
            assert_eq!(
                String::from_utf8_lossy(&output.stdout).trim(),
                want,
                "opt-out for {key} did not take effect"
            );
        }
    }
}
