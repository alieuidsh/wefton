#![cfg(target_os = "linux")]

#[test]
fn invalid_runtime_list_warns_without_failing_maintenance() {
    let data = tempfile::tempdir().unwrap();
    std::fs::write(data.path().join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    let source = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(source.path(), b"not an envelope").unwrap();
    let output = crate::harness::ext::wefton_command()
        .args([
            "maintenance",
            "--only",
            "prune",
            "--actor",
            "human:test",
            "--data-dir",
        ])
        .arg(data.path())
        .env(
            "WEFTON_RUNTIME_LIST_URL",
            format!("file://{}", source.path().display()),
        )
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("runtime_list_rejected"));
    assert!(!data.path().join("runtimes/runtime-list.json").exists());
}

#[test]
fn maintenance_cli_rejects_system_actor() {
    let data = tempfile::tempdir().unwrap();
    std::fs::write(data.path().join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    let output = crate::harness::ext::wefton_command()
        .args([
            "maintenance",
            "pass",
            "--actor",
            "system:maintenance",
            "--data-dir",
        ])
        .arg(data.path())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("leader_required"));
}
