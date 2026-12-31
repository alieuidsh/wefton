use std::collections::BTreeMap;
use std::sync::Mutex;
use wefton_feature_ports::agents::{
    AdmittedWorkSummary, AgentLockHandle, AgentLockRequest, AgentRosterEntry, AgentService,
    RetireRequest, SpawnRequest,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

fn unsupported(what: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!("fake port does not support {what}"),
        details: BTreeMap::new(),
    }
}

pub struct FakeAgentLockHandle {
    path: std::path::PathBuf,
    token: String,
    lost: std::sync::atomic::AtomicBool,
    held: std::sync::atomic::AtomicBool,
}

impl FakeAgentLockHandle {
    pub fn new(path: std::path::PathBuf, token: String) -> Self {
        FakeAgentLockHandle {
            path,
            token,
            lost: std::sync::atomic::AtomicBool::new(false),
            held: std::sync::atomic::AtomicBool::new(true),
        }
    }

    pub fn set_lost(&self, lost: bool) {
        self.lost.store(lost, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn set_held(&self, held: bool) {
        self.held.store(held, std::sync::atomic::Ordering::SeqCst);
    }
}

impl AgentLockHandle for FakeAgentLockHandle {
    fn path(&self) -> std::path::PathBuf {
        self.path.clone()
    }

    fn token(&self) -> String {
        self.token.clone()
    }

    fn lost(&self) -> bool {
        self.lost.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn is_held(&self) -> bool {
        self.held.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn heartbeat(&self) -> Result<(), WeftonError> {
        Ok(())
    }

    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        self.set_held(false);
        Ok(())
    }
}

pub type RosterPreset = dyn Fn(&str) -> Result<Vec<AgentRosterEntry>, WeftonError> + Send + Sync;
pub type CurrentLeaderPreset = dyn Fn(&str) -> Result<Option<String>, WeftonError> + Send + Sync;
pub type AdmittedWorkPreset =
    dyn Fn(&str) -> Result<Vec<AdmittedWorkSummary>, WeftonError> + Send + Sync;
pub type BindingsPreset = dyn Fn(&str) -> Result<Vec<wefton_contracts::usage_records::UsageBinding>, WeftonError>
    + Send
    + Sync;
pub type CapabilitiesPreset = dyn Fn(&str) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, WeftonError>
    + Send
    + Sync;
pub type WaitAgentLockPreset = dyn Fn(&AgentLockRequest, std::time::Duration) -> Result<Box<dyn AgentLockHandle>, WeftonError>
    + Send
    + Sync;
pub type GetAgentPreset = dyn Fn(&str) -> Result<JsonValue, WeftonError> + Send + Sync;
pub type ResolveAgentIdPreset =
    dyn Fn(&str, Option<&str>) -> Result<String, WeftonError> + Send + Sync;
pub type ListAgentRowsPreset = dyn Fn(&str, Option<&str>, Option<&str>, bool) -> Result<Vec<JsonValue>, WeftonError>
    + Send
    + Sync;
pub type SpawnAgentPreset = dyn Fn(&SpawnRequest) -> Result<JsonValue, WeftonError> + Send + Sync;
pub type SpawnAgentForRequestPreset =
    dyn Fn(&SpawnRequest, &str) -> Result<JsonValue, WeftonError> + Send + Sync;
pub type RetireAgentPreset =
    dyn Fn(&RetireRequest) -> Result<Vec<JsonValue>, WeftonError> + Send + Sync;
pub type GetAgentRefsPreset = dyn Fn(&str) -> Result<Vec<JsonValue>, WeftonError> + Send + Sync;
pub type InspectAgentPreset = dyn Fn(&str, u32) -> Result<JsonValue, WeftonError> + Send + Sync;
pub type LeaderStatusPreset = dyn Fn(&str) -> Result<JsonValue, WeftonError> + Send + Sync;
pub type TransferLeadershipPreset =
    dyn Fn(&str, &str, &str, u64) -> Result<JsonValue, WeftonError> + Send + Sync;
pub type InsightsForPreset = dyn Fn(&str, &str, Option<&str>, &[String], u64) -> Result<JsonValue, WeftonError>
    + Send
    + Sync;
pub type SayAgentPreset = dyn Fn(&wefton_feature_ports::messages::SayRequest) -> Result<JsonValue, WeftonError>
    + Send
    + Sync;
pub type AskAgentPreset = dyn Fn(&wefton_feature_ports::sessions::AskRequest) -> Result<JsonValue, WeftonError>
    + Send
    + Sync;
pub type BeginAskPreset = dyn Fn(&wefton_feature_ports::sessions::AskRequest) -> Result<JsonValue, WeftonError>
    + Send
    + Sync;
pub type ClaimedSpawnPreset =
    dyn Fn(&str, &str, &str) -> Result<Option<String>, WeftonError> + Send + Sync;
pub type WaitRunPreset =
    dyn Fn(&str, std::time::Duration) -> Result<JsonValue, WeftonError> + Send + Sync;
pub type AgentRunsPreset = dyn Fn(
        Option<&str>,
        Option<&str>,
        Option<&str>,
        Option<&str>,
        bool,
        Option<&str>,
    ) -> Result<Vec<JsonValue>, WeftonError>
    + Send
    + Sync;
pub type RequestStatusPreset = dyn Fn(&str, &str) -> Result<JsonValue, WeftonError> + Send + Sync;
pub type RunnerStatusPreset = dyn Fn(&str, &str) -> Result<JsonValue, WeftonError> + Send + Sync;
pub type ActiveWorktreeCountPreset = dyn Fn(&str) -> Result<usize, WeftonError> + Send + Sync;

pub struct FakeAgentService {
    seen: Mutex<Vec<String>>,
    injected: Mutex<Option<WeftonError>>,
    on_roster: crate::Preset<RosterPreset>,
    on_current_leader: crate::Preset<CurrentLeaderPreset>,
    on_admitted_work: crate::Preset<AdmittedWorkPreset>,
    on_bindings: crate::Preset<BindingsPreset>,
    on_capabilities: crate::Preset<CapabilitiesPreset>,
    on_wait_agent_lock: crate::Preset<WaitAgentLockPreset>,
    on_get_agent: crate::Preset<GetAgentPreset>,
    on_resolve_agent_id: crate::Preset<ResolveAgentIdPreset>,
    on_list_agent_rows: crate::Preset<ListAgentRowsPreset>,
    on_spawn_agent: crate::Preset<SpawnAgentPreset>,
    on_spawn_agent_for_request: crate::Preset<SpawnAgentForRequestPreset>,
    on_retire_agent: crate::Preset<RetireAgentPreset>,
    on_get_agent_refs: crate::Preset<GetAgentRefsPreset>,
    on_inspect_agent: crate::Preset<InspectAgentPreset>,
    on_leader_status: crate::Preset<LeaderStatusPreset>,
    on_transfer_leadership: crate::Preset<TransferLeadershipPreset>,
    on_insights_for: crate::Preset<InsightsForPreset>,
    on_say_agent: crate::Preset<SayAgentPreset>,
    on_ask_agent: crate::Preset<AskAgentPreset>,
    on_begin_ask: crate::Preset<BeginAskPreset>,
    on_claimed_spawn: crate::Preset<ClaimedSpawnPreset>,
    on_wait_run: crate::Preset<WaitRunPreset>,
    on_agent_runs: crate::Preset<AgentRunsPreset>,
    on_request_status: crate::Preset<RequestStatusPreset>,
    on_runner_status: crate::Preset<RunnerStatusPreset>,
    on_active_worktree_count: crate::Preset<ActiveWorktreeCountPreset>,
}
impl FakeAgentService {
    pub fn new() -> Self {
        FakeAgentService {
            seen: Mutex::new(Vec::new()),
            injected: Mutex::new(None),
            on_roster: Mutex::new(None),
            on_current_leader: Mutex::new(None),
            on_admitted_work: Mutex::new(None),
            on_bindings: Mutex::new(None),
            on_capabilities: Mutex::new(None),
            on_wait_agent_lock: Mutex::new(None),
            on_get_agent: Mutex::new(None),
            on_resolve_agent_id: Mutex::new(None),
            on_list_agent_rows: Mutex::new(None),
            on_spawn_agent: Mutex::new(None),
            on_spawn_agent_for_request: Mutex::new(None),
            on_retire_agent: Mutex::new(None),
            on_get_agent_refs: Mutex::new(None),
            on_inspect_agent: Mutex::new(None),
            on_leader_status: Mutex::new(None),
            on_transfer_leadership: Mutex::new(None),
            on_insights_for: Mutex::new(None),
            on_say_agent: Mutex::new(None),
            on_ask_agent: Mutex::new(None),
            on_begin_ask: Mutex::new(None),
            on_claimed_spawn: Mutex::new(None),
            on_wait_run: Mutex::new(None),
            on_agent_runs: Mutex::new(None),
            on_request_status: Mutex::new(None),
            on_runner_status: Mutex::new(None),
            on_active_worktree_count: Mutex::new(None),
        }
    }

    pub fn inject_error(&self, error: WeftonError) {
        *self.injected.lock().expect("fake agents") = Some(error);
    }

    pub fn clear_injected(&self) {
        *self.injected.lock().expect("fake agents") = None;
    }

    pub fn take_seen(&self) -> Vec<String> {
        std::mem::take(&mut self.seen.lock().expect("fake agents"))
    }

    fn note(&self, line: String) {
        self.seen.lock().expect("fake agents").push(line);
    }

    fn injected_error(&self) -> Option<WeftonError> {
        self.injected.lock().expect("fake agents").clone()
    }

    pub fn on_roster(
        &self,
        preset: impl Fn(&str) -> Result<Vec<AgentRosterEntry>, WeftonError> + Send + Sync + 'static,
    ) {
        *self.on_roster.lock().expect("fake agents") = Some(Box::new(preset));
    }

    pub fn on_resolve_agent_id(
        &self,
        preset: impl Fn(&str, Option<&str>) -> Result<String, WeftonError> + Send + Sync + 'static,
    ) {
        *self.on_resolve_agent_id.lock().expect("fake agents") = Some(Box::new(preset));
    }

    pub fn on_active_worktree_count(
        &self,
        preset: impl Fn(&str) -> Result<usize, WeftonError> + Send + Sync + 'static,
    ) {
        *self.on_active_worktree_count.lock().expect("fake agents") = Some(Box::new(preset));
    }

    pub fn on_spawn_agent(
        &self,
        preset: impl Fn(&SpawnRequest) -> Result<JsonValue, WeftonError> + Send + Sync + 'static,
    ) {
        *self.on_spawn_agent.lock().expect("fake agents") = Some(Box::new(preset));
    }

    pub fn on_current_leader(
        &self,
        preset: impl Fn(&str) -> Result<Option<String>, WeftonError> + Send + Sync + 'static,
    ) {
        *self.on_current_leader.lock().expect("fake agents") = Some(Box::new(preset));
    }

    pub fn on_get_agent(
        &self,
        preset: impl Fn(&str) -> Result<JsonValue, WeftonError> + Send + Sync + 'static,
    ) {
        *self.on_get_agent.lock().expect("fake agents") = Some(Box::new(preset));
    }
}

impl Default for FakeAgentService {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentService for FakeAgentService {
    fn roster(&self, project_id: &str) -> Result<Vec<AgentRosterEntry>, WeftonError> {
        self.note(format!("AgentService::roster:{project_id:?}"));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self.on_roster.lock().expect("fake agents").as_ref() {
            Some(preset) => preset(project_id),
            None => Err(unsupported("roster")),
        }
    }

    fn current_leader(&self, project_id: &str) -> Result<Option<String>, WeftonError> {
        self.note(format!("AgentService::current_leader:{project_id:?}"));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self.on_current_leader.lock().expect("fake agents").as_ref() {
            Some(preset) => preset(project_id),
            None => Err(unsupported("current leader")),
        }
    }

    fn admitted_work(&self, project_id: &str) -> Result<Vec<AdmittedWorkSummary>, WeftonError> {
        self.note(format!("AgentService::admitted_work:{project_id:?}"));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self.on_admitted_work.lock().expect("fake agents").as_ref() {
            Some(preset) => preset(project_id),
            None => Err(unsupported("admitted work")),
        }
    }

    fn bindings(
        &self,
        project_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::UsageBinding>, WeftonError> {
        self.note(format!("AgentService::bindings:{project_id:?}"));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self.on_bindings.lock().expect("fake agents").as_ref() {
            Some(preset) => preset(project_id),
            None => Err(unsupported("bindings")),
        }
    }

    fn capabilities(
        &self,
        runtime_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, WeftonError> {
        self.note(format!("AgentService::capabilities:{runtime_id:?}"));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self.on_capabilities.lock().expect("fake agents").as_ref() {
            Some(preset) => preset(runtime_id),
            None => Err(unsupported("capabilities")),
        }
    }

    fn wait_agent_lock(
        &self,
        request: &AgentLockRequest,
        wait: std::time::Duration,
    ) -> Result<Box<dyn AgentLockHandle>, WeftonError> {
        self.note(format!(
            "AgentService::wait_agent_lock:{}:{}",
            request.agent_id,
            wait.as_millis()
        ));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self
            .on_wait_agent_lock
            .lock()
            .expect("fake agents")
            .as_ref()
        {
            Some(preset) => preset(request, wait),
            None => Err(unsupported("wait agent lock")),
        }
    }

    fn get_agent(&self, agent_id: &str) -> Result<JsonValue, WeftonError> {
        self.note(format!("AgentService::get_agent:{agent_id:?}"));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self.on_get_agent.lock().expect("fake agents").as_ref() {
            Some(preset) => preset(agent_id),
            None => Err(unsupported("get agent")),
        }
    }

    fn resolve_agent_id(
        &self,
        reference: &str,
        project_id: Option<&str>,
    ) -> Result<String, WeftonError> {
        self.note(format!(
            "AgentService::resolve_agent_id:{reference:?}:{project_id:?}"
        ));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self
            .on_resolve_agent_id
            .lock()
            .expect("fake agents")
            .as_ref()
        {
            Some(preset) => preset(reference, project_id),
            None => Err(unsupported("resolve agent id")),
        }
    }

    fn list_agent_rows(
        &self,
        project_id: &str,
        status: Option<&str>,
        role: Option<&str>,
        all: bool,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        self.note(format!(
            "AgentService::list_agent_rows:{project_id:?}:{status:?}:{role:?}:{all}"
        ));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self
            .on_list_agent_rows
            .lock()
            .expect("fake agents")
            .as_ref()
        {
            Some(preset) => preset(project_id, status, role, all),
            None => Err(unsupported("list agent rows")),
        }
    }

    fn spawn_agent(&self, request: &SpawnRequest) -> Result<JsonValue, WeftonError> {
        self.note(format!(
            "AgentService::spawn_agent:{:?}",
            request.project_id
        ));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self.on_spawn_agent.lock().expect("fake agents").as_ref() {
            Some(preset) => preset(request),
            None => Err(unsupported("spawn agent")),
        }
    }

    fn spawn_agent_for_request(
        &self,
        request: &SpawnRequest,
        request_id: &str,
    ) -> Result<JsonValue, WeftonError> {
        self.note(format!(
            "AgentService::spawn_agent_for_request:{:?}:{request_id:?}",
            request.project_id
        ));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self
            .on_spawn_agent_for_request
            .lock()
            .expect("fake agents")
            .as_ref()
        {
            Some(preset) => preset(request, request_id),
            None => Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "idempotent spawn unavailable".to_string(),
                details: BTreeMap::new(),
            }),
        }
    }

    fn retire_agent(&self, request: &RetireRequest) -> Result<Vec<JsonValue>, WeftonError> {
        self.note(format!("AgentService::retire_agent:{:?}", request.agent));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self.on_retire_agent.lock().expect("fake agents").as_ref() {
            Some(preset) => preset(request),
            None => Err(unsupported("retire agent")),
        }
    }

    fn get_agent_refs(&self, agent_id: &str) -> Result<Vec<JsonValue>, WeftonError> {
        self.note(format!("AgentService::get_agent_refs:{agent_id:?}"));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self.on_get_agent_refs.lock().expect("fake agents").as_ref() {
            Some(preset) => preset(agent_id),
            None => Err(unsupported("get agent refs")),
        }
    }

    fn inspect_agent(&self, agent_id: &str, limit: u32) -> Result<JsonValue, WeftonError> {
        self.note(format!("AgentService::inspect_agent:{agent_id:?}:{limit}"));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self.on_inspect_agent.lock().expect("fake agents").as_ref() {
            Some(preset) => preset(agent_id, limit),
            None => Err(unsupported("inspect agent")),
        }
    }

    fn leader_status(&self, project_id: &str) -> Result<JsonValue, WeftonError> {
        self.note(format!("AgentService::leader_status:{project_id:?}"));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self.on_leader_status.lock().expect("fake agents").as_ref() {
            Some(preset) => preset(project_id),
            None => Err(unsupported("leader status")),
        }
    }

    fn transfer_leadership(
        &self,
        project_id: &str,
        actor: &str,
        target_agent_id: &str,
        expected_epoch: u64,
    ) -> Result<JsonValue, WeftonError> {
        self.note(format!(
            "AgentService::transfer_leadership:{project_id:?}:{actor:?}:{target_agent_id:?}:{expected_epoch}"
        ));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self
            .on_transfer_leadership
            .lock()
            .expect("fake agents")
            .as_ref()
        {
            Some(preset) => preset(project_id, actor, target_agent_id, expected_epoch),
            None => Err(unsupported("transfer leadership")),
        }
    }

    fn insights_for(
        &self,
        project_id: &str,
        actor: &str,
        since: Option<&str>,
        group_by: &[String],
        min_sample: u64,
    ) -> Result<JsonValue, WeftonError> {
        self.note(format!(
            "AgentService::insights_for:{project_id:?}:{actor:?}:{since:?}:{group_by:?}:{min_sample}"
        ));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self.on_insights_for.lock().expect("fake agents").as_ref() {
            Some(preset) => preset(project_id, actor, since, group_by, min_sample),
            None => Err(unsupported("insights")),
        }
    }

    fn say_agent(
        &self,
        request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<JsonValue, WeftonError> {
        self.note("AgentService::say_agent".to_string());
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self.on_say_agent.lock().expect("fake agents").as_ref() {
            Some(preset) => preset(request),
            None => Err(unsupported("say agent")),
        }
    }

    fn ask_agent(
        &self,
        request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue, WeftonError> {
        self.note("AgentService::ask_agent".to_string());
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self.on_ask_agent.lock().expect("fake agents").as_ref() {
            Some(preset) => preset(request),
            None => Err(unsupported("ask agent")),
        }
    }

    fn begin_ask(
        &self,
        request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue, WeftonError> {
        self.note("AgentService::begin_ask".to_string());
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self.on_begin_ask.lock().expect("fake agents").as_ref() {
            Some(preset) => preset(request),
            None => Err(unsupported("begin ask")),
        }
    }

    fn claimed_spawn(
        &self,
        project_id: &str,
        request_id: &str,
        actor: &str,
    ) -> Result<Option<String>, WeftonError> {
        self.note(format!(
            "AgentService::claimed_spawn:{project_id:?}:{request_id:?}:{actor:?}"
        ));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self.on_claimed_spawn.lock().expect("fake agents").as_ref() {
            Some(preset) => preset(project_id, request_id, actor),
            None => Ok(None),
        }
    }

    fn wait_run(
        &self,
        run_id: &str,
        timeout: std::time::Duration,
    ) -> Result<JsonValue, WeftonError> {
        self.note(format!(
            "AgentService::wait_run:{run_id:?}:{}",
            timeout.as_millis()
        ));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self.on_wait_run.lock().expect("fake agents").as_ref() {
            Some(preset) => preset(run_id, timeout),
            None => Err(unsupported("wait run")),
        }
    }

    fn agent_runs(
        &self,
        agent: Option<&str>,
        project_id: Option<&str>,
        finalize: Option<&str>,
        actor: Option<&str>,
        force: bool,
        reason: Option<&str>,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        self.note(format!(
            "AgentService::agent_runs:{agent:?}:{project_id:?}:{finalize:?}:{actor:?}:{force}:{reason:?}"
        ));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self.on_agent_runs.lock().expect("fake agents").as_ref() {
            Some(preset) => preset(agent, project_id, finalize, actor, force, reason),
            None => Err(unsupported("agent runs")),
        }
    }

    fn request_status(
        &self,
        project_id: &str,
        request_message_id: &str,
    ) -> Result<JsonValue, WeftonError> {
        self.note(format!(
            "AgentService::request_status:{project_id:?}:{request_message_id:?}"
        ));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self.on_request_status.lock().expect("fake agents").as_ref() {
            Some(preset) => preset(project_id, request_message_id),
            None => Err(unsupported("request status")),
        }
    }

    fn runner_status(&self, project_id: &str, actor: &str) -> Result<JsonValue, WeftonError> {
        self.note(format!(
            "AgentService::runner_status:{project_id:?}:{actor:?}"
        ));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self.on_runner_status.lock().expect("fake agents").as_ref() {
            Some(preset) => preset(project_id, actor),
            None => Err(unsupported("runner status")),
        }
    }

    fn active_worktree_count(&self, project_id: &str) -> Result<usize, WeftonError> {
        self.note(format!(
            "AgentService::active_worktree_count:{project_id:?}"
        ));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self
            .on_active_worktree_count
            .lock()
            .expect("fake agents")
            .as_ref()
        {
            Some(preset) => preset(project_id),
            None => Err(unsupported("active worktree count")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_reject_and_claimed_spawn_is_empty() {
        let service = FakeAgentService::new();
        assert!(service.roster("p1").is_err());
        assert_eq!(service.claimed_spawn("p1", "r1", "a1").unwrap(), None);
        let idempotent = service
            .spawn_agent_for_request(
                &SpawnRequest {
                    project_id: "p".to_string(),
                    role: "r".to_string(),
                    actor: "a".to_string(),
                    runtime: None,
                    parent: None,
                    model: None,
                    effort: None,
                    worktree: None,
                    worktree_of: None,
                    refs: Vec::new(),
                    options: Vec::new(),
                    no_create_worktree: false,
                    purpose: None,
                    name: None,
                    task_class: None,
                },
                "req",
            )
            .unwrap_err();
        assert_eq!(idempotent.message, "idempotent spawn unavailable");
        assert_eq!(
            service.take_seen(),
            vec![
                "AgentService::roster:\"p1\"",
                "AgentService::claimed_spawn:\"p1\":\"r1\":\"a1\"",
                "AgentService::spawn_agent_for_request:\"p\":\"req\"",
            ]
        );
    }

    #[test]
    fn presets_answer_per_test() {
        let service = FakeAgentService::new();
        service.on_roster(|project| {
            assert_eq!(project, "p1");
            Ok(Vec::new())
        });
        service.on_active_worktree_count(|_| Ok(3));
        assert!(service.roster("p1").unwrap().is_empty());
        assert_eq!(service.active_worktree_count("p1").unwrap(), 3);
    }

    #[test]
    fn lock_handle_tracks_state() {
        let handle =
            FakeAgentLockHandle::new(std::path::PathBuf::from("/tmp/lock"), "tok".to_string());
        assert!(handle.is_held());
        assert!(!handle.lost());
        handle.heartbeat().unwrap();
        assert_eq!(handle.path(), std::path::PathBuf::from("/tmp/lock"));
        assert_eq!(handle.token(), "tok");
        handle.set_lost(true);
        assert!(handle.lost());
    }
}
