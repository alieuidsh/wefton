//! ACCEPTANCE:

use crate::harness;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wefton_contracts::usage_records as ur;
use wefton_feature_ports::intake::{
    IntakeDecision, IntakeKind, IntakeProposal, IntakeService, IntakeState, McpServerProposal,
    ProjectAccess, ServerCatalogEntry, ServerEgress, ServerTransport, SkillIntakeProposal,
};
use wefton_feature_ports::{agents as ag, messages as me, sessions as se};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, StatePorts, StorePort, StoredRecord,
};

macro_rules! never {
    ($what:literal) => {
        unreachable!(concat!($what, " is never used on the exercised paths"))
    };
}

struct TestStore {
    rows: Mutex<BTreeMap<(String, String), StoredRecord>>,
    lock_fail: Mutex<bool>,
}

impl TestStore {
    fn new() -> TestStore {
        TestStore {
            rows: Mutex::new(BTreeMap::new()),
            lock_fail: Mutex::new(false),
        }
    }

    fn refusal(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
        use wefton_foundation::core_error::wefton_error;
        wefton_error(
            code,
            message,
            &BTreeMap::from([("reason".to_string(), JsonValue::String(reason.to_string()))]),
            &wefton_foundation::redact::held_value_registry(),
        )
    }
}

impl wefton_state_ports::store::StorePort for TestStore {
    fn get(&self, _collection: &str, _id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .get(&(_collection.to_string(), _id.to_string()))
            .cloned())
    }

    fn list(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|((collection, _), _)| collection == _collection)
            .map(|(_, record)| record.clone())
            .filter(|record| _predicate(record))
            .collect())
    }

    fn insert(
        &self,
        _collection: &str,
        _record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if _record.id.is_empty() {
            return Err(Self::refusal(
                ErrorCode::InvalidInput,
                "record id must be a non-empty string",
                "record_id_invalid",
            ));
        }
        let mut rows = self.rows.lock().unwrap();
        let key = (_collection.to_string(), _record.id.clone());
        if rows.contains_key(&key) {
            return Err(Self::refusal(
                ErrorCode::Conflict,
                "record already exists",
                "record_exists",
            ));
        }
        let stored = StoredRecord {
            id: _record.id.clone(),
            version: 1,
            fields: _record.fields.clone(),
        };
        rows.insert(key, stored.clone());
        Ok(DurableCommit { value: stored })
    }

    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let mut rows = self.rows.lock().unwrap();
        let key = (_collection.to_string(), _id.to_string());
        let current = rows.get(&key).cloned().ok_or_else(|| {
            Self::refusal(ErrorCode::NotFound, "record not found", "record_not_found")
        })?;
        if Some(current.version) != _expected_version {
            return Err(Self::refusal(
                ErrorCode::Conflict,
                "record version changed",
                "version_conflict",
            ));
        }
        let mut draft = current.clone();
        _mutator(&mut draft)?;
        draft.version += 1;
        rows.insert(key, draft.clone());
        Ok(DurableCommit { value: draft })
    }

    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        never!("store.delete")
    }

    fn update_many(
        &self,
        _collection: &str,
        _patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        never!("store.update_many")
    }

    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        never!("store.prune")
    }

    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        never!("store.archive_and_prune")
    }

    fn commit_audited(
        &self,
        _changes: &[wefton_state_ports::store::AuditedChange],
        _obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        never!("store.commit_audited")
    }

    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        if *self.lock_fail.lock().unwrap() {
            return Err(Self::refusal(
                ErrorCode::IoError,
                "project lock unavailable",
                "lock_unavailable",
            ));
        }
        Ok(Box::new(TestLock))
    }
}

struct TestLock;

impl AdvisoryLock for TestLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }

    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

struct TestAudit {
    seq: Mutex<u64>,
    fail_next: Mutex<bool>,
}

impl TestAudit {
    fn new() -> TestAudit {
        TestAudit {
            seq: Mutex::new(0),
            fail_next: Mutex::new(false),
        }
    }
}

impl wefton_state_ports::audit::AuditPort for TestAudit {
    fn append(
        &self,
        _event: &wefton_state_ports::audit::SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditRecord, WeftonError> {
        if std::mem::replace(&mut *self.fail_next.lock().unwrap(), false) {
            return Err(TestStore::refusal(
                ErrorCode::IoError,
                "audit unavailable",
                "audit_unavailable",
            ));
        }
        let mut seq = self.seq.lock().unwrap();
        *seq += 1;
        Ok(wefton_state_ports::audit::AuditRecord {
            seq: *seq,
            ts: std::time::SystemTime::now(),
            actor: String::new(),
            action: String::new(),
            scope: JsonValue::Null,
            correlation_id: JsonValue::Null,
            data: JsonValue::Null,
            prev_hash: String::new(),
            hash: String::new(),
            raw: JsonValue::Null,
        })
    }

    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        never!("audit.read_tail")
    }

    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        never!("audit.read_since")
    }

    fn verify(
        &self,
        _options: &wefton_state_ports::audit::AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> {
        never!("audit.verify")
    }

    fn archive(
        &self,
        _request: &wefton_state_ports::audit::AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> {
        never!("audit.archive")
    }
}

struct NeverAgents;

impl ag::AgentService for NeverAgents {
    fn roster(&self, _project_id: &str) -> Result<Vec<ag::AgentRosterEntry>, WeftonError> {
        never!("agents.roster")
    }
    fn current_leader(&self, _project_id: &str) -> Result<Option<String>, WeftonError> {
        Ok(Some("leader-1".to_string()))
    }
    fn admitted_work(
        &self,
        _project_id: &str,
    ) -> Result<Vec<ag::AdmittedWorkSummary>, WeftonError> {
        never!("agents.admitted_work")
    }
    fn bindings(&self, _project_id: &str) -> Result<Vec<ur::UsageBinding>, WeftonError> {
        never!("agents.bindings")
    }
    fn capabilities(
        &self,
        _runtime_id: &str,
    ) -> Result<Vec<ur::RuntimeCapabilityRecord>, WeftonError> {
        never!("agents.capabilities")
    }
    fn wait_agent_lock(
        &self,
        _request: &ag::AgentLockRequest,
        _wait: std::time::Duration,
    ) -> Result<Box<dyn ag::AgentLockHandle>, WeftonError> {
        never!("agents.wait_agent_lock")
    }
    fn get_agent(&self, _agent_id: &str) -> Result<JsonValue, WeftonError> {
        never!("agents.get_agent")
    }
    fn resolve_agent_id(
        &self,
        _reference: &str,
        _project_id: Option<&str>,
    ) -> Result<String, WeftonError> {
        never!("agents.resolve_agent_id")
    }
    fn list_agent_rows(
        &self,
        _project_id: &str,
        _status: Option<&str>,
        _role: Option<&str>,
        _all: bool,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        never!("agents.list_agent_rows")
    }
    fn spawn_agent(&self, _request: &ag::SpawnRequest) -> Result<JsonValue, WeftonError> {
        never!("agents.spawn_agent")
    }
    fn retire_agent(&self, _request: &ag::RetireRequest) -> Result<Vec<JsonValue>, WeftonError> {
        never!("agents.retire_agent")
    }
    fn get_agent_refs(&self, _agent_id: &str) -> Result<Vec<JsonValue>, WeftonError> {
        never!("agents.get_agent_refs")
    }
    fn inspect_agent(&self, _agent_id: &str, _limit: u32) -> Result<JsonValue, WeftonError> {
        never!("agents.inspect_agent")
    }
    fn leader_status(&self, _project_id: &str) -> Result<JsonValue, WeftonError> {
        never!("agents.leader_status")
    }
    fn transfer_leadership(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<JsonValue, WeftonError> {
        never!("agents.transfer_leadership")
    }
    fn insights_for(
        &self,
        _project_id: &str,
        _actor: &str,
        _since: Option<&str>,
        _group_by: &[String],
        _min_sample: u64,
    ) -> Result<JsonValue, WeftonError> {
        never!("agents.insights_for")
    }
    fn say_agent(&self, _request: &me::SayRequest) -> Result<JsonValue, WeftonError> {
        never!("agents.say_agent")
    }
    fn ask_agent(&self, _request: &se::AskRequest) -> Result<JsonValue, WeftonError> {
        never!("agents.ask_agent")
    }
    fn begin_ask(&self, _request: &se::AskRequest) -> Result<JsonValue, WeftonError> {
        never!("agents.begin_ask")
    }
    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: std::time::Duration,
    ) -> Result<JsonValue, WeftonError> {
        never!("agents.wait_run")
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
        never!("agents.agent_runs")
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<JsonValue, WeftonError> {
        never!("agents.request_status")
    }
    fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError> {
        never!("agents.runner_status")
    }
    fn active_worktree_count(&self, _project_id: &str) -> Result<usize, WeftonError> {
        never!("agents.active_worktree_count")
    }
}

struct NeverFs;

impl wefton_state_ports::filesystem::FilesystemPort for NeverFs {
    fn entry_stat(
        &self,
        _path: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        never!("filesystem.entry_stat")
    }
    fn real_path(&self, _path: &std::path::Path) -> Result<std::path::PathBuf, WeftonError> {
        never!("filesystem.real_path")
    }
    fn readable_dir(&self, _path: &std::path::Path) -> Result<bool, WeftonError> {
        never!("filesystem.readable_dir")
    }
    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
        never!("filesystem.checked_path")
    }
    fn acquire(
        &self,
        _request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> {
        never!("filesystem.acquire")
    }
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::DisposableCopy, WeftonError> {
        never!("filesystem.allocate_disposable_copy")
    }
}

struct NeverCreds;

impl wefton_state_ports::credentials::CredentialPort for NeverCreds {
    fn save(
        &self,
        _context: &ur::UsageLaunchContext,
        _value: &[u8],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<
            wefton_state_ports::credentials::CredentialReference,
        >,
        WeftonError,
    > {
        never!("credentials.save")
    }
    fn acquire(
        &self,
        _reference: &wefton_state_ports::credentials::CredentialReference,
        _context: &ur::UsageLaunchContext,
    ) -> Result<Box<dyn wefton_state_ports::credentials::CredentialLease>, WeftonError> {
        never!("credentials.acquire")
    }
}

struct TestState {
    store: TestStore,
    audit: TestAudit,
    fs: NeverFs,
    creds: NeverCreds,
}

impl TestState {
    fn new() -> TestState {
        TestState {
            store: TestStore::new(),
            audit: TestAudit::new(),
            fs: NeverFs,
            creds: NeverCreds,
        }
    }
}

impl StatePorts for TestState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        &self.fs
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        &self.creds
    }
    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
        never!("state.project_store")
    }
}

struct NeverIssuer;

impl wefton_state_ports::credentials::AgentTokenIssuer for NeverIssuer {
    fn issue_agent_token(
        &self,
        _agent_id: &str,
        _project_id: &str,
        _ttl_seconds: u64,
    ) -> Result<String, WeftonError> {
        never!("tokens.issue_agent_token")
    }
}

struct Parts {
    catalog: wefton_service::mcp_catalog::McpCatalog,
    state: Arc<TestState>,
}

fn parts() -> Parts {
    let state = Arc::new(TestState::new());
    let core = wefton_service::intake_core::intake_core(
        state.clone(),
        Arc::new(NeverAgents),
        Arc::new(wefton_foundation::redact::held_value_registry()),
    );
    let clock: Arc<dyn Fn() -> std::time::SystemTime + Send + Sync> =
        Arc::new(std::time::SystemTime::now);
    let intake = wefton_service::intake_mcp::intake_mcp(core, clock);
    let catalog = wefton_service::mcp_catalog::mcp_catalog(
        intake,
        Arc::new(NeverAgents),
        Arc::new(NeverIssuer),
    );
    Parts { catalog, state }
}

fn assert_server_mcp_refusal(error: &WeftonError) {
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message.as_str(), "not supported in this release");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "server_mcp_not_in_first_release".to_string()
        ))
    );
}

fn obj(value: &JsonValue) -> &BTreeMap<String, JsonValue> {
    match value {
        JsonValue::Object(fields) => fields,
        _ => panic!("expected a JSON object, got {value:?}"),
    }
}

fn get<'a>(value: &'a JsonValue, key: &str) -> &'a JsonValue {
    obj(value)
        .get(key)
        .unwrap_or_else(|| panic!("missing field {key} in {value:?}"))
}

fn s(value: &JsonValue) -> &str {
    match value {
        JsonValue::String(text) => text,
        _ => panic!("expected a JSON string, got {value:?}"),
    }
}

fn example_proposal_named(name: &str) -> IntakeProposal {
    IntakeProposal::McpServer(McpServerProposal {
        network: false,
        project: Default::default(),
        name: name.to_string(),
        purpose: "example".to_string(),
        transport: ServerTransport::Stdio,
        command: Some(
            std::env::current_exe()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        ),
        args: Vec::new(),
        url: None,
        env_names: vec!["EXAMPLE_TOKEN".to_string()],
        tools: Vec::new(),
    })
}

fn example_http_proposal(name: &str, url: &str) -> IntakeProposal {
    IntakeProposal::McpServer(McpServerProposal {
        network: false,
        project: Default::default(),
        name: name.to_string(),
        purpose: "example".to_string(),
        transport: ServerTransport::Http,
        command: None,
        args: Vec::new(),
        url: Some(url.to_string()),
        env_names: vec!["EXAMPLE_TOKEN".to_string()],
        tools: Vec::new(),
    })
}

fn example_entry() -> ServerCatalogEntry {
    ServerCatalogEntry {
        name: "server-1".to_string(),
        purpose: "example".to_string(),
        transport: ServerTransport::Stdio,
        command: Some(
            std::env::current_exe()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        ),
        args: Vec::new(),
        url: None,
        env_names: vec!["EXAMPLE_TOKEN".to_string()],
        tools: Vec::new(),
        egress: Some(ServerEgress {
            allow_hosts: Vec::new(),
            allow_ports: Vec::new(),
            max_bytes_per_call: 0,
        }),
        decision: IntakeState::Approved,
    }
}

fn must_propose(parts: &Parts, name: &str) -> (String, JsonValue) {
    let value = IntakeService::propose(
        &parts.catalog,
        "project-1",
        "human:operator",
        &example_proposal_named(name),
    )
    .expect("propose works");
    let id = s(get(&value, "id")).to_string();
    (id, value)
}

#[test]
fn i81_propose_accepts_valid() {
    let parts = parts();
    let (_id, value) = must_propose(&parts, "server-1");
    assert!(s(get(&value, "id")).starts_with("mcp_"));
    assert_eq!(s(get(&value, "decision")), "PENDING");
    assert_eq!(s(get(&value, "name")), "server-1");
    assert_eq!(s(get(&value, "transport")), "stdio");
    assert_eq!(s(get(&value, "proposedBy")), "human:operator");
    assert_eq!(
        get(&value, "envNames"),
        &JsonValue::Array(vec![JsonValue::String("EXAMPLE_TOKEN".to_string())])
    );
    assert!(s(get(&value, "expiresAt")) > s(get(&value, "createdAt")));
}

#[test]
fn i81_propose_refuses_bad_name() {
    let parts = parts();
    let mut proposal = example_proposal_named("Bad Name!");
    let IntakeProposal::McpServer(inner) = &mut proposal else {
        panic!("McpServer proposal");
    };
    inner.name = "Bad Name!".to_string();
    let error = IntakeService::propose(&parts.catalog, "project-1", "human:operator", &proposal)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("name_invalid".to_string()))
    );
}

#[test]
fn i81_propose_refuses_secret() {
    let parts = parts();
    let mut proposal = example_proposal_named("server-1");
    let IntakeProposal::McpServer(inner) = &mut proposal else {
        panic!("McpServer proposal");
    };
    inner.purpose = "syncs sk\x2dproj-abcdefgh12345678 tokens".to_string();
    let error = IntakeService::propose(&parts.catalog, "project-1", "human:operator", &proposal)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("secret_value_forbidden".to_string()))
    );
}

#[test]
fn i81_propose_refuses_secrets_with_project() {
    let parts = parts();
    // Secrets or the project, never both: any environment value with any
    // project grant refuses through the real propose, whatever program
    // and arguments the server names.
    for (index, project) in [ProjectAccess::Read, ProjectAccess::Write]
        .into_iter()
        .enumerate()
    {
        let mut proposal = example_proposal_named(&format!("server-{index}"));
        let IntakeProposal::McpServer(inner) = &mut proposal else {
            panic!("McpServer proposal");
        };
        inner.project = project;
        let error =
            IntakeService::propose(&parts.catalog, "project-1", "human:operator", &proposal)
                .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput, "{project:?}");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String(
                "secret_with_project_forbidden".to_string()
            )),
            "{project:?}"
        );
        assert!(
            error.message.contains("--env") && error.message.contains("--project-access"),
            "{project:?}: {}",
            error.message
        );
    }
    // Each half alone still proposes as before: secrets without the
    // project, and the project without secrets.
    IntakeService::propose(
        &parts.catalog,
        "project-1",
        "human:operator",
        &example_proposal_named("server-secrets"),
    )
    .expect("secrets without the project land");
    let mut proposal = example_proposal_named("server-project");
    let IntakeProposal::McpServer(inner) = &mut proposal else {
        panic!("McpServer proposal");
    };
    inner.env_names = Vec::new();
    inner.project = ProjectAccess::Read;
    IntakeService::propose(&parts.catalog, "project-1", "human:operator", &proposal)
        .expect("the project without secrets lands");
}

#[test]
fn i81_decide_refuses_secrets_with_project_approved_before_the_rule() {
    let parts = parts();
    // A record written before the rule, with both halves: propose it
    // legal, then add the project grant the way an old row holds it.
    let (id, _) = must_propose(&parts, "server-1");
    let stored = parts
        .state
        .store
        .get("mcp-servers", &id)
        .expect("store get")
        .expect("record exists");
    parts
        .state
        .store
        .update("mcp-servers", &id, Some(stored.version), &mut |draft| {
            draft.fields.insert(
                "projectAccess".to_string(),
                JsonValue::String("read".to_string()),
            );
            Ok(None)
        })
        .expect("add the old grant");
    let error = IntakeService::decide(
        &parts.catalog,
        IntakeKind::McpServer,
        &id,
        "human:operator",
        IntakeState::Approved,
        Some("good"),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "secret_with_project_forbidden".to_string()
        ))
    );
    // Still pending: the refusal approves nothing.
    let listed = IntakeService::list(&parts.catalog, IntakeKind::McpServer, "project-1")
        .expect("list works");
    let JsonValue::Array(items) = listed else {
        panic!("list returns an array");
    };
    assert_eq!(items.len(), 1);
    assert_eq!(s(get(&items[0], "decision")), "PENDING");
}

#[test]
fn i81_propose_refuses_url_for_stdio() {
    let parts = parts();
    let mut proposal = example_proposal_named("server-1");
    let IntakeProposal::McpServer(inner) = &mut proposal else {
        panic!("McpServer proposal");
    };
    inner.url = Some("https://example.test/hook".to_string());
    let error = IntakeService::propose(&parts.catalog, "project-1", "human:operator", &proposal)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("url_unexpected".to_string()))
    );
}

#[test]
fn i81_propose_refuses_remote_http_host() {
    let parts = parts();
    let local = example_http_proposal("server-1", "http://localhost:8080/hook");
    let value = IntakeService::propose(&parts.catalog, "project-1", "human:operator", &local)
        .expect("exact localhost over http must be accepted");
    assert_eq!(s(get(&value, "transport")), "http");
    let remote = example_http_proposal("server-2", "http://localhost.attacker.example/path");
    let result = IntakeService::propose(&parts.catalog, "project-1", "human:operator", &remote);
    assert!(
        result.is_err(),
        "attacker hostname over http must be refused"
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::InvalidInput);
}

#[test]
fn i81_propose_skill_kind_refused() {
    let parts = parts();
    let proposal = IntakeProposal::Skill(SkillIntakeProposal {
        name: "skill-1".to_string(),
        purpose: "example".to_string(),
        description: None,
        source: None,
    });
    let error = IntakeService::propose(&parts.catalog, "project-1", "human:operator", &proposal)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn i81_decide_approves() {
    let parts = parts();
    let (id, _) = must_propose(&parts, "server-1");
    let value = IntakeService::decide(
        &parts.catalog,
        IntakeKind::McpServer,
        &id,
        "human:operator",
        IntakeState::Approved,
        Some("good"),
    )
    .expect("decide works");
    assert_eq!(s(get(&value, "decision")), "APPROVED");
    assert_eq!(s(get(&value, "decisionAudit")), "durable");
    assert_eq!(s(get(&value, "decidedBy")), "human:operator");
    assert_eq!(s(get(&value, "rationale")), "good");
}

#[test]
fn i81_decide_denies() {
    let parts = parts();
    let (id, _) = must_propose(&parts, "server-1");
    let value = IntakeService::decide(
        &parts.catalog,
        IntakeKind::McpServer,
        &id,
        "human:operator",
        IntakeState::Denied,
        None,
    )
    .expect("decide works");
    assert_eq!(s(get(&value, "decision")), "DENIED");
    assert_eq!(s(get(&value, "decisionAudit")), "durable");
}

#[test]
fn i81_decide_leader_approves() {
    let parts = parts();
    let (id, _) = must_propose(&parts, "server-1");
    let value = IntakeService::decide(
        &parts.catalog,
        IntakeKind::McpServer,
        &id,
        "agent:leader-1",
        IntakeState::Approved,
        None,
    )
    .expect("leader decide works");
    assert_eq!(s(get(&value, "decision")), "APPROVED");
}

#[test]
fn i81_decide_forbidden_for_stranger() {
    let parts = parts();
    let (id, _) = must_propose(&parts, "server-1");
    let error = IntakeService::decide(
        &parts.catalog,
        IntakeKind::McpServer,
        &id,
        "agent:mallory",
        IntakeState::Approved,
        None,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
}

#[test]
fn i81_decide_unknown_is_not_found() {
    let parts = parts();
    let error = IntakeService::decide(
        &parts.catalog,
        IntakeKind::McpServer,
        "mcp-missing00000000000000000000000000",
        "human:operator",
        IntakeState::Approved,
        None,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
}

#[test]
fn i81_decide_stale_expires() {
    let parts = parts();
    let (id, _) = must_propose(&parts, "server-1");
    let stored = parts
        .state
        .store
        .get("mcp-servers", &id)
        .expect("store get")
        .expect("record exists");
    parts
        .state
        .store
        .update("mcp-servers", &id, Some(stored.version), &mut |draft| {
            draft.fields.insert(
                "expiresAt".to_string(),
                JsonValue::String("2000-01-01T00:00:00.000Z".to_string()),
            );
            Ok(None)
        })
        .expect("age the record");
    let error = IntakeService::decide(
        &parts.catalog,
        IntakeKind::McpServer,
        &id,
        "human:operator",
        IntakeState::Approved,
        None,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidTransition);
    let listed = IntakeService::list(&parts.catalog, IntakeKind::McpServer, "project-1")
        .expect("list works");
    let JsonValue::Array(items) = listed else {
        panic!("list returns an array");
    };
    assert_eq!(items.len(), 1);
    assert_eq!(s(get(&items[0], "decision")), "EXPIRED");
}

#[test]
fn i81_decide_skill_kind_refused() {
    let parts = parts();
    let (id, _) = must_propose(&parts, "server-1");
    let error = IntakeService::decide(
        &parts.catalog,
        IntakeKind::Skill,
        &id,
        "human:operator",
        IntakeState::Approved,
        None,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn i81_revoke_after_approve() {
    let parts = parts();
    let (id, _) = must_propose(&parts, "server-1");
    IntakeService::decide(
        &parts.catalog,
        IntakeKind::McpServer,
        &id,
        "human:operator",
        IntakeState::Approved,
        None,
    )
    .expect("decide works");
    let value = IntakeService::revoke(
        &parts.catalog,
        IntakeKind::McpServer,
        &id,
        "human:operator",
        Some("retired"),
    )
    .expect("revoke works");
    assert_eq!(s(get(&value, "decision")), "REVOKED");
    assert_eq!(s(get(&value, "decisionAudit")), "durable");
}

#[test]
fn i81_revoke_pending_refused() {
    let parts = parts();
    let (id, _) = must_propose(&parts, "server-1");
    let error = IntakeService::revoke(
        &parts.catalog,
        IntakeKind::McpServer,
        &id,
        "human:operator",
        None,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidTransition);
}

#[test]
fn i81_replay_repairs_evidence() {
    let parts = parts();
    let (id, _) = must_propose(&parts, "server-1");
    *parts.state.audit.fail_next.lock().unwrap() = true;
    let error = IntakeService::decide(
        &parts.catalog,
        IntakeKind::McpServer,
        &id,
        "human:operator",
        IntakeState::Approved,
        None,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::IoError);
    let value = IntakeService::replay(
        &parts.catalog,
        IntakeKind::McpServer,
        "project-1",
        "human:operator",
    )
    .expect("replay works");
    assert_eq!(s(get(&value, "projectId")), "project-1");
    assert_eq!(
        get(&value, "replayed"),
        &JsonValue::Array(vec![JsonValue::String(id.clone())])
    );
    let listed = IntakeService::list(&parts.catalog, IntakeKind::McpServer, "project-1")
        .expect("list works");
    let JsonValue::Array(items) = listed else {
        panic!("list returns an array");
    };
    assert_eq!(items.len(), 1);
    assert_eq!(s(get(&items[0], "decision")), "APPROVED");
    assert_eq!(s(get(&items[0], "decisionAudit")), "durable");
}

#[test]
fn i81_replay_empty_when_nothing_pending() {
    let parts = parts();
    must_propose(&parts, "server-1");
    let value = IntakeService::replay(
        &parts.catalog,
        IntakeKind::McpServer,
        "project-1",
        "human:operator",
    )
    .expect("replay works");
    assert_eq!(get(&value, "replayed"), &JsonValue::Array(Vec::new()));
}

#[test]
fn i81_list_shows_proposals() {
    let parts = parts();
    must_propose(&parts, "server-1");
    must_propose(&parts, "server-2");
    let listed = IntakeService::list(&parts.catalog, IntakeKind::McpServer, "project-1")
        .expect("list works");
    let JsonValue::Array(items) = listed else {
        panic!("list returns an array");
    };
    assert_eq!(items.len(), 2);
    let mut names: Vec<&str> = items.iter().map(|item| s(get(item, "name"))).collect();
    names.sort_unstable();
    assert_eq!(names, vec!["server-1", "server-2"]);
    for item in &items {
        assert_eq!(
            get(item, "envNames"),
            &JsonValue::Array(vec![JsonValue::String("EXAMPLE_TOKEN".to_string())])
        );
        assert_eq!(s(get(item, "decision")), "PENDING");
    }
}

#[test]
fn i81_lock_failure_keeps_state() {
    let parts = parts();
    let (id, _) = must_propose(&parts, "server-1");
    *parts.state.store.lock_fail.lock().unwrap() = true;
    let error = IntakeService::decide(
        &parts.catalog,
        IntakeKind::McpServer,
        &id,
        "human:operator",
        IntakeState::Approved,
        None,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::IoError);
    *parts.state.store.lock_fail.lock().unwrap() = false;
    let listed = IntakeService::list(&parts.catalog, IntakeKind::McpServer, "project-1")
        .expect("list works");
    let JsonValue::Array(items) = listed else {
        panic!("list returns an array");
    };
    assert_eq!(items.len(), 1);
    assert_eq!(s(get(&items[0], "decision")), "PENDING");
}

#[test]
fn i81_intake_decision_refused() {
    let (_graph, intake) = harness::bound_catalog(parts().catalog);
    let error = IntakeService::intake_decision(&intake, "candidate-1").unwrap_err();
    assert_server_mcp_refusal(&error);
}

#[test]
fn i81_server_catalog_refused() {
    let (_graph, intake) = harness::bound_catalog(parts().catalog);
    let error = IntakeService::server_catalog(&intake, "project-1").unwrap_err();
    assert_server_mcp_refusal(&error);
}

#[test]
fn i81_open_authorized_service_refused() {
    let (_graph, intake) = harness::bound_catalog(parts().catalog);
    let error = IntakeService::open_authorized_service(&intake, &IntakeDecision).unwrap_err();
    assert_server_mcp_refusal(&error);
}

#[test]
fn i81_issue_agent_token_refused() {
    let (_graph, intake) = harness::bound_catalog(parts().catalog);
    let error = IntakeService::issue_agent_token(&intake, "project-1", "agent-1", 60).unwrap_err();
    assert_server_mcp_refusal(&error);
}

#[test]
fn i81_free_server_catalog_refused() {
    let parts = parts();
    let error =
        wefton_service::mcp_catalog::server_catalog(&parts.catalog, "project-1").unwrap_err();
    assert_server_mcp_refusal(&error);
}

#[test]
fn i81_catalog_list_line_refused() {
    let entry = example_entry();
    let error = wefton_service::mcp_catalog::catalog_list_line(&entry).unwrap_err();
    assert_server_mcp_refusal(&error);
}

#[test]
fn i81_resolve_mcp_env_refused() {
    let parts = parts();
    let env: BTreeMap<String, String> = BTreeMap::new();
    let error = wefton_service::mcp_catalog::resolve_mcp_env(
        &parts.catalog,
        "server-1",
        "human:operator",
        &env,
    )
    .unwrap_err();
    assert_server_mcp_refusal(&error);
}

const SYNTHETIC_CREDENTIAL: &str = "example text glpat-synthetic123";

#[test]
fn i81_decide_refuses_secret_rationale() {
    let parts = parts();
    let (id, _) = must_propose(&parts, "server-1");
    let before = parts.state.store.get("mcp-servers", &id).unwrap();
    let audit_before = *parts.state.audit.seq.lock().unwrap();
    for decision in [IntakeState::Approved, IntakeState::Denied] {
        let result = IntakeService::decide(
            &parts.catalog,
            IntakeKind::McpServer,
            &id,
            "human:operator",
            decision,
            Some(SYNTHETIC_CREDENTIAL),
        );
        assert!(result.is_err(), "credential-shaped rationale was accepted");
        let error = result.unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("secret_value_forbidden".to_string()))
        );
        assert!(!format!("{error:?}").contains(SYNTHETIC_CREDENTIAL));
    }
    let after = parts.state.store.get("mcp-servers", &id).unwrap();
    assert!(after == before, "the proposal was modified");
    assert_eq!(*parts.state.audit.seq.lock().unwrap(), audit_before);
}

#[test]
fn i81_revoke_refuses_secret_rationale() {
    let parts = parts();
    let (id, _) = must_propose(&parts, "server-1");
    IntakeService::decide(
        &parts.catalog,
        IntakeKind::McpServer,
        &id,
        "human:operator",
        IntakeState::Approved,
        Some("valid approval"),
    )
    .expect("decide works");
    let before = parts.state.store.get("mcp-servers", &id).unwrap();
    let audit_before = *parts.state.audit.seq.lock().unwrap();
    let result = IntakeService::revoke(
        &parts.catalog,
        IntakeKind::McpServer,
        &id,
        "human:operator",
        Some(SYNTHETIC_CREDENTIAL),
    );
    assert!(result.is_err(), "credential-shaped rationale was accepted");
    let error = result.unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("secret_value_forbidden".to_string()))
    );
    assert!(!format!("{error:?}").contains(SYNTHETIC_CREDENTIAL));
    let after = parts.state.store.get("mcp-servers", &id).unwrap();
    assert!(after == before, "the approved record was modified");
    assert_eq!(*parts.state.audit.seq.lock().unwrap(), audit_before);
}
