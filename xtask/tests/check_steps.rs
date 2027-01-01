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
fn check_src_rejects_deleted_and_test_only_data_dir_allowances() {
    let root = wefton_testkit::TempDir::new("stale-data-dir");
    let src = root.join("crates/storage/src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir(root.join("xtask")).unwrap();
    std::fs::write(
        root.join("xtask/data-dir-creates.txt"),
        "crates/storage/src/gone.rs 1 setup\ncrates/storage/src/helper.rs 1 setup\ncrates/storage/src/lib.rs 1 setup\ncrates/storage/src/bad.rs 1 setup\n",
    )
    .unwrap();
    let create = "fn setup() { std::fs::create_dir_all(p); }\n";
    std::fs::write(src.join("helper.rs"), create).unwrap();
    std::fs::write(src.join("bad.rs"), [0xff]).unwrap();
    std::fs::write(
        src.join("lib.rs"),
        format!(
            "#[cfg(feature = \"test-runtime\")]\n#[path = \"helper.rs\"]\nmod helper;\n{create}"
        ),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .current_dir(root.as_os_str())
        .args(["check-src", "--root", "."])
        .arg("--map")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/arch/seed-map.json"))
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(1), "{text}");
    for file in ["gone.rs", "helper.rs"] {
        assert!(
            text.contains(&format!("{file}:1 S7 stale allowlist")),
            "{text}"
        );
    }
    assert!(text.contains("bad.rs:1 S7 unreadable"), "{text}");
    assert_eq!(text.matches(" S7 ").count(), 3, "{text}");
}

#[test]
fn check_test_lang_rejects_long_literal_in_source_test_file() {
    let root = wefton_testkit::TempDir::new("sleep-literal");
    let src = root.join("crates/example/src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(
        src.join("unit_tests.rs"),
        "fn example() { thread::sleep(Duration::from_secs_f64(5.1)); }",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["check-test-lang", "--root"])
        .arg(root.as_os_str())
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("unit_tests.rs:1: a fixed sleep"), "{text}");
}

#[test]
fn release_public_counts_exact_lines_in_their_own_file() {
    let root = wefton_testkit::TempDir::new("public-exceptions");
    let path = "crates/example/tests/r9.rs";
    let line = format!("fn {}() {{}}", "r9_example");
    std::fs::create_dir_all(root.join("crates/example/tests")).unwrap();
    std::fs::create_dir(root.join("xtask")).unwrap();
    let list = serde_json::json!([
        {"path": path, "marker": "k8", "text": null, "count": 1, "reason": "module"},
        {"path": path, "marker": "k8", "text": line, "count": 2, "reason": "selectors"}
    ]);
    std::fs::write(
        root.join("xtask/release-public-allowlist.json"),
        list.to_string(),
    )
    .unwrap();
    let check = |contents: &str, extra: &[&str], expected: i32| {
        std::fs::write(root.join(path), contents).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
            .args(["check-release-public", "--root"])
            .arg(root.as_os_str())
            .args(extra)
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        assert_eq!(output.status.code(), Some(expected), "{text}");
        assert!(!text.contains("r9_example"), "{text}");
        text
    };
    let moved = format!("// moved\n{line}\n\n{line}\n");
    check(&moved, &[], 0);
    let extra = check(&format!("{moved}{line}"), &[], 1);
    assert!(extra.contains(&format!("{path}:5: k8")), "{extra}");
    let changed = check(&format!("{line}\n{line} // edited"), &[], 1);
    assert!(changed.contains(&format!("{path}:2: k8")), "{changed}");
    assert!(changed.contains("stale allow-list entry"), "{changed}");
    let stale = check(&line, &["--warn-only"], 1);
    assert!(stale.contains("1 unused occurrence"), "{stale}");
    std::fs::write(root.join("other.rs"), &line).unwrap();
    let other = check(&line, &[], 1);
    assert!(other.contains("other.rs:1: k8"), "{other}");
    assert!(other.contains("stale allow-list entry"), "{other}");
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
