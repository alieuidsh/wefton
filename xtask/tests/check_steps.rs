use std::path::Path;
use std::process::Command;

#[test]
fn check_layers_passes_with_declared_xtask_foundation_edge() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf();
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["check-layers", "--root", root.to_str().unwrap()])
        .output()
        .unwrap();
    let mut text = String::from_utf8(output.stdout).unwrap();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "{text}");
    assert!(text.contains("check-layers: PASS"), "{text}");
    assert!(
        !text.contains("undeclared internal dependency xtask -> wefton-foundation"),
        "{text}"
    );
}

#[test]
fn check_list_shows_acceptance_after_src() {
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["check", "--list"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let text = String::from_utf8(output.stdout).unwrap();
    let names: Vec<_> = text.lines().collect();
    assert_eq!(
        names,
        [
            "fmt",
            "clippy",
            "test",
            "test-wefton-test-runtime",
            "test-wefton-pdf",
            "check-size",
            "check-layers",
            "check-src",
            "check-acceptance",
            "check-release-features",
            "check-release-public",
            "check-no-script-runtime",
            "check-sandbox-limits",
            "check-test-lang",
            "check-gateway-guards",
            "check-engine-lock",
            "check-printed-commands",
            "check-todo"
        ]
    );
    let src = names.iter().position(|n| *n == "check-src").unwrap();
    let acceptance = names.iter().position(|n| *n == "check-acceptance").unwrap();
    assert!(src < acceptance, "{text}");
}

#[test]
fn check_engine_lock_skips_missing_manifest() {
    let root = wefton_testkit::TempDir::new("engine-lock-missing");
    for with_engine_dir in [false, true] {
        if with_engine_dir {
            std::fs::create_dir(root.join("engine")).unwrap();
        }
        let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
            .args(["check-engine-lock", "--root", root.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            "check-engine-lock: no engine/Cargo.toml; nothing to check\n"
        );
        assert!(output.stderr.is_empty());
    }
}

#[test]
fn check_engine_lock_rejects_changed_manifest() {
    let root = wefton_testkit::TempDir::new("engine-lock-check");
    let engine = root.join("engine");
    std::fs::create_dir(&engine).unwrap();
    std::fs::write(
        engine.join("Cargo.toml"),
        "[package]\nname = \"lock-test\"\nversion = \"0.2.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        engine.join("Cargo.lock"),
        "version = 3\n\n[[package]]\nname = \"lock-test\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::create_dir(engine.join("src")).unwrap();
    std::fs::write(engine.join("src/lib.rs"), "").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["check-engine-lock", "--root", root.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("lock does not match manifest"), "{stderr}");
    assert!(
        stderr.contains("cargo generate-lockfile --offline"),
        "{stderr}"
    );
}
