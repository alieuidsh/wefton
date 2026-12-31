use super::*;
use wefton_contracts::platform_policy_records::{NetworkMode, NetworkPolicy};
use wefton_contracts::platform_records::PlatformScope;
use wefton_contracts::platform_tree_records::ProcessTreeIdentity;
use wefton_contracts::usage_records::{RuntimeCapabilityRecord, UsageBinding};
use wefton_feature_ports::agents::{AdmittedWorkSummary, AgentLockHandle, AgentLockRequest, AgentService};
use wefton_feature_ports::intake::EffectEvidence;
const ALPHA: &str = "proj";
const ACTOR: &str = "human:tester";
fn unused(what: &str) -> WeftonError { WeftonError { code: ErrorCode::Unsupported, message: what.into(), details: BTreeMap::new() } }
#[derive(Default)]
pub(crate) struct FakeAgents {
    leader: Option<String>,
    copy_worker: Mutex<Option<JsonValue>>,
    copy_peers: Mutex<Vec<JsonValue>>,
}

impl AgentService for FakeAgents {
    fn roster(&self, _project_id: &str) -> Result<Vec<UsageBinding>, WeftonError> {
        Ok(Vec::new())
    }
    fn current_leader(&self, _project_id: &str) -> Result<Option<String>, WeftonError> {
        Ok(self.leader.clone())
    }
    fn admitted_work(&self, _project_id: &str) -> Result<Vec<AdmittedWorkSummary>, WeftonError> {
        Ok(Vec::new())
    }
    fn bindings(&self, _project_id: &str) -> Result<Vec<UsageBinding>, WeftonError> {
        Ok(Vec::new())
    }
    fn capabilities(&self, _runtime_id: &str) -> Result<Vec<RuntimeCapabilityRecord>, WeftonError> {
        Ok(Vec::new())
    }
    fn wait_agent_lock(
        &self,
        _request: &AgentLockRequest,
        _wait: Duration,
    ) -> Result<Box<dyn AgentLockHandle>, WeftonError> {
        Err(unused("AgentService::wait_agent_lock"))
    }
    fn get_agent(&self, _agent_id: &str) -> Result<JsonValue, WeftonError> {
        self.copy_worker
            .lock()
            .expect("fixture worker")
            .clone()
            .ok_or_else(|| unused("AgentService::get_agent"))
    }
    fn resolve_agent_id(
        &self,
        _reference: &str,
        _project_id: Option<&str>,
    ) -> Result<String, WeftonError> {
        Err(unused("AgentService::resolve_agent_id"))
    }
    fn list_agent_rows(
        &self,
        _project_id: &str,
        _status: Option<&str>,
        _role: Option<&str>,
        _all: bool,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        let Some(JsonValue::Object(mut worker)) = self.copy_worker.lock().unwrap().clone() else {
            return Err(unused("AgentService::list_agent_rows"));
        };
        worker.insert(
            "sharedWorktreeWith".into(),
            JsonValue::Array(self.copy_peers.lock().unwrap().clone()),
        );
        Ok(vec![JsonValue::Object(worker)])
    }
    fn spawn_agent(
        &self,
        _request: &wefton_feature_ports::agents::SpawnRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("AgentService::spawn_agent"))
    }
    fn retire_agent(
        &self,
        _request: &wefton_feature_ports::agents::RetireRequest,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        Err(unused("AgentService::retire_agent"))
    }
    fn get_agent_refs(&self, _agent_id: &str) -> Result<Vec<JsonValue>, WeftonError> {
        Err(unused("AgentService::get_agent_refs"))
    }
    fn inspect_agent(&self, _agent_id: &str, _limit: u32) -> Result<JsonValue, WeftonError> {
        Err(unused("AgentService::inspect_agent"))
    }
    fn leader_status(&self, _project_id: &str) -> Result<JsonValue, WeftonError> {
        Err(unused("AgentService::leader_status"))
    }
    fn transfer_leadership(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("AgentService::transfer_leadership"))
    }
    fn insights_for(
        &self,
        _project_id: &str,
        _actor: &str,
        _since: Option<&str>,
        _group_by: &[String],
        _min_sample: u64,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("AgentService::insights_for"))
    }
    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("AgentService::say_agent"))
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("AgentService::ask_agent"))
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("AgentService::begin_ask"))
    }
    fn wait_run(&self, _run_id: &str, _timeout: Duration) -> Result<JsonValue, WeftonError> {
        Err(unused("AgentService::wait_run"))
    }
    fn agent_runs(
        &self,
        _agent: Option<&str>,
        _project_id: Option<&str>,
        _finalize: Option<&str>,
        _actor: Option<&str>,
        _force: bool,
        _reason: Option<&str>,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        Err(unused("AgentService::agent_runs"))
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused("AgentService::request_status"))
    }
    fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError> {
        Err(unused("AgentService::runner_status"))
    }
    fn active_worktree_count(&self, _project_id: &str) -> Result<usize, WeftonError> {
        Err(unused("AgentService::active_worktree_count"))
    }
}

struct CopyEffects;

impl EffectAuthorization for CopyEffects {
    fn authorize_effect(
        &self,
        principal: &str,
        operation: &str,
        scope: &EffectScope,
    ) -> Result<EffectEvidence, WeftonError> {
        assert_eq!(principal, ACTOR);
        assert!(matches!(
            operation,
            "worker_git.prepare" | "worker_git.release"
        ));
        assert_eq!(scope.project_id.as_deref(), Some(ALPHA));
        assert_eq!(scope.resource.as_deref(), Some("worker space 測試"));
        assert!(
            scope
                .workspace_identity
                .as_deref()
                .unwrap()
                .starts_with("ei1:")
        );
        Ok(EffectEvidence {
            decision_id: "fixture".into(),
            principal: principal.into(),
            operation: operation.into(),
            scope: scope.clone(),
            authorization_revision: 1,
        })
    }

    fn with_effect(
        &self,
        evidence: &EffectEvidence,
        principal: &str,
        operation: &str,
        scope: &EffectScope,
        effect: &mut dyn FnMut() -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        assert_eq!(&evidence.scope, scope);
        assert_eq!(evidence.principal, principal);
        assert_eq!(evidence.operation, operation);
        effect()
    }

    fn with_native_writer(
        &self,
        _: &EffectEvidence,
        _: &str,
        _: &EffectScope,
        _: &[EffectScope],
        _: &mut dyn FnMut() -> Result<ProcessTreeIdentity, WeftonError>,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(unused("native writer"))
    }
}

fn policy() -> EffectivePolicy {
    EffectivePolicy {
        interface_revision: "test".into(),
        schema_version: 1,
        request_id: "copy".into(),
        scope: PlatformScope {
            os: "linux".into(),
            user_identity: "test".into(),
            data_dir_identity: "test".into(),
            project_id: Some(ALPHA.into()),
        },
        reason_code: "test".into(),
        actor_ref: ACTOR.into(),
        authorization_revision: 1,
        policy_revision: 1,
        role: "worker".into(),
        work_access: "rw".into(),
        approved_root_identities: vec![],
        reference_roots: vec![],
        review_roots: vec![],
        data_mounts: vec![],
        git_metadata_roots: vec![],
        git_metadata_authority: None,
        state_identity: "test".into(),
        version_evidence: None,
        sign_in_store_access_ref: "test".into(),
        install_identity: "test".into(),
        env_name_allowlist: vec![],
        secret_ref_names: vec![],
        network: NetworkPolicy {
            mode: NetworkMode::None,
            domain_policy_ref: None,
            native_cidr_policy_ref: None,
        },
        effective_limits: BTreeMap::new(),
        stop_intent_revision: 0,
    }
}


#[test]
fn worker_git_copy_rejects_researcher() {
    let mut policy = policy();
    let scope = EffectScope { project_id: Some(ALPHA.into()), resource: None, workspace_identity: None, task_id: None, workspace_root: None, runtime_id: None, plugin_id: None, run_id: None };
    policy.role = "researcher".into();
    assert_eq!(scoped(&CopyEffects, &policy, "worker_git.prepare", &scope, || Ok(())).unwrap_err().code, ErrorCode::Forbidden);
    let agents = FakeAgents::default();
    let fields = [("id", "agent"), ("projectId", ALPHA), ("role", "researcher"), ("worktree", "/work")].into_iter().map(|(k,v)| (k.into(), JsonValue::String(v.into()))).collect();
    *agents.copy_worker.lock().unwrap() = Some(JsonValue::Object(fields));
    assert_eq!(verify_copy_worker(&agents, "agent", ALPHA, Path::new("/work"), false).unwrap_err().code, ErrorCode::Forbidden);
}
