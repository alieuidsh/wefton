#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::process::Output;

use wefton_contracts::proto_envelope::EnvelopeInput;
use wefton_contracts::proto_vocab::MessageType;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

use super::git_repo;

use super::auto_wake_fixture as awake;

const PROJECT: &str = "project_0000000000000000000000000000bb01";
const AUTHOR: &str = "agent_0000000000000000000000000000bb02";
const REVIEWER: &str = "agent_0000000000000000000000000000bb03";
const FRESH: &str = "agent_0000000000000000000000000000bb04";
const LEADER: &str = "agent_0000000000000000000000000000bb05";
const OWNER: &str = "agent_0000000000000000000000000000bb00";
const TASK_A1: &str = "task_0000000000000000000000000000bb06";
const TASK_A2: &str = "task_0000000000000000000000000000bb07";
const TASK_N8: &str = "task_0000000000000000000000000000bb08";
const TASK_N11: &str = "task_0000000000000000000000000000bb09";
const TASK_DIRECT: &str = "task_0000000000000000000000000000bb10";
const SOURCE: &str = "work.txt";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn bind(path: &Path) -> FileStore {
    open_file_store(FileStoreOptions {
        dir: path.into(),
        lock_timeout: std::time::Duration::from_secs(10),
        max_cache_bytes: 0,
    })
}

fn put(
    store: &FileStore,
    collection: &str,
    id: &str,
    fields: impl IntoIterator<Item = (&'static str, JsonValue)>,
) {
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields: fields
                    .into_iter()
                    .map(|(key, value)| (key.into(), value))
                    .collect(),
            },
        )
        .unwrap();
}

fn run(root: &Path, args: &[&str]) -> Output {
    wefton_testkit::wefton_command_from(crate::app_entry_tests::installed_wefton())
        .args(args)
        .arg("--data-dir")
        .arg(root)
        .output()
        .unwrap()
}

fn successful(root: &Path, args: &[&str]) -> Output {
    let output = run(root, args);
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

fn setup_dir() -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("wake policy 審查");
    std::fs::create_dir_all(&dir).unwrap();
    println!("data dir: {}", dir.display());
    let worktree = dir.join("worker");
    std::fs::create_dir(&worktree).unwrap();
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    std::fs::write(dir.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    std::fs::write(worktree.join(SOURCE), "initial").unwrap();
    git_repo::git(
        &worktree,
        &["init", "-b", &git_repo::worker_branch(PROJECT, "worker")],
    );
    git_repo::init_git_repo_with_commit(&worktree);
    (root, dir)
}

fn seed_agents(store: &FileStore, worktree: &str) {
    let agents: Vec<(&str, &str, &str, &str)> = vec![
        (OWNER, "leader", "gpt-5.6-sol", "high"),
        (AUTHOR, "worker", "gpt-5.6-terra", "high"),
        (REVIEWER, "reviewer", "gpt-5.6-sol", "high"),
        (FRESH, "reviewer", "claude-opus-4-6", "high"),
        (LEADER, "leader", "gpt-5.6-terra", "high"),
    ];
    for (id, role, model, effort) in agents {
        put(
            store,
            "agents",
            id,
            [
                ("projectId", text(PROJECT)),
                ("role", text(role)),
                ("name", text(role)),
                ("status", text("IDLE")),
                ("runtimePluginId", text("openai.codex")),
                ("modelId", text(model)),
                ("effort", text(effort)),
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
                ("worktree", text(worktree)),
            ],
        );
    }
}

fn seed_project(dir: &Path, max_rounds: Option<u32>, tasks: &[(&str, Option<&str>)]) {
    let worktree = dir.join("worker");
    put(
        &bind(dir),
        "projects",
        PROJECT,
        [("repo", text(worktree.to_str().unwrap()))],
    );
    let catalog = ["gpt-5.6-terra", "gpt-5.6-sol", "claude-opus-4-6"].map(|model| {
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
    if let Some(max) = max_rounds {
        bind(dir)
            .update("projects", PROJECT, None, &mut |record| {
                record.fields.insert(
                    "policy".into(),
                    JsonValue::Object(
                        [(
                            "review".into(),
                            JsonValue::Object(
                                [
                                    ("max_rework_rounds".into(), number(u64::from(max))),
                                    // These tests route wake notices for a
                                    // requested reviewer; keep that
                                    // reviewer instead of substituting a
                                    // cross-vendor seat (the default).
                                    ("diversity".into(), text("keep")),
                                ]
                                .into(),
                            ),
                        )]
                        .into(),
                    ),
                );
                Ok(Some(record.clone()))
            })
            .unwrap();
    }
    let store = bind(&dir.join("projects").join(PROJECT));
    seed_agents(&store, worktree.to_str().unwrap());
    put(
        &store,
        "leases",
        PROJECT,
        [
            ("leaderId", text(LEADER)),
            ("epoch", number(1)),
            ("expiresAt", text("2030-01-01T00:00:00.000Z")),
            ("actor", text("human:test")),
            ("acquiredAt", text("2026-01-01T00:00:00.000Z")),
        ],
    );
    for (task, creator) in tasks {
        let mut fields: Vec<(&'static str, JsonValue)> = vec![
            ("projectId", text(PROJECT)),
            ("assignee", text(AUTHOR)),
            ("state", text("REPORTED")),
            ("description", text("repair the file")),
            ("summary", text("original report")),
            ("mod", wefton_mods::core::builtin_selection().to_json()),
            ("reportRevision", number(1)),
        ];
        if let Some(creator) = creator {
            fields.push(("creator", text(creator)));
        }
        put(&store, "tasks", task, fields);
        seed_runner_evidence(&store, task, 1, 2);
    }
}

fn seed_runner_evidence(store: &FileStore, task: &str, revision: u64, exit: i32) {
    let row = serde_json::json!({
        "checks": [{
            "name": "b2d-sh-check",
            "argv": ["sh", "-n", SOURCE],
            "exitCode": exit,
            "logSha256": revision.to_string().repeat(64),
            "sourceHash": (revision + 2).to_string().repeat(64),
            "stdoutTail": "runner log should not enter the prompt"
        }],
        "runnerEvidence": {
            "reportRevision": revision,
            "outcome": if exit == 0 { "passed" } else { "failed" }
        },
        "reportedChecks": [{"name": "forged-check", "exitCode": 0}]
    });
    let JsonValue::Object(fields) =
        wefton_storage::st_state_files::parse_json_text(&row.to_string()).unwrap()
    else {
        panic!("runner evidence fixture must be an object");
    };
    store
        .update("tasks", task, None, &mut |record| {
            record.fields.extend(fields.clone());
            Ok(Some(record.clone()))
        })
        .unwrap();
}

fn assign(dir: &Path, task: &str, reviewer: &str) -> serde_json::Value {
    json(successful(
        dir,
        &[
            "review",
            "assign",
            task,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--reviewer",
            reviewer,
            // F19 prints short human lines by default; the packet needs --json.
            "--json",
        ],
    ))
}

fn record(dir: &Path, task: &str, reviewer: &str, verdict: &str, request: &str) -> Output {
    let signer = format!("agent:{reviewer}");
    run(
        dir,
        &[
            "review",
            "record",
            task,
            "--project",
            PROJECT,
            "--actor",
            signer.as_str(),
            "--reviewer",
            reviewer,
            "--verdict",
            verdict,
            "--request",
            request,
        ],
    )
}

fn record_ok(
    dir: &Path,
    task: &str,
    reviewer: &str,
    verdict: &str,
    request: &str,
) -> serde_json::Value {
    let output = record(dir, task, reviewer, verdict, request);
    assert!(
        output.status.success(),
        "{verdict} {request}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    json(output)
}

fn report(dir: &Path, task: &str, revision: u64, summary: &str) -> serde_json::Value {
    let author = format!("agent:{AUTHOR}");
    // A repair is a new commit: the one just failed is not taken again.
    git_repo::init_git_repo_with_commit(&dir.join("worker"));
    let summary = git_repo::worker_report(&dir.join("worker"), task, summary);
    let repaired = json(successful(
        dir,
        &[
            "task",
            "report",
            task,
            "--actor",
            author.as_str(),
            "--summary",
            &summary,
        ],
    ));
    assert_eq!(repaired["reportRevision"], revision);
    seed_runner_evidence(&project_store(dir), task, revision, 2);
    repaired
}

fn project_store(dir: &Path) -> FileStore {
    bind(&dir.join("projects").join(PROJECT))
}

fn body_kind(message: &wefton_state_ports::store::StoredRecord) -> Option<String> {
    match message.fields.get("body") {
        Some(JsonValue::Object(body)) => match body.get("kind") {
            Some(JsonValue::String(kind)) => Some(kind.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn messages_with_kind(dir: &Path, kind: &str) -> Vec<wefton_state_ports::store::StoredRecord> {
    project_store(dir)
        .list("messages", &|_| true)
        .unwrap()
        .into_iter()
        .filter(|message| body_kind(message).as_deref() == Some(kind))
        .collect()
}

fn messages_to(dir: &Path, to: &str) -> Vec<wefton_state_ports::store::StoredRecord> {
    project_store(dir)
        .list("messages", &|_| true)
        .unwrap()
        .into_iter()
        .filter(|message| message.fields.get("to") == Some(&text(to)))
        .collect()
}

fn audit_data(dir: &Path, action: &str, kind: &str) -> Vec<serde_json::Value> {
    std::fs::read_to_string(dir.join("audit.log"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .filter(|event: &serde_json::Value| {
            event["action"] == action && event["data"]["kind"] == kind
        })
        .collect()
}

fn drive_fail_round(dir: &Path, task: &str, reviewer: &str, revision: u64) -> String {
    report(dir, task, revision, &format!("report revision {revision}"));
    let assigned = assign(dir, task, reviewer);
    let request = assigned["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    let failed = record_ok(dir, task, reviewer, "FAIL", &request);
    assert_eq!(failed["reworkRound"], revision);
    request
}

fn production_messages(
    dir: &Path,
) -> (
    wefton_feature_ports::compose::ServiceGraph,
    std::sync::Arc<dyn wefton_feature_ports::messages::MessageService>,
    std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
) {
    use std::sync::Arc;
    use wefton_state_ports::store::StatePorts;

    let root = dir.to_path_buf();
    let filesystem =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&root).unwrap());
    let credentials =
        wefton_host_state::signin_store::host_credential_store(&root, vec![]).unwrap();
    let store = open_file_store(wefton_storage::st_store::FileStoreOptions {
        dir: root.clone(),
        lock_timeout: std::time::Duration::from_secs(10),
        max_cache_bytes: 0,
    });
    let audit = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: root.join("audit.log"),
            lock_timeout: std::time::Duration::from_secs(10),
            max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
        },
    );
    let state: Arc<dyn StatePorts> = Arc::new(wefton_storage::st_store::storage_state_ports(
        store,
        audit,
        Box::new(filesystem.as_ref().clone()),
        Box::new(credentials),
    ));
    let clock: Arc<dyn wefton_execution_ports::clock::ClockPort> =
        Arc::new(wefton_process::clock::NativeClock);
    let agents: Arc<dyn wefton_feature_ports::agents::AgentService> = Arc::new(
        wefton_agents::agent_registry::agent_registry(state.clone(), clock.clone()),
    );
    let graph = wefton_feature_ports::compose::service_graph_with_profile(
        1,
        wefton_feature_ports::compose::ServiceGraphProfile::N01,
    )
    .unwrap();
    let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    let review: Arc<dyn wefton_feature_ports::review::ReviewService> = handles.clone();
    let tokens: Arc<dyn wefton_feature_ports::usage_reading::TokenSource> = handles.clone();
    let tasks = wefton_messages::task_lifecycle::task_lifecycle(
        state.clone(),
        agents.clone(),
        review.clone(),
        clock.clone(),
    );
    let sender_tasks = wefton_messages::task_lifecycle::task_lifecycle(
        state.clone(),
        agents.clone(),
        review,
        clock.clone(),
    );
    let sender = wefton_messages::msg_send::message_sender(
        state.clone(),
        agents.clone(),
        sender_tasks,
        clock.clone(),
    );
    let query = wefton_messages::msg_query::message_query(state.clone(), agents.clone(), tokens);
    let waiter = wefton_messages::wait_events::event_waiter(
        state.clone(),
        agents.clone(),
        query.clone(),
        clock.clone(),
    );
    let journal =
        wefton_messages::tasks_messages::recovery_journal::recovery_journal(state.clone());
    let failures =
        wefton_messages::msg_failures::message_failures_store(state.clone(), clock.clone());
    let settlement = wefton_messages::tasks_messages::recovery_settlement::recovery_settlement(
        state.clone(),
        journal,
        failures,
    );
    let facade = wefton_messages::message_service::message_service_facade(
        sender, query, tasks, waiter, settlement, agents,
    );
    let service: Arc<dyn wefton_feature_ports::messages::MessageService> = Arc::new(facade);
    (graph, service, state)
}

fn direct_input(
    to: &str,
    kind: Option<&str>,
    reason: Option<&str>,
    task: Option<&str>,
) -> EnvelopeInput {
    let mut body = std::collections::BTreeMap::from([
        ("text".to_string(), text("direct notice")),
        ("taskId".to_string(), task.map_or(JsonValue::Null, text)),
        ("hops".to_string(), number(0)),
    ]);
    if let Some(kind) = kind {
        body.insert("kind".to_string(), text(kind));
    }
    if let Some(reason) = reason {
        body.insert("reason".to_string(), text(reason));
    }
    EnvelopeInput {
        project_id: PROJECT.to_string(),
        from: REVIEWER.to_string(),
        to: to.to_string(),
        message_type: MessageType::Blocker,
        body,
        idempotency_key: format!("direct:{to}:{}", kind.unwrap_or("nokind")),
        task_id: task.map(str::to_string),
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: Some(false),
        message_id: None,
        context_policy: None,
    }
}

#[test]
fn b2d_wake_routine_cycle_sends_no_user_notice() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(5), &[(TASK_A1, None)]);
    let first = assign(&dir, TASK_A1, REVIEWER);
    let request = first["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    record_ok(&dir, TASK_A1, REVIEWER, "FAIL", &request);
    drive_fail_round(&dir, TASK_A1, REVIEWER, 2);
    drive_fail_round(&dir, TASK_A1, REVIEWER, 3);
    report(&dir, TASK_A1, 4, "report revision 4");
    let assigned = assign(&dir, TASK_A1, REVIEWER);
    let request4 = assigned["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    record_ok(&dir, TASK_A1, REVIEWER, "FAIL", &request4);
    record_ok(&dir, TASK_A1, REVIEWER, "FAIL", &request4);
    report(&dir, TASK_A1, 5, "report revision 5");
    let rerouted = assign(&dir, TASK_A1, REVIEWER);
    assert_eq!(
        rerouted["reviewerAgentId"].as_str().unwrap(),
        FRESH,
        "the round-4 review must go to the stored takeover reviewer"
    );
    let request5 = rerouted["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    let passed = record_ok(&dir, TASK_A1, FRESH, "PASS", &request5);
    assert_eq!(passed["reworkLimitReached"], false);
    let loop_record = project_store(&dir)
        .get("review_fix_loops", TASK_A1)
        .unwrap()
        .unwrap();
    assert_eq!(loop_record.fields.get("status"), Some(&text("passed")));

    let all: Vec<_> = project_store(&dir).list("messages", &|_| true).unwrap();
    let to_user: Vec<_> = all
        .iter()
        .filter(|message| {
            message.fields.get("to") == Some(&text(LEADER))
                || message.fields.get("to") == Some(&text(OWNER))
        })
        .collect();
    assert!(
        to_user.is_empty(),
        "no user notice may reach LEADER or OWNER on a routine cycle: {to_user:?}"
    );
    for kind in ["stronger_pair", "owner_notice", "rework_limit"] {
        assert!(
            messages_with_kind(&dir, kind).is_empty(),
            "no {kind} message on a routine cycle"
        );
    }
    let audited = audit_data(&dir, "notice.audited", "stronger_pair");
    assert_eq!(
        audited.len(),
        1,
        "exactly one notice.audited line for the stronger_pair handoff"
    );
    let rows = project_store(&dir).list("notice-audit", &|_| true).unwrap();
    assert_eq!(rows.len(), 1, "exactly one notice-audit row");
}

#[test]
fn b2d_wake_notice_routed_to_task_owner() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(1), &[(TASK_A2, Some(&format!("agent:{OWNER}")))]);
    let first = assign(&dir, TASK_A2, REVIEWER);
    let request = first["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    record_ok(&dir, TASK_A2, REVIEWER, "FAIL", &request);
    report(&dir, TASK_A2, 2, "corrected the file");
    let second = assign(&dir, TASK_A2, REVIEWER);
    let request2 = second["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    let failed = record_ok(&dir, TASK_A2, REVIEWER, "FAIL", &request2);
    assert_eq!(failed["reworkLimitReached"], true);

    // One leader message: the loop closes silently because the route already
    // told the leader about this limited FAIL.
    assert_eq!(
        messages_with_kind(&dir, "owner_notice").len(),
        0,
        "no second notice at the limit"
    );
    let limits = messages_with_kind(&dir, "rework_limit");
    assert_eq!(limits.len(), 1, "one rework_limit at the limit");
    assert_eq!(limits[0].fields["to"], text(OWNER));
    assert!(
        messages_to(&dir, LEADER).is_empty(),
        "neither user notice may go to the requester LEADER"
    );
}

#[test]
fn wp_n3_unknown_kind_reaches_user() {
    let (_root, dir) = setup_dir();
    seed_project(
        &dir,
        Some(5),
        &[(TASK_DIRECT, Some(&format!("agent:{OWNER}")))],
    );
    let (_graph, service, state) = production_messages(&dir);
    let bound = state
        .project_store(PROJECT)
        .expect("audit-bound project store");
    let shapes: &[&[(&str, &str)]] = &[
        &[],
        &[("inReplyTo", "msg_1")],
        &[
            ("summary", "s"),
            ("reportedArtifacts", "a"),
            ("reportedChecks", "c"),
            ("reworkRound", "1"),
        ],
        &[("reason", "budget_exhausted")],
        &[("reason", "auth_failed")],
        &[("reason", "cli_outdated")],
        &[("text", "review waiting: no reviewer seat of another vendor")],
    ];
    for (index, shape) in shapes.iter().enumerate() {
        let mut input = direct_input(LEADER, Some("b2d_unlisted_kind"), None, Some(TASK_DIRECT));
        input.idempotency_key = format!("unknown-kind:{index}");
        for (key, value) in *shape {
            input.body.insert((*key).into(), text(value));
        }
        let outcome =
            wefton_feature_ports::notice_policy::send_notice(service.as_ref(), bound, input)
                .expect("unknown kinds reach the user");
        let to = match outcome {
            wefton_feature_ports::notice_policy::NoticeOutcome::Sent { to } => to,
            other => panic!("unknown kind must send, got {other:?}"),
        };
        assert_eq!(
            to, OWNER,
            "an unknown kind reaches the task owner, shape {index}"
        );
    }
}

#[test]
fn wp_n4_work_recipient_untouched() {
    let (_root, dir) = setup_dir();
    seed_project(
        &dir,
        Some(5),
        &[(TASK_DIRECT, Some(&format!("agent:{OWNER}")))],
    );
    let (_graph, service, state) = production_messages(&dir);
    let bound = state
        .project_store(PROJECT)
        .expect("audit-bound project store");
    let outcome = wefton_feature_ports::notice_policy::send_notice(
        service.as_ref(),
        bound,
        direct_input(AUTHOR, Some("rework_request"), None, Some(TASK_DIRECT)),
    )
    .expect("work passes through");
    let to = match outcome {
        wefton_feature_ports::notice_policy::NoticeOutcome::Sent { to } => to,
        other => panic!("work must send, got {other:?}"),
    };
    assert_eq!(
        to, AUTHOR,
        "owner_recipient must never rewrite a Work recipient"
    );
}

#[test]
fn repeated_user_notice_keeps_its_original_envelope_after_archive() {
    use wefton_feature_ports::notice_policy::{NoticeOutcome, send_notice};
    let (_root, dir) = setup_dir();
    seed_project(
        &dir,
        Some(5),
        &[(TASK_DIRECT, Some(&format!("agent:{OWNER}")))],
    );
    let (_graph, service, state) = production_messages(&dir);
    let store = state.project_store(PROJECT).unwrap();
    let mut input = direct_input(LEADER, Some("owner_notice"), None, Some(TASK_DIRECT));
    input.message_id = Some("msg_11111111111111111111111111111111".into());
    assert_eq!(
        send_notice(service.as_ref(), store, input.clone()).unwrap(),
        NoticeOutcome::Sent { to: OWNER.into() },
    );
    let id = input.message_id.take().unwrap();
    let mut first = store.get("messages", &id).unwrap().unwrap();
    first
        .fields
        .insert("queued_at".into(), text("2020-01-01T00:00:00.000Z"));
    store
        .insert(
            "messages-archive",
            &InsertRecord {
                id: id.clone(),
                fields: first.fields.clone(),
            },
        )
        .unwrap();
    store.delete("messages", &id, Some(first.version)).unwrap();

    input.from = AUTHOR.into();
    input
        .body
        .insert("text".into(), text("A later description."));
    assert_eq!(
        send_notice(service.as_ref(), store, input).unwrap(),
        NoticeOutcome::AlreadySent,
    );
    let key = first.fields.get("idempotency_key").unwrap();
    let JsonValue::String(key) = key else {
        panic!("notice key missing");
    };
    assert!(
        store
            .find_by_fields("messages", &[("idempotency_key", key)])
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store.get("messages-archive", &id).unwrap().unwrap().fields,
        first.fields
    );
}

#[test]
fn work_notice_keeps_the_idempotency_conflict_and_user_notice_keeps_id_conflict() {
    use wefton_feature_ports::notice_policy::send_notice;
    let (_root, dir) = setup_dir();
    seed_project(
        &dir,
        Some(5),
        &[(TASK_DIRECT, Some(&format!("agent:{OWNER}")))],
    );
    let (_graph, service, state) = production_messages(&dir);
    let store = state.project_store(PROJECT).unwrap();
    let mut input = direct_input(AUTHOR, Some("rework_request"), None, Some(TASK_DIRECT));
    input.message_id = Some("msg_11111111111111111111111111111111".into());
    send_notice(service.as_ref(), store, input.clone()).unwrap();
    input
        .body
        .insert("text".into(), text("A later instruction."));
    let error = send_notice(service.as_ref(), store, input.clone()).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details.get("reason"),
        Some(&text("idempotency_key_reused"))
    );

    input.body.insert("kind".into(), text("owner_notice"));
    input.idempotency_key = "new-user-notice".into();
    let error = send_notice(service.as_ref(), store, input).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details.get("reason"),
        Some(&text("message_id_reused"))
    );
}

#[test]
fn wp_n6_human_owner_goes_to_leader() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(5), &[(TASK_DIRECT, Some("human:operator"))]);
    let (_graph, service, state) = production_messages(&dir);
    let bound = state
        .project_store(PROJECT)
        .expect("audit-bound project store");
    let outcome = wefton_feature_ports::notice_policy::send_notice(
        service.as_ref(),
        bound,
        direct_input(
            LEADER,
            Some("owner_notice"),
            Some("max_rounds_reached"),
            Some(TASK_DIRECT),
        ),
    )
    .expect("human owners resolve to a leader");
    let to = match outcome {
        wefton_feature_ports::notice_policy::NoticeOutcome::Sent { to } => to,
        other => panic!("user notice must send, got {other:?}"),
    };
    assert_eq!(
        to, OWNER,
        "a human creator resolves to the first live leader-role agent in sorted id order"
    );
}

#[test]
fn wp_n7_retired_owner_falls_back() {
    let (_root, dir) = setup_dir();
    seed_project(
        &dir,
        Some(5),
        &[(TASK_DIRECT, Some(&format!("agent:{OWNER}")))],
    );
    project_store(&dir)
        .update("agents", OWNER, None, &mut |row| {
            row.fields.insert("status".into(), text("RETIRED"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let (_graph, service, state) = production_messages(&dir);
    let bound = state
        .project_store(PROJECT)
        .expect("audit-bound project store");
    let outcome = wefton_feature_ports::notice_policy::send_notice(
        service.as_ref(),
        bound,
        direct_input(
            LEADER,
            Some("owner_notice"),
            Some("max_rounds_reached"),
            Some(TASK_DIRECT),
        ),
    )
    .expect("retired owners fall back");
    let to = match outcome {
        wefton_feature_ports::notice_policy::NoticeOutcome::Sent { to } => to,
        other => panic!("user notice must send, got {other:?}"),
    };
    assert_eq!(
        to, LEADER,
        "a retired creator falls back to the caller's recipient"
    );
}

#[test]
fn wp_n8_store_read_error_sends_nothing() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(1), &[(TASK_N8, Some(&format!("agent:{OWNER}")))]);
    let first = assign(&dir, TASK_N8, REVIEWER);
    let request = first["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    record_ok(&dir, TASK_N8, REVIEWER, "FAIL", &request);
    report(&dir, TASK_N8, 2, "corrected the file");
    let second = assign(&dir, TASK_N8, REVIEWER);
    let request2 = second["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    let db =
        rusqlite::Connection::open(dir.join("projects").join(PROJECT).join("wefton.db")).unwrap();
    db.execute(
        "UPDATE records SET protected_pending = 'unreadable' WHERE collection = 'agents' AND id = ?1",
        [OWNER],
    )
    .unwrap();
    drop(db);
    let store = project_store(&dir);
    assert!(
        store.get("agents", OWNER).is_err(),
        "owner point read fails"
    );
    assert_eq!(
        store.list("agents", &|_| true).unwrap().len(),
        5,
        "the real message roster still loads all agents"
    );
    let output = record(&dir, TASK_N8, REVIEWER, "FAIL", &request2);
    assert!(
        !output.status.success(),
        "an unreadable owner row must fail the record: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        messages_with_kind(&dir, "rework_limit").is_empty(),
        "no rework_limit may be sent when the owner cannot be read"
    );
    assert!(
        messages_with_kind(&dir, "owner_notice").is_empty(),
        "no owner_notice may be sent when the owner cannot be read"
    );
    let task = project_store(&dir).get("tasks", TASK_N8).unwrap().unwrap();
    assert_ne!(
        task.fields.get("reworkLimitReached"),
        Some(&JsonValue::Bool(true)),
        "the verdict is not recorded without its notice"
    );
}

#[test]
fn wp_n10_audit_replay_writes_once() {
    let (_root, dir) = setup_dir();
    seed_project(
        &dir,
        Some(5),
        &[(TASK_DIRECT, Some(&format!("agent:{OWNER}")))],
    );
    let (_graph, service, state) = production_messages(&dir);
    let bound = state
        .project_store(PROJECT)
        .expect("audit-bound project store");
    let store = project_store(&dir);
    let input = || direct_input(LEADER, Some("stronger_pair"), None, Some(TASK_DIRECT));
    let first = wefton_feature_ports::notice_policy::send_notice(service.as_ref(), bound, input())
        .expect("first audit writes");
    assert!(
        matches!(
            first,
            wefton_feature_ports::notice_policy::NoticeOutcome::Audited { duplicate: false }
        ),
        "first call audits, got {first:?}"
    );
    let second = wefton_feature_ports::notice_policy::send_notice(service.as_ref(), bound, input())
        .expect("replay is a duplicate");
    assert!(
        matches!(
            second,
            wefton_feature_ports::notice_policy::NoticeOutcome::Audited { duplicate: true }
        ),
        "replay must report duplicate, got {second:?}"
    );
    assert!(
        messages_with_kind(&dir, "stronger_pair").is_empty(),
        "replay must send nothing"
    );
    assert_eq!(
        store.list("notice-audit", &|_| true).unwrap().len(),
        1,
        "exactly one notice-audit row"
    );
    assert_eq!(
        audit_data(&dir, "notice.audited", "stronger_pair").len(),
        1,
        "exactly one notice.audited line"
    );
}

#[test]
fn wp_n11_audit_commit_error_sends_nothing() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(5), &[(TASK_N11, None)]);
    let first = assign(&dir, TASK_N11, REVIEWER);
    let request = first["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    record_ok(&dir, TASK_N11, REVIEWER, "FAIL", &request);
    drive_fail_round(&dir, TASK_N11, REVIEWER, 2);
    drive_fail_round(&dir, TASK_N11, REVIEWER, 3);
    report(&dir, TASK_N11, 4, "report revision 4");
    let assigned = assign(&dir, TASK_N11, REVIEWER);
    let request4 = assigned["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    let db =
        rusqlite::Connection::open(dir.join("projects").join(PROJECT).join("wefton.db")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER b2d_fail_notice_audit BEFORE INSERT ON records \
         WHEN NEW.collection = 'notice-audit' \
         BEGIN SELECT RAISE(ABORT, 'b2d injected audit failure'); END;",
    )
    .unwrap();
    drop(db);
    let output = record(&dir, TASK_N11, REVIEWER, "FAIL", &request4);
    assert!(
        !output.status.success(),
        "a failed audit commit must fail the record: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        messages_with_kind(&dir, "stronger_pair").is_empty(),
        "a failed audit commit must send no stronger_pair"
    );
    assert!(
        project_store(&dir)
            .list("notice-audit", &|_| true)
            .unwrap()
            .is_empty(),
        "no notice-audit row may be written"
    );
    assert!(
        audit_data(&dir, "notice.audited", "stronger_pair").is_empty(),
        "no notice.audited line may be written"
    );
    let round4: Vec<_> = messages_with_kind(&dir, "rework_request")
        .into_iter()
        .filter(|message| {
            message.fields.get("body").and_then(|body| match body {
                JsonValue::Object(body) => body.get("round"),
                _ => None,
            }) == Some(&number(4))
        })
        .collect();
    assert!(
        round4.is_empty(),
        "the verdict, its rework request and its notices go together"
    );
}

fn wake_body(kind: &str, reason: Option<&str>) -> std::collections::BTreeMap<String, JsonValue> {
    let mut body = std::collections::BTreeMap::from([
        ("text".to_string(), text("notice")),
        ("kind".to_string(), text(kind)),
        ("taskId".to_string(), text("task-b2d")),
    ]);
    if let Some(reason) = reason {
        body.insert("reason".to_string(), text(reason));
    }
    body
}

#[test]
fn wp_w2_audit_kind_row_stays_queued() {
    let install = awake::install();
    let store = install.project_store();
    let agent = "agent_b2d00000000000000000000000000001";
    awake::insert_agent(store, &install.repo, agent, "worker", &[]);
    awake::insert_message(
        store,
        "msg_b2d00000000000000000000000000001",
        "agent:other",
        agent,
        "INFO",
        wake_body("stronger_pair", None),
        1,
        None,
    );
    let service = awake::runner_service(&install, awake::wake_config(&install, 8, 20), None);
    awake::run_once(&service).expect("round runs");
    assert_eq!(
        awake::shared()
            .sends
            .load(std::sync::atomic::Ordering::SeqCst),
        0,
        "an Audit-route kind starts no turn"
    );
    assert_eq!(
        awake::message_delivery(store, "msg_b2d00000000000000000000000000001"),
        "QUEUED"
    );
}

#[test]
fn real_iso_wp_w3_user_notice_starts_owner_turn() {
    let install = awake::install();
    let store = install.project_store();
    let agent = "agent_b2d00000000000000000000000000002";
    awake::insert_agent(store, &install.repo, agent, "worker", &[]);
    awake::insert_message(
        store,
        "msg_b2d00000000000000000000000000002",
        "human:test",
        agent,
        "BLOCKER",
        wake_body("owner_notice", Some("max_rounds_reached")),
        1,
        None,
    );
    let service = awake::runner_service(&install, awake::wake_config(&install, 8, 20), None);
    awake::run_once(&service).expect("round runs");
    assert_eq!(
        awake::shared()
            .sends
            .load(std::sync::atomic::Ordering::SeqCst),
        1,
        "a User-route BLOCKER starts the owner turn"
    );
    assert_eq!(
        awake::shared().sent_agents.lock().unwrap().as_slice(),
        [agent],
    );
    assert_eq!(
        awake::message_delivery(store, "msg_b2d00000000000000000000000000002"),
        "ACKNOWLEDGED"
    );
}

#[test]
fn real_iso_wp_w4_host_poll_skips_audit_kind() {
    use wefton_feature_ports::sessions::{SessionHostRequest, SessionService};
    let install = awake::install();
    let store = install.project_store();
    let agent = "agent_b2d00000000000000000000000000003";
    awake::insert_agent(store, &install.repo, agent, "worker", &[]);
    let mut first_body = std::collections::BTreeMap::new();
    first_body.insert("text".to_string(), text("first"));
    awake::insert_message(
        store,
        "msg_b2d000000000000000000000000000011",
        "human:test",
        agent,
        "TASK_ASSIGN",
        first_body,
        1,
        None,
    );
    awake::insert_message(
        store,
        "msg_b2d000000000000000000000000000012",
        "agent:other",
        agent,
        "INFO",
        wake_body("stronger_pair", None),
        2,
        None,
    );
    let request = SessionHostRequest {
        agent: agent.into(),
        project: Some(awake::PROJECT.into()),
        write: true,
        actor: Some("human:test".into()),
        model: None,
        effort: None,
        poll_ms: Some(200),
        max_hops: Some(2),
        idle_exit_ms: None,
        instructions: None,
        no_instructions: false,
        once: false,
        fresh: false,
        context: None,
        ignore_quota: false,
        operation_budget_ms: Some(60_000),
        run_id: None,
        data_dir: None,
    };
    install.set.handles().run_host(&request).expect("host runs");
    let sent = awake::shared().sent_messages.lock().unwrap().clone();
    assert_eq!(
        sent,
        ["msg_b2d000000000000000000000000000011".to_string()],
        "the host handles the actionable message and skips the Audit kind: {sent:?}"
    );
    assert_eq!(
        awake::message_delivery(store, "msg_b2d000000000000000000000000000012"),
        "QUEUED"
    );
    assert!(
        awake::settled_reply(store, "msg_b2d000000000000000000000000000011"),
        "first reply settled"
    );
}
