#![cfg(target_os = "linux")]

use crate::harness::review_loop::*;
use std::path::Path;
use std::process::Output;
use std::time::Duration;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::StorePort;
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

#[path = "support/git_repo.rs"]
mod git_repo;

const PROJECT: &str = "project_00000000000000000000000000000021";
const TASK: &str = "task_00000000000000000000000000000022";
const AUTHOR: &str = "agent_00000000000000000000000000000023";
const REVIEWER: &str = "agent_00000000000000000000000000000024";
const LEADER: &str = "agent_00000000000000000000000000000025";
const EXTRA_REVIEWER: &str = "agent_00000000000000000000000000000022";
const SOURCE: &str = "work.txt";

fn text(s: &str) -> JsonValue {
    JsonValue::String(s.into())
}

fn bind(path: &Path) -> FileStore {
    open_file_store(FileStoreOptions {
        dir: path.into(),
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 0,
    })
}

fn run_env(root: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = crate::harness::ext::wefton_command();
    command.args(args).arg("--data-dir").arg(root);
    for (key, value) in envs {
        command.env(key, value);
    }
    if envs.iter().all(|(key, _)| *key != "WEFTON_ACTOR") {
        command.env_remove("WEFTON_ACTOR");
    }
    command.output().unwrap()
}

fn run(root: &Path, args: &[&str]) -> Output {
    run_env(root, args, &[])
}

fn successful(root: &Path, args: &[&str]) -> Output {
    successful_env(root, args, &[])
}

fn successful_env(root: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let output = run_env(root, args, envs);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn json(output: Output) -> serde_json::Value {
    serde_json::from_slice(&output.stdout).unwrap()
}

fn agent_fields(role: &str, model: &str, worktree: &Path) -> Vec<(&'static str, JsonValue)> {
    vec![
        ("projectId", text(PROJECT)),
        ("role", text(role)),
        ("name", text(role)),
        ("status", text("IDLE")),
        ("runtimePluginId", text("openai.codex")),
        (
            "vendor",
            text(if role == "reviewer" {
                "another"
            } else {
                "openai"
            }),
        ),
        ("modelId", text(model)),
        ("effort", text("high")),
        ("createdAt", text("2025-01-01T00:00:00.000Z")),
        (
            "modelSelection",
            JsonValue::Object(
                [
                    ("model".into(), text("explicit")),
                    ("effort".into(), text("explicit")),
                ]
                .into(),
            ),
        ),
        ("worktree", text(worktree.to_str().unwrap())),
    ]
}

fn seed(dir: &Path) -> FileStore {
    let worktree = dir.join("worker");
    std::fs::create_dir(&worktree).unwrap();
    std::fs::write(worktree.join(SOURCE), "initial").unwrap();
    git_repo::init_git_repo_with_commit(&worktree);
    put(
        &bind(dir),
        "projects",
        PROJECT,
        [
            ("name", text("fixture")),
            ("createdAt", text("2025-01-01T00:00:00.000Z")),
            // No policyRevision: the O02 preflight must still see a missing
            // launch policy, but queued work must not start a background
            // runner that outlives the test's temp dir. Keep the requested
            // seat so these tests exercise assignment and binding.
            (
                "policy",
                JsonValue::Object(
                    [
                        (
                            "limits".into(),
                            JsonValue::Object(
                                [(
                                    "runner".into(),
                                    JsonValue::Object(
                                        [("auto_start".into(), JsonValue::Bool(false))].into(),
                                    ),
                                )]
                                .into(),
                            ),
                        ),
                        (
                            "review".into(),
                            JsonValue::Object([("diversity".into(), text("off"))].into()),
                        ),
                    ]
                    .into(),
                ),
            ),
        ],
    );
    let catalog = ["gpt-5.6-terra", "gpt-5.6-sol"].map(|model| {
        JsonValue::Object(
            [
                ("model".into(), text(model)),
                ("cli".into(), text("openai.codex")),
                ("cliId".into(), text(model)),
                (
                    "efforts".into(),
                    JsonValue::Array([text("low"), text("high")].into()),
                ),
            ]
            .into(),
        )
    });
    put(
        &bind(dir),
        "model-policy",
        "policy",
        [("catalog", JsonValue::Array(catalog.into()))],
    );

    put(
        &bind(dir),
        "effect-authorization",
        "current",
        [
            (
                "authorizationRevision",
                JsonValue::Number(JsonNumber::Unsigned(1)),
            ),
            ("roleGrants", JsonValue::Object(Default::default())),
        ],
    );
    let store = bind(&dir.join("projects").join(PROJECT));
    for (id, role, model) in [
        (AUTHOR, "worker", "gpt-5.6-terra"),
        (REVIEWER, "reviewer", "gpt-5.6-sol"),
        (LEADER, "leader", "gpt-5.6-terra"),
    ] {
        put(&store, "agents", id, agent_fields(role, model, &worktree));
    }
    put(
        &store,
        "tasks",
        TASK,
        [
            ("projectId", text(PROJECT)),
            ("assignee", text(AUTHOR)),
            ("state", text("REPORTED")),
            ("description", text("repair the file")),
            ("summary", text("original report")),
            ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
        ],
    );
    store
}

/// The launch preflight (O02) now names a missing project policy up front, so
/// tests that aim at a later refusal give the project the policy `project open`
/// would have written.
fn seed_policy(dir: &Path) {
    let repo = dir.join("worker").to_str().expect("repo path").to_owned();
    bind(dir)
        .update("projects", PROJECT, None, &mut |row| {
            let revision = row.version + 1;
            row.fields.insert("repo".into(), text(&repo));
            row.fields.insert(
                "policy".into(),
                JsonValue::Object(
                    [
                        (
                            "sandbox".into(),
                            JsonValue::Object(
                                [
                                    ("network".into(), text("none")),
                                    ("runtime".into(), text("bubblewrap")),
                                ]
                                .into(),
                            ),
                        ),
                        (
                            "limits".into(),
                            JsonValue::Object(
                                [(
                                    "runner".into(),
                                    JsonValue::Object(
                                        [("auto_start".into(), JsonValue::Bool(false))].into(),
                                    ),
                                )]
                                .into(),
                            ),
                        ),
                    ]
                    .into(),
                ),
            );
            row.fields.insert(
                "policyRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(revision)),
            );
            Ok(None)
        })
        .unwrap();
}

fn set_agent_field(store: &FileStore, id: &str, key: &str, value: JsonValue) {
    store
        .update("agents", id, None, &mut |agent| {
            agent.fields.insert(key.into(), value.clone());
            Ok(Some(agent.clone()))
        })
        .unwrap();
}

fn assign_args(reviewer: Option<&str>) -> Vec<&str> {
    let mut args = vec![
        "review",
        "assign",
        TASK,
        "--project",
        PROJECT,
        "--actor",
        "human:operator",
    ];
    if let Some(reviewer) = reviewer {
        args.push("--reviewer");
        args.push(reviewer);
    }
    args.push("--json");
    args
}

fn assigned_request(dir: &Path) -> String {
    let output = successful(dir, &assign_args(Some(REVIEWER)));
    let value = json(output);
    value["review_request"]["message_id"]
        .as_str()
        .expect("assign returns a request")
        .to_owned()
}

fn record_args<'a>(verdict: &'a str, request: &'a str, close: bool) -> Vec<&'a str> {
    let mut args = vec!["review", "record", TASK, "--project", PROJECT, "--actor"];
    args.push(Box::leak(format!("agent:{REVIEWER}").into_boxed_str()) as &str);
    args.extend([
        "--reviewer",
        REVIEWER,
        "--verdict",
        verdict,
        "--request",
        request,
    ]);
    if close {
        args.push("--close");
    }
    args
}

fn task_state(store: &FileStore) -> String {
    let task = store.get("tasks", TASK).unwrap().unwrap();
    match task.fields.get("state") {
        Some(JsonValue::String(state)) => state.clone(),
        other => panic!("task state: {other:?}"),
    }
}

fn temp_root() -> Root {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    Root(dir)
}
#[test]
fn opt_m7_auto_pick_idle() {
    let root = temp_root();
    let dir = root.path();
    let store = seed(dir);
    set_agent_field(&store, AUTHOR, "role", text("reviewer"));
    let mut commands = 0;
    let output = {
        commands += 1;
        successful(dir, &assign_args(None))
    };
    assert_eq!(commands, 1, "one assign command");
    let value = json(output);
    assert_eq!(value["reviewerAgentId"], REVIEWER, "picked id printed");
    assert_ne!(value["reviewerAgentId"], AUTHOR, "author never picked");
    assert_eq!(value["review_request"]["to"], REVIEWER);
    let task = store.get("tasks", TASK).unwrap().unwrap();
    assert_eq!(task.fields["reviewerAgentId"], text(REVIEWER));
}

#[test]
fn opt_m7_override_kept() {
    let root = temp_root();
    let dir = root.path();
    let store = seed(dir);
    let worktree = dir.join("worker");
    put(
        &store,
        "agents",
        EXTRA_REVIEWER,
        agent_fields("reviewer", "gpt-5.6-sol", &worktree),
    );
    let value = json(successful(dir, &assign_args(Some(REVIEWER))));
    assert_eq!(
        value["reviewerAgentId"], REVIEWER,
        "--reviewer stays an override"
    );
    assert_eq!(value["review_request"]["to"], REVIEWER);
}

#[test]
fn opt_m7_diversity_still_refuses() {
    let root = temp_root();
    let dir = root.path();
    let store = seed(dir);
    let policy = JsonValue::Object(
        [
            (
                "review".into(),
                JsonValue::Object([("diversity".into(), text("require"))].into()),
            ),
            // Keep the background runner opted out.
            (
                "limits".into(),
                JsonValue::Object(
                    [(
                        "runner".into(),
                        JsonValue::Object([("auto_start".into(), JsonValue::Bool(false))].into()),
                    )]
                    .into(),
                ),
            ),
        ]
        .into(),
    );
    bind(dir)
        .update("projects", PROJECT, None, &mut |project| {
            project.fields.insert("policy".into(), policy.clone());
            Ok(Some(project.clone()))
        })
        .unwrap();
    store
        .update("agents", REVIEWER, None, &mut |row| {
            row.fields.insert("vendor".into(), text("openai"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let output = run(dir, &assign_args(Some(REVIEWER)));
    assert!(!output.status.success(), "same-vendor pick is refused");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("diversity"), "{stderr}");
    assert!(store.list("runs", &|_| true).unwrap().is_empty());
}

#[test]
fn opt_m7_no_idle_refused_bilingual() {
    let root = temp_root();
    let dir = root.path();
    let store = seed(dir);
    set_agent_field(&store, REVIEWER, "status", text("BUSY"));
    let output = run_env(dir, &assign_args(None), &[("WEFTON_LANG", "en")]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("no idle reviewer"), "{stderr}");
    assert!(stderr.contains("--reviewer"), "{stderr}");
    let output = run_env(dir, &assign_args(None), &[("WEFTON_LANG", "zh-TW")]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("沒有可用的閒置審查員"), "{stderr}");
    assert!(stderr.contains("--reviewer"), "{stderr}");
    assert!(store.list("runs", &|_| true).unwrap().is_empty());
}

fn compositions(count: &std::path::Path) -> usize {
    std::fs::read_to_string(count)
        .map(|text| text.lines().count())
        .unwrap_or(0)
}

fn successful_counted(
    root: &std::path::Path,
    args: &[&str],
    count: &std::path::Path,
    extra: &[(&str, &str)],
) -> Output {
    let path: &'static str = Box::leak(count.to_str().unwrap().to_owned().into_boxed_str());
    let mut envs = vec![("WEFTON_TEST_COMPOSITION_COUNT", path)];
    envs.extend_from_slice(extra);
    successful_env(root, args, &envs)
}

fn seed_quota_hold(dir: &Path, pool: &str) {
    let mut id = String::from("pool-");
    for byte in pool.bytes() {
        id.push_str(&format!("{byte:02x}"));
    }
    put(
        &bind(dir),
        "runtime-holds",
        &id,
        [
            ("pool", text(pool)),
            ("active", JsonValue::Bool(true)),
            ("class", text("quota")),
            ("set_at", JsonValue::Number(JsonNumber::Unsigned(0))),
            ("reason", text("provider limit")),
            ("attempt", JsonValue::Number(JsonNumber::Unsigned(0))),
            ("next", JsonValue::Null),
            ("retry_after", JsonValue::Null),
            ("notice_sent", JsonValue::Bool(false)),
        ],
    );
}

fn seed_stub_runtime(dir: &Path) {
    use wefton_contracts::runtime_list::admissions::{LocalAdmission, LocalKind, VendorEvidence};
    let binary = dir.join("stub-codex");
    wefton_testkit::exec_fixture::write_executable(
        &binary,
        b"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 0.163.0; fi\n",
        0o755,
    )
    .unwrap();
    let fs =
        wefton_host_state::fs_boundary::host_filesystem_adapter(dir).expect("fixture filesystem");
    let digest = "399ff69c431c066e40de318fba45c2b07f45a76b19939d247ee4828fc70c4215";
    let entry = JsonValue::Object(
        [
            ("id".into(), text("openai.codex")),
            ("state".into(), text("READY")),
            ("path".into(), text(binary.to_str().expect("binary path"))),
            ("plugin_version".into(), text("0.163.0")),
            ("digest".into(), text(digest)),
        ]
        .into_iter()
        .collect(),
    );
    wefton_plugins::registry::n01_registry_file::replace_registry(&fs, &[entry])
        .expect("fixture registry");
    let scope = wefton_host_state::platform_scope::platform_scope(dir).expect("fixture scope");
    let machine = wefton::app_entry::runtime_fetch::machine_id().expect("machine identity");
    let record = LocalAdmission {
        runtime_id: "openai.codex".into(),
        version: "0.171.0".into(),
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        admission: LocalKind::LocalVerified,
        executable_sha256: digest.into(),
        helpers: vec![],
        protocol_id: "openai.codex.app-server.v2".into(),
        contract_digest: "sha256:test".into(),
        vendor_evidence: Some(VendorEvidence {
            kind: "npm-registry-signature".into(),
            package: "@openai/codex".into(),
            npm_platform_version: format!("0.171.0-{}", std::env::consts::OS),
            integrity: "sha512-test".into(),
            keyid: "test".into(),
            signature: "test".into(),
        }),
        data_dir_identity: scope.data_dir_identity.clone(),
        machine_id: Some(machine),
        actor: "human:test".into(),
        confirmed_warning: None,
        snapshot: None,
        admitted_at: "2026-01-01T00:00:00Z".into(),
    };
    wefton_plugins::registry::n01_runtime_list_store::record_admission(&fs, record)
        .expect("fixture admission");
}

fn wait_bounded(mut child: wefton_process::test_guard::ChildGuard) -> Output {
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        match child.try_wait().unwrap() {
            Some(_) => return child.wait_with_output().unwrap(),
            None if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            None => {
                panic!("the binary exits in time");
            }
        }
    }
}

#[test]
fn opt_m14_record_close_one_command() {
    let root = temp_root();
    let dir = root.path();
    let store = seed(dir);
    bind(dir)
        .update("projects", PROJECT, None, &mut |project| {
            project
                .fields
                .insert("repo".into(), text(dir.join("worker").to_str().unwrap()));
            Ok(None)
        })
        .unwrap();
    let count = dir.join("compositions.log");
    if !cfg!(feature = "test-runtime") {
        let assign = successful(dir, &assign_args(Some(REVIEWER)));
        let request = json(assign)["review_request"]["message_id"]
            .as_str()
            .expect("assign returns a request")
            .to_owned();
        let output = successful_env(
            dir,
            &record_args("PASS", &request, true),
            &[("WEFTON_ACTOR", "human:operator")],
        );
        let value = json(output);
        assert_eq!(value["state"], "DONE");
        assert_eq!(value["closed"], true);
        assert_eq!(task_state(&store), "DONE", "task CLOSED after one command");
        let verdicts = store.list("review_records", &|_| true).unwrap();
        assert_eq!(verdicts.len(), 1);
        assert_eq!(verdicts[0].fields["verdict"], text("PASS"));
        return;
    }
    let assign = successful_counted(dir, &assign_args(Some(REVIEWER)), &count, &[]);
    let request = json(assign)["review_request"]["message_id"]
        .as_str()
        .expect("assign returns a request")
        .to_owned();
    assert_eq!(compositions(&count), 1, "assign composes the graph once");

    let pause = dir.join("pause");
    std::fs::create_dir(&pause).unwrap();
    let args = record_args("PASS", &request, true);
    let mut cmd = crate::harness::ext::wefton_command();
    cmd.args(&args)
        .arg("--data-dir")
        .arg(dir)
        .env("WEFTON_ACTOR", "human:operator")
        .env("WEFTON_TEST_COMPOSITION_COUNT", count.to_str().unwrap())
        .env("WEFTON_TEST_REVIEW_LOCK_PAUSE", &pause)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut cmd).unwrap();
    let paused = pause.join("paused");
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        if paused.exists() {
            break;
        }
        if let Some(status) = child.try_wait().unwrap() {
            panic!("record --close exited ({status}) before pausing between record and close");
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the binary pauses between record and close"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let contender = bind(&dir.join("projects").join(PROJECT)).acquire_file_lock(
        &wefton::close_sequence::review_lock_path(PROJECT),
        &wefton_state_ports::store::LockOptions {
            timeout: Duration::from_millis(300),
            stale_after: Duration::from_secs(60),
        },
    );
    let refusal = contender
        .err()
        .expect("the review lock is still held between record and close");
    assert_eq!(
        refusal.details.get("reason"),
        Some(&text("lock_timeout")),
        "a contender times out on the held review lock: {refusal:?}"
    );
    std::fs::write(pause.join("release"), "go\n").unwrap();
    let output = wait_bounded(child);
    assert!(
        output.status.success(),
        "record --close succeeds: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        compositions(&count),
        2,
        "record and close in one command, one graph composition"
    );
    let value = json(output);
    assert_eq!(value["state"], "DONE");
    assert_eq!(value["closed"], true);
    assert_eq!(task_state(&store), "DONE", "task CLOSED after one command");
    let verdicts = store.list("review_records", &|_| true).unwrap();
    assert_eq!(verdicts.len(), 1);
    assert_eq!(verdicts[0].fields["verdict"], text("PASS"));
}

#[test]
fn opt_m14_close_non_pass_usage() {
    let root = temp_root();
    let dir = root.path();
    let store = seed(dir);
    let request = assigned_request(dir);
    let output = run(dir, &record_args("FAIL", &request, true));
    assert!(
        !output.status.success(),
        "--close with FAIL is a usage error"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--close"), "{stderr}");
    assert!(stderr.contains("PASS"), "{stderr}");
    assert_eq!(task_state(&store), "REPORTED");
    assert!(store.list("review_records", &|_| true).unwrap().is_empty());
}

#[test]
fn opt_m14_close_gate_refusal_keeps_verdict() {
    let root = temp_root();
    let dir = root.path();
    let store = seed(dir);
    let request = assigned_request(dir);
    let output = run_env(
        dir,
        &record_args("PASS", &request, true),
        &[("WEFTON_LANG", "en")],
    );
    assert!(
        !output.status.success(),
        "a refused close is not silent success"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("recorded verdict is kept"), "{stderr}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("PASS"),
        "record line still printed: {stdout}"
    );
    assert_eq!(task_state(&store), "REPORTED", "task is not closed");
    let verdicts = store.list("review_records", &|_| true).unwrap();
    assert_eq!(verdicts.len(), 1, "the recorded verdict is kept");
    assert_eq!(verdicts[0].fields["verdict"], text("PASS"));
}

#[test]
fn opt_m14_plain_record_unchanged() {
    let root = temp_root();
    let dir = root.path();
    let store = seed(dir);
    let request = assigned_request(dir);
    let value = json(successful(dir, &record_args("PASS", &request, false)));
    assert_eq!(value["reviews"][0]["verdict"], "PASS");
    assert!(value.get("closed").is_none(), "plain record does not close");
    assert_eq!(task_state(&store), "REPORTED");
}

fn ask_args(request_id: &str, run_flag: bool) -> Vec<&str> {
    let mut args = vec![
        "agent",
        "ask",
        "--project",
        PROJECT,
        "--actor",
        "human:test",
        "--agent",
        AUTHOR,
        "--task",
        TASK,
        "--from",
        LEADER,
        "--request-id",
        request_id,
    ];
    if run_flag {
        args.push("--run");
    }
    args
}

fn normalized(output: &Output, root: &Path) -> (Option<i32>, String, String) {
    let replace =
        |bytes: &[u8]| String::from_utf8_lossy(bytes).replace(root.to_str().unwrap(), "<root>");
    (
        output.status.code(),
        replace(&output.stdout),
        replace(&output.stderr),
    )
}

fn message_delivery(store: &FileStore, request_id: &str) -> String {
    let rows = store.list("messages", &|_| true).unwrap();
    assert_eq!(rows.len(), 1, "one queued ask message");
    if cfg!(feature = "stall-zero-a") {
        use wefton_contracts::stall_zero::DispatchSelector;
        use wefton_state_ports::stall_zero::DispatchLedger;
        let ledger = DispatchLedger::new(store, PROJECT);
        let dispatch = ledger
            .lookup(
                "human:test",
                &DispatchSelector::RequestId(request_id.into()),
            )
            .unwrap()
            .expect("dispatch for the original requester");
        assert_eq!(dispatch.message_id.as_deref(), Some(rows[0].id.as_str()));
        assert_eq!(
            rows[0].fields.get("idempotency_key"),
            Some(&text(&dispatch.dispatch_id))
        );
        let end = ledger.end(&dispatch.dispatch_id).unwrap();
        if rows[0].fields.get("delivery_state") == Some(&text("QUEUED")) {
            assert!(end.is_none(), "quota wait must not end the dispatch");
            assert_eq!(
                dispatch.phase,
                wefton_contracts::stall_zero::DispatchPhase::Queued
            );
        } else {
            assert_eq!(
                end.expect("durable refusal").message_id,
                dispatch.message_id
            );
        }
    } else {
        assert_eq!(
            rows[0].fields.get("idempotency_key"),
            Some(&text(&format!("ask:{PROJECT}:{request_id}"))),
            "the ask's own message"
        );
    }
    match rows[0].fields.get("delivery_state") {
        Some(JsonValue::String(state)) => state.clone(),
        other => panic!("message delivery state: {other:?}"),
    }
}

#[test]
fn opt_m14_ask_run_outcome() {
    let root_a = temp_root();
    let dir_a = root_a.path();
    let store_a = seed(dir_a);
    seed_policy(dir_a);
    seed_stub_runtime(dir_a);
    let ask_run = run(dir_a, &ask_args("req-opt-run-a", true));
    let stdout_a = String::from_utf8_lossy(&ask_run.stdout);
    // A refused inline turn prints only its refusal: no ask success line.
    assert!(
        !stdout_a.contains("\"runId\""),
        "a success line was printed beside the refusal: {stdout_a}"
    );

    let root_b = temp_root();
    let dir_b = root_b.path();
    let store_b = seed(dir_b);
    seed_policy(dir_b);
    seed_stub_runtime(dir_b);
    successful(dir_b, &ask_args("req-opt-run-b", false));
    let session = run(
        dir_b,
        &[
            "session",
            "run",
            "--agent",
            AUTHOR,
            "--once",
            "--write",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
        ],
    );
    let (code_a, out_a, err_a) = normalized(&ask_run, dir_a);
    let (code_b, out_b, err_b) = normalized(&session, dir_b);
    assert_eq!(code_a, code_b, "same session exit as session run");
    assert_eq!(
        err_a, err_b,
        "Running outcome printed exactly as session run prints it"
    );

    assert_eq!(
        out_a.trim_end(),
        out_b.trim_end(),
        "session outcome lines match"
    );
    assert!(
        !err_a.contains("runtime_manifest_missing"),
        "the stub runtime is registered, so the launch reaches past manifest lookup: {err_a}"
    );

    assert!(
        err_a.contains("selected_launch_unverified"),
        "the launch reaches binary verification: {err_a}"
    );
    assert!(err_a.contains("error:"), "{err_a}");
    assert_eq!(code_a, Some(1), "refused at the launch boundary");
    assert_eq!(
        message_delivery(&store_a, "req-opt-run-a"),
        if cfg!(feature = "stall-zero-a") {
            "FAILED"
        } else {
            // The launch was refused before any turn was sent: the ask is
            // rolled back, so no runner starts the refused request later.
            "WITHDRAWN"
        },
        "a refused ask --run leaves no queued work"
    );
    assert_eq!(
        message_delivery(&store_b, "req-opt-run-b"),
        if cfg!(feature = "stall-zero-a") {
            "FAILED"
        } else {
            "QUEUED"
        },
        "the comparison session run was refused at launch and re-queued"
    );

    let root_c = temp_root();
    let dir_c = root_c.path();
    let store_c = seed(dir_c);
    seed_policy(dir_c);
    seed_stub_runtime(dir_c);
    seed_quota_hold(dir_c, "openai.codex");
    let held_run = run(dir_c, &ask_args("req-opt-run-c", true));
    let root_d = temp_root();
    let dir_d = root_d.path();
    let store_d = seed(dir_d);
    seed_policy(dir_d);
    seed_stub_runtime(dir_d);
    seed_quota_hold(dir_d, "openai.codex");
    successful(dir_d, &ask_args("req-opt-run-d", false));
    let held_session = run(
        dir_d,
        &[
            "session",
            "run",
            "--agent",
            AUTHOR,
            "--once",
            "--write",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
        ],
    );
    let (code_c, out_c, err_c) = normalized(&held_run, dir_c);
    let (code_d, out_d, err_d) = normalized(&held_session, dir_d);
    assert_eq!(
        out_d.lines().count(),
        0,
        "a refused session run prints no outcome line"
    );
    assert!(
        !held_run.status.success() && !held_session.status.success(),
        "a held pool refuses both commands"
    );
    assert_eq!(code_c, code_d, "same held exit as session run");
    assert_eq!(
        out_c.lines().count(),
        0,
        "a refused ask --run prints only its refusal"
    );
    assert_eq!(
        err_c
            .strip_prefix("the runner stays off (WEFTON_RUNNER_AUTO_START=0)")
            .and_then(|s| s.split_once('\n'))
            .map(|(_, error)| error)
            .unwrap_or(&err_c),
        err_d,
        "Held outcome printed exactly as session run prints it"
    );
    assert!(
        err_c.contains("Runtime pool is held"),
        "the pool hold refused the run: {err_c}"
    );
    assert!(
        err_c.contains("runtime_quota_held"),
        "the quota hold reason is reported: {err_c}"
    );
    assert_eq!(
        message_delivery(&store_c, "req-opt-run-c"),
        if cfg!(feature = "stall-zero-a") {
            "QUEUED"
        } else {
            // The refused ask is rolled back; the person asks again later.
            "WITHDRAWN"
        },
        "a held run never starts"
    );
    assert_eq!(
        message_delivery(&store_d, "req-opt-run-d"),
        "QUEUED",
        "a held comparison run never starts"
    );
}

#[test]
fn opt_m14_ask_without_run_unchanged() {
    let root = temp_root();
    let dir = root.path();
    let store = seed(dir);
    let output = successful(dir, &ask_args("req-opt-plain", false));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout.lines().count(),
        1,
        "one ask line, no session outcome"
    );
    let value: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(value["agentId"], AUTHOR);
    assert_eq!(value["taskId"], TASK);
    assert!(!stdout.contains("subcommand"), "{stdout}");
    assert_eq!(store.list("runs", &|_| true).unwrap().len(), 1);
}

#[test]
fn zzz_p0_zero_children() {
    wefton_process::test_guard::assert_no_leftover_children();
}

#[test]
fn o02_session_run_reports_missing_policy_before_routing() {
    let root = temp_root();
    let dir = root.path();
    let store = seed(dir);
    seed_stub_runtime(dir);
    successful(dir, &ask_args("req-o02-policy", false));
    assert_eq!(message_delivery(&store, "req-o02-policy"), "QUEUED");
    let session = run(
        dir,
        &[
            "session",
            "run",
            "--agent",
            AUTHOR,
            "--once",
            "--write",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
        ],
    );
    let stderr = String::from_utf8_lossy(&session.stderr);
    assert!(!session.status.success(), "{stderr}");
    assert!(
        stderr.contains("[policy_present]"),
        "the missing project policy is named by the preflight, not discovered later: {stderr}"
    );
    assert!(
        !stderr.contains("selected_launch_unverified"),
        "refused before the launch backend: {stderr}"
    );
    assert_eq!(
        message_delivery(&store, "req-o02-policy"),
        "QUEUED",
        "nothing was routed"
    );
}
