#![cfg(target_os = "linux")]

#[path = "support/sandbox_test_support.rs"]
mod sandbox_test_support;

#[path = "simp_checks.rs"]
mod simp_checks;

#[path = "n01_project_open_refused.rs"]
mod refused;

use crate::harness::sandbox_skip::*;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const EA_REFUSAL: &str = "effect authorization is not implemented yet";

type Flags = Vec<(&'static str, String)>;

struct Fixture {
    _guard: tempfile::TempDir,
    root: PathBuf,
    repo: PathBuf,
    data: PathBuf,
    evidence: PathBuf,
    worktree: PathBuf,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = wefton_testkit::git::command()
        .current_dir(dir)
        .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn fixture() -> Fixture {
    fixture_with(|_| {})
}

fn fixture_with(setup: impl FnOnce(&Path)) -> Fixture {
    let guard = tempfile::tempdir().unwrap();
    let root = guard.path().canonicalize().unwrap();
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("one.txt"), "one").unwrap();
    git(&repo, &["add", "one.txt"]);
    git(&repo, &["commit", "-qm", "one"]);
    std::fs::write(repo.join("two.txt"), "two").unwrap();
    setup(&repo);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "two"]);
    let common = git(
        &repo,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    );
    let head = git(&repo, &["rev-parse", "HEAD"]);
    let branch = git(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]);
    let top = repo.to_str().unwrap();
    let identity = wefton_isolation::iso_init::git_identity(top, &common, &head, &branch);
    let data = root.join("data");
    let sandbox = data.join("sandbox");
    std::fs::create_dir_all(&sandbox).unwrap();
    std::fs::write(data.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    std::fs::write(
        sandbox.join("authority.json"),
        r#"{"backend":"bwrap","binary":"/usr/bin/bwrap"}"#,
    )
    .unwrap();
    let meta = serde_json::json!({"git": true, "head": head, "branch": branch,
        "toplevel": top, "common_dir": common, "identity_sha256": identity});
    std::fs::write(sandbox.join("git-metadata.json"), meta.to_string()).unwrap();
    let roots = serde_json::json!({"write": [root.to_str().unwrap()]});
    std::fs::write(sandbox.join("approved-roots.json"), roots.to_string()).unwrap();
    let evidence = root.join("evidence");
    std::fs::create_dir(&evidence).unwrap();
    let worktree = root.join("worker");
    Fixture {
        _guard: guard,
        root,
        repo,
        data,
        evidence,
        worktree,
    }
}

fn open_args(flags: &Flags) -> Vec<String> {
    let mut args = vec!["project".to_owned(), "open".to_owned()];
    for (name, value) in flags {
        args.push((*name).to_owned());
        args.push(value.clone());
    }
    args
}

fn with_flag(flags: &Flags, name: &str, value: &str) -> Flags {
    flags
        .iter()
        .map(|(flag, old)| {
            if *flag == name {
                (*flag, value.to_owned())
            } else {
                (*flag, old.clone())
            }
        })
        .collect()
}

impl Fixture {
    fn flags(&self) -> Flags {
        vec![
            ("--actor", "human:test".into()),
            ("--name", "demo".into()),
            ("--repo", self.repo.to_str().unwrap().into()),
            ("--worktree", self.worktree.to_str().unwrap().into()),
            ("--evidence-dir", self.evidence.to_str().unwrap().into()),
            ("--owner-agent", "worker-1".into()),
        ]
    }

    fn run(&self, args: &[String]) -> Output {
        self.run_env(args, "en")
    }

    fn run_env(&self, args: &[String], language: &str) -> Output {
        crate::harness::ext::wefton_command()
            .current_dir(&self.repo)
            .env("WEFTON_LANG", language)
            .args(args)
            .arg("--data-dir")
            .arg(&self.data)
            .output()
            .unwrap()
    }

    fn evidence_files(&self) -> usize {
        std::fs::read_dir(&self.evidence).unwrap().count()
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn never_unbuilt_or_panicking(output: &Output) {
    let error = stderr(output);
    assert_ne!(output.status.code(), Some(3), "{error}");
    assert!(!error.contains("not built"), "{error}");
    assert!(!error.contains("panicked"), "{error}");
    assert!(output.status.code().is_some(), "killed by a signal");
}

fn assert_ea_refusal(fixture: &Fixture, output: &Output) {
    never_unbuilt_or_panicking(output);
    let error = stderr(output);
    assert_eq!(output.status.code(), Some(1), "{error}");
    assert!(
        error.starts_with("error: ") && error.contains(EA_REFUSAL),
        "unexpected refusal: {error}"
    );
    assert!(stdout(output).is_empty(), "{}", stdout(output));
    assert!(
        !fixture.evidence.join("project").exists()
            && !fixture.evidence.join("worker-worktree").exists(),
        "evidence written for a refused open"
    );
    assert!(!fixture.worktree.exists(), "a copy was left behind");
}

#[test]
fn project_open_reaches_authorization_before_copying() {
    let fixture = fixture();
    std::fs::write(
        fixture.data.join("sandbox/git-metadata.json"),
        br#"{"git":false}"#,
    )
    .unwrap();
    let args = open_args(&fixture.flags());
    let first = fixture.run(&args);
    assert_ea_refusal(&fixture, &first);
    let second = fixture.run(&args);
    assert_ea_refusal(&fixture, &second);
}

#[test]
fn project_open_non_git_repo_names_path_and_fix() {
    let fixture = fixture();
    let non_git = fixture.root.join("not-a-repository");
    std::fs::create_dir(&non_git).unwrap();
    let args = open_args(&with_flag(
        &fixture.flags(),
        "--repo",
        non_git.to_str().unwrap(),
    ));
    for (language, expected) in [
        ("en", "git init or choose another path"),
        ("zh-TW", "請執行 git init 或選擇其他路徑"),
    ] {
        let output = fixture.run_env(&args, language);
        assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
        let error = stderr(&output);
        assert!(error.contains(non_git.to_str().unwrap()), "{error}");
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn project_open_usage_errors() {
    let fixture = fixture();
    let all = fixture.flags();
    let flags: Flags = all
        .iter()
        .filter(|(flag, _)| *flag != "--actor")
        .cloned()
        .collect();
    let output = fixture.run(&open_args(&flags));
    assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
    let absent = fixture.root.join("absent");
    let mut stray = open_args(&all);
    stray.push("stray".into());
    let cases: Vec<Vec<String>> = vec![
        open_args(&with_flag(&all, "--actor", "agent:worker")),
        open_args(&with_flag(&all, "--worktree", "relative/worker")),
        open_args(&with_flag(&all, "--evidence-dir", "relative/evidence")),
        open_args(&with_flag(&all, "--evidence-dir", absent.to_str().unwrap())),
        stray,
        vec!["project".into(), "bogus".into()],
        vec!["project".into()],
    ];
    for args in cases {
        let output = fixture.run(&args);
        never_unbuilt_or_panicking(&output);
        assert!(
            matches!(output.status.code(), Some(1) | Some(2)),
            "{args:?}: {}",
            stderr(&output)
        );
        assert!(!fixture.worktree.exists(), "{args:?}");
        assert_eq!(fixture.evidence_files(), 0, "{args:?}");
    }
    for args in [
        vec!["project".to_owned(), "bogus".to_owned()],
        vec!["project".to_owned()],
    ] {
        let output = fixture.run(&args);
        assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
    }
}

#[test]
fn project_open_model_new_repo_names_the_person_command() {
    let fixture = fixture();
    let outside = tempfile::tempdir().unwrap();
    let repo = outside.path().canonicalize().unwrap().join("repo2");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("one.txt"), "one").unwrap();
    git(&repo, &["add", "one.txt"]);
    git(&repo, &["commit", "-qm", "one"]);
    let flags = with_flag(&fixture.flags(), "--repo", repo.to_str().unwrap());
    let flags = with_flag(&flags, "--actor", "model:atlas");
    let output = fixture.run(&open_args(&flags));
    never_unbuilt_or_panicking(&output);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("project open needs the project leader"),
        "{}",
        stderr(&output)
    );
    assert!(
        stderr(&output).contains("wefton leader acquire --agent <id> --actor human:<name>"),
        "{}",
        stderr(&output)
    );
    assert_eq!(fixture.evidence_files(), 0);
}

#[test]
fn project_open_refuses_a_worktree_outside_approved_roots() {
    let fixture = fixture();
    let outside = tempfile::tempdir().unwrap();
    let worktree = outside.path().canonicalize().unwrap().join("worker");
    let flags = with_flag(&fixture.flags(), "--worktree", worktree.to_str().unwrap());
    let output = fixture.run(&open_args(&flags));
    never_unbuilt_or_panicking(&output);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("repository or worktree outside approved roots"),
        "{}",
        stderr(&output)
    );
    assert!(!worktree.exists());
    assert_eq!(fixture.evidence_files(), 0);
}

fn activate(fixture: &Fixture) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::remove_dir_all(fixture.data.join("sandbox")).unwrap();
    std::fs::remove_file(fixture.data.join("sandbox.json")).unwrap();
    let bin = fixture.root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    for name in ["podman", "bwrap"] {
        let path = bin.join(name);
        wefton_testkit::exec_fixture::write_executable(&path, b"#!/bin/sh\nexit 0\n", 0o755)
            .unwrap();
    }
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
    assert!(init.status.success(), "{}", stderr(&init));
    let roots = fixture.data.join("sandbox/approved-roots.json");
    std::fs::write(
        &roots,
        serde_json::json!({"write": [fixture.root]}).to_string(),
    )
    .unwrap();
    std::fs::set_permissions(&roots, std::fs::Permissions::from_mode(0o600)).unwrap();
}

#[test]
fn real_iso_project_open_explains_full_network_once() {
    if skip_unmapped_root() {
        return;
    }
    let f = fixture();
    activate(&f);
    let file = f.data.join("sandbox.json");
    let mut sandbox: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    sandbox["network"] = "full".into();
    std::fs::write(&file, sandbox.to_string()).unwrap();
    let args = ["project", "open", "--actor", "human:test", "--json"].map(String::from);
    let open = || {
        let result = f.run(&args);
        assert!(result.status.success(), "{}", stderr(&result));
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()
    };
    let first = open();
    let notice = first["networkNotice"].as_str().unwrap();
    for part in [
        "reach the internet",
        "local network",
        "services on this computer",
        file.to_str().unwrap(),
        r#""network": "none""#,
    ] {
        assert!(notice.contains(part), "{notice}");
    }
    let again = open();
    assert_eq!(again["reused"], true);
    assert!(again.get("networkNotice").is_none());
}

#[test]
fn real_iso_activated_sandbox_project_open_passes_authorization() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = fixture();
    activate(&fixture);
    std::fs::write(
        fixture.data.join("sandbox/git-metadata.json"),
        br#"{"git":false}"#,
    )
    .unwrap();
    let fresh = crate::harness::ext::wefton_command()
        .current_dir(&fixture.repo)
        .env("WEFTON_ACTOR", "human:test")
        .env("WEFTON_DATA_DIR", &fixture.data)
        .env_remove("WEFTON_AGENT_ID")
        .args(["project", "open"])
        .output()
        .unwrap();
    assert!(fresh.status.success(), "{}", stderr(&fresh));
    let fresh: serde_json::Value = serde_json::from_slice(&fresh.stdout).unwrap();
    assert_eq!(fresh["reused"], false);
    assert_eq!(fresh["name"], "repo");
    assert_eq!(fresh["repo"], fixture.repo.to_str().unwrap());
    assert_eq!(fresh["ownerAgent"], "worker");
    let fresh_id = fresh["id"].as_str().unwrap();
    assert_eq!(
        fresh["path"],
        fixture
            .data
            .join("worktrees")
            .join(fresh_id)
            .join("worker")
            .to_str()
            .unwrap()
    );
    assert_eq!(
        fresh["evidenceDir"],
        fixture
            .data
            .join("evidence")
            .join(fresh_id)
            .to_str()
            .unwrap()
    );
    assert_eq!(
        fresh["defaulted"],
        serde_json::json!(["repo", "name", "owner-agent", "worktree", "evidence-dir"])
    );
    // The same name is affirmed, and the reopen reports the existing paths.
    let reopened: Flags = fixture
        .flags()
        .into_iter()
        .filter(|(flag, _)| !["--worktree", "--evidence-dir", "--owner-agent"].contains(flag))
        .collect();
    let reopened = with_flag(&reopened, "--name", "repo");
    let result = fixture.run(&open_args(&reopened));
    assert!(result.status.success(), "{}", stderr(&result));
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    let project_id = report["id"].as_str().unwrap();
    assert_eq!(project_id, fresh_id);
    assert_eq!(report["name"], "repo");
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: fixture.data.clone(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        });
    use wefton_state_ports::store::StorePort;
    let row = store.get("projects", project_id).unwrap().unwrap();
    let policy: serde_json::Value = serde_json::from_str(
        &wefton_storage::st_audit_log::canonical_json(&row.fields["policy"]),
    )
    .unwrap();
    let config: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fixture.data.join("sandbox.json")).unwrap()).unwrap();
    assert_eq!(policy["sandbox"]["network"], config["network"]);
    assert_eq!(policy["sandbox"]["executable"], config["executable"]);
    assert!(!stderr(&result).contains(EA_REFUSAL), "{}", stderr(&result));
    assert!(
        !stderr(&result).contains("authorization_unavailable"),
        "{}",
        stderr(&result)
    );
    assert_eq!(report["reused"], true);
    assert_eq!(report["defaulted"], serde_json::json!([]));
    assert_eq!(report["path"], fresh["path"]);
    assert_eq!(report["evidenceDir"], fresh["evidenceDir"]);
    assert!(report.get("warnings").is_none());
    let again = crate::harness::ext::wefton_command()
        .current_dir(&fixture.repo)
        .env("WEFTON_ACTOR", "human:test")
        .env("WEFTON_DATA_DIR", &fixture.data)
        .env_remove("WEFTON_AGENT_ID")
        .args(["project", "open"])
        .output()
        .unwrap();
    assert!(again.status.success(), "{}", stderr(&again));
    let again: serde_json::Value = serde_json::from_slice(&again.stdout).unwrap();
    assert_eq!(again["reused"], true);
    assert_eq!(again["id"], fresh_id);
    assert_eq!(again["defaulted"], serde_json::json!([]));
    assert_eq!(again["path"], fresh["path"]);
    assert_eq!(again["evidenceDir"], fresh["evidenceDir"]);
    assert!(again.get("warnings").is_none());
    let missing_worktree = fixture.root.join("missing-worktree");
    let missing_evidence = fixture.root.join("missing-evidence");
    store
        .update("projects", fresh_id, None, &mut |row| {
            use wefton_foundation::core_error::JsonValue;
            row.fields.insert(
                "worktree".into(),
                JsonValue::String(missing_worktree.to_string_lossy().into_owned()),
            );
            row.fields.insert(
                "evidenceDir".into(),
                JsonValue::String(missing_evidence.to_string_lossy().into_owned()),
            );
            Ok(None)
        })
        .unwrap();
    // A reopened worktree is refused, never silently ignored.
    let flags: Flags = with_flag(&fixture.flags(), "--worktree", "relative-ignored")
        .into_iter()
        .filter(|(flag, _)| *flag != "--owner-agent")
        .collect();
    let refused = fixture.run(&open_args(&flags));
    assert!(!refused.status.success(), "reopened worktree ignored");
    let error = stderr(&refused);
    assert!(
        error.contains("fixed at open") && error.contains("wefton project open --repo"),
        "no remedy: {error}"
    );
    // The stored missing paths still warn on a bare reopen.
    let bare = crate::harness::ext::wefton_command()
        .current_dir(&fixture.repo)
        .env("WEFTON_ACTOR", "human:test")
        .env("WEFTON_DATA_DIR", &fixture.data)
        .env_remove("WEFTON_AGENT_ID")
        .args(["project", "open"])
        .output()
        .unwrap();
    assert!(bare.status.success(), "{}", stderr(&bare));
    let reused: serde_json::Value = serde_json::from_slice(&bare.stdout).unwrap();
    assert_eq!(reused["id"], fresh_id);
    assert_eq!(reused["name"], "repo");
    assert_eq!(reused["defaulted"], serde_json::json!([]));
    assert_eq!(reused["path"], missing_worktree.to_str().unwrap());
    assert_eq!(reused["evidenceDir"], missing_evidence.to_str().unwrap());
    assert_eq!(
        reused["warnings"],
        serde_json::json!(["worktree_missing", "evidence_dir_missing"])
    );
}

/// The person's way: `project open` proposes what the project's files name and
/// opens none of it, one command opens all or a part, the list holds until it is
/// closed, and neither a file of the project nor an agent changes it.
#[test]
fn real_iso_project_open_proposes_and_home_open_opens() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = fixture_with(|repo| {
        let root = repo.parent().unwrap();
        for folder in ["lib", "data-files", "other"] {
            std::fs::create_dir(root.join(folder)).unwrap();
            std::fs::write(root.join(folder).join("plain.txt"), "x").unwrap();
        }
        std::fs::write(
            repo.join("Cargo.toml"),
            "[package]\nname = \"a\"\nversion = \"0.0.0\"\n[dependencies]\nlib = { path = \"../lib\" }\n",
        )
        .unwrap();
        let settings = serde_json::json!({ "data": root.join("data-files"), "log": "/run" });
        std::fs::write(repo.join("settings.json"), settings.to_string()).unwrap();
        // A list that a project brings along is only a file.
        std::fs::write(
            repo.join("home-openings.json"),
            serde_json::json!([{ "project": "p", "path": root.join("other"), "by": "human:x" }])
                .to_string(),
        )
        .unwrap();
    });
    activate(&fixture);
    std::fs::write(
        fixture.data.join("sandbox/git-metadata.json"),
        br#"{"git":false}"#,
    )
    .unwrap();
    let wefton = |actor: &str, args: &[&str]| {
        crate::harness::ext::wefton_command()
            .current_dir(&fixture.repo)
            .env("WEFTON_ACTOR", actor)
            .env("WEFTON_DATA_DIR", &fixture.data)
            .env_remove("WEFTON_AGENT_ID")
            .args(args)
            .output()
            .unwrap()
    };
    let json = |args: &[&str]| -> serde_json::Value {
        let out = wefton("human:test", args);
        assert!(out.status.success(), "{args:?}: {}", stderr(&out));
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let lib = fixture.root.join("lib");
    let files = fixture.root.join("data-files");
    let paths = |list: &serde_json::Value| -> Vec<String> {
        let list = list.as_array().unwrap().iter();
        list.map(|one| one["path"].as_str().unwrap().to_owned())
            .collect()
    };
    let report = json(&["project", "open"]);
    assert_eq!(report["opened"], serde_json::json!([]), "{report}");
    let other = fixture.root.join("other");
    let named = [&files, &lib, &other].map(|path| path.to_str().unwrap());
    assert_eq!(paths(&report["proposed"]), named, "{report}");
    assert_eq!(report["proposed"][1]["namedBy"], "Cargo.toml");
    let notice = report["openNotice"].as_str().unwrap();
    assert!(
        notice.contains("home open --proposed") && notice.contains("network"),
        "{notice}"
    );
    let id = report["id"].as_str().unwrap();
    let list = || json(&["home", "list", "--project", id, "--json"]);
    assert_eq!(list()["openings"], serde_json::json!([]));

    // A part, then the rest; a name that is not proposed opens nothing.
    let refused = wefton(
        "human:test",
        &[
            "home",
            "open",
            "--proposed",
            "--only",
            "/srv/not-named",
            "--project",
            id,
        ],
    );
    assert!(stderr(&refused).contains("not on the proposed list"));
    let lib_text = lib.to_str().unwrap();
    json(&[
        "home",
        "open",
        "--proposed",
        "--only",
        lib_text,
        "--project",
        id,
        "--json",
    ]);
    assert_eq!(paths(&list()["openings"]), [lib_text]);
    assert_eq!(paths(&list()["proposed"]), [named[0], named[2]]);
    json(&["home", "open", "--proposed", "--project", id, "--json"]);
    assert_eq!(list()["proposed"], serde_json::json!([]));
    assert_eq!(list()["openings"].as_array().unwrap().len(), 3);

    let key = fixture.root.join("other/id_ed25519");
    std::fs::write(&key, "made-up").unwrap();
    // Any other place by name; what never opens says why.
    json(&[
        "home",
        "open",
        other.to_str().unwrap(),
        "--project",
        id,
        "--json",
    ]);
    for (path, why) in [
        ("/", "whole home"),
        ("/run", "runtime folder"),
        ("/etc/shadow", "cannot read"),
        (key.to_str().unwrap(), "protected list"),
        (fixture.data.to_str().unwrap(), "data folder"),
    ] {
        let out = wefton("human:test", &["home", "open", path, "--project", id]);
        assert!(!out.status.success(), "{path} was opened");
        assert!(stderr(&out).contains(why), "{path}: {}", stderr(&out));
    }
    // An agent changes nothing.
    let agent = "agent:agent_22222222222222222222222222222222";
    let out = wefton(agent, &["home", "open", "/usr/share", "--project", id]);
    assert!(!out.status.success());

    // It holds for the next open of the project, until it is closed.
    let again = json(&["project", "open"]);
    assert_eq!(again["opened"].as_array().unwrap().len(), 3, "{again}");
    assert_eq!(again["proposed"], serde_json::json!([]));
    json(&["home", "close", lib_text, "--project", id, "--json"]);
    assert_eq!(paths(&list()["proposed"]), [lib_text]);
}

#[test]
fn lead_project_open_outside_repo_refused() {
    let fixture = fixture();
    let output = crate::harness::ext::wefton_command()
        .current_dir(&fixture.root)
        .env("WEFTON_LANG", "en")
        .args(["project", "open", "--actor", "human:test", "--data-dir"])
        .arg(&fixture.data)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(stderr(&output).contains("project open requires a Git repository"));
}

fn make_second_repo(fixture: &Fixture) -> PathBuf {
    let repo_b = fixture.root.join("repo2");
    std::fs::create_dir(&repo_b).unwrap();
    git(&repo_b, &["init", "-q"]);
    std::fs::write(repo_b.join("canary.txt"), "canary-b").unwrap();
    git(&repo_b, &["add", "canary.txt"]);
    git(&repo_b, &["commit", "-qm", "b-one"]);
    repo_b
}

fn approved_write_roots(fixture: &Fixture) -> Vec<String> {
    let value: serde_json::Value = serde_json::from_slice(
        &std::fs::read(fixture.data.join("sandbox/approved-roots.json")).unwrap(),
    )
    .unwrap();
    value["write"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

fn worktree_dir_names(fixture: &Fixture) -> Vec<String> {
    let dir = fixture.data.join("worktrees");
    match std::fs::read_dir(&dir) {
        Ok(entries) => {
            let mut names: Vec<String> = entries
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        }
        Err(_) => Vec::new(),
    }
}

fn open_defaulted_repo(fixture: &Fixture, repo: &Path, actor: &str, name: &str) -> Output {
    crate::harness::ext::wefton_command()
        .current_dir(repo)
        .env_remove("WEFTON_AGENT_ID")
        .args([
            "project", "open", "--actor", actor, "--name", name, "--repo",
        ])
        .arg(repo)
        .arg("--data-dir")
        .arg(&fixture.data)
        .output()
        .unwrap()
}

fn open_test_project(fixture: &Fixture) -> String {
    let output = open_defaulted_repo(fixture, &fixture.repo, "human:test", "demo");
    assert!(output.status.success(), "open A: {}", stderr(&output));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    report["id"].as_str().unwrap().to_owned()
}

fn add_project_open_actor(fixture: &Fixture, project: &str, role: &str) -> String {
    use wefton_foundation::core_error::JsonValue;
    use wefton_foundation::core_ids::{new_id, opaque_id_text};
    use wefton_state_ports::store::{InsertRecord, StorePort};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store};

    let id = opaque_id_text(&new_id("agent").unwrap()).to_owned();
    let store = open_file_store(FileStoreOptions {
        dir: fixture.data.join("projects").join(project),
        lock_timeout: std::time::Duration::from_secs(10),
        max_cache_bytes: 1024 * 1024,
    });
    store
        .insert(
            "agents",
            &InsertRecord {
                id: id.clone(),
                fields: [
                    ("projectId".into(), JsonValue::String(project.into())),
                    ("role".into(), JsonValue::String(role.into())),
                    ("status".into(), JsonValue::String("IDLE".into())),
                    ("name".into(), JsonValue::String(role.into())),
                    (
                        "runtimePluginId".into(),
                        JsonValue::String("openai.codex".into()),
                    ),
                    (
                        "createdAt".into(),
                        JsonValue::String("2026-01-01T00:00:00Z".into()),
                    ),
                    (
                        "modelSelection".into(),
                        JsonValue::Object(
                            [
                                ("model".into(), JsonValue::String("explicit".into())),
                                ("effort".into(), JsonValue::String("explicit".into())),
                            ]
                            .into(),
                        ),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    id
}

fn narrow_project_open_roots(fixture: &Fixture) {
    std::fs::write(
        fixture.data.join("sandbox/approved-roots.json"),
        serde_json::json!({"write": [fixture.data, fixture.repo]}).to_string(),
    )
    .unwrap();
}

#[test]
fn real_iso_project_open_controlling_leader_can_approve_a_second_repo() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{InsertRecord, StorePort};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store};

    if skip_unmapped_root() {
        return;
    }
    let fixture = fixture();
    let repo = make_second_repo(&fixture);
    activate(&fixture);
    narrow_project_open_roots(&fixture);
    let project = open_test_project(&fixture);
    let leader = add_project_open_actor(&fixture, &project, "leader");
    let actor = format!("agent:{leader}");
    let store = open_file_store(FileStoreOptions {
        dir: fixture.data.join("projects").join(&project),
        lock_timeout: std::time::Duration::from_secs(10),
        max_cache_bytes: 1024 * 1024,
    });
    let expiry = wefton_agents::lease_store::lease_time_text(
        std::time::SystemTime::now() + std::time::Duration::from_secs(600),
    );
    store
        .insert(
            "leases",
            &InsertRecord {
                id: project,
                fields: [
                    ("holderId".into(), JsonValue::String(leader)),
                    ("expiresAt".into(), JsonValue::String(expiry)),
                ]
                .into(),
            },
        )
        .unwrap();
    let before = approved_write_roots(&fixture);
    let result = open_defaulted_repo(&fixture, &repo, &actor, "newrepo");
    assert!(result.status.success(), "{}", stderr(&result));
    let mut expected = before;
    expected.push(repo.to_str().unwrap().to_owned());
    expected.sort();
    let mut after = approved_write_roots(&fixture);
    after.sort();
    assert_eq!(after, expected);
}

fn project_open_refuses_approval_for(role: &str) {
    let fixture = fixture();
    let repo = make_second_repo(&fixture);
    activate(&fixture);
    narrow_project_open_roots(&fixture);
    let project = open_test_project(&fixture);
    let id = add_project_open_actor(&fixture, &project, role);
    let before = approved_write_roots(&fixture);
    let before_worktrees = worktree_dir_names(&fixture);
    let result = open_defaulted_repo(&fixture, &repo, &format!("agent:{id}"), "newrepo");
    never_unbuilt_or_panicking(&result);
    assert!(
        !result.status.success(),
        "project open succeeded for {role}"
    );
    assert!(
        stderr(&result).contains("--actor human:"),
        "{}",
        stderr(&result)
    );
    assert_eq!(approved_write_roots(&fixture), before);
    assert_eq!(worktree_dir_names(&fixture), before_worktrees);
}

#[test]
fn real_iso_project_open_worker_cannot_approve_a_repo() {
    if !skip_unmapped_root() {
        project_open_refuses_approval_for("worker");
    }
}

#[test]
fn real_iso_project_open_reviewer_cannot_approve_a_repo() {
    if !skip_unmapped_root() {
        project_open_refuses_approval_for("reviewer");
    }
}

#[test]
fn real_iso_project_open_dispatcher_cannot_approve_a_repo() {
    if !skip_unmapped_root() {
        project_open_refuses_approval_for("dispatcher");
    }
}

#[test]
fn real_iso_project_open_approves_repo_after_setup_outside_git() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = fixture();
    let repo = make_second_repo(&fixture);
    activate(&fixture);
    std::fs::write(
        fixture.data.join("sandbox/git-metadata.json"),
        r#"{"git":false}"#,
    )
    .unwrap();
    std::fs::write(
        fixture.data.join("sandbox/approved-roots.json"),
        serde_json::json!({"write": [fixture.data.to_str().unwrap(), fixture.repo.to_str().unwrap()]})
            .to_string(),
    )
    .unwrap();
    let before = approved_write_roots(&fixture);
    let refused = open_defaulted_repo(&fixture, &repo, "agent:unapproved", "outside");
    assert!(!refused.status.success());
    assert_eq!(approved_write_roots(&fixture), before);
    let result = open_defaulted_repo(&fixture, &repo, "human:test", "outside");
    assert!(result.status.success(), "{}", stderr(&result));
    let roots = approved_write_roots(&fixture);
    assert!(
        roots.contains(&repo.to_str().unwrap().to_owned()),
        "{roots:?}"
    );
    assert!(!roots.contains(&fixture.root.to_str().unwrap().to_owned()));
}

#[test]
fn real_iso_multi_repo_open_human_expands_approved_roots_and_agent_refused_cleanly() {
    if skip_unmapped_root() {
        return;
    }
    let fixture = fixture();
    let repo_b = make_second_repo(&fixture);
    activate(&fixture);
    // Narrow approved roots to exactly the data dir and setup repo A.
    let roots_path = fixture.data.join("sandbox/approved-roots.json");
    std::fs::write(
        &roots_path,
        serde_json::json!({"write": [fixture.data.to_str().unwrap(), fixture.repo.to_str().unwrap()]})
            .to_string(),
    )
    .unwrap();
    // Open setup repo A in the same data dir.
    let project = open_test_project(&fixture);
    let before_b_attempts = worktree_dir_names(&fixture);
    assert_eq!(before_b_attempts.len(), 1, "{before_b_attempts:?}");
    let roots_before = approved_write_roots(&fixture);
    // A registered leader without a controlling lease cannot expand approved roots.
    let leader_id = add_project_open_actor(&fixture, &project, "leader");
    let agent_attempt =
        open_defaulted_repo(&fixture, &repo_b, &format!("agent:{leader_id}"), "demo2");
    never_unbuilt_or_panicking(&agent_attempt);
    assert!(
        !agent_attempt.status.success(),
        "agent open B must be refused: {}",
        stderr(&agent_attempt)
    );
    let refusal = stderr(&agent_attempt);
    assert!(refusal.contains("outside approved roots"), "{refusal}");
    assert_eq!(
        approved_write_roots(&fixture),
        roots_before,
        "agent must not expand approved roots"
    );
    assert_eq!(
        worktree_dir_names(&fixture),
        before_b_attempts,
        "refused agent open left a worktrees dir behind"
    );
    assert!(!fixture.data.join("evidence").join("proj_missing").exists());
    // (b, rollback proof) Human open of a dirty repo B fails validation after
    // the defaulted dirs are created; rollback must leave no new proj dir
    // and must not have expanded roots.
    std::fs::write(repo_b.join("dirty.txt"), "dirty").unwrap();
    let added = Command::new("git")
        .current_dir(&repo_b)
        .args(["add", "dirty.txt"])
        .status()
        .unwrap();
    assert!(added.success());
    let dirty_attempt = open_defaulted_repo(&fixture, &repo_b, "human:test", "demo2");
    never_unbuilt_or_panicking(&dirty_attempt);
    assert!(
        !dirty_attempt.status.success(),
        "dirty open B must be refused: {}",
        stderr(&dirty_attempt)
    );
    assert_eq!(
        approved_write_roots(&fixture),
        roots_before,
        "failed open must not expand approved roots"
    );
    assert_eq!(
        worktree_dir_names(&fixture),
        before_b_attempts,
        "failed open left an empty proj dir behind"
    );
    let dropped = Command::new("git")
        .current_dir(&repo_b)
        .args(["rm", "-qf", "dirty.txt"])
        .status()
        .unwrap();
    assert!(dropped.success());
    // Untracked files are not copied to a worker, so they do not block the open.
    std::fs::write(repo_b.join("notes.txt"), "untracked").unwrap();
    // (a) Human open of clean repo B in the same data dir succeeds and
    // adds exactly repo B (not its parent) to approved roots.
    let b = open_defaulted_repo(&fixture, &repo_b, "human:test", "demo2");
    assert!(b.status.success(), "open B: {}", stderr(&b));
    let report: serde_json::Value = serde_json::from_slice(&b.stdout).unwrap();
    assert_eq!(report["name"], "demo2");
    assert_eq!(report["repo"], repo_b.to_str().unwrap());
    let roots_after = approved_write_roots(&fixture);
    assert!(
        roots_after.contains(&fixture.repo.to_str().unwrap().to_owned()),
        "{roots_after:?}"
    );
    assert!(
        roots_after.contains(&repo_b.to_str().unwrap().to_owned()),
        "{roots_after:?}"
    );
    // (c) The shared parent must not have been widened into the roots.
    assert!(
        !roots_after.contains(&fixture.root.to_str().unwrap().to_owned()),
        "parent widened: {roots_after:?}"
    );
    assert_eq!(worktree_dir_names(&fixture).len(), 2);
}

#[test]
fn lead_project_open_zh_tw_text() {
    let fixture = fixture();
    let output = crate::harness::ext::wefton_command()
        .current_dir(&fixture.root)
        .env("WEFTON_LANG", "zh-TW")
        .args(["project", "open", "--actor", "human:test", "--data-dir"])
        .arg(&fixture.data)
        .output()
        .unwrap();
    assert!(
        stderr(&output).contains("project open 需要 Git 儲存庫"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn project_open_before_setup_names_setup_and_leaves_dir_alone() {
    let guard = tempfile::tempdir().unwrap();
    let root = guard.path().canonicalize().unwrap();
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("one.txt"), "one").unwrap();
    git(&repo, &["add", "one.txt"]);
    git(&repo, &["commit", "-qm", "one"]);
    let data = root.join("data");
    std::fs::create_dir(&data).unwrap();
    let output = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .current_dir(&repo)
        .args(["project", "open", "--actor", "human:test", "--data-dir"])
        .arg(&data)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    let err = stderr(&output);
    for part in [
        "is not set up yet",
        "尚未設定",
        "wefton setup",
        "reason=data_dir_not_setup",
    ] {
        assert!(err.contains(part), "missing {part:?} in: {err}");
    }
    assert!(
        !err.contains("checked path could not be opened"),
        "leaked internal error: {err}"
    );
    let leftovers: Vec<_> = std::fs::read_dir(&data).unwrap().collect();
    assert!(leftovers.is_empty(), "refusal left files: {leftovers:?}");
}

/// A small project has its first index when the command ends, and no build
/// goes on behind the person's back.
#[test]
fn real_iso_project_open_of_a_small_project_ends_with_its_index() {
    if skip_unmapped_root() || !crate::bwrap_probe::available() {
        return;
    }
    let fixture = fixture();
    activate(&fixture);
    let first = fixture.run(&open_args(&fixture.flags()));
    let err = stderr(&first);
    assert!(first.status.success(), "{err}");
    let report: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    let project_id = report["id"].as_str().expect("project id");
    assert!(
        wefton::code_index_triggers::base_index_exists(&fixture.data, project_id),
        "{err}"
    );
    assert!(!err.contains("in the background"), "{err}");
}

#[test]
fn real_iso_project_open_first_build_reports_progress_on_stderr() {
    if skip_unmapped_root() {
        return;
    }
    if !crate::bwrap_probe::available() {
        return;
    }
    let fixture = fixture();
    // More tracked files than a small project has.
    let many = fixture.repo.join("many");
    std::fs::create_dir(&many).unwrap();
    for nth in 0..501 {
        let text: String = (0..60)
            .map(|line| format!("word{nth}x{line} stands here\n"))
            .collect();
        std::fs::write(many.join(format!("f{nth}.txt")), text).unwrap();
    }
    for args in [&["add", "."][..], &["commit", "-q", "-m", "many files"]] {
        let git = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .arg("-C")
            .arg(&fixture.repo)
            .args(args)
            .status()
            .unwrap();
        assert!(git.success());
    }
    activate(&fixture);
    let args = open_args(&fixture.flags());
    let first = fixture.run(&args);
    assert!(first.status.success(), "{}", stderr(&first));
    let report: serde_json::Value =
        serde_json::from_slice(&first.stdout).expect("stdout stays valid JSON alone");
    assert_eq!(report["reused"], false);
    assert_eq!(stdout(&first).trim_end().lines().count(), 1);
    let project_id = report["id"].as_str().expect("project id");
    let err = stderr(&first);
    assert!(
        err.contains("Code index is being built in the background"),
        "{err}"
    );
    assert!(err.contains("wefton index status"), "{err}");
    assert!(err.contains("程式碼索引正在背景建立中"), "{err}");
    // The detached background builder must actually publish the base index.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    while !wefton::code_index_triggers::base_index_exists(&fixture.data, project_id) {
        assert!(
            std::time::Instant::now() < deadline,
            "background index builder did not publish base index within 120s: {:?}",
            fixture.run(&[
                "index".to_owned(),
                "status".to_owned(),
                format!("--repo={project_id}"),
                "--data-dir".to_owned(),
                fixture.data.to_string_lossy().into_owned(),
            ])
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let second = fixture.run(&args);
    assert!(second.status.success(), "{}", stderr(&second));
    let again: serde_json::Value = serde_json::from_slice(&second.stdout).unwrap();
    assert_eq!(again["reused"], true);
    let err = stderr(&second);
    assert!(
        !err.contains("Code index is being built in the background"),
        "{err}"
    );
    assert!(!err.contains("程式碼索引正在背景建立中"), "{err}");
    assert!(!err.contains("Code index build failed"), "{err}");
}

#[test]
fn real_iso_firstsetup_index_failure_is_visible_in_status_and_reopen() {
    let fixture = fixture();
    activate(&fixture);
    let args = open_args(&fixture.flags());
    let first = fixture.run(&args);
    assert!(first.status.success(), "{}", stderr(&first));
    let opened: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    let id = opened["id"].as_str().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let paths = wefton_code_index::generations::RepoIndexPaths::new(&fixture.data, id).unwrap();
    while wefton_code_index::lock_lease::RepoLock::is_locked(&paths)
        || !paths.base_pointer_path().is_file()
    {
        assert!(
            std::time::Instant::now() < deadline,
            "initial index did not publish"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let run =
        |args: &[&str]| fixture.run(&args.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
    let bad = run(&[
        "index",
        "build",
        "--repo",
        id,
        "--repo-root",
        fixture.repo.to_str().unwrap(),
        "--rev",
        "missing-index-rev",
    ]);
    assert!(!bad.status.success(), "{bad:?}");
    let status = run(&["index", "status", "--repo", id]);
    let status: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert!(
        status["data"]["last_build_failure"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty()),
        "{status}"
    );
    let again = fixture.run(&args);
    assert!(again.status.success(), "{again:?}");
    assert!(
        stderr(&again).contains("Code index build failed"),
        "{again:?}"
    );
}

#[test]
fn project_open_without_a_commit_or_on_a_detached_head_says_what_to_run() {
    let fixture = fixture();
    let empty = fixture.root.join("empty");
    std::fs::create_dir(&empty).unwrap();
    git(&empty, &["init", "-q"]);
    git(&fixture.repo, &["checkout", "-q", "--detach"]);
    for (repo, reason_words) in [
        (&empty, "has no commit yet"),
        (&fixture.repo, "not on a branch"),
    ] {
        let args = open_args(&with_flag(
            &fixture.flags(),
            "--repo",
            repo.to_str().unwrap(),
        ));
        let output = fixture.run(&args);
        assert!(!output.status.success());
        assert!(
            stderr(&output).contains(reason_words),
            "{}",
            stderr(&output)
        );
    }
}

fn open_store(fixture: &Fixture) -> wefton_storage::st_store::FileStore {
    use wefton_storage::st_store::{FileStoreOptions, open_file_store};
    open_file_store(FileStoreOptions {
        dir: fixture.data.clone(),
        lock_timeout: std::time::Duration::from_secs(10),
        max_cache_bytes: 1024 * 1024,
    })
}

fn row_field(row: &wefton_state_ports::store::StoredRecord, key: &str) -> serde_json::Value {
    serde_json::from_str(&wefton_storage::st_audit_log::canonical_json(
        &row.fields[key],
    ))
    .unwrap()
}

/// R9 reviewer test 1: the project is a linked worktree opened through the real
/// `wefton project open`; after a process rewrites the worktree's `.git` pointer to a
/// repository of its own, one real check call refuses with the repair sentence instead
/// of following the forgery. Red before (the call followed the forgery), green after.
#[test]
fn real_iso_linked_open_forged_pointer_is_refused() {
    if skip_unmapped_root() {
        return;
    }
    use wefton_state_ports::store::StorePort;
    let f = fixture();
    git(&f.repo, &["branch", "-m", "main"]);
    let linked = f.root.join("linked");
    git(
        &f.repo,
        &["worktree", "add", linked.to_str().unwrap(), "-b", "linked"],
    );
    let linked = linked.canonicalize().unwrap();
    let original_pointer = std::fs::read(linked.join(".git")).unwrap();
    activate(&f);
    let flags = with_flag(&f.flags(), "--repo", linked.to_str().unwrap());
    let out = f.run(&open_args(&flags));
    assert!(out.status.success(), "open: {}", stderr(&out));
    let opened: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let project_id = opened["id"].as_str().unwrap().to_owned();
    // The row carries the verified folder: the main checkout's `.git`.
    let store = open_store(&f);
    let row = store.get("projects", &project_id).unwrap().unwrap();
    let common = f.repo.join(".git").canonicalize().unwrap();
    assert_eq!(
        row_field(&row, "gitCommonDir")["path"],
        common.to_str().unwrap()
    );
    let refresh_args = [
        "project".to_owned(),
        "checks".to_owned(),
        "refresh".to_owned(),
        "--project".to_owned(),
        project_id.clone(),
        "--actor".to_owned(),
        "human:test".to_owned(),
    ];
    let refresh = f.run(&refresh_args);
    assert!(
        refresh.status.success(),
        "before forgery: {}",
        stderr(&refresh)
    );
    // The forgery: the worktree's `.git` now names an admin folder inside the
    // project folder, linking back, with its own common folder. Exactly the
    // reviewer's steps.
    let admin = linked.join(".x/.git/worktrees/w");
    std::fs::create_dir_all(&admin).unwrap();
    std::fs::write(
        linked.join(".git"),
        format!("gitdir: {}\n", admin.display()),
    )
    .unwrap();
    std::fs::write(
        admin.join("gitdir"),
        format!("{}\n", linked.join(".git").display()),
    )
    .unwrap();
    std::fs::write(admin.join("commondir"), "../../..").unwrap();
    let refresh = f.run(&refresh_args);
    assert!(
        !refresh.status.success(),
        "the forgery must not be followed"
    );
    let err = stderr(&refresh);
    assert!(
        err.contains("no longer leads") && err.contains("wefton project open"),
        "{err}"
    );
    // The reopen refuses instead of adopting the forgery: the row still names
    // the original folder, and the call still refuses, until the pointer is
    // repaired and the project opened again.
    let out = f.run(&open_args(&flags));
    assert!(
        !out.status.success(),
        "the reopen must not adopt the forgery"
    );
    let err = stderr(&out);
    assert!(
        err.contains("no longer leads") && err.contains("wefton project open"),
        "{err}"
    );
    let row = store.get("projects", &project_id).unwrap().unwrap();
    assert_eq!(
        row_field(&row, "gitCommonDir")["path"],
        common.to_str().unwrap()
    );
    let refresh = f.run(&refresh_args);
    assert!(!refresh.status.success());
    std::fs::write(linked.join(".git"), original_pointer).unwrap();
    let out = f.run(&open_args(&flags));
    assert!(
        out.status.success(),
        "reopen after repair: {}",
        stderr(&out)
    );
    let refresh = f.run(&refresh_args);
    assert!(
        refresh.status.success(),
        "after repair: {}",
        stderr(&refresh)
    );
}

/// R9 reviewer test 2: a linked worktree whose common folder stands in a red folder
/// (here `~/.ssh`) is refused at open in one sentence naming the folder and what to
/// open instead, and no row is left. Red before (the open passed the git steps),
/// green after.
#[test]
fn linked_open_common_in_red_folder_is_refused() {
    let f = fixture();
    let home = f.root.join("home");
    let main = home.join(".ssh/store");
    std::fs::create_dir_all(&main).unwrap();
    git(&main, &["init", "-q"]);
    std::fs::write(main.join("file.txt"), "v\n").unwrap();
    git(&main, &["add", "."]);
    git(&main, &["commit", "-qm", "base"]);
    let linked = f.root.join("linked");
    git(
        &main,
        &["worktree", "add", linked.to_str().unwrap(), "-b", "linked"],
    );
    let args = open_args(&with_flag(&f.flags(), "--repo", linked.to_str().unwrap()));
    let out = crate::harness::ext::wefton_command()
        .current_dir(&f.repo)
        .env("WEFTON_LANG", "en")
        .env("HOME", &home)
        .args(&args)
        .arg("--data-dir")
        .arg(&f.data)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = stderr(&out);
    let common = main.join(".git").canonicalize().unwrap();
    assert!(
        err.contains(common.to_str().unwrap()) && err.contains("instead"),
        "{err}"
    );
    assert!(err.contains("never touches"), "{err}");
    assert!(!err.trim_end().contains('\n'), "one sentence: {err}");
    use wefton_state_ports::store::StorePort;
    let store = open_store(&f);
    assert!(store.list("projects", &|_| true).unwrap().is_empty());
    let roots = std::fs::read_to_string(f.data.join("sandbox/approved-roots.json")).unwrap();
    assert!(
        !roots.contains("linked") && !roots.contains(".ssh"),
        "a refused open widens nothing: {roots}"
    );
}

/// The same gate for approved roots without any red folder: the common folder
/// outside the roots is refused in one sentence naming it and the repository to open
/// instead, and no row is left.
#[test]
fn linked_open_common_outside_roots_is_refused() {
    let f = fixture();
    let outside = tempfile::tempdir().unwrap();
    let outside = outside.path().canonicalize().unwrap();
    let main = outside.join("main");
    std::fs::create_dir(&main).unwrap();
    git(&main, &["init", "-q"]);
    std::fs::write(main.join("file.txt"), "v\n").unwrap();
    git(&main, &["add", "."]);
    git(&main, &["commit", "-qm", "base"]);
    let linked = f.root.join("linked");
    git(
        &main,
        &["worktree", "add", linked.to_str().unwrap(), "-b", "linked"],
    );
    let args = open_args(&with_flag(&f.flags(), "--repo", linked.to_str().unwrap()));
    let out = f.run(&args);
    assert!(!out.status.success());
    let err = stderr(&out);
    let common = main.join(".git").canonicalize().unwrap();
    assert!(
        err.contains(common.to_str().unwrap())
            && err.contains("outside the approved roots")
            && err.contains("instead"),
        "{err}"
    );
    assert!(
        err.contains(main.to_str().unwrap()),
        "it names the repository to open instead: {err}"
    );
    use wefton_state_ports::store::StorePort;
    let store = open_store(&f);
    assert!(store.list("projects", &|_| true).unwrap().is_empty());
}

/// R9 older row, plain folder kind: a row without the field whose `<repo>/.git` is a
/// real folder keeps working through the legacy road, and the person's reopen fills
/// the field in.
#[test]
fn real_iso_legacy_row_with_dir_git_fills_field_on_reopen() {
    if skip_unmapped_root() {
        return;
    }
    use wefton_state_ports::store::StorePort;
    let f = fixture();
    git(&f.repo, &["branch", "-m", "main"]);
    activate(&f);
    let flags = f.flags();
    let out = f.run(&open_args(&flags));
    assert!(out.status.success(), "open: {}", stderr(&out));
    let opened: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let project_id = opened["id"].as_str().unwrap().to_owned();
    let store = open_store(&f);
    // An older wefton stored this row: drop the field.
    store
        .update("projects", &project_id, None, &mut |row| {
            row.fields.remove("gitCommonDir");
            Ok(None)
        })
        .unwrap();
    // The project's calls still work through the legacy road.
    let refresh_args = [
        "project".to_owned(),
        "checks".to_owned(),
        "refresh".to_owned(),
        "--project".to_owned(),
        project_id.clone(),
        "--actor".to_owned(),
        "human:test".to_owned(),
    ];
    let refresh = f.run(&refresh_args);
    assert!(
        refresh.status.success(),
        "legacy road: {}",
        stderr(&refresh)
    );
    // The reopen fills the field in.
    let reopened: Flags = flags
        .into_iter()
        .filter(|(flag, _)| !["--worktree", "--evidence-dir", "--owner-agent"].contains(flag))
        .collect();
    let out = f.run(&open_args(&reopened));
    assert!(out.status.success(), "reopen: {}", stderr(&out));
    let row = store.get("projects", &project_id).unwrap().unwrap();
    let common = f.repo.join(".git").canonicalize().unwrap();
    assert_eq!(
        row_field(&row, "gitCommonDir")["path"],
        common.to_str().unwrap()
    );
}

/// R9 older row, pointer kind: a row without the field whose `<repo>/.git` is a file
/// refuses the project's calls with the repair sentence until the person opens the
/// project once.
#[test]
fn real_iso_legacy_row_with_file_git_refuses_until_reopen() {
    if skip_unmapped_root() {
        return;
    }
    use wefton_state_ports::store::StorePort;
    let f = fixture();
    git(&f.repo, &["branch", "-m", "main"]);
    let linked = f.root.join("linked `tree");
    git(
        &f.repo,
        &["worktree", "add", linked.to_str().unwrap(), "-b", "linked"],
    );
    let linked = linked.canonicalize().unwrap();
    activate(&f);
    let flags = with_flag(&f.flags(), "--repo", linked.to_str().unwrap());
    let out = f.run(&open_args(&flags));
    assert!(out.status.success(), "open: {}", stderr(&out));
    let opened: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let project_id = opened["id"].as_str().unwrap().to_owned();
    let store = open_store(&f);
    store
        .update("projects", &project_id, None, &mut |row| {
            row.fields.remove("gitCommonDir");
            Ok(None)
        })
        .unwrap();
    let refresh_args = [
        "project".to_owned(),
        "checks".to_owned(),
        "refresh".to_owned(),
        "--project".to_owned(),
        project_id.clone(),
        "--actor".to_owned(),
        "human:test".to_owned(),
    ];
    let refresh = f.run(&refresh_args);
    assert!(!refresh.status.success());
    let err = stderr(&refresh);
    assert!(
        err.contains("older wefton") && err.contains("wefton project open"),
        "{err}"
    );
    // The person's open verifies once and stores the field; the call runs again.
    let out = run_printed_project_open(&f, &err);
    assert!(out.status.success(), "reopen: {}", stderr(&out));
    let row = store.get("projects", &project_id).unwrap().unwrap();
    let common = f.repo.join(".git").canonicalize().unwrap();
    assert_eq!(
        row_field(&row, "gitCommonDir")["path"],
        common.to_str().unwrap()
    );
    let refresh = f.run(&refresh_args);
    assert!(
        refresh.status.success(),
        "after reopen: {}",
        stderr(&refresh)
    );
}

/// An ordinary repository whose `.git` was replaced by a file or a link after the
/// open refuses the project's calls with the repair sentence; restoring it heals.
#[test]
fn real_iso_ordinary_repo_git_replaced_by_file_or_link_is_refused() {
    if skip_unmapped_root() {
        return;
    }
    let f = fixture();
    git(&f.repo, &["branch", "-m", "main"]);
    let other = f.root.join("other");
    std::fs::create_dir(&other).unwrap();
    git(&other, &["init", "-q"]);
    activate(&f);
    let flags = f.flags();
    let out = f.run(&open_args(&flags));
    assert!(out.status.success(), "open: {}", stderr(&out));
    let opened: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let project_id = opened["id"].as_str().unwrap().to_owned();
    let refresh_args = [
        "project".to_owned(),
        "checks".to_owned(),
        "refresh".to_owned(),
        "--project".to_owned(),
        project_id.clone(),
        "--actor".to_owned(),
        "human:test".to_owned(),
    ];
    let dotgit = f.repo.join(".git");
    let saved = f.root.join("saved-dotgit");
    std::fs::rename(&dotgit, &saved).unwrap();
    // A file in place of the folder.
    std::fs::write(&dotgit, "gitdir: /nonexistent-admin\n").unwrap();
    let refresh = f.run(&refresh_args);
    assert!(!refresh.status.success());
    let err = stderr(&refresh);
    assert!(
        err.contains("no longer leads") && err.contains("wefton project open"),
        "{err}"
    );
    let file_refusal = err;
    // A link in place of the folder.
    std::fs::remove_file(&dotgit).unwrap();
    std::os::unix::fs::symlink(other.join(".git"), &dotgit).unwrap();
    let refresh = f.run(&refresh_args);
    assert!(!refresh.status.success());
    let err = stderr(&refresh);
    assert!(
        err.contains("no longer leads") && err.contains("wefton project open"),
        "{err}"
    );
    let link_refusal = err;
    std::fs::remove_file(&dotgit).unwrap();
    // Restoring the folder heals.
    std::fs::rename(&saved, &dotgit).unwrap();
    for refusal in [&file_refusal, &link_refusal] {
        let reopen = run_printed_project_open(&f, refusal);
        assert!(reopen.status.success(), "{}", stderr(&reopen));
    }
    let refresh = f.run(&refresh_args);
    assert!(
        refresh.status.success(),
        "after restore: {}",
        stderr(&refresh)
    );
}

fn rv_refresh(id: &str) -> Vec<String> {
    [
        "project",
        "checks",
        "refresh",
        "--project",
        id,
        "--actor",
        "human:test",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

fn rv_opened(f: &Fixture, flags: &Flags) -> String {
    let out = f.run(&open_args(flags));
    assert!(out.status.success(), "open: {}", stderr(&out));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    v["id"].as_str().unwrap().to_owned()
}

fn rv_again(f: &Fixture, flags: &Flags) -> std::process::Output {
    let again: Flags = flags
        .iter()
        .filter(|(flag, _)| !["--worktree", "--evidence-dir", "--owner-agent"].contains(flag))
        .cloned()
        .collect();
    f.run(&open_args(&again))
}

#[test]
fn real_iso_rv_exchanged_dotgit_after_open() {
    if skip_unmapped_root() {
        return;
    }
    for linked_kind in [false, true] {
        let f = fixture();
        git(&f.repo, &["branch", "-m", "main"]);
        let project = if linked_kind {
            let linked = f.root.join("linked");
            git(
                &f.repo,
                &["worktree", "add", linked.to_str().unwrap(), "-b", "linked"],
            );
            linked.canonicalize().unwrap()
        } else {
            f.repo.clone()
        };
        activate(&f);
        let flags = with_flag(&f.flags(), "--repo", project.to_str().unwrap());
        let id = rv_opened(&f, &flags);
        assert!(f.run(&rv_refresh(&id)).status.success());
        println!(
            "RV linked={linked_kind} person head={}",
            git(&f.repo, &["rev-parse", "main"])
        );
        // A writer in the project folder exchanges `.git` for a repository of its own.
        std::fs::rename(project.join(".git"), f.root.join("saved-dotgit")).unwrap();
        let branch = if linked_kind { "linked" } else { "main" };
        git(&project, &["init", "-q", "-b", branch]);
        git(&project, &["commit", "-q", "--allow-empty", "-m", "EVIL"]);
        println!(
            "RV linked={linked_kind} attacker head={}",
            git(&project, &["rev-parse", "HEAD"])
        );
        let out = f.run(&rv_refresh(&id));
        println!(
            "RV linked={linked_kind} call ok={} err={}",
            out.status.success(),
            stderr(&out)
        );
        println!(
            "RV linked={linked_kind} stdout={}",
            String::from_utf8_lossy(&out.stdout)
        );
    }
}

#[test]
fn real_iso_rv_restored_repository_can_be_opened_again() {
    if skip_unmapped_root() {
        return;
    }
    for linked_kind in [false, true] {
        let f = fixture();
        git(&f.repo, &["branch", "-m", "main"]);
        let project = if linked_kind {
            let linked = f.root.join("linked");
            git(
                &f.repo,
                &["worktree", "add", linked.to_str().unwrap(), "-b", "linked"],
            );
            linked.canonicalize().unwrap()
        } else {
            f.repo.clone()
        };
        activate(&f);
        let flags = with_flag(&f.flags(), "--repo", project.to_str().unwrap());
        let id = rv_opened(&f, &flags);
        assert!(f.run(&rv_refresh(&id)).status.success());
        // Restored from a backup: same paths, same content, new inode.
        let common = f.repo.join(".git");
        let saved = f.root.join("saved-dotgit");
        std::fs::rename(&common, &saved).unwrap();
        assert!(
            std::process::Command::new("cp")
                .arg("-a")
                .arg(&saved)
                .arg(&common)
                .status()
                .unwrap()
                .success()
        );
        let call = f.run(&rv_refresh(&id));
        println!(
            "RV linked={linked_kind} call ok={} err={}",
            call.status.success(),
            stderr(&call)
        );
        let reopen = rv_again(&f, &flags);
        println!(
            "RV linked={linked_kind} reopen ok={} err={}",
            reopen.status.success(),
            stderr(&reopen)
        );
    }
}

/// The fault is planted between the check (the open that
/// verifies and stores the folder) and the start of git (the next project call). After
/// `.git` is exchanged for another repository's folder, the call refuses with the repair
/// sentence and never serves the attacker's commit.
#[test]
fn real_iso_ordinary_repo_checks_refresh_after_dotgit_folder_exchange_is_refused() {
    if skip_unmapped_root() {
        return;
    }
    let f = fixture();
    git(&f.repo, &["branch", "-m", "main"]);
    activate(&f);
    let flags = f.flags();
    let id = rv_opened(&f, &flags);
    assert!(f.run(&rv_refresh(&id)).status.success());
    let person_head = git(&f.repo, &["rev-parse", "main"]);
    std::fs::rename(f.repo.join(".git"), f.root.join("saved-dotgit")).unwrap();
    git(&f.repo, &["init", "-q", "-b", "main"]);
    git(&f.repo, &["commit", "-q", "--allow-empty", "-m", "EVIL"]);
    let attacker_head = git(&f.repo, &["rev-parse", "HEAD"]);
    assert_ne!(person_head, attacker_head);
    let out = f.run(&rv_refresh(&id));
    assert!(!out.status.success(), "an exchanged folder must refuse");
    let err = stderr(&out);
    assert!(
        err.contains("was replaced")
            && err.contains(&format!(
                "wefton project open --actor human:test --repo {} --data-dir {}",
                f.repo.display(),
                f.data.display()
            )),
        "{err}"
    );
    assert!(
        !stdout(&out).contains(&attacker_head),
        "the attacker's commit is never served: {}",
        stdout(&out)
    );
}

/// The linked `.git` file exchanged for another repository's
/// folder refuses the same way, naming the person's repair with the project's real path.
#[test]
fn real_iso_linked_checks_refresh_after_dotgit_folder_exchange_is_refused() {
    if skip_unmapped_root() {
        return;
    }
    let f = fixture();
    git(&f.repo, &["branch", "-m", "main"]);
    let linked = f.root.join("linked");
    git(
        &f.repo,
        &["worktree", "add", linked.to_str().unwrap(), "-b", "linked"],
    );
    let linked = linked.canonicalize().unwrap();
    activate(&f);
    let flags = with_flag(&f.flags(), "--repo", linked.to_str().unwrap());
    let id = rv_opened(&f, &flags);
    assert!(f.run(&rv_refresh(&id)).status.success());
    std::fs::rename(linked.join(".git"), f.root.join("saved-dotgit")).unwrap();
    git(&linked, &["init", "-q", "-b", "linked"]);
    git(&linked, &["commit", "-q", "--allow-empty", "-m", "EVIL"]);
    let attacker_head = git(&linked, &["rev-parse", "HEAD"]);
    let out = f.run(&rv_refresh(&id));
    assert!(!out.status.success(), "an exchanged folder must refuse");
    let err = stderr(&out);
    assert!(
        err.contains("was replaced")
            && err.contains(&format!(
                "wefton project open --actor human:test --repo {} --data-dir {}",
                linked.display(),
                f.data.display()
            )),
        "{err}"
    );
    assert!(
        !stdout(&out).contains(&attacker_head),
        "the attacker's commit is never served: {}",
        stdout(&out)
    );
}

/// Restore from a backup: same path and content, new inode. Used by both
/// tests below.
fn restore_folder_from_backup(folder: &Path, saved: &Path) {
    std::fs::rename(folder, saved).unwrap();
    assert!(
        std::process::Command::new("cp")
            .arg("-a")
            .arg(saved)
            .arg(folder)
            .status()
            .unwrap()
            .success()
    );
}

/// The audit line of a renewal: the last `project.open` event carries the old and the
/// new folder identity.
fn renewal_audit_identities(data: &Path) -> (serde_json::Value, serde_json::Value) {
    use wefton_state_ports::audit::AuditPort;
    let log = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: data.join("audit.log"),
            lock_timeout: std::time::Duration::from_secs(10),
            max_segment_bytes: 5_000_000,
        },
    );
    let events = log.read_actions(&["project.open"], &mut |_| {}).unwrap();
    let event = events.last().expect("a project.open audit line");
    let text = wefton_storage::st_audit_log::canonical_json(&event.data);
    let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
    (
        parsed["gitFolderBefore"].clone(),
        parsed["gitFolderAfter"].clone(),
    )
}

/// After a restore the call refuses naming the person's
/// repair; the person's reopen proves the folder again, says so in one line, audits old
/// and new identity, and the call works again.
#[test]
fn real_iso_ordinary_repo_restored_folder_reopens_by_person_and_works() {
    if skip_unmapped_root() {
        return;
    }
    let f = fixture();
    git(&f.repo, &["branch", "-m", "main"]);
    activate(&f);
    let flags = f.flags();
    let id = rv_opened(&f, &flags);
    assert!(f.run(&rv_refresh(&id)).status.success());
    restore_folder_from_backup(&f.repo.join(".git"), &f.root.join("saved-dotgit"));
    let out = f.run(&rv_refresh(&id));
    assert!(!out.status.success(), "a restored folder refuses first");
    assert!(
        stderr(&out).contains(&format!(
            "wefton project open --actor human:test --repo {} --data-dir {}",
            f.repo.display(),
            f.data.display()
        )),
        "{}",
        stderr(&out)
    );
    let reopen = run_printed_project_open(&f, &stderr(&out));
    assert!(
        reopen.status.success(),
        "person reopens: {}",
        stderr(&reopen)
    );
    let v: serde_json::Value = serde_json::from_slice(&reopen.stdout).unwrap();
    let notice = v["gitFolderNotice"].as_str().expect("the one line");
    assert!(
        notice.contains("was replaced") && notice.contains("trusted from now on"),
        "{notice}"
    );
    assert!(f.run(&rv_refresh(&id)).status.success());
    let (before, after) = renewal_audit_identities(&f.data);
    assert!(before.is_object() && after.is_object(), "{before} {after}");
    assert_ne!(before["ino"], after["ino"], "old and new identity");
    assert_eq!(before["path"], after["path"], "same folder, new inode");
}

/// The common folder restored from a backup refuses, the
/// person's reopen renews it with the one line, and the call works again.
#[test]
fn real_iso_linked_restored_folder_reopens_by_person_and_works() {
    if skip_unmapped_root() {
        return;
    }
    let f = fixture();
    git(&f.repo, &["branch", "-m", "main"]);
    let linked = f.root.join("linked");
    git(
        &f.repo,
        &["worktree", "add", linked.to_str().unwrap(), "-b", "linked"],
    );
    let linked = linked.canonicalize().unwrap();
    activate(&f);
    let flags = with_flag(&f.flags(), "--repo", linked.to_str().unwrap());
    let id = rv_opened(&f, &flags);
    assert!(f.run(&rv_refresh(&id)).status.success());
    restore_folder_from_backup(&f.repo.join(".git"), &f.root.join("saved-dotgit"));
    let out = f.run(&rv_refresh(&id));
    assert!(!out.status.success(), "a restored folder refuses first");
    assert!(
        stderr(&out).contains(&format!(
            "wefton project open --actor human:test --repo {} --data-dir {}",
            linked.display(),
            f.data.display()
        )),
        "{}",
        stderr(&out)
    );
    let reopen = run_printed_project_open(&f, &stderr(&out));
    assert!(
        reopen.status.success(),
        "person reopens: {}",
        stderr(&reopen)
    );
    let v: serde_json::Value = serde_json::from_slice(&reopen.stdout).unwrap();
    let notice = v["gitFolderNotice"].as_str().expect("the one line");
    assert!(
        notice.contains("was replaced") && notice.contains("trusted from now on"),
        "{notice}"
    );
    let again = f.run(&rv_refresh(&id));
    assert!(again.status.success(), "works again: {}", stderr(&again));
    let (before, after) = renewal_audit_identities(&f.data);
    assert!(before.is_object() && after.is_object(), "{before} {after}");
    assert_ne!(before["ino"], after["ino"], "old and new identity");
}

/// The same reopen by a worker is refused and renews nothing; the person's
/// reopen afterwards still reports the renewal.
#[test]
fn real_iso_project_open_renewal_by_worker_is_refused() {
    if skip_unmapped_root() {
        return;
    }
    let f = fixture();
    git(&f.repo, &["branch", "-m", "main"]);
    activate(&f);
    let flags = f.flags();
    rv_opened(&f, &flags);
    restore_folder_from_backup(&f.repo.join(".git"), &f.root.join("saved-dotgit"));
    let reopened: Flags = flags
        .iter()
        .filter(|(flag, _)| !["--worktree", "--evidence-dir", "--owner-agent"].contains(flag))
        .cloned()
        .collect();
    let worker = with_flag(&reopened, "--actor", "agent:worker");
    let out = f.run(&open_args(&worker));
    assert!(!out.status.success(), "a worker cannot renew");
    never_unbuilt_or_panicking(&out);
    let reopen = run_printed_project_open(&f, &stderr(&out));
    assert!(
        reopen.status.success(),
        "person reopens: {}",
        stderr(&reopen)
    );
    let v: serde_json::Value = serde_json::from_slice(&reopen.stdout).unwrap();
    assert!(
        v["gitFolderNotice"]
            .as_str()
            .is_some_and(|notice| notice.contains("trusted from now on")),
        "{}",
        stdout(&reopen)
    );
}

#[test]
// gitrepo-reviewed: real_iso_seat_mismatch_repair_command_runs_as_printed
fn real_iso_seat_mismatch_repair_command_runs_as_printed() {
    if skip_unmapped_root() {
        return;
    }
    use wefton_state_ports::store::StorePort;
    let f = fixture();
    git(&f.repo, &["branch", "-m", "main"]);
    activate(&f);
    let id = rv_opened(&f, &f.flags());
    let store = open_store(&f);
    let row = store.get("projects", &id).unwrap().unwrap();
    let verified = wefton_foundation::git_repo::VerifiedGitFolder::from_row(&row.fields);
    let seat = f.root.join("forged-seat");
    std::fs::create_dir(&seat).unwrap();
    std::fs::write(seat.join(".git"), "gitdir: /does-not-exist\n").unwrap();
    let whose = wefton_messages::task_lifecycle::with_project_repair(
        wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(&seat, verified, &f.repo),
        &store,
        &row,
        &f.repo,
    );
    let refusal = wefton_process::host_git::host_git(
        &seat,
        ["status"],
        &std::collections::BTreeMap::new(),
        &whose,
    )
    .unwrap_err()
    .to_string();
    assert!(
        refusal.contains("instead of the project's git folder"),
        "{refusal}"
    );
    let reopen = run_printed_project_open(&f, &refusal);
    assert!(reopen.status.success(), "{}", stderr(&reopen));
}

#[test]
// gitrepo-reviewed: real_iso_missing_git_folder_repair_command_runs_as_printed
fn real_iso_missing_git_folder_repair_command_runs_as_printed() {
    if skip_unmapped_root() {
        return;
    }
    use wefton_state_ports::store::StorePort;
    let f = fixture();
    git(&f.repo, &["branch", "-m", "main"]);
    activate(&f);
    let id = rv_opened(&f, &f.flags());
    let store = open_store(&f);
    let row = store.get("projects", &id).unwrap().unwrap();
    let verified = wefton_foundation::git_repo::VerifiedGitFolder::from_row(&row.fields);
    let missing = f.data.join("missing-checkouts").join("project");
    std::fs::create_dir_all(&missing).unwrap();
    let whose = wefton_messages::task_lifecycle::with_project_repair(
        wefton_foundation::git_repo::GitRepo::project_record_or_legacy(verified, &f.repo),
        &store,
        &row,
        &f.repo,
    );
    let refusal = wefton_process::host_git::host_git(
        &missing,
        ["status"],
        &std::collections::BTreeMap::new(),
        &whose,
    )
    .unwrap_err()
    .to_string();
    assert!(refusal.contains(".git is missing"), "{refusal}");
    let reopen = run_printed_project_open(&f, &refusal);
    assert!(reopen.status.success(), "{}", stderr(&reopen));
}

/// A replaced `.git` whose repository lacks the main
/// branch. The person's reopen fails, the record is exactly as it was (same folder
/// identity, same version), no renewal is audited, and the refusal says the folder
/// was not trusted. `checks refresh` still refuses and never serves the attacker's
/// commit. After the branch exists, the reopen succeeds with the one line.
#[test]
fn real_iso_ordinary_repo_failed_reopen_leaves_record_unchanged() {
    if skip_unmapped_root() {
        return;
    }
    use wefton_state_ports::store::StorePort;
    let f = fixture();
    git(&f.repo, &["branch", "-m", "main"]);
    activate(&f);
    let flags = f.flags();
    let id = rv_opened(&f, &flags);
    assert!(f.run(&rv_refresh(&id)).status.success());
    let store = open_store(&f);
    let before = store.get("projects", &id).unwrap().unwrap();
    let before_folder = row_field(&before, "gitCommonDir");
    let before_version = before.version;
    // The exchange: a repository of its own, without the main branch.
    std::fs::rename(f.repo.join(".git"), f.root.join("saved-dotgit")).unwrap();
    git(&f.repo, &["init", "-q", "-b", "other"]);
    git(&f.repo, &["commit", "-q", "--allow-empty", "-m", "EVIL"]);
    let evil_head = git(&f.repo, &["rev-parse", "HEAD"]);
    let out = f.run(&rv_refresh(&id));
    assert!(!out.status.success(), "an exchanged folder must refuse");
    assert!(stderr(&out).contains("was replaced"), "{}", stderr(&out));
    // The reopen fails on the missing main branch, and says the replaced folder
    // was not trusted and the record is unchanged.
    let reopen = rv_again(&f, &flags);
    assert!(!reopen.status.success(), "a missing main branch must fail");
    let err = stderr(&reopen);
    assert!(err.contains("does not exist"), "{err}");
    assert!(err.contains("was not trusted"), "{err}");
    assert!(err.contains("record is unchanged"), "{err}");
    assert!(err.contains("紀錄未變更"), "{err}");
    let row = store.get("projects", &id).unwrap().unwrap();
    assert_eq!(row_field(&row, "gitCommonDir"), before_folder);
    assert_eq!(row.version, before_version, "no commit ran");
    let (before_audit, after_audit) = renewal_audit_identities(&f.data);
    assert!(
        before_audit.is_null() && after_audit.is_null(),
        "no renewal audited: {before_audit} {after_audit}"
    );
    // The call still refuses, and never serves the attacker's commit.
    let out = f.run(&rv_refresh(&id));
    assert!(!out.status.success());
    assert!(stderr(&out).contains("was replaced"), "{}", stderr(&out));
    assert!(
        !stdout(&out).contains(&evil_head),
        "the attacker's commit is never served: {}",
        stdout(&out)
    );
    // After a good open it works and the notice is there.
    git(&f.repo, &["branch", "main"]);
    let reopen = rv_again(&f, &flags);
    assert!(reopen.status.success(), "good reopen: {}", stderr(&reopen));
    let v: serde_json::Value = serde_json::from_slice(&reopen.stdout).unwrap();
    let notice = v["gitFolderNotice"].as_str().expect("the one line");
    assert!(notice.contains("trusted from now on"), "{notice}");
    let out = f.run(&rv_refresh(&id));
    assert!(out.status.success(), "works again: {}", stderr(&out));
    let (before_audit, after_audit) = renewal_audit_identities(&f.data);
    assert!(
        before_audit.is_object() && after_audit.is_object(),
        "{before_audit} {after_audit}"
    );
    assert_ne!(
        before_audit["ino"], after_audit["ino"],
        "old and new identity"
    );
}

/// Killing the reopen right before its single commit (like a
/// closed terminal) leaves the record exactly as it was; the next reopen finishes it
/// with the one line, and the call works again.
#[test]
fn real_iso_project_open_reopen_fault_before_commit_changes_nothing() {
    if skip_unmapped_root() {
        return;
    }
    use wefton_state_ports::store::StorePort;
    let f = fixture();
    git(&f.repo, &["branch", "-m", "main"]);
    activate(&f);
    let flags = f.flags();
    let id = rv_opened(&f, &flags);
    assert!(f.run(&rv_refresh(&id)).status.success());
    restore_folder_from_backup(&f.repo.join(".git"), &f.root.join("saved-dotgit"));
    let store = open_store(&f);
    let before = store.get("projects", &id).unwrap().unwrap();
    let before_folder = row_field(&before, "gitCommonDir");
    let again: Flags = flags
        .iter()
        .filter(|(flag, _)| !["--worktree", "--evidence-dir", "--owner-agent"].contains(flag))
        .cloned()
        .collect();
    let out = crate::harness::ext::wefton_command()
        .current_dir(&f.repo)
        .env("WEFTON_LANG", "en")
        .env("WEFTON_TEST_PROJECT_OPEN_INTERRUPT", "reopen_commit")
        .args(open_args(&again))
        .arg("--data-dir")
        .arg(&f.data)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(99), "{}", stderr(&out));
    assert!(
        stdout(&out).is_empty(),
        "nothing answered: {}",
        stdout(&out)
    );
    let row = store.get("projects", &id).unwrap().unwrap();
    assert_eq!(row_field(&row, "gitCommonDir"), before_folder);
    assert_eq!(row.version, before.version, "no commit ran");
    let reopen = rv_again(&f, &flags);
    assert!(reopen.status.success(), "retry: {}", stderr(&reopen));
    let v: serde_json::Value = serde_json::from_slice(&reopen.stdout).unwrap();
    assert!(
        v["gitFolderNotice"]
            .as_str()
            .is_some_and(|notice| notice.contains("trusted from now on")),
        "{}",
        stdout(&reopen)
    );
    assert!(f.run(&rv_refresh(&id)).status.success());
}

/// A stop after the audited commit leaves the new identity and its audit together.
#[test]
fn real_iso_project_open_reopen_fault_after_commit_keeps_audit() {
    if skip_unmapped_root() {
        return;
    }
    use wefton_state_ports::store::StorePort;
    let f = fixture();
    git(&f.repo, &["branch", "-m", "main"]);
    activate(&f);
    let flags = f.flags();
    let id = rv_opened(&f, &flags);
    let store = open_store(&f);
    let before = row_field(
        &store.get("projects", &id).unwrap().unwrap(),
        "gitCommonDir",
    );
    restore_folder_from_backup(&f.repo.join(".git"), &f.root.join("saved-dotgit"));
    let again: Flags = flags
        .iter()
        .filter(|(flag, _)| !["--worktree", "--evidence-dir", "--owner-agent"].contains(flag))
        .cloned()
        .collect();
    let out = crate::harness::ext::wefton_command()
        .current_dir(&f.repo)
        .env("WEFTON_LANG", "en")
        .env("WEFTON_TEST_PROJECT_OPEN_INTERRUPT", "after_commit")
        .args(open_args(&again))
        .arg("--data-dir")
        .arg(&f.data)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(99), "{}", stderr(&out));
    let after = row_field(
        &store.get("projects", &id).unwrap().unwrap(),
        "gitCommonDir",
    );
    assert_ne!(before, after);
    let (old, new) = renewal_audit_identities(&f.data);
    assert_eq!(old, before);
    assert_eq!(new, after);
    use wefton_state_ports::audit::AuditPort;
    let log = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: f.data.join("audit.log"),
            lock_timeout: std::time::Duration::from_secs(10),
            max_segment_bytes: 5_000_000,
        },
    );
    let events = log.read_actions(&["project.open"], &mut |_| {}).unwrap();
    let data = &events.last().unwrap().data;
    let serialized = wefton_storage::st_audit_log::canonical_json(data);
    let audit: serde_json::Value = serde_json::from_str(&serialized).unwrap();
    assert!(
        audit["gitFolderNotice"]
            .as_str()
            .is_some_and(|s| s.contains("trusted from now on"))
    );
    let next = rv_again(&f, &flags);
    assert!(next.status.success(), "{}", stderr(&next));
    let value: serde_json::Value = serde_json::from_slice(&next.stdout).unwrap();
    assert!(value.get("gitFolderNotice").is_none(), "{}", stdout(&next));
}

fn run_printed_project_open(f: &Fixture, error: &str) -> Output {
    let start = error.find("`wefton project open ").expect(error) + 1;
    let command = &error[start..];
    let mut quoted = false;
    let mut escaped = false;
    let end = command
        .char_indices()
        .find_map(|(index, ch)| {
            if escaped {
                escaped = false;
            } else if !quoted && ch == '\\' {
                escaped = true;
            } else if ch == '\'' {
                quoted = !quoted;
            } else if !quoted && ch == '`' {
                return Some(index);
            }
            None
        })
        .expect("the printed command ends with a backtick");
    let printed = &command[..end];
    let binary = Path::new(env!("CARGO_BIN_EXE_wefton"));
    let mut paths = vec![binary.parent().unwrap().to_path_buf()];
    paths.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    wefton_testkit::wefton_command_from("sh")
        .current_dir(&f.root)
        .env_remove("WEFTON_ACTOR")
        .env("WEFTON_LANG", "en")
        .env("PATH", std::env::join_paths(paths).unwrap())
        .args(["-c", printed])
        .output()
        .unwrap()
}

/// Split a printed command like a shell for single quotes, the quoting the
/// `next_command` helper uses. Test paths never hold a quote.
fn split_shell_words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    for c in line.chars() {
        if quoted {
            if c == '\'' {
                quoted = false;
            } else {
                word.push(c);
            }
        } else if c == '\'' {
            quoted = true;
        } else if c.is_whitespace() {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
        } else {
            word.push(c);
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    assert!(!quoted, "unclosed quote in {line:?}");
    words
}

/// The repair a refusal prints is complete and runs as printed, actor and data
/// folder included. The `.git` is gone, so the reopen refuses with the command; once
/// the folder is back, the exact printed line succeeds.
#[test]
fn real_iso_project_open_repair_command_runs_as_printed() {
    if skip_unmapped_root() {
        return;
    }
    let f = fixture();
    git(&f.repo, &["branch", "-m", "main"]);
    activate(&f);
    let flags = f.flags();
    let id = rv_opened(&f, &flags);
    assert!(f.run(&rv_refresh(&id)).status.success());
    std::fs::rename(f.repo.join(".git"), f.root.join("saved-dotgit")).unwrap();
    let reopen = rv_again(&f, &flags);
    assert!(!reopen.status.success());
    let err = stderr(&reopen);
    assert!(err.contains("no longer leads"), "{err}");
    let printed = err
        .split('`')
        .nth(1)
        .expect("the printed command")
        .to_owned();
    assert!(printed.starts_with("wefton project open "), "{printed}");
    assert!(printed.contains("--actor human:test"), "{printed}");
    assert!(
        !printed.contains('<') && !printed.contains('>'),
        "no placeholders: {printed}"
    );
    std::fs::rename(f.root.join("saved-dotgit"), f.repo.join(".git")).unwrap();
    let out = run_printed_project_open(&f, &err);
    assert!(out.status.success(), "as printed: {}", stderr(&out));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["id"].as_str(), Some(id.as_str()));
    assert!(
        v.get("gitFolderNotice").is_none(),
        "same folder, no renewal: {}",
        stdout(&out)
    );
    assert!(f.run(&rv_refresh(&id)).status.success());
}

#[test]
fn real_iso_checks_refresh_restore_repair_runs_as_printed() {
    if skip_unmapped_root() {
        return;
    }
    let f = fixture();
    git(&f.repo, &["branch", "-m", "main"]);
    activate(&f);
    let flags = with_flag(&f.flags(), "--actor", "human:Jane Doe");
    let id = rv_opened(&f, &flags);
    restore_folder_from_backup(&f.repo.join(".git"), &f.root.join("saved-dotgit"));
    let refusal = f.run(&rv_refresh(&id));
    assert!(!refusal.status.success());
    let err = stderr(&refusal);
    let printed = err.split('`').nth(1).expect("repair command");
    assert!(printed.contains("'human:Jane Doe'"), "{printed}");
    let out = run_printed_project_open(&f, &err);
    assert!(out.status.success(), "{printed}: {}", stderr(&out));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()["id"],
        id
    );
}

#[test]
fn real_iso_task_create_repair_command_runs_as_printed() {
    if skip_unmapped_root() {
        return;
    }
    let f = fixture();
    git(&f.repo, &["branch", "-m", "main"]);
    activate(&f);
    let id = rv_opened(&f, &f.flags());
    let reopened: Flags = f
        .flags()
        .into_iter()
        .filter(|(flag, _)| !["--worktree", "--evidence-dir", "--owner-agent"].contains(flag))
        .collect();
    let reopened = with_flag(&reopened, "--actor", "human:Lee Smith");
    let out = f.run(&open_args(&reopened));
    assert!(out.status.success(), "{}", stderr(&out));
    let brief = f.root.join("brief.txt");
    std::fs::write(&brief, wefton_task_rules::brief_cap::BRIEF_EXAMPLE).unwrap();
    restore_folder_from_backup(&f.repo.join(".git"), &f.root.join("saved-dotgit"));
    let out = f.run(&[
        "task".into(),
        "create".into(),
        "--project".into(),
        id.clone(),
        "--actor".into(),
        "human:test".into(),
        "--brief-file".into(),
        brief.display().to_string(),
    ]);
    assert!(!out.status.success());
    let error = stderr(&out);
    let printed = error
        .split('`')
        .find(|s| s.starts_with("wefton project open "))
        .expect(&error);
    assert!(printed.contains("'human:Lee Smith'"), "{printed}");
    let repaired = run_printed_project_open(&f, &error);
    assert!(
        repaired.status.success(),
        "{printed}: {}",
        stderr(&repaired)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&repaired.stdout).unwrap()["id"],
        id
    );
}

#[test]
fn real_iso_checks_refresh_without_recorded_person_uses_os_user() {
    if skip_unmapped_root() {
        return;
    }
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::StorePort;
    let f = fixture();
    git(&f.repo, &["branch", "-m", "main"]);
    activate(&f);
    let id = rv_opened(&f, &f.flags());
    open_store(&f)
        .update("projects", &id, None, &mut |row| {
            row.fields
                .insert("lastHumanOpenedBy".into(), JsonValue::Null);
            Ok(None)
        })
        .unwrap();
    restore_folder_from_backup(&f.repo.join(".git"), &f.root.join("saved-dotgit"));
    let refusal = f.run(&rv_refresh(&id));
    assert!(!refusal.status.success());
    let err = stderr(&refusal);
    let printed = err
        .split('`')
        .find(|s| s.starts_with("wefton project open "))
        .expect(&err);
    let words = split_shell_words(printed);
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "op".into());
    assert!(
        words
            .windows(2)
            .any(|pair| pair[0] == "--actor" && pair[1] == format!("human:{user}"))
    );
    let result = run_printed_project_open(&f, &err);
    assert!(result.status.success(), "{printed}: {}", stderr(&result));
}

#[cfg(feature = "test-runtime")]
#[test]
fn skill_add_missing_folder_escapes_control_characters() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::InsertRecord;
    let fx = fixture();
    let project = "project_11111111111111111111111111111111";
    let mut services = crate::acp_g15_e2e_fake_acceptance::compose(&fx.data);
    let state = services.state_inputs().unwrap().state.clone();
    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: project.into(),
                fields: [
                    ("name".into(), JsonValue::String("demo".into())),
                    (
                        "repo".into(),
                        JsonValue::String(fx.repo.to_string_lossy().into_owned()),
                    ),
                    (
                        "createdAt".into(),
                        JsonValue::String("2026-01-01T00:00:00.000Z".into()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    wefton::n01_commands::imp::ensure_bootstrap_directories(&services, Some(project)).unwrap();
    crate::acp_g15_e2e_fake_acceptance::close(&mut services);
    let missing = fx.root.join("missing\nline\u{1b}[31m");
    let mut command = crate::harness::ext::wefton_command();
    command
        .current_dir(&fx.repo)
        .env("WEFTON_LANG", "en")
        .args(["skill", "add"])
        .arg(&missing)
        .args(["--project", project, "--actor", "human:test", "--data-dir"])
        .arg(&fx.data);
    let output =
        crate::harness::ext::run_command_timeout(&mut command, std::time::Duration::from_secs(35))
            .unwrap();
    assert!(!output.status.success());
    let text = stderr(&output);
    assert!(text.contains("skill_folder_missing"), "{text:?}");
    assert!(
        !text.contains('\u{1b}') && !text.contains("missing\nline"),
        "{text:?}"
    );
    assert!(text.contains("missing\\nline"), "{text:?}");
}

/// A moved repository is linked again with one command. The
/// project keeps its id at the new path (tasks and reviews follow
/// the move), the note names what stays with the commands to look at
/// it, a copy is refused as a different repository, and a move
/// outside the approved roots widens them by the top authority.
#[test]
fn real_iso_w65_project_move_relinks_a_moved_repository() {
    if skip_unmapped_root() {
        return;
    }
    let fx = fixture();
    activate(&fx);
    let id = open_test_project(&fx);
    let moved = fx.root.join("moved");
    std::fs::rename(&fx.repo, &moved).unwrap();
    let run_move = |repo: &Path| {
        crate::harness::ext::wefton_command()
            .current_dir(&fx.root)
            .env_remove("WEFTON_AGENT_ID")
            .args([
                "project",
                "move",
                "--project",
                id.as_str(),
                "--actor",
                "human:test",
            ])
            .arg("--repo")
            .arg(repo)
            .arg("--data-dir")
            .arg(&fx.data)
            .output()
            .unwrap()
    };
    // One command relinks the moved repository to the same project.
    let output = run_move(&moved);
    assert!(output.status.success(), "move: {}", stderr(&output));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["id"].as_str(), Some(id.as_str()));
    assert_eq!(report["repo"].as_str(), Some(moved.to_str().unwrap()));
    let notice = report["notice"].as_str().unwrap_or_default();
    for needle in [
        "refs/wefton/*",
        "refs/wefton/kept/*",
        "git -C <copy> status",
        "git -C <repo> for-each-ref 'refs/wefton/*'",
    ] {
        assert!(notice.contains(needle), "{needle} in:\n{notice}");
    }
    // The link holds: opening at the new path reopens the same id.
    let reopened = open_defaulted_repo(&fx, &moved, "human:test", "demo");
    assert!(reopened.status.success(), "reopen: {}", stderr(&reopened));
    let report: serde_json::Value = serde_json::from_slice(&reopened.stdout).unwrap();
    assert_eq!(report["id"].as_str(), Some(id.as_str()));
    // A copy is a different repository: the move proof refuses it and
    // names opening it as new instead.
    let copy = fx.root.join("copy");
    assert!(
        std::process::Command::new("cp")
            .args(["-r", moved.to_str().unwrap(), copy.to_str().unwrap()])
            .status()
            .unwrap()
            .success()
    );
    let refused = run_move(&copy);
    assert!(!refused.status.success(), "{refused:?}");
    let text = stderr(&refused);
    assert!(text.contains("project_move_identity_mismatch"), "{text}");
    assert!(text.contains("project open --repo"), "{text}");
    // A move outside the approved roots widens them by this path.
    let outside = tempfile::tempdir().unwrap();
    let outside = outside.path().canonicalize().unwrap().join("repo");
    std::fs::rename(&moved, &outside).unwrap();
    let output = run_move(&outside);
    assert!(
        output.status.success(),
        "widening move: {}",
        stderr(&output)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["id"].as_str(), Some(id.as_str()));
    let roots = std::fs::read_to_string(fx.data.join("sandbox/approved-roots.json")).unwrap();
    assert!(roots.contains(outside.to_str().unwrap()), "{roots}");
    // Nowhere to link to is refused without widening or storing.
    let refused = run_move(&fx.root.join("gone"));
    assert!(!refused.status.success(), "{refused:?}");
    assert!(
        stderr(&refused).contains("project_move_repo_missing"),
        "{refused:?}"
    );
}

/// A reopen whose stored repository is not at its
/// place names `project move`: the repository was moved, so the
/// repair links its new path instead of reopening the gone one.
#[test]
fn real_iso_personask_r3_reopen_names_project_move_when_repo_moved() {
    if skip_unmapped_root() {
        return;
    }
    let f = fixture();
    git(&f.repo, &["branch", "-m", "main"]);
    activate(&f);
    let flags = f.flags();
    let id = rv_opened(&f, &flags);
    assert!(f.run(&rv_refresh(&id)).status.success());
    std::fs::rename(&f.repo, f.root.join("moved-repo")).unwrap();
    let again: Flags = flags
        .iter()
        .filter(|(flag, _)| !["--worktree", "--evidence-dir", "--owner-agent"].contains(flag))
        .cloned()
        .collect();
    // The stored folder is gone, so run from the root, not from it.
    let reopen = crate::harness::ext::wefton_command()
        .current_dir(&f.root)
        .env("WEFTON_LANG", "en")
        .args(open_args(&again))
        .arg("--data-dir")
        .arg(&f.data)
        .output()
        .unwrap();
    assert!(!reopen.status.success());
    let err = stderr(&reopen);
    assert!(err.contains("project move"), "{err}");
    assert!(err.contains(&id), "the repair names this project: {err}");
}

/// A stand-in git that reports Ubuntu 22.04's 2.34.1 and refuses the newer
/// options: `project open` refuses before anything starts, naming the 2.38
/// floor and the exact Ubuntu 22.04 repair, in both languages.
#[test]
fn gitold_project_open_with_git_2341_refuses_with_ppa_repair() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = fixture();
    let stub = fixture.root.join("stubbin");
    std::fs::create_dir(&stub).unwrap();
    std::fs::write(
        stub.join("git"),
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"git version 2.34.1\"; exit 0; fi\necho \"git: unrecognized argument\" >&2; exit 129\n",
    )
    .unwrap();
    std::fs::set_permissions(stub.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        stub.to_str().unwrap(),
        std::env::var("PATH").unwrap_or_default()
    );
    for language in ["en", "zh-TW"] {
        let mut command = crate::harness::ext::wefton_command();
        command
            .current_dir(&fixture.repo)
            .env("WEFTON_LANG", language)
            .env("PATH", &path)
            .args(open_args(&fixture.flags()))
            .arg("--data-dir")
            .arg(&fixture.data);
        let output = crate::harness::ext::run_command_timeout(
            &mut command,
            std::time::Duration::from_secs(60),
        )
        .unwrap();
        never_unbuilt_or_panicking(&output);
        assert_eq!(output.status.code(), Some(1), "{language}");
        let text = stderr(&output);
        assert!(
            text.contains("2.38") && text.contains("2.34.1"),
            "{language}: {text:?}"
        );
        assert!(
            text.contains("ppa:git-core/ppa")
                && text.contains("sudo apt update")
                && text.contains("sudo apt install -y git"),
            "{language}: {text:?}"
        );
        assert!(text.contains("reason=git_too_old"), "{text:?}");
    }
    // Before anything starts: no worktree made, no evidence written.
    assert!(!fixture.worktree.exists());
    assert_eq!(fixture.evidence_files(), 0);
}

fn project_at(f: &Fixture, cwd: &Path, args: &[&str]) -> Output {
    crate::harness::ext::wefton_command()
        .current_dir(cwd)
        .arg("project")
        .args(args)
        .args(["--actor", "human:test", "--data-dir"])
        .arg(&f.data)
        .output()
        .unwrap()
}

fn project_result(output: Output) -> serde_json::Value {
    assert!(output.status.success(), "{}", stderr(&output));
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
#[cfg(all(feature = "test-runtime", debug_assertions))]
fn real_iso_interrupted_open_keeps_the_selected_branch_and_commit() {
    use wefton_state_ports::store::StorePort;
    if skip_unmapped_root() {
        return;
    }
    let f = fixture();
    activate(&f);
    git(&f.repo, &["branch", "-m", "trunk"]);
    git(&f.repo, &["branch", "release", "HEAD~1"]);
    let oid = git(&f.repo, &["rev-parse", "release"]);
    let interrupted = crate::harness::ext::wefton_command()
        .current_dir(&f.repo)
        .args([
            "project",
            "open",
            "--main-branch",
            "release",
            "--actor",
            "human:test",
            "--data-dir",
        ])
        .arg(&f.data)
        .env("WEFTON_TEST_PROJECT_OPEN_INTERRUPT", "copy")
        .output()
        .unwrap();
    assert_eq!(
        interrupted.status.code(),
        Some(99),
        "{}",
        stderr(&interrupted)
    );
    let rows = open_store(&f).list("projects", &|_| true).unwrap();
    assert_eq!(rows.len(), 1);
    let id = &rows[0].id;
    let copy = f.data.join("worktrees").join(id).join("worker");
    assert_eq!(git(&copy, &["rev-parse", "HEAD"]), oid);
    let rejected = project_at(&f, &f.repo, &["open", "--main-branch", "trunk"]);
    assert!(!rejected.status.success(), "{}", stdout(&rejected));
    assert!(
        stderr(&rejected).contains("release"),
        "{}",
        stderr(&rejected)
    );
    assert_eq!(git(&copy, &["rev-parse", "HEAD"]), oid);
    let resumed = project_result(project_at(&f, &f.repo, &["open"]));
    assert_eq!(resumed["id"], *id);
    assert_eq!(resumed["mainBranch"], "release");
    assert_eq!(resumed["head"], oid);
    assert_eq!(git(&copy, &["rev-parse", "HEAD"]), oid);
    let again = project_result(project_at(&f, &f.repo, &["open"]));
    assert_eq!(again["id"], *id);
    assert_eq!(again["mainRef"], resumed["mainRef"]);
    assert_eq!(again["reused"], true);
}

#[test]
fn real_iso_project_open_uses_the_source_object_format() {
    if skip_unmapped_root() {
        return;
    }
    let f = fixture();
    activate(&f);
    let repo = f.root.join("sha256");
    std::fs::create_dir(&repo).unwrap();
    git(
        &repo,
        &["init", "-q", "--object-format=sha256", "-b", "main"],
    );
    std::fs::write(repo.join("one"), "content").unwrap();
    git(&repo, &["add", "one"]);
    git(&repo, &["commit", "-qm", "one"]);
    let oid = git(&repo, &["rev-parse", "HEAD"]);
    let opened = project_result(project_at(&f, &repo, &["open"]));
    let copy = Path::new(opened["path"].as_str().unwrap());
    assert_eq!(opened["head"], oid);
    assert_eq!(git(copy, &["rev-parse", "HEAD"]), oid);
    assert_eq!(git(copy, &["rev-parse", "--show-object-format"]), "sha256");
    assert_eq!(
        std::fs::read_to_string(copy.join("one")).unwrap(),
        "content"
    );
}

#[test]
fn real_iso_project_open_dot_and_parent_default_to_the_folder_name() {
    if skip_unmapped_root() {
        return;
    }
    let f = fixture();
    activate(&f);
    let first = project_result(project_at(&f, &f.repo, &["open", "--repo", "."]));
    assert_eq!(first["name"], "repo");
    let second = make_second_repo(&f);
    let nested = second.join("sub");
    std::fs::create_dir(&nested).unwrap();
    let sub = project_at(&f, &nested, &["open", "--repo", "."]);
    assert!(!sub.status.success());
    assert!(stderr(&sub).contains("worktree root"), "{}", stderr(&sub));
    let other = project_result(project_at(&f, &nested, &["open", "--repo", ".."]));
    assert_eq!(other["name"], "repo2");
    assert_ne!(other["id"], first["id"]);
    assert_eq!(other["repo"], second.to_str().unwrap());
}

#[test]
fn real_iso_project_open_preserves_a_final_space_in_the_checkout_path() {
    if skip_unmapped_root() {
        return;
    }
    let f = fixture();
    activate(&f);
    let repo = f.root.join("checkout ");
    std::fs::rename(make_second_repo(&f), &repo).unwrap();
    let opened = project_result(project_at(&f, &repo, &["open"]));
    assert_eq!(opened["repo"], repo.to_str().unwrap());
    assert_eq!(opened["head"], git(&repo, &["rev-parse", "HEAD"]));
}

#[test]
fn real_iso_project_copy_selects_its_project_among_several() {
    if skip_unmapped_root() {
        return;
    }
    let f = fixture();
    activate(&f);
    let first = open_test_project(&f);
    let second = make_second_repo(&f);
    let opened = project_result(project_at(&f, &second, &["open"]));
    assert_ne!(opened["id"], first);
    let nested = Path::new(opened["path"].as_str().unwrap()).join("sub");
    std::fs::create_dir(&nested).unwrap();
    let checks = project_result(project_at(&f, &nested, &["checks", "show"]));
    assert_eq!(checks["project"], opened["id"]);
    let pinned = project_result(project_at(
        &f,
        &nested,
        &["checks", "show", "--project", &first],
    ));
    assert_eq!(pinned["project"], first);
}

#[test]
fn real_iso_move_refuses_another_projects_checkout_even_with_shared_git_folder() {
    if skip_unmapped_root() {
        return;
    }
    let f = fixture();
    activate(&f);
    let first = open_test_project(&f);
    let linked = f.root.join("linked");
    git(
        &f.repo,
        &["worktree", "add", "-qb", "side", linked.to_str().unwrap()],
    );
    let second = project_result(project_at(&f, &linked, &["open"]));
    let refused = project_at(&f, &linked, &["move", "--project", &first, "--repo", "."]);
    assert!(!refused.status.success(), "{}", stdout(&refused));
    assert!(
        stderr(&refused).contains(second["id"].as_str().unwrap()),
        "{}",
        stderr(&refused)
    );
    let here = project_result(project_at(&f, &linked, &["checks", "show"]));
    assert_eq!(here["project"], second["id"]);
    assert_eq!(
        project_result(project_at(&f, &f.repo, &["open"]))["id"],
        first
    );
}

#[test]
fn real_iso_reopen_refuses_ambiguous_checkout_before_renaming() {
    use wefton_state_ports::store::StorePort;
    if skip_unmapped_root() {
        return;
    }
    let f = fixture();
    activate(&f);
    let first = open_test_project(&f);
    let other = make_second_repo(&f);
    let second = project_result(project_at(&f, &other, &["open"]));
    std::fs::rename(&f.repo, f.root.join("moved")).unwrap();
    std::os::unix::fs::symlink(&other, &f.repo).unwrap();
    let output = project_at(&f, &other, &["open", "--name", "new-name"]);
    assert!(!output.status.success(), "{}", stdout(&output));
    for id in [first.as_str(), second["id"].as_str().unwrap()] {
        assert!(stderr(&output).contains(id), "{}", stderr(&output));
        let row = open_store(&f).get("projects", id).unwrap().unwrap();
        assert_ne!(row_field(&row, "name"), "new-name");
    }
}

#[test]
fn real_iso_project_move_updates_a_temporary_redirect_and_recovers_a_relative_path() {
    if skip_unmapped_root() {
        return;
    }
    let f = fixture();
    activate(&f);
    let id = open_test_project(&f);
    let moved = f.root.join("moved");
    std::fs::rename(&f.repo, &moved).unwrap();
    let gone = project_at(&f, &f.root, &["open", "--repo", "repo"]);
    assert!(!gone.status.success());
    let error = stderr(&gone);
    assert!(
        error.contains("project move") && error.contains(&id),
        "{error}"
    );
    std::os::unix::fs::symlink(&moved, &f.repo).unwrap();
    let result = project_result(project_at(
        &f,
        &moved,
        &["move", "--project", &id, "--repo", "."],
    ));
    assert_eq!(result["repo"], moved.to_str().unwrap());
    std::fs::remove_file(&f.repo).unwrap();
    let reopened = project_result(project_at(&f, &moved, &["open"]));
    assert_eq!(reopened["id"], id);
    assert_eq!(reopened["reused"], true);
}

#[test]
fn real_iso_project_move_refuses_the_git_metadata_directory() {
    if skip_unmapped_root() {
        return;
    }
    let f = fixture();
    activate(&f);
    let id = open_test_project(&f);
    let out = project_at(&f, &f.repo, &["move", "--project", &id, "--repo", ".git"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stderr(&out).contains("worktree"), "{}", stderr(&out));
    let here = project_result(project_at(&f, &f.repo, &["checks", "show"]));
    assert_eq!(here["project"], id);
}

#[test]
fn project_open_bare_repo_requests_a_checkout_before_writing() {
    use wefton_state_ports::store::StorePort;
    let f = fixture();
    let bare = f.root.join("bare.git");
    git(&f.repo, &["init", "--bare", "-q", bare.to_str().unwrap()]);
    for populated in [false, true] {
        if populated {
            git(
                &bare,
                &[
                    "fetch",
                    "-q",
                    f.repo.to_str().unwrap(),
                    "HEAD:refs/heads/main",
                ],
            );
            git(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        }
        for output in [
            project_at(&f, &bare, &["open"]),
            project_at(&f, &f.repo, &["open", "--repo", bare.to_str().unwrap()]),
        ] {
            assert!(!output.status.success());
            let error = stderr(&output);
            assert!(
                error.contains("worktree") && error.contains("bare"),
                "{error}"
            );
            assert!(
                !error.contains("git init") && !error.contains("git add"),
                "{error}"
            );
        }
    }
    assert!(
        open_store(&f)
            .list("projects", &|_| true)
            .unwrap()
            .is_empty()
    );
    assert!(worktree_dir_names(&f).is_empty());
}

#[test]
fn real_iso_project_open_unborn_head_distinguishes_an_empty_repo_from_an_orphan() {
    if skip_unmapped_root() {
        return;
    }
    let f = fixture();
    activate(&f);
    let repo = f.root.join("blank");
    git(&f.repo, &["init", "-qb", "trunk", repo.to_str().unwrap()]);
    let empty = project_at(&f, &repo, &["open"]);
    assert!(!empty.status.success());
    assert!(
        stderr(&empty).contains("git commit --allow-empty"),
        "{}",
        stderr(&empty)
    );
    git(&repo, &["commit", "--allow-empty", "-qm", "first"]);
    git(&repo, &["switch", "--orphan", "docs"]);
    for orphan in [
        project_at(&f, &repo, &["open"]),
        project_at(&f, &repo, &["open", "--main-branch", "missing"]),
    ] {
        assert!(!orphan.status.success());
        let error = stderr(&orphan);
        assert!(
            error.contains("--main-branch")
                && !error.contains("git add")
                && !error.contains("git branch missing"),
            "{error}"
        );
    }
    let chosen = project_result(project_at(&f, &repo, &["open", "--main-branch", "trunk"]));
    assert_eq!(chosen["head"], git(&repo, &["rev-parse", "trunk"]));
}
