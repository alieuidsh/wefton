//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::stall_zero::*;
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::stall_zero::{CONSUMPTION, DispatchLedger, decode, insert, read};
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

const PROJECT: &str = "project_00000000000000000000000000000001";

fn store(dir: &Path) -> FileStore {
    open_file_store(FileStoreOptions {
        dir: dir.into(),
        lock_timeout: Duration::from_secs(5),
        max_cache_bytes: 0,
    })
}

fn seed(store: &dyn StorePort, collection: &str, id: &str, data: serde_json::Value) {
    let JsonValue::Object(fields) =
        wefton_storage::st_state_files::parse_json_text(&data.to_string()).unwrap()
    else {
        panic!("expected object");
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
}

struct Fixture {
    root: tempfile::TempDir,
    store: FileStore,
    now: u64,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        seed(
            &store(root.path()),
            "projects",
            PROJECT,
            serde_json::json!({
                "name": "Result fixture",
                "openedBy": "human:test",
                "createdAt": "2025-01-01T00:00:00.000Z",
                "policy": {},
            }),
        );
        let scoped = store(&root.path().join("projects").join(PROJECT));
        Self {
            root,
            store: scoped,
            now: u64::try_from(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_millis(),
            )
            .unwrap(),
        }
    }

    fn result(&self, id: &str, minutes_ago: u64) {
        let row = PendingConsumptionV1 {
            result_id: id.into(),
            project: PROJECT.into(),
            task_id: "task-fixture".into(),
            kind: ResultKind::Report,
            revision: 1,
            recorded_at: self.now - minutes_ago * 60_000,
            leader_role: "leader".into(),
            disposition: None,
            actor: None,
            decided_at: None,
            reason: None,
        };
        self.store
            .commit_batch(&[insert(CONSUMPTION, id, &row).unwrap()])
            .unwrap();
    }

    fn run(&self, actor: &str, args: &[&str]) -> Output {
        crate::harness::ext::wefton_command()
            .env_clear()
            .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
            .env("PATH", "/usr/bin:/bin")
            .args(args)
            .args(["--project", PROJECT, "--actor", actor, "--data-dir"])
            .arg(self.root.path())
            .output()
            .unwrap()
    }

    fn task(&self, actor: &str, args: &[&str]) -> Output {
        crate::harness::ext::wefton_command()
            .env_clear()
            .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
            .env("PATH", "/usr/bin:/bin")
            .arg("task")
            .args(args)
            .args(["--actor", actor, "--data-dir"])
            .arg(self.root.path())
            .output()
            .unwrap()
    }

    fn ack(&self, actor: &str, id: &str, disposition: &str) -> Output {
        self.run(
            actor,
            &[
                "result",
                "ack",
                "--result",
                id,
                "--disposition",
                disposition,
                "--reason",
                "test decision",
            ],
        )
    }
}

fn ok(output: Output) -> Output {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

#[test]
fn stall_zero_results_ack_is_authorized_idempotent_and_preserves_recorded_time() {
    let fixture = Fixture::new();
    fixture.result("result-1", 16);
    let before = fixture.store.get(CONSUMPTION, "result-1").unwrap().unwrap();
    assert!(
        !fixture
            .ack("agent:unrelated", "result-1", "reviewed")
            .status
            .success()
    );
    let denied = fixture.ack("human:other", "result-1", "reviewed");
    assert!(!denied.status.success());
    let error = String::from_utf8_lossy(&denied.stderr);
    assert!(error.contains("result acknowledgement requires"), "{error}");
    assert!(error.contains("結果確認需要"), "{error}");
    assert!(error.contains("result_ack_forbidden"), "{error}");
    assert_eq!(
        fixture.store.get(CONSUMPTION, "result-1").unwrap(),
        Some(before.clone())
    );
    let accepted = ok(fixture.ack("human:test", "result-1", "deferred"));
    let message = String::from_utf8_lossy(&accepted.stdout);
    assert!(message.contains("acknowledged"), "{message}");
    assert!(message.contains("結果已確認"), "{message}");
    assert!(message.contains("result_acknowledged"), "{message}");
    let deferred: PendingConsumptionV1 = read(&fixture.store, CONSUMPTION, "result-1")
        .unwrap()
        .unwrap();
    assert_eq!(deferred.disposition, Some(ResultDisposition::Deferred));
    assert_eq!(
        deferred.recorded_at,
        decode::<PendingConsumptionV1>(&before).unwrap().recorded_at
    );
    ok(fixture.ack("human:test", "result-1", "reviewed"));
    let reviewed = fixture.store.get(CONSUMPTION, "result-1").unwrap().unwrap();
    assert_eq!(
        decode::<PendingConsumptionV1>(&reviewed)
            .unwrap()
            .disposition,
        Some(ResultDisposition::Reviewed)
    );
    ok(fixture.ack("human:test", "result-1", "reviewed"));
    assert_eq!(
        fixture.store.get(CONSUMPTION, "result-1").unwrap(),
        Some(reviewed)
    );
}

#[test]
fn stall_zero_results_sweep_replays_no_duplicate_and_board_lists_idle_seat() {
    let fixture = Fixture::new();
    fixture.result("not-due", 1);
    fixture.result("due", 16);
    fixture.result("reviewed", 46);
    ok(fixture.ack("human:test", "reviewed", "reviewed"));
    seed(
        &fixture.store,
        "agents",
        "agent-idle",
        serde_json::json!({
            "projectId": PROJECT, "status": "IDLE", "role": "worker",
            "createdAt": "2025-01-01T00:00:00.000Z",
        }),
    );
    let ledger = DispatchLedger::new(&fixture.store, PROJECT);
    for _ in 0..2 {
        ok(fixture.run("human:test", &["runner", "run", "--once"]));
        let events: Vec<_> = ledger
            .read_events(0, ledger.event_head().unwrap(), "human:test", true)
            .unwrap()
            .into_iter()
            .filter(|event| event.result_id.is_some())
            .collect();
        assert_eq!(events.len(), 1, "{events:?}");
        let event = &events[0];
        assert_eq!(event.kind, ProjectEventKind::OwnerEscalation);
        assert_eq!(event.event_id, "consumption:due:1");
        assert_eq!(event.result_id.as_deref(), Some("due"));
        assert!(event.audience.owner);
        assert!(event.audience.principals.is_empty());
    }
    let text = ok(fixture.run("human:test", &["runner", "status"]));
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(
        text.contains("runner_supervision") && text.contains("監督狀態"),
        "{text}"
    );
    assert!(
        text.contains("runner_pending") && text.contains("待處理"),
        "{text}"
    );
    let output = ok(fixture.run("human:test", &["runner", "status", "--json"]));
    let outsider = ok(fixture.run("human:unrelated", &["runner", "status", "--json"]));
    let outsider: serde_json::Value = serde_json::from_slice(&outsider.stdout).unwrap();
    assert!(outsider.get("board").is_none());
    let status: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(status["daemon"].is_null());
    let board = &status["board"];
    let expected_health = if cfg!(feature = "stall-zero-b") {
        "degraded"
    } else {
        "unmanaged"
    };
    assert_eq!(board["supervision"], expected_health);
    assert_eq!(board["agents"][0]["agent"], "agent-idle");
    assert_eq!(board["agents"][0]["state"], "idle");
    assert!(board["agents"][0]["last_activity_at"].is_null());
    assert!(board["agents"][0]["state_age_ms"].is_null());
    assert!(
        board["unresolved_escalations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["event_id"] == "consumption:due:1")
    );
    seed(
        &fixture.store,
        "agents",
        "agent-timeout",
        serde_json::json!({
            "projectId": PROJECT, "status": "BUSY", "role": "worker",
            "createdAt": "2025-01-01T00:00:00.000Z",
        }),
    );
    let timeout_ledger = DispatchLedger::new(&fixture.store, PROJECT);
    timeout_ledger
        .reserve(
            DispatchV1 {
                project: PROJECT.into(),
                dispatch_id: "timeout-board".into(),
                request_id: "request-timeout-board".into(),
                intent_digest: "timeout-board".into(),
                requester: "human:test".into(),
                target: "agent-timeout".into(),
                task_id: None,
                message_id: None,
                run_id: Some("run-timeout-board".into()),
                model: None,
                effort: None,
                parent_id: None,
                origin: DispatchOrigin::SessionRun,
                grant_requirement: None,
                created_at: fixture.now - 1_000,
                admit_by: fixture.now - 1_000 + ADMISSION_MAX_MS,
                generation: 1,
                phase: DispatchPhase::Queued,
            },
            Vec::new(),
        )
        .unwrap();
    timeout_ledger
        .compare_and_swap(
            "timeout-board",
            1,
            &mut |snapshot| {
                snapshot.dispatch.phase = DispatchPhase::Running;
                snapshot.started_at = Some(fixture.now - 1_000);
                Ok(())
            },
            Vec::new(),
        )
        .unwrap();
    timeout_ledger
        .stage_timeout(
            "timeout-board",
            1,
            TurnEndEvidenceV1 {
                agent: Some("agent-timeout".into()),
                turn_id: None,
                ended_at: fixture.now - 1_000,
                observed_at: fixture.now,
                class: EndClass::TimedOut,
                reason: "timeout_stall".into(),
                need: None,
                cleanup: None,
                reply_ref: None,
                result_ref: None,
                turn_outcome: None,
            },
        )
        .unwrap();
    let output = ok(fixture.run("human:test", &["runner", "status", "--json"]));
    let status: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let timeout_agent = status["board"]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["agent"] == "agent-timeout")
        .expect("timeout agent missing from board");
    let next_steps = timeout_agent["next_steps"].as_array().unwrap();
    assert!(
        next_steps.iter().any(|step| {
            step.as_str().is_some_and(|step| {
                step.contains("Await fenced timeout settlement")
                    && step.contains("請等待圍欄逾時結算")
            })
        }),
        "{next_steps:?}"
    );

    let stalled_since = fixture.now - 200 * 60_000;
    seed(
        &fixture.store,
        "agents",
        "agent-stalled",
        serde_json::json!({
            "projectId": PROJECT, "status": "BUSY", "role": "worker",
            "createdAt": "2025-01-01T00:00:00.000Z",
        }),
    );
    timeout_ledger
        .reserve(
            DispatchV1 {
                project: PROJECT.into(),
                dispatch_id: "stalled-board".into(),
                request_id: "request-stalled-board".into(),
                intent_digest: "stalled-board".into(),
                requester: "human:test".into(),
                target: "agent-stalled".into(),
                task_id: None,
                message_id: None,
                run_id: Some("run-stalled-board".into()),
                model: None,
                effort: None,
                parent_id: None,
                origin: DispatchOrigin::SessionRun,
                grant_requirement: None,
                created_at: stalled_since,
                admit_by: stalled_since + ADMISSION_MAX_MS,
                generation: 1,
                phase: DispatchPhase::Queued,
            },
            Vec::new(),
        )
        .unwrap();
    timeout_ledger
        .compare_and_swap(
            "stalled-board",
            1,
            &mut |snapshot| {
                snapshot.dispatch.phase = DispatchPhase::Running;
                snapshot.started_at = Some(stalled_since);
                Ok(())
            },
            Vec::new(),
        )
        .unwrap();
    seed(
        &fixture.store,
        "runner-running",
        &format!("{PROJECT}:agent-stalled"),
        serde_json::json!({
            "project_id": PROJECT,
            "agent_id": "agent-stalled",
            "run_id": "run-stalled-board",
            "started_at": stalled_since,
            "last_activity_at": stalled_since,
        }),
    );
    let output = ok(fixture.run("human:test", &["runner", "status"]));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("stalled sessions:"), "{text}");
    assert!(
        text.contains("agent-stalled") && text.contains("min idle") && text.contains("分鐘未活動"),
        "{text}"
    );
}

#[test]
fn stall_zero_results_report_and_close_bind_the_produced_result() {
    let fixture = Fixture::new();
    seed(
        &fixture.store,
        "agents",
        "worker-1",
        serde_json::json!({
            "projectId":PROJECT,"role":"worker","runtimePluginId":"runtime","status":"IDLE",
            "createdAt":"2025-01-01T00:00:00.000Z","modelSelection":{"model":"route","effort":"route"},
        }),
    );
    seed(
        &fixture.store,
        "tasks",
        "report-real",
        serde_json::json!({
            "projectId":PROJECT,"state":"ASSIGNED","assignee":"worker-1",
        }),
    );
    let report = fixture.task(
        "agent:worker-1",
        &["report", "report-real", "--summary", "Finished"],
    );
    ok(report);
    let id = "report:report-real:1";
    let produced: PendingConsumptionV1 = read(&fixture.store, CONSUMPTION, id)
        .unwrap()
        .expect("production no-plan report must create a pending consumption record");
    assert_eq!(produced.kind, ResultKind::Report);
    assert_eq!(produced.revision, 1);
    assert!(produced.disposition.is_none());
    ok(fixture.task("human:test", &["close", "report-real"]));
    let closed: PendingConsumptionV1 = read(&fixture.store, CONSUMPTION, id).unwrap().unwrap();
    assert_eq!(closed.disposition, Some(ResultDisposition::Closed));
}
