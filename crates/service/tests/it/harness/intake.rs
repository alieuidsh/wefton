use std::time::{Duration, UNIX_EPOCH};
use wefton_feature_ports::intake::IntakeState;
use wefton_service::intake_core::IntakeRecord;
pub fn record() -> IntakeRecord {
    let now = UNIX_EPOCH + Duration::from_secs(1_000_000);
    IntakeRecord {
        id: "s1".into(),
        project_id: "p1".into(),
        name: "skill".into(),
        decision: IntakeState::Pending,
        proposed_by: "agent:a".into(),
        decided_by: None,
        decided_at: None,
        expires_at: now,
        created_at: now,
        updated_at: now,
        rationale: None,
        decision_event_id: None,
        decision_action: None,
        decision_audit: None,
    }
}

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::SystemTime;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::{audit, credentials, filesystem, store};

pub type Result<T> = std::result::Result<T, WeftonError>;
pub type Gate = Arc<(Mutex<(bool, usize, bool, bool)>, Condvar)>;
pub fn unused<T>() -> Result<T> {
    Err(WeftonError {
        code: ErrorCode::Unsupported,
        message: String::new(),
        details: BTreeMap::new(),
    })
}
#[derive(Default)]
pub struct Fake {
    pub events: Mutex<Vec<JsonValue>>,
    pub gate: Gate,
    pub stored: Mutex<Option<store::StoredRecord>>,
    pub collections: Mutex<Vec<String>>,
    pub fail_get: Mutex<bool>,
    pub fail_list: Mutex<bool>,
}
impl Fake {
    pub fn without_list() -> Self {
        Self {
            fail_list: Mutex::new(true),
            ..Self::default()
        }
    }
}
impl store::StatePorts for Fake {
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
        unused()
    }
}
impl audit::AuditPort for Fake {
    fn read_tail(&self, _: usize, _: &mut dyn FnMut(u64)) -> Result<Vec<audit::AuditRecord>> {
        unused()
    }
    fn read_since(&self, _: u64, _: &mut dyn FnMut(u64)) -> Result<Vec<audit::AuditRecord>> {
        unused()
    }
    fn append(
        &self,
        event: &audit::SanitizedAuditEvent,
        _: &mut dyn FnMut(u64),
    ) -> Result<audit::AuditRecord> {
        let (state, cv) = &*self.gate;
        let mut gate = state.lock().unwrap();
        gate.2 = true;
        cv.notify_all();
        while !gate.3 {
            gate = cv.wait(gate).unwrap();
        }
        drop(gate);
        self.events
            .lock()
            .unwrap()
            .push(audit::sanitized_audit_event_value(event).clone());
        Ok(audit::AuditRecord {
            seq: 1,
            ts: SystemTime::UNIX_EPOCH,
            actor: String::new(),
            action: String::new(),
            scope: JsonValue::Null,
            correlation_id: JsonValue::Null,
            data: JsonValue::Null,
            prev_hash: String::new(),
            hash: String::new(),
            raw: wefton_foundation::core_error::JsonValue::Null,
        })
    }
    fn verify(
        &self,
        _: &audit::AuditVerifyOptions,
        _: &mut dyn FnMut(u64),
    ) -> Result<audit::AuditVerification> {
        unused()
    }
    fn archive(
        &self,
        _: &audit::AuditArchiveRequest,
        _: &mut dyn FnMut(u64),
    ) -> Result<audit::AuditArchiveResult> {
        unused()
    }
}
impl store::StorePort for Fake {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, collection: &str, id: &str) -> Result<Option<store::StoredRecord>> {
        if *self.fail_get.lock().unwrap() {
            return unused();
        }
        self.collections.lock().unwrap().push(collection.into());
        Ok(self
            .stored
            .lock()
            .unwrap()
            .clone()
            .filter(|r| (collection == "skills" || collection == "mcp-servers") && r.id == id))
    }
    fn list(
        &self,
        _: &str,
        _: &dyn Fn(&store::StoredRecord) -> bool,
    ) -> Result<Vec<store::StoredRecord>> {
        if *self.fail_list.lock().unwrap() {
            return unused();
        }
        Ok(Vec::new())
    }
    fn insert(
        &self,
        _: &str,
        _: &store::InsertRecord,
    ) -> Result<store::DurableCommit<store::StoredRecord>> {
        unused()
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        expected: Option<u64>,
        mutator: &mut dyn FnMut(&mut store::StoredRecord) -> Result<Option<store::StoredRecord>>,
    ) -> Result<store::DurableCommit<store::StoredRecord>> {
        let mut stored = self.stored.lock().unwrap();
        let record = stored.as_mut().unwrap();
        assert!(matches!(collection, "skills" | "mcp-servers"));
        assert_eq!(record.id, id);
        assert_eq!(Some(record.version), expected);
        mutator(record)?;
        record.version += 1;
        Ok(store::DurableCommit {
            value: record.clone(),
        })
    }
    fn update_many(
        &self,
        _: &str,
        _: &[store::VersionedPatch],
    ) -> Result<store::DurableCommit<Vec<store::StoredRecord>>> {
        unused()
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<store::DurableCommit<bool>> {
        unused()
    }
    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&store::StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>> {
        unused()
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&store::StoredRecord) -> bool,
        _: &mut dyn FnMut(&store::StoredRecord) -> Result<store::InsertRecord>,
    ) -> Result<store::DurableCommit<Vec<String>>> {
        unused()
    }
    fn acquire_file_lock(
        &self,
        _: &Path,
        _: &store::LockOptions,
    ) -> Result<Box<dyn store::AdvisoryLock>> {
        let (state, cv) = &*self.gate;
        let mut gate = state.lock().unwrap();
        gate.1 += 1;
        cv.notify_all();
        while gate.0 {
            gate = cv.wait(gate).unwrap();
        }
        gate.0 = true;
        Ok(Box::new(FakeLock(self.gate.clone())))
    }
}
impl filesystem::FilesystemPort for Fake {
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::DisposableCopy> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "allocate_disposable_copy is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn entry_stat(&self, _: &Path) -> Result<filesystem::EntryStat> {
        unused()
    }
    fn real_path(&self, _: &Path) -> Result<PathBuf> {
        unused()
    }
    fn readable_dir(&self, _: &Path) -> Result<bool> {
        unused()
    }
    fn checked_path(&self, _: &Path, _: bool) -> Result<Box<dyn filesystem::PinnedEntry>> {
        unused()
    }
    fn acquire(
        &self,
        _: &filesystem::AcquisitionRequest,
    ) -> Result<Box<dyn filesystem::FilesystemBoundary>> {
        unused()
    }
}
impl credentials::CredentialPort for Fake {
    fn save(
        &self,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
        _: &[u8],
    ) -> Result<store::DurableCommit<credentials::CredentialReference>> {
        unused()
    }
    fn acquire(
        &self,
        _: &credentials::CredentialReference,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn credentials::CredentialLease>> {
        unused()
    }
}

pub struct FakeLock(pub Gate);
impl store::AdvisoryLock for FakeLock {
    fn touch(&self) -> Result<()> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<()> {
        let (state, cv) = &*self.0;
        state.lock().unwrap().0 = false;
        cv.notify_all();
        Ok(())
    }
}

pub struct FakeAgents(pub bool);
impl wefton_feature_ports::agents::AgentService for FakeAgents {
    fn roster(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AgentRosterEntry>> {
        unused()
    }
    fn current_leader(&self, _project_id: &str) -> Result<Option<String>> {
        if self.0 {
            unused()
        } else {
            Ok(Some("leader".into()))
        }
    }
    fn admitted_work(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AdmittedWorkSummary>> {
        unused()
    }
    fn bindings(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::UsageBinding>> {
        unused()
    }
    fn capabilities(
        &self,
        _runtime_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>> {
        unused()
    }
    fn wait_agent_lock(
        &self,
        _request: &wefton_feature_ports::agents::AgentLockRequest,
        _wait: std::time::Duration,
    ) -> Result<Box<dyn wefton_feature_ports::agents::AgentLockHandle>> {
        unused()
    }
    fn get_agent(&self, _agent_id: &str) -> Result<JsonValue> {
        unused()
    }
    fn resolve_agent_id(&self, _reference: &str, _project_id: Option<&str>) -> Result<String> {
        unused()
    }
    fn list_agent_rows(
        &self,
        _project_id: &str,
        _status: Option<&str>,
        _role: Option<&str>,
        _all: bool,
    ) -> Result<Vec<JsonValue>> {
        unused()
    }
    fn spawn_agent(
        &self,
        _request: &wefton_feature_ports::agents::SpawnRequest,
    ) -> Result<JsonValue> {
        unused()
    }
    fn retire_agent(
        &self,
        _request: &wefton_feature_ports::agents::RetireRequest,
    ) -> Result<Vec<JsonValue>> {
        unused()
    }
    fn get_agent_refs(&self, _agent_id: &str) -> Result<Vec<JsonValue>> {
        unused()
    }
    fn inspect_agent(&self, _agent_id: &str, _limit: u32) -> Result<JsonValue> {
        unused()
    }
    fn leader_status(&self, _project_id: &str) -> Result<JsonValue> {
        unused()
    }
    fn transfer_leadership(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<JsonValue> {
        unused()
    }
    fn insights_for(
        &self,
        _project_id: &str,
        _actor: &str,
        _since: Option<&str>,
        _group_by: &[String],
        _min_sample: u64,
    ) -> Result<JsonValue> {
        unused()
    }
    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<JsonValue> {
        unused()
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue> {
        unused()
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue> {
        unused()
    }
    fn wait_run(&self, _run_id: &str, _timeout: std::time::Duration) -> Result<JsonValue> {
        unused()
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
        unused()
    }
    fn request_status(&self, _project_id: &str, _request_message_id: &str) -> Result<JsonValue> {
        unused()
    }
    fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<JsonValue> {
        unused()
    }
    fn active_worktree_count(&self, _project_id: &str) -> Result<usize> {
        unused()
    }
}

pub fn fixture(fail_agents: bool) -> (Arc<Fake>, wefton_service::intake_core::IntakeCore) {
    let fake = Arc::new(Fake::default());
    let core = wefton_service::intake_core::intake_core(
        fake.clone(),
        Arc::new(FakeAgents(fail_agents)),
        Arc::new(wefton_foundation::redact::held_value_registry()),
    );
    (fake, core)
}

pub fn operation_fixture(decision: &str) -> (Arc<Fake>, wefton_service::intake_core::IntakeCore) {
    let string = |s: &str| JsonValue::String(s.into());
    let fake = Arc::new(Fake::without_list());
    *fake.stored.lock().unwrap() = Some(store::StoredRecord {
        id: "s1".into(),
        version: 1,
        fields: BTreeMap::from([
            ("projectId".into(), string("p1")),
            ("name".into(), string("skill")),
            ("decision".into(), string(decision)),
            ("proposedBy".into(), string("agent:a")),
            ("expiresAt".into(), string("1970-01-12T13:48:20.000Z")),
            ("createdAt".into(), string("1970-01-12T13:46:40.000Z")),
            ("updatedAt".into(), string("1970-01-12T13:46:40.000Z")),
        ]),
    });
    let core = wefton_service::intake_core::intake_core(
        fake.clone(),
        Arc::new(FakeAgents(false)),
        Arc::new(wefton_foundation::redact::held_value_registry()),
    );
    (fake, core)
}
