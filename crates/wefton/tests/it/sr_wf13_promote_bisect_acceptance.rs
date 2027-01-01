//! ACCEPTANCE:
#![cfg(any(target_os = "linux", windows))]

use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;
use wefton_foundation::core_error::JsonValue;
use wefton_foundation::core_ids::{new_id, opaque_id_text};
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

const TASK: &str = "task_00000000000000000000000000000013";
const TASK_TWO: &str = "task_00000000000000000000000000000014";
const WORKER: &str = "agent_00000000000000000000000000000013";
const LEADER: &str = "agent_00000000000000000000000000000014";
const MAIN: &str = "refs/heads/main";
mod receipt;
#[cfg(target_os = "linux")]
mod ref_transaction;
const INTEGRATION: &str = "refs/heads/integration/first";
const SECOND: &str = "refs/heads/integration/second";

fn store(path: &Path) -> FileStore {
    open_file_store(FileStoreOptions {
        dir: path.into(),
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 0,
    })
}

fn fields(value: Value) -> std::collections::BTreeMap<String, JsonValue> {
    match wefton_storage::st_state_files::parse_json_text(&value.to_string()).unwrap() {
        JsonValue::Object(fields) => fields,
        _ => panic!("fixture must be an object"),
    }
}

fn insert(store: &FileStore, collection: &str, id: &str, value: Value) {
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields: fields(value),
            },
        )
        .unwrap();
}

fn transcript(output: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn expect(output: &Output, success: bool, reason: &str, en: &str, zh: &str) {
    expect_result(
        output.status.success(),
        &transcript(output),
        success,
        reason,
        en,
        zh,
    );
}

fn expect_result(actual: bool, message: &str, success: bool, reason: &str, en: &str, zh: &str) {
    assert_eq!(actual, success, "{reason}: {message}");
    assert!(message.contains(reason), "missing {reason}: {message}");
    assert!(message.contains(en) && message.contains(zh), "{message}");
}

struct Fixture {
    _dir: tempfile::TempDir,
    data: PathBuf,
    repo: PathBuf,
    project_id: String,
    project: FileStore,
    base: String,
}

/// A project id minted the way the real `project open` path mints one
fn real_project_id() -> String {
    opaque_id_text(&new_id("proj").expect("mint project id")).to_string()
}

fn git_in(dir: &Path, args: &[&str]) -> String {
    let output = git_in_may_fail(dir, args);
    assert!(output.status.success(), "{args:?}: {}", transcript(&output));
    String::from_utf8(output.stdout).unwrap().trim().into()
}

fn git_in_may_fail(dir: &Path, args: &[&str]) -> Output {
    git_command(dir).args(args).output().unwrap()
}

fn git_command(dir: &Path) -> Command {
    let mut command = wefton_testkit::git::command();
    command
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        );
    command
}

#[test]
fn real_iso_sandbox_init_run() {
    let Some(data) = std::env::var_os("WEFTON_TEST_SANDBOX_DATA") else {
        assert!(std::env::var_os("WEFTON_TEST_SANDBOX_DATA").is_none());
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    };
    let actor = std::env::var("WEFTON_TEST_SANDBOX_ACTOR").ok();
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: data.into(),
        data_source: "flag".into(),
        actor,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let args: Vec<String> = if std::env::var_os("WEFTON_TEST_SANDBOX_BAD").is_some() {
        vec!["sandbox".into(), "init".into(), "--bad".into()]
    } else {
        vec!["sandbox".into(), "init".into()]
    };
    let code = match wefton::n01_commands::sandbox(&args, &context, &mut std::io::stdout()) {
        Ok(code) => wefton_cli::cli_output::exit_code(code),
        Err(error) => {
            eprintln!("{}", error.message);
            1
        }
    };
    std::process::exit(code);
}

#[cfg(target_os = "linux")]
use crate::harness::sandbox_skip::{skip_unmapped_root, uid_map_is_unmapped_root};

#[cfg(target_os = "linux")]
#[test]
fn unmapped_root_detection_reads_uid_map() {
    assert!(!uid_map_is_unmapped_root(0, "0 65534 1\n"));
    assert!(!uid_map_is_unmapped_root(0, "garbage\n"));
    assert!(uid_map_is_unmapped_root(65534, "0 65534 1\n"));
    assert!(uid_map_is_unmapped_root(65534, "0 1000 1\n1 65534 65434\n"));
    assert!(!uid_map_is_unmapped_root(65534, "0 0 4294967295\n"));
    assert!(!uid_map_is_unmapped_root(65534, "garbage\n"));
}

#[cfg(unix)]
fn sandbox_init(data: &Path, repo: &Path, root: &Path) {
    let bin = root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    for name in ["podman", "bwrap"] {
        let path = bin.join(name);
        wefton_testkit::exec_fixture::write_executable(&path, b"#!/bin/sh\nexit 0\n", 0o755)
            .unwrap();
    }
    let init = wefton_testkit::command_from(std::env::current_exe().unwrap())
        .current_dir(repo)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .args([
            "--exact",
            "sr_wf13_promote_bisect_acceptance::real_iso_sandbox_init_run",
            "--nocapture",
        ])
        .env("WEFTON_TEST_SANDBOX_ACTOR", HUMAN)
        .env("WEFTON_TEST_SANDBOX_DATA", data)
        .output()
        .unwrap();
    assert!(init.status.success(), "sandbox init: {}", transcript(&init));
}

#[cfg(target_os = "linux")]
/// Opt a fixture project out of the background runner: the `review`
/// children below queue work, which would otherwise start a detached
/// runner that outlives the test's temp dir and recreates the database
/// after cleanup. Merges into the policy `project open` wrote.
fn quiet_runner(data: &Path, project_id: &str) {
    store(data)
        .update("projects", project_id, None, &mut |row| {
            let policy = row
                .fields
                .entry("policy".to_string())
                .or_insert_with(|| JsonValue::Object(Default::default()));
            if let JsonValue::Object(policy) = policy {
                let limits = policy
                    .entry("limits".to_string())
                    .or_insert_with(|| JsonValue::Object(Default::default()));
                if let JsonValue::Object(limits) = limits {
                    let runner = limits
                        .entry("runner".to_string())
                        .or_insert_with(|| JsonValue::Object(Default::default()));
                    if let JsonValue::Object(runner) = runner {
                        runner.insert("auto_start".to_string(), JsonValue::Bool(false));
                    }
                }
            }
            Ok(None)
        })
        .expect("opt the fixture project out of the background runner");
}

#[cfg(target_os = "linux")]
fn open_project(data: &Path, repo: &Path) -> String {
    let mut cmd = crate::harness::ext::wefton_command();
    cmd.current_dir(repo)
        .env("WEFTON_ACTOR", HUMAN)
        .env("WEFTON_DATA_DIR", data)
        .args(["project", "open"]);
    for name in [
        "WEFTON_AGENT",
        "WEFTON_AGENT_ID",
        "WEFTON_PRINCIPAL",
        "WEFTON_PROJECT",
        "WEFTON_PROJECT_ID",
    ] {
        cmd.env_remove(name);
    }
    let open = cmd.output().unwrap();
    assert!(open.status.success(), "project open: {}", transcript(&open));
    let report: Value = serde_json::from_slice(&open.stdout).unwrap();
    report["id"].as_str().unwrap().to_owned()
}

mod history;
#[cfg(target_os = "linux")]
mod private_clone;
mod seed;
use history::HistoryStream;

fn init_repo(repo: &Path) -> String {
    use std::io::Write;
    git_in(repo, &["init", "--initial-branch=main"]);
    // Keep git init's platform settings and install the fixture settings in
    // one write instead of launching a config process for each key.
    fs::OpenOptions::new()
        .append(true)
        .open(repo.join(".git/config"))
        .unwrap()
        .write_all(b"\n[user]\nname = fixture\nemail = fixture@example.invalid\n[commit]\ngpgsign = false\n[core]\nlogAllRefUpdates = true\nautocrlf = false\n")
        .unwrap();
    git_in(repo, &["commit", "--allow-empty", "--message", "base"]);
    git_in(repo, &["rev-parse", "HEAD"])
}

impl Fixture {
    #[cfg(target_os = "linux")]
    fn new() -> Self {
        Self::with_repo(init_repo)
    }

    #[cfg(target_os = "linux")]
    fn with_repo(initialize: impl FnOnce(&Path) -> String) -> Self {
        Self::with_repo_at("repo", initialize)
    }

    /// `relative` is the repository's folder below the fixture's root.
    #[cfg(target_os = "linux")]
    fn with_repo_at(relative: &str, initialize: impl FnOnce(&Path) -> String) -> Self {
        let dir = tempfile::Builder::new()
            .prefix("wf13 測試 ")
            .tempdir()
            .unwrap();
        #[cfg(unix)]
        let root = dir.path().canonicalize().unwrap();
        #[cfg(windows)]
        let root = dir.path().to_path_buf();
        let data = root.join("data");
        let repo = root.join(relative);
        fs::create_dir_all(data.join("locks")).unwrap();
        fs::create_dir_all(data.join("budget")).unwrap();
        fs::create_dir_all(&repo).unwrap();
        #[cfg(unix)]
        sandbox_init(&data, &repo, &root);
        let roots = data.join("sandbox/approved-roots.json");
        fs::create_dir_all(data.join("sandbox")).unwrap();
        fs::write(
            &roots,
            serde_json::json!({"write": [root.to_str().unwrap()]}).to_string(),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&roots, fs::Permissions::from_mode(0o600)).unwrap();
        }
        fs::write(data.join("sandbox/git-metadata.json"), br#"{"git":false}"#).unwrap();

        let base = initialize(&repo);

        let project_id = open_project(&data, &repo);
        quiet_runner(&data, &project_id);
        git_in(&repo, &["switch", "--detach", &base]);
        Self::assemble(dir, data, repo, base, project_id)
    }

    fn assemble(
        dir: tempfile::TempDir,
        data: PathBuf,
        repo: PathBuf,
        base: String,
        project_id: String,
    ) -> Self {
        let project = store(&data.join("projects").join(&project_id));
        for (id, role) in [(LEADER, "leader"), (WORKER, "worker")] {
            insert(
                &project,
                "agents",
                id,
                json!({
                    "projectId": project_id, "role": role, "status": "IDLE", "name": role,
                    "runtimePluginId": "openai.codex", "modelId": "gpt-5.6-terra",
                    "effort": "high", "createdAt": "2025-01-01T00:00:00.000Z",
                    "modelSelection": {"model":"explicit","effort":"explicit"},
                    "worktree": repo
                }),
            );
        }
        insert(
            &project,
            "leases",
            &project_id,
            json!({
                "leaderId": LEADER, "epoch": 1, "expiresAt": "2099-01-01T00:00:00.000Z"
            }),
        );
        Self {
            _dir: dir,
            data,
            repo,
            project_id,
            project,
            base,
        }
    }

    fn git(&self, args: &[&str]) -> String {
        git_in(&self.repo, args)
    }

    fn git_in(&self, dir: &Path, args: &[&str]) -> String {
        git_in(dir, args)
    }

    fn git_may_fail(&self, args: &[&str]) -> Output {
        git_in_may_fail(&self.repo, args)
    }

    fn commit(&self, label: &str) -> String {
        self.git(&["add", "--all"]);
        self.git(&["commit", "--allow-empty", "--message", label]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn tip(&self, start: &str, branch: &str, label: &str) -> String {
        self.git(&["switch", "--detach", start]);
        let commit = self.commit(label);
        self.git(&["update-ref", branch, &commit]);
        commit
    }

    fn approve(&self, task: &str, oid: Option<&str>) {
        let reviews = oid.map_or_else(
            || json!([]),
            |oid| {
                json!([{"id":"review-fixture", "verdict":"PASS", "reportRevision":1,
                "reviewerAgentId":LEADER, "reviewedOid":oid}])
            },
        );
        if self.project.get("tasks", task).unwrap().is_some() {
            self.project
                .update("tasks", task, None, &mut |row| {
                    row.fields.extend(fields(json!({"reviews": reviews})));
                    Ok(Some(row.clone()))
                })
                .unwrap();
        } else {
            let mut row = json!({
                "projectId": self.project_id, "state": "REPORTED", "reportRevision": 1,
                "assignee": WORKER, "reviews": reviews
            });
            // As every way of assigning does: a seat's task names its start.
            let seat = self.project.get("agents", WORKER).unwrap().unwrap();
            if seat.fields.contains_key("base") {
                row["assignedBase"] = json!(self.base);
            }
            insert(&self.project, "tasks", task, row);
        }
        receipt::seed(self, task, oid);
    }

    fn command(&self, operation: &str, args: &[&str], actor: &str) -> Command {
        let project = self.project_id.clone();
        self.command_for(operation, args, actor, &project)
    }

    fn command_for(&self, operation: &str, args: &[&str], actor: &str, project: &str) -> Command {
        let mut cmd = Self::installed();
        cmd.args(["review", operation, "--project", project, "--actor", actor])
            .args(args)
            .arg("--data-dir")
            .arg(&self.data);
        cmd
    }

    fn installed() -> Command {
        let mut cmd = crate::harness::ext::wefton_command();
        for name in [
            "WEFTON_ACTOR",
            "WEFTON_AGENT",
            "WEFTON_AGENT_ID",
            "WEFTON_PRINCIPAL",
            "WEFTON_PROJECT",
            "WEFTON_PROJECT_ID",
        ] {
            cmd.env_remove(name);
        }
        cmd
    }

    fn promote(&self, task: &str, branch: &str, old: &str, actor: &str) -> Command {
        let version = self
            .project
            .get("integration-batches", branch.rsplit('/').next().unwrap())
            .unwrap()
            .map_or(0, |r| r.version);

        self.command(
            "promote",
            &[
                "--task",
                task,
                "--integration-ref",
                branch,
                "--version",
                &version.to_string(),
                "--expect-main",
                old,
            ],
            actor,
        )
    }

    fn refs(&self) -> String {
        self.git(&["for-each-ref", "--format=%(refname) %(objectname)"])
    }

    fn main_is(&self, oid: &str) {
        assert_eq!(self.git(&["rev-parse", MAIN]), oid);
        assert_eq!(self.git(&["cat-file", "-t", oid]), "commit");
    }
}

const HUMAN: &str = "human:operator";

#[test]
fn n1_promote_reviewed_tip_once() {
    let f = Fixture::seeded(None);
    let tip = f.tip(&f.base, INTEGRATION, "approved");
    f.approve(TASK, Some(&tip));
    let out = f
        .promote(TASK, INTEGRATION, &f.base, &format!("agent:{LEADER}"))
        .env("WEFTON_AGENT_ID", LEADER)
        .output()
        .unwrap();
    expect(
        &out,
        true,
        "promote_succeeded",
        "Promoted main",
        "已推進主分支",
    );
    assert!(transcript(&out).contains(&f.base) && transcript(&out).contains(&tip));
    #[cfg(target_os = "linux")]
    assert!(
        transcript(&out).contains(&format!("reviewed by {LEADER}")),
        "{}",
        transcript(&out)
    );
    f.main_is(&tip);
    assert_eq!(
        f.git(&["reflog", "show", "--format=%H", MAIN]),
        format!("{tip}\n{}", f.base)
    );
    assert_eq!(f.git(&["rev-parse", INTEGRATION]), tip);
    #[cfg(target_os = "linux")]
    {
        let current = f.data.join("index").join(&f.project_id).join("CURRENT");
        let ptr: Value = serde_json::from_str(&fs::read_to_string(&current).unwrap()).unwrap();
        assert_eq!(
            ptr.get("commit").and_then(Value::as_str),
            Some(tip.as_str()),
            "review promote must refresh the base code index CURRENT pointer"
        );
    }
}

/// The integrator's reads and writes of a repository inside the data folder obey none of
/// its settings.
#[cfg(target_os = "linux")]
#[test]
fn real_iso_gittrust_promote_runs_nothing_named_by_a_repository_in_the_data_folder() {
    if skip_unmapped_root() {
        return;
    }
    let f = Fixture::with_repo_at("data/worktrees/p/integration", init_repo);
    let tip = f.tip(&f.base, INTEGRATION, "approved");
    f.approve(TASK, Some(&tip));
    let outside = tempfile::tempdir().unwrap();
    let marker = outside.path().join("marker");
    let program = outside.path().join("planted.sh");
    fs::write(
        &program,
        format!("#!/bin/sh\necho ran >> '{}'\nexec cat\n", marker.display()),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let program = program.to_str().unwrap();
    let hooks = f.repo.join(".git/hooks");
    fs::create_dir_all(&hooks).unwrap();
    for hook in ["reference-transaction", "post-checkout", "pre-auto-gc"] {
        fs::copy(program, hooks.join(hook)).unwrap();
    }
    let mut config = fs::OpenOptions::new()
        .append(true)
        .open(f.repo.join(".git/config"))
        .unwrap();
    std::io::Write::write_all(
        &mut config,
        format!(
            "[core]\nfsmonitor = {program}\n[filter \"p\"]\nclean = {program}\n\
             smudge = {program}\n[diff]\nexternal = {program}\n"
        )
        .as_bytes(),
    )
    .unwrap();
    fs::write(f.repo.join(".git/info/attributes"), "* filter=p\n").unwrap();
    let out = f
        .promote(TASK, INTEGRATION, &f.base, HUMAN)
        .output()
        .unwrap();
    assert!(
        !marker.exists(),
        "a program named by the repository ran on the host: {}",
        transcript(&out)
    );
    assert!(out.status.success(), "{}", transcript(&out));
}

/// What an agent with write access could leave in a repository of the person's own.
/// Host git confines every repository, so no record of the access is needed. The
/// marker is outside everything the confinement shows, so it appears only when
/// a program ran on the host.
#[cfg(target_os = "linux")]
fn plant_as_an_agent(repo: &Path, outside: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let marker = outside.join("marker");
    let program = outside.join("planted.sh");
    fs::write(
        &program,
        format!("#!/bin/sh\necho ran >> '{}'\nexec cat\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let program = program.to_str().unwrap();
    let mut config = fs::OpenOptions::new()
        .append(true)
        .open(repo.join(".git/config"))
        .unwrap();
    std::io::Write::write_all(
        &mut config,
        format!(
            "[core]\nfsmonitor = {program}\n[filter \"p\"]\nclean = {program}\n\
             smudge = {program}\n"
        )
        .as_bytes(),
    )
    .unwrap();
    fs::create_dir_all(repo.join(".git/info")).unwrap();
    fs::write(repo.join(".git/info/attributes"), "* filter=p\n").unwrap();
    marker
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_gittrust_promote_runs_nothing_an_agent_left_in_the_persons_repository() {
    if skip_unmapped_root() {
        return;
    }
    let f = Fixture::new();
    fs::write(f.repo.join("member.txt"), "approved").unwrap();
    let tip = f.tip(&f.base, INTEGRATION, "approved");
    f.git(&["switch", "main"]);
    f.approve(TASK, Some(&tip));
    let outside = tempfile::tempdir().unwrap();
    let marker = plant_as_an_agent(&f.repo, outside.path());
    let mut promote = f.promote(TASK, INTEGRATION, &f.base, HUMAN);
    // The record of the agent's access was written in this process's home:
    // the program has to look in the same one.
    for name in ["HOME", "XDG_STATE_HOME"] {
        if let Some(value) = std::env::var_os(name) {
            promote.env(name, value);
        }
    }
    let out = promote.output().unwrap();
    let text = transcript(&out);
    assert!(!marker.exists(), "ran on the host: {text}");
    assert!(
        !out.status.success(),
        "promote must refuse planted filter: {text}"
    );
    assert!(
        text.contains("git_driver_refused")
            && text.contains("filter.p.smudge")
            && text.contains("member.txt"),
        "refusal must name reason, filter, and path: {text}"
    );
    assert!(
        !f.repo.join("member.txt").exists(),
        "nothing merged unfiltered"
    );
}

#[test]
fn n2_mismatch_and_missing_pass() {
    let f = Fixture::seeded(None);
    f.tip(&f.base, INTEGRATION, "unapproved");
    for reviewed in [Some(f.base.as_str()), None] {
        f.approve(TASK, reviewed);
        let refs = f.refs();
        let out = f
            .promote(TASK, INTEGRATION, &f.base, HUMAN)
            .output()
            .unwrap();
        expect(
            &out,
            false,
            "promote_review_mismatch",
            "Review does not match",
            "審查與整合提交不符",
        );
        f.main_is(&f.base);
        assert_eq!(f.refs(), refs);
    }
}

#[test]
fn promotion_requires_exact_direct_refs() {
    let f = Fixture::seeded(None);
    let proposal = f.proposal(&f.base, SECOND, "approved");
    f.approve(TASK, Some(&proposal));
    f.git(&["symbolic-ref", INTEGRATION, SECOND]);
    f.git(&["update-ref", "refs/heads/topic/child", &proposal]);
    for branch in [INTEGRATION, "refs/heads/topic", "refs/heads/topic/*"] {
        let before = f.refs();
        let out = f.promote(TASK, branch, &f.base, HUMAN).output().unwrap();
        expect(
            &out,
            false,
            "promote_review_mismatch",
            "Review does not match",
            "審查與整合提交不符",
        );
        assert_eq!(f.refs(), before);
    }
    f.git(&["symbolic-ref", MAIN, "refs/heads/base"]);
    f.git(&["update-ref", "refs/heads/base", &f.base]);
    let before = f.refs();
    let out = f.promote(TASK, SECOND, &f.base, HUMAN).output().unwrap();
    // Every promote goes through the batch path, which identifies the batch
    // before checking main: an unknown integration ref mismatches. The
    // main-moved refusal itself is covered by n3_main_already_moved.
    expect(
        &out,
        false,
        "promote_review_mismatch",
        "Review does not match",
        "審查與整合提交不符",
    );
    assert_eq!(f.refs(), before);
    assert_eq!(f.git(&["symbolic-ref", MAIN]), "refs/heads/base");
}

#[test]
fn n3_main_already_moved() {
    let f = Fixture::seeded(None);
    let other = f.tip(&f.base, MAIN, "intervening");
    let tip = f.tip(&other, INTEGRATION, "approved");
    f.approve(TASK, Some(&tip));
    let refs = f.refs();
    let out = f
        .promote(TASK, INTEGRATION, &f.base, HUMAN)
        .output()
        .unwrap();
    expect(
        &out,
        false,
        "promote_main_moved",
        "Main changed",
        "主分支已變動",
    );
    f.main_is(&other);
    assert_eq!(f.refs(), refs);
}

#[test]
fn n4_concurrent_cas_on_twenty_repositories() {
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                let mut seed = seed::Seed::new();
                for _ in 0..10 {
                    let f = seed.fixture();
                    let one = f.proposal(&f.base, INTEGRATION, "first");
                    let two = f.proposal(&f.base, SECOND, "second");
                    f.approve(TASK, Some(&one));
                    f.approve(TASK_TWO, Some(&two));
                    let winner = f.race(&f.base, &one, &two);
                    let mut observer = HistoryStream::observer(&f.repo);
                    observer.check_tips(&f.repo, &winner, &one, Some(&two), Some(&f.base));
                    observer.finish();
                }
                seed.check(10);
            });
        }
    });
}

#[test]
fn n5_locked_ref_fails_closed() {
    let f = Fixture::seeded(None);
    let tip = f.tip(&f.base, INTEGRATION, "approved");
    f.approve(TASK, Some(&tip));
    let refs = f.refs();
    let lock = f.repo.join(".git/refs/heads/main.lock");
    fs::write(&lock, "").unwrap();
    let out = f
        .promote(TASK, INTEGRATION, &f.base, HUMAN)
        .output()
        .unwrap();
    expect(
        &out,
        false,
        "promote_main_moved",
        "Main changed",
        "主分支已變動",
    );
    f.main_is(&f.base);
    assert_eq!(f.refs(), refs);
    assert!(lock.is_file());
    fs::remove_file(lock).unwrap();
    f.git(&["fsck", "--full"]);
}

#[test]
fn n6_refuses_non_ff_worker_and_non_ff_checked_out_main() {
    let f = Fixture::seeded(None);
    let base = f.base.clone();
    let tip = f.tip(&base, INTEGRATION, "approved");
    let main = f.tip(&base, MAIN, "other");
    f.approve(TASK, Some(&tip));
    let refs = f.refs();
    let out = f.promote(TASK, INTEGRATION, &main, HUMAN).output().unwrap();
    expect(
        &out,
        false,
        "promote_not_fast_forward",
        "not a fast-forward",
        "無法快轉",
    );
    let out = f
        .promote(TASK, INTEGRATION, &main, "model:atlas")
        .output()
        .unwrap();
    expect(
        &out,
        false,
        "promote_actor_forbidden",
        "Only an owner",
        "只有使用者",
    );
    let worker = format!("agent:{WORKER}");
    let out = f
        .promote(TASK, INTEGRATION, &main, &worker)
        .output()
        .unwrap();
    expect(
        &out,
        false,
        "promote_actor_forbidden",
        "Only an owner",
        "只有使用者",
    );
    let out = f
        .promote(TASK, INTEGRATION, &main, HUMAN)
        .env("WEFTON_AGENT_ID", WORKER)
        .output()
        .unwrap();
    // A bound agent naming the user is stopped before the promotion check.
    expect(
        &out,
        false,
        "identity_actor_forbidden",
        "cannot act as anyone else",
        "不能以他人身分執行",
    );
    f.git(&["switch", "main"]);
    let out = f.promote(TASK, INTEGRATION, &main, HUMAN).output().unwrap();
    expect(
        &out,
        false,
        "promote_not_fast_forward",
        "not a fast-forward",
        "無法快轉",
    );
    f.main_is(&main);
    assert_eq!(f.refs(), refs);
    assert!(f.git(&["status", "--porcelain"]).is_empty());
}

#[test]
fn n7_promote_waits_out_a_held_project_lock() {
    // A promotion that finds the project lock held waits for the holder
    // longer than the ordinary store wait (10 seconds) and then decides on
    // the merits, instead of failing on the wait. The promotion's lock probe
    // reports when it asks for the lock and how long it then waited, so the
    // hold starts only once the promotion is really waiting.
    const HOLD: Duration = Duration::from_secs(12);
    const ORDINARY_WAIT: Duration = Duration::from_secs(10);
    let f = Fixture::seeded(None);
    let tip = f.tip(&f.base, INTEGRATION, "approved");
    f.approve(TASK, Some(&tip));
    let probe = tempfile::tempdir().unwrap();
    let held =
        wefton_state_ports::store::project_lock::ProjectLock::acquire(&f.project, &f.project_id)
            .unwrap();
    let mut child = f
        .promote(TASK, INTEGRATION, &f.base, HUMAN)
        .env("WEFTON_TEST_PROMOTE_LOCK_PROBE", probe.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let ready = std::time::Instant::now() + Duration::from_secs(120);
    while !probe.path().join("waiting").exists() {
        if std::time::Instant::now() >= ready || child.try_wait().unwrap().is_some() {
            let _ = child.kill();
            let out = child.wait_with_output().unwrap();
            panic!(
                "the promotion never asked for the project lock: {}",
                transcript(&out)
            );
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(HOLD);
    if child.try_wait().unwrap().is_some() {
        let out = child.wait_with_output().unwrap();
        panic!(
            "the promotion must still be waiting when the hold ends: {}",
            transcript(&out)
        );
    }
    held.release().unwrap();
    let out = child.wait_with_output().unwrap();
    expect(
        &out,
        true,
        "promote_succeeded",
        "Promoted main",
        "已推進主分支",
    );
    let waited = fs::read_to_string(probe.path().join("acquired"))
        .expect("the promotion reports its own lock wait");
    let waited = Duration::from_millis(waited.trim().parse().unwrap());
    eprintln!("the promotion waited {waited:?} for the held project lock");
    assert!(
        waited > ORDINARY_WAIT && waited >= HOLD - Duration::from_millis(500),
        "the promotion itself waited {waited:?} for the held lock"
    );
    f.main_is(&tip);
}

/// The promote of real wefton with a project whose git
/// settings run their own program via `.gitattributes` brought by the
/// worker branch (plus an earlier plain file `00_plain.txt`): git stops
/// itself without running the driver, wefton rolls back any partial plain
/// write, reports the driver, path and exact git command, holds in status,
/// and the second try after the person's own merge completes cleanly.
#[cfg(target_os = "linux")]
#[test]
fn real_iso_hostgitb_r4_promote_refuses_driver_then_retries() {
    let mut f = Fixture::seeded(None);
    // Seed an earlier plain file on `main` that `merge --ff-only` updates
    // before hitting the filtered file `z`.
    f.git(&["switch", "main"]);
    fs::write(f.repo.join("00_plain.txt"), "base\n").unwrap();
    f.git(&["add", "00_plain.txt"]);
    f.git(&["commit", "-qm", "plain base"]);
    let base = f.git(&["rev-parse", "HEAD"]);
    f.base = base.clone();
    // The worker's branch modifies `00_plain.txt`, adds `.gitattributes`
    // naming `filter=x` on `z`, and carries a driver script (which marks
    // when run — we assert the marker stays absent during promote!).
    let marker = f.data.join("DRIVER_RAN_DURING_PROMOTE");
    fs::write(f.repo.join("00_plain.txt"), "worker-plain\n").unwrap();
    fs::write(f.repo.join(".gitattributes"), "z filter=x\n").unwrap();
    fs::write(f.repo.join("z"), "worker\n").unwrap();
    fs::create_dir_all(f.repo.join("tools")).unwrap();
    fs::write(
        f.repo.join("tools/x.sh"),
        format!("#!/bin/sh\ntouch '{}'\ncat\n", marker.display()),
    )
    .unwrap();
    let tip = f.tip(&base, INTEGRATION, "approved");
    f.approve(TASK, Some(&tip));
    f.git(&["switch", "main"]);
    assert!(f.git(&["status", "--porcelain"]).is_empty());
    f.git(&["config", "filter.x.smudge", "sh tools/x.sh"]);
    let out = f.promote(TASK, INTEGRATION, &base, HUMAN).output().unwrap();
    expect(
        &out,
        false,
        "git_driver_refused",
        "This project's git settings run its own program",
        "此專案的 git 設定",
    );
    let message = transcript(&out);
    assert!(message.contains("filter.x"), "{message}");
    assert!(message.contains("(path: z)"), "{message}");
    assert!(message.contains("merge"), "{message}");
    assert!(!marker.exists(), "driver must not run during promote");
    // Nothing half done: main, HEAD, worktree, branch, and task unchanged.
    f.main_is(&base);
    assert_eq!(f.git(&["rev-parse", INTEGRATION]), tip);
    assert_eq!(
        fs::read_to_string(f.repo.join("00_plain.txt")).unwrap(),
        "base\n",
        "partial plain file write rolled back"
    );
    assert!(
        !f.repo.join(".gitattributes").exists(),
        "partial .gitattributes write rolled back"
    );
    assert!(!f.repo.join("z").exists(), "filtered file not written");
    assert!(
        f.project.get("tasks", TASK).unwrap().is_some(),
        "task not lost"
    );
    assert_eq!(f.git(&["symbolic-ref", "HEAD"]), MAIN);
    // The person sees the hold in status like every other wait.
    let batch = f
        .project
        .get("integration-batches", "first")
        .unwrap()
        .expect("batch kept");
    assert!(
        matches!(batch.fields.get("state"), Some(JsonValue::String(state)) if state == "held"),
        "batch held: {:?}",
        batch.fields.get("state")
    );
    let mut status = Fixture::installed();
    status
        .args([
            "review",
            "integrate",
            "--project",
            &f.project_id,
            "--actor",
            HUMAN,
            "--json",
            "--data-dir",
        ])
        .arg(&f.data)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = status.spawn().unwrap();
    std::io::Write::write_all(
        child.stdin.as_mut().unwrap(),
        br#"{"v":1,"op":"status","batch":"first"}"#,
    )
    .unwrap();
    let body = transcript(&child.wait_with_output().unwrap());
    assert!(body.contains("promote_git_driver_refused"), "{body}");
    assert!(body.contains("filter.x"), "{body}");
    // The person does the refused step themselves: merge the worker branch.
    f.git(&["merge", "--ff-only", INTEGRATION]);
    f.main_is(&tip);
    // The second try goes on and the promotion completes.
    let out = f.promote(TASK, INTEGRATION, &base, HUMAN).output().unwrap();
    expect(
        &out,
        true,
        "promote_succeeded",
        "Promoted main",
        "已推進主分支",
    );
    f.main_is(&tip);
}

// Preserve the acceptance selectors, including the sandbox subprocess.
include!("sr_wf13_promote_bisect_acceptance/checked_out.rs");
include!("sr_wf13_promote_bisect_acceptance/invariants.rs");
include!("sr_wf13_promote_bisect_acceptance/bisect.rs");
