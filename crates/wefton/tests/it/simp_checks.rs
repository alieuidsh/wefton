//! ACCEPTANCE:

use super::{Fixture, activate, fixture_with, stderr};
use crate::harness::sandbox_skip::skip_unmapped_root;
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, Instant};
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_audit_log::{AuditLogOptions, canonical_json, open_audit_log};
use wefton_storage::st_store::{FileStoreOptions, open_file_store};

const PACKAGE: &str = r#"{"scripts":{"test":"PRIVATE_FIXTURE_CONTENT"}} "#;
const PACKAGE_REFUSED: &str =
    "package.json refused: expected a readable regular file of at most 1 MiB";

fn setup(init: impl FnOnce(&Path)) -> Fixture {
    let fixture = fixture_with(init);
    fs::create_dir(fixture.root.join("home")).unwrap();
    activate(&fixture);
    fixture
}

/// Like `setup`, but the sandbox records the real bwrap: tests whose
/// detected check must really trial (a Cargo.toml arms the target mount,
/// whose gate never opens under the stub).
fn setup_real(init: impl FnOnce(&Path)) -> Fixture {
    use std::os::unix::fs::PermissionsExt;
    let fixture = fixture_with(init);
    fs::create_dir(fixture.root.join("home")).unwrap();
    fs::remove_dir_all(fixture.data.join("sandbox")).unwrap();
    fs::remove_file(fixture.data.join("sandbox.json")).unwrap();
    let bin = fixture.root.join("bin");
    fs::create_dir(&bin).unwrap();
    wefton_testkit::exec_fixture::write_executable(
        &bin.join("podman"),
        b"#!/bin/sh\nexit 0\n",
        0o755,
    )
    .unwrap();
    std::os::unix::fs::symlink("/usr/bin/bwrap", bin.join("bwrap")).unwrap();
    let init = wefton_testkit::command_from(std::env::current_exe().unwrap())
        .current_dir(&fixture.repo)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .args([
            "--exact",
            "n01_project_open_cli::sandbox_test_support::run",
            "--nocapture",
        ])
        .env("WEFTON_TEST_SANDBOX_ACTOR", "human:test")
        .env("WEFTON_TEST_SANDBOX_DATA", &fixture.data)
        .output()
        .unwrap();
    assert!(init.status.success(), "{}", super::stderr(&init));
    let roots = fixture.data.join("sandbox/approved-roots.json");
    fs::write(
        &roots,
        serde_json::json!({"write": [fixture.root]}).to_string(),
    )
    .unwrap();
    fs::set_permissions(&roots, fs::Permissions::from_mode(0o600)).unwrap();
    fixture
}

fn run_open(fixture: &Fixture, lang: &str, checks: Option<&Path>) -> Output {
    run_open_with(fixture, lang, checks, |_| {})
}

fn run_open_with(
    fixture: &Fixture,
    lang: &str,
    checks: Option<&Path>,
    configure: impl FnOnce(&mut Command),
) -> Output {
    let mut args = super::open_args(&fixture.flags());
    if let Some(path) = checks {
        args.extend(["--sandbox-checks".into(), path.to_str().unwrap().into()]);
    }
    run_open_args(fixture, lang, args, configure)
}

/// A reopen carries no creation-only flags: those are applied or
/// refused, never silently ignored.
fn run_reopen(fixture: &Fixture, lang: &str) -> Output {
    run_open_args(
        fixture,
        lang,
        vec![
            "project".to_owned(),
            "open".to_owned(),
            "--actor".to_owned(),
            "human:test".to_owned(),
            "--repo".to_owned(),
            fixture.repo.to_str().unwrap().to_owned(),
        ],
        |_| {},
    )
}

fn run_open_args(
    fixture: &Fixture,
    lang: &str,
    args: Vec<String>,
    configure: impl FnOnce(&mut Command),
) -> Output {
    let out = tempfile::tempfile_in(&fixture.root).unwrap();
    let err = tempfile::tempfile_in(&fixture.root).unwrap();
    eprintln!(
        "argv={args:?} --data-dir {:?} tmp={:?}",
        fixture.data, fixture.root
    );
    let mut command = crate::harness::ext::wefton_command();
    command
        .current_dir(&fixture.repo)
        .args(args)
        .arg("--data-dir")
        .arg(&fixture.data)
        .env("HOME", fixture.root.join("home"))
        .env("WEFTON_LANG", lang)
        .env_remove("WEFTON_AGENT_ID")
        .stdout(out.try_clone().unwrap())
        .stderr(err.try_clone().unwrap());
    configure(&mut command);
    let mut child = command.spawn().unwrap();
    // Hold stdout and stderr separately while the installed command runs.
    let deadline = Instant::now() + Duration::from_secs(120);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            assert!(child.id() > 1, "fixture owns a valid child PID");
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("project open timed out");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    fn bytes(mut file: fs::File) -> Vec<u8> {
        use std::io::{Read, Seek};
        file.rewind().unwrap();
        let mut bytes = Vec::new();
        file.take(1024 * 1024).read_to_end(&mut bytes).unwrap();
        bytes
    }
    Output {
        status,
        stdout: bytes(out),
        stderr: bytes(err),
    }
}

/// T14: no check was configured, and the answer says so, with the way
/// to add one.
fn assert_checks_hint(fixture: &Fixture, result: &Value, lang: &str, extra: &str) {
    let markers = "package.json, pnpm-lock.yaml, yarn.lock, bun.lock, test.sh, Cargo.toml, Cargo.lock, go.mod, mvnw, pom.xml, gradlew, build.gradle, Makefile, justfile, CTestTestfile.cmake, CMakeLists.txt, .NET, composer.json, Gemfile, RSpec, Deno, tox.ini, pytest, unittest, tests/";
    let id = result["id"].as_str().unwrap();
    let data = wefton_foundation::next_command::quote(&fixture.data.to_string_lossy());
    let set = format!(
        "wefton project checks set --project {id} --file checks.json --actor human:test --data-dir {data}"
    );
    let expected = if lang == "zh-TW" {
        format!(
            "未設定專案檢查：除非任務指定要執行的指令，否則只有審查者會檢視成果。已搜尋 {markers}.{extra} 請在 checks.json 中定義檢查（見 docs/checks.zh-TW.md），然後執行 {set}"
        )
    } else {
        format!(
            "no project checks configured: only a reviewer looks at the work, unless a task says what to run. Looked for {markers}.{extra} Describe your checks in checks.json (see docs/checks.md), then run {set}"
        )
    };
    assert_eq!(result["checksHint"], expected, "{result}");
}

fn assert_none_notice(fixture: &Fixture, result: &Value) {
    assert_checks_hint(fixture, result, "en", "");
    assert_eq!(result["checksHintReason"], "checks_none_configured");
}

fn opened(output: Output) -> Value {
    assert!(output.status.success(), "{}", stderr(&output));
    serde_json::from_slice(&output.stdout).unwrap()
}

fn store(dir: &Path) -> wefton_storage::st_store::FileStore {
    open_file_store(FileStoreOptions {
        dir: dir.to_owned(),
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 1024 * 1024,
    })
}

fn policy(fixture: &Fixture, open: &Value) -> Value {
    let row = store(&fixture.data)
        .get("projects", open["id"].as_str().unwrap())
        .unwrap()
        .unwrap();
    serde_json::from_str(&canonical_json(&row.fields["policy"])).unwrap()
}

fn show_checks(fixture: &Fixture, project: &str) -> Value {
    opened(run_open_args(
        fixture,
        "en",
        [
            "project",
            "checks",
            "show",
            "--project",
            project,
            "--actor",
            "human:test",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
        |_| {},
    ))
}

fn wait_for_trial(fixture: &Fixture, project: &str) -> Value {
    // Poll the producer's committed row, then verify the answer through
    // the installed command once. A long trial used to start dozens of CLIs.
    let store = store(&fixture.data);
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        let row = store.get("projects", project).unwrap().unwrap();
        if matches!(row.fields.get("checkTrials"), Some(JsonValue::Object(trials)) if !trials.is_empty())
        {
            let shown = show_checks(fixture, project);
            assert!(
                shown["checksTrial"]
                    .as_array()
                    .is_some_and(|rows| !rows.is_empty()),
                "{shown}"
            );
            return shown;
        }
        assert!(Instant::now() < until, "no background trial for {project}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "test-runtime"))]
fn real_iso_firstsetup_open_resumes_an_interrupted_copy() {
    for phase in [
        "row",
        "directories",
        "prepared",
        "git_copy",
        "project",
        "worker-worktree",
        "copy",
        "settings",
        "published",
    ] {
        let fixture = setup(|_| {});
        let args = ["project", "open", "--actor", "human:test"]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let interrupted = run_open_args(&fixture, "en", args.clone(), |command| {
            command.env("WEFTON_TEST_PROJECT_OPEN_INTERRUPT", phase);
        });
        assert_eq!(
            interrupted.status.code(),
            Some(99),
            "{phase}: {}",
            stderr(&interrupted)
        );
        let before = store(&fixture.data).list("projects", &|_| true).unwrap();
        assert_eq!(before.len(), 1, "{phase}");
        let opened = opened(run_open_args(&fixture, "en", args, |_| {}));
        assert_eq!(opened["id"], before[0].id, "{phase}");
        assert_eq!(
            opened["warnings"].to_string().contains("partial copies"),
            phase != "published",
            "{phase}: {opened}"
        );
        assert_eq!(
            store(&fixture.data)
                .list("projects", &|_| true)
                .unwrap()
                .len(),
            1
        );
        assert!(
            Path::new(opened["path"].as_str().unwrap())
                .join(".git")
                .is_dir()
        );
        let evidence = Path::new(opened["evidenceDir"].as_str().unwrap());
        assert!(evidence.join("project").is_file() && evidence.join("worker-worktree").is_file());
        assert_eq!(fs::read_dir(evidence).unwrap().count(), 2, "{phase}");
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn real_iso_firstsetup_open_returns_before_normal_trial() {
    let fixture = setup_real(|repo| {
        // Keep the real nine-second measurement below, with a little
        // headroom for millisecond rounding.
        fs::write(repo.join("test.sh"), "sleep 9.1\nexit 0\n").unwrap();
    });
    let start = Instant::now();
    let first = opened(run_open(&fixture, "en", None));
    assert!(
        start.elapsed() < Duration::from_secs(60),
        "open took {:?}",
        start.elapsed()
    );
    assert_eq!(first["requiredChecks"], json!(["test"]));
    let id = first["id"].as_str().unwrap();
    assert_eq!(first["checksTrial"][0]["outcome"], "not_tried");
    let pending = show_checks(&fixture, id);
    assert_eq!(pending["requiredChecks"], json!(["test"]));
    assert!(
        matches!(
            pending["checks"]["test"]["trial"].as_str(),
            Some("not_tried" | "passed")
        ),
        "{pending}"
    );
    let status = wait_for_trial(&fixture, id);
    let trial = &status["checksTrial"][0];
    assert_eq!(trial["outcome"], "passed", "{status}");
    assert!(trial["durationMs"].as_u64().unwrap() >= 9_000);
    assert_eq!(status["requiredChecks"], json!(["test"]));
    assert_eq!(
        policy(&fixture, &first)["sandbox_checks"]["test"]["measured_ms"],
        trial["durationMs"]
    );
    let notice = opened(run_reopen(&fixture, "en"));
    assert_eq!(notice["checksTrial"][0]["outcome"], "passed");
    assert_eq!(opened(run_reopen(&fixture, "en"))["checksTrial"], json!([]));
}

#[test]
#[cfg(target_arch = "x86_64")]
fn real_iso_firstsetup_checks_set_cargo_fmt_and_show_with_actor() {
    let fixture = setup(|_| {});
    let first = opened(run_open(&fixture, "en", None));
    let id = first["id"].as_str().unwrap();
    let file = fixture.root.join("fmt.json");
    fs::write(
        &file,
        r#"{"fmt":{"argv":["cargo","fmt","--all","--check"]}}"#,
    )
    .unwrap();
    let set = opened(run_open_args(
        &fixture,
        "en",
        [
            "project",
            "checks",
            "set",
            "--project",
            id,
            "--actor",
            "human:test",
            "--file",
            file.to_str().unwrap(),
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
        |_| {},
    ));
    assert_eq!(set["requiredChecks"], json!(["fmt"]));
    assert_eq!(
        show_checks(&fixture, id)["checks"]["fmt"]["argv"],
        json!(["cargo", "fmt", "--all", "--check"])
    );
}

fn no_check(fixture: &Fixture, result: &Value) {
    assert_eq!(result["checksSource"], "none");
    assert_eq!(result["requiredChecks"], json!([]));
    let policy = policy(fixture, result);
    assert!(policy.get("required_checks").is_none());
    assert!(policy.get("sandbox_checks").is_none());
}

#[test]
fn real_iso_detect_npm_test() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = setup(|repo| fs::write(repo.join("package.json"), PACKAGE).unwrap());
    let bin = fixture.root.join("bin");
    wefton_testkit::exec_fixture::write_executable(&bin.join("npm"), b"#!/bin/sh\nexit 0\n", 0o755)
        .unwrap();
    let result = opened(run_open_with(&fixture, "en", None, |command| {
        command.env("PATH", format!("{}:/usr/bin:/bin", bin.display()));
    }));
    assert_checks_hint(
        &fixture,
        &result,
        "en",
        " Found package.json. The host does not provide npm, so no check was added for them.",
    );
    no_check(&fixture, &result);
    assert!(!result.to_string().contains("PRIVATE_FIXTURE_CONTENT"));
}

#[test]
#[cfg(feature = "test-runtime")]
fn real_iso_pnpm_workspace_uses_shared_lock_on_selected_main() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = setup(|repo| {
        fs::write(repo.join("pnpm-lock.yaml"), "lockfileVersion: '9.0'\n").unwrap();
        fs::write(
            repo.join("pnpm-workspace.yaml"),
            "packages:\n  - 'packages/*'\n",
        )
        .unwrap();
        fs::create_dir_all(repo.join("packages/app")).unwrap();
        fs::write(repo.join("packages/app/package.json"), PACKAGE).unwrap();
    });
    super::git(&fixture.repo, &["branch", "release"]);
    super::git(&fixture.repo, &["rm", "-q", "pnpm-workspace.yaml"]);
    super::git(
        &fixture.repo,
        &["commit", "-qm", "remove workspace on topic"],
    );
    let bin = fixture.root.join("bin");
    for tool in ["pnpm", "npm"] {
        wefton_testkit::exec_fixture::write_executable(
            &bin.join(tool),
            b"#!/bin/sh\nexit 0\n",
            0o755,
        )
        .unwrap();
    }
    let mut args = super::open_args(&fixture.flags());
    args.extend(["--main-branch".into(), "release".into()]);
    let first = opened(run_open_args(&fixture, "en", args, |command| {
        command.env("WEFTON_TEST_CHECK_TOOLS", &bin);
    }));
    let trial = wait_for_trial(&fixture, first["id"].as_str().unwrap());
    assert_eq!(first["requiredChecks"], json!(["test-packages-app"]));
    assert_eq!(trial["checksTrial"][0]["cwd"], "packages/app");
    assert_eq!(trial["checksTrial"][0]["argv"], json!(["pnpm", "test"]));
    assert!(!fixture.repo.join("pnpm-workspace.yaml").exists());
}

#[test]
#[cfg(target_arch = "x86_64")]
fn real_iso_pnpm_workspace_keeps_missing_tool_beside_shell_check() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = setup(|repo| {
        fs::write(repo.join("pnpm-lock.yaml"), "lockfileVersion: '9.0'\n").unwrap();
        fs::write(
            repo.join("pnpm-workspace.yaml"),
            "packages: ['packages/*']\n",
        )
        .unwrap();
        fs::create_dir_all(repo.join("packages/app")).unwrap();
        fs::write(repo.join("packages/app/package.json"), PACKAGE).unwrap();
        fs::write(repo.join("test.sh"), "exit 0\n").unwrap();
    });
    let result = opened(run_open(&fixture, "en", None));
    wait_for_trial(&fixture, result["id"].as_str().unwrap());
    let hint = result["checksHint"].as_str().unwrap();
    assert!(
        hint.contains("test (sh ./test.sh)") && hint.contains("trial running"),
        "{hint}"
    );
    assert_eq!(
        hint.matches("wefton project checks set").count(),
        1,
        "{hint}"
    );
    if wefton_review::verify_checks::host_check_tool_available("pnpm") {
        assert!(hint.contains("pnpm test (packages/app)"), "{hint}");
    } else {
        assert!(hint.contains("does not provide pnpm"), "{hint}");
        assert_eq!(result["requiredChecks"], json!(["test"]));
    }
    assert!(!hint.contains("no tests found") && !hint.contains("PRIVATE_FIXTURE_CONTENT"));
}

#[test]
fn real_iso_detect_npm_placeholder_ignored() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = setup(|repo| {
        fs::write(
            repo.join("package.json"),
            r#"{"scripts":{"test":"echo \"Error: no test specified\" && exit 1"}}"#,
        )
        .unwrap();
    });
    let result = opened(run_open(&fixture, "en", None));
    no_check(&fixture, &result);
    assert_none_notice(&fixture, &result);
}

#[test]
fn real_iso_detect_npm_no_test_script() {
    if skip_unmapped_root() {
        return;
    }
    for package in [
        r#"{"scripts":{"build":"build"}}"#,
        r#"{"scripts":{"test":42}}"#,
        r#"{"scripts":{"test":" "}}"#,
        "{",
    ] {
        let fixture = setup(|repo| fs::write(repo.join("package.json"), package).unwrap());
        let result = opened(run_open(&fixture, "en", None));
        no_check(&fixture, &result);
        assert_none_notice(&fixture, &result);
    }
}

#[test]
fn real_iso_d34_detect_cargo_hint() {
    if skip_unmapped_root() {
        return;
    }
    for (lang, message) in [
        (
            "en",
            "Found Cargo.toml. The host has no Rust toolchain for sandbox checks.",
        ),
        (
            "zh-TW",
            "找到 Cargo.toml。主機沒有可供沙箱檢查使用的 Rust 工具鏈。",
        ),
    ] {
        let fixture = setup(|repo| fs::write(repo.join("Cargo.toml"), "").unwrap());
        let result = opened(run_open(&fixture, lang, None));
        no_check(&fixture, &result);
        assert_checks_hint(&fixture, &result, lang, &format!(" {message}"));
        assert_eq!(result["checksHintReason"], "rust_toolchain_missing");
    }
}

#[test]
fn real_iso_d34_project_open_detects_installed_cargo() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = setup_real(|repo| fs::write(repo.join("Cargo.toml"), "[workspace]").unwrap());
    let rustup = fixture.root.join("home/.rustup");
    let toolchain = rustup.join("toolchains/stable-fixture");
    fs::create_dir_all(toolchain.join("lib/rustlib")).unwrap();
    fs::create_dir(toolchain.join("bin")).unwrap();
    fs::write(
        rustup.join("settings.toml"),
        "default_toolchain = \"stable-fixture\"",
    )
    .unwrap();
    for tool in ["cargo", "rustc"] {
        wefton_testkit::exec_fixture::write_executable(
            &toolchain.join("bin").join(tool),
            b"#!/bin/sh\nexit 0\n",
            0o755,
        )
        .unwrap();
    }
    let result = opened(run_open(&fixture, "en", None));
    assert_eq!(result["checksSource"], "detected");
    assert_eq!(result["requiredChecks"], json!(["test"]));
    wait_for_trial(&fixture, result["id"].as_str().unwrap());
    assert_eq!(
        policy(&fixture, &result)["sandbox_checks"]["test"]["argv"],
        json!(["cargo", "test", "--offline"])
    );
}

#[test]
fn d34_doctor_reports_missing_toolchain_in_both_languages() {
    let root = tempfile::tempdir().unwrap();
    for (lang, message) in [
        ("en", "The host has no Rust toolchain."),
        ("zh-TW", "主機沒有 Rust 工具鏈。"),
    ] {
        let output = crate::harness::ext::wefton_command()
            .args(["doctor", "--no-canary", "--data-dir"])
            .arg(root.path())
            .env("HOME", root.path())
            .env("WEFTON_LANG", lang)
            .env_remove("WEFTON_AGENT_ID")
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["rustToolchain"]["reason"], "rust_toolchain_missing");
        assert_eq!(report["rustToolchain"]["message"], message);
    }
}

#[test]
fn real_iso_detect_go_hint_when_missing() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = setup(|repo| {
        fs::write(repo.join("go.mod"), "").unwrap();
    });
    let result = opened(run_open(&fixture, "en", None));
    no_check(&fixture, &result);
    let hint = result["checksHint"].as_str().unwrap();
    assert!(hint.contains("go.mod") && hint.contains("provide go"));
}

#[test]
fn real_iso_detect_python_pytest() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = setup(|repo| {
        fs::write(repo.join("pyproject.toml"), "[project]\n").unwrap();
        fs::write(
            repo.join("test_sum.py"),
            "def test_sum(): assert 1+1 == 2\n",
        )
        .unwrap();
    });
    let bin = fixture.root.join("bin");
    wefton_testkit::exec_fixture::write_executable(
        &bin.join("pytest"),
        b"#!/bin/sh\nexit 0\n",
        0o755,
    )
    .unwrap();
    let result = opened(run_open_with(&fixture, "en", None, |command| {
        command.env("WEFTON_TEST_CHECK_TOOLS", bin.display().to_string());
    }));
    assert_eq!(result["checksSource"], "detected");
    assert_eq!(result["requiredChecks"], json!(["test"]));
    wait_for_trial(&fixture, result["id"].as_str().unwrap());
    assert_eq!(
        policy(&fixture, &result)["sandbox_checks"]["test"]["argv"],
        json!(["pytest"])
    );
}

#[test]
fn real_iso_detect_python_mixed_prefers_pytest() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = setup(|repo| {
        fs::write(
            repo.join("test_plain.py"),
            "def test_sum(): assert 1+2 == 3\n",
        )
        .unwrap();
        fs::write(
            repo.join("test_case.py"),
            "import unittest\nclass T(unittest.TestCase):\n    def test_ok(self): self.assertTrue(True)\n",
        )
        .unwrap();
    });
    let bin = fixture.root.join("bin");
    wefton_testkit::exec_fixture::write_executable(
        &bin.join("pytest"),
        b"#!/bin/sh\nexit 0\n",
        0o755,
    )
    .unwrap();
    wefton_testkit::exec_fixture::write_executable(
        &bin.join("python3"),
        b"#!/bin/sh\nexit 0\n",
        0o755,
    )
    .unwrap();
    let result = opened(run_open_with(&fixture, "en", None, |command| {
        command.env("WEFTON_TEST_CHECK_TOOLS", bin.display().to_string());
    }));
    assert_eq!(result["checksSource"], "detected");
    assert_eq!(
        policy(&fixture, &result)["sandbox_checks"]["test"]["argv"],
        json!(["pytest"])
    );
    let hint = result["checksHint"].as_str().unwrap();
    assert!(
        hint.contains("test (pytest)") && !hint.contains("python3"),
        "{hint}"
    );
}

#[test]
fn real_iso_detect_go_test() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = setup(|repo| {
        fs::write(repo.join("go.mod"), "module fixture\n").unwrap();
    });
    let bin = fixture.root.join("bin");
    wefton_testkit::exec_fixture::write_executable(&bin.join("go"), b"#!/bin/sh\nexit 0\n", 0o755)
        .unwrap();
    let result = opened(run_open_with(&fixture, "en", None, |command| {
        command.env("WEFTON_TEST_CHECK_TOOLS", bin.display().to_string());
    }));
    assert_eq!(result["checksSource"], "detected");
    assert_eq!(result["requiredChecks"], json!(["test"]));
    wait_for_trial(&fixture, result["id"].as_str().unwrap());
    assert_eq!(
        policy(&fixture, &result)["sandbox_checks"]["test"]["argv"],
        json!(["go", "test", "./..."])
    );
}

#[test]
fn real_iso_detect_npm_when_provided() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = setup(|repo| fs::write(repo.join("package.json"), PACKAGE).unwrap());
    let bin = fixture.root.join("bin");
    wefton_testkit::exec_fixture::write_executable(&bin.join("npm"), b"#!/bin/sh\nexit 0\n", 0o755)
        .unwrap();
    let result = opened(run_open_with(&fixture, "en", None, |command| {
        command.env("WEFTON_TEST_CHECK_TOOLS", bin.display().to_string());
    }));
    assert_eq!(result["checksSource"], "detected");
    assert_eq!(result["requiredChecks"], json!(["test"]));
    // The detached trial writes to this fixture's data directory.
    wait_for_trial(&fixture, result["id"].as_str().unwrap());
    assert_eq!(
        policy(&fixture, &result)["sandbox_checks"]["test"]["argv"],
        json!(["npm", "test"])
    );
}

#[test]
fn real_iso_detect_npm_on_selected_branch_without_checking_it_out() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = setup(|repo| fs::write(repo.join("package.json"), PACKAGE).unwrap());
    super::git(&fixture.repo, &["branch", "release"]);
    super::git(&fixture.repo, &["rm", "-q", "package.json"]);
    super::git(&fixture.repo, &["commit", "-qm", "remove npm on topic"]);
    let mut args = super::open_args(&fixture.flags());
    args.extend(["--main-branch".into(), "release".into()]);
    let result = opened(run_open_args(&fixture, "en", args, |_| {}));
    assert_checks_hint(
        &fixture,
        &result,
        "en",
        " Found package.json. The host does not provide npm, so no check was added for them.",
    );
    assert!(!fixture.repo.join("package.json").exists());
    assert!(!result.to_string().contains("PRIVATE_FIXTURE_CONTENT"));
}

#[test]
fn real_iso_checkfind_uses_nested_markers_only_from_selected_main() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = setup(|repo| {
        fs::create_dir(repo.join("app")).unwrap();
        fs::write(repo.join("app/Makefile"), "test:\n\ttrue\n").unwrap();
        symlink("app/Makefile", repo.join("test.sh")).unwrap();
    });
    super::git(&fixture.repo, &["branch", "release"]);
    super::git(&fixture.repo, &["rm", "-q", "app/Makefile", "test.sh"]);
    fs::write(fixture.repo.join("test.sh"), "exit 42\n").unwrap();
    super::git(&fixture.repo, &["add", "test.sh"]);
    super::git(&fixture.repo, &["commit", "-qm", "other checks on topic"]);
    let bin = fixture.root.join("bin");
    wefton_testkit::exec_fixture::write_executable(
        &bin.join("make"),
        b"#!/bin/sh\nexit 0\n",
        0o755,
    )
    .unwrap();
    let mut args = super::open_args(&fixture.flags());
    args.extend(["--main-branch".into(), "release".into()]);
    let result = opened(run_open_args(&fixture, "en", args, |command| {
        command.env("WEFTON_TEST_CHECK_TOOLS", &bin);
    }));
    assert_eq!(result["checksSource"], "detected", "{result}");
    assert_eq!(result["requiredChecks"], json!(["test-app"]));
    let trial = wait_for_trial(&fixture, result["id"].as_str().unwrap());
    let rows = trial["checksTrial"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["name"], "test-app");
    assert_eq!(rows[0]["cwd"], "app");
    assert_eq!(rows[0]["argv"], json!(["make", "test"]));
    assert_eq!(rows[0]["main"], result["head"]);
    assert_eq!(
        wefton_foundation::fs_probe::read_regular_file_bounded(&fixture.repo.join("test.sh"), 8)
            .unwrap(),
        b"exit 42\n"
    );
}

#[test]
fn real_iso_detect_none() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = setup(|repo| {
        fs::create_dir(repo.join("nested")).unwrap();
        fs::write(repo.join("nested/package.json"), "{}").unwrap();
    });
    let result = opened(run_open(&fixture, "en", None));
    no_check(&fixture, &result);
    assert_none_notice(&fixture, &result);
    let id = result["id"].as_str().unwrap();
    // No notice is queued: the inbox stays empty, and the result stands
    // in the answers instead. `status` names the project with the
    // command that sets checks.
    take_discovery(&fixture, id, 0);
    let status = opened(run_open_args(&fixture, "en", vec!["status".into()], |_| {}));
    let entry = &status["checksNone"][0];
    assert_eq!(entry["project"], json!(id), "{status}");
    assert!(
        entry["message"]
            .as_str()
            .is_some_and(|message| message.contains("no project checks configured")
                && message.contains("checks.json")),
        "{status}"
    );
    assert!(
        entry["command"].as_str().is_some_and(|command| command
            .contains("wefton project checks set")
            && command.contains(id)),
        "{status}"
    );
    let again = opened(run_reopen(&fixture, "en"));
    assert_none_notice(&fixture, &again);
    take_discovery(&fixture, id, 0);
}

#[test]
fn real_iso_open_hint_zh_tw() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = setup(|repo| fs::write(repo.join("package.json"), PACKAGE).unwrap());
    let result = opened(run_open(&fixture, "zh-TW", None));
    assert_checks_hint(
        &fixture,
        &result,
        "zh-TW",
        " 找到 package.json。主機未提供 npm，因此未新增對應的檢查。",
    );
    no_check(&fixture, &result);
}

#[test]
fn real_iso_open_file_wins_over_detection() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = setup(|repo| fs::write(repo.join("package.json"), PACKAGE).unwrap());
    let file = fixture.root.join("explicit.json");
    fs::write(&file, r#"{"lint":{"argv":["sh","./lint.sh"]}}"#).unwrap();
    let result = opened(run_open(&fixture, "en", Some(&file)));
    assert_eq!(result["checksSource"], "file");
    assert!(result.get("checksHint").is_none());
    assert_eq!(result["requiredChecks"], json!(["lint"]));
    assert_eq!(
        policy(&fixture, &result)["sandbox_checks"]["lint"]["argv"],
        json!(["sh", "./lint.sh"])
    );
}

#[test]
fn real_iso_explicit_cargo_file_accepted_with_toolchain() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = setup(|repo| fs::write(repo.join("Cargo.toml"), "[workspace]").unwrap());
    // The child opens with this home, so its toolchain probe finds the
    // fixture exactly as detection's does: one rule for both.
    let rustup = fixture.root.join("home/.rustup");
    let toolchain = rustup.join("toolchains/stable-fixture");
    fs::create_dir_all(toolchain.join("lib/rustlib")).unwrap();
    fs::create_dir(toolchain.join("bin")).unwrap();
    fs::write(
        rustup.join("settings.toml"),
        "default_toolchain = \"stable-fixture\"",
    )
    .unwrap();
    for tool in ["cargo", "rustc"] {
        wefton_testkit::exec_fixture::write_executable(
            &toolchain.join("bin").join(tool),
            b"#!/bin/sh\nexit 0\n",
            0o755,
        )
        .unwrap();
    }
    let file = fixture.root.join("explicit.json");
    fs::write(&file, r#"{"test":{"argv":["cargo","test","--offline"]}}"#).unwrap();
    let result = opened(run_open(&fixture, "en", Some(&file)));
    assert_eq!(result["checksSource"], "file");
    assert_eq!(result["requiredChecks"], json!(["test"]));
    assert_eq!(
        policy(&fixture, &result)["sandbox_checks"]["test"]["argv"],
        json!(["cargo", "test", "--offline"])
    );
}

#[test]
fn real_iso_explicit_cargo_file_refused_without_toolchain() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = setup(|repo| fs::write(repo.join("Cargo.toml"), "[workspace]").unwrap());
    let file = fixture.root.join("explicit.json");
    fs::write(&file, r#"{"test":{"argv":["cargo","test","--offline"]}}"#).unwrap();
    let output = run_open(&fixture, "en", Some(&file));
    assert!(
        !output.status.success(),
        "cargo without a toolchain is refused"
    );
    let message = stderr(&output);
    assert!(
        message.contains("`cargo`") && message.contains("rustup toolchain install stable"),
        "refusal names the tool and the remedy: {message}"
    );
    assert!(
        store(&fixture.data)
            .list("projects", &|_| true)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn real_iso_open_file_rejects_unavailable_executable() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = setup(|repo| fs::write(repo.join("package.json"), PACKAGE).unwrap());
    let file = fixture.root.join("explicit.json");
    fs::write(&file, r#"{"test":{"argv":["npm","test"]}}"#).unwrap();
    let output = run_open(&fixture, "en", Some(&file));
    assert!(!output.status.success());
    let message = stderr(&output);
    assert!(
        message.contains("`npm`")
            && message.contains("/usr/bin")
            && message.contains("system package manager"),
        "refusal names the tool, its lookup and the remedy: {message}"
    );
    assert!(
        store(&fixture.data)
            .list("projects", &|_| true)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn real_iso_open_reuse_does_not_detect() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = setup(|repo| fs::write(repo.join("test.sh"), "exit 0\n").unwrap());
    let checks = fixture.root.join("checks.json");
    fs::write(&checks, r#"{"test":{"argv":["sh","./test.sh"]}}"#).unwrap();
    let first = opened(run_open(&fixture, "en", Some(&checks)));
    assert_eq!(first["requiredChecks"], json!(["test"]));
    store(&fixture.data)
        .update(
            "projects",
            first["id"].as_str().unwrap(),
            None,
            &mut |row| {
                let Some(JsonValue::Object(policy)) = row.fields.get_mut("policy") else {
                    panic!("expected persisted project policy");
                };
                let names = policy.remove("required_checks").unwrap();
                policy.insert("requiredChecks".into(), names);
                Ok(None)
            },
        )
        .unwrap();
    let saved = policy(&fixture, &first);
    fs::create_dir(fixture.repo.join("package.json")).unwrap();
    let second = opened(run_reopen(&fixture, "en"));
    assert_eq!(second["id"], first["id"]);
    assert_eq!(second["reused"], true);
    assert_eq!(second["checksSource"], "file");
    assert_eq!(second["requiredChecks"], first["requiredChecks"]);
    assert!(second.get("checksHint").is_none());
    assert_eq!(policy(&fixture, &second), saved);
}

#[test]
#[cfg(target_arch = "x86_64")]
fn real_iso_open_detects_shell_check_stored_and_audited() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = setup_real(|repo| {
        fs::write(repo.join("test.sh"), "exit 0\n").unwrap();
        fs::write(repo.join("Cargo.toml"), "").unwrap();
    });
    let result = opened(run_open(&fixture, "en", None));
    assert_eq!(result["checksSource"], "detected");
    assert_eq!(result["requiredChecks"], json!(["test"]));
    let hint = result["checksHint"].as_str().unwrap();
    assert!(
        hint.starts_with("Found Cargo.toml.")
            && hint.contains("test (sh ./test.sh)")
            && hint.contains("trial running")
            && hint.contains("wefton project checks set"),
        "{hint}"
    );
    assert_eq!(result["checksHintReason"], "rust_toolchain_missing");
    let trial = wait_for_trial(&fixture, result["id"].as_str().unwrap());
    assert_eq!(trial["requiredChecks"], json!(["test"]), "{trial}");
    let policy = policy(&fixture, &result);
    assert_eq!(
        policy["sandbox_checks"]["test"]["argv"],
        json!(["sh", "./test.sh"])
    );
    assert_eq!(policy["required_checks"], json!(["test"]));
    let audit = open_audit_log(AuditLogOptions {
        file: fixture.data.join(wefton_foundation::AUDIT_LOG_FILE),
        lock_timeout: Duration::from_secs(10),
        max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
    });
    let rows = audit.read_since(0, &mut |_| {}).unwrap();
    let audit = rows
        .into_iter()
        .find(|row| row.action == "project.open")
        .unwrap();
    let data: Value = serde_json::from_str(&canonical_json(&audit.data)).unwrap();
    assert_eq!(data["checksSource"], "detected");
}

fn refused(output: Output, message: &str) {
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let err = stderr(&output);
    assert!(err.contains(message), "{err}");
    assert!(err.contains("(reason=check_package_json_refused)"), "{err}");
    assert!(!err.contains("PRIVATE_FIXTURE_CONTENT"), "{err}");
}

#[test]
fn real_iso_fifo_package_json_refused() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = setup(|_| {});
    assert!(
        Command::new("mkfifo")
            .arg(fixture.repo.join("package.json"))
            .status()
            .unwrap()
            .success()
    );
    refused(run_open(&fixture, "en", None), PACKAGE_REFUSED);
}

#[test]
#[cfg(target_env = "gnu")]
fn real_iso_swapped_fifo_package_json_refused() {
    if skip_unmapped_root() {
        return;
    }
    use std::os::unix::fs::FileTypeExt;

    let fixture = setup(|repo| fs::write(repo.join("package.json"), PACKAGE).unwrap());
    let source = fixture.root.join("fifo");
    let target = fixture.repo.join("package.json");
    assert!(
        Command::new("mkfifo")
            .arg(&source)
            .status()
            .unwrap()
            .success()
    );
    let shim = fixture.root.join("swap.so");
    let compile = Command::new("cc")
        .args(["-shared", "-fPIC", "-o"])
        .arg(&shim)
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/it/support/simp_checks_swap.c"))
        .arg("-ldl")
        .output()
        .unwrap();
    assert!(compile.status.success(), "{}", stderr(&compile));
    // The loader splits LD_PRELOAD on spaces and colons, which the fixture
    // root may carry; the guard keeps the staged copy alive for the child.
    let staged = wefton_testkit::preload::stage_preload_library(&shim).unwrap();
    let output = run_open_with(&fixture, "en", None, |command| {
        command
            .env("LD_PRELOAD", staged.path())
            .env("WEFTON_TEST_CHECK_FIFO", &source)
            .env("WEFTON_TEST_CHECK_PACKAGE", &target);
    });
    assert!(target.symlink_metadata().unwrap().file_type().is_fifo());
    refused(output, PACKAGE_REFUSED);
}

#[test]
fn real_iso_non_regular_package_json_refused() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = setup(|_| {});
    let path = fixture.repo.join("package.json");
    fs::create_dir(&path).unwrap();
    refused(run_open(&fixture, "en", None), PACKAGE_REFUSED);
    fs::remove_dir(&path).unwrap();
    let target = fixture.root.join("target.json");
    fs::write(&target, PACKAGE).unwrap();
    symlink(&target, &path).unwrap();
    refused(run_open(&fixture, "en", None), PACKAGE_REFUSED);
}

#[test]
fn real_iso_oversized_package_json_refused() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = setup(|repo| {
        let mut bytes = PACKAGE.as_bytes().to_vec();
        bytes.resize(1024 * 1024 + 1, b' ');
        fs::write(repo.join("package.json"), bytes).unwrap();
    });
    refused(run_open(&fixture, "en", None), PACKAGE_REFUSED);
    refused(
        run_open(&fixture, "zh-TW", None),
        "拒絕 package.json：必須是可讀取且不超過 1 MiB 的一般檔案",
    );
}

#[test]
fn real_iso_package_json_at_the_cap_is_detected() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = setup(|repo| {
        let mut bytes = PACKAGE.as_bytes().to_vec();
        bytes.resize(1024 * 1024, b' ');
        fs::write(repo.join("package.json"), bytes).unwrap();
    });
    let result = opened(run_open(&fixture, "en", None));
    no_check(&fixture, &result);
    assert!(result["checksHint"].as_str().unwrap().contains("npm"));
}

#[test]
#[cfg(target_arch = "x86_64")]
fn real_iso_detected_shell_check_runs() {
    if skip_unmapped_root() {
        return;
    }
    report_detected_check(false);
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "test-runtime"))]
fn real_iso_checkgap_first_report_runs_while_main_trial_is_pending() {
    if skip_unmapped_root() {
        return;
    }
    report_detected_check(true);
}

#[cfg(target_arch = "x86_64")]
fn report_detected_check(pending: bool) {
    let script = "exit 7\n";
    let fixture = if pending {
        setup_real(|repo| fs::write(repo.join("test.sh"), "exit 0\n").unwrap())
    } else {
        setup(|repo| fs::write(repo.join("test.sh"), script).unwrap())
    };
    let project = if pending {
        // Crash after publishing the policy and before launching the trial.
        // This ordering remains deterministic even on a slow build host.
        let output = run_open_with(&fixture, "en", None, |command| {
            command.env("WEFTON_TEST_PROJECT_OPEN_INTERRUPT", "published");
        });
        assert_eq!(output.status.code(), Some(99), "{}", stderr(&output));
        let mut rows = store(&fixture.data).list("projects", &|_| true).unwrap();
        assert_eq!(rows.len(), 1);
        rows.remove(0).id
    } else {
        let result = opened(run_open(&fixture, "en", None));
        assert_eq!(result["checksSource"], "detected");
        result["id"].as_str().unwrap().to_owned()
    };
    let project = project.as_str();
    if !pending {
        let bwrap = "/usr/bin/bwrap";
        let config_path = fixture.data.join("sandbox.json");
        let mut config: Value =
            serde_json::from_reader(fs::File::open(&config_path).unwrap()).unwrap();
        config["runtime"] = json!("bubblewrap");
        config["backend"] = json!("bubblewrap");
        config["executable"] = json!(bwrap);
        fs::write(config_path, config.to_string()).unwrap();
        fs::write(
            fixture.data.join("sandbox/authority.json"),
            json!({"backend":"bwrap","binary":bwrap}).to_string(),
        )
        .unwrap();
        wait_for_trial(&fixture, project);
        let required = run_open_args(
            &fixture,
            "en",
            [
                "project",
                "checks",
                "require",
                "--project",
                project,
                "--check",
                "test",
                "--actor",
                "human:test",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            |_| {},
        );
        assert!(required.status.success(), "{}", stderr(&required));
    }
    let branch = format!("wefton/{}/worker-1", &project[..16]);
    let registered = fixture.root.join("registered-worktree");
    // A private copy (the D31 shape): the report guard only accepts a
    // worktree whose metadata lives inside itself, never a linked worktree.
    super::git(
        &fixture.root,
        &[
            "clone",
            "-q",
            fixture.repo.to_str().unwrap(),
            registered.to_str().unwrap(),
        ],
    );
    super::git(&registered, &["checkout", "-qb", &branch]);
    let store = store(&fixture.data.join("projects").join(project));
    let insert = |collection, id: &str, body: Value| {
        let JsonValue::Object(fields) =
            wefton_storage::st_state_files::parse_json_text(&body.to_string()).unwrap()
        else {
            unreachable!();
        };
        store
            .insert(
                collection,
                &InsertRecord {
                    id: id.into(),
                    fields,
                },
            )
            .unwrap();
    };
    insert(
        "agents",
        "worker-1",
        json!({
            "projectId": project, "name":"worker-1", "role":"worker", "runtimePluginId":"runtime","status":"IDLE",
            "createdAt":"2025-01-01T00:00:00.000Z",
            "modelSelection":{"model":"route","effort":"route"},
            "worktree": registered,
        }),
    );
    insert(
        "tasks",
        "task-check-shell",
        json!({
            "projectId": project, "state":"ASSIGNED", "assignee":"worker-1",
        }),
    );
    if pending {
        fs::write(registered.join("test.sh"), script).unwrap();
        super::git(&registered, &["add", "test.sh"]);
        super::git(&registered, &["commit", "-q", "-m", "break test.sh"]);
    }
    let tip = super::git(&registered, &["rev-parse", "HEAD"]);
    let failed_precheck = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args([
            "task",
            "precheck",
            "task-check-shell",
            "--project",
            project,
            "--actor",
            "agent:worker-1",
            "--tip",
            &tip,
            "--data-dir",
        ])
        .arg(&fixture.data)
        .env("HOME", fixture.root.join("home"))
        .output()
        .unwrap();
    assert!(!failed_precheck.status.success());
    let precheck_json: Value = serde_json::from_slice(&failed_precheck.stdout).unwrap();
    assert_eq!(precheck_json["status"], "failed");
    assert_eq!(precheck_json["steps"][0]["exitCode"], 7);

    fs::write(
        registered.join("test.sh"),
        "printf 'detected script ran\\n'\nexit 0\n",
    )
    .unwrap();
    super::git(&registered, &["add", "test.sh"]);
    super::git(&registered, &["commit", "-q", "-m", "fix test.sh"]);
    let green_tip = super::git(&registered, &["rev-parse", "HEAD"]);

    let passed_precheck = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args([
            "task",
            "precheck",
            "task-check-shell",
            "--project",
            project,
            "--actor",
            "agent:worker-1",
            "--tip",
            &green_tip,
            "--data-dir",
        ])
        .arg(&fixture.data)
        .env("HOME", fixture.root.join("home"))
        .output()
        .unwrap();
    assert!(
        passed_precheck.status.success(),
        "{}",
        stderr(&passed_precheck)
    );

    if pending {
        assert_eq!(
            show_checks(&fixture, project)["checks"]["test"]["trial"],
            "not_tried"
        );
    }
    let green_summary = format!("done tip={green_tip}");
    let output = crate::harness::ext::wefton_command()
        .args([
            "task",
            "report",
            "task-check-shell",
            "--summary",
            &green_summary,
            "--actor",
            "agent:worker-1",
            "--data-dir",
        ])
        .arg(&fixture.data)
        .env("HOME", fixture.root.join("home"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    let task = store.get("tasks", "task-check-shell").unwrap().unwrap();
    let checks: Value = serde_json::from_str(&canonical_json(&task.fields["checks"])).unwrap();
    assert_eq!(checks[0]["name"], "test");
    assert_eq!(checks[0]["exitCode"], 0);
    assert!(checks[0]["logSha256"].is_string());
    if pending {
        let reopened = opened(run_reopen(&fixture, "en"));
        assert_eq!(reopened["id"], project);
        assert_eq!(
            wait_for_trial(&fixture, project)["checksTrial"][0]["outcome"],
            "passed"
        );
    }
}

#[test]
fn doctor_distinguishes_registry_readiness_from_a_real_turn() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("runtimes");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("registry.json"), serde_json::to_vec(&json!({
        "version":1,
        "runtimes":[{"id":"meta.muse","plugin_version":"1.4.28","state":"READY","path":"/missing/muse"}]
    })).unwrap()).unwrap();
    let output = crate::harness::ext::wefton_command()
        .args(["doctor", "--no-canary", "--data-dir"])
        .arg(root.path())
        .env("HOME", root.path())
        .env_remove("WEFTON_AGENT_ID")
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["turn"]["modelCalled"], false);
    assert_eq!(report["turn"]["registered"][0]["runtime"], "meta.muse");
    assert_eq!(report["turn"]["registered"][0]["executablePresent"], false);
    assert_eq!(report["ok"], false);
    assert!(report["rustToolchain"]["publicCacheProjected"].is_null());
}

#[test]
fn doctor_detects_replaced_ready_executable_without_running_it() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("runtimes");
    fs::create_dir(&dir).unwrap();
    let path = root.path().join("antigravity");
    wefton_testkit::exec_fixture::write_executable(&path, b"#!/bin/sh\nexit 1\n", 0o700).unwrap();
    let row = json!({"id":"google.agy","plugin_version":"1.5.30","state":"READY","path":path,"digest":"0".repeat(64)});
    fs::write(
        dir.join("registry.json"),
        serde_json::to_vec(&json!({"version":1,"runtimes":[row]})).unwrap(),
    )
    .unwrap();
    let output = crate::harness::ext::wefton_command()
        .args(["doctor", "--no-canary", "--data-dir"])
        .arg(root.path())
        .env("HOME", root.path())
        .env_remove("WEFTON_AGENT_ID")
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let registered = &report["turn"]["registered"][0];
    assert_eq!(registered["executablePresent"], true);
    assert_eq!(registered["matchesRegisteredDigest"], false);
    // Doctor resolves the runtime's sign-in files and finds none here.
    assert_eq!(registered["loginFilePresent"], false);
    assert_eq!(report["ok"], false);
    assert!(!output.status.success());
}

fn take_discovery(fixture: &Fixture, id: &str, count: usize) -> Vec<String> {
    use wefton_state_ports::leader_inbox::peek_result;
    let project = store(&fixture.data.join("projects").join(id));
    let until = Instant::now() + Duration::from_secs(30);
    while peek_result(&project, id)
        .unwrap()
        .0
        .iter()
        .filter(|n| n.kind == "check_discovery")
        .count()
        < count
    {
        assert!(Instant::now() < until, "missing discovery notice");
        std::thread::sleep(Duration::from_millis(100));
    }
    let messages: Vec<_> = peek_result(&project, id)
        .unwrap()
        .0
        .into_iter()
        .filter(|n| n.kind == "check_discovery")
        .map(|n| n.text)
        .collect();
    assert_eq!(messages.len(), count, "{messages:?}");
    messages
}

#[test]
fn real_iso_checkfind_separate_checks_and_rows_in_answers() {
    let fixture = setup_real(|repo| {
        for (dir, name) in [("page", "index.html"), ("server", "server.py")] {
            fs::create_dir(repo.join(dir)).unwrap();
            fs::write(repo.join(dir).join(name), "hello").unwrap();
            fs::write(
                repo.join(dir).join("test.sh"),
                format!("grep -q hello {name}\n"),
            )
            .unwrap();
        }
    });
    let first = opened(run_open(&fixture, "en", None));
    let id = first["id"].as_str().unwrap();
    // The open answer names the found checks once, with the set command.
    // No notice is queued for them.
    let hint = first["checksHint"].as_str().unwrap();
    assert!(
        hint.starts_with("found your tests: ")
            && hint.contains("test-page")
            && hint.contains("test-server")
            && hint.contains("trial running")
            && hint.contains("wefton project checks set")
            && !hint.contains('\n'),
        "{hint}"
    );
    assert_eq!(first["checksHintReason"], "checks_detected");
    take_discovery(&fixture, id, 0);
    let until = Instant::now() + Duration::from_secs(60);
    let status = loop {
        let shown = show_checks(&fixture, id);
        let done = shown["checksTrial"].as_array().is_some_and(|rows| {
            rows.len() == 2 && rows.iter().all(|row| row["outcome"] == "passed")
        });
        if done {
            break shown;
        }
        assert!(Instant::now() < until, "trials did not finish: {shown}");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(
        status["requiredChecks"],
        json!(["test-page", "test-server"])
    );
    for (i, dir) in ["page", "server"].iter().enumerate() {
        assert_eq!(status["checksTrial"][i]["cwd"], *dir);
        assert_eq!(status["checksTrial"][i]["outcome"], "passed");
    }
    // A project with checks is absent from the no-checks answer.
    let report = opened(run_open_args(&fixture, "en", vec!["status".into()], |_| {}));
    assert!(
        report.get("checksNone").is_none_or(|none| !none
            .as_array()
            .unwrap()
            .iter()
            .any(|listed| listed["project"].as_str() == Some(id))),
        "{report}"
    );
    let reopened = opened(run_reopen(&fixture, "en"));
    assert_eq!(reopened["checksTrial"].as_array().unwrap().len(), 2);
    assert_eq!(opened(run_reopen(&fixture, "en"))["checksTrial"], json!([]));
    take_discovery(&fixture, id, 0);
}

#[test]
fn real_iso_checkfind_retries_short_trial_once_on_unchanged_main() {
    let fixture = setup_real(|repo| {
        fs::write(
            repo.join("test.sh"),
            "echo 'network is unreachable' >&2\nexit 77\n",
        )
        .unwrap();
    });
    let first = opened(run_open(&fixture, "en", None));
    let id = first["id"].as_str().unwrap();
    // The failed trial asks in the answers, never as a notice: the trial
    // row carries the detail, `status` names the wait, and the reopen
    // names the require command.
    take_discovery(&fixture, id, 0);
    let status = wait_for_trial(&fixture, id);
    assert_eq!(status["requiredChecks"], json!([]), "{status}");
    let row = &status["checksTrial"][0];
    assert_ne!(row["outcome"], "passed", "{status}");
    assert!(
        row.to_string().contains("network is unreachable"),
        "{status}"
    );
    let report = opened(run_open_args(&fixture, "en", vec!["status".into()], |_| {}));
    let entry = &report["checksTrialPending"][id][0];
    assert_eq!(entry["check"], json!("test"), "{report}");
    assert!(
        entry["message"]
            .as_str()
            .is_some_and(|message| message.contains("did not pass on main")),
        "{report}"
    );
    assert!(
        entry["command"].as_str().is_some_and(|command| command
            .contains("wefton project checks require")
            && command.contains(id)),
        "{report}"
    );
    let reopened = opened(run_reopen(&fixture, "en"));
    assert!(
        reopened["checksTrial"][0]["require"]
            .as_str()
            .unwrap()
            .contains("wefton project checks require"),
        "{reopened}"
    );
    let global = store(&fixture.data);
    global
        .update("projects", id, None, &mut |project| {
            let Some(JsonValue::Object(rows)) = project.fields.get_mut("checkTrials") else {
                panic!()
            };
            let Some(JsonValue::Object(row)) = rows.get_mut("test") else {
                panic!()
            };
            let main = row.remove("main").unwrap();
            row.insert("outcome".into(), JsonValue::String("not_tried".into()));
            project.fields.insert("checkTrialCommit".into(), main);
            Ok(Some(project.clone()))
        })
        .unwrap();
    opened(run_reopen(&fixture, "en"));
    let until = Instant::now() + Duration::from_secs(40);
    let trial = loop {
        let shown = show_checks(&fixture, id);
        let row = &shown["checksTrial"][0];
        if row["outcome"] == "unavailable" {
            assert_eq!(shown["requiredChecks"], json!([]));
            break row.clone();
        }
        assert!(Instant::now() < until, "{shown}");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(trial["main"].is_string());
    opened(run_reopen(&fixture, "en"));
    assert_eq!(show_checks(&fixture, id)["checksTrial"][0], trial);
    take_discovery(&fixture, id, 0);
}

/// Type a printed `wefton ...` line: the same shell words, in the same
/// repo. The line carries its own `--data-dir`, which must name this
/// fixture; the runner appends the fixture's own after it is stripped.
fn run_typed(fixture: &Fixture, line: &str) -> Output {
    let words = shlex::split(line).unwrap();
    assert_eq!(words.first().map(String::as_str), Some("wefton"), "{line}");
    let mut typed: Vec<String> = Vec::new();
    let mut rest = words[1..].iter();
    while let Some(word) = rest.next() {
        if word == "--data-dir" {
            let dir = rest.next().expect("a --data-dir value");
            assert_eq!(
                std::path::Path::new(dir).canonicalize().unwrap(),
                fixture.data,
                "{line}"
            );
        } else if let Some(dir) = word.strip_prefix("--data-dir=") {
            assert_eq!(
                std::path::Path::new(dir).canonicalize().unwrap(),
                fixture.data,
                "{line}"
            );
        } else {
            typed.push(word.clone());
        }
    }
    run_open_args(fixture, "en", typed, |command| {
        command.env_remove("WEFTON_ACTOR");
        command.env_remove("WEFTON_DATA_DIR");
    })
}

/// The checks file the missing-file error shows: the JSON object after
/// "e.g. ", brace-matched so nested objects survive.
fn shown_checks_file(stderr: &str) -> String {
    let start = stderr.find("e.g. ").expect("the shown file") + "e.g. ".len();
    let bytes = stderr.as_bytes();
    let mut depth = 0;
    for (i, byte) in bytes.iter().enumerate().skip(start) {
        match byte {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return stderr[start..=i].to_owned();
                }
            }
            _ => {}
        }
    }
    panic!("no checks file shown: {stderr}");
}

fn create_task(fixture: &Fixture, id: &str, brief: &str, request: &str) -> Value {
    let path = fixture.root.join(format!("brief-{request}.md"));
    fs::write(&path, brief).unwrap();
    opened(run_open_args(
        fixture,
        "en",
        vec![
            "task".into(),
            "create".into(),
            "--brief-file".into(),
            path.to_str().unwrap().into(),
            "--project".into(),
            id.into(),
            "--actor".into(),
            "human:test".into(),
            "--request-id".into(),
            request.into(),
            "--json".into(),
        ],
        |_| {},
    ))
}

fn acceptance_lines(answer: &Value) -> Vec<String> {
    answer["acceptance"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line.as_str().unwrap().to_owned())
        .collect()
}

const R5_BRIEF: &str = "goal: build\nacceptance: test; inspect\nconstraints: local\n";

#[test]
fn real_iso_checkfind_none_task_create_once_and_typed_set() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = setup(|repo| {
        fs::create_dir(repo.join("nested")).unwrap();
        fs::write(repo.join("nested/package.json"), "{}").unwrap();
    });
    let result = opened(run_open(&fixture, "en", None));
    no_check(&fixture, &result);
    let id = result["id"].as_str().unwrap().to_owned();
    // The first task create carries the no-checks line with the command.
    let first = create_task(&fixture, &id, R5_BRIEF, "r5-none-1");
    let lines = acceptance_lines(&first);
    assert!(
        lines.iter().any(|line| line.starts_with(
            "nothing will be run for this task; to set checks: wefton project checks set"
        )),
        "{lines:?}"
    );
    // The second stays silent: once per project.
    let second = create_task(&fixture, &id, R5_BRIEF, "r5-none-2");
    let lines = acceptance_lines(&second);
    assert!(
        !lines
            .iter()
            .any(|line| line.contains("nothing will be run")),
        "{lines:?}"
    );
    // Status carries the sentence and the command for the project.
    let status = opened(run_open_args(&fixture, "en", vec!["status".into()], |_| {}));
    let entry = status["checksNone"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["project"].as_str() == Some(id.as_str()))
        .cloned()
        .unwrap();
    assert!(
        entry["message"]
            .as_str()
            .is_some_and(|message| message.contains("no project checks configured")
                && message.contains("checks.json")),
        "{entry}"
    );
    let typed = entry["command"]
        .as_str()
        .unwrap()
        .replace("human:<name>", "human:test");
    assert!(typed.contains("wefton project checks set"), "{typed}");
    // Typed without the file, the set command says to write it first and
    // shows the shortest content; typed after that write, it succeeds.
    let refused = run_typed(&fixture, &typed);
    assert!(!refused.status.success(), "{typed}");
    let text = stderr(&refused);
    assert!(text.contains("write checks.json first"), "{text}");
    let shown = shown_checks_file(&text);
    fs::write(fixture.repo.join("checks.json"), &shown).unwrap();
    let set = opened(run_typed(&fixture, &typed));
    assert_eq!(set["requiredChecks"], json!(["test"]), "{set}");
    let status = opened(run_open_args(&fixture, "en", vec!["status".into()], |_| {}));
    assert!(
        status.get("checksNone").is_none_or(|none| !none
            .as_array()
            .unwrap()
            .iter()
            .any(|listed| listed["project"].as_str() == Some(id.as_str()))),
        "{status}"
    );
}

#[test]
fn real_iso_checkfind_failed_trial_names_require_in_answers() {
    let fixture = setup_real(|repo| {
        fs::write(repo.join("test.sh"), "#!/bin/sh\necho broken >&2\nexit 1\n").unwrap();
    });
    let first = opened(run_open(&fixture, "en", None));
    let id = first["id"].as_str().unwrap().to_owned();
    take_discovery(&fixture, &id, 0);
    let trial = wait_for_trial(&fixture, &id);
    assert_eq!(trial["requiredChecks"], json!([]), "{trial}");
    assert_eq!(trial["checksTrial"][0]["outcome"], "failed", "{trial}");
    // Status names the check, its state and the require command.
    let status = opened(run_open_args(&fixture, "en", vec!["status".into()], |_| {}));
    let entry = status["checksTrialPending"][&id][0].clone();
    assert_eq!(entry["check"], json!("test"), "{status}");
    assert_eq!(entry["outcome"], "failed", "{status}");
    assert!(
        entry["message"]
            .as_str()
            .is_some_and(|message| message.contains("did not pass on main")),
        "{status}"
    );
    assert!(
        entry["command"]
            .as_str()
            .is_some_and(|command| command.contains("wefton project checks require")),
        "{status}"
    );
    // Task create names that check too, never "nothing will be run".
    let made = create_task(&fixture, &id, R5_BRIEF, "r5-fail-1");
    let lines = acceptance_lines(&made);
    let line = lines
        .iter()
        .find(|line| line.contains("found check test"))
        .cloned()
        .unwrap();
    assert!(
        line.contains("did not pass on main") && line.contains("wefton project checks require"),
        "{lines:?}"
    );
    assert!(
        !lines
            .iter()
            .any(|line| line.contains("nothing will be run")),
        "{lines:?}"
    );
    // Type the printed require command: the check becomes required.
    let typed = line.split("to require it: ").nth(1).unwrap().to_owned();
    let required = opened(run_typed(&fixture, &typed));
    assert_eq!(required["requiredChecks"], json!(["test"]), "{required}");
    let status = opened(run_open_args(&fixture, "en", vec!["status".into()], |_| {}));
    assert!(
        status
            .get("checksTrialPending")
            .is_none_or(|pending| pending.get(&id).is_none()),
        "{status}"
    );
    let made = create_task(&fixture, &id, R5_BRIEF, "r5-fail-2");
    let lines = acceptance_lines(&made);
    assert!(
        !lines
            .iter()
            .any(|line| line.contains("found check") || line.contains("nothing will be run")),
        "{lines:?}"
    );
}

#[test]
fn real_iso_open_hint_promises_reopen_not_status() {
    let fixture = setup_real(|repo| {
        fs::write(repo.join("test.sh"), "#!/bin/sh\nexit 0\n").unwrap();
    });
    let first = opened(run_open(&fixture, "en", None));
    let id = first["id"].as_str().unwrap().to_owned();
    // A passed check needs no decision, so the hint must not promise it
    // in status: results land on reopen.
    let hint = first["checksHint"].as_str().unwrap();
    assert!(
        hint.contains("trial running")
            && hint.contains("results appear on reopen")
            && !hint.contains("status"),
        "{hint}"
    );
    take_discovery(&fixture, &id, 0);
    let trial = wait_for_trial(&fixture, &id);
    assert_eq!(trial["checksTrial"][0]["outcome"], "passed", "{trial}");
    assert_eq!(trial["requiredChecks"], json!(["test"]), "{trial}");
    // Passed and required: no pending entry anywhere, by design.
    let status = opened(run_open_args(&fixture, "en", vec!["status".into()], |_| {}));
    assert!(
        status
            .get("checksTrialPending")
            .is_none_or(|pending| pending.get(&id).is_none()),
        "{status}"
    );
    let made = create_task(&fixture, &id, R5_BRIEF, "r5-pass-1");
    let lines = acceptance_lines(&made);
    assert!(
        !lines
            .iter()
            .any(|line| line.contains("found check") || line.contains("nothing will be run")),
        "{lines:?}"
    );
}

#[test]
fn real_iso_task_create_names_failed_sibling_of_passed_check() {
    let fixture = setup_real(|repo| {
        for (dir, script) in [
            ("page", "#!/bin/sh\nexit 0\n"),
            ("server", "#!/bin/sh\necho broken >&2\nexit 1\n"),
        ] {
            fs::create_dir(repo.join(dir)).unwrap();
            fs::write(repo.join(dir).join("test.sh"), script).unwrap();
        }
    });
    let first = opened(run_open(&fixture, "en", None));
    let id = first["id"].as_str().unwrap().to_owned();
    take_discovery(&fixture, &id, 0);
    let until = Instant::now() + Duration::from_secs(60);
    let trial = loop {
        let shown = show_checks(&fixture, &id);
        let done = shown["checksTrial"].as_array().is_some_and(|rows| {
            rows.len() == 2
                && rows
                    .iter()
                    .all(|row| row["outcome"] == "passed" || row["outcome"] == "failed")
        });
        if done {
            break shown;
        }
        assert!(Instant::now() < until, "trials did not finish: {shown}");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(trial["requiredChecks"], json!(["test-page"]), "{trial}");
    // The failed sibling is named with the require command even though
    // the passed one already stands required.
    let made = create_task(&fixture, &id, R5_BRIEF, "r5-mixed-1");
    let lines = acceptance_lines(&made);
    let line = lines
        .iter()
        .find(|line| line.contains("found check test-server"))
        .cloned()
        .unwrap();
    assert!(
        line.contains("did not pass on main") && line.contains("wefton project checks require"),
        "{lines:?}"
    );
    assert!(
        !lines
            .iter()
            .any(|line| line.contains("nothing will be run")),
        "{lines:?}"
    );
    // Type the printed require command: the failed check joins required.
    let typed = line.split("to require it: ").nth(1).unwrap().to_owned();
    let required = opened(run_typed(&fixture, &typed));
    assert_eq!(
        required["requiredChecks"],
        json!(["test-page", "test-server"]),
        "{required}"
    );
}

#[test]
fn real_iso_checkgap_running_trial_is_required_and_silent_in_answers() {
    let fixture = setup_real(|repo| {
        // Only the trial's private working copy creates this file. Stay
        // running through both commands, even on a loaded host.
        fs::write(
            repo.join("test.sh"),
            r#"#!/bin/sh
: > trial-waiting || exit 1
i=0
while [ ! -s trial-waiting ]; do
    i=$((i + 1))
    [ "$i" -lt 600 ] || exit 1
    sleep 0.05 || exit 1
done
"#,
        )
        .unwrap();
    });
    let first = opened(run_open(&fixture, "en", None));
    let id = first["id"].as_str().unwrap().to_owned();
    // Required from open, before the trial finishes; the open answer
    // still names the running trial once.
    assert_eq!(first["requiredChecks"], json!(["test"]), "{first}");
    let hint = first["checksHint"].as_str().unwrap();
    assert!(hint.contains("trial running"), "{hint}");
    use rustix::fs::{Mode, OFlags, open, openat};
    let deadline = Instant::now() + Duration::from_secs(30);
    let tmp = fixture.data.join("tmp");
    let mut release = loop {
        if let Some(file) = fs::read_dir(&tmp)
            .into_iter()
            .flatten()
            .take(64)
            .filter_map(Result::ok)
            .find_map(|entry| {
                let flags = OFlags::NOFOLLOW | OFlags::CLOEXEC;
                let dir = open(entry.path(), flags | OFlags::DIRECTORY, Mode::empty()).ok()?;
                let fd = openat(
                    dir,
                    "trial-waiting",
                    flags | OFlags::WRONLY | OFlags::NONBLOCK,
                    Mode::empty(),
                )
                .ok()?;
                Some(fs::File::from(fd))
            })
        {
            break file;
        }
        assert!(Instant::now() < deadline, "the trial never started");
        std::thread::sleep(Duration::from_millis(20));
    };
    // Task create and status stay silent: the check will run, nothing
    // needs the leader's word.
    let made = create_task(&fixture, &id, R5_BRIEF, "r5-run-1");
    let lines = acceptance_lines(&made);
    assert!(
        !lines
            .iter()
            .any(|line| line.contains("found check") || line.contains("nothing will be run")),
        "{lines:?}"
    );
    let status = opened(run_open_args(&fixture, "en", vec!["status".into()], |_| {}));
    assert!(
        status
            .get("checksTrialPending")
            .is_none_or(|pending| pending.get(&id).is_none()),
        "{status}"
    );
    // The trial passes in the background without changing required.
    std::io::Write::write_all(&mut release, b"go").unwrap();
    let trial = wait_for_trial(&fixture, &id);
    assert_eq!(trial["checksTrial"][0]["outcome"], "passed", "{trial}");
    assert_eq!(trial["requiredChecks"], json!(["test"]), "{trial}");
}
