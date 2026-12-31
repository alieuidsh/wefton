use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use wefton_contracts::proto_envelope::{Envelope, EnvelopeInput};
use wefton_contracts::usage_records::UsageBinding;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent, sanitized_audit_event_value,
};
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::filesystem::FilesystemPort;
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort, StoredRecord,
    VersionedPatch,
};
use wefton_usage::budget::{
    BudgetConfig, BudgetLedger, BudgetLimits, TurnReservationRequest, budget_ledger, reserve_turn,
};

struct MemLock {
    state: Arc<(Mutex<bool>, Condvar)>,
}

impl Drop for MemLock {
    fn drop(&mut self) {
        let (locked, wake) = &*self.state;
        *locked.lock().unwrap() = false;
        wake.notify_one();
    }
}

impl AdvisoryLock for MemLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

pub(super) struct MemStore {
    pub(super) rows: Mutex<Vec<StoredRecord>>,
    pub(super) fail_list_at: Mutex<Option<usize>>,
    pub(super) list_calls: Mutex<usize>,
    pub(super) lock: Arc<(Mutex<bool>, Condvar)>,
    project_lock: Arc<(Mutex<bool>, Condvar)>,
}

impl MemStore {
    pub(super) fn new() -> Self {
        Self {
            rows: Mutex::new(Vec::new()),
            fail_list_at: Mutex::new(None),
            list_calls: Mutex::new(0),
            lock: Arc::new((Mutex::new(false), Condvar::new())),
            project_lock: Arc::new((Mutex::new(false), Condvar::new())),
        }
    }
}

impl StorePort for MemStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, _: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .find(|row| row.id == id)
            .cloned())
    }

    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        let mut calls = self.list_calls.lock().unwrap();
        *calls += 1;
        if *self.fail_list_at.lock().unwrap() == Some(*calls) {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "busy".into(),
                details: BTreeMap::new(),
            });
        }
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|r| (collection == "budget-attempt-map") == r.id.starts_with("attempt-"))
            .filter(|r| predicate(r))
            .cloned()
            .collect())
    }

    fn insert(
        &self,
        _: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        self.rows.lock().unwrap().push(stored.clone());
        Ok(DurableCommit { value: stored })
    }

    fn update(
        &self,
        _: &str,
        _: &str,
        _: Option<u64>,
        _: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(err_unsupported())
    }

    fn update_many(
        &self,
        _: &str,
        _: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(err_unsupported())
    }

    fn delete(
        &self,
        _: &str,
        _: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        Err(err_unsupported())
    }

    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Ok(Vec::new())
    }

    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(err_unsupported())
    }

    fn acquire_file_lock(
        &self,
        path: &std::path::Path,
        _: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        let selected = if path.starts_with("locks") {
            &self.project_lock
        } else {
            &self.lock
        };
        let (locked, wake) = &**selected;
        let mut held = locked.lock().unwrap();
        while *held {
            held = wake.wait(held).unwrap();
        }
        *held = true;
        Ok(Box::new(MemLock {
            state: Arc::clone(selected),
        }))
    }
}

pub(super) struct MemAudit {
    pub(super) rows: Mutex<Vec<AuditRecord>>,
}

impl MemAudit {
    fn new() -> Self {
        Self {
            rows: Mutex::new(Vec::new()),
        }
    }

    pub(super) fn records(&self) -> Vec<AuditRecord> {
        self.rows.lock().unwrap().clone()
    }
}

pub(super) fn audit_field_str(value: &JsonValue, key: &str) -> Option<String> {
    match value {
        JsonValue::Object(map) => map.get(key).and_then(|v| match v {
            JsonValue::String(s) => Some(s.clone()),
            _ => None,
        }),
        _ => None,
    }
}

impl AuditPort for MemAudit {
    fn append(
        &self,
        event: &SanitizedAuditEvent,
        _: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        let payload = sanitized_audit_event_value(event);
        let actor = audit_field_str(payload, "actor").unwrap_or_else(|| "actor".into());
        let action = audit_field_str(payload, "action").unwrap_or_else(|| "unknown".into());
        let data = match payload {
            JsonValue::Object(map) => map.get("data").cloned().unwrap_or(JsonValue::Null),
            _ => JsonValue::Null,
        };
        let record = AuditRecord {
            seq: self.rows.lock().unwrap().len() as u64 + 1,
            ts: SystemTime::UNIX_EPOCH,
            actor,
            action,
            scope: JsonValue::Null,
            correlation_id: JsonValue::Null,
            data,
            prev_hash: String::new(),
            hash: String::new(),
            raw: wefton_foundation::core_error::JsonValue::Null,
        };
        self.rows.lock().unwrap().push(record.clone());
        Ok(record)
    }

    fn verify(
        &self,
        _: &AuditVerifyOptions,
        _: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        Err(err_unsupported())
    }

    fn archive(
        &self,
        _: &AuditArchiveRequest,
        _: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        Err(err_unsupported())
    }

    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        Vec<wefton_state_ports::audit::AuditRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        let rows = self.rows.lock().unwrap();
        Ok(rows[rows.len().saturating_sub(_limit)..].to_vec())
    }

    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        Vec<wefton_state_ports::audit::AuditRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(err_unsupported())
    }
}

struct MemFs;

#[allow(dead_code)]
pub(super) fn fake_filesystem() -> Arc<dyn FilesystemPort> {
    Arc::new(MemFs)
}

impl FilesystemPort for MemFs {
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
    fn checked_path(
        &self,
        _: &std::path::Path,
        _: bool,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
        Err(err_unsupported())
    }

    fn acquire(
        &self,
        _: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> {
        Err(err_unsupported())
    }

    fn entry_stat(
        &self,
        _path: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, wefton_foundation::core_error::WeftonError>
    {
        Err(err_unsupported())
    }

    fn real_path(
        &self,
        _path: &std::path::Path,
    ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
        Err(err_unsupported())
    }

    fn readable_dir(
        &self,
        _path: &std::path::Path,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        Err(err_unsupported())
    }
}

struct MemCreds;

impl CredentialPort for MemCreds {
    fn save(
        &self,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
        _: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        Err(err_unsupported())
    }

    fn acquire(
        &self,
        _: &CredentialReference,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        Err(err_unsupported())
    }
}

struct MemState {
    projects: BTreeMap<String, Arc<MemStore>>,
    store: Arc<MemStore>,
    audit: Arc<MemAudit>,
}

impl StatePorts for MemState {
    fn store(&self) -> &dyn StorePort {
        self.store.as_ref()
    }

    fn audit(&self) -> &dyn AuditPort {
        self.audit.as_ref()
    }

    fn filesystem(&self) -> &dyn FilesystemPort {
        &MemFs
    }

    fn credentials(&self) -> &dyn CredentialPort {
        &MemCreds
    }
    fn project_store(&self, project: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(self.projects.get(project).unwrap_or(&self.store).as_ref())
    }
}

pub(super) struct MemAgents {
    pub(super) roster: Vec<UsageBinding>,
    pub(super) leader: Option<String>,
    pub(super) leader_fail_until: Mutex<u32>,
    pub(super) leader_failure: Mutex<Option<WeftonError>>,
    pub(super) roles: BTreeMap<String, String>,
    pub(super) capabilities: Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>,
}

#[path = "budget_agents.rs"]
mod budget_agents;

pub(super) struct MemMessages {
    pub(super) sends: Mutex<u32>,
    pub(super) fail_until: Mutex<u32>,
    pub(super) failure: Mutex<Option<WeftonError>>,
}

impl MemMessages {
    fn new() -> Self {
        Self {
            sends: Mutex::new(0),
            fail_until: Mutex::new(0),
            failure: Mutex::new(None),
        }
    }

    pub(super) fn send_count(&self) -> u32 {
        *self.sends.lock().unwrap()
    }
}

impl wefton_feature_ports::messages::MessageService for MemMessages {
    fn tasks(
        &self,
        _: &str,
    ) -> Result<Vec<wefton_feature_ports::messages::TaskSummary>, WeftonError> {
        Ok(Vec::new())
    }

    fn queued_tasks(
        &self,
        _: &str,
    ) -> Result<Vec<wefton_feature_ports::messages::TaskSummary>, WeftonError> {
        Ok(Vec::new())
    }

    fn eligibility(
        &self,
        _: &str,
        _: &[String],
        _: &str,
    ) -> Result<wefton_contracts::usage_records::EligibilitySnapshot, WeftonError> {
        Err(err_unsupported())
    }

    fn accept_notice(
        &self,
        _: &wefton_contracts::usage_outcome_records::UsageNoticeCandidate,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> {
        Err(err_unsupported())
    }

    fn receipt(
        &self,
        _: &wefton_contracts::usage_outcome_records::UsageNoticeKey,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> {
        Err(err_unsupported())
    }

    fn escalate_wake(
        &self,
        _: &wefton_contracts::usage_outcome_records::WakeEscalationIntent,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> {
        Err(err_unsupported())
    }

    fn settle(
        &self,
        _: &str,
    ) -> Result<wefton_feature_ports::messages::SettlementResult, WeftonError> {
        Err(err_unsupported())
    }

    fn send(&self, _: &EnvelopeInput) -> Result<Envelope, WeftonError> {
        let mut count = self.sends.lock().unwrap();
        *count += 1;
        let fail_until = *self.fail_until.lock().unwrap();
        if *count <= fail_until
            && let Some(err) = self.failure.lock().unwrap().clone()
        {
            return Err(err);
        }
        Ok(Envelope {
            schema_version: "1.0".into(),
            message_id: "message_test".into(),
            project_id: "p".into(),
            from: "system".into(),
            to: "leader".into(),
            message_type: wefton_contracts::proto_vocab::MessageType::Blocker,
            body: BTreeMap::new(),
            idempotency_key: "key".into(),
            task_id: None,
            thread_id: None,
            correlation_id: None,
            priority: wefton_contracts::proto_vocab::MessagePriority::Normal,
            response_required: false,
            context_policy: None,
        })
    }

    fn get_task(
        &self,
        _task_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(err_unsupported())
    }

    fn create_task(
        &self,
        _project_id: &str,
        _actor: &str,
        _description: &str,
        _acceptance_criteria: &[String],
        _dependencies: &[String],
        _assignee_agent_id: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(err_unsupported())
    }

    fn delegate_task(
        &self,
        _task_id: &str,
        _actor: &str,
        _agent_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(err_unsupported())
    }

    fn report_task(
        &self,
        _task_id: &str,
        _actor: &str,
        _artifacts: &[wefton_foundation::core_error::JsonValue],
        _checks: &[wefton_foundation::core_error::JsonValue],
        _summary: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(err_unsupported())
    }

    fn cancel_task(
        &self,
        _task_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(err_unsupported())
    }

    fn list_tasks(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(err_unsupported())
    }

    fn inbox(
        &self,
        _agent_id: &str,
        _cursor: u64,
        _limit: u32,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(err_unsupported())
    }

    fn queue(
        &self,
        _agent_id: &str,
        _actor: &str,
        _cursor: u64,
        _limit: u32,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(err_unsupported())
    }

    fn advance_delivery(
        &self,
        _message_id: &str,
        _actor: &str,
        _to: wefton_contracts::proto_vocab::DeliveryState,
        _outcome: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(err_unsupported())
    }

    fn withdraw_message(
        &self,
        _message_id: &str,
        _actor: &str,
        _reason: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(err_unsupported())
    }

    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(err_unsupported())
    }

    fn wait_for_events(
        &self,
        _request: &wefton_feature_ports::messages::WaitRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(err_unsupported())
    }
}

pub(super) fn err_unsupported() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "unsupported".into(),
        details: BTreeMap::new(),
    }
}

pub(super) fn fixture(
    agents: MemAgents,
) -> (BudgetLedger, Arc<MemStore>, Arc<MemMessages>, Arc<MemAudit>) {
    fixture_with_store(agents, Arc::new(MemStore::new()))
}

pub(super) fn fixture_with_store(
    agents: MemAgents,
    store: Arc<MemStore>,
) -> (BudgetLedger, Arc<MemStore>, Arc<MemMessages>, Arc<MemAudit>) {
    fixture_with_projects(agents, store, BTreeMap::new())
}

pub(super) fn fixture_with_projects(
    agents: MemAgents,
    store: Arc<MemStore>,
    projects: BTreeMap<String, Arc<MemStore>>,
) -> (BudgetLedger, Arc<MemStore>, Arc<MemMessages>, Arc<MemAudit>) {
    let audit = Arc::new(MemAudit::new());
    let messages = Arc::new(MemMessages::new());
    let state = Arc::new(MemState {
        projects,
        store: store.clone(),
        audit: audit.clone(),
    });
    let ledger = budget_ledger(state, Arc::new(agents), messages.clone());
    (ledger, store, messages, audit)
}

pub(super) fn agents(roster: Vec<UsageBinding>, leader: Option<String>) -> MemAgents {
    agents_with_capabilities(roster, leader, Vec::new())
}

pub(super) fn agents_with_capabilities(
    roster: Vec<UsageBinding>,
    leader: Option<String>,
    capabilities: Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>,
) -> MemAgents {
    MemAgents {
        roster,
        leader,
        leader_fail_until: Mutex::new(0),
        leader_failure: Mutex::new(None),
        roles: BTreeMap::new(),
        capabilities,
    }
}

pub(super) fn binding(runtime: &str) -> UsageBinding {
    UsageBinding {
        project_id: "p".into(),
        runtime_or_route_id: runtime.into(),
        opaque_source_binding: "binding".into(),
        pool_model_associations: Vec::new(),
        selected_at: UNIX_EPOCH,
        assigned_at: None,
        statuses: BTreeMap::new(),
        agent_id: Some("a".into()),
        current_turn: None,
        latest_admitted_turn_start: None,
        configured: true,
    }
}

pub(super) fn ms(n: u64) -> SystemTime {
    UNIX_EPOCH + std::time::Duration::from_millis(n)
}

pub(super) fn secondary_limits(max_turns: u64, window: Option<u64>) -> BudgetLimits {
    BudgetLimits {
        runtimes: BTreeMap::from([(
            "secondary".into(),
            BudgetConfig {
                max_turns,
                per_agent_max_turns: None,
                window_minutes: window,
            },
        )]),
        default: None,
        on_exceed: wefton_usage::budget::BudgetOnExceed::Hold,
    }
}

pub(super) fn reserve(
    ledger: &BudgetLedger,
    agent: &str,
    now: u64,
    limits: &BudgetLimits,
) -> wefton_usage::budget::TurnReservation {
    reserve_turn(
        ledger,
        &TurnReservationRequest {
            project_id: "p".into(),
            runtime_plugin_id: "example.secondary".into(),
            agent_id: agent.into(),
            message_id: "m".into(),
            attempt: 1,
            now: ms(now),
        },
        limits,
    )
    .expect("reserve")
}

#[allow(dead_code)]
pub(super) fn binding_state() -> Arc<dyn StatePorts> {
    Arc::new(MemState {
        projects: BTreeMap::new(),
        store: Arc::new(MemStore::new()),
        audit: Arc::new(MemAudit::new()),
    })
}
