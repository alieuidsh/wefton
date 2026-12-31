#![allow(dead_code)]

#[path = "../../../../sessions/tests/it/run_host_launch_support/adapters.rs"]
mod adapters;
use super::run_host_launch_support;
use run_host_launch_support as support;
#[allow(dead_code, unused_imports)]
#[path = "../../../../feature-ports/tests/it/u_n01_graph_owner_support/mod.rs"]
mod graph_support;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use support::{AllowAll, FixedClock};
use wefton_contracts::proto_envelope as pe;
use wefton_contracts::turn_contract as tc;
use wefton_contracts::usage_records as ucr;
use wefton_feature_ports::agents as ag;
use wefton_feature_ports::compose::{
    BoundService, ServiceHandles, ServiceSlot, bind_service, bound_service, open_service_graph,
    service_graph, service_handles,
};
use wefton_feature_ports::messages::{
    self as me, MessageRecovery, ReplySettlement, SettlementResult,
};
use wefton_feature_ports::sessions::{SessionHostRequest, SessionService};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{AdvisoryLock, InsertRecord, StatePorts, StorePort, StoredRecord};

pub(crate) const PROJECT: &str = "project_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
pub(crate) const TASK: &str = "task_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
pub(crate) const OTHER_TASK: &str = "task_ffffffffffffffffffffffffffffffff";
pub(crate) const REQ: &str = "req1";
pub(crate) const REVIEWER: &str = "rev1";
pub(crate) const REVIEWER2: &str = "rev2";
pub(crate) const WORKER: &str = "wrk1";
pub(crate) const LEADER: &str = "lead1";
pub(crate) const RUNTIME: &str = "openai.codex";

pub(crate) fn failure(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("fixture: {reason}"),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

pub(crate) fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

pub(crate) fn noun(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

pub(crate) fn remove_tree(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut stack = vec![path.to_path_buf()];
        while let Some(cur) = stack.pop() {
            let Ok(meta) = std::fs::symlink_metadata(&cur) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                let _ = std::fs::set_permissions(&cur, std::fs::Permissions::from_mode(0o755));
                if let Ok(rd) = std::fs::read_dir(&cur) {
                    for e in rd.flatten() {
                        stack.push(e.path());
                    }
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(path);
    let _ = std::fs::remove_file(path);
}

pub(crate) struct TempRoot(tempfile::TempDir);
impl TempRoot {
    pub(crate) fn path(&self) -> &std::path::Path {
        self.0.path()
    }
}
impl Drop for TempRoot {
    fn drop(&mut self) {
        remove_tree(self.path());
    }
}

pub(crate) fn temp_root(tag: &str) -> TempRoot {
    let temp = TempRoot(
        tempfile::Builder::new()
            .prefix(&format!("wefton verdict {tag} 驗證 "))
            .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
            .unwrap(),
    );
    let root = temp.path();
    std::fs::create_dir_all(root.join("locks")).unwrap();
    std::fs::create_dir_all(root.join("projects").join(PROJECT)).unwrap();
    eprintln!("AUTO-VERDICT temp dir: {}", root.display());
    temp
}

mod retained;
mod services;
pub(crate) use services::*;
pub(crate) struct Transport {
    pub(crate) reply: Mutex<String>,
    pub(crate) action: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    pub(crate) fail_next: Mutex<Option<tc::TurnStatus>>,
    pub(crate) early_next: Mutex<Option<EarlyEnd>>,
    pub(crate) exit_next: Mutex<bool>,
    pub(crate) fail_reason: Mutex<Option<&'static str>>,
    pub(crate) sent: Mutex<Vec<tc::TurnRequest>>,
    opens: Mutex<usize>,
}

pub(crate) struct EarlyEnd {
    pub(crate) status: tc::TurnStatus,
    pub(crate) reason: &'static str,
    pub(crate) class: Option<tc::FailureClass>,
    pub(crate) reply: Option<String>,
}

impl wefton_execution_ports::transport::TransportPort for Transport {
    fn runtime_id(&self) -> Option<&str> {
        Some(RUNTIME)
    }
    fn open_runtime(
        &self,
        _request: &wefton_execution_ports::transport::RuntimeOpenRequest,
    ) -> Result<String, WeftonError> {
        let mut opens = self.opens.lock().unwrap();
        let id = match *opens {
            0 => "fixture-runtime-session".into(),
            count => format!("fixture-runtime-session-{count}"),
        };
        *opens += 1;
        Ok(id)
    }
    fn resume_runtime(
        &self,
        id: &str,
        _request: &wefton_execution_ports::transport::RuntimeOpenRequest,
    ) -> Result<String, WeftonError> {
        Ok(id.into())
    }
    fn send_turn(
        &self,
        _: &tc::TurnRequest,
        _: &mut dyn FnMut(tc::TurnEvent),
    ) -> Result<tc::TurnResult, WeftonError> {
        Err(unsupported())
    }
    fn send_turn_with_acceptance(
        &self,
        request: &tc::TurnRequest,
        on_accept: &mut dyn FnMut(&str) -> Result<(), WeftonError>,
        on_event: &mut dyn FnMut(tc::TurnEvent),
    ) -> Result<tc::TurnResult, WeftonError> {
        self.sent.lock().unwrap().push(request.clone());
        on_accept("runtime-turn")?;
        let action = self.action.lock().unwrap().take();
        if let Some(action) = action {
            action();
        }
        if std::mem::take(&mut *self.exit_next.lock().unwrap()) {
            on_event(tc::TurnEvent {
                turn_id: request.turn_id.clone(),
                runtime_session_id: request.runtime_session_id.clone(),
                request_message_ids: request.prompt_member_ids.clone(),
                observed_at: UNIX_EPOCH,
                event: tc::TurnEventKind::Started,
            });
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message:
                    "The Codex app-server exited before reporting a turn outcome. Exit code 42."
                        .into(),
                details: [
                    ("reason".into(), text("process_exited")),
                    ("exitCode".into(), noun(42)),
                    ("cleanup".into(), text("verified_stopped")),
                    ("stderrTail".into(), text("app-server fixture exit")),
                ]
                .into(),
            });
        }
        let early = self.early_next.lock().unwrap().take().or_else(|| {
            self.fail_next
                .lock()
                .unwrap()
                .take()
                .map(|status| EarlyEnd {
                    status,
                    reason: self
                        .fail_reason
                        .lock()
                        .unwrap()
                        .take()
                        .unwrap_or("terminal"),
                    class: None,
                    reply: None,
                })
        });
        if let Some(early) = early {
            if let Some(text) = &early.reply {
                on_event(tc::TurnEvent {
                    turn_id: request.turn_id.clone(),
                    runtime_session_id: request.runtime_session_id.clone(),
                    request_message_ids: vec![request.message_id.clone()],
                    observed_at: UNIX_EPOCH,
                    event: tc::TurnEventKind::Text { text: text.clone() },
                });
            }
            // Confirmed terminal review turns without a
            // usable verdict reconcile through verdict intake.
            return Ok(tc::TurnResult {
                failure_class: early.class,
                failure_detail: None,
                failure_retry_after_ms: None,
                quota_windows: Vec::new(),
                refusals: Vec::new(),
                ok: false,
                status: early.status,
                reply: early.reply,
                reason: Some(early.reason.into()),
                turn_id: request.turn_id.clone(),
                runtime_session_id: request.runtime_session_id.clone(),
                request_message_ids: vec![request.message_id.clone()],
                addressed_message_ids: vec![],
                duration_ms: 1,
                exit_code: Some(1),
                os_error_code: None,
                cleanup: tc::CleanupStatus::VerifiedStopped,
                usage: None,
            });
        }
        let reply = self.reply.lock().unwrap().clone();
        on_event(tc::TurnEvent {
            turn_id: request.turn_id.clone(),
            runtime_session_id: request.runtime_session_id.clone(),
            request_message_ids: vec![request.message_id.clone()],
            observed_at: UNIX_EPOCH,
            event: tc::TurnEventKind::Completed {
                reply: reply.clone(),
            },
        });
        Ok(tc::TurnResult {
            failure_class: None,
            failure_detail: None,
            failure_retry_after_ms: None,
            quota_windows: Vec::new(),
            refusals: Vec::new(),
            ok: true,
            status: tc::TurnStatus::Completed,
            reply: Some(reply),
            reason: None,
            turn_id: request.turn_id.clone(),
            runtime_session_id: request.runtime_session_id.clone(),
            request_message_ids: vec![request.message_id.clone()],
            addressed_message_ids: vec![request.message_id.clone()],
            duration_ms: 1,
            exit_code: Some(0),
            os_error_code: None,
            cleanup: tc::CleanupStatus::VerifiedStopped,
            usage: None,
        })
    }
    fn steer(
        &self,
        _: &wefton_contracts::steer::SteerRequest,
    ) -> Result<wefton_contracts::steer::SteerOutcome, WeftonError> {
        Err(unsupported())
    }
    fn interrupt(&self, request: &tc::CancellationRequest) -> Result<tc::TurnResult, WeftonError> {
        Ok(tc::TurnResult {
            failure_class: None,
            failure_detail: None,
            failure_retry_after_ms: None,
            quota_windows: Vec::new(),
            refusals: Vec::new(),
            ok: false,
            status: tc::TurnStatus::Cancelled,
            reply: None,
            reason: None,
            turn_id: request.turn_id.clone(),
            runtime_session_id: "fixture-runtime-session".into(),
            request_message_ids: vec![],
            addressed_message_ids: vec![],
            duration_ms: 1,
            exit_code: None,
            os_error_code: None,
            cleanup: tc::CleanupStatus::VerifiedStopped,
            usage: None,
        })
    }
    fn drain(&self, request: &wefton_contracts::turn_contract::CloseRequest) -> tc::CloseResult {
        tc::CloseResult {
            runtime_session_id: request.runtime_session_id.clone(),
            cleanup: tc::CleanupStatus::VerifiedStopped,
            reason: None,
        }
    }
}

#[derive(Default)]
pub(crate) struct Recovery {
    pub(crate) settled: Mutex<Vec<ReplySettlement>>,
    state: Option<Arc<dyn StatePorts>>,
}

impl MessageRecovery for Recovery {
    fn flush_journal(
        &self,
        _: &wefton_contracts::platform_recovery_records::RecoveryFlushRequest,
    ) -> Result<wefton_contracts::platform_recovery_records::RecoveryFlushResult, WeftonError> {
        Err(unsupported())
    }
    fn settle_message(&self, _: &str) -> Result<SettlementResult, WeftonError> {
        Err(unsupported())
    }
    fn stage_reply(&self, _reply: &ReplySettlement) -> Result<SettlementResult, WeftonError> {
        Ok(SettlementResult)
    }
    fn settle_reply(&self, reply: &ReplySettlement) -> Result<SettlementResult, WeftonError> {
        self.settled.lock().unwrap().push(reply.clone());
        Ok(SettlementResult)
    }
    fn settle_dispatch_reply(
        &self,
        reply: &ReplySettlement,
        claim: &wefton_contracts::stall_zero::DispatchClaimV1,
        evidence: wefton_contracts::stall_zero::TurnEndEvidenceV1,
    ) -> Result<wefton_contracts::stall_zero::TurnEndV1, WeftonError> {
        self.settled.lock().unwrap().push(reply.clone());
        // A Done end must name its reply, as the production settlement does.
        let mut evidence = evidence;
        evidence.reply_ref = Some(format!(
            "reply:{}:{}{}",
            reply.runtime_session_id.len(),
            reply.runtime_session_id,
            reply.turn_id
        ));
        self.finish_dispatch(claim, evidence)
    }
    fn finish_dispatch_failure(
        &self,
        claim: &wefton_contracts::stall_zero::DispatchClaimV1,
        evidence: wefton_contracts::stall_zero::TurnEndEvidenceV1,
    ) -> Result<wefton_contracts::stall_zero::TurnEndV1, WeftonError> {
        self.finish_dispatch(claim, evidence)
    }
}

impl Recovery {
    fn finish_dispatch(
        &self,
        claim: &wefton_contracts::stall_zero::DispatchClaimV1,
        evidence: wefton_contracts::stall_zero::TurnEndEvidenceV1,
    ) -> Result<wefton_contracts::stall_zero::TurnEndV1, WeftonError> {
        let state = self.state.as_deref().ok_or_else(unsupported)?;
        let project = &claim.dispatch.project;
        let store = state.project_store(project)?;
        let ledger = wefton_state_ports::stall_zero::DispatchLedger::new(store, project);
        let batch = ledger.prepare_end(
            &claim.dispatch.dispatch_id,
            claim.dispatch.generation,
            evidence,
        )?;
        store.commit_batch(&batch)?;
        ledger
            .end(&claim.dispatch.dispatch_id)?
            .ok_or_else(unsupported)
    }
}

pub(crate) struct Rig {
    _root: TempRoot,
    _fixture: run_host_launch_support::fixture_data_dir::FixtureCleanup,
    pub(crate) session: Arc<dyn SessionService>,
    pub(crate) state: Arc<dyn StatePorts>,
    pub(crate) clock: Arc<FixedClock>,
    pub(crate) transport: Arc<Transport>,
    pub(crate) messages: Arc<Messages>,
    pub(crate) review: Arc<Review>,
    pub(crate) agents: Arc<Agents>,
    pub(crate) recovery: Arc<Recovery>,
}

pub(crate) fn put(
    store: &dyn StorePort,
    collection: &str,
    id: &str,
    fields: BTreeMap<String, JsonValue>,
) {
    let id = id.into();
    store
        .insert(collection, &InsertRecord { id, fields })
        .unwrap();
}

pub(crate) fn project_store(rig: &Rig) -> &dyn StorePort {
    rig.state.project_store(PROJECT).unwrap()
}

/// The database file of the project's store.
pub(crate) fn project_database(rig: &Rig) -> std::path::PathBuf {
    rig._root
        .path()
        .join("projects")
        .join(PROJECT)
        .join("wefton.db")
}

pub(crate) struct ReviewFixture {
    pub(crate) review_plan: bool,
    pub(crate) request_from: Option<String>,
    pub(crate) runs_for_reviewer: bool,
    pub(crate) stall_zero: bool,
    pub(crate) real_message_delivery: bool,
}

pub(crate) fn standard_fixture() -> ReviewFixture {
    ReviewFixture {
        review_plan: false,
        request_from: Some("agent:lead1".into()),
        runs_for_reviewer: true,
        stall_zero: false,
        real_message_delivery: false,
    }
}

pub(crate) fn build_rig(tag: &str, fixture: &ReviewFixture) -> Rig {
    build_rig_hooked(tag, fixture, Default::default())
}

pub(crate) fn build_rig_hooked(
    tag: &str,
    fixture: &ReviewFixture,
    hooks: wefton_review::review::loop_sync_hooks::LoopSyncTestHooks,
) -> Rig {
    let transport = Arc::new(Transport {
        reply: Mutex::new(String::new()),
        action: Mutex::new(None),
        fail_next: Mutex::new(None),
        early_next: Mutex::new(None),
        exit_next: Mutex::new(false),
        fail_reason: Mutex::new(None),
        sent: Mutex::default(),
        opens: Mutex::new(0),
    });
    let clock = Arc::new(FixedClock::default());
    clock
        .millis
        .store(10_000, std::sync::atomic::Ordering::SeqCst);
    let root_guard = temp_root(tag);
    let root = root_guard.path().to_path_buf();
    let copy_root = root.join("review-copies").join("isolated-review-fixture");
    let copy_dir = copy_root.join("work").join("files");
    std::fs::create_dir_all(root.join("review-copies")).unwrap();
    let rig_fs = Arc::new(adapters::InputFake::default());
    let (mut state_inputs, mut execution, _old, fixture_cleanup) = adapters::inputs_with_ports(
        clock.clone(),
        transport.clone(),
        rig_fs.clone(),
        Arc::new(adapters::RealGitRun),
    );
    let _fs = rig_fs;
    let global =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: root.clone(),
            lock_timeout: std::time::Duration::from_secs(5),
            max_cache_bytes: 0,
        });
    let audit = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: root.join("audit.jsonl"),
            lock_timeout: std::time::Duration::from_secs(5),
            max_segment_bytes: 5_000_000,
        },
    );
    let state: Arc<dyn StatePorts> = Arc::new(wefton_storage::st_store::storage_state_ports(
        global,
        audit,
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&root).unwrap()),
        Box::new(adapters::InputFake::default()),
    ));
    state_inputs.state = state.clone();
    state_inputs.data_dir = root.clone();
    execution.platform_scope.data_dir_identity = root.to_string_lossy().into_owned();
    execution.retained_backend = Some(Arc::new(retained::FixtureFactory));

    let mut request_body = BTreeMap::from([
        ("text".into(), text("assembled prompt")),
        ("kind".into(), text("review_request")),
        ("taskId".into(), text(TASK)),
        ("reportRevision".into(), noun(1)),
        ("reportSummary".into(), text("worker summary")),
    ]);
    request_body.insert("artifact".into(), JsonValue::Null);
    let mut request_fields = BTreeMap::from([
        ("project_id".into(), text(PROJECT)),
        ("message_id".into(), text(REQ)),
        ("to".into(), text(REVIEWER)),
        ("type".into(), text("QUESTION")),
        ("task_id".into(), text(TASK)),
        ("body".into(), JsonValue::Object(request_body)),
        ("delivery_state".into(), text("QUEUED")),
    ]);
    if let Some(from) = &fixture.request_from {
        request_fields.insert("from".into(), text(from));
    }
    if fixture.real_message_delivery {
        request_fields.extend([
            ("schema_version".into(), text("1.0")),
            ("idempotency_key".into(), text("request-1")),
            ("priority".into(), text("normal")),
            ("seq".into(), noun(1)),
            ("queued_at".into(), text("1970-01-01T00:00:01.000Z")),
            ("response_required".into(), JsonValue::Bool(true)),
        ]);
    }
    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.into(),
                fields: BTreeMap::from([
                    ("name".into(), text("project")),
                    ("repo".into(), text(root.to_str().unwrap())),
                    ("createdAt".into(), text("2026-01-01T00:00:00.000Z")),
                ]),
            },
        )
        .unwrap();
    let project = state.project_store(PROJECT).unwrap();
    put(project, "messages", REQ, request_fields);

    let mut task_fields = BTreeMap::from([
        ("projectId".into(), text(PROJECT)),
        ("state".into(), text("REPORTED")),
        ("assignee".into(), text(WORKER)),
        ("creator".into(), text("agent:lead1")),
        ("description".into(), text("brief")),
        ("summary".into(), text("worker summary")),
        ("reviewerAgentId".into(), text(REVIEWER)),
        ("reviewRequestMessageId".into(), text(REQ)),
        ("reportRevision".into(), noun(1)),
        (
            "mod".into(),
            wefton_mods::core::builtin_selection().to_json(),
        ),
        (
            "reviewCopy".into(),
            JsonValue::Object(
                [
                    ("reviewerAgentId".into(), text(REVIEWER)),
                    ("reportRevision".into(), noun(1)),
                    ("dir".into(), text(copy_dir.to_str().unwrap())),
                    ("rootDir".into(), text(copy_root.to_str().unwrap())),
                    (
                        "tmpDir".into(),
                        text(copy_root.join("scratch/files").to_str().unwrap()),
                    ),
                ]
                .into(),
            ),
        ),
    ]);
    if fixture.review_plan {
        task_fields.insert(
            "reviewPlan".into(),
            JsonValue::Object([("review".into(), text("full"))].into()),
        );
    }
    put(project, "tasks", TASK, task_fields);

    // Vendors come from (runtime, model): the worker is anthropic by
    // model, the reviewer openai by runtime. (A stored "vendor" field
    // would be ignored.)
    for (id, role, model) in [
        (REVIEWER, "reviewer", None),
        (WORKER, "worker", Some("claude-opus-4-6")),
        (LEADER, "leader", None),
    ] {
        let mut fields = BTreeMap::from([
            ("projectId".into(), text(PROJECT)),
            ("role".into(), text(role)),
            ("status".into(), text("IDLE")),
            ("runtimePluginId".into(), text(RUNTIME)),
        ]);
        if let Some(model) = model {
            fields.insert("modelId".into(), text(model));
        }
        put(project, "agents", id, fields);
    }
    if fixture.runs_for_reviewer {
        for run in ["run1", "run2", "run3"] {
            put(
                project,
                "runs",
                run,
                BTreeMap::from([
                    ("runId".into(), text(run)),
                    ("projectId".into(), text(PROJECT)),
                    ("agentId".into(), text(REVIEWER)),
                    ("status".into(), text("queued")),
                    ("requestMessageId".into(), text(REQ)),
                ]),
            );
        }
    }
    let mut graph = service_graph(1).unwrap();
    let services = Arc::new(service_handles(&graph));
    let limits = Arc::new(Mutex::new(JsonValue::Object(Default::default())));
    let projects = Arc::new(Projects {
        limits: limits.clone(),
    });
    let plugins = Arc::new(Plugins);
    let agents = Arc::new(Agents {
        work: Mutex::new("/fixture/work".into()),
        locks: wefton_agents::agent_lock::agent_locks(
            state.clone(),
            clock.clone(),
            Arc::new(adapters::InputFake::default()),
        ),
        state: Some(state.clone()),
    });
    let production = fixture.real_message_delivery.then(|| {
        use wefton_messages::{message_service, msg_query, msg_send, task_lifecycle, wait_events};
        let recovery = wefton_messages::tasks_messages::recovery_settlement::production_settlement(
            state.clone(),
            clock.clone(),
        );
        let tasks = task_lifecycle::task_lifecycle(
            state.clone(),
            agents.clone(),
            services.clone(),
            clock.clone(),
        );
        let query = msg_query::message_query(state.clone(), agents.clone(), services.clone());
        let sender =
            msg_send::message_sender(state.clone(), agents.clone(), tasks.clone(), clock.clone());
        let waiter =
            wait_events::event_waiter(state.clone(), agents.clone(), query.clone(), clock.clone());
        let delivery = message_service::message_service_facade(
            sender,
            query,
            tasks,
            waiter,
            recovery.clone(),
            agents.clone(),
        );
        (
            Arc::new(delivery) as Arc<dyn wefton_feature_ports::messages::MessageService>,
            Arc::new(recovery) as Arc<dyn MessageRecovery>,
        )
    });
    let messages = Arc::new(Messages {
        state: state.clone(),
        fail_early_evidence: Default::default(),
        locks: root.join("locks"),
        sent: Mutex::default(),
        delivery: production.as_ref().map(|(delivery, _)| delivery.clone()),
    });
    let models = Arc::new(Models);
    let copies = Arc::new(
        wefton_review::review_copy::archive_copy::review_copies_with_git(
            state.clone(),
            PROJECT.into(),
            clock.clone(),
            execution.git_run.clone(),
        ),
    );
    let coordinator = wefton_review::review_assign::review_coordinator(
        state.clone(),
        agents.clone(),
        messages.clone(),
        copies,
        models.clone(),
        plugins.clone(),
        clock.clone(),
        execution.git_run.clone(),
        std::sync::Arc::new(wefton_testkit::sign_in::NobodySignedOut),
    );
    #[cfg(feature = "test-runtime")]
    let coordinator = coordinator.with_loop_sync_test_hooks(hooks);
    #[cfg(not(feature = "test-runtime"))]
    let _ = hooks;
    let review = Arc::new(Review {
        coordinator,
        services: services.clone(),
    });
    let recovery = Arc::new(Recovery {
        state: Some(state.clone()),
        ..Default::default()
    });
    for service in [
        BoundService::MessageRecovery(production.map_or_else(
            || recovery.clone() as Arc<dyn MessageRecovery>,
            |(_, recovery)| recovery,
        )),
        BoundService::Agents(agents.clone()),
        BoundService::Projects(projects),
        BoundService::Messages(messages.clone()),
        BoundService::Plugins(plugins),
        BoundService::Models(models),
        BoundService::Review(review.clone()),
        BoundService::Usage(Arc::new(support::Usage)),
        BoundService::Lifecycle(Arc::new(support::Lifecycle)),
        BoundService::LifecycleClocks(clock.clone()),
        BoundService::Effects(Arc::new(AllowAll)),
    ] {
        bind_service(&services, service).unwrap();
    }
    if fixture.stall_zero {
        wefton_sessions::session_command::construct_with_grant_ports(
            &state_inputs,
            &execution,
            &services,
            Some(Arc::new(retained::FixturePlanner {
                state: state.clone(),
            })),
            Arc::new(|| "unknown".into()),
            None,
            wefton_execution_ports::resource_grant::ResourcePorts::default(),
        )
        .unwrap();
    } else {
        wefton_sessions::session_command::construct_with_planner(
            &state_inputs,
            &execution,
            &services,
            Arc::new(retained::FixturePlanner {
                state: state.clone(),
            }),
        )
        .unwrap();
    }
    let unused = graph_support::owner();
    for (slot, bound) in graph_support::bindings(&unused) {
        if !matches!(
            slot,
            ServiceSlot::Agents
                | ServiceSlot::Projects
                | ServiceSlot::Messages
                | ServiceSlot::MessageRecovery
                | ServiceSlot::Plugins
                | ServiceSlot::Usage
                | ServiceSlot::Lifecycle
                | ServiceSlot::Effects
                | ServiceSlot::Sessions
                | ServiceSlot::Recovery
                | ServiceSlot::Models
                | ServiceSlot::Review
        ) {
            bind_service(&services, bound).unwrap();
        }
    }
    open_service_graph(&mut graph, &graph_support::deadline()).unwrap();
    let BoundService::Sessions(session) = bound_service(&services, ServiceSlot::Sessions).unwrap()
    else {
        panic!("missing session service")
    };
    std::mem::forget(graph);
    Rig {
        _root: root_guard,
        _fixture: fixture_cleanup,
        session,
        state,
        clock,
        transport,
        messages,
        review,
        agents,
        recovery,
    }
}

impl Rig {
    pub(crate) fn root(&self) -> &std::path::Path {
        self._root.path()
    }
}

#[path = "helpers.rs"]
mod helpers;
pub(crate) use helpers::*;
