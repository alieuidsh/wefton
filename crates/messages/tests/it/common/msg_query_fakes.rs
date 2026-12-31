#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::Arc;

use wefton_contracts::usage_records::{
    TokenCompleteness, TokenContribution, TokenCounters, TokenCursor, TokenSnapshot,
};
use wefton_feature_ports::agents::AgentService;
use wefton_feature_ports::usage_reading::TokenSource;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_messages::msg_query::{MessageQuery, message_query};
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent,
};
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, FilesystemBoundary, FilesystemPort, PinnedEntry,
};
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort, StoredRecord,
    VersionedPatch,
};

pub(crate) const UNAVAILABLE: &str = "fake: unavailable";

pub(crate) fn unavailable() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: UNAVAILABLE.to_string(),
        details: BTreeMap::new(),
    }
}

pub(crate) fn field_str(key: &str, value: &str) -> (String, JsonValue) {
    (key.to_string(), JsonValue::String(value.to_string()))
}

pub(crate) fn field_u64(key: &str, value: u64) -> (String, JsonValue) {
    (
        key.to_string(),
        JsonValue::Number(JsonNumber::Unsigned(value)),
    )
}

pub(crate) fn message_row(
    id: &str,
    seq: u64,
    from: &str,
    to: &str,
    message_type: &str,
    delivery: &str,
    body: BTreeMap<String, JsonValue>,
) -> StoredRecord {
    let mut fields = BTreeMap::from([
        field_str("project_id", "project_test"),
        field_str("from", from),
        field_str("to", to),
        field_str("type", message_type),
        field_str("delivery_state", delivery),
        field_u64("seq", seq),
        field_str("idempotency_key", "key-fixed"),
        field_str("queued_at", "1970-01-01T00:00:00.000Z"),
    ]);
    fields.insert("body".to_string(), JsonValue::Object(body));
    StoredRecord {
        id: id.to_string(),
        version: 1,
        fields,
    }
}

pub(crate) struct FakeStore {
    records: std::sync::Mutex<BTreeMap<(String, String), StoredRecord>>,
    pub(crate) writes: WriteCounter,
    fail: std::sync::Mutex<Option<(String, String, usize)>>,
    writable: bool,
}

pub(crate) struct WriteCounter(std::sync::atomic::AtomicU64);

impl WriteCounter {
    pub(crate) fn get(&self) -> u64 {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(crate) fn set(&self, value: u64) {
        self.0.store(value, std::sync::atomic::Ordering::SeqCst);
    }
}

impl FakeStore {
    pub(crate) fn new() -> Self {
        Self {
            records: std::sync::Mutex::new(BTreeMap::new()),
            writes: WriteCounter(std::sync::atomic::AtomicU64::new(0)),
            fail: std::sync::Mutex::new(None),
            writable: false,
        }
    }

    pub(crate) fn writable() -> Self {
        Self {
            writable: true,
            ..Self::new()
        }
    }

    pub(crate) fn insert(&self, collection: &str, row: StoredRecord) {
        self.records
            .lock()
            .expect("fake store lock")
            .insert((collection.to_owned(), row.id.clone()), row);
    }

    pub(crate) fn fail_read(&self, operation: &str, key: &str, nth: usize) {
        *self.fail.lock().expect("fake lock") = Some((operation.to_string(), key.to_string(), nth));
    }

    fn check_failure(&self, operation: &str, key: &str) -> Result<(), WeftonError> {
        let mut fail = self.fail.lock().expect("fake lock");
        if let Some((op, target, remaining)) = fail.as_mut()
            && op == operation
            && target == key
        {
            *remaining -= 1;
            if *remaining == 0 {
                return Err(unavailable());
            }
        }
        Ok(())
    }

    pub(crate) fn write_count(&self) -> u64 {
        self.writes.get()
    }
}

#[path = "fake_batch.rs"]
mod batch;

fn fake_error(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: BTreeMap::new(),
    }
}

impl StorePort for FakeStore {
    fn commit_batch(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.writes.set(self.writes.get() + 1);
        if !self.writable {
            return Err(unavailable());
        }
        batch::apply(self, changes)?;
        Ok(DurableCommit { value: () })
    }

    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        self.check_failure("get", &format!("{collection}:{id}"))?;
        let records = self.records.lock().expect("fake store lock");
        Ok(records
            .get(&(collection.to_owned(), id.to_owned()))
            .cloned())
    }

    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        self.check_failure("list", collection)?;
        let records = self.records.lock().expect("fake store lock");
        Ok(records
            .iter()
            .filter(|((name, _), row)| name == collection && predicate(row))
            .map(|(_, row)| row.clone())
            .collect())
    }

    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.writes.set(self.writes.get() + 1);
        if !self.writable {
            return Err(unavailable());
        }
        let row = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        FakeStore::insert(self, collection, row.clone());
        Ok(DurableCommit { value: row })
    }

    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.writes.set(self.writes.get() + 1);
        Err(unavailable())
    }

    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        self.writes.set(self.writes.get() + 1);
        Err(unavailable())
    }

    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        self.writes.set(self.writes.get() + 1);
        Err(unavailable())
    }

    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(unavailable())
    }

    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(unavailable())
    }

    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        if self.writable {
            Ok(Box::new(FakeLock))
        } else {
            Err(unavailable())
        }
    }
}

pub(crate) struct FakeLock;

impl AdvisoryLock for FakeLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

pub(crate) struct FakeAudit;

impl AuditPort for FakeAudit {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(unavailable())
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(unavailable())
    }
    fn append(
        &self,
        _event: &SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        Ok(AuditRecord {
            seq: 1,
            ts: std::time::UNIX_EPOCH,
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
        _options: &AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        Err(unavailable())
    }

    fn archive(
        &self,
        _request: &AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        Err(unavailable())
    }
}

pub(crate) struct FakeFs;

impl FilesystemPort for FakeFs {
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::DisposableCopy,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "allocate_disposable_copy is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn entry_stat(
        &self,
        _path: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        Err(unavailable())
    }
    fn real_path(&self, _path: &std::path::Path) -> Result<std::path::PathBuf, WeftonError> {
        Err(unavailable())
    }

    fn readable_dir(&self, _path: &std::path::Path) -> Result<bool, WeftonError> {
        Err(unavailable())
    }

    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Err(unavailable())
    }

    fn acquire(
        &self,
        _request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        Err(unavailable())
    }
}

pub(crate) struct FakeCreds;

impl CredentialPort for FakeCreds {
    fn save(
        &self,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
        _value: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        Err(unavailable())
    }

    fn acquire(
        &self,
        _reference: &CredentialReference,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        Err(unavailable())
    }
}

pub(crate) struct FakeState {
    store: Arc<FakeStore>,
}

impl StatePorts for FakeState {
    fn store(&self) -> &dyn StorePort {
        self.store.as_ref()
    }
    fn audit(&self) -> &dyn AuditPort {
        &FakeAudit
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        &FakeFs
    }
    fn credentials(&self) -> &dyn CredentialPort {
        &FakeCreds
    }
    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
        Err(unavailable())
    }
}

pub(crate) struct FakeAgents;

impl AgentService for FakeAgents {
    fn get_agent(&self, _agent_id: &str) -> Result<JsonValue, WeftonError> {
        Err(unavailable())
    }

    fn resolve_agent_id(
        &self,
        _reference: &str,
        _project_id: Option<&str>,
    ) -> Result<String, WeftonError> {
        Err(unavailable())
    }

    fn list_agent_rows(
        &self,
        _project_id: &str,
        _status: Option<&str>,
        _role: Option<&str>,
        _all: bool,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        Err(unavailable())
    }

    fn spawn_agent(
        &self,
        _request: &wefton_feature_ports::agents::SpawnRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(unavailable())
    }

    fn retire_agent(
        &self,
        _request: &wefton_feature_ports::agents::RetireRequest,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        Err(unavailable())
    }

    fn get_agent_refs(&self, _agent_id: &str) -> Result<Vec<JsonValue>, WeftonError> {
        Err(unavailable())
    }

    fn inspect_agent(&self, _agent_id: &str, _limit: u32) -> Result<JsonValue, WeftonError> {
        Err(unavailable())
    }

    fn leader_status(&self, _project_id: &str) -> Result<JsonValue, WeftonError> {
        Err(unavailable())
    }

    fn transfer_leadership(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<JsonValue, WeftonError> {
        Err(unavailable())
    }

    fn insights_for(
        &self,
        _project_id: &str,
        _actor: &str,
        _since: Option<&str>,
        _group_by: &[String],
        _min_sample: u64,
    ) -> Result<JsonValue, WeftonError> {
        Err(unavailable())
    }

    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(unavailable())
    }

    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(unavailable())
    }

    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(unavailable())
    }

    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: std::time::Duration,
    ) -> Result<JsonValue, WeftonError> {
        Err(unavailable())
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
        Err(unavailable())
    }

    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<JsonValue, WeftonError> {
        Err(unavailable())
    }

    fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError> {
        Err(unavailable())
    }

    fn active_worktree_count(&self, _project_id: &str) -> Result<usize, WeftonError> {
        Err(unavailable())
    }

    fn roster(
        &self,
        project_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::UsageBinding>, WeftonError> {
        Ok(["sender", "recipient"]
            .into_iter()
            .map(|id| wefton_contracts::usage_records::UsageBinding {
                project_id: project_id.to_string(),
                runtime_or_route_id: "runtime".to_string(),
                opaque_source_binding: "binding".to_string(),
                pool_model_associations: Vec::new(),
                selected_at: std::time::UNIX_EPOCH,
                assigned_at: None,
                statuses: BTreeMap::new(),
                agent_id: Some(id.to_string()),
                current_turn: None,
                latest_admitted_turn_start: None,
                configured: true,
            })
            .collect())
    }
    fn current_leader(&self, _project_id: &str) -> Result<Option<String>, WeftonError> {
        Ok(None)
    }
    fn admitted_work(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AdmittedWorkSummary>, WeftonError> {
        Ok(Vec::new())
    }
    fn bindings(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::UsageBinding>, WeftonError> {
        Ok(Vec::new())
    }
    fn capabilities(
        &self,
        _runtime_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, WeftonError> {
        Ok(Vec::new())
    }
    fn wait_agent_lock(
        &self,
        _request: &wefton_feature_ports::agents::AgentLockRequest,
        _wait: std::time::Duration,
    ) -> Result<Box<dyn wefton_feature_ports::agents::AgentLockHandle>, WeftonError> {
        Err(unavailable())
    }
}

pub(crate) struct FakeTokens {
    snapshot: TokenSnapshot,
}

impl FakeTokens {
    pub(crate) fn new(snapshot: TokenSnapshot) -> Self {
        Self { snapshot }
    }
}

impl TokenSource for FakeTokens {
    fn snapshot(&self, _project_id: &str) -> Result<TokenSnapshot, WeftonError> {
        Ok(self.snapshot.clone())
    }
}

pub(crate) fn cursor() -> TokenCursor {
    TokenCursor {
        source_identity: "main".to_string(),
        sequence: 1,
    }
}

pub(crate) fn contribution(
    agent_id: &str,
    task_id: &str,
    model: Option<&str>,
    counters: TokenCounters,
) -> TokenContribution {
    TokenContribution {
        project_id: "project_test".to_string(),
        contribution_id: "contrib-fixed".to_string(),
        turn_id: "turn-fixed".to_string(),
        cursor: cursor(),
        runtime_id: "runtime-a".to_string(),
        agent_id: agent_id.to_string(),
        task_id: Some(task_id.to_string()),
        model_id: model.map(str::to_string),
        event_at: std::time::UNIX_EPOCH,
        committed_at: std::time::UNIX_EPOCH,
        counters,
        reported_total: None,
        completeness: TokenCompleteness {
            total_unknown: false,
            components_complete: true,
            coverage_reasons: Vec::new(),
            other_reasons: Vec::new(),
            cache_schema: None,
        },
    }
}

pub(crate) fn fixture(store: Arc<FakeStore>, tokens: TokenSnapshot) -> MessageQuery {
    message_query(
        Arc::new(FakeState { store }),
        Arc::new(FakeAgents),
        Arc::new(FakeTokens::new(tokens)),
    )
}

pub(crate) fn agent(
    store: &FakeStore,
    id: &str,
    project: &str,
    name: Option<&str>,
    permissions: &[&str],
) {
    let mut fields = BTreeMap::from([field_str("projectId", project)]);
    if let Some(n) = name {
        fields.insert("name".to_string(), JsonValue::String(n.to_string()));
    }
    if !permissions.is_empty() {
        fields.insert(
            "permissions".to_string(),
            JsonValue::Array(
                permissions
                    .iter()
                    .map(|item| JsonValue::String((*item).to_string()))
                    .collect(),
            ),
        );
    }
    store.insert(
        "agents",
        StoredRecord {
            id: id.to_string(),
            version: 1,
            fields,
        },
    );
}

fn iso_secs(secs: u64) -> String {
    assert!(
        secs < 86_400,
        "iso_secs requires secs < 86_400, got {}",
        secs
    );
    format!(
        "1970-01-01T{:02}:{:02}:{:02}.000Z",
        secs / 3600 % 24,
        secs / 60 % 60,
        secs % 60
    )
}

pub(crate) fn task_row(id: &str, created: u64, description: &str) -> StoredRecord {
    StoredRecord {
        id: id.to_string(),
        version: 1,
        fields: BTreeMap::from([
            field_str("projectId", "project_test"),
            field_str("creator", "human:tester"),
            field_str("description", description),
            field_str("state", "ASSIGNED"),
            field_str("createdAt", &iso_secs(created)),
            field_str("updatedAt", &iso_secs(created)),
            field_u64("attempt", 1),
            field_u64("maxAttempt", 3),
            field_u64("reportRevision", 1),
        ]),
    }
}

pub(crate) struct FakeClock;

impl wefton_execution_ports::clock::ClockPort for FakeClock {
    fn now(&self) -> std::time::SystemTime {
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(42)
    }
    fn sleep(&self, _ms: u64) {}
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(unavailable())
    }
}

pub(crate) fn integration_state(store: Arc<FakeStore>) -> Arc<dyn StatePorts> {
    Arc::new(FakeState { store })
}
