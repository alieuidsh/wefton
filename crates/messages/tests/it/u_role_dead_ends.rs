#[allow(dead_code)]
#[path = "dispatch_support/fixture.rs"]
mod fixture;
use fixture::{
    FakeAgentLock, FakeCreds, FakeLock, HUMAN, LEAD, LEAD_ID, PROJECT, fake_error, report_req, req,
};

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wefton_contracts::usage_records::UsageBinding;
use wefton_feature_ports::agents::{AgentLockHandle, AgentLockRequest, AgentService};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_messages::task_lifecycle::TaskCreateRequest;
use wefton_messages::task_lifecycle::TaskLifecycle;
use wefton_messages::task_lifecycle::TaskRecord;
use wefton_messages::task_lifecycle::create_task;
use wefton_messages::task_lifecycle::task_lifecycle;
use wefton_state_ports::store::StatePorts;

#[derive(Default)]
struct FakeStore {
    records: Mutex<BTreeMap<(String, String), wefton_state_ports::store::StoredRecord>>,
    lock_active: Arc<std::sync::atomic::AtomicBool>,
}

impl wefton_state_ports::store::StorePort for FakeStore {
    fn commit_audited(
        &self,
        _changes: &[wefton_state_ports::store::AuditedChange],
        _obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<()>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error(
            ErrorCode::Unsupported,
            "audited commit not implemented",
        ))
    }
    fn commit_batch(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
    ) -> Result<wefton_state_ports::store::DurableCommit<()>, WeftonError> {
        let mut records = self.records.lock().unwrap();
        for change in changes {
            let wefton_state_ports::store::AuditedChange::Replace { collection, record } = change
            else {
                return Err(fake_error(
                    ErrorCode::Unsupported,
                    "unexpected batch change",
                ));
            };
            let key = (collection.clone(), record.id.clone());
            if records.get(&key).map(|r| r.version) != Some(record.version) {
                return Err(fake_error(ErrorCode::Conflict, "version conflict"));
            }
            let mut next = record.clone();
            next.version += 1;
            records.insert(key, next);
        }
        Ok(wefton_state_ports::store::DurableCommit { value: () })
    }
    fn commit_audited_at_head(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
        obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<wefton_state_ports::store::DurableCommit<()>, WeftonError> {
        let mut records = self.records.lock().unwrap();
        if let [wefton_state_ports::store::AuditedChange::Replace { collection, record }] = changes
        {
            let key = (collection.clone(), record.id.clone());
            if records.get(&key).map(|r| r.version) != Some(record.version) {
                return Err(fake_error(ErrorCode::Conflict, "version conflict"));
            }
            let mut next = record.clone();
            next.version += 1;
            records.insert(key, next);
            let _ = obligations;
            Ok(wefton_state_ports::store::DurableCommit { value: () })
        } else {
            Err(fake_error(ErrorCode::InvalidInput, "invalid fake batch"))
        }
    }
    fn get(
        &self,
        collection: &str,
        id: &str,
    ) -> Result<Option<wefton_state_ports::store::StoredRecord>, WeftonError> {
        Ok(self
            .records
            .lock()
            .unwrap()
            .get(&(collection.to_string(), id.to_string()))
            .cloned())
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
    ) -> Result<Vec<wefton_state_ports::store::StoredRecord>, WeftonError> {
        let locked = self.records.lock().unwrap();
        let mut out = Vec::new();
        for ((name, _), record) in locked.iter() {
            if name == collection && predicate(record) {
                out.push(record.clone());
            }
        }
        out.sort_by(|left, right| left.id.cmp(&right.id));
        Ok(out)
    }
    fn insert(
        &self,
        collection: &str,
        record: &wefton_state_ports::store::InsertRecord,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        WeftonError,
    > {
        let mut locked = self.records.lock().unwrap();
        let key = (collection.to_string(), record.id.clone());
        if locked.contains_key(&key) {
            return Err(fake_error(ErrorCode::Conflict, "record already exists"));
        }
        let stored = wefton_state_ports::store::StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        locked.insert(key, stored.clone());
        Ok(wefton_state_ports::store::DurableCommit { value: stored })
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(
            &mut wefton_state_ports::store::StoredRecord,
        ) -> Result<
            Option<wefton_state_ports::store::StoredRecord>,
            WeftonError,
        >,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        WeftonError,
    > {
        let mut locked = self.records.lock().unwrap();
        let key = (collection.to_string(), id.to_string());
        let current = match locked.get(&key) {
            Some(record) => record.clone(),
            None => return Err(fake_error(ErrorCode::NotFound, "record not found")),
        };
        if let Some(version) = expected_version
            && version != current.version
        {
            return Err(fake_error(ErrorCode::Conflict, "version conflict"));
        }
        let mut working = current.clone();
        match mutator(&mut working)? {
            Some(next) => {
                let mut committed = next;
                committed.id.clone_from(&current.id);
                committed.version = current.version + 1;
                locked.insert(key, committed.clone());
                Ok(wefton_state_ports::store::DurableCommit { value: committed })
            }
            None => Ok(wefton_state_ports::store::DurableCommit { value: current }),
        }
    }
    fn update_many(
        &self,
        collection: &str,
        patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<Vec<wefton_state_ports::store::StoredRecord>>,
        WeftonError,
    > {
        let mut locked = self.records.lock().unwrap();
        let mut out = Vec::with_capacity(patches.len());
        for patch in patches {
            let key = (collection.to_string(), patch.id.clone());
            let mut next = match locked.get(&key) {
                Some(record) => record.clone(),
                None => return Err(fake_error(ErrorCode::NotFound, "record not found")),
            };
            if patch.version != next.version {
                return Err(fake_error(ErrorCode::Conflict, "version conflict"));
            }
            for (field, value) in &patch.patch {
                next.fields.insert(field.clone(), value.clone());
            }
            next.version += 1;
            locked.insert(key, next.clone());
            out.push(next);
        }
        Ok(wefton_state_ports::store::DurableCommit { value: out })
    }
    fn delete(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
    ) -> Result<wefton_state_ports::store::DurableCommit<bool>, WeftonError> {
        let mut records = self.records.lock().unwrap();
        if let Some(version) = expected_version
            && records
                .get(&(collection.to_string(), id.to_string()))
                .is_some_and(|record| record.version != version)
        {
            return Err(fake_error(ErrorCode::Conflict, "version conflict"));
        }
        Ok(wefton_state_ports::store::DurableCommit {
            value: records
                .remove(&(collection.to_string(), id.to_string()))
                .is_some(),
        })
    }
    fn prune(
        &self,
        collection: &str,
        predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        let mut locked = self.records.lock().unwrap();
        let mut ids = Vec::new();
        for ((name, id), record) in locked.iter() {
            if name == collection && predicate(record) {
                ids.push(id.clone());
            }
        }
        if !dry_run {
            for id in &ids {
                locked.remove(&(collection.to_string(), id.clone()));
            }
        }
        Ok(ids)
    }
    fn archive_and_prune(
        &self,
        collection: &str,
        archive_collection: &str,
        predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        summarize: &mut dyn FnMut(
            &wefton_state_ports::store::StoredRecord,
        )
            -> Result<wefton_state_ports::store::InsertRecord, WeftonError>,
    ) -> Result<wefton_state_ports::store::DurableCommit<Vec<String>>, WeftonError> {
        let ids = self.prune(collection, predicate, true)?;
        for id in &ids {
            let record = self
                .get(collection, id)?
                .ok_or_else(|| fake_error(ErrorCode::NotFound, "record not found"))?;
            let archived = summarize(&record)?;
            self.insert(archive_collection, &archived)?;
            self.delete(collection, id, None)?;
        }
        Ok(wefton_state_ports::store::DurableCommit { value: ids })
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        self.lock_active
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let lock: Box<dyn wefton_state_ports::store::AdvisoryLock> = Box::new(FakeLock {
            active: self.lock_active.clone(),
        });
        Ok(lock)
    }
}

#[derive(Default)]
struct FakeAudit;

impl wefton_state_ports::audit::AuditPort for FakeAudit {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        Ok(Vec::new())
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        Ok(Vec::new())
    }
    fn append(
        &self,
        _event: &wefton_state_ports::audit::SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditRecord, WeftonError> {
        Ok(wefton_state_ports::audit::AuditRecord {
            seq: 0,
            ts: std::time::SystemTime::UNIX_EPOCH,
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
        _options: &wefton_state_ports::audit::AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> {
        Ok(wefton_state_ports::audit::AuditVerification {
            ok: true,
            count: 0,
            broken_at: None,
            file: None,
            seq: None,
            reason: None,
        })
    }
    fn archive(
        &self,
        _request: &wefton_state_ports::audit::AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> {
        Ok(wefton_state_ports::audit::AuditArchiveResult { moved: Vec::new() })
    }
}

#[derive(Default)]
struct FakeFs;

impl wefton_state_ports::filesystem::FilesystemPort for FakeFs {
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::DisposableCopy,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake filesystem unavailable",
        ))
    }
    fn entry_stat(
        &self,
        _path: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake filesystem unavailable",
        ))
    }
    fn real_path(&self, _path: &std::path::Path) -> Result<std::path::PathBuf, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake filesystem unavailable",
        ))
    }
    fn readable_dir(&self, _path: &std::path::Path) -> Result<bool, WeftonError> {
        Ok(false)
    }
    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake filesystem unavailable",
        ))
    }
    fn acquire(
        &self,
        _request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake filesystem unavailable",
        ))
    }
}

#[derive(Default)]
struct FakeState {
    store: FakeStore,
    audit: FakeAudit,
    filesystem: FakeFs,
    credentials: FakeCreds,
}

impl wefton_state_ports::store::StatePorts for FakeState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        &self.filesystem
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        &self.credentials
    }
    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
        Ok(&self.store)
    }
}

#[derive(Default)]
struct FakeAgents {
    leaders: Mutex<BTreeMap<String, String>>,
    members: Mutex<BTreeMap<String, Vec<String>>>,
}

impl FakeAgents {
    fn set_leader(&self, project: &str, agent: &str) {
        self.leaders
            .lock()
            .unwrap()
            .insert(project.to_string(), agent.to_string());
    }
    fn add_member(&self, project: &str, agent: &str) {
        self.members
            .lock()
            .unwrap()
            .entry(project.to_string())
            .or_default()
            .push(agent.to_string());
    }
    fn binding(project: &str, agent: &str) -> UsageBinding {
        UsageBinding {
            project_id: project.to_string(),
            runtime_or_route_id: agent.to_string(),
            opaque_source_binding: "fake-binding".to_string(),
            pool_model_associations: Vec::new(),
            selected_at: std::time::SystemTime::UNIX_EPOCH,
            assigned_at: None,
            statuses: BTreeMap::new(),
            agent_id: Some(agent.to_string()),
            current_turn: None,
            latest_admitted_turn_start: None,
            configured: true,
        }
    }
}

#[rustfmt::skip]
impl AgentService for FakeAgents {
    fn roster(&self, project_id: &str) -> Result<Vec<UsageBinding>, WeftonError> {
        let members = self.members.lock().unwrap();
        let ids = members.get(project_id).cloned().unwrap_or_default();
        Ok(ids.iter().map(|agent| Self::binding(project_id, agent)).collect())
    }
    fn current_leader(&self, project_id: &str) -> Result<Option<String>, WeftonError> {
        Ok(self.leaders.lock().unwrap().get(project_id).cloned())
    }
    fn admitted_work(&self, _project_id: &str) -> Result<Vec<wefton_feature_ports::agents::AdmittedWorkSummary>, WeftonError> {
        Ok(Vec::new())
    }
    fn bindings(&self, _project_id: &str) -> Result<Vec<UsageBinding>, WeftonError> {
        Ok(Vec::new())
    }
    fn capabilities(&self, _runtime_id: &str) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, WeftonError> {
        Ok(Vec::new())
    }
    fn wait_agent_lock(&self, _request: &AgentLockRequest, _wait: std::time::Duration) -> Result<Box<dyn AgentLockHandle>, WeftonError> {
        let lock: Box<dyn AgentLockHandle> = Box::new(FakeAgentLock);
        Ok(lock)
    }
    fn get_agent(&self, id: &str) -> Result<JsonValue, WeftonError> {
        let (project, role) = match id {
            "d1" => (PROJECT, "dispatcher"),
            "lead-1" => (PROJECT, "leader"),
            "worker-1" | "worker-2" | "worker-3" => (PROJECT, "worker"),
            "r1" => (PROJECT, "reviewer"),
            _ => return Err(fake_error(ErrorCode::NotFound, "unknown")),
        };
        Ok(JsonValue::Object(BTreeMap::from([
            ("projectId".into(), JsonValue::String(project.into())),
            ("role".into(), JsonValue::String(role.into())),
            ("status".into(), JsonValue::String("IDLE".into())),
        ])))
    }
    fn resolve_agent_id(&self, reference: &str, _project_id: Option<&str>) -> Result<String, WeftonError> {
        self.get_agent(reference)?;
        Ok(reference.to_string())
    }
    fn list_agent_rows(&self, _project_id: &str, _status: Option<&str>, _role: Option<&str>, _all: bool) -> Result<Vec<JsonValue>, WeftonError> {
        Err(fake_error(ErrorCode::Unsupported, "fake agent operation unavailable"))
    }
    fn spawn_agent(&self, _request: &wefton_feature_ports::agents::SpawnRequest) -> Result<JsonValue, WeftonError> {
        Err(fake_error(ErrorCode::Unsupported, "fake agent operation unavailable"))
    }
    fn retire_agent(&self, _request: &wefton_feature_ports::agents::RetireRequest) -> Result<Vec<JsonValue>, WeftonError> {
        Err(fake_error(ErrorCode::Unsupported, "fake agent operation unavailable"))
    }
    fn get_agent_refs(&self, _agent_id: &str) -> Result<Vec<JsonValue>, WeftonError> {
        Err(fake_error(ErrorCode::Unsupported, "fake agent operation unavailable"))
    }
    fn inspect_agent(&self, _agent_id: &str, _limit: u32) -> Result<JsonValue, WeftonError> {
        Err(fake_error(ErrorCode::Unsupported, "fake agent operation unavailable"))
    }
    fn leader_status(&self, _project_id: &str) -> Result<JsonValue, WeftonError> {
        Err(fake_error(ErrorCode::Unsupported, "fake agent operation unavailable"))
    }
    fn transfer_leadership(&self, _project_id: &str, _actor: &str, _target_agent_id: &str, _expected_epoch: u64) -> Result<JsonValue, WeftonError> {
        Err(fake_error(ErrorCode::Unsupported, "fake agent operation unavailable"))
    }
    fn insights_for(&self, _project_id: &str, _actor: &str, _since: Option<&str>, _group_by: &[String], _min_sample: u64) -> Result<JsonValue, WeftonError> {
        Err(fake_error(ErrorCode::Unsupported, "fake agent operation unavailable"))
    }
    fn say_agent(&self, _request: &wefton_feature_ports::messages::SayRequest) -> Result<JsonValue, WeftonError> {
        Err(fake_error(ErrorCode::Unsupported, "fake agent operation unavailable"))
    }
    fn ask_agent(&self, _request: &wefton_feature_ports::sessions::AskRequest) -> Result<JsonValue, WeftonError> {
        Err(fake_error(ErrorCode::Unsupported, "fake agent operation unavailable"))
    }
    fn begin_ask(&self, _request: &wefton_feature_ports::sessions::AskRequest) -> Result<JsonValue, WeftonError> {
        Err(fake_error(ErrorCode::Unsupported, "fake agent operation unavailable"))
    }
    fn wait_run(&self, _run_id: &str, _timeout: std::time::Duration) -> Result<JsonValue, WeftonError> {
        Err(fake_error(ErrorCode::Unsupported, "fake agent operation unavailable"))
    }
    fn agent_runs(&self, _agent: Option<&str>, _project_id: Option<&str>, _finalize: Option<&str>, _actor: Option<&str>, _force: bool, _reason: Option<&str>) -> Result<Vec<JsonValue>, WeftonError> {
        Err(fake_error(ErrorCode::Unsupported, "fake agent operation unavailable"))
    }
    fn request_status(&self, _project_id: &str, _request_message_id: &str) -> Result<JsonValue, WeftonError> {
        Err(fake_error(ErrorCode::Unsupported, "fake agent operation unavailable"))
    }
    fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError> {
        Err(fake_error(ErrorCode::Unsupported, "fake agent operation unavailable"))
    }
    fn active_worktree_count(&self, _project_id: &str) -> Result<usize, WeftonError> {
        Err(fake_error(ErrorCode::Unsupported, "fake agent operation unavailable"))
    }
}

struct FakeClock {
    millis: std::sync::atomic::AtomicU64,
}

impl Default for FakeClock {
    fn default() -> Self {
        Self {
            millis: std::sync::atomic::AtomicU64::new(1_760_000_000_000),
        }
    }
}

impl wefton_execution_ports::clock::ClockPort for FakeClock {
    fn now(&self) -> std::time::SystemTime {
        std::time::UNIX_EPOCH
            .checked_add(std::time::Duration::from_millis(
                self.millis.load(std::sync::atomic::Ordering::SeqCst),
            ))
            .unwrap()
    }
    fn sleep(&self, _ms: u64) {}
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake clock reconciliation unavailable",
        ))
    }
}

struct Fx {
    state: Arc<FakeState>,
    _agents: Arc<FakeAgents>,
    tasks: TaskLifecycle,
    _clock: Arc<FakeClock>,
    _review_graph: wefton_feature_ports::compose::ServiceGraph,
}

fn fx() -> Fx {
    let state = Arc::new(FakeState::default());
    let agents = Arc::new(FakeAgents::default());
    agents.set_leader(PROJECT, LEAD_ID);
    for member in ["lead-1", "worker-1", "worker-2", "worker-3", "d1", "r1"] {
        agents.add_member(PROJECT, member);
    }
    let clock = Arc::new(FakeClock::default());
    let graph = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let tasks = task_lifecycle(
        state.clone(),
        agents.clone(),
        Arc::new(wefton_feature_ports::compose::service_handles(&graph)),
        clock.clone(),
    );
    Fx {
        state,
        _agents: agents.clone(),
        tasks,
        _clock: clock,
        _review_graph: graph,
    }
}

fn must_create(fx: &Fx, request: &TaskCreateRequest) -> TaskRecord {
    create_task(&fx.tasks, request).unwrap()
}

fn raw_set(fx: &Fx, id: &str, key: &str, value: JsonValue) {
    fx.state
        .store()
        .update("tasks", id, None, &mut |record| {
            record.fields.insert(key.to_string(), value.clone());
            Ok(Some(record.clone()))
        })
        .unwrap();
}

fn stored_field(fx: &Fx, id: &str, key: &str) -> JsonValue {
    fx.state
        .store()
        .get("tasks", id)
        .unwrap()
        .unwrap()
        .fields
        .get(key)
        .cloned()
        .unwrap()
}

fn stored_has_field(fx: &Fx, id: &str, key: &str) -> bool {
    fx.state
        .store()
        .get("tasks", id)
        .unwrap()
        .unwrap()
        .fields
        .contains_key(key)
}

fn entry(producer: &str, text: &str, source: &str, state: &str) -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        (
            "producerAgentId".to_string(),
            JsonValue::String(producer.to_string()),
        ),
        ("source".to_string(), JsonValue::String(source.to_string())),
        ("state".to_string(), JsonValue::String(state.to_string())),
        ("text".to_string(), JsonValue::String(text.to_string())),
    ]))
}

use wefton_messages::task_lifecycle::{
    DispatchPlan, delegate_task, dispatch_task, report_task, return_task,
};

#[test]
fn dead_ends_move_appends_entries_and_from() {
    let f = fx();
    let mut request = req(HUMAN);
    request.assignee_agent_id = Some("worker-1".into());
    let task = must_create(&f, &request);
    raw_set(
        &f,
        &task.id,
        "lastReworkFindings",
        JsonValue::String("gate red\nneeds rerun".into()),
    );
    report_task(
        &f.tasks,
        &task.id,
        &report_req(
            "agent:worker-1",
            "PARTIAL BLOCKED: stuck\n**Not done:** wire gate\nBlockers - quota reset",
        ),
    )
    .unwrap();
    let moved = delegate_task(&f.tasks, &task.id, LEAD, "worker-2", None).unwrap();
    assert_eq!(moved.assignee.as_deref(), Some("worker-2"));
    assert_eq!(
        stored_field(&f, &task.id, "deadEnds"),
        JsonValue::Array(vec![
            entry(
                "worker-1",
                "gate red",
                &format!("review:{0}:0", task.id),
                "reviewed"
            ),
            entry(
                "worker-1",
                "needs rerun",
                &format!("review:{0}:0", task.id),
                "reviewed"
            ),
            entry(
                "worker-1",
                "**Not done:** wire gate",
                &format!("report:{0}", task.id),
                "unverified"
            ),
            entry(
                "worker-1",
                "Blockers - quota reset",
                &format!("report:{0}", task.id),
                "unverified"
            ),
        ])
    );
    assert_eq!(
        stored_field(&f, &task.id, "deadEndsFrom"),
        JsonValue::String("worker-1".into())
    );
    assert_eq!(
        stored_field(&f, &task.id, "lastReworkFindings"),
        JsonValue::Null
    );
}

#[test]
fn dead_ends_first_dispatch_writes_nothing() {
    let f = fx();
    let mut request = req(HUMAN);
    request.assignee_agent_id = Some("d1".into());
    let task = must_create(&f, &request);
    let dispatched = dispatch_task(
        &f.tasks,
        &task.id,
        "agent:d1",
        DispatchPlan {
            seat: "worker-1".into(),
            tier: "T2".into(),
            review: "full".into(),
            reviewer: "any".into(),
            skills: Vec::new(),
        },
    )
    .unwrap();
    assert_eq!(dispatched.assignee.as_deref(), Some("worker-1"));
    assert!(!stored_has_field(&f, &task.id, "deadEnds"));
    assert!(!stored_has_field(&f, &task.id, "deadEndsFrom"));
}

#[test]
fn dead_ends_same_agent_rework_writes_nothing() {
    let f = fx();
    let mut request = req(HUMAN);
    request.assignee_agent_id = Some("worker-1".into());
    let task = must_create(&f, &request);
    raw_set(
        &f,
        &task.id,
        "lastReworkFindings",
        JsonValue::String("still red".into()),
    );
    let kept = delegate_task(&f.tasks, &task.id, LEAD, "worker-1", None).unwrap();
    assert_eq!(kept.assignee.as_deref(), Some("worker-1"));
    assert!(!stored_has_field(&f, &task.id, "deadEnds"));
    assert!(!stored_has_field(&f, &task.id, "deadEndsFrom"));
    assert_eq!(
        stored_field(&f, &task.id, "lastReworkFindings"),
        JsonValue::String("still red".into())
    );
}

#[test]
fn dead_ends_return_task_writes_nothing() {
    let f = fx();
    let mut request = req(HUMAN);
    request.assignee_agent_id = Some("d1".into());
    let task = must_create(&f, &request);
    return_task(&f.tasks, &task.id, "agent:d1", "Needs work").unwrap();
    assert!(!stored_has_field(&f, &task.id, "deadEnds"));
    assert!(!stored_has_field(&f, &task.id, "deadEndsFrom"));
}

#[test]
fn dead_ends_field_append_only_survives_second_move() {
    let f = fx();
    let mut request = req(HUMAN);
    request.assignee_agent_id = Some("worker-1".into());
    let task = must_create(&f, &request);
    raw_set(
        &f,
        &task.id,
        "lastReworkFindings",
        JsonValue::String("first findings".into()),
    );
    delegate_task(&f.tasks, &task.id, LEAD, "worker-2", None).unwrap();
    assert_eq!(
        stored_field(&f, &task.id, "deadEndsFrom"),
        JsonValue::String("worker-1".into())
    );
    raw_set(
        &f,
        &task.id,
        "lastReworkFindings",
        JsonValue::String("second findings\nalso stuck".into()),
    );
    raw_set(
        &f,
        &task.id,
        "summary",
        JsonValue::String("DONE: half\nNOT DONE: rest".into()),
    );
    delegate_task(&f.tasks, &task.id, LEAD, "worker-3", None).unwrap();
    assert_eq!(
        stored_field(&f, &task.id, "deadEnds"),
        JsonValue::Array(vec![
            entry(
                "worker-1",
                "first findings",
                &format!("review:{0}:0", task.id),
                "reviewed"
            ),
            entry(
                "worker-2",
                "second findings",
                &format!("review:{0}:0", task.id),
                "reviewed"
            ),
            entry(
                "worker-2",
                "also stuck",
                &format!("review:{0}:0", task.id),
                "reviewed"
            ),
            entry(
                "worker-2",
                "NOT DONE: rest",
                &format!("report:{0}", task.id),
                "unverified"
            ),
        ])
    );
    assert_eq!(
        stored_field(&f, &task.id, "deadEndsFrom"),
        JsonValue::String("worker-2".into())
    );
}
