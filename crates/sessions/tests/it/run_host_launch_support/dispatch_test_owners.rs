use std::time::UNIX_EPOCH;
use wefton_contracts::{proto_envelope as pe, usage_outcome_records as uo, usage_records as ucr};
use wefton_feature_ports::{
    agents as ag, messages as me, plugins as pl, projects as pr, sessions as se,
};
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
type R<T> = Result<T, WeftonError>;
fn unsupported() -> WeftonError {
    WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "unused fixture operation".into(),
        details: Default::default(),
    }
}
macro_rules! stubs {
    ($(fn $name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty;)*) => { $(fn $name(&self, $($arg:$ty),*) -> $ret { let _ = ($($arg,)*); Err(unsupported()) })* };
}
struct FixtureLock;
impl ag::AgentLockHandle for FixtureLock {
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
        true
    }
    fn heartbeat(&self) -> R<()> {
        Ok(())
    }
    fn release(self: Box<Self>) -> R<()> {
        Ok(())
    }
}
pub struct Owners {
    pub runtime: String,
    pub limits: std::sync::Arc<std::sync::Mutex<JsonValue>>,
    pub state: std::sync::Arc<super::run_host_launch_support::State>,

    pub report_sink: std::sync::Mutex<Option<std::sync::Arc<dyn me::MessageService>>>,
    /// Opt-in faithful queue: list QUEUED store rows instead of the canned
    /// `m1`. Polling tests need it (follow-ups are real rows); every other
    /// test keeps the legacy single-message behavior.
    pub queue_from_store: std::sync::atomic::AtomicBool,
}
#[rustfmt::skip]
impl pr::ProjectService for Owners {
    stubs! {
    fn worktrees(project_id: &str) -> Result<Vec<pr::WorktreeRecord>, WeftonError>;
    fn select_environment(project_id: &str) -> Result<pr::EnvironmentSelection, WeftonError>;
    fn set_sandbox(request: &pr::SandboxSetRequest, mutate: Option<&mut pr::SandboxMutation>)
        -> Result<pr::ProjectSandbox, WeftonError>;
    fn active_worktree_count(project_id: &str) -> Result<usize, WeftonError>;
    fn open_project(name: &str, repo: Option<&str>, policy: Option<JsonValue>, actor: &str)
        -> Result<pr::ProjectRecord, WeftonError>;
    fn get_project(project_id: &str) -> Result<pr::ProjectRecord, WeftonError>;

    }
    fn projects(&self) -> R<Vec<pr::ProjectRecord>> { Ok(vec![pr::ProjectRecord { id: "p1".into(), name: "project".into(), repo: Some("/repo".into()), policy: JsonValue::Null, created_at: UNIX_EPOCH }]) }
    fn effective_project_limits(&self, _: &str) -> R<JsonValue> { Ok(self.limits.lock().unwrap().clone()) }
}
#[rustfmt::skip]
impl ag::AgentService for Owners {
    stubs! {
    fn roster(project_id: &str) -> Result<Vec<ag::AgentRosterEntry>, WeftonError>;
    fn current_leader(project_id: &str) -> Result<Option<String>, WeftonError>;
    fn admitted_work(project_id: &str) -> Result<Vec<ag::AdmittedWorkSummary>, WeftonError>;
    fn bindings(project_id: &str) -> Result<Vec<ucr::UsageBinding>, WeftonError>;
    fn capabilities(runtime_id: &str) -> Result<Vec<ucr::RuntimeCapabilityRecord>, WeftonError>;
    fn list_agent_rows(_project_id: &str, _status: Option<&str>, _role: Option<&str>, _all:
        bool) -> Result<Vec<JsonValue>, WeftonError>;
    fn spawn_agent(_request: &ag::SpawnRequest) -> Result<JsonValue, WeftonError>;
    fn retire_agent(_request: &ag::RetireRequest) -> Result<Vec<JsonValue>, WeftonError>;
    fn get_agent_refs(_agent_id: &str) -> Result<Vec<JsonValue>, WeftonError>;
    fn inspect_agent(_agent_id: &str, _limit: u32) -> Result<JsonValue, WeftonError>;
    fn leader_status(_project_id: &str) -> Result<JsonValue, WeftonError>;
    fn transfer_leadership(_project_id: &str, _actor: &str, _target_agent_id: &str,
        _expected_epoch: u64) -> Result<JsonValue, WeftonError>;
    fn insights_for(_project_id: &str, _actor: &str, _since: Option<&str>, _group_by:
        &[String], _min_sample: u64) -> Result<JsonValue, WeftonError>;
    fn say_agent(_request: &me::SayRequest) -> Result<JsonValue, WeftonError>;
    fn ask_agent(_request: &se::AskRequest) -> Result<JsonValue, WeftonError>;
    fn begin_ask(_request: &se::AskRequest) -> Result<JsonValue, WeftonError>;
    fn wait_run(_run_id: &str, _timeout: std::time::Duration) -> Result<JsonValue, WeftonError>;
    fn agent_runs(_agent: Option<&str>, _project_id: Option<&str>, _finalize: Option<&str>,
        _actor: Option<&str>, _force: bool, _reason: Option<&str>) -> Result<Vec<JsonValue>,
        WeftonError>;
    fn request_status(_project_id: &str, _request_message_id: &str) -> Result<JsonValue, WeftonError>;
    fn runner_status(_project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError>;
    fn active_worktree_count(project_id: &str) -> Result<usize, WeftonError>;
    }
    fn wait_agent_lock(&self, _: &ag::AgentLockRequest, _: std::time::Duration) -> R<Box<dyn ag::AgentLockHandle>> { Ok(Box::new(FixtureLock)) }
    fn get_agent(&self, id: &str) -> R<JsonValue> { Ok(JsonValue::Object([("id".into(), JsonValue::String(id.into())), ("status".into(), JsonValue::String("IDLE".into())), ("projectId".into(), JsonValue::String("p1".into())), ("runtimePluginId".into(), JsonValue::String(self.runtime.clone())), ("role".into(), JsonValue::String("worker".into())), ("worktree".into(), JsonValue::String("/fixture/work".into()))].into())) }
    fn resolve_agent_id(&self, _: &str, _: Option<&str>) -> R<String> { Ok("a1".into()) }
}
#[rustfmt::skip]
impl me::MessageService for Owners {
    stubs! {
    fn tasks(project_id: &str) -> Result<Vec<me::TaskSummary>, WeftonError>;
    fn queued_tasks(project_id: &str) -> Result<Vec<me::TaskSummary>, WeftonError>;
    fn eligibility(project_id: &str, evaluated_bindings: &[String], evaluation_id: &str) ->
        Result<ucr::EligibilitySnapshot, WeftonError>;
    fn accept_notice(candidate: &uo::UsageNoticeCandidate) -> Result<
        uo::UsageDeliveryReceipt, WeftonError>;
    fn receipt(key: &uo::UsageNoticeKey) -> Result<uo::UsageDeliveryReceipt, WeftonError>;
    fn escalate_wake(intent: &uo::WakeEscalationIntent) -> Result<uo::UsageDeliveryReceipt, WeftonError>;
    fn settle(task_id: &str) -> Result<me::SettlementResult, WeftonError>;
    fn create_task(_project_id: &str, _actor: &str, _description: &str, _acceptance_criteria:
        &[String], _dependencies: &[String], _assignee_agent_id: Option<&str>) ->
        Result<JsonValue, WeftonError>;
    fn delegate_task(_task_id: &str, _actor: &str, _agent_id: &str) -> Result<JsonValue, WeftonError>;
    fn cancel_task(_task_id: &str, _actor: &str) -> Result<JsonValue, WeftonError>;
    fn list_tasks(_project_id: &str) -> Result<Vec<JsonValue>, WeftonError>;
    fn inbox(_agent_id: &str, _cursor: u64, _limit: u32) -> Result<JsonValue, WeftonError>;
    fn withdraw_message(_message_id: &str, _actor: &str, _reason: &str) -> Result<JsonValue, WeftonError>;
    fn say_agent(_request: &me::SayRequest) -> Result<JsonValue, WeftonError>;
    fn wait_for_events(_request: &me::WaitRequest) -> Result<JsonValue, WeftonError>;
    }
    fn lock_dispatch_replies(&self, _: &str) -> R<Box<dyn wefton_state_ports::store::AdvisoryLock>> { use wefton_state_ports::store::StorePort; self.state.project.acquire_file_lock(std::path::Path::new("/fixture/lock"), &wefton_state_ports::store::default_lock_options()) }
    fn dispatch_applied(&self, _: &str, key: &str) -> R<Option<JsonValue>> { use wefton_state_ports::store::StorePort; Ok(self.state.project.get("dispatch-applied", key)?.and_then(|r| r.fields.get("outcome").cloned())) }
    fn record_dispatch_applied(&self, _: &str, key: &str, value: &JsonValue) -> R<()> { use wefton_state_ports::store::{StorePort, InsertRecord}; self.state.project.insert("dispatch-applied", &InsertRecord { id: key.into(), fields: [("outcome".into(), value.clone())].into() })?; Ok(()) }
    fn get_task(&self, id: &str) -> R<JsonValue> { use wefton_state_ports::store::StorePort; let row = self.state.project.get("tasks", id)?.ok_or_else(unsupported)?; Ok(JsonValue::Object(row.fields)) }
    fn send(&self, input: &pe::EnvelopeInput) -> R<pe::Envelope> {
        let sink = self.report_sink.lock().unwrap().clone().ok_or_else(unsupported)?;
        sink.send(input)
    }
    fn report_task(&self, task_id: &str, actor: &str, artifacts: &[JsonValue], checks: &[JsonValue], summary: Option<&str>) -> R<JsonValue> {
        if let Some(sink) = self.report_sink.lock().unwrap().clone() {
            return sink.report_task(task_id, actor, artifacts, checks, summary);
        }
        Err(unsupported())
    }
    fn report_task_at_epoch(&self, task_id: &str, actor: &str, artifacts: &[JsonValue], checks: &[JsonValue], summary: Option<&str>, epoch: u64) -> R<JsonValue> {
        let sink = self.report_sink.lock().unwrap().clone().ok_or_else(unsupported)?;
        sink.report_task_at_epoch(task_id, actor, artifacts, checks, summary, epoch)
    }
    fn own_new_commit(&self, task_id: &str) -> R<Option<String>> {
        let sink = self.report_sink.lock().unwrap().clone();
        sink.map_or(Ok(None), |sink| sink.own_new_commit(task_id))
    }
    fn file_task_report_with_label(&self, task_id: &str, actor: &str, artifacts: &[JsonValue], checks: &[JsonValue], summary: Option<&str>, epoch: u64, written_label: Option<&str>, commit: Option<me::WorkerReportCommit<'_>>, source: Option<wefton_feature_ports::launch_judge::ReportRun<'_>>) -> R<wefton_feature_ports::FilingOutcome> {
        let sink = self.report_sink.lock().unwrap().clone().ok_or_else(unsupported)?;
        sink.file_task_report_with_label(task_id, actor, artifacts, checks, summary, epoch, written_label, commit, source)
    }
    fn dispatch_action(&self, id: &str, actor: &str, action: &me::DispatchAction) -> R<JsonValue> { use wefton_state_ports::store::StorePort; let me::DispatchAction::Assign { seat, tier, review, reviewer, skills } = action else { return Err(unsupported()) }; let actor_id = actor.strip_prefix("agent:").ok_or_else(unsupported)?; self.state.project.update("tasks", id, None, &mut |row| { if row.fields.get("assignee") != Some(&JsonValue::String(actor_id.into())) { return Err(super::failure(wefton_foundation::core_error::ErrorCode::Forbidden, "dispatch_not_holder")); } else if !matches!(row.fields.get("state"), Some(JsonValue::String(s)) if s == "READY" || s == "ASSIGNED") { return Err(unsupported()); } row.fields.insert("assignee".into(), JsonValue::String(seat.clone())); row.fields.insert("dispatchedBy".into(), JsonValue::String(actor_id.into())); row.fields.insert("state".into(), JsonValue::String("ASSIGNED".into())); row.fields.insert("tier".into(), JsonValue::String(tier.clone())); row.fields.insert("reviewPlan".into(), JsonValue::Object([("review".into(), JsonValue::String(review.clone())), ("reviewer".into(), JsonValue::String(reviewer.clone()))].into())); row.fields.insert("skills".into(), JsonValue::Array(skills.iter().cloned().map(JsonValue::String).collect())); Ok(None) })?; Ok(JsonValue::Null) }
    fn queue(&self, agent_id: &str, _: &str, _: u64, _: u32) -> R<JsonValue> {
        use wefton_state_ports::store::StorePort;
        let mut ids = vec!["m1".to_string()];
        if self.queue_from_store.load(std::sync::atomic::Ordering::SeqCst) {
            let mut rows: Vec<(u64, String)> = self
                .state
                .project
                .list("messages", &|_| true)?
                .into_iter()
                .filter(|row| {
                    let to = row.fields.get("to");
                    let addressed =
                        to.is_none_or(|to| to == &JsonValue::String(agent_id.into()));
                    let queued = row.fields.get("delivery_state").is_none_or(|state| {
                        state == &JsonValue::String("QUEUED".into())
                    });
                    addressed && queued && row.id != "m1"
                })
                .map(|row| {
                    let seq = match row.fields.get("seq") {
                        Some(JsonValue::Number(JsonNumber::Unsigned(seq))) => *seq,
                        _ => u64::MAX,
                    };
                    (seq, row.id)
                })
                .collect();
            rows.sort();
            ids.extend(rows.into_iter().map(|(_, id)| id));
        }
        let items = ids
            .into_iter()
            .map(|id| {
                JsonValue::Object(
                    [
                        ("id".into(), JsonValue::String(id)),
                        ("status".into(), JsonValue::String("QUEUED".into())),
                        ("consuming".into(), JsonValue::Bool(false)),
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
    fn advance_delivery(&self, id: &str, _: &str, state: wefton_contracts::proto_vocab::DeliveryState, _: Option<&str>) -> R<JsonValue> {
        use wefton_contracts::proto_vocab::DeliveryState;
        use wefton_state_ports::store::StorePort;
        if self.queue_from_store.load(std::sync::atomic::Ordering::SeqCst) {
            let text = match state {
                DeliveryState::Queued => "QUEUED",
                DeliveryState::Routed => "ROUTED",
                DeliveryState::Injected => "INJECTED",
                DeliveryState::Acknowledged => "ACKNOWLEDGED",
                DeliveryState::Failed => "FAILED",
                DeliveryState::Expired => "EXPIRED",
                DeliveryState::Withdrawn => "WITHDRAWN",
            };
            let _ = self.state.project.update("messages", id, None, &mut |row| {
                row.fields.insert(
                    "delivery_state".into(),
                    JsonValue::String(text.into()),
                );
                Ok::<_, WeftonError>(None)
            });
        }
        Ok(JsonValue::Null)
    }
}
#[rustfmt::skip]
impl pl::PluginService for Owners {
    fn manifest_inventory(&self) -> R<Vec<pl::ManifestEntry>> { Ok(vec![pl::ManifestEntry { id: self.runtime.clone(), state: wefton_contracts::proto_vocab::PluginState::Installed, path: None, plugin_version: "1".into(), digest: "fixture".into(), command: None, serve: false, report_tested_at: None, report_status: None, fixture: true, manifest: JsonValue::Object(Default::default()) }]) }
    fn approve(&self, _: &str) -> R<pl::ManifestEntry> { Err(unsupported()) }
    fn probe(&self, _: &str) -> R<pl::ProbeReport> { Err(unsupported()) }
}
