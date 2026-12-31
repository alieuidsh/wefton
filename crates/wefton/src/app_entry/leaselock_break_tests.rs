//! The isolated probes start the installed CLI
//! without the run lock.
//!
//! `version_line` (and its siblings `schema_files`, `help_surface`,
//! `agy_login_status`, `community_command`) exec the admitted vendor
//! binary in bubblewrap directly, without taking the install's shared
//! lock, while an uninstall, fetch or remove takes the same byte
//! exclusive. A probe during an exclusive use must wait out the lock
//! and then be busy; today it runs the CLI unprotected. Repair: wrap
//! the probe where the data dir and runtime are known
//! ([`LockedIsolatedLaunch`]) and hold the shared lock around the run,
//! like the sign-in health probe does.

use super::LockedIsolatedLaunch;
use super::*;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

#[test]
fn break_version_probe_is_busy_while_a_switch_holds_the_install() {
    use super::super::runtime_test_support::{bwrap_path, bwrap_unavailable};
    if bwrap_unavailable() {
        eprintln!("SKIP: no working bwrap on this host");
        return;
    }
    let bwrap = bwrap_path();
    let dir = tempfile::tempdir().unwrap();
    // A fake installed CLI, not a real vendor program: prints one line.
    let fixture = dir.path().join("codex");
    let script = b"#!/bin/sh\necho codex-cli 9.9.9-break\n";
    std::fs::write(&fixture, script).unwrap();
    std::fs::set_permissions(&fixture, std::fs::Permissions::from_mode(0o755)).unwrap();
    let digest: String = {
        use sha2::Digest;
        sha2::Sha256::digest(script)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    };
    let launch = super::super::host_admission::AdmittedCandidate::new(
        fixture.clone(),
        fixture.to_str().unwrap().to_owned(),
        digest.clone(),
        None,
    );
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let probe = LockedIsolatedLaunch::wrap(
        Arc::new(BubblewrapRuntimeLaunch::new(
            bwrap,
            dir.path().join("scratch"),
        )),
        data.clone(),
        "openai.codex".to_owned(),
    );
    // Sanity first: without an exclusive use in flight the probe runs the binary.
    let line = probe
        .version_line(&launch, Duration::from_secs(15))
        .expect("the probe runs without a switch in flight");
    assert!(
        line.contains("9.9.9-break"),
        "the probe ran the fixture: {line:?}"
    );

    // An exclusive use in flight holds the install: the probe must not
    // start the CLI.
    let install = format!("host-{digest}");
    let _switch = wefton_host_state::run_locks::take_exclusive(
        &data,
        &wefton_host_state::run_locks::run_key("openai.codex", &install),
    )
    .unwrap();
    assert!(
        probe
            .version_line(&launch, Duration::from_secs(15))
            .is_err(),
        "the probe must be busy while a switch holds the install"
    );
}
