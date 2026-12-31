//! Shared CLI spawner for integration tests.
//!
//! Every integration-test CLI spawn that does not test auto-start itself
//! forces the product's explicit auto-start switch off: an auto-started
//! runner daemon would otherwise outlive the test's temp dir under load
//! and its late first writes would recreate the removed tree. Tests that DO
//! test auto-start opt back in per command and guard the daemon they start
//! (see [`crate::RunnerStopGuard`]).
//!
//! This lives in the test kit (rather than the `it` harness) so test files
//! compiled into more than one test binary can use it too.

/// The product's explicit auto-start switch; `0` forces auto-start off.
pub const RUNNER_AUTO_START_ENV: &str = "WEFTON_RUNNER_AUTO_START";

/// Build a test's program start with the fixed test environment: its
/// language, locale, time zone, home, XDG folders, umask and `WEFTON_*`
/// variables are pinned (see [`crate::test_lang::pin_child_lang`]). A test
/// that checks another value names it on the command afterwards.
pub fn command_from(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    crate::test_lang::pin_child_lang(&mut command);
    // A driven wefton binary is built for tests (`test-key-end`), so every key
    // it stores ends by itself, even when the child is killed; a release build
    // honours no such switch.
    command
}

/// Build a wefton CLI command with runner auto-start forced off. Tests
/// that locate the binary at run time use this; tests compiled with
/// `CARGO_BIN_EXE_wefton` use the `it` harness `wefton_command` wrapper.
pub fn wefton_command_from(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    let mut command = command_from(program);
    command.env(RUNNER_AUTO_START_ENV, "0");
    // No test reaches a real download address; one that downloads names its own table.
    command.env("WEFTON_TEST_FETCH_TABLE", "loopback-only");
    command
}

/// Force runner auto-start off for a child, unless the caller already chose:
/// a test of auto-start sets the switch, or removes it, first. A command that
/// starts from an empty environment has lost the test process's own default,
/// so the shared runners of commands call this for every child.
pub fn pin_runner_auto_start(command: &mut std::process::Command) -> &mut std::process::Command {
    let chosen = command
        .get_envs()
        .any(|(key, _)| key == std::ffi::OsStr::new(RUNNER_AUTO_START_ENV));
    if !chosen {
        command.env(RUNNER_AUTO_START_ENV, "0");
    }
    command
}
