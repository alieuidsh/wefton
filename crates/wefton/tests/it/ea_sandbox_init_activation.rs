#[cfg(target_os = "linux")]
#[path = "support/sandbox_test_support.rs"]
mod sandbox_test_support;

#[cfg(target_os = "linux")]
use crate::harness::sandbox_skip::*;
#[cfg(target_os = "linux")]
#[test]
fn real_iso_ea_sandbox_init_activates() {
    if skip_unmapped_root() {
        return;
    }
    use std::time::Duration;
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_state_ports::store::StorePort;

    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    for name in ["podman", "bwrap"] {
        let path = bin.join(name);
        wefton_testkit::exec_fixture::write_executable(&path, b"#!/bin/sh\nexit 0\n", 0o755)
            .unwrap();
    }
    let data = root.path().join("data");
    let cwd = root.path().join("cwd");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&cwd).unwrap();
    let run = |actor: Option<&str>| {
        let mut command = wefton_testkit::command_from(std::env::current_exe().unwrap());
        command
            .env_clear()
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", root.path())
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("HOME", root.path())
            .current_dir(&cwd)
            .args([
                "--exact",
                "ea_sandbox_init_activation::sandbox_test_support::run",
                "--nocapture",
            ])
            .env("WEFTON_TEST_SANDBOX_DATA", &data);
        if let Some(actor) = actor {
            command.env("WEFTON_TEST_SANDBOX_ACTOR", actor);
        }
        command.output().unwrap()
    };
    let read = || {
        let store =
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: data.clone(),
                lock_timeout: Duration::from_secs(10),
                max_cache_bytes: 8 * 1024 * 1024,
            });
        store.get("effect-authorization", "current").unwrap()
    };
    assert!(!run(Some("agent:leader")).status.success());
    assert!(read().is_none());
    let plain = run(None);
    assert!(plain.status.success());
    assert!(String::from_utf8_lossy(&plain.stderr).contains("--actor human:"));
    assert!(read().is_none());
    let first = run(Some("human:test"));
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let record = read().expect("effect-authorization/current after init");
    assert_eq!(
        record.fields.get("authorizationRevision"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(1)))
    );
    assert!(run(Some("human:test")).status.success());
    assert_eq!(read().unwrap().version, record.version);
}
