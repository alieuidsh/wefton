#![allow(dead_code, unused_imports)]
#[path = "../../../sessions/tests/it/run_host_launch_support/mod.rs"]
pub(crate) mod run_host_launch_support;
use run_host_launch_support::{AllowAll, FixedClock};
#[path = "../../../sessions/tests/it/run_host_launch_support/adapters.rs"]
mod adapters;
#[allow(dead_code, unused_imports)]
#[path = "../../../feature-ports/tests/it/u_n01_graph_owner_support/mod.rs"]
mod graph_support;
mod many_changed_files;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;
use wefton_contracts::proto_envelope as pe;
use wefton_contracts::turn_contract as tc;
use wefton_contracts::usage_records as ucr;
use wefton_execution_ports::process as exproc;
use wefton_execution_ports::transport::{RuntimeOpenRequest, TransportPort};
use wefton_feature_ports::agents::{AgentLockHandle, AgentLockRequest, AgentService};
use wefton_feature_ports::compose::{
    BoundService, ServiceSlot, bind_service, bound_service, open_service_graph, service_graph,
    service_handles,
};
use wefton_feature_ports::messages::MessageService;
use wefton_feature_ports::sessions::{SessionHostRequest, SessionService};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{AdvisoryLock, InsertRecord, StatePorts, StorePort, StoredRecord};

pub(crate) fn failure(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("fixture: {reason}"),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

#[derive(Default)]
struct LockState {
    held: bool,
    acquired: usize,
}

type Locks = Arc<Mutex<LockState>>;

struct Handle(Locks);
impl AgentLockHandle for Handle {
    fn path(&self) -> std::path::PathBuf {
        "/fixture/locks/p1-a1".into()
    }
    fn token(&self) -> String {
        "fixture-token".into()
    }
    fn lost(&self) -> bool {
        false
    }
    fn is_held(&self) -> bool {
        self.0.lock().unwrap().held
    }
    fn heartbeat(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        self.0.lock().unwrap().held = false;
        Ok(())
    }
}

type QueuedAsk = (
    String,
    Option<String>,
    Option<String>,
    bool,
    bool,
    Option<String>,
);

const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";
const AGENT: &str = "agent_0123456789abcdef0123456789abcdef";
const SENDER: &str = "agent_1123456789abcdef0123456789abcdef";

struct Agents {
    locks: Locks,
    worktree: Mutex<String>,
    queue: Mutex<Vec<QueuedAsk>>,
}
macro_rules! unsupported_agent_ops {
    ($(fn $name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty;)*) => { $(fn $name(&self, $($arg:$ty),*) -> $ret { let _ = ($($arg,)*); Err(failure(ErrorCode::Unsupported, "unused agent operation")) })* };
}
use wefton_feature_ports::{agents as ag, messages as me, sessions as se};
#[rustfmt::skip]
impl AgentService for Agents {
    fn current_leader(&self,_:&str)->Result<Option<String>,WeftonError>{Ok(Some(SENDER.into()))}
    unsupported_agent_ops! {
    fn admitted_work(project_id: &str) -> Result<Vec<ag::AdmittedWorkSummary>, WeftonError>;
    fn capabilities(runtime_id: &str) -> Result<Vec<ucr::RuntimeCapabilityRecord>, WeftonError>;
    fn list_agent_rows(_project_id: &str, _status: Option<&str>, _role: Option<&str>, _all: bool) -> Result<Vec<JsonValue>, WeftonError>;
    fn spawn_agent(_request: &ag::SpawnRequest) -> Result<JsonValue, WeftonError>;
    fn retire_agent(_request: &ag::RetireRequest) -> Result<Vec<JsonValue>, WeftonError>;
    fn get_agent_refs(_agent_id: &str) -> Result<Vec<JsonValue>, WeftonError>;
    fn inspect_agent(_agent_id: &str, _limit: u32) -> Result<JsonValue, WeftonError>;
    fn leader_status(_project_id: &str) -> Result<JsonValue, WeftonError>;
    fn transfer_leadership(_project_id: &str, _actor: &str, _target_agent_id: &str, _expected_epoch: u64) -> Result<JsonValue, WeftonError>;
    fn insights_for(_project_id: &str, _actor: &str, _since: Option<&str>, _group_by: &[String], _min_sample: u64) -> Result<JsonValue, WeftonError>;
    fn ask_agent(_request: &se::AskRequest) -> Result<JsonValue, WeftonError>;
    fn wait_run(_run_id: &str, _timeout: std::time::Duration) -> Result<JsonValue, WeftonError>;
    fn agent_runs(_agent: Option<&str>, _project_id: Option<&str>, _finalize: Option<&str>, _actor: Option<&str>, _force: bool, _reason: Option<&str>) -> Result<Vec<JsonValue>, WeftonError>;
    fn request_status(_project_id: &str, _request_message_id: &str) -> Result<JsonValue, WeftonError>;
    fn runner_status(_project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError>;
    fn active_worktree_count(project_id: &str) -> Result<usize, WeftonError>;
    }
    fn say_agent(&self, _request: &me::SayRequest) -> Result<JsonValue, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "unused agent operation"))
    }
    fn roster(&self, project_id: &str) -> Result<Vec<ag::AgentRosterEntry>, WeftonError> {
        fn entry(project: &str, agent: &str) -> ag::AgentRosterEntry {
            ucr::UsageBinding {
                project_id: project.into(),
                runtime_or_route_id: "openai.codex".into(),
                opaque_source_binding: "fixture".into(),
                pool_model_associations: Vec::new(),
                selected_at: std::time::UNIX_EPOCH,
                assigned_at: None,
                statuses: [(agent.into(), "IDLE".into())].into(),
                agent_id: Some(agent.into()),
                current_turn: None,
                latest_admitted_turn_start: None,
                configured: true,
            }
        }
        Ok(vec![entry(project_id, AGENT), entry(project_id, SENDER)])
    }
    fn bindings(&self, project_id: &str) -> Result<Vec<ucr::UsageBinding>, WeftonError> {
        Ok(self
            .roster(project_id)?
            .into_iter()
            .filter(|row| row.agent_id.as_deref() == Some(AGENT))
            .collect())
    }
    fn wait_agent_lock(&self, request: &AgentLockRequest, _wait: std::time::Duration) -> Result<Box<dyn AgentLockHandle>, WeftonError> {
        let mut state = self.locks.lock().unwrap();
        if state.held { return Err(failure(ErrorCode::Conflict, "agent_lock_held")); }
        state.held = true; state.acquired += 1;
        let _ = request;
        Ok(Box::new(Handle(self.locks.clone())))
    }
    fn get_agent(&self, id: &str) -> Result<JsonValue, WeftonError> {
        if id != AGENT && id != SENDER {
            return Err(failure(ErrorCode::NotFound, "seat missing"));
        }
        Ok(JsonValue::Object(
            [
                ("id".into(), JsonValue::String(id.into())),
                (
                    "name".into(),
                    JsonValue::String("fixture-name".into()),
                ),
                ("status".into(), JsonValue::String("IDLE".into())),
                ("projectId".into(), JsonValue::String(PROJECT.into())),
                (
                    "runtimePluginId".into(),
                    JsonValue::String("openai.codex".into()),
                ),
                ("role".into(), JsonValue::String("worker".into())),
                (
                    "worktree".into(),
                    JsonValue::String(self.worktree.lock().unwrap().clone()),
                ),
            ]
            .into(),
        ))
    }
    fn resolve_agent_id(&self, name: &str, _: Option<&str>) -> Result<String, WeftonError> { if name == AGENT || name == SENDER { Ok(name.into()) } else { Err(failure(ErrorCode::NotFound, "seat missing")) } }
    fn begin_ask(&self, request: &se::AskRequest) -> Result<JsonValue, WeftonError> { self.queue.lock().unwrap().push((request.agent.clone(), request.from.clone(), request.task.clone(), request.task_assign, request.write, request.request_id.clone())); Ok(JsonValue::Null) }
}

struct Models;
impl wefton_feature_ports::models::ModelService for Models {
    fn catalog(&self) -> Result<Vec<wefton_feature_ports::models::CatalogEntry>, WeftonError> {
        Ok(vec![wefton_feature_ports::models::CatalogEntry {
            id: "sample-model".into(),
            runtime: "openai.codex".into(),
            efforts: Vec::new(),
            cost_tier: wefton_feature_ports::models::CostTier::Unknown,
        }])
    }
    fn provider_identity(
        &self,
        _provider_id: &str,
    ) -> Result<wefton_feature_ports::models::CatalogEntry, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "unused model operation"))
    }
    fn route(
        &self,
        _model_id: &str,
    ) -> Result<wefton_feature_ports::models::RoutePolicy, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "unused model operation"))
    }
    fn cost_policy(&self) -> Result<wefton_feature_ports::models::CostPolicy, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "unused model operation"))
    }
    fn sync(
        &self,
        _request: &wefton_feature_ports::models::SyncRequest,
    ) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "unused model operation"))
    }
    fn model_policy(&self, _project_id: Option<&str>) -> Result<JsonValue, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "unused model operation"))
    }
}

struct Projects;
macro_rules! unsupported_project_ops {
    ($(fn $name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty;)*) => { $(fn $name(&self, $($arg:$ty),*) -> $ret { let _ = ($($arg,)*); Err(failure(ErrorCode::Unsupported, "unused project operation")) })* };
}
#[rustfmt::skip]
impl wefton_feature_ports::projects::ProjectService for Projects {
    unsupported_project_ops! {
    fn worktrees(project_id: &str) -> Result<Vec<wefton_feature_ports::projects::WorktreeRecord>, WeftonError>;
    fn select_environment(project_id: &str) -> Result<wefton_feature_ports::projects::EnvironmentSelection, WeftonError>;
    fn set_sandbox(request: &wefton_feature_ports::projects::SandboxSetRequest, mutate: Option<&mut wefton_feature_ports::projects::SandboxMutation>) -> Result<wefton_feature_ports::projects::ProjectSandbox, WeftonError>;
    fn active_worktree_count(project_id: &str) -> Result<usize, WeftonError>;
    fn open_project(name: &str, repo: Option<&str>, policy: Option<JsonValue>, actor: &str) -> Result<wefton_feature_ports::projects::ProjectRecord, WeftonError>;
    fn get_project(project_id: &str) -> Result<wefton_feature_ports::projects::ProjectRecord, WeftonError>;
    }
    fn projects(&self) -> Result<Vec<wefton_feature_ports::projects::ProjectRecord>, WeftonError> { Ok(vec![wefton_feature_ports::projects::ProjectRecord { id: PROJECT.into(), name: "project".into(), repo: None, policy: JsonValue::Null, created_at: UNIX_EPOCH }]) }
    fn effective_project_limits(&self, _: &str) -> Result<JsonValue, WeftonError> { Ok(JsonValue::Object(Default::default())) }
}

struct Plugins;
impl wefton_feature_ports::plugins::PluginService for Plugins {
    fn manifest_inventory(
        &self,
    ) -> Result<Vec<wefton_feature_ports::plugins::ManifestEntry>, WeftonError> {
        Ok(vec![wefton_feature_ports::plugins::ManifestEntry {
            id: "openai.codex".into(),
            state: wefton_contracts::proto_vocab::PluginState::Installed,
            path: None,
            plugin_version: "1".into(),
            digest: "fixture".into(),
            command: None,
            serve: false,
            report_tested_at: None,
            report_status: None,
            fixture: true,
            manifest: JsonValue::Object(Default::default()),
        }])
    }
    fn approve(
        &self,
        _id: &str,
    ) -> Result<wefton_feature_ports::plugins::ManifestEntry, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "unused plugin operation"))
    }
    fn probe(&self, _id: &str) -> Result<wefton_feature_ports::plugins::ProbeReport, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "unused plugin operation"))
    }
}

struct Messages {
    agents: Arc<Agents>,
    state: Arc<wefton_storage::st_store::StorageStatePorts>,
    sent: Mutex<Vec<pe::Envelope>>,
    advanced: Mutex<Vec<(String, String)>>,
    /// When set, sends of the answered turn's refusals note fail, so
    /// a test can watch the next round deliver the missing note.
    fail_refusals_note: std::sync::atomic::AtomicBool,
}
impl Messages {
    fn project_store(&self) -> Result<&dyn StorePort, WeftonError> {
        self.state.project_store(PROJECT)
    }
}
impl Messages {
    fn refuse(code: ErrorCode, reason: &str) -> WeftonError {
        failure(code, reason)
    }
    fn roster_ids(&self, project_id: &str) -> Vec<String> {
        self.agents
            .roster(project_id)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|row| {
                let live = !row
                    .statuses
                    .values()
                    .any(|status| status.eq_ignore_ascii_case("retired"));
                if live && row.project_id == project_id {
                    row.agent_id.clone()
                } else {
                    None
                }
            })
            .collect()
    }
}
#[rustfmt::skip]
impl me::MessageService for Messages {
    fn tasks(&self, project_id: &str) -> Result<Vec<me::TaskSummary>, WeftonError> { let _ = project_id; Err(failure(ErrorCode::Unsupported, "unused message operation")) }
    fn queued_tasks(&self, project_id: &str) -> Result<Vec<me::TaskSummary>, WeftonError> { let _ = project_id; Err(failure(ErrorCode::Unsupported, "unused message operation")) }
    fn eligibility(&self, project_id: &str, evaluated_bindings: &[String], evaluation_id: &str) -> Result<ucr::EligibilitySnapshot, WeftonError> { let _ = (project_id, evaluated_bindings, evaluation_id); Err(failure(ErrorCode::Unsupported, "unused message operation")) }
    fn accept_notice(&self, candidate: &wefton_contracts::usage_outcome_records::UsageNoticeCandidate) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> { let _ = candidate; Err(failure(ErrorCode::Unsupported, "unused message operation")) }
    fn receipt(&self, key: &wefton_contracts::usage_outcome_records::UsageNoticeKey) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> { let _ = key; Err(failure(ErrorCode::Unsupported, "unused message operation")) }
    fn escalate_wake(&self, intent: &wefton_contracts::usage_outcome_records::WakeEscalationIntent) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> { let _ = intent; Err(failure(ErrorCode::Unsupported, "unused message operation")) }
    fn settle(&self, task_id: &str) -> Result<me::SettlementResult, WeftonError> { let _ = task_id; Err(failure(ErrorCode::Unsupported, "unused message operation")) }
    fn get_task(&self, id: &str) -> Result<JsonValue, WeftonError> { use wefton_state_ports::store::StorePort; Ok(JsonValue::Object(self.project_store()?.get("tasks", id)?.ok_or_else(|| Self::refuse(ErrorCode::NotFound, "task not found"))?.fields)) }
    fn create_task(&self, _project_id: &str, _actor: &str, _description: &str, _acceptance_criteria: &[String], _dependencies: &[String], _assignee_agent_id: Option<&str>) -> Result<JsonValue, WeftonError> { Err(failure(ErrorCode::Unsupported, "unused message operation")) }
    fn delegate_task(&self, _task_id: &str, _actor: &str, _agent_id: &str) -> Result<JsonValue, WeftonError> { Err(failure(ErrorCode::Unsupported, "unused message operation")) }
    fn report_task(&self, _task_id: &str, _actor: &str, _artifacts: &[JsonValue], _checks: &[JsonValue], _summary: Option<&str>) -> Result<JsonValue, WeftonError> { Err(failure(ErrorCode::Unsupported, "unused message operation")) }
    fn cancel_task(&self, _task_id: &str, _actor: &str) -> Result<JsonValue, WeftonError> { Err(failure(ErrorCode::Unsupported, "unused message operation")) }
    fn list_tasks(&self, _project_id: &str) -> Result<Vec<JsonValue>, WeftonError> { Err(failure(ErrorCode::Unsupported, "unused message operation")) }
    fn withdraw_message(&self, _message_id: &str, _actor: &str, _reason: &str) -> Result<JsonValue, WeftonError> { Err(failure(ErrorCode::Unsupported, "unused message operation")) }
    fn say_agent(&self, _request: &me::SayRequest) -> Result<JsonValue, WeftonError> { Err(failure(ErrorCode::Unsupported, "unused message operation")) }
    fn wait_for_events(&self, _request: &me::WaitRequest) -> Result<JsonValue, WeftonError> { Err(failure(ErrorCode::Unsupported, "unused message operation")) }
    fn lock_dispatch_replies(&self, _: &str) -> Result<Box<dyn AdvisoryLock>, WeftonError> { use wefton_state_ports::store::StorePort; self.project_store()?.acquire_file_lock(std::path::Path::new("locks/dispatch-replies.lock"), &wefton_state_ports::store::default_lock_options()) }
    fn dispatch_applied(&self, _: &str, key: &str) -> Result<Option<JsonValue>, WeftonError> { use wefton_state_ports::store::StorePort; Ok(self.project_store()?.get("dispatch-applied", key)?.and_then(|r| r.fields.get("outcome").cloned())) }
    fn record_dispatch_applied(&self, _: &str, key: &str, value: &JsonValue) -> Result<(), WeftonError> { use wefton_state_ports::store::StorePort; self.project_store()?.insert("dispatch-applied", &InsertRecord { id: key.into(), fields: [("outcome".into(), value.clone())].into() })?; Ok(()) }
    fn dispatch_action(&self, _id: &str, _actor: &str, _action: &me::DispatchAction) -> Result<JsonValue, WeftonError> { Err(failure(ErrorCode::Unsupported, "unused message operation")) }
    fn queue(&self, _: &str, _: &str, _: u64, _: u32) -> Result<JsonValue, WeftonError> { Ok(JsonValue::Object([("items".into(), JsonValue::Array(vec![JsonValue::Object([("id".into(), JsonValue::String("m1".into())), ("status".into(), JsonValue::String("QUEUED".into())), ("consuming".into(), JsonValue::Bool(false))].into())])), ("nextCursor".into(), JsonValue::Number(JsonNumber::Unsigned(1)))].into())) }
    fn advance_delivery(&self, message_id: &str, actor: &str, to: wefton_contracts::proto_vocab::DeliveryState, outcome: Option<&str>) -> Result<JsonValue, WeftonError> { self.advanced.lock().unwrap().push((message_id.into(), format!("{actor}->{to:?}:{outcome:?}"))); Ok(JsonValue::Null) }
    fn inbox(&self, agent_id: &str, _cursor: u64, _limit: u32) -> Result<JsonValue, WeftonError> {
        let items = self
            .sent
            .lock()
            .unwrap()
            .iter()
            .filter(|env| env.to == agent_id)
            .map(|env| {
                JsonValue::Object(
                    [
                        ("id".into(), JsonValue::String(env.message_id.clone())),
                        ("status".into(), JsonValue::String("QUEUED".into())),
                        ("consuming".into(), JsonValue::Bool(false)),
                        (
                            "type".into(),
                            JsonValue::String(format!("{:?}", env.message_type)),
                        ),
                        ("from".into(), JsonValue::String(env.from.clone())),
                        ("body".into(), JsonValue::Object(env.body.clone())),
                        (
                            "idempotency_key".into(),
                            JsonValue::String(env.idempotency_key.clone()),
                        ),
                    ]
                    .into(),
                )
            })
            .collect();
        Ok(JsonValue::Object(
            [
                ("items".into(), JsonValue::Array(items)),
                (
                    "nextCursor".into(),
                    JsonValue::Number(JsonNumber::Unsigned(1)),
                ),
            ]
            .into(),
        ))
    }
    fn send(&self, input: &pe::EnvelopeInput) -> Result<pe::Envelope, WeftonError> {
        use wefton_state_ports::store::StorePort;
        if input.idempotency_key.trim().is_empty() {
            return Err(Self::refuse(
                ErrorCode::InvalidInput,
                "idempotencyKey must be a non-empty string",
            ));
        }
        let roster = self.roster_ids(&input.project_id);
        for id in [&input.from, &input.to] {
            if !roster.iter().any(|member| member == id) {
                return Err(Self::refuse(ErrorCode::NotFound, "agent not found in project"));
            }
        }
        if let Some(task_id) = &input.task_id
            && self.project_store()?.get("tasks", task_id)?.is_none()
        {
            return Err(Self::refuse(ErrorCode::NotFound, "task not found"));
        }
        if input.idempotency_key.starts_with("turn-refusals:")
            && self
                .fail_refusals_note
                .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(Self::refuse(ErrorCode::IoError, "refusals note send fails"));
        }
        let mut sent = self.sent.lock().unwrap();
        if let Some(existing) = sent.iter().find(|env| {
            env.project_id == input.project_id && env.idempotency_key == input.idempotency_key
        }) {
            if existing.from == input.from
                && existing.to == input.to
                && existing.message_type == input.message_type
                && existing.body == input.body
                && existing.task_id == input.task_id
            {
                return Ok(existing.clone());
            }
            return Err(Self::refuse(
                ErrorCode::Conflict,
                "idempotency key reused with different content",
            ));
        }
        let envelope = pe::Envelope {
            schema_version: "1".into(),
            message_id: format!("env-{}", sent.len() + 1),
            project_id: input.project_id.clone(),
            from: input.from.clone(),
            to: input.to.clone(),
            message_type: input.message_type.clone(),
            body: input.body.clone(),
            idempotency_key: input.idempotency_key.clone(),
            task_id: input.task_id.clone(),
            thread_id: None,
            correlation_id: None,
            priority: wefton_contracts::proto_vocab::MessagePriority::Normal,
            response_required: input.response_required.unwrap_or(false),
            context_policy: input.context_policy.clone(),
        };
        sent.push(envelope.clone());
        Ok(envelope)
    }
}

struct Git;
impl exproc::GitRunPort for Git {
    fn run_git(
        &self,
        cwd: &std::path::Path,
        args: &[String],
        _env: &wefton_contracts::child_env::ChildEnvironment,
        _input: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<exproc::GitRunOutput, WeftonError> {
        let output = wefton_testkit::git::command()
            .arg("-C")
            .arg(cwd)
            .args(args)
            .output()
            .map_err(|_| failure(ErrorCode::IoError, "git unavailable"))?;
        Ok(exproc::GitRunOutput {
            exit_code: output.status.code().unwrap_or(1),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FailMode {
    Auth,
    Quota,
    Transport,
    ToolLimit,
    Cancelled,
    Answered,
}

/// Per-run extras a table row sets after `build_rig`: the refusals
/// the scripted turn carries and the reply text it ended with.
#[derive(Default)]
struct Extra {
    refusals: Vec<tc::TurnRefusal>,
    reply: Option<String>,
}

struct Transport {
    locks: Locks,
    mode: Mutex<FailMode>,
    worktree: Mutex<std::path::PathBuf>,
    sent: Mutex<Vec<tc::TurnRequest>>,
    extra: Mutex<Extra>,
}
impl Transport {
    fn reason(&self) -> &'static str {
        match *self.mode.lock().unwrap() {
            FailMode::Auth => "authentication error: invalid api key rejected",
            FailMode::Quota => "usage limit reached; resets in 5 minutes",
            FailMode::Transport => "authentication error: transport refused the turn",
            FailMode::ToolLimit => "timeout_tool",
            FailMode::Cancelled => "cancelled",
            FailMode::Answered => "answered",
        }
    }
    fn terminal_event(&self, request: &tc::TurnRequest, on_event: &mut dyn FnMut(tc::TurnEvent)) {
        on_event(tc::TurnEvent {
            turn_id: request.turn_id.clone(),
            runtime_session_id: request.runtime_session_id.clone(),
            request_message_ids: vec![request.message_id.clone()],
            observed_at: std::time::UNIX_EPOCH,
            event: tc::TurnEventKind::Progress {
                detail: JsonValue::Object(
                    [
                        (
                            "kind".into(),
                            JsonValue::String("native_rpc_terminal".into()),
                        ),
                        ("method".into(), JsonValue::String("turn/completed".into())),
                        (
                            "error_message".into(),
                            JsonValue::String(self.reason().into()),
                        ),
                    ]
                    .into(),
                ),
            },
        });
    }
    fn change_twelve_paths(&self) {
        let worktree = self.worktree.lock().unwrap().clone();
        let mut names: Vec<String> = (0..10).map(|index| format!("f{index}.js")).collect();
        names.push("x-report.txt".to_string());
        names.push("f11.js".to_string());
        for name in names {
            std::fs::write(
                worktree.join(&name),
                format!("terminal notice fixture {name}\n"),
            )
            .unwrap();
        }
    }
    fn failed_result(&self, request: &tc::TurnRequest) -> tc::TurnResult {
        // Shaped as a real transport shapes it: the typed kind from the
        // vendor's field and the masked words apart; the host reads
        // only those, never the reason or the progress text.
        let mode = *self.mode.lock().unwrap();
        let (class, detail) = match mode {
            FailMode::Auth => (
                Some(tc::FailureClass::AuthFailed),
                Some(self.reason().to_string()),
            ),
            FailMode::Quota => (
                Some(tc::FailureClass::QuotaExhausted),
                Some(self.reason().to_string()),
            ),
            _ => (None, None),
        };
        tc::TurnResult {
            failure_class: class,
            failure_detail: detail,
            failure_retry_after_ms: None,
            quota_windows: Vec::new(),
            refusals: Vec::new(),
            ok: false,
            status: tc::TurnStatus::Failed,
            reply: None,
            reason: Some(self.reason().into()),
            turn_id: request.turn_id.clone(),
            runtime_session_id: request.runtime_session_id.clone(),
            request_message_ids: vec![request.message_id.clone()],
            addressed_message_ids: Vec::new(),
            duration_ms: 1,
            exit_code: Some(1),
            os_error_code: None,
            cleanup: tc::CleanupStatus::VerifiedStopped,
            usage: None,
        }
    }
}
impl TransportPort for Transport {
    fn runtime_id(&self) -> Option<&str> {
        Some("openai.codex")
    }
    fn open_runtime(&self, request: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        let _ = request;
        Ok("fixture-runtime-session".into())
    }
    fn resume_runtime(
        &self,
        id: &str,
        request: &RuntimeOpenRequest,
    ) -> Result<String, WeftonError> {
        let _ = request;
        Ok(id.into())
    }
    fn send_turn(
        &self,
        _: &tc::TurnRequest,
        _: &mut dyn FnMut(tc::TurnEvent),
    ) -> Result<tc::TurnResult, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "unguarded send is unused"))
    }
    fn send_turn_with_acceptance(
        &self,
        request: &tc::TurnRequest,
        on_accept: &mut dyn FnMut(&str) -> Result<(), WeftonError>,
        on_event: &mut dyn FnMut(tc::TurnEvent),
    ) -> Result<tc::TurnResult, WeftonError> {
        self.sent.lock().unwrap().push(request.clone());
        on_accept("runtime-turn")?;
        self.change_twelve_paths();
        if *self.mode.lock().unwrap() == FailMode::ToolLimit {
            on_event(tc::TurnEvent {
                turn_id: request.turn_id.clone(),
                runtime_session_id: request.runtime_session_id.clone(),
                request_message_ids: vec![request.message_id.clone()],
                observed_at: std::time::SystemTime::now(),
                event: tc::TurnEventKind::ToolStart {
                    activity_id: "build".into(),
                },
            });
        }
        let mode = *self.mode.lock().unwrap();
        if mode != FailMode::Answered {
            self.terminal_event(request, on_event);
        }
        if mode == FailMode::Transport {
            let extra = self.extra.lock().unwrap();
            let mut details: std::collections::BTreeMap<String, JsonValue> = [
                ("reason".into(), JsonValue::String("auth_failed".into())),
                (
                    "message".into(),
                    JsonValue::String(self.reason().to_string()),
                ),
                (
                    "failure_class".into(),
                    JsonValue::String("auth_failed".into()),
                ),
                (
                    wefton_contracts::vendor_fault::VENDOR_WORDS_DETAIL_KEY.into(),
                    JsonValue::String(self.reason().to_string()),
                ),
            ]
            .into();
            if !extra.refusals.is_empty() {
                details.insert(
                    tc::REFUSALS_DETAIL_KEY.into(),
                    tc::refusals_detail_value(&extra.refusals),
                );
            }
            return Err(WeftonError {
                code: ErrorCode::Forbidden,
                message: self.reason().into(),
                details,
            });
        }
        let mut result = self.failed_result(request);
        {
            let extra = self.extra.lock().unwrap();
            result.refusals = extra.refusals.clone();
            result.reply = extra.reply.clone();
        }
        match mode {
            FailMode::ToolLimit => {
                result.status = tc::TurnStatus::TimedOut;
                result.duration_ms = 96 * 60_000;
            }
            FailMode::Cancelled => {
                result.status = tc::TurnStatus::Cancelled;
                result.reason = Some("cancelled".into());
            }
            FailMode::Answered => {
                result.status = tc::TurnStatus::Completed;
                result.ok = true;
                result.reason = None;
                result.addressed_message_ids = vec![request.message_id.clone()];
                if result.reply.is_none() {
                    result.reply = Some("the work is done".into());
                }
            }
            FailMode::Auth | FailMode::Quota | FailMode::Transport => {}
        }
        Ok(result)
    }
    fn steer(
        &self,
        _: &wefton_contracts::steer::SteerRequest,
    ) -> Result<wefton_contracts::steer::SteerOutcome, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "steer is unused"))
    }
    fn interrupt(&self, request: &tc::CancellationRequest) -> Result<tc::TurnResult, WeftonError> {
        Err(failure(
            ErrorCode::NotFound,
            &format!("unused {}", request.turn_id),
        ))
    }
    fn drain(&self, request: &tc::CloseRequest) -> tc::CloseResult {
        tc::CloseResult {
            runtime_session_id: request.runtime_session_id.clone(),
            cleanup: tc::CleanupStatus::VerifiedStopped,
            reason: None,
        }
    }
}

/// The data folder of one test: removed when the rig goes, also when the
/// test fails, so no test can forget it.
struct Home(std::path::PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Rig {
    services: Arc<wefton_feature_ports::compose::ServiceHandles>,
    _fixture: run_host_launch_support::fixture_data_dir::FixtureCleanup,
    session: Arc<dyn SessionService>,
    state: Arc<wefton_storage::st_store::StorageStatePorts>,
    transport: Arc<Transport>,
    agents: Arc<Agents>,
    messages: Arc<Messages>,
    work: std::path::PathBuf,
    run_seq: AtomicUsize,
    // Last: the stores above close first.
    home: Home,
}

fn temp_root(test: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "wefton terminal 通知 {}-{}",
        test,
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.canonicalize().unwrap();
    std::fs::create_dir_all(root.join("locks")).unwrap();
    let work = root.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let init = wefton_testkit::git::command()
        .arg("init")
        .arg(&work)
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "git init failed for {}",
        work.display()
    );
    eprintln!("temp_data_dir={}", root.display());
    (root, work)
}

fn build_rig(test: &str, mode: FailMode) -> Rig {
    use std::time::Duration;
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
    let (data_dir, work) = temp_root(test);
    let locks = Locks::default();
    let transport = Arc::new(Transport {
        locks: locks.clone(),
        mode: Mutex::new(mode),
        worktree: Mutex::new(work.clone()),
        sent: Mutex::default(),
        extra: Mutex::default(),
    });
    let clock = Arc::new(FixedClock::default());
    let (mut state_inputs, mut execution, _fake, _fs, fixture_cleanup) =
        adapters::inputs(clock.clone(), transport.clone());

    let state = Arc::new(storage_state_ports(
        open_file_store(FileStoreOptions {
            dir: data_dir.clone(),
            lock_timeout: Duration::from_secs(5),
            max_cache_bytes: 0,
        }),
        open_audit_log(AuditLogOptions {
            file: data_dir.join("audit.log"),
            lock_timeout: Duration::from_secs(5),
            max_segment_bytes: 5_000_000,
        }),
        Box::new(adapters::InputFake::default()),
        Box::new(adapters::InputFake::default()),
    ));
    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.into(),
                fields: [
                    ("name".into(), JsonValue::String("project".into())),
                    (
                        "repo".into(),
                        JsonValue::String(data_dir.to_string_lossy().into_owned()),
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
    let project = state.project_store(PROJECT).unwrap();
    project
        .insert(
            "messages",
            &InsertRecord {
                id: "m1".into(),
                fields: [
                    ("project_id".into(), JsonValue::String(PROJECT.into())),
                    ("from".into(), JsonValue::String(SENDER.into())),
                    ("to".into(), JsonValue::String(AGENT.into())),
                    ("task_id".into(), JsonValue::String("t1".into())),
                    (
                        "body".into(),
                        JsonValue::Object(
                            [("text".into(), JsonValue::String("assembled prompt".into()))].into(),
                        ),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    project
        .insert(
            "tasks",
            &InsertRecord {
                id: "t1".into(),
                fields: [
                    ("projectId".into(), JsonValue::String(PROJECT.into())),
                    ("state".into(), JsonValue::String("READY".into())),
                    ("assignee".into(), JsonValue::String(AGENT.into())),
                    ("creator".into(), JsonValue::String(SENDER.into())),
                    ("description".into(), JsonValue::String("brief".into())),
                ]
                .into(),
            },
        )
        .unwrap();
    state_inputs.state = state.clone();
    state_inputs.data_dir = data_dir.clone();
    execution.git_run = Arc::new(Git);
    execution.platform_scope.data_dir_identity = data_dir.to_string_lossy().into_owned();
    let mut graph = service_graph(1).unwrap();
    let services = Arc::new(service_handles(&graph));
    let projects = Arc::new(Projects);
    let plugins = Arc::new(Plugins);
    let agents = Arc::new(Agents {
        locks: locks.clone(),
        worktree: Mutex::new(work.to_string_lossy().into_owned()),
        queue: Mutex::default(),
    });
    let messages = Arc::new(Messages {
        agents: agents.clone(),
        state: state.clone(),
        sent: Mutex::default(),
        advanced: Mutex::default(),
        fail_refusals_note: std::sync::atomic::AtomicBool::new(false),
    });

    let ports: Arc<dyn StatePorts> = state.clone();
    let recovery = Arc::new(
        wefton_messages::tasks_messages::recovery_settlement::recovery_settlement(
            ports.clone(),
            wefton_messages::tasks_messages::recovery_journal::recovery_journal(ports.clone()),
            wefton_messages::msg_failures::message_failures_store(ports, clock.clone()),
        ),
    );
    for service in [
        BoundService::MessageRecovery(recovery),
        BoundService::Agents(agents.clone()),
        BoundService::Projects(projects),
        BoundService::Messages(messages.clone()),
        BoundService::Plugins(plugins),
        BoundService::Models(Arc::new(Models)),
        BoundService::Usage(Arc::new(run_host_launch_support::Usage)),
        BoundService::Lifecycle(Arc::new(run_host_launch_support::Lifecycle)),
        BoundService::LifecycleClocks(clock),
        BoundService::Effects(Arc::new(AllowAll)),
    ] {
        bind_service(&services, service).unwrap();
    }
    wefton_sessions::session_command::construct(&state_inputs, &execution, &services).unwrap();
    let unused = graph_support::owner();
    for (slot, bound) in graph_support::bindings(&unused) {
        if !matches!(
            slot,
            ServiceSlot::Agents
                | ServiceSlot::Projects
                | ServiceSlot::Messages
                | ServiceSlot::MessageRecovery
                | ServiceSlot::Plugins
                | ServiceSlot::Models
                | ServiceSlot::Usage
                | ServiceSlot::Lifecycle
                | ServiceSlot::Effects
                | ServiceSlot::Sessions
                | ServiceSlot::Recovery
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
        _fixture: fixture_cleanup,
        services,
        session,
        state,
        transport,
        agents,
        messages,
        home: Home(data_dir),
        work,
        run_seq: AtomicUsize::new(0),
    }
}

fn step_request(rig: &Rig, model: Option<&str>) -> SessionHostRequest {
    let run = rig.run_seq.fetch_add(1, Ordering::SeqCst) + 1;
    SessionHostRequest {
        agent: AGENT.into(),
        project: Some(PROJECT.into()),
        write: true,
        actor: Some("human:test".into()),
        model: model.map(str::to_string),
        effort: None,
        poll_ms: None,
        max_hops: None,
        idle_exit_ms: None,
        instructions: None,
        no_instructions: false,
        once: true,
        fresh: false,
        context: None,
        ignore_quota: false,
        operation_budget_ms: Some(1_234),
        run_id: Some(format!("run{run}")),
        data_dir: None,
    }
}

fn terminal_reason(error: &WeftonError) -> &str {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.as_str(),
        other => panic!("terminal error has no reason: {other:?}"),
    }
}

fn settled_rows(rig: &Rig, request_id: &str) -> Vec<StoredRecord> {
    rig.state
        .project_store(PROJECT)
        .unwrap()
        .list("settled-replies", &|row| {
            matches!(row.fields.get("message_id"), Some(JsonValue::String(id)) if id == request_id)
        })
        .unwrap()
}

fn settled_text(rig: &Rig, request_id: &str) -> String {
    let rows = settled_rows(rig, request_id);
    assert_eq!(rows.len(), 1, "one durable reply for {request_id}");
    match rows[0].fields.get("reply") {
        Some(JsonValue::String(reply)) => reply.clone(),
        other => panic!("settled reply text missing: {other:?}"),
    }
}

fn canonical_inbox_bytes(body: &std::collections::BTreeMap<String, JsonValue>) -> String {
    wefton_sessions::notice_builder::canonical_notice_bytes(&JsonValue::Object(body.clone()))
}

fn field<'a>(value: &'a JsonValue, key: &str) -> &'a JsonValue {
    let JsonValue::Object(fields) = value else {
        panic!("expected object for {key}");
    };
    fields.get(key).unwrap_or_else(|| panic!("missing {key}"))
}

fn text_of(value: &JsonValue, key: &str) -> String {
    match field(value, key) {
        JsonValue::String(text) => text.clone(),
        other => panic!("expected string for {key}: {other:?}"),
    }
}

fn changed_paths_of(body: &JsonValue) -> Vec<String> {
    match field(field(body, "changed_files"), "paths") {
        JsonValue::Array(paths) => paths
            .iter()
            .map(|path| match path {
                JsonValue::String(path) => path.clone(),
                other => panic!("expected path string: {other:?}"),
            })
            .collect(),
        other => panic!("expected paths array: {other:?}"),
    }
}

#[test]
fn failed_turn_keeps_a_long_report_path_in_the_inbox() {
    let rig = build_rig("long-report", FailMode::Auth);
    let relative = format!("{}/long-report.txt", "a-component".repeat(55));
    // Make each component short enough for the filesystem while keeping the
    // full path longer than the notice's display limit.
    let relative = relative
        .as_bytes()
        .chunks(80)
        .map(|chunk| std::str::from_utf8(chunk).unwrap())
        .collect::<Vec<_>>()
        .join("/");
    let file = rig.work.join(&relative);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "report").unwrap();
    assert!(
        wefton_testkit::git::command()
            .current_dir(&rig.work)
            .args(["add", "-N", "--", &relative])
            .status()
            .unwrap()
            .success()
    );
    rig.session
        .run_host(&step_request(&rig, None))
        .expect_err("terminal failure");
    let sent = rig.messages.sent.lock().unwrap();
    let body = JsonValue::Object(sent[0].body.clone());
    assert!(changed_paths_of(&body).contains(&relative), "{body:?}");
    assert_eq!(text_of(&body, "report_path"), relative);
}

#[test]
fn f1_auth_failed_terminal_notice_once() {
    let rig = build_rig("f1", FailMode::Auth);
    let error = rig
        .session
        .run_host(&step_request(&rig, None))
        .expect_err("terminal failure must not complete");
    assert_eq!(terminal_reason(&error), "turn_not_completed");
    let notice = {
        let sent = rig.messages.sent.lock().unwrap();
        assert_eq!(sent.len(), 1, "exactly one inbox payload");
        sent[0].clone()
    };
    assert_eq!(notice.from, AGENT);
    assert_eq!(notice.to, SENDER);
    assert_eq!(
        notice.message_type,
        wefton_contracts::proto_vocab::MessageType::Blocker
    );
    let route_turn = rig
        .transport
        .sent
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .turn_id
        .clone();
    // Each failed turn tells its own failure on its own key.
    assert_eq!(notice.idempotency_key, format!("error:m1:{route_turn}"));
    assert_eq!(
        text_of(&JsonValue::Object(notice.body.clone()), "inReplyTo"),
        "m1"
    );
    assert_eq!(
        text_of(&JsonValue::Object(notice.body.clone()), "reason"),
        "auth_failed"
    );
    let text = text_of(&JsonValue::Object(notice.body.clone()), "text");
    assert!(
        text.contains("Worker request m1 failed after 1 attempt(s)"),
        "{text}"
    );
    assert!(text.contains("12 changed file(s)"), "{text}");
    assert!(text.contains("x-report.txt"), "{text}");
    assert!(
        text.contains(&format!(
            "Inspect the run with: wefton runner status --project {PROJECT} --json"
        )),
        "{text}"
    );
    assert!(text.contains("工作者要求"), "{text}");
    assert!(text.contains("檢視執行"), "{text}");
    let body = JsonValue::Object(notice.body.clone());
    assert_eq!(changed_paths_of(&body).len(), 12);
    assert!(changed_paths_of(&body).contains(&"x-report.txt".to_string()));
    assert!(changed_paths_of(&body).contains(&"f11.js".to_string()));
    assert_eq!(text_of(&body, "report_path"), "x-report.txt");
    assert_eq!(
        text_of(field(&body, "failure_details"), "reason"),
        "auth_failed"
    );
    assert!(text_of(field(&body, "inspect_guidance"), "en").contains("Inspect the run with:"));
    assert!(text_of(field(&body, "inspect_guidance"), "zh_tw").contains("檢視執行"));
    let inbox = rig.messages.inbox(SENDER, 0, 100).unwrap();
    let JsonValue::Array(items) = field(&inbox, "items") else {
        panic!("inbox items missing");
    };
    assert_eq!(items.len(), 1);
    assert_eq!(text_of(&items[0], "from"), AGENT);
    assert_eq!(
        text_of(field(&items[0], "body"), "text"),
        text,
        "inbox bytes equal the durable reply bytes"
    );
    let settled = settled_text(&rig, "m1");
    assert_eq!(
        settled,
        canonical_inbox_bytes(&notice.body),
        "durable reply bytes equal the inbox payload bytes"
    );
    assert!(settled.contains("\"attempts\":1"), "{settled}");
    assert!(settled.contains("\"count\":12"), "{settled}");
    assert!(settled.contains("x-report.txt"), "{settled}");
    assert!(settled.contains("f11.js"), "{settled}");
    assert!(
        settled.contains("\"report_path\":\"x-report.txt\""),
        "{settled}"
    );
    assert!(settled.contains("\"reason\":\"auth_failed\""), "{settled}");
    assert!(settled.contains("invalid api key"), "{settled}");
    assert!(
        settled.contains(&format!(
            "Inspect the run with: wefton runner status --project {PROJECT} --json"
        )),
        "{settled}"
    );
    assert!(settled.contains("檢視執行"), "{settled}");
    assert!(
        settled.contains("Worker request m1 failed after 1 attempt(s)"),
        "{settled}"
    );
    assert!(settled.contains("工作者要求"), "{settled}");
    let rows = settled_rows(&rig, "m1");
    let addressed = Some(&JsonValue::Array(vec![JsonValue::String("m1".into())]));
    assert_eq!(rows[0].fields.get("addressed_message_ids"), addressed);
}

/// A turn that fails without crashing still keys its notice with the
/// turn: after a real `message retry` (the request comes back marked
/// retried) the same request fails again and the second failure is told
/// too, not swallowed as a duplicate. A second pass that is not a retry
/// stays silent on the settled request (see f4).
#[test]
fn second_failure_after_retry_is_told_too() {
    let rig = build_rig("retry-told", FailMode::Auth);
    let project = rig.state.project_store(PROJECT).unwrap();
    let queued = project.get("messages", "m1").unwrap().unwrap();
    rig.session
        .run_host(&step_request(&rig, None))
        .expect_err("the first failure must not complete");
    // `message retry` puts the same request back in the queue marked
    // retried; the settled receipts of the first turn stay.
    let current = project.get("messages", "m1").unwrap().unwrap();
    project
        .update("messages", "m1", Some(current.version), &mut |row| {
            row.fields = queued.fields.clone();
            row.fields
                .insert("outcome".into(), JsonValue::String("retried".into()));
            Ok(None)
        })
        .unwrap();
    rig.session
        .run_host(&step_request(&rig, None))
        .expect_err("the second failure must not complete");
    let sent = rig.messages.sent.lock().unwrap();
    assert_eq!(sent.len(), 2, "each failed turn tells its own failure");
    assert_ne!(
        sent[0].idempotency_key, sent[1].idempotency_key,
        "the two failures must not share one notice key"
    );
    for notice in sent.iter() {
        assert!(
            notice.idempotency_key.starts_with("error:m1:"),
            "unexpected notice key: {}",
            notice.idempotency_key
        );
    }
}

#[test]
fn f2_quota_wait_notifies_leader_without_terminal_settlement() {
    let rig = build_rig("f2", FailMode::Quota);
    let error = rig
        .session
        .run_host(&step_request(&rig, Some("sample-model")))
        .expect_err("quota holds the turn");
    assert_eq!(terminal_reason(&error), "runtime_quota_held");
    let sent = rig.messages.sent.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].to, SENDER);
    let body = JsonValue::Object(sent[0].body.clone());
    assert_eq!(text_of(&body, "reason"), "QUOTA_WAIT");
    assert_eq!(text_of(&body, "runtime"), "openai.codex");
    assert_eq!(field(&body, "reset_at_ms"), &error.details["reset_at_ms"]);
    let text = text_of(&body, "text");
    assert!(
        text.contains(wefton_usage_rules::present::CODEX_RESET_NOTICE),
        "{text}"
    );
    for part in [
        "sample-model",
        "quota exhausted",
        "配額已用盡",
        "reset",
        "重設",
    ] {
        assert!(text.contains(part), "{text}");
    }
    assert!(settled_rows(&rig, "m1").is_empty());
    drop(sent);
}

#[test]
fn f3_settled_reply_under_durable_key_matches_inbox() {
    let rig = build_rig("f3", FailMode::Auth);
    let error = rig
        .session
        .run_host(&step_request(&rig, None))
        .expect_err("terminal failure must not complete");
    assert_eq!(terminal_reason(&error), "turn_not_completed");
    let sent = rig.messages.sent.lock().unwrap();
    assert_eq!(sent.len(), 1, "exactly one inbox payload");
    let expected = canonical_inbox_bytes(&sent[0].body);
    drop(sent);
    let resolved = settled_text(&rig, "m1");
    assert_eq!(
        resolved, expected,
        "durable reply bytes equal the inbox payload bytes"
    );
    assert!(resolved.contains("Worker request m1 failed"), "{resolved}");
    assert!(resolved.contains("\"attempts\":1"), "{resolved}");
    assert!(resolved.contains("x-report.txt"), "{resolved}");
    assert!(resolved.contains("f11.js"), "{resolved}");
    assert!(!resolved.contains("run_failed"), "{resolved}");
    assert!(!resolved.contains("no_reply"), "{resolved}");
    let stages = rig
        .state
        .project_store(PROJECT)
        .unwrap()
        .list("reply-settlements", &|row| {
            matches!(row.fields.get("message_id"), Some(JsonValue::String(id)) if id == "m1")
        })
        .unwrap();
    assert_eq!(stages.len(), 1, "one production stage for m1");
    assert_eq!(
        stages[0].fields.get("settled"),
        Some(&JsonValue::Bool(true)),
        "production settlement marked the stage settled"
    );
    assert_eq!(
        stages[0].fields.get("reply"),
        Some(&JsonValue::String(resolved)),
        "stage carries the settled bytes"
    );
}

#[test]
fn f4_replay_sends_nothing_new() {
    let rig = build_rig("f4", FailMode::Auth);
    let first = rig.session.run_host(&step_request(&rig, None));
    assert_eq!(
        terminal_reason(&first.expect_err("first pass fails")),
        "turn_not_completed"
    );
    assert_eq!(rig.messages.sent.lock().unwrap().len(), 1);
    assert_eq!(settled_rows(&rig, "m1").len(), 1);
    let second = rig.session.run_host(&step_request(&rig, None));
    assert_eq!(
        terminal_reason(&second.expect_err("replay still fails")),
        "turn_not_completed"
    );
    // A second pass that is not a retry tells nothing new on the settled
    // request (main's guard); a real retry is told under its own turn key
    // (see second_failure_after_retry_is_told_too).
    assert_eq!(
        rig.messages.sent.lock().unwrap().len(),
        1,
        "replay sends no second payload"
    );
    assert_eq!(
        settled_rows(&rig, "m1").len(),
        1,
        "replay settles nothing new"
    );
}

#[test]
fn renamed_report_notice_uses_new_path() {
    let rig = build_rig("rename", FailMode::Auth);
    let git = |args: &[&str]| {
        wefton_testkit::git::command()
            .arg("-C")
            .arg(&rig.work)
            .args(args)
            .output()
            .expect("git binary runs")
    };
    assert!(
        git(&["config", "user.email", "fixture@example.com"])
            .status
            .success()
    );
    assert!(git(&["config", "user.name", "fixture"]).status.success());
    assert!(git(&["config", "status.renames", "true"]).status.success());
    std::fs::write(rig.work.join("old-report.txt"), "report\n").unwrap();
    assert!(git(&["add", "-A"]).status.success());
    assert!(git(&["commit", "-qm", "base"]).status.success());
    assert!(
        git(&["mv", "old-report.txt", "new-report.txt"])
            .status
            .success()
    );
    let error = rig
        .session
        .run_host(&step_request(&rig, None))
        .expect_err("terminal failure must not complete");
    assert_eq!(terminal_reason(&error), "turn_not_completed");
    let sent = rig.messages.sent.lock().unwrap();
    assert_eq!(sent.len(), 1, "exactly one inbox payload");
    let body = JsonValue::Object(sent[0].body.clone());
    let paths = changed_paths_of(&body);
    assert_eq!(paths.len(), 13, "{paths:?}");
    assert!(paths.contains(&"new-report.txt".to_string()), "{paths:?}");
    assert!(!paths.contains(&"old-report.txt".to_string()), "{paths:?}");
    assert_eq!(text_of(&body, "report_path"), "new-report.txt");
    drop(sent);
}

#[test]
fn edge_transport_error_terminal_notice_once() {
    let rig = build_rig("edge", FailMode::Transport);
    let error = rig
        .session
        .run_host(&step_request(&rig, None))
        .expect_err("transport error must not complete");
    assert_eq!(terminal_reason(&error), "auth_failed");
    let sent = rig.messages.sent.lock().unwrap();
    assert_eq!(sent.len(), 1, "exactly one inbox payload");
    let body = JsonValue::Object(sent[0].body.clone());
    assert_eq!(text_of(&body, "reason"), "auth_failed");
    assert_eq!(changed_paths_of(&body).len(), 12);
    assert_eq!(settled_rows(&rig, "m1").len(), 1);
    drop(sent);
    let replay = rig
        .session
        .run_host(&step_request(&rig, None))
        .expect_err("transport replay still fails");
    assert_eq!(terminal_reason(&replay), "auth_failed");
    assert_eq!(rig.messages.sent.lock().unwrap().len(), 1);
    assert_eq!(settled_rows(&rig, "m1").len(), 1);
}

/// A turn a tool's time limit ended says so, and goes on by itself once.
#[test]
fn a_turn_ended_by_the_tool_limit_says_why_and_goes_on_once() {
    let rig = build_rig("limit", FailMode::ToolLimit);
    let store = rig.state.project_store(PROJECT).expect("project store");
    let request = step_request(&rig, None);
    let row_id = format!("{PROJECT}:{AGENT}");
    store
        .insert(
            "runner-running",
            &InsertRecord {
                id: row_id.clone(),
                fields: [
                    ("project_id".into(), JsonValue::String(PROJECT.into())),
                    ("agent_id".into(), JsonValue::String(AGENT.into())),
                    (
                        "run_id".into(),
                        JsonValue::String(request.run_id.clone().expect("run id")),
                    ),
                ]
                .into(),
            },
        )
        .expect("the runner's row of the turn");
    rig.session
        .run_host(&request)
        .expect_err("the turn did not complete");
    let sent = rig.messages.sent.lock().unwrap().clone();
    let question = wefton_contracts::proto_vocab::MessageType::Question;
    let on: Vec<_> = sent.iter().filter(|m| m.message_type == question).collect();
    assert_eq!(on.len(), 1, "{sent:?}");
    assert_eq!(on[0].to, AGENT);
    assert_eq!(on[0].from, SENDER);
    let told = sent
        .iter()
        .find(|m| m.to == SENDER)
        .expect("the leader is told");
    let route_turn = rig
        .transport
        .sent
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .turn_id
        .clone();
    assert_eq!(told.idempotency_key, format!("error:m1:{route_turn}"));
    let body = JsonValue::Object(told.body.clone());
    assert_eq!(text_of(&body, "reason"), "turn_limit");
    let text = text_of(&body, "text");
    for part in [
        "the time limit of a tool",
        "after 96 min",
        "Running then",
        "work is kept",
        "12 changed file(s)",
        "goes on by itself once",
        "自動接續一次",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    let row = store
        .get("runner-running", &row_id)
        .expect("read")
        .expect("row");
    for name in ["sign_ms", "tool_since_ms", "last_activity_ms"] {
        assert!(
            matches!(row.fields.get(name), Some(JsonValue::Number(_))),
            "{name}: {row:?}"
        );
    }
}

/// Kind of end x refusals x partial text,
/// through the real host entry. Every end of a turn tells its
/// refusals in the one sentence; every unanswered end with useful
/// text shows it as partial, with room for at least 2,000 bytes.
#[test]
fn livegc_r5_every_end_tells_its_refusals() {
    fn refusal(kind: &str, title: &str) -> tc::TurnRefusal {
        tc::TurnRefusal {
            kind: kind.into(),
            title: title.into(),
            reason: "DeniedKind".into(),
        }
    }
    let short_refusals = || vec![refusal("edit", "Create"), refusal("exec", "run.sh")];
    let partials: Vec<(&str, Option<String>)> = vec![
        ("none", None),
        ("short", Some("half of the fix".into())),
        ("long", Some("🧰".repeat(1000))),
    ];
    for (shape, mode) in [
        ("failed", FailMode::Auth),
        ("cancelled", FailMode::Cancelled),
        ("timedout", FailMode::ToolLimit),
        ("transport", FailMode::Transport),
        ("answered", FailMode::Answered),
    ] {
        for with_refusals in [false, true] {
            for (partial_name, partial) in &partials {
                let tag = format!(
                    "r5-{shape}-{}-{partial_name}",
                    if with_refusals { "ref" } else { "noref" }
                );
                let rig = build_rig(&tag, mode);
                *rig.transport.extra.lock().unwrap() = Extra {
                    refusals: if with_refusals {
                        short_refusals()
                    } else {
                        Vec::new()
                    },
                    reply: partial.clone(),
                };
                if mode == FailMode::ToolLimit {
                    rig.state
                        .project_store(PROJECT)
                        .expect("project store")
                        .insert(
                            "runner-running",
                            &InsertRecord {
                                id: "row".into(),
                                fields: [("agent_id".into(), JsonValue::String(AGENT.into()))]
                                    .into(),
                            },
                        )
                        .expect("the runner's row of the turn");
                }
                let outcome = rig.session.run_host(&step_request(&rig, None));
                assert_eq!(
                    outcome.is_ok(),
                    mode == FailMode::Answered,
                    "{tag}: {outcome:?}"
                );
                let sent = rig.messages.sent.lock().unwrap().clone();
                let leader_text: String = sent
                    .iter()
                    .filter(|m| m.to == SENDER)
                    .filter_map(|m| {
                        let body = JsonValue::Object(m.body.clone());
                        string_field(&body, "text").map(str::to_string)
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let told = leader_text.contains("permission_refused: ");
                assert_eq!(told, with_refusals, "{tag}: {leader_text:?}");
                if with_refusals {
                    assert!(
                        leader_text.contains("refused 2 actions"),
                        "{tag}: {leader_text:?}"
                    );
                    assert!(leader_text.contains("Create"), "{tag}: {leader_text:?}");
                }
                let partial_shown = leader_text.contains("Partial reply / 部分回覆: ");
                // Every end with an answer shows it; the transport
                // error carries none, and the answered turn sends no
                // terminal notice at all.
                let shows_answer = matches!(
                    mode,
                    FailMode::Auth | FailMode::Cancelled | FailMode::ToolLimit | FailMode::Quota
                ) && partial.is_some();
                assert_eq!(partial_shown, shows_answer, "{tag}: {leader_text:?}");
                if mode == FailMode::Cancelled && *partial_name == "long" {
                    let shown = leader_text.chars().filter(|&c| c == '🧰').count();
                    assert!(
                        shown * 4 >= 2000,
                        "{tag}: the partial keeps its floor, {shown} shown"
                    );
                }
                if mode == FailMode::Answered {
                    assert!(
                        sent.iter()
                            .all(|m| !m.idempotency_key.starts_with("error:")),
                        "{tag}: an answered turn sends no terminal notice: {sent:?}"
                    );
                    let notes = sent
                        .iter()
                        .filter(|m| {
                            m.to == SENDER
                                && reason_of(&JsonValue::Object(m.body.clone()))
                                    == Some("turn_refusals")
                        })
                        .count();
                    assert_eq!(notes, usize::from(with_refusals), "{tag}: {sent:?}");
                    assert_eq!(
                        settled_text(&rig, "m1"),
                        partial.clone().unwrap_or("the work is done".into()),
                        "{tag}: the settled reply is verbatim"
                    );
                    assert!(
                        rig.state
                            .project_store(PROJECT)
                            .expect("project store")
                            .get("turn-refusals-notes", AGENT)
                            .expect("read")
                            .is_none(),
                        "{tag}: the sent note leaves no row"
                    );
                }
            }
        }
    }
}

/// Multibyte names end to end. Refusals with 120
/// emoji kinds and 120 Chinese titles are told short (each at most
/// 80 characters), and the long emoji partial keeps its 2,000 bytes.
#[test]
fn livegc_r5_multibyte_refusals_and_partial_end_to_end() {
    let rig = build_rig("r5multi", FailMode::Cancelled);
    let emoji_kind: String = "😀".repeat(120);
    let chinese_title: String = "中".repeat(120);
    *rig.transport.extra.lock().unwrap() = Extra {
        refusals: (0..7)
            .map(|_| tc::TurnRefusal {
                kind: emoji_kind.clone(),
                title: chinese_title.clone(),
                reason: "DeniedKind".into(),
            })
            .collect(),
        reply: Some("🔧".repeat(1500)),
    };
    rig.session
        .run_host(&step_request(&rig, None))
        .expect_err("the cancelled turn does not complete");
    let sent = rig.messages.sent.lock().unwrap().clone();
    let notice = sent
        .iter()
        .find(|m| m.to == SENDER)
        .expect("the leader is told");
    let body = JsonValue::Object(notice.body.clone());
    let text = text_of(&body, "text");
    assert!(
        text.matches("The vendor ended this answer early: cancelled")
            .count()
            == 1,
        "{text:?}"
    );
    assert!(text.contains("permission_refused: "), "{text:?}");
    assert!(text.contains("refused 7 actions"), "{text:?}");
    assert!(
        text.contains("and 2 more: wefton runner status"),
        "{text:?}"
    );
    assert!(
        !text.contains(&"😀".repeat(80)),
        "each refusal is shown short: {text:?}"
    );
    let shown_partial = text
        .split_once("Partial reply / 部分回覆: ")
        .expect("the partial is shown")
        .1;
    let shown_partial = shown_partial
        .split_once("\n\nThe vendor ended")
        .map_or(shown_partial, |(before, _)| before);
    assert!(
        shown_partial.len() >= 2000,
        "the partial keeps its floor: {} bytes",
        shown_partial.len()
    );
}

/// The note a failed send (or an ended process) lost
/// is found missing and sent by the next round, once.
#[test]
fn livegc_r5_missing_note_is_sent_by_the_next_round_once() {
    let rig = build_rig("r5resend", FailMode::Answered);
    *rig.transport.extra.lock().unwrap() = Extra {
        refusals: vec![tc::TurnRefusal {
            kind: "edit".into(),
            title: "Create".into(),
            reason: "DeniedKind".into(),
        }],
        reply: Some("did it".into()),
    };
    rig.messages
        .fail_refusals_note
        .store(true, Ordering::SeqCst);
    rig.session
        .run_host(&step_request(&rig, None))
        .expect("the answered turn completes");
    assert_eq!(settled_text(&rig, "m1"), "did it");
    let notes = refusals_notes(&rig);
    assert!(notes.is_empty(), "the failed send delivers nothing");
    assert!(
        pending_refusals_row(&rig).is_some(),
        "the missing note stays recorded"
    );
    // The next round: the send works again, another message runs.
    rig.messages
        .fail_refusals_note
        .store(false, Ordering::SeqCst);
    seed_message(&rig, "m2", "t2");
    *rig.transport.extra.lock().unwrap() = Extra {
        refusals: Vec::new(),
        reply: None,
    };
    *rig.transport.mode.lock().unwrap() = FailMode::Auth;
    rig.session
        .run_host(&step_request(&rig, None))
        .expect_err("the second turn fails");
    let notes = refusals_notes(&rig);
    assert_eq!(notes.len(), 1, "the missing note is sent once: {notes:?}");
    assert!(notes[0].contains("permission_refused: "), "{}", notes[0]);
    assert!(
        notes[0].contains("answered despite the refusals"),
        "{}",
        notes[0]
    );
    assert!(
        pending_refusals_row(&rig).is_none(),
        "the sent note leaves no row"
    );
    // A third round sends nothing again.
    seed_message(&rig, "m3", "t3");
    rig.session
        .run_host(&step_request(&rig, None))
        .expect_err("the third turn fails");
    assert_eq!(refusals_notes(&rig).len(), 1, "still exactly one note");
}

fn reason_of(body: &JsonValue) -> Option<&str> {
    string_field(body, "reason")
}

fn string_field<'a>(body: &'a JsonValue, key: &str) -> Option<&'a str> {
    match body {
        JsonValue::Object(fields) => match fields.get(key) {
            Some(JsonValue::String(text)) => Some(text.as_str()),
            _ => None,
        },
        _ => None,
    }
}

fn refusals_notes(rig: &Rig) -> Vec<String> {
    rig.messages
        .sent
        .lock()
        .unwrap()
        .iter()
        .filter(|m| {
            m.to == SENDER && reason_of(&JsonValue::Object(m.body.clone())) == Some("turn_refusals")
        })
        .map(|m| text_of(&JsonValue::Object(m.body.clone()), "text"))
        .collect()
}

fn pending_refusals_row(rig: &Rig) -> Option<StoredRecord> {
    rig.state
        .project_store(PROJECT)
        .expect("project store")
        .get("turn-refusals-notes", AGENT)
        .expect("read")
}

fn seed_message(rig: &Rig, id: &str, task: &str) {
    let project = rig.state.project_store(PROJECT).expect("project store");
    project
        .insert(
            "messages",
            &InsertRecord {
                id: id.into(),
                fields: [
                    ("project_id".into(), JsonValue::String(PROJECT.into())),
                    ("from".into(), JsonValue::String(SENDER.into())),
                    ("to".into(), JsonValue::String(AGENT.into())),
                    ("task_id".into(), JsonValue::String(task.into())),
                    (
                        "body".into(),
                        JsonValue::Object(
                            [("text".into(), JsonValue::String("assembled prompt".into()))].into(),
                        ),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    project
        .insert(
            "tasks",
            &InsertRecord {
                id: task.into(),
                fields: [
                    ("projectId".into(), JsonValue::String(PROJECT.into())),
                    ("state".into(), JsonValue::String("READY".into())),
                    ("assignee".into(), JsonValue::String(AGENT.into())),
                    ("creator".into(), JsonValue::String(SENDER.into())),
                    ("description".into(), JsonValue::String("brief".into())),
                ]
                .into(),
            },
        )
        .unwrap();
}

/// The turn that was sent on is ended the same way: it is not sent on again.
#[test]
fn a_turn_sent_on_after_the_tool_limit_is_not_sent_on_twice() {
    let rig = build_rig("limit2", FailMode::ToolLimit);
    let store = rig.state.project_store(PROJECT).expect("project store");
    store
        .update("messages", "m1", None, &mut |row| {
            let mark = JsonValue::String("turn_limit_continue".into());
            match row.fields.get_mut("body") {
                Some(JsonValue::Object(body)) => {
                    body.insert("kind".into(), mark);
                }
                _ => {
                    row.fields.insert(
                        "body".into(),
                        JsonValue::Object([("kind".into(), mark)].into()),
                    );
                }
            }
            Ok(Some(row.clone()))
        })
        .expect("the request is the one that sent the turn on");
    let error = rig
        .session
        .run_host(&step_request(&rig, None))
        .expect_err("the turn did not complete");
    let sent = rig.messages.sent.lock().unwrap().clone();
    assert_eq!(
        sent.len(),
        1,
        "only the leader is told: {sent:?} / {error:?}"
    );
    let text = text_of(&JsonValue::Object(sent[0].body.clone()), "text");
    assert!(text.contains("twice in a row"), "{text}");
}

#[test]
fn a_rig_leaves_no_folder_behind() {
    let rig = build_rig("leftover", FailMode::ToolLimit);
    let home = rig.home.0.clone();
    assert!(home.is_dir());
    drop(rig);
    assert!(!home.exists(), "{}", home.display());
}
