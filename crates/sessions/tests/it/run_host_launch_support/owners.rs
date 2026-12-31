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
    pub routed: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    pub worktree: std::sync::Mutex<String>,
    pub repo: std::sync::Mutex<Option<String>>,
    pub sent: std::sync::Mutex<Vec<pe::EnvelopeInput>>,
}
fn envelope_of(input: &pe::EnvelopeInput) -> pe::Envelope {
    pe::Envelope {
        schema_version: "1.0".into(),
        message_id: input
            .message_id
            .clone()
            .unwrap_or_else(|| input.idempotency_key.clone()),
        project_id: input.project_id.clone(),
        from: input.from.clone(),
        to: input.to.clone(),
        message_type: input.message_type.clone(),
        body: input.body.clone(),
        idempotency_key: input.idempotency_key.clone(),
        task_id: input.task_id.clone(),
        thread_id: input.thread_id.clone(),
        correlation_id: input.correlation_id.clone(),
        priority: input
            .priority
            .clone()
            .unwrap_or(wefton_contracts::proto_vocab::MessagePriority::Normal),
        response_required: input.response_required.unwrap_or(false),
        context_policy: input.context_policy.clone(),
    }
}
/// Production `request_matches_envelope` plus the thread/correlation replay
/// rule: a resend deduplicates only when every compared field matches.
fn same_envelope_content(stored: &pe::EnvelopeInput, input: &pe::EnvelopeInput) -> bool {
    stored.from == input.from
        && stored.to == input.to
        && stored.message_type == input.message_type
        && stored.body == input.body
        && stored.task_id == input.task_id
        && stored
            .priority
            .clone()
            .unwrap_or(wefton_contracts::proto_vocab::MessagePriority::Normal)
            == input
                .priority
                .clone()
                .unwrap_or(wefton_contracts::proto_vocab::MessagePriority::Normal)
        && stored.response_required.unwrap_or(false) == input.response_required.unwrap_or(false)
        && stored.context_policy == input.context_policy
        && input
            .thread_id
            .as_ref()
            .is_none_or(|id| stored.thread_id.as_ref() == Some(id))
        && input
            .correlation_id
            .as_ref()
            .is_none_or(|id| stored.correlation_id.as_ref() == Some(id))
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

    }
    fn get_project(&self, id: &str) -> R<pr::ProjectRecord> { Ok(pr::ProjectRecord { id: id.into(), name: "project".into(), repo: self.repo.lock().unwrap().clone(), policy: self.limits.lock().unwrap().clone(), created_at: UNIX_EPOCH }) }
    fn projects(&self) -> R<Vec<pr::ProjectRecord>> { let repo = self.repo.lock().unwrap().clone(); Ok(vec![pr::ProjectRecord { id: "p1".into(), name: "project".into(), repo: repo.clone(), policy: JsonValue::Null, created_at: UNIX_EPOCH }, pr::ProjectRecord { id: "p2".into(), name: "project-b".into(), repo, policy: JsonValue::Null, created_at: UNIX_EPOCH }]) }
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
    fn get_agent(&self, _: &str) -> R<JsonValue> { Ok(JsonValue::Object([("id".into(), JsonValue::String("a1".into())), ("status".into(), JsonValue::String("IDLE".into())), ("projectId".into(), JsonValue::String("p1".into())), ("runtimePluginId".into(), JsonValue::String(self.runtime.clone())), ("role".into(), JsonValue::String("worker".into())), ("worktree".into(), JsonValue::String(self.worktree.lock().unwrap().clone()))].into())) }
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
    fn get_task(_task_id: &str) -> Result<JsonValue, WeftonError>;
    fn create_task(_project_id: &str, _actor: &str, _description: &str, _acceptance_criteria:
        &[String], _dependencies: &[String], _assignee_agent_id: Option<&str>) ->
        Result<JsonValue, WeftonError>;
    fn delegate_task(_task_id: &str, _actor: &str, _agent_id: &str) -> Result<JsonValue, WeftonError>;
    fn report_task(_task_id: &str, _actor: &str, _artifacts: &[JsonValue], _checks:
        &[JsonValue], _summary: Option<&str>) -> Result<JsonValue, WeftonError>;
    fn cancel_task(_task_id: &str, _actor: &str) -> Result<JsonValue, WeftonError>;
    fn list_tasks(_project_id: &str) -> Result<Vec<JsonValue>, WeftonError>;
    fn inbox(_agent_id: &str, _cursor: u64, _limit: u32) -> Result<JsonValue, WeftonError>;
    fn withdraw_message(_message_id: &str, _actor: &str, _reason: &str) -> Result<JsonValue, WeftonError>;
    fn say_agent(_request: &me::SayRequest) -> Result<JsonValue, WeftonError>;
    fn wait_for_events(_request: &me::WaitRequest) -> Result<JsonValue, WeftonError>;
    }
    fn queue(&self, _: &str, _: &str, _: u64, _: u32) -> R<JsonValue> { if self.routed.as_ref().is_some_and(|v| v.load(std::sync::atomic::Ordering::SeqCst)) { return Ok(JsonValue::Object([("items".into(), JsonValue::Array(vec![])), ("nextCursor".into(), JsonValue::Number(JsonNumber::Unsigned(1)))].into())); } Ok(JsonValue::Object([("items".into(), JsonValue::Array(vec![JsonValue::Object([("id".into(), JsonValue::String("m1".into())), ("status".into(), JsonValue::String("QUEUED".into())), ("consuming".into(), JsonValue::Bool(false))].into())])), ("nextCursor".into(), JsonValue::Number(JsonNumber::Unsigned(1)))].into())) }
    fn advance_delivery(&self, _: &str, _: &str, _: wefton_contracts::proto_vocab::DeliveryState, _: Option<&str>) -> R<JsonValue> { if let Some(v) = &self.routed { v.store(true, std::sync::atomic::Ordering::SeqCst); } Ok(JsonValue::Null) }
    fn release_route(&self, _: &str, _: &str) -> R<()> { if let Some(v) = &self.routed { v.store(false, std::sync::atomic::Ordering::SeqCst); } Ok(()) }
    fn send(&self, input: &pe::EnvelopeInput) -> R<pe::Envelope> {
        // Mirror the production message layer's idempotency window: the same
        // key with the same content redelivers the stored envelope, while the
        // same key with different content conflicts instead of duplicating.
        let mut sent = self.sent.lock().unwrap();
        if let Some(stored) = sent
            .iter()
            .find(|stored| stored.idempotency_key == input.idempotency_key)
            .cloned()
        {
            if same_envelope_content(&stored, input) {
                return Ok(envelope_of(&stored));
            }
            return Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Conflict,
                message: "idempotency key reused with different content".into(),
                details: Default::default(),
            });
        }
        sent.push(input.clone());
        Ok(envelope_of(input))
    }
}
#[rustfmt::skip]
impl pl::PluginService for Owners {
    fn manifest_inventory(&self) -> R<Vec<pl::ManifestEntry>> { Ok(vec![pl::ManifestEntry { id: self.runtime.clone(), state: wefton_contracts::proto_vocab::PluginState::Installed, path: None, plugin_version: "1".into(), digest: "fixture".into(), command: None, serve: false, report_tested_at: None, report_status: None, fixture: true, manifest: JsonValue::Object(Default::default()) }]) }
    fn approve(&self, _: &str) -> R<pl::ManifestEntry> { Err(unsupported()) }
    fn probe(&self, _: &str) -> R<pl::ProbeReport> { Err(unsupported()) }
}
