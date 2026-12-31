use std::path::Path;
use std::process::Command;

fn mtime(path: &Path) -> std::time::SystemTime {
    std::fs::symlink_metadata(path)
        .and_then(|meta| meta.modified())
        .unwrap()
}

#[test]
fn unrelated_fresh_artifact_does_not_pass() {
    let dir = wefton_testkit::TempDir::new("wefton-release-stale");
    // Invalid workspace: `cargo build` must fail here, so any PASS verdict
    // could only come from probing the planted artifact.
    std::fs::write(dir.join("Cargo.toml"), "this is not toml [\n").unwrap();
    std::fs::write(dir.join("Cargo.lock"), "not a lockfile\n").unwrap();
    let src = dir.join("crates").join("x").join("src");
    std::fs::create_dir_all(&src).unwrap();
    let tainted = src.join("lib.rs");
    std::fs::write(&tainted, "pub const ID: &str = \"test.stub\";\n").unwrap();
    let bindir = dir.join("target").join("release");
    std::fs::create_dir_all(&bindir).unwrap();
    let binary = bindir.join(if cfg!(windows) {
        "wefton.exe"
    } else {
        "wefton"
    });
    let inputs = [dir.join("Cargo.toml"), dir.join("Cargo.lock"), tainted];
    for _ in 0..200 {
        std::fs::write(&binary, b"production bytes without the identity").unwrap();
        if inputs.iter().all(|input| mtime(input) < mtime(&binary)) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        inputs.iter().all(|input| mtime(input) < mtime(&binary)),
        "fixture mtimes did not order"
    );
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["check-release-features", "--root"])
        .arg(dir.as_os_str())
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        !output.status.success(),
        "unrelated artifact passed: {stdout}"
    );
    assert!(
        !stdout.contains("STEP check-release-features PASS"),
        "{stdout}"
    );
}

#[cfg(unix)]
fn engine_fixture() -> wefton_testkit::TempDir {
    let dir = wefton_testkit::TempDir::new("wefton-release-engine");
    std::fs::create_dir_all(dir.join("xtask")).unwrap();
    std::fs::write(dir.join("xtask/release-behaviour-allowlist.json"), "[]\n").unwrap();
    std::fs::write(dir.join("xtask/test-env-allowlist.json"), "[]\n").unwrap();
    dir
}

#[cfg(unix)]
fn fake_binary(
    dir: &wefton_testkit::TempDir,
    name: &str,
    version_line: &str,
    tainted: bool,
) -> std::path::PathBuf {
    let path = dir.join(name);
    let mut script = String::from("#!/bin/sh\n");
    if tainted {
        script.push_str("# wefton-test-stub-v1-4d8f2a61c3e5\n");
    }
    script.push_str(&format!(
        "if [ \"${{1-}}\" = version ]; then echo '{version_line}'; exit 0; fi\necho 'fake';\n"
    ));
    std::fs::write(&path, script).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[cfg(unix)]
fn run_check(dir: &wefton_testkit::TempDir, args: &[&str]) -> (bool, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .arg("check-release-features")
        .arg("--root")
        .arg(dir.as_os_str())
        .args(args)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("RUSTY_V8_ARCHIVE")
        .env_remove("RUSTY_V8_SRC_BINDING_PATH")
        .output()
        .unwrap();
    let mut log = String::from_utf8(output.stdout).unwrap();
    log.push_str(&String::from_utf8(output.stderr).unwrap());
    (output.status.success(), log)
}

#[cfg(unix)]
#[test]
fn engine_binary_is_probed_and_asked() {
    let dir = engine_fixture();
    let engine = fake_binary(&dir, "engine-bin", "0.1.0; browser obscura", false);
    let engine = engine.to_str().unwrap().to_string();
    let (ok, log) = run_check(&dir, &["--engine-bin", &engine]);
    assert!(ok, "{log}");
    assert!(
        log.contains("STEP check-release-features PASS engine"),
        "{log}"
    );
    // One binary to check: the tree legs do not run for a single file.
    assert!(!log.contains("behaviour gates"), "{log}");
}

#[cfg(unix)]
#[test]
fn engine_bin_and_release_bin_together_are_refused() {
    let dir = engine_fixture();
    let main = fake_binary(&dir, "main-bin", "0.1.0; browser not built in", false);
    let engine = fake_binary(&dir, "engine-bin", "0.1.0; browser obscura", false);
    let main = main.to_str().unwrap().to_string();
    let engine = engine.to_str().unwrap().to_string();
    let (ok, log) = run_check(&dir, &["--release-bin", &main, "--engine-bin", &engine]);
    assert!(!ok, "{log}");
    assert!(log.contains("check_release_usage"), "{log}");
}

#[cfg(unix)]
#[test]
fn engine_binary_with_test_identity_fails() {
    let dir = engine_fixture();
    let engine = fake_binary(&dir, "engine-bin", "0.1.0; browser obscura", true);
    let engine = engine.to_str().unwrap().to_string();
    let (ok, log) = run_check(&dir, &["--engine-bin", &engine]);
    assert!(!ok, "{log}");
    assert!(log.contains("carries the test runtime identity"), "{log}");
}

#[cfg(unix)]
#[test]
fn engine_binary_without_engine_fails() {
    let dir = engine_fixture();
    let engine = fake_binary(&dir, "engine-bin", "0.1.0; browser not built in", false);
    let engine = engine.to_str().unwrap().to_string();
    let (ok, log) = run_check(&dir, &["--engine-bin", &engine]);
    assert!(!ok, "{log}");
    assert!(log.contains("is not the engine program"), "{log}");
}

#[cfg(unix)]
#[test]
fn engine_leg_skips_without_engine_bin() {
    let dir = engine_fixture();
    let main = fake_binary(&dir, "main-bin", "0.1.0; browser not built in", false);
    let main = main.to_str().unwrap().to_string();
    let (ok, log) = run_check(&dir, &["--release-bin", &main]);
    assert!(ok, "{log}");
    assert!(
        log.contains(
            "SKIP engine binary (the packaging checks the shipped program with --engine-bin)"
        ),
        "{log}"
    );
}

#[cfg(unix)]
#[test]
fn release_scan_rejects_test_env_reads_in_production_feature_branches() {
    let dir = engine_fixture();
    let src = dir.join("crates/example/src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(
        dir.join("xtask/release-behaviour-allowlist.json"),
        r#"[{"path":"crates/example/src/lib.rs","feature":"test-runtime","reason":"fixture"}]"#,
    )
    .unwrap();
    let binary = dir.join("release-bin");
    std::fs::write(&binary, b"fixture production binary").unwrap();
    for cfg in [
        "not(feature = \"test-runtime\")",
        "any(unix, feature = \"test-runtime\")",
    ] {
        let text = format!(
            "#[cfg({cfg})]\nfn production() {{ let _ = std::env::var(\"WEFTON_TEST_ONLY\"); }}\n"
        );
        std::fs::write(src.join("lib.rs"), text).unwrap();
        let (ok, log) = run_check(&dir, &["--release-bin", binary.to_str().unwrap()]);
        assert!(!ok, "{cfg}: {log}");
        assert!(
            log.contains("WEFTON_TEST_ONLY outside test code"),
            "{cfg}: {log}"
        );
    }
    std::fs::write(src.join("lib.rs"), "#[cfg(feature = \"test-runtime\")]\nfn test_only() { let _ = std::env::var(\"WEFTON_TEST_ONLY\"); }\n").unwrap();
    let (ok, log) = run_check(&dir, &["--release-bin", binary.to_str().unwrap()]);
    assert!(ok, "positive test-only gate: {log}");
    std::fs::write(
        src.join("lib.rs"),
        "#[cfg(any(unix, feature = \"test-runtime\"))]\nmod production;\n",
    )
    .unwrap();
    std::fs::write(
        src.join("production.rs"),
        "fn production() { let _ = std::env::var(\"WEFTON_TEST_ONLY\"); }\n",
    )
    .unwrap();
    let (ok, log) = run_check(&dir, &["--release-bin", binary.to_str().unwrap()]);
    assert!(
        !ok && log.contains("WEFTON_TEST_ONLY outside test code"),
        "module: {log}"
    );
}

#[cfg(unix)]
#[test]
fn release_scan_marks_commented_or_quoted_feature_allowances_stale() {
    let dir = engine_fixture();
    let src = dir.join("crates/example/src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(
        dir.join("xtask/release-behaviour-allowlist.json"),
        r#"[{"path":"crates/example/src/lib.rs","feature":"old-gate","reason":"fixture"}]"#,
    )
    .unwrap();
    let binary = dir.join("release-bin");
    std::fs::write(&binary, b"fixture production binary").unwrap();
    for code in [
        "#[cfg(unix)] // feature = \"old-gate\"\nfn production() {}\n",
        "#[cfg(all(unix, /* feature = \"old-gate\" */ unix))]\nfn production() {}\n",
        "fn production() { let _ = cfg!(unix); let _ = r#\"feature = \"old-gate\"\"#; }\n",
        "const TEXT: &str = r#\"start\n#[cfg(feature = \"old-gate\")]\nend\"#;\n",
        "fn production() { let feature = \"old-gate\"; let _ = cfg!(unix); }\n",
    ] {
        std::fs::write(src.join("lib.rs"), code).unwrap();
        let (ok, log) = run_check(&dir, &["--release-bin", binary.to_str().unwrap()]);
        assert!(
            !ok && log.contains("stale allow-list entry"),
            "{code}: {log}"
        );
    }
    std::fs::write(
        src.join("lib.rs"),
        "#[cfg(feature = \"old-gate\")]\nfn gated() {}\n",
    )
    .unwrap();
    let (ok, log) = run_check(&dir, &["--release-bin", binary.to_str().unwrap()]);
    assert!(
        ok,
        "a real feature gate must still use the allowance: {log}"
    );
}
