//! The review timer's whole sweep in a real runner round: a dead turn's
//! draft records no verdict and the leader is told; a final answer is taken.
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use wefton_agents::runner_svc::timers::{TimerAlert, TimersConfig, VerdictRetry};
use wefton_agents::runner_svc::{RunnerRequest, run_runner_once, runner_service};
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::review::ReviewService;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort};

const PROJECT: &str = "project_70000000000000000000000000000007";
const TASK: &str = "task_70000000000000000000000000000007";
const REQ: &str = "req_r7_timer";
const REVIEWER: &str = "rev_r7";
const LEADER: &str = "lead_r7";
const QUEUED_AT: &str = "2026-01-01T00:00:00.000Z";
// 2026-01-01T00:00:00Z plus one hour: the request is due.
const NOW_MS: u64 = 1767225600000 + 3_600_000;

fn unsupported(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!("fixture: {reason}"),
        details: BTreeMap::new(),
    }
}

/// The review side as a recorder: the sweep's verdict read is the real one,
/// and every record lands here with the verdict it carried.
struct RecordingReview {
    state: Arc<dyn StatePorts>,
    calls: Mutex<Vec<(String, String, String)>>,
}

impl ReviewService for RecordingReview {
    fn assign(
        &self,
        _target_ref: &str,
    ) -> Result<wefton_feature_ports::review::ReviewAssignment, WeftonError> {
        Err(unsupported("assign"))
    }
    fn evidence(
        &self,
        _review_id: &str,
    ) -> Result<Vec<wefton_feature_ports::review::EvidenceRef>, WeftonError> {
        Err(unsupported("evidence"))
    }
    fn packet(
        &self,
        _review_id: &str,
    ) -> Result<wefton_feature_ports::review::ReviewPacket, WeftonError> {
        Err(unsupported("packet"))
    }
    fn verdict(
        &self,
        _review_id: &str,
    ) -> Result<wefton_feature_ports::review::Verdict, WeftonError> {
        Err(unsupported("verdict"))
    }
    fn assign_review(
        &self,
        _task_id: &str,
        _actor: &str,
        _reviewer_agent_id: &str,
        _focus: Option<&str>,
        _override_diversity: bool,
        _audit_of: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        Err(unsupported("assign_review"))
    }
    fn record_review(
        &self,
        task_id: &str,
        _actor: &str,
        reviewer_agent_id: &str,
        verdict: &str,
        summary: Option<&str>,
        request_message_id: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        self.calls.lock().unwrap().push((
            task_id.to_string(),
            verdict.to_string(),
            summary.unwrap_or_default().to_string(),
        ));
        let store = self.state.project_store(PROJECT)?;
        let row = store.get("tasks", task_id)?.ok_or_else(|| WeftonError {
            code: ErrorCode::NotFound,
            message: "fixture: task missing".into(),
            details: BTreeMap::new(),
        })?;
        let mut reviews = match row.fields.get("reviews") {
            Some(JsonValue::Array(reviews)) => reviews.clone(),
            _ => Vec::new(),
        };
        reviews.push(JsonValue::Object(BTreeMap::from([
            (
                "reviewerAgentId".into(),
                JsonValue::String(reviewer_agent_id.to_string()),
            ),
            (
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            ),
            ("verdict".into(), JsonValue::String(verdict.to_string())),
            (
                "request".into(),
                JsonValue::String(request_message_id.unwrap_or_default().to_string()),
            ),
        ])));
        store.update("tasks", task_id, None, &mut |record| {
            record
                .fields
                .insert("reviews".into(), JsonValue::Array(reviews.clone()));
            Ok(None)
        })?;
        Ok(JsonValue::Null)
    }
    fn run_task_checks(
        &self,
        _task_id: &str,
        _report_revision: Option<u64>,
        _log_dir: &std::path::Path,
        _check_names: &[String],
        _worktree_path: &std::path::Path,
    ) -> Result<JsonValue, WeftonError> {
        Err(unsupported("run_task_checks"))
    }
}

struct ProjectState(Arc<dyn StatePorts>);

impl StatePorts for ProjectState {
    fn store(&self) -> &dyn StorePort {
        self.0.project_store(PROJECT).unwrap()
    }
    fn project_store(&self, id: &str) -> Result<&dyn StorePort, WeftonError> {
        self.0.project_store(id)
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.0.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.0.filesystem()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.0.credentials()
    }
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn one_line(value: &str) -> String {
    value.to_string()
}

#[test]
fn rootfail_timer_sweep_skips_a_draft_tells_the_leader_and_takes_a_final() {
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};

    let fixture = tempfile::tempdir().unwrap();
    let data = fixture.path().to_path_buf();
    std::fs::create_dir(data.join("locks")).unwrap();
    let state: Arc<dyn StatePorts> = Arc::new(storage_state_ports(
        open_file_store(FileStoreOptions {
            dir: data.clone(),
            lock_timeout: Duration::from_secs(5),
            max_cache_bytes: 0,
        }),
        open_audit_log(AuditLogOptions {
            file: data.join("audit.log"),
            lock_timeout: Duration::from_secs(5),
            max_segment_bytes: 4096,
        }),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap()),
        Box::new(wefton_host_state::signin_store::host_credential_store(&data, vec![]).unwrap()),
    ));
    let context = GlobalContext {
        data_dir: data.clone(),
        data_source: "flag".into(),
        project: Some(PROJECT.into()),
        actor: Some("human:test".into()),
        json_output: true,
        platform: "linux".into(),
    };
    let factories = wefton::n01_service_factories();
    let services = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|error| panic!("compose runner: {:?}", error.cause));
    let execution = services.execution_inputs().unwrap();

    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    let project = state.project_store(PROJECT).unwrap();
    for (id, role) in [(REVIEWER, "reviewer"), (LEADER, "leader")] {
        project
            .insert(
                "agents",
                &InsertRecord {
                    id: id.into(),
                    fields: BTreeMap::from([
                        ("projectId".into(), text(PROJECT)),
                        ("role".into(), text(role)),
                        ("status".into(), text("IDLE")),
                    ]),
                },
            )
            .unwrap();
    }
    project
        .insert(
            "tasks",
            &InsertRecord {
                id: TASK.into(),
                fields: BTreeMap::from([
                    ("projectId".into(), text(PROJECT)),
                    ("state".into(), text("REPORTED")),
                    ("reviewRequestMessageId".into(), text(REQ)),
                    ("reviewerAgentId".into(), text(REVIEWER)),
                    (
                        "reportRevision".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                    ("creator".into(), text("human:test")),
                    ("description".into(), text("work")),
                ]),
            },
        )
        .unwrap();
    project
        .insert(
            "messages",
            &InsertRecord {
                id: REQ.into(),
                fields: BTreeMap::from([
                    ("message_id".into(), text(REQ)),
                    ("task_id".into(), text(TASK)),
                    ("from".into(), text(LEADER)),
                    ("to".into(), text(REVIEWER)),
                    ("queued_at".into(), text(QUEUED_AT)),
                    ("delivery_state".into(), text("ACKNOWLEDGED")),
                    (
                        "body".into(),
                        JsonValue::Object(BTreeMap::from([(
                            "kind".into(),
                            text("review_request"),
                        )])),
                    ),
                ]),
            },
        )
        .unwrap();
    let settled = |id: &str, reply: &str, early: bool| {
        project
            .insert(
                "settled-replies",
                &InsertRecord {
                    id: id.into(),
                    fields: BTreeMap::from([
                        ("project_id".into(), text(PROJECT)),
                        ("agent_id".into(), text(REVIEWER)),
                        ("message_id".into(), text(REQ)),
                        ("turn_id".into(), text("turn-draft")),
                        ("session_id".into(), text("session-draft")),
                        ("reply".into(), text(reply)),
                        ("early".into(), JsonValue::Bool(early)),
                        (
                            "addressed_message_ids".into(),
                            JsonValue::Array(vec![text(REQ)]),
                        ),
                    ]),
                },
            )
            .unwrap();
    };
    // A dead turn's draft, settled the way production settles it.
    settled(
        "reply:draft",
        &format!("VERDICT PASS {TASK}: draft of a dead turn"),
        true,
    );

    let review = Arc::new(RecordingReview {
        state: state.clone(),
        calls: Mutex::new(Vec::new()),
    });
    let alerts: Arc<Mutex<Vec<TimerAlert>>> = Arc::new(Mutex::new(Vec::new()));
    let send_alerts = alerts.clone();
    let retry_state = state.clone();
    let retry_review = review.clone();
    let clock = Arc::new(crate::harness::lock_loss_support::FixedClock::default());
    let tick = clock.clone();
    clock
        .millis
        .store(NOW_MS, std::sync::atomic::Ordering::SeqCst);
    let runner = runner_service(
        Arc::new(ProjectState(state.clone())),
        execution.backend.clone(),
        services.handles(),
        clock,
        execution.probe.clone(),
        Arc::new(wefton_process::native_runner_host(None).unwrap()),
        execution.process.clone(),
    )
    .without_maintenance()
    .with_timers(TimersConfig {
        first_minutes: 15,
        repeat_cap_minutes: 120,
        send: Arc::new(move |alert: &TimerAlert| {
            send_alerts.lock().unwrap().push(TimerAlert {
                key: alert.key.clone(),
                item_kind: alert.item_kind.clone(),
                item_id: alert.item_id.clone(),
                step_minutes: alert.step_minutes,
                from: alert.from.clone(),
                sender: alert.sender.clone(),
                to: alert.to.clone(),
                task_id: alert.task_id.clone(),
                text: alert.text.clone(),
                clear_command: alert.clear_command.clone(),
            });
            Ok(format!("alert:{}", alert.key))
        }),
        retry: Arc::new(
            move |project_id: &str, task_id: &str, request_id: &str| -> VerdictRetry {
                wefton::runner_command::timer_verdict_retry_for_test(
                    &retry_state,
                    retry_review.as_ref(),
                    project_id,
                    task_id,
                    request_id,
                )
            },
        ),
        loop_sweep: None,
    });
    let request = RunnerRequest {
        project_id: PROJECT.into(),
        actor: "human:test".into(),
        once: true,
        interval: None,
        grace: None,
        paused: false,
        restart: None,
    };
    run_runner_once(&runner, &request).unwrap();

    // No verdict from the draft; the leader is told instead.
    assert!(
        review.calls.lock().unwrap().is_empty(),
        "no verdict from a dead turn's draft"
    );
    let task = project.get("tasks", TASK).unwrap().unwrap();
    assert!(task.fields.get("reviews").is_none(), "no review recorded");
    let fired = alerts.lock().unwrap();
    assert_eq!(fired.len(), 1, "one timer alert: {fired:?}");
    assert_eq!(fired[0].to, Some(one_line(LEADER)));
    assert!(
        fired[0]
            .text
            .contains(&format!("review request {REQ} for task {TASK}")),
        "the alert names the review: {}",
        fired[0].text
    );
    drop(fired);

    // A good answer of a turn that ended is still taken by the timer. The
    // clock moves past the fired alert step (steps are 15, 30, 60, then 180),
    // so the sweep looks again instead of skipping on the old alert.
    tick.millis
        .store(NOW_MS + 121 * 60_000, std::sync::atomic::Ordering::SeqCst);
    settled(
        "reply:final-z",
        &format!("VERDICT PASS {TASK}: a finished review"),
        false,
    );
    run_runner_once(&runner, &request).unwrap();
    let calls = review.calls.lock().unwrap();
    assert_eq!(calls.len(), 1, "the final answer is taken: {calls:?}");
    assert_eq!(calls[0].0, TASK);
    assert_eq!(calls[0].1, "PASS");
    assert_eq!(calls[0].2, "a finished review");
    assert_eq!(
        alerts.lock().unwrap().len(),
        1,
        "no new alert once the verdict is recorded"
    );
}
