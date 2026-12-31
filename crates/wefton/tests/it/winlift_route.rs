use std::path::{Path, PathBuf};
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::StorePort;
use wefton_storage::st_store::{FileStoreOptions, open_file_store};
use wefton_testkit::snapshot_tempdir::{SnapshotTempDir, snapshot_tempdir};

pub(super) const ACTOR: &str = "human:winlift-owner";
const PROJECT_NAME: &str = "smoke";
const AGENT_NAME: &str = "worker";
pub(super) const MODEL: &str = "fixture-model";
pub(super) const RUNTIME: &str = "openai.codex";

fn words(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn find_binary() -> PathBuf {
    if let Some(path) = std::env::var_os("WEFTON_UNDER_TEST") {
        let path = PathBuf::from(path);
        assert!(
            path.is_file(),
            "WEFTON_UNDER_TEST is not a file: {}",
            path.display()
        );
        return path;
    }
    let exe = std::env::current_exe().expect("current test executable");
    let dir = exe.parent().expect("test executable dir").to_path_buf();
    let names: Vec<String> = if cfg!(windows) {
        vec!["wefton.exe".into()]
    } else {
        vec!["wefton".into()]
    };
    let mut candidates = Vec::new();
    for name in &names {
        candidates.push(dir.join(name));
        if let Some(parent) = dir.parent() {
            candidates.push(parent.join(name));
        }
    }
    for candidate in &candidates {
        if candidate.is_file() {
            return candidate.clone();
        }
    }
    panic!(
        "wefton binary not found; set WEFTON_UNDER_TEST. looked in: {}",
        candidates
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );
}

pub(super) struct ChildResult {
    pub(crate) status: i32,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

/// A wefton child of the data root its argv names with `--data-dir`, with
/// that data root's fixture trust set explicitly (never inherited from this
/// process, whose other fixtures come and go; see `win_verified_endpoints`).
/// The Windows traced runner builds the same environment itself.
#[cfg(not(windows))]
fn child_command(binary: &Path, args: &[String]) -> std::process::Command {
    let mut command = wefton_testkit::command_from(binary);
    super::win_verified_endpoints::apply_fixture_trust(
        &mut command,
        super::win_verified_endpoints::data_dir_arg(args),
    );
    command.args(args);
    command
}

#[cfg(not(windows))]
fn run_child(binary: &Path, args: &[String]) -> ChildResult {
    let output = child_command(binary, args)
        .output()
        .expect("spawn wefton binary");
    ChildResult {
        status: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

#[cfg(windows)]
fn run_child(binary: &Path, args: &[String]) -> ChildResult {
    super::winlift_job_trace::run_allowed(binary, args)
}

#[cfg(windows)]
fn run_refused(binary: &Path, args: &[String]) -> ChildResult {
    super::winlift_job_trace::run_refused(binary, args)
}

fn run_setup(binary: &Path, args: Vec<String>) -> ChildResult {
    #[cfg(windows)]
    {
        super::winlift_job_trace::run_setup(binary, &args)
    }
    #[cfg(not(windows))]
    {
        run_child(binary, &args)
    }
}

#[cfg(not(windows))]
fn run_refused(_binary: &Path, _args: &[String]) -> ChildResult {
    unreachable!("binary refusals run only on Windows; Linux proves them in-process")
}

fn reason_str(value: Option<&wefton_foundation::core_error::JsonValue>) -> Option<&str> {
    match value {
        Some(wefton_foundation::core_error::JsonValue::String(text)) => Some(text.as_str()),
        _ => None,
    }
}

fn run(binary: &Path, args: Vec<String>) -> ChildResult {
    run_child(binary, &args)
}

// Only the M15 force-switch comparison calls this, so it lives
// under the same gate; a plain build would flag it as never used.
#[cfg(all(not(windows), feature = "test-runtime"))]
fn run_env(binary: &Path, args: Vec<String>, env: &[(&str, &str)]) -> ChildResult {
    let output = child_command(binary, &args)
        .envs(env.iter().copied())
        .output()
        .expect("spawn wefton binary");
    ChildResult {
        status: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn last_json_line(test: &str, result: &ChildResult) -> serde_json::Value {
    assert_eq!(
        result.status, 0,
        "{test}: exit {} stdout={} stderr={}",
        result.status, result.stdout, result.stderr
    );
    serde_json::from_str(result.stdout.trim())
        .unwrap_or_else(|_| panic!("{test}: not JSON: {}", result.stdout))
}

fn git(dir: &Path, args: &[&str]) {
    let status = wefton_testkit::git::command()
        .args(args)
        .current_dir(dir)
        .status()
        .expect("spawn git");
    assert!(status.success(), "git {args:?} in {}", dir.display());
}

fn make_repo(root: &Path, name: &str) -> PathBuf {
    let repo = root.join(name);
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "user.name", "Winlift Fixture"]);
    git(&repo, &["config", "user.email", "winlift@example.test"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    std::fs::write(repo.join("fixture.txt"), "fixture\n").unwrap();
    git(&repo, &["add", "fixture.txt"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=Winlift Fixture",
            "-c",
            "user.email=winlift@example.test",
            "commit",
            "-qm",
            "fixture",
        ],
    );
    repo
}

fn write_windows_sandbox(data_dir: &Path) {
    std::fs::write(
        data_dir.join("sandbox.json"),
        r#"{"kind":"container","runtime":"windows-mxc","backend":"windows-mxc","network":"full"}"#,
    )
    .unwrap();
}

fn git_text(dir: &Path, args: &[&str]) -> String {
    let output = wefton_testkit::git::command()
        .args(args)
        .current_dir(dir)
        .output()
        .expect("spawn git");
    assert!(output.status.success(), "git {args:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn write_scratch_records(data_dir: &Path, repo: &Path, network_full: bool) {
    if cfg!(windows) {
        assert!(network_full);
        write_windows_sandbox(data_dir);
        return;
    }
    std::fs::write(
            data_dir.join("sandbox.json"),
            r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
        )
        .unwrap();
    std::fs::create_dir_all(data_dir.join("sandbox")).unwrap();
    std::fs::write(
        data_dir.join("sandbox/authority.json"),
        r#"{"backend":"bwrap","binary":"/usr/bin/bwrap"}"#,
    )
    .unwrap();
    let trim = |text: String| text.trim_end_matches(['\r', '\n']).to_string();
    let toplevel = trim(git_text(repo, &["rev-parse", "--show-toplevel"]));
    let common = trim(git_text(
        repo,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    ));
    let head = trim(git_text(repo, &["rev-parse", "HEAD"]));
    let branch = trim(git_text(repo, &["rev-parse", "--abbrev-ref", "HEAD"]));
    let toplevel_canon = std::fs::canonicalize(&toplevel).unwrap();
    let common_canon = std::fs::canonicalize(&common).unwrap();
    let toplevel_text = toplevel_canon.to_string_lossy().to_string();
    let common_text = common_canon.to_string_lossy().to_string();
    let repo_parent = toplevel_canon
        .parent()
        .unwrap()
        .to_string_lossy()
        .to_string();
    let identity =
        wefton_isolation::iso_init::git_identity(&toplevel_text, &common_text, &head, &branch);
    std::fs::write(
        data_dir.join("sandbox/git-metadata.json"),
        serde_json::json!({
            "git": true,
            "toplevel": toplevel_text,
            "common_dir": common_text,
            "head": head,
            "branch": branch,
            "identity_sha256": identity,
        })
        .to_string(),
    )
    .unwrap();
    let data_canon = std::fs::canonicalize(data_dir).unwrap();
    std::fs::write(
        data_dir.join("sandbox/approved-roots.json"),
        serde_json::json!({
            "write": [repo_parent, data_canon.to_string_lossy()]
        })
        .to_string(),
    )
    .unwrap();
}

fn write_runtime_registry(data_dir: &Path) {
    // The default path: every fixture admits a vendor-verified release (a
    // real registry signature, so a Windows Full launch resolves with the
    // reviewed policy's relay hosts). The floor's signed rows carry no
    // egress_hosts, so a floor digest alone still refuses with
    // signed_endpoints_missing on Windows. Tests that must see the refusal
    // (or the empty ready inventory) opt out with
    // `Fixture::new_without_verified_endpoints` instead of skipping this.
    super::win_verified_endpoints::seed_verified_codex(data_dir);
}

fn seed_effect_authorization(data_dir: &Path) {
    if cfg!(windows) {
        return;
    }
    let db = data_dir.join("wefton.db");
    assert!(db.is_file(), "state database missing: {}", db.display());
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute(
            "INSERT OR IGNORE INTO records(collection,id,version,body) VALUES('effect-authorization','current',1,'{\"authorizationRevision\":1,\"roleGrants\":{}}')",
            rusqlite::params![],
        )
        .expect("seed effect-authorization");
}

fn seed_model_policy(data_dir: &Path) {
    let db = data_dir.join("wefton.db");
    assert!(db.is_file(), "state database missing: {}", db.display());
    let body = serde_json::json!({
        "catalog": [
            {"cli": RUNTIME, "model": MODEL, "efforts": ["high"], "cliId": "fixture/1"}
        ],
        "assignments": {
            RUNTIME: {"worker": {"model": MODEL, "effort": "high"}}
        },
        "revision": 1
    });
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute(
        "INSERT INTO records(collection,id,version,body) VALUES('model-policy','policy',1,?1)",
        rusqlite::params![body.to_string()],
    )
    .expect("seed model-policy");
}

pub(super) fn db_count(data_dir: &Path, collection: &str) -> i64 {
    let mut dbs = vec![data_dir.join("wefton.db")];
    if let Ok(projects) = std::fs::read_dir(data_dir.join("projects")) {
        for entry in projects.flatten() {
            let db = entry.path().join("wefton.db");
            if db.is_file() {
                dbs.push(db);
            }
        }
    }
    let mut total = 0;
    for db in dbs {
        if !db.is_file() {
            continue;
        }
        let conn = rusqlite::Connection::open(&db).unwrap();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM records WHERE collection=?1",
                rusqlite::params![collection],
                |row| row.get(0),
            )
            .unwrap_or(0);
        total += count;
    }
    total
}

fn db_project_policy(data_dir: &Path, project_id: &str) -> serde_json::Value {
    let db = data_dir.join("wefton.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    let body: String = conn
        .query_row(
            "SELECT body FROM records WHERE collection='projects' AND id=?1",
            rusqlite::params![project_id],
            |row| row.get(0),
        )
        .expect("project record present");
    let value: serde_json::Value = serde_json::from_str(&body).unwrap();
    value
        .get("policy")
        .cloned()
        .unwrap_or(serde_json::Value::Null)
}

/// Opt a fixture project out of the background runner: `agent spawn`
/// and `agent ask` queue work, which would otherwise start a detached
/// runner that outlives the test's temp dir and recreates the database
/// after cleanup. Merges into the policy `project open` wrote.
fn quiet_runner(data_dir: &Path, project_id: &str) {
    let store = open_file_store(FileStoreOptions {
        dir: data_dir.to_path_buf(),
        lock_timeout: std::time::Duration::from_secs(10),
        max_cache_bytes: 0,
    });
    store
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

fn status_report(binary: &Path, data_dir: &Path) -> serde_json::Value {
    let result = run(
        binary,
        words(&[
            "status",
            "--json",
            "--data-dir",
            &data_dir.to_string_lossy(),
        ]),
    );
    last_json_line("status", &result)
}

fn golden_status(value: &serde_json::Value) -> serde_json::Value {
    let mut retention: Vec<serde_json::Value> = Vec::new();
    if let Some(map) = value.get("retention").and_then(|r| r.as_object()) {
        for entry in map.values() {
            retention.push(entry.clone());
        }
    }
    retention.sort_by(|a, b| {
        serde_json::to_string(a)
            .unwrap()
            .cmp(&serde_json::to_string(b).unwrap())
    });
    let mut out = serde_json::json!({
        "projects": value["projects"],
        "plugins": value["plugins"],
        "activeWorktrees": value["activeWorktrees"],
        "retention": retention,
    });
    if let Some(storage) = value.get("storage") {
        let names: Vec<&str> = storage
            .get("stores")
            .and_then(|s| s.as_array())
            .map(|stores| {
                stores
                    .iter()
                    .filter_map(|s| s.get("name").and_then(|n| n.as_str()))
                    .collect()
            })
            .unwrap_or_default();
        out["storageStores"] =
            serde_json::Value::Array(names.into_iter().map(|n| n.into()).collect());
    }
    out
}

fn emit_golden(name: &str, value: &serde_json::Value) {
    println!(
        "WINLIFT_GOLDEN {name} {}",
        serde_json::to_string(value).unwrap()
    );
}

pub(super) struct Fixture {
    _root: SnapshotTempDir,
    pub(super) binary: PathBuf,
    pub(super) data_dir: PathBuf,
    pub(super) repo: PathBuf,
}

impl Fixture {
    /// Every fixture carries verified endpoints by default: a READY runtime
    /// plus a vendor-verified admission, so a Windows Full launch resolves
    /// relay hosts. A launch test can no longer forget the seed; tests that
    /// must see the refusal use [`Self::new_without_verified_endpoints`].
    pub(super) fn new(sandbox: bool) -> Self {
        Self::build(sandbox, true)
    }

    /// A fixture with no admitted runtime: Windows Full launches refuse with
    /// `verified_endpoints_missing`, and the ready inventory is empty. Only
    /// for tests that pin that refusal (or the empty inventory, like the
    /// setup probe in `full_status`).
    pub(super) fn new_without_verified_endpoints(sandbox: bool) -> Self {
        Self::build(sandbox, false)
    }

    fn build(sandbox: bool, verified_endpoints: bool) -> Self {
        let root = snapshot_tempdir();
        let data_dir = root.path().join("scratch");
        std::fs::create_dir_all(&data_dir).unwrap();
        let repo = std::fs::canonicalize(make_repo(root.path(), "repo")).unwrap();
        if sandbox {
            write_scratch_records(&data_dir, &repo, true);
        }
        let this = Self {
            _root: root,
            binary: find_binary(),
            data_dir,
            repo,
        };
        if !cfg!(windows) && sandbox {
            let first = this.try_open(&this.repo.clone());
            if !this.data_dir.join("wefton.db").is_file() {
                panic!(
                    "no database after try-open: exit {} stdout={} stderr={}",
                    first.status, first.stdout, first.stderr
                );
            }
            seed_effect_authorization(&this.data_dir);
        }
        if verified_endpoints {
            write_runtime_registry(&this.data_dir);
        }
        this
    }

    fn try_open(&self, repo: &Path) -> ChildResult {
        run(
            &self.binary,
            words(&[
                "project",
                "open",
                "--repo",
                &repo.to_string_lossy(),
                "--name",
                PROJECT_NAME,
                "--actor",
                ACTOR,
                "--data-dir",
                &self.data_dir.to_string_lossy(),
            ]),
        )
    }

    fn open(&self, repo: &Path) -> serde_json::Value {
        let result = self.try_open(repo);
        last_json_line("project open", &result)
    }

    /// The model-policy choice for spawn tests. The runtime registry is no
    /// longer seeded here: it is the fixture default (see [`Self::new`]), so
    /// an opted-out fixture stays opted out.
    pub(super) fn seed_choice(&self) {
        seed_model_policy(&self.data_dir);
    }

    /// Opt a fixture project out of the background runner, so commands
    /// that queue work never start a detached runner that outlives the
    /// fixture and pollutes later snapshots (see `quiet_runner`).
    pub(super) fn quiet_runner(&self, project_id: &str) {
        quiet_runner(&self.data_dir, project_id);
    }

    fn seed_leader(&self, project: &str) {
        let result = run(
            &self.binary,
            words(&[
                "agent",
                "spawn",
                "--project",
                project,
                "--role",
                "leader",
                "--runtime",
                RUNTIME,
                "--model",
                MODEL,
                "--effort",
                "high",
                "--name",
                "leader",
                "--task-title",
                "lead",
                "--task-text",
                "lead",
                "--actor",
                ACTOR,
                "--data-dir",
                &self.data_dir.to_string_lossy(),
            ]),
        );
        last_json_line("leader spawn", &result);
    }

    fn spawn(&self, project: &str) -> serde_json::Value {
        let result = run(
            &self.binary,
            words(&[
                "agent",
                "spawn",
                "--project",
                project,
                "--role",
                "worker",
                "--runtime",
                RUNTIME,
                "--model",
                MODEL,
                "--effort",
                "high",
                "--name",
                AGENT_NAME,
                "--task-title",
                "smoke",
                "--task-text",
                "fixture",
                "--actor",
                ACTOR,
                "--data-dir",
                &self.data_dir.to_string_lossy(),
            ]),
        );
        last_json_line("agent spawn", &result)
    }

    fn ask(&self, project: &str, agent: &str, task: &str) -> serde_json::Value {
        let result = run(
            &self.binary,
            words(&[
                "agent",
                "ask",
                "--project",
                project,
                "--agent",
                agent,
                "--task",
                task,
                "--from",
                "leader",
                "--actor",
                ACTOR,
                "--data-dir",
                &self.data_dir.to_string_lossy(),
            ]),
        );
        last_json_line("agent ask", &result)
    }
}

#[test]
fn project_reuse() {
    let fx = Fixture::new(true);
    let repo = fx.repo.clone();
    let first = fx.open(&repo);
    assert_eq!(first["reused"], false);
    assert_eq!(first["name"], PROJECT_NAME);
    let project = first["id"].as_str().expect("project id").to_string();
    assert!(!project.is_empty());
    let path = first["path"].as_str().expect("project path").to_string();
    assert!(Path::new(&path).is_dir(), "recorded folder exists: {path}");
    let branch = first["branch"].as_str().expect("assigned branch");
    assert!(!branch.is_empty());
    assert!(!first["head"].as_str().unwrap_or_default().is_empty());
    let policy = db_project_policy(&fx.data_dir, &project);
    let (runtime, backend, network) = if cfg!(windows) {
        ("windows-mxc", "windows-mxc", "full")
    } else {
        ("bubblewrap", "bubblewrap", "none")
    };
    assert_eq!(policy["sandbox"]["runtime"], runtime);
    assert_eq!(policy["sandbox"]["backend"], backend);
    assert_eq!(policy["sandbox"]["network"], network);

    if cfg!(windows) {
        let bare = Fixture::new(false);
        let bare_repo = bare.repo.clone();
        let created = bare.open(&bare_repo);
        let bare_id = created["id"].as_str().expect("project id").to_string();
        assert_eq!(
            db_project_policy(&bare.data_dir, &bare_id),
            serde_json::Value::Object(Default::default())
        );
    }

    let before = db_project_policy(&fx.data_dir, &project);
    let repo = fx.repo.clone();
    let second = fx.open(&repo);
    assert_eq!(second["reused"], true);
    assert_eq!(second["id"], project.as_str());
    assert_eq!(second["name"], PROJECT_NAME);
    assert_eq!(db_project_policy(&fx.data_dir, &project), before);
    for opened in [&first, &second] {
        if network == "none" {
            assert_eq!(
                opened["networkNotice"],
                wefton_contracts::platform_policy_records::NetworkMode::NONE_MEANS_OFFLINE
            );
        } else if opened["reused"] == false {
            let notice = opened["networkNotice"].as_str().unwrap();
            assert!(notice.contains("Windows") && notice.contains("sandbox.json"));
        } else {
            assert!(opened.get("networkNotice").is_none());
        }
    }
    println!("WINLIFT_GATE winlift_route/project_reuse PASS");
}

#[test]
fn spawn_agent() {
    let fx = Fixture::new(true);
    let repo = fx.repo.clone();
    let opened = fx.open(&repo);
    let project = opened["id"].as_str().expect("project id").to_string();
    quiet_runner(&fx.data_dir, &project);
    fx.seed_choice();
    fx.seed_leader(&project);
    let (agents, tasks, messages, runs) = (
        db_count(&fx.data_dir, "agents"),
        db_count(&fx.data_dir, "tasks"),
        db_count(&fx.data_dir, "messages"),
        db_count(&fx.data_dir, "runs"),
    );

    let spawned = fx.spawn(&project);
    let agent = spawned["agentId"].as_str().expect("agent id").to_string();
    let task = spawned["taskId"].as_str().expect("task id").to_string();
    assert!(!agent.is_empty());
    assert!(!task.is_empty());
    assert!(!spawned["requestId"].as_str().unwrap_or_default().is_empty());
    assert!(!spawned["runId"].as_str().unwrap_or_default().is_empty());
    assert_eq!(spawned["runtime"], RUNTIME);
    assert_eq!(spawned["model"], MODEL);

    assert_eq!(db_count(&fx.data_dir, "agents"), agents + 1);
    assert_eq!(db_count(&fx.data_dir, "tasks"), tasks + 1);
    assert_eq!(db_count(&fx.data_dir, "messages"), messages + 1);
    assert_eq!(db_count(&fx.data_dir, "runs"), runs + 1);
    emit_golden(
        "spawn_agent",
        &serde_json::json!({"runtime": spawned["runtime"], "model": spawned["model"]}),
    );
    println!("WINLIFT_GATE winlift_route/spawn_agent PASS");
}

#[test]
fn ask_existing() {
    let fx = Fixture::new(true);
    let repo = fx.repo.clone();
    let opened = fx.open(&repo);
    let project = opened["id"].as_str().expect("project id").to_string();
    quiet_runner(&fx.data_dir, &project);
    fx.seed_choice();
    fx.seed_leader(&project);
    let spawned = fx.spawn(&project);
    let agent = spawned["agentId"].as_str().unwrap().to_string();
    let task = spawned["taskId"].as_str().unwrap().to_string();
    let first_run = spawned["runId"].as_str().unwrap().to_string();

    let (tasks, messages, runs) = (
        db_count(&fx.data_dir, "tasks"),
        db_count(&fx.data_dir, "messages"),
        db_count(&fx.data_dir, "runs"),
    );
    let asked = fx.ask(&project, &agent, &task);
    assert_eq!(asked["agentId"], agent.as_str());
    assert_eq!(asked["taskId"], task.as_str(), "the existing task");
    let second_run = asked["runId"].as_str().expect("run id").to_string();
    assert!(!second_run.is_empty());
    assert_ne!(second_run, first_run, "a new run, not the first one");

    assert_eq!(db_count(&fx.data_dir, "tasks"), tasks, "no task created");
    assert_eq!(
        db_count(&fx.data_dir, "messages"),
        messages + 1,
        "one new message"
    );
    assert_eq!(db_count(&fx.data_dir, "runs"), runs + 1, "one new run");
    emit_golden(
        "ask_existing",
        &serde_json::json!({"model": asked["model"], "effort": asked["effort"]}),
    );
    println!("WINLIFT_GATE winlift_route/ask_existing PASS");
}

#[test]
fn full_status() {
    // No verified endpoints: the Windows setup probe below asserts the empty
    // ready inventory (`ready == []`, next step `admit_runtimes`).
    let fx = Fixture::new_without_verified_endpoints(true);
    let repo = fx.repo.clone();
    let opened = fx.open(&repo);
    let project = opened["id"].as_str().expect("project id").to_string();

    let report = status_report(&fx.binary, &fx.data_dir);
    assert_eq!(report["projects"], 1);
    let retention = report.get("retention").cloned().unwrap_or_default();
    assert!(
        retention.get(&project).is_some(),
        "fixture project in full status: {report}"
    );
    emit_golden("full_status", &golden_status(&report));
    // The force switch exists in test builds only.
    #[cfg(all(not(windows), feature = "test-runtime"))]
    {
        let forced = run_env(
            &fx.binary,
            words(&[
                "status",
                "--json",
                "--data-dir",
                &fx.data_dir.to_string_lossy(),
            ]),
            &[("WEFTON_OPT_M15_FORCE_FULL", "1")],
        );
        let forced_report = last_json_line("forced status", &forced);
        assert_eq!(
            golden_status(&forced_report),
            golden_status(&report),
            "M15 fast path must match composed status"
        );
    }

    let probe = run_setup(
        &fx.binary,
        words(&[
            "setup",
            "--json",
            "--data-dir",
            &fx.data_dir.to_string_lossy(),
        ]),
    );
    if cfg!(windows) {
        let value: serde_json::Value = serde_json::from_str(probe.stdout.trim())
            .unwrap_or_else(|error| panic!("setup probe JSON: {error}: {}", probe.stdout));
        assert_eq!(value["backend"], "windows-mxc");
        assert_eq!(value["status"], "Supported");
        assert_eq!(value["ready"], serde_json::json!([]));
        assert_eq!(value["dataDir"]["ready"], true, "setup probe: {value}");
        assert_eq!(value["dataDir"]["created"], false, "setup probe: {value}");
        // First run no longer waits for a signed list: installed runtimes
        // are admitted on their vendor's signature, which needs a person.
        assert_eq!(value["next"]["step"], "admit_runtimes");
        assert_eq!(
            probe.status, 0,
            "an initialized data dir is a finished first run even with no admitted runtimes: {value}"
        );
        assert!(value["fix_keys"].is_array());
        let job = value["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|capability| capability["name"] == "job_objects")
            .expect("setup must report Job capability");
        assert_eq!(job["level"], "Native", "setup probe: {value}");
        assert_eq!(job["evidence_ref"], "jobobject-nested-assign+kill-on-close");
    } else {
        println!(
            "WINLIFT_NOTE setup probe is Windows-only; linux setup exit={}",
            probe.status
        );
    }
    #[cfg(windows)]
    println!("WINLIFT_GATE winlift_route/full_status PASS");
    #[cfg(not(windows))]
    println!("WINLIFT_GATE winlift_route/full_status SKIPPED setup probe is Windows-only");
}

fn state_snapshot(
    fx: &Fixture,
    project: &str,
    agent: &str,
) -> (serde_json::Value, Vec<(String, i64)>) {
    let report = status_report(&fx.binary, &fx.data_dir);
    let mut counts = Vec::new();
    for collection in [
        "projects",
        "agents",
        "tasks",
        "messages",
        "runs",
        "worktrees",
    ] {
        counts.push((collection.to_string(), db_count(&fx.data_dir, collection)));
    }
    let _ = (project, agent);
    (golden_status(&report), counts)
}

#[test]
fn refuse_without_effects() {
    let fx = Fixture::new(true);
    // Inline preflight checks the target's approval before dispatch checks the actor.
    #[cfg(windows)]
    super::win_runner_01a_acceptance::fixture::seed_approved_login(&fx.data_dir);
    let repo = fx.repo.clone();
    let opened = fx.open(&repo);
    let project = opened["id"].as_str().expect("project id").to_string();
    quiet_runner(&fx.data_dir, &project);
    fx.seed_choice();
    fx.seed_leader(&project);
    let spawned = fx.spawn(&project);
    let agent = spawned["agentId"].as_str().unwrap().to_string();
    let task = spawned["taskId"].as_str().unwrap().to_string();
    let data = fx.data_dir.to_string_lossy().to_string();

    let spawn_run = words(&[
        "agent",
        "spawn",
        "--project",
        &project,
        "--role",
        "worker",
        "--runtime",
        RUNTIME,
        "--model",
        MODEL,
        "--effort",
        "high",
        "--name",
        AGENT_NAME,
        "--task-title",
        "smoke",
        "--task-text",
        "fixture",
        "--actor",
        ACTOR,
        "--data-dir",
        &data,
        "--run",
    ]);
    let ask_run = words(&[
        "agent",
        "ask",
        "--project",
        &project,
        "--agent",
        &agent,
        "--task",
        &task,
        "--actor",
        ACTOR,
        "--data-dir",
        &data,
        "--run",
    ]);
    let mut refusals: Vec<(Vec<String>, &str)> = vec![
        (
            words(&[
                "runner",
                "run",
                "--once",
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--data-dir",
                &data,
            ]),
            "windows_turns_not_available",
        ),
        (
            words(&[
                "session",
                "run",
                "--once",
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--data-dir",
                &data,
            ]),
            "windows_turns_not_available",
        ),
        (spawn_run, "unknown flag: --run"),
        (ask_run, "windows_turns_not_available"),
        (
            words(&[
                "review",
                "assign",
                "--task",
                &task,
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--data-dir",
                &data,
            ]),
            "windows_review_not_available",
        ),
        (
            words(&[
                "review",
                "record",
                "--task",
                &task,
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--data-dir",
                &data,
            ]),
            "windows_review_not_available",
        ),
        (
            words(&[
                "review",
                "verify",
                "--task",
                &task,
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--data-dir",
                &data,
            ]),
            "windows_review_not_available",
        ),
    ];

    if cfg!(windows) {
        // `runner run` and `agent ask --run` are served on Windows: a worker
        // agent as actor is refused before any lock, record, message or turn.
        let worker_actor = format!("agent:{agent}");
        for (argv, reason) in &mut refusals {
            let served = match (argv[0].as_str(), argv[1].as_str()) {
                ("runner", _) => Some("runner_actor_not_main"),
                ("agent", "ask") => Some("ask_actor_not_human"),
                _ => None,
            };
            if let Some(served) = served {
                let at = argv.iter().position(|word| word == "--actor").unwrap() + 1;
                argv[at] = worker_actor.clone();
                *reason = served;
                continue;
            }
            match argv[0].as_str() {
                "session" => *reason = "missing_agent",
                "review" => {
                    argv.push("--invalid-review-option".into());
                    *reason = "unknown flag: --invalid-review-option";
                }
                _ => {}
            }
        }
    }

    let before = state_snapshot(&fx, &project, &agent);
    if cfg!(windows) {
        for (argv, reason) in &refusals {
            let result = run_refused(&fx.binary, argv);
            assert_ne!(result.status, 0, "refusal must fail: {argv:?}");
            assert!(
                result.stderr.contains(reason),
                "stderr carries {reason}: {argv:?}: {}",
                result.stderr
            );
            assert!(
                result.stdout.trim().is_empty(),
                "no stdout on refusal: {argv:?}: {}",
                result.stdout
            );
        }
    } else {
        use wefton::win_check::{
            HandlerTarget, agent_route, handler_target_for_argv, review_route, runner_route,
            session_run_check,
        };
        use wefton_feature_ports::commands::GlobalContext;
        let context = GlobalContext {
            data_dir: fx.data_dir.clone(),
            data_source: "test".into(),
            actor: Some(ACTOR.into()),
            project: None,
            json_output: false,
            platform: "windows".into(),
        };
        for (argv, reason) in &refusals {
            let group = argv[0].clone();
            let target = handler_target_for_argv("windows", &group, argv);
            if group == "agent" || group == "runner" {
                assert_eq!(target, HandlerTarget::WinStateRoute, "{argv:?}");
            } else if group == "review" {
                assert_eq!(target, HandlerTarget::Native, "{argv:?}");
            } else {
                assert_eq!(target, HandlerTarget::WinTurnsRefused, "{argv:?}");
            }
            let mut out = Vec::new();
            let error = match group.as_str() {
                "runner" => runner_route(argv, &context, &mut out),
                "session" => session_run_check(argv, &context, &mut out),
                "agent" => agent_route(argv, &context, &mut out),
                "review" => review_route(argv, &context, &mut out),
                _ => panic!("unexpected group {group}"),
            }
            .expect_err("must refuse");
            if reason.starts_with("windows_") {
                assert_eq!(
                    reason_str(error.details.get("reason")),
                    Some(*reason),
                    "typed refusal for {argv:?}: {}",
                    error.message
                );
            } else {
                assert!(
                    error.message.contains(reason),
                    "explicit refusal for {argv:?}: {}",
                    error.message
                );
                assert_eq!(
                    error.code,
                    wefton_foundation::core_error::ErrorCode::InvalidInput
                );
            }
            assert!(out.is_empty(), "no stdout on refusal: {argv:?}");
        }
    }
    let after = state_snapshot(&fx, &project, &agent);
    assert_eq!(before, after, "refusals leave no partial state");
    println!("WINLIFT_GATE winlift_route/refuse_without_effects PASS");
}

#[test]
fn paths_and_job() {
    #[allow(unused_mut)]
    let mut skipped: Vec<&str> = Vec::new();
    #[cfg(windows)]
    super::winlift_job_trace::positive_control_git();
    #[cfg(not(windows))]
    {
        skipped.push("job positive control is Windows-only");
        println!("WINLIFT_NOTE job trace is Windows-only; positive control skipped");
    }

    let root = snapshot_tempdir();
    let spaced = root.path().join("dir with spaces");
    std::fs::create_dir_all(&spaced).unwrap();
    let data_dir = spaced.join("scratch data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let repo = std::fs::canonicalize(make_repo(&spaced, "repo with spaces")).unwrap();
    write_scratch_records(&data_dir, &repo, true);
    let binary = find_binary();
    if !cfg!(windows) {
        let _ = run(
            &binary,
            words(&[
                "project",
                "open",
                "--repo",
                &repo.to_string_lossy(),
                "--name",
                PROJECT_NAME,
                "--actor",
                ACTOR,
                "--data-dir",
                &data_dir.to_string_lossy(),
            ]),
        );
        seed_effect_authorization(&data_dir);
    }
    let opened = {
        let result = run(
            &binary,
            words(&[
                "project",
                "open",
                "--repo",
                &repo.to_string_lossy(),
                "--name",
                PROJECT_NAME,
                "--actor",
                ACTOR,
                "--data-dir",
                &data_dir.to_string_lossy(),
            ]),
        );
        last_json_line("spaced project open", &result)
    };
    assert_eq!(opened["reused"], false);
    assert!(Path::new(opened["path"].as_str().unwrap()).is_dir());

    for (label, repo) in [
        ("missing", data_dir.join("no-such-repo")),
        ("non-git", data_dir.clone()),
    ] {
        let result = run(
            &binary,
            words(&[
                "project",
                "open",
                "--repo",
                &repo.to_string_lossy(),
                "--name",
                PROJECT_NAME,
                "--actor",
                ACTOR,
                "--data-dir",
                &data_dir.to_string_lossy(),
            ]),
        );
        assert_ne!(result.status, 0, "{label} repo must fail");
        let text = format!("{} {}", result.stdout, result.stderr);
        assert!(
            text.contains("repository unavailable")
                || text.contains("outside approved roots")
                || text.contains("Git repository evidence required")
                || text.contains("requires a Git repository")
                || text.contains("git init or choose another path")
                || text.contains("不是 Git 儲存庫；請執行 git init 或選擇其他路徑")
                || text.contains("reason=project_open_not_git_repository"),
            "{label} repo refusal: out={} err={}",
            result.stdout,
            result.stderr
        );
    }

    let project_id = opened["id"].as_str().unwrap().to_string();
    let repo2 = std::fs::canonicalize(make_repo(&spaced, "repo2")).unwrap();
    write_scratch_records(&data_dir, &repo2, true);
    let occupied = data_dir.join("occupied");
    std::fs::write(&occupied, b"in the way").unwrap();
    let result = run(
        &binary,
        words(&[
            "project",
            "open",
            "--repo",
            &repo2.to_string_lossy(),
            "--name",
            "other",
            "--actor",
            ACTOR,
            "--worktree",
            &occupied.to_string_lossy(),
            "--data-dir",
            &data_dir.to_string_lossy(),
        ]),
    );
    assert_ne!(result.status, 0, "occupied worktree must fail");
    assert!(
        result.stderr.contains("worker Git copy refused"),
        "{}",
        result.stderr
    );
    assert_eq!(db_count(&data_dir, "projects"), 1, "only {project_id}");

    #[cfg(windows)]
    {
        let hostile_root = snapshot_tempdir();
        let hostile_repo =
            std::fs::canonicalize(make_repo(hostile_root.path(), "hostile-repo")).unwrap();
        let mut oversized = br#"{"kind":"container","runtime":"windows-mxc","backend":"windows-mxc","network":"full"}"#.to_vec();
        oversized.resize(64 * 1024, b' ');
        oversized.extend_from_slice(b"garbage");
        let hostile_docs: Vec<(&str, Vec<u8>)> = vec![
            ("none", br#"{"kind":"container","runtime":"windows-mxc","backend":"windows-mxc","network":"none"}"#.to_vec()),
            ("duplicate", br#"{"kind":"container","runtime":"windows-mxc","backend":"windows-mxc","network":"full","network":"none"}"#.to_vec()),
            ("oversized", oversized),
            ("trailing", br#"{"kind":"container","runtime":"windows-mxc","backend":"windows-mxc","network":"full"} garbage"#.to_vec()),
        ];
        for (label, document) in hostile_docs {
            let hostile_data = hostile_root.path().join(format!("data-{label}"));
            std::fs::create_dir_all(&hostile_data).unwrap();
            std::fs::write(hostile_data.join("sandbox.json"), &document).unwrap();
            let result = run(
                &binary,
                words(&[
                    "project",
                    "open",
                    "--repo",
                    &hostile_repo.to_string_lossy(),
                    "--name",
                    PROJECT_NAME,
                    "--actor",
                    ACTOR,
                    "--data-dir",
                    &hostile_data.to_string_lossy(),
                ]),
            );
            assert_ne!(result.status, 0, "{label} sandbox document must be refused");
            if label == "none" {
                // One sentence, English then Traditional Chinese, saying why and what to set.
                let sentence =
                    wefton_contracts::platform_policy_records::NetworkMode::WINDOWS_FULL_ONLY;
                assert!(result.stderr.contains(sentence), "{}", result.stderr);
                assert!(
                    !sentence.contains('\n') && !sentence.contains('_'),
                    "{sentence}"
                );
            }
            assert_eq!(
                db_count(&hostile_data, "projects"),
                0,
                "{label} sandbox refusal left project state"
            );
        }
    }
    #[cfg(windows)]
    super::winlift_job_trace::report_volume(&data_dir, &repo);
    #[cfg(not(windows))]
    {
        skipped.push("cross-volume check is Windows-only");
        println!("WINLIFT_NOTE cross-volume check is Windows-only here; see report");
    }
    #[cfg(windows)]
    match super::winlift_job_trace::second_drive(&data_dir) {
        Some(second) => {
            let xvol_root = tempfile::TempDir::new_in(&second).expect("cross-volume temp");
            let xrepo = std::fs::canonicalize(make_repo(xvol_root.path(), "xrepo")).unwrap();
            let xopen = run(
                &binary,
                words(&[
                    "project",
                    "open",
                    "--repo",
                    &xrepo.to_string_lossy(),
                    "--name",
                    "xvol",
                    "--actor",
                    ACTOR,
                    "--data-dir",
                    &data_dir.to_string_lossy(),
                ]),
            );
            let xopened = last_json_line("cross-volume project open", &xopen);
            assert_eq!(xopened["reused"], false);
            assert!(!xopened["id"].as_str().unwrap_or_default().is_empty());
            assert!(Path::new(xopened["path"].as_str().unwrap()).is_dir());
            println!("WINLIFT_GATE winlift_route/paths_and_job CROSS_VOLUME drive={second}");
        }
        None => {
            println!(
                "WINLIFT_SUBCASE winlift_route/paths_and_job/cross_volume SKIPPED: all verified fixed native drives have the data volume serial"
            );
            skipped.push("cross-volume subcase: no second native volume on this host");
        }
    }
    if skipped.is_empty() {
        println!("WINLIFT_GATE winlift_route/paths_and_job PASS");
    } else {
        println!(
            "WINLIFT_GATE winlift_route/paths_and_job SKIPPED {}",
            skipped.join("; ")
        );
    }
}
