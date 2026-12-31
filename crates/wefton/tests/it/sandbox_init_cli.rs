#[cfg(target_os = "linux")]
#[path = "support/sandbox_test_support.rs"]
mod sandbox_test_support;

#[cfg(target_os = "linux")]
use crate::harness::sandbox_skip::skip_unmapped_root;

#[cfg(target_os = "linux")]
#[test]
fn real_iso_sandbox_init_creates_config_and_rejects_bad_input() {
    if skip_unmapped_root() {
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let podman = bin.join("podman");
    let bwrap = bin.join("bwrap");
    wefton_testkit::exec_fixture::write_executable(&podman, b"#!/bin/sh\nexit 0\n", 0o755).unwrap();
    wefton_testkit::exec_fixture::write_executable(&bwrap, b"#!/bin/sh\nexit 0\n", 0o755).unwrap();
    let data = root.path().join("data");
    let cwd = root.path().join("cwd");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&cwd).unwrap();
    let run = || {
        wefton_testkit::command_from(std::env::current_exe().unwrap())
            .env_clear()
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", root.path())
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("HOME", root.path())
            .current_dir(&cwd)
            .args([
                "--exact",
                "sandbox_init_cli::sandbox_test_support::run",
                "--nocapture",
            ])
            .env("WEFTON_TEST_SANDBOX_DATA", &data)
            .output()
            .unwrap()
    };
    let output = run();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let config: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data.join("sandbox.json")).unwrap()).unwrap();
    assert_eq!(config["runtime"], "bubblewrap");
    assert_eq!(config["backend"], "bubblewrap");
    assert_eq!(config["executable"], bwrap.to_str().unwrap());
    assert_eq!(config["image"], "localhost/wefton-agent:1.0.0");
    assert_eq!(config["network"], "full");
    let json = wefton_foundation::core_error::JsonValue::Object(
        config
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, value)| {
                (
                    key.clone(),
                    if let Some(value) = value.as_str() {
                        wefton_foundation::core_error::JsonValue::String(value.into())
                    } else {
                        wefton_foundation::core_error::JsonValue::Array(
                            value
                                .as_array()
                                .unwrap()
                                .iter()
                                .map(|v| {
                                    wefton_foundation::core_error::JsonValue::String(
                                        v.as_str().unwrap().into(),
                                    )
                                })
                                .collect(),
                        )
                    },
                )
            })
            .collect(),
    );
    assert_eq!(
        wefton_isolation_rules::iso_policy::normalize_sandbox(&json)
            .unwrap()
            .unwrap()
            .runtime,
        "bubblewrap"
    );
    let names = ["authority", "approved-roots", "git-metadata"];
    let before: Vec<_> = names
        .iter()
        .map(|name| std::fs::read(data.join("sandbox").join(format!("{name}.json"))).unwrap())
        .collect();
    for name in names {
        assert_eq!(
            std::fs::metadata(data.join("sandbox").join(format!("{name}.json")))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    let authority: serde_json::Value = serde_json::from_slice(&before[0]).unwrap();
    assert_eq!(authority["backend"], "bwrap");
    assert_eq!(authority["binary"], config["executable"]);
    for key in ["binary", "version", "principal"] {
        assert!(authority.get(key).is_some());
    }
    let roots: serde_json::Value = serde_json::from_slice(&before[1]).unwrap();
    assert!(roots.get("write").is_some() && roots.get("read_only").is_some());
    assert_eq!(roots["write"], config["write"]);
    assert_eq!(roots["read_only"], config["read_only"]);
    assert!(
        roots["write"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!(data.canonicalize().unwrap()))
    );
    assert!(
        roots["write"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!(cwd.canonicalize().unwrap()))
    );
    assert!(!roots["read_only"].as_array().unwrap().is_empty());
    let git: serde_json::Value = serde_json::from_slice(&before[2]).unwrap();
    assert_eq!(git["git"], false);
    assert!(run().status.success());
    for (name, bytes) in names.iter().zip(before) {
        assert_eq!(
            std::fs::read(data.join("sandbox").join(format!("{name}.json"))).unwrap(),
            bytes
        );
    }
    let repo = root.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    assert!(
        wefton_testkit::git::command()
            .args(["init", "-q"])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success()
    );
    std::fs::write(repo.join("tracked.txt"), "tracked").unwrap();
    assert!(
        wefton_testkit::git::command()
            .args(["add", "tracked.txt"])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        wefton_testkit::git::command()
            .args([
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.com",
                "commit",
                "-qm",
                "initial"
            ])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success()
    );
    let refreshed = wefton_testkit::command_from(std::env::current_exe().unwrap())
        .env_clear()
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", root.path())
        .current_dir(&repo)
        .args([
            "--exact",
            "sandbox_init_cli::sandbox_test_support::run",
            "--nocapture",
        ])
        .env("WEFTON_TEST_SANDBOX_DATA", &data)
        .output()
        .unwrap();
    assert!(
        refreshed.status.success(),
        "{}",
        String::from_utf8_lossy(&refreshed.stderr)
    );
    let refreshed: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data.join("sandbox/git-metadata.json")).unwrap())
            .unwrap();
    assert_eq!(refreshed["git"], true);
    let fake_git = bin.join("git");
    wefton_testkit::exec_fixture::write_executable(
        &fake_git,
        b"#!/bin/sh\necho fatal: corrupt git >&2\nexit 128\n",
        0o755,
    )
    .unwrap();
    // Unreadable git never stops the setup: the run succeeds, records no facts, and says so.
    let failed_data = root.path().join("failed");
    let unreadable = wefton_testkit::command_from(std::env::current_exe().unwrap())
        .env_clear()
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CEILING_DIRECTORIES", root.path())
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", root.path())
        .current_dir(&cwd)
        .args([
            "--exact",
            "sandbox_init_cli::sandbox_test_support::run",
            "--nocapture",
        ])
        .env("WEFTON_TEST_SANDBOX_DATA", &failed_data)
        .output()
        .unwrap();
    assert!(
        unreadable.status.success(),
        "{}",
        String::from_utf8_lossy(&unreadable.stderr)
    );
    let stderr = String::from_utf8_lossy(&unreadable.stderr);
    assert!(
        stderr.contains("setup continues without the project git facts"),
        "{stderr}"
    );
    let meta: serde_json::Value = serde_json::from_slice(
        &std::fs::read(failed_data.join("sandbox/git-metadata.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(meta["git"], false);
    assert!(
        meta["git_unreadable"].as_str().is_some_and(|sentence| {
            sentence.contains("corrupt git") && sentence.contains("doctor")
        }),
        "{meta}"
    );
    assert!(
        !wefton_testkit::command_from(std::env::current_exe().unwrap())
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", root.path())
            .current_dir(&cwd)
            .env("HOME", root.path())
            .args([
                "--exact",
                "sandbox_init_cli::sandbox_test_support::run",
                "--nocapture"
            ])
            .env("WEFTON_TEST_SANDBOX_DATA", &data)
            .env("WEFTON_TEST_SANDBOX_BAD", "1")
            .status()
            .unwrap()
            .success()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_sandbox_init_with_tmpdir_inside_repository() {
    if skip_unmapped_root() {
        return;
    }
    let parent = tempfile::tempdir().unwrap();
    assert!(
        wefton_testkit::git::command()
            .args(["init", "-q"])
            .arg(parent.path())
            .status()
            .unwrap()
            .success()
    );
    let output = wefton_testkit::command_from(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "sandbox_init_cli::real_iso_sandbox_init_creates_config_and_rejects_bad_input",
        ])
        .env("TMPDIR", parent.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
