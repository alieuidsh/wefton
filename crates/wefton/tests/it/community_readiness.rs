//! Community readiness: a signed-in community runtime counts toward ready.
#![cfg(all(target_os = "linux", feature = "test-runtime"))]
//! A community runtime with a private sign-in store counts toward ready:
//! before login the next step names the community login command, after
//! login the runtime side is done. No vendor CLI or sign-in is involved.
use serde_json::Value;
use std::path::Path;
use std::process::Command;
use std::{fs, time::Duration};

const DEMO: &str = include_str!("fixtures/acp_demo.json");
fn command(bin: &Path, home: &Path) -> Command {
    let mut cmd = wefton_testkit::wefton_command_from(bin);
    cmd.env_clear()
        .env("HOME", home)
        .env("USER", "tester")
        .env("PATH", "/usr/bin:/bin")
        .env("WEFTON_LANG", "en")
        .env("WEFTON_RUNNER_AUTO_START", "0");
    cmd
}

fn run(bin: &Path, home: &Path, data: &Path, args: &[&str]) -> Value {
    let mut cmd = command(bin, home);
    cmd.args(args).args(["--json", "--data-dir"]).arg(data);
    if args != ["status"] {
        cmd.args(["--actor", "human:tester"]);
    }
    run_json(&mut cmd)
}

fn run_json(cmd: &mut Command) -> Value {
    let output = super::harness::ext::run_command_timeout(cmd, Duration::from_secs(120))
        .expect("bounded installed command");
    assert!(
        output.status.success(),
        "{cmd:?}: {} {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("status speaks JSON")
}

fn terminal_status(home: &Path, data: &Path) -> String {
    let mut cmd = wefton_testkit::command_from("/usr/bin/script");
    cmd.env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("WEFTON_LANG", "en")
        .env("WEFTON_RUNNER_AUTO_START", "0")
        .env("CLI", env!("CARGO_BIN_EXE_wefton"))
        .env("DATA", data)
        .args([
            "-qefc",
            r#"exec "$CLI" status --data-dir "$DATA""#,
            "/dev/null",
        ]);
    let output = crate::harness::ext::run_command_timeout(&mut cmd, Duration::from_secs(30))
        .expect("terminal status");
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn status_human_before_setup_names_the_missing_default_folder() {
    let home = tempfile::tempdir().unwrap();
    let mut cmd = command(Path::new(env!("CARGO_BIN_EXE_wefton")), home.path());
    cmd.args(["status", "--human"]);
    let output =
        crate::harness::ext::run_command_timeout(&mut cmd, Duration::from_secs(30)).unwrap();
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    let expected = home.path().join(".local/share/wefton");
    assert!(text.contains(expected.to_str().unwrap()), "{text}");
    assert_eq!(text.matches("wefton setup").count(), 1, "{text}");
    assert!(!expected.exists());
}

#[test]
fn terminal_status_shows_the_same_suspension_and_resume_as_json() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{InsertRecord, StorePort};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store};
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join("paused project");
    fs::create_dir(&data).unwrap();
    open_file_store(FileStoreOptions {
        dir: data.clone(),
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 0,
    })
    .insert(
        "effect-authorization",
        &InsertRecord {
            id: "current".into(),
            fields: [
                ("suspended".into(), JsonValue::Bool(true)),
                (
                    "suspendedBy".into(),
                    JsonValue::String("human:tester".into()),
                ),
                (
                    "suspendedAt".into(),
                    JsonValue::String("2026-12-30T12:00:00Z".into()),
                ),
            ]
            .into(),
        },
    )
    .unwrap();
    let status = run(
        Path::new(env!("CARGO_BIN_EXE_wefton")),
        home.path(),
        &data,
        &["status"],
    );
    let resume = status["next"].as_str().unwrap();
    assert!(resume.contains("resume-effects") && resume.contains("paused project"));
    let text = terminal_status(home.path(), &data);
    assert!(
        text.contains("suspended") && text.contains("human:tester"),
        "{text}"
    );
    assert_eq!(text.matches(resume).count(), 1, "{text}");
    assert!(!text.contains("Next: wefton setup"), "{text}");
}

#[test]
fn real_iso_community_login_moves_readiness_forward() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let data = dir.join("data");
    let home = dir.join("home");
    for path in [&data, &home] {
        fs::create_dir(path).unwrap();
    }
    fs::write(
        data.join("sandbox.json"),
        r#"{"runtime":"bubblewrap","executable":"/usr/bin/bwrap"}"#,
    )
    .unwrap();
    let bin = dir.join("wefton-fake-acp");
    fs::copy(env!("CARGO_BIN_EXE_wefton-fake-acp"), &bin).unwrap();
    fs::write(dir.join("demo.bundle"), b"bundle").unwrap();
    let mut manifest: Value = serde_json::from_str(DEMO).unwrap();
    manifest["login"]["check"] =
        serde_json::json!({"kind": "file_exists", "command": "login.token", "args": []});
    fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
    let digest: String = {
        use sha2::{Digest, Sha256};
        Sha256::digest(fs::read(&bin).unwrap())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    };
    let cli = Path::new(env!("CARGO_BIN_EXE_wefton"));
    run(
        cli,
        &home,
        &data,
        &[
            "runtime",
            "community",
            "add",
            "--manifest",
            dir.join("manifest.json").to_str().unwrap(),
            "--runtime-binary",
            bin.to_str().unwrap(),
            "--pin-sha256",
            &digest,
            "--accept-unverified",
        ],
    );
    let waiting = run(cli, &home, &data, &["status"]);
    assert_eq!(waiting["ready"], false);
    let login = [
        "runtime",
        "community",
        "login",
        "--runtime",
        "unverified.demo",
        "--actor",
        "human:tester",
        "--data-dir",
        data.to_str().unwrap(),
    ];
    let printed = |args: &[&str]| {
        let words = args
            .iter()
            .map(|word| (*word).to_owned())
            .collect::<Vec<_>>();
        wefton_foundation::next_command::command(&words)
    };
    assert_eq!(waiting["next"], printed(&login));
    let import = dir.join("import");
    fs::create_dir(&import).unwrap();
    fs::write(import.join("login.token"), "stand-in sign-in").unwrap();
    // These are the printed words, with only the fixture's local import supplied.
    run_json(
        command(cli, &home)
            .args(login)
            .args(["--json", "--import"])
            .arg(&import),
    );
    let signed_in = run(cli, &home, &data, &["status"]);
    assert_eq!(signed_in["ready"], false);
    assert_eq!(
        signed_in["next"],
        printed(&[
            "project",
            "open",
            "--actor",
            "human:tester",
            "--data-dir",
            data.to_str().unwrap()
        ])
    );
}

fn git(dir: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?} in {dir:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn real_iso_status_says_not_tried_before_any_turn() {
    if crate::harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    // All legs present (sandbox file, signed-in runtime, project) but no
    // turn ever settled: status must not claim ready. It says "not tried"
    // and points at the first task, the way to a first try.
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap();
    let data = dir.join("data");
    let home = dir.join("home");
    for path in [&data, &home] {
        fs::create_dir(path).unwrap();
    }
    let repo = dir.join("repo");
    fs::create_dir(&repo).unwrap();
    fs::write(repo.join("note.txt"), "work\n").unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "user.email", "fixture@example.invalid"]);
    git(&repo, &["config", "user.name", "fixture"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "start"]);
    // Real `sandbox init` seeds the effect-authorization record that `project
    // open` needs; stub bwrap and podman on PATH like the open tests do.
    let stubs = dir.join("bin");
    fs::create_dir(&stubs).unwrap();
    for name in ["podman", "bwrap"] {
        let path = stubs.join(name);
        wefton_testkit::exec_fixture::write_executable(&path, b"#!/bin/sh\nexit 0\n", 0o755)
            .unwrap();
    }
    let init = wefton_testkit::command_from(std::env::current_exe().unwrap())
        .current_dir(&repo)
        .env("PATH", format!("{}:/usr/bin:/bin", stubs.display()))
        .args([
            "--exact",
            "n01_project_open_cli::sandbox_test_support::run",
            "--nocapture",
        ])
        .env("WEFTON_TEST_SANDBOX_ACTOR", "human:tester")
        .env("WEFTON_TEST_SANDBOX_DATA", &data)
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "sandbox init: {}",
        String::from_utf8_lossy(&init.stderr)
    );
    fs::write(
        data.join("sandbox/approved-roots.json"),
        serde_json::json!({"write": [dir.to_str().unwrap()]}).to_string(),
    )
    .unwrap();
    fs::write(data.join("sandbox/git-metadata.json"), br#"{"git":false}"#).unwrap();
    let bin = dir.join("wefton-fake-acp");
    fs::copy(env!("CARGO_BIN_EXE_wefton-fake-acp"), &bin).unwrap();
    fs::write(dir.join("demo.bundle"), b"bundle").unwrap();
    let mut manifest: Value = serde_json::from_str(DEMO).unwrap();
    manifest["login"]["check"] =
        serde_json::json!({"kind": "file_exists", "command": "login.token", "args": []});
    fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
    let digest: String = {
        use sha2::{Digest, Sha256};
        Sha256::digest(fs::read(&bin).unwrap())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    };
    let cli = Path::new(env!("CARGO_BIN_EXE_wefton"));
    run(
        cli,
        &home,
        &data,
        &[
            "runtime",
            "community",
            "add",
            "--manifest",
            dir.join("manifest.json").to_str().unwrap(),
            "--runtime-binary",
            bin.to_str().unwrap(),
            "--pin-sha256",
            &digest,
            "--accept-unverified",
        ],
    );
    let import = dir.join("import");
    fs::create_dir(&import).unwrap();
    fs::write(import.join("login.token"), "stand-in sign-in").unwrap();
    run_json(
        command(cli, &home)
            .args([
                "runtime",
                "community",
                "login",
                "--runtime",
                "unverified.demo",
                "--actor",
                "human:tester",
                "--data-dir",
                data.to_str().unwrap(),
            ])
            .args(["--json", "--import"])
            .arg(&import),
    );
    run(
        cli,
        &home,
        &data,
        &[
            "project",
            "open",
            "--name",
            "p",
            "--repo",
            repo.to_str().unwrap(),
        ],
    );
    let status = run(cli, &home, &data, &["status"]);
    assert_eq!(status["ready"], false, "{status}");
    assert_eq!(
        status["notTried"],
        serde_json::json!(["sandbox", "sign_in"]),
        "{status}"
    );
    let screen = terminal_status(&home, &data);
    assert!(
        screen.contains("Not tried yet") && !screen.contains("Ready."),
        "{screen}"
    );
    assert!(
        status["next"]
            .as_str()
            .is_some_and(|next| next.starts_with("wefton guide")),
        "{status}"
    );

    // Cross both the match budget and the fallback's one-reply limit.
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{InsertRecord, StorePort};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store};
    let store = |dir| {
        open_file_store(FileStoreOptions {
            dir,
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 0,
        })
    };
    let projects = store(data.clone()).list_page("projects", "", 2).unwrap();
    assert_eq!(projects.len(), 1);
    let project = store(data.join("projects").join(&projects[0].id));
    // One proven reply followed by an unanswered turn is no longer
    // ready, but the human status must not say nobody ever tried.
    for (id, at, early) in [
        ("answered", "2026-12-28T00:00:01Z", false),
        ("unanswered", "2026-12-28T00:00:02Z", true),
    ] {
        project
            .insert(
                "settled-replies",
                &InsertRecord {
                    id: id.into(),
                    fields: std::collections::BTreeMap::from([
                        ("settled_at".into(), JsonValue::String(at.into())),
                        ("early".into(), JsonValue::Bool(early)),
                    ]),
                },
            )
            .unwrap();
    }
    let mut cmd = command(cli, &home);
    cmd.args(["status", "--human", "--data-dir"]).arg(&data);
    let output =
        super::harness::ext::run_command_timeout(&mut cmd, Duration::from_secs(30)).unwrap();
    let human = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && human.contains("Not ready / 尚未就緒"),
        "{output:?}"
    );
    for index in 0..2100 {
        project
            .insert(
                "settled-replies",
                &InsertRecord {
                    id: format!("reply{index}"),
                    fields: std::collections::BTreeMap::from([(
                        "settled_at".into(),
                        JsonValue::String("2026-12-29T00:00:01Z".into()),
                    )]),
                },
            )
            .unwrap();
    }
    drop(project);
    let status = run(cli, &home, &data, &["status"]);
    assert_eq!(status["ready"], true, "{status}");
    assert!(status.get("notTried").is_none(), "{status}");
}
