//! ACCEPTANCE:
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_service::mcp_catalog::*;

fn check(error: WeftonError) {
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "not supported in this release");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("server_mcp_not_in_first_release".into()))
    );
}

#[test]
fn catalog_line_refuses() {
    use wefton_feature_ports::intake::{IntakeState, ServerCatalogEntry, ServerTransport};
    let entry = ServerCatalogEntry {
        name: String::new(),
        purpose: String::new(),
        transport: ServerTransport::Stdio,
        command: None,
        args: vec![],
        url: None,
        env_names: vec![],
        tools: vec![],
        egress: None,
        decision: IntakeState::Pending,
    };
    check(catalog_list_line(&entry).unwrap_err());
}
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;
use wefton_feature_ports::intake::{
    IntakeDecision, IntakeKind, IntakeProposal, IntakeService, IntakeState, SkillIntakeProposal,
};
use wefton_service::intake_mcp::IntakeMcp;
use wefton_state_ports::{audit, credentials, filesystem, store};
type Result<T> = std::result::Result<T, WeftonError>;

fn refused<T>() -> Result<T> {
    unreachable!("refusal never calls the port")
}

#[derive(Default)]
struct UnreachedPorts;

impl store::StatePorts for UnreachedPorts {
    fn store(&self) -> &dyn store::StorePort {
        self
    }
    fn audit(&self) -> &dyn audit::AuditPort {
        self
    }
    fn filesystem(&self) -> &dyn filesystem::FilesystemPort {
        self
    }
    fn credentials(&self) -> &dyn credentials::CredentialPort {
        self
    }
    fn project_store(&self, _: &str) -> Result<&dyn store::StorePort> {
        refused()
    }
}

impl audit::AuditPort for UnreachedPorts {
    fn read_tail(&self, _: usize, _: &mut dyn FnMut(u64)) -> Result<Vec<audit::AuditRecord>> {
        refused()
    }
    fn read_since(&self, _: u64, _: &mut dyn FnMut(u64)) -> Result<Vec<audit::AuditRecord>> {
        refused()
    }
    fn append(
        &self,
        _: &audit::SanitizedAuditEvent,
        _: &mut dyn FnMut(u64),
    ) -> Result<audit::AuditRecord> {
        refused()
    }
    fn verify(
        &self,
        _: &audit::AuditVerifyOptions,
        _: &mut dyn FnMut(u64),
    ) -> Result<audit::AuditVerification> {
        refused()
    }
    fn archive(
        &self,
        _: &audit::AuditArchiveRequest,
        _: &mut dyn FnMut(u64),
    ) -> Result<audit::AuditArchiveResult> {
        refused()
    }
}

impl store::StorePort for UnreachedPorts {
    fn commit_audited(
        &self,
        _: &[store::AuditedChange],
        _: &[store::AuditObligation],
    ) -> Result<store::DurableCommit<()>> {
        refused()
    }
    fn get(&self, _: &str, _: &str) -> Result<Option<store::StoredRecord>> {
        refused()
    }
    fn list(
        &self,
        _: &str,
        _: &dyn Fn(&store::StoredRecord) -> bool,
    ) -> Result<Vec<store::StoredRecord>> {
        refused()
    }
    fn insert(
        &self,
        _: &str,
        _: &store::InsertRecord,
    ) -> Result<store::DurableCommit<store::StoredRecord>> {
        refused()
    }
    fn update(
        &self,
        _: &str,
        _: &str,
        _: Option<u64>,
        _: &mut dyn FnMut(&mut store::StoredRecord) -> Result<Option<store::StoredRecord>>,
    ) -> Result<store::DurableCommit<store::StoredRecord>> {
        refused()
    }
    fn update_many(
        &self,
        _: &str,
        _: &[store::VersionedPatch],
    ) -> Result<store::DurableCommit<Vec<store::StoredRecord>>> {
        refused()
    }
    fn delete(&self, _: &str, _: &str, _: Option<u64>) -> Result<store::DurableCommit<bool>> {
        refused()
    }
    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&store::StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>> {
        refused()
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&store::StoredRecord) -> bool,
        _: &mut dyn FnMut(&store::StoredRecord) -> Result<store::InsertRecord>,
    ) -> Result<store::DurableCommit<Vec<String>>> {
        refused()
    }
    fn acquire_file_lock(
        &self,
        _: &Path,
        _: &store::LockOptions,
    ) -> Result<Box<dyn store::AdvisoryLock>> {
        refused()
    }
}

impl filesystem::FilesystemPort for UnreachedPorts {
    fn allocate_disposable_copy(
        &self,
        _: &filesystem::AcquisitionRequest,
        _: &Path,
        _: &Path,
    ) -> Result<filesystem::DisposableCopy> {
        refused()
    }
    fn entry_stat(&self, _: &Path) -> Result<filesystem::EntryStat> {
        refused()
    }
    fn real_path(&self, _: &Path) -> Result<PathBuf> {
        refused()
    }
    fn readable_dir(&self, _: &Path) -> Result<bool> {
        refused()
    }
    fn checked_path(&self, _: &Path, _: bool) -> Result<Box<dyn filesystem::PinnedEntry>> {
        refused()
    }
    fn acquire(
        &self,
        _: &filesystem::AcquisitionRequest,
    ) -> Result<Box<dyn filesystem::FilesystemBoundary>> {
        refused()
    }
}

impl credentials::CredentialPort for UnreachedPorts {
    fn save(
        &self,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
        _: &[u8],
    ) -> Result<store::DurableCommit<credentials::CredentialReference>> {
        refused()
    }
    fn acquire(
        &self,
        _: &credentials::CredentialReference,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn credentials::CredentialLease>> {
        refused()
    }
}

struct UnreachedAgents;

impl wefton_feature_ports::agents::AgentService for UnreachedAgents {
    fn roster(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AgentRosterEntry>> {
        refused()
    }
    fn current_leader(&self, _project_id: &str) -> Result<Option<String>> {
        refused()
    }
    fn admitted_work(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AdmittedWorkSummary>> {
        refused()
    }
    fn bindings(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::UsageBinding>> {
        refused()
    }
    fn capabilities(
        &self,
        _runtime_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>> {
        refused()
    }
    fn wait_agent_lock(
        &self,
        _request: &wefton_feature_ports::agents::AgentLockRequest,
        _wait: std::time::Duration,
    ) -> Result<Box<dyn wefton_feature_ports::agents::AgentLockHandle>> {
        refused()
    }
    fn get_agent(&self, _agent_id: &str) -> Result<JsonValue> {
        refused()
    }
    fn resolve_agent_id(&self, _reference: &str, _project_id: Option<&str>) -> Result<String> {
        refused()
    }
    fn list_agent_rows(
        &self,
        _project_id: &str,
        _status: Option<&str>,
        _role: Option<&str>,
        _all: bool,
    ) -> Result<Vec<JsonValue>> {
        refused()
    }
    fn spawn_agent(
        &self,
        _request: &wefton_feature_ports::agents::SpawnRequest,
    ) -> Result<JsonValue> {
        refused()
    }
    fn retire_agent(
        &self,
        _request: &wefton_feature_ports::agents::RetireRequest,
    ) -> Result<Vec<JsonValue>> {
        refused()
    }
    fn get_agent_refs(&self, _agent_id: &str) -> Result<Vec<JsonValue>> {
        refused()
    }
    fn inspect_agent(&self, _agent_id: &str, _limit: u32) -> Result<JsonValue> {
        refused()
    }
    fn leader_status(&self, _project_id: &str) -> Result<JsonValue> {
        refused()
    }
    fn transfer_leadership(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<JsonValue> {
        refused()
    }
    fn insights_for(
        &self,
        _project_id: &str,
        _actor: &str,
        _since: Option<&str>,
        _group_by: &[String],
        _min_sample: u64,
    ) -> Result<JsonValue> {
        refused()
    }
    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<JsonValue> {
        refused()
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue> {
        refused()
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue> {
        refused()
    }
    fn wait_run(&self, _run_id: &str, _timeout: std::time::Duration) -> Result<JsonValue> {
        refused()
    }
    fn agent_runs(
        &self,
        _agent: Option<&str>,
        _project_id: Option<&str>,
        _finalize: Option<&str>,
        _actor: Option<&str>,
        _force: bool,
        _reason: Option<&str>,
    ) -> Result<Vec<JsonValue>> {
        refused()
    }
    fn request_status(&self, _project_id: &str, _request_message_id: &str) -> Result<JsonValue> {
        refused()
    }
    fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<JsonValue> {
        refused()
    }
    fn active_worktree_count(&self, _project_id: &str) -> Result<usize> {
        refused()
    }
}

fn intake_fixture() -> IntakeMcp {
    let core = wefton_service::intake_core::intake_core(
        Arc::new(UnreachedPorts),
        Arc::new(UnreachedAgents),
        Arc::new(wefton_foundation::redact::held_value_registry()),
    );
    wefton_service::intake_mcp::intake_mcp(core, Arc::new(|| UNIX_EPOCH))
}

struct UnreachedIssuer;
impl credentials::AgentTokenIssuer for UnreachedIssuer {
    fn issue_agent_token(&self, _: &str, _: &str, _: u64) -> Result<String> {
        unreachable!("refusal never calls the issuer")
    }
}
fn catalog() -> McpCatalog {
    mcp_catalog(
        intake_fixture(),
        Arc::new(UnreachedAgents),
        Arc::new(UnreachedIssuer),
    )
}
#[test]
fn intake_decision_refuses() {
    check(catalog().intake_decision("").unwrap_err());
}
#[test]
fn service_catalog_refuses() {
    check(catalog().server_catalog("").unwrap_err());
}
#[test]
fn open_service_refuses() {
    check(
        catalog()
            .open_authorized_service(&IntakeDecision)
            .unwrap_err(),
    );
}
#[test]
fn propose_rejects_skill_kind() {
    let proposal = IntakeProposal::Skill(SkillIntakeProposal {
        name: String::new(),
        purpose: String::new(),
        description: None,
        source: None,
    });
    assert_eq!(
        catalog().propose("", "", &proposal).unwrap_err().code,
        ErrorCode::InvalidInput
    );
}
#[test]
fn decide_rejects_skill_kind() {
    assert_eq!(
        catalog()
            .decide(IntakeKind::Skill, "", "", IntakeState::Approved, None)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput,
    );
}
#[test]
fn revoke_rejects_skill_kind() {
    assert_eq!(
        catalog()
            .revoke(IntakeKind::Skill, "", "", None)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput,
    );
}
#[test]
fn replay_rejects_skill_kind() {
    assert_eq!(
        catalog()
            .replay(IntakeKind::Skill, "", "")
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
}
#[test]
fn list_rejects_skill_kind() {
    assert_eq!(
        catalog().list(IntakeKind::Skill, "").unwrap_err().code,
        ErrorCode::InvalidInput
    );
}
#[test]
fn token_refuses() {
    check(catalog().issue_agent_token("", "", 0).unwrap_err());
}
#[test]
fn catalog_function_refuses() {
    check(server_catalog(&catalog(), "").unwrap_err());
}
#[test]
fn resolve_env_refuses() {
    check(resolve_mcp_env(&catalog(), "", "", &Default::default()).unwrap_err());
}
