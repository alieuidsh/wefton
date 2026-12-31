#[allow(dead_code)]
#[path = "dispatch_support/fixture.rs"]
mod fixture;
use fixture::{
    FakeAgentLock, FakeClock, FakeLock, HUMAN, LEAD, LEAD_ID, PROJECT, WORKER_ID, WORKER2_ID,
    fake_error, put, req,
};

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wefton_contracts::usage_records::UsageBinding;
use wefton_feature_ports::agents::{AgentLockHandle, AgentLockRequest, AgentService};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_messages::task_lifecycle::TaskCreateRequest;
use wefton_messages::task_lifecycle::TaskLifecycle;
use wefton_messages::task_lifecycle::TaskRecord;
use wefton_messages::task_lifecycle::create_task;
use wefton_messages::task_lifecycle::task_lifecycle;
use wefton_state_ports::store::{DurableCommit, InsertRecord, StatePorts, StoredRecord};

#[derive(Default)]
pub struct FakeAgents {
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
        let mut members = self.members.lock().unwrap();
        members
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

impl AgentService for FakeAgents {
    fn roster(&self, project_id: &str) -> Result<Vec<UsageBinding>, WeftonError> {
        let members = self.members.lock().unwrap();
        let ids = members.get(project_id).cloned().unwrap_or_default();
        Ok(ids
            .iter()
            .map(|agent| Self::binding(project_id, agent))
            .collect())
    }
    fn current_leader(&self, project_id: &str) -> Result<Option<String>, WeftonError> {
        Ok(self.leaders.lock().unwrap().get(project_id).cloned())
    }
    fn admitted_work(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AdmittedWorkSummary>, WeftonError> {
        Ok(Vec::new())
    }
    fn bindings(&self, _project_id: &str) -> Result<Vec<UsageBinding>, WeftonError> {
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
        _request: &AgentLockRequest,
        _wait: std::time::Duration,
    ) -> Result<Box<dyn AgentLockHandle>, WeftonError> {
        let lock: Box<dyn AgentLockHandle> = Box::new(FakeAgentLock);
        Ok(lock)
    }
    fn get_agent(&self, _agent_id: &str) -> Result<JsonValue, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn resolve_agent_id(
        &self,
        _reference: &str,
        _project_id: Option<&str>,
    ) -> Result<String, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn list_agent_rows(
        &self,
        _project_id: &str,
        _status: Option<&str>,
        _role: Option<&str>,
        _all: bool,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn spawn_agent(
        &self,
        _request: &wefton_feature_ports::agents::SpawnRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn retire_agent(
        &self,
        _request: &wefton_feature_ports::agents::RetireRequest,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn get_agent_refs(&self, _agent_id: &str) -> Result<Vec<JsonValue>, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn inspect_agent(&self, _agent_id: &str, _limit: u32) -> Result<JsonValue, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn leader_status(&self, _project_id: &str) -> Result<JsonValue, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn transfer_leadership(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<JsonValue, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn insights_for(
        &self,
        _project_id: &str,
        _actor: &str,
        _since: Option<&str>,
        _group_by: &[String],
        _min_sample: u64,
    ) -> Result<JsonValue, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: std::time::Duration,
    ) -> Result<JsonValue, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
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
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<JsonValue, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn active_worktree_count(&self, _project_id: &str) -> Result<usize, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
}

pub struct Fx {
    pub(crate) state: Arc<FakeState>,
    pub agents: Arc<FakeAgents>,
    pub tasks: TaskLifecycle,
    pub clock: Arc<FakeClock>,
    _review_graph: wefton_feature_ports::compose::ServiceGraph,
}

pub fn fx() -> Fx {
    fx_custom(Some(LEAD_ID), &[LEAD_ID, WORKER_ID, WORKER2_ID, "other-1"])
}

pub fn fx_custom(leader: Option<&str>, members: &[&str]) -> Fx {
    let state = Arc::new(FakeState::default());
    let agents = Arc::new(FakeAgents::default());
    if let Some(name) = leader {
        agents.set_leader(PROJECT, name);
    }
    for member in members {
        agents.add_member(PROJECT, member);
    }
    let clock = Arc::new(FakeClock::default());
    let graph_for_review = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let tasks = task_lifecycle(
        state.clone(),
        agents.clone(),
        std::sync::Arc::new(wefton_feature_ports::compose::service_handles(
            &graph_for_review,
        )),
        clock.clone(),
    );
    Fx {
        state,
        agents,
        tasks,
        clock,
        _review_graph: graph_for_review,
    }
}

pub fn must_create(fx: &Fx, request: &TaskCreateRequest) -> TaskRecord {
    create_task(&fx.tasks, request).unwrap()
}

pub fn set_state(fx: &Fx, id: &str, state: &str) {
    fx.state
        .store()
        .update("tasks", id, None, &mut |record| {
            put(
                &mut record.fields,
                "state",
                JsonValue::String(state.to_string()),
            );
            Ok(Some(record.clone()))
        })
        .unwrap();
}

pub fn raw_set(fx: &Fx, id: &str, key: &str, value: JsonValue) {
    fx.state
        .store()
        .update("tasks", id, None, &mut |record| {
            put(&mut record.fields, key, value.clone());
            Ok(Some(record.clone()))
        })
        .unwrap();
}

pub fn stored_field(fx: &Fx, id: &str, key: &str) -> JsonValue {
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

pub fn stored_has_field(fx: &Fx, id: &str, key: &str) -> bool {
    fx.state
        .store()
        .get("tasks", id)
        .unwrap()
        .unwrap()
        .fields
        .contains_key(key)
}

pub fn raw_task(fx: &Fx, id: &str, state: &str, assignee: Option<&str>, deps: &[String]) {
    let mut fields = BTreeMap::new();
    put(
        &mut fields,
        "projectId",
        JsonValue::String(PROJECT.to_string()),
    );
    put(&mut fields, "creator", JsonValue::String(HUMAN.to_string()));
    put(
        &mut fields,
        "assignee",
        match assignee {
            Some(name) => JsonValue::String(name.to_string()),
            None => JsonValue::Null,
        },
    );
    put(&mut fields, "directiveSource", JsonValue::Null);
    put(&mut fields, "meta", JsonValue::Null);
    put(&mut fields, "role", JsonValue::Null);
    put(
        &mut fields,
        "description",
        JsonValue::String("Implement the requested change".to_string()),
    );
    put(
        &mut fields,
        "acceptanceCriteria",
        JsonValue::Array(vec![JsonValue::String("Result verified".to_string())]),
    );
    put(
        &mut fields,
        "dependencies",
        JsonValue::Array(
            deps.iter()
                .map(|dep| JsonValue::String(dep.clone()))
                .collect(),
        ),
    );
    put(&mut fields, "state", JsonValue::String(state.to_string()));
    put(&mut fields, "cancelReason", JsonValue::Null);
    put(
        &mut fields,
        "attempt",
        JsonValue::Number(JsonNumber::Unsigned(0)),
    );
    put(
        &mut fields,
        "maxAttempt",
        JsonValue::Number(JsonNumber::Unsigned(3)),
    );
    put(
        &mut fields,
        "reportedArtifacts",
        JsonValue::Array(Vec::new()),
    );
    put(&mut fields, "reportedChecks", JsonValue::Array(Vec::new()));
    put(&mut fields, "checks", JsonValue::Array(Vec::new()));
    put(&mut fields, "runnerEvidence", JsonValue::Null);
    put(&mut fields, "summary", JsonValue::Null);
    put(
        &mut fields,
        "createdAt",
        JsonValue::String("1970-01-01T00:00:01.000Z".into()),
    );
    put(
        &mut fields,
        "updatedAt",
        JsonValue::String("1970-01-01T00:00:01.000Z".into()),
    );
    put(
        &mut fields,
        "reportRevision",
        JsonValue::Number(JsonNumber::Unsigned(0)),
    );
    put(&mut fields, "blocked", JsonValue::Bool(false));
    put(&mut fields, "closeNote", JsonValue::Null);
    put(&mut fields, "reviews", JsonValue::Array(Vec::new()));
    put(&mut fields, "reviewerAgentId", JsonValue::Null);
    put(
        &mut fields,
        "reworkRound",
        JsonValue::Number(JsonNumber::Unsigned(0)),
    );
    put(&mut fields, "reworkLimitReached", JsonValue::Bool(false));
    put(&mut fields, "lastReworkFindings", JsonValue::Null);
    put(&mut fields, "lastReworkReviewer", JsonValue::Null);
    put(&mut fields, "reviewCopy", JsonValue::Null);
    fx.state
        .store()
        .insert(
            "tasks",
            &InsertRecord {
                id: id.to_string(),
                fields,
            },
        )
        .unwrap();
}

pub fn audit_events(fx: &Fx) -> Vec<JsonValue> {
    fx.state.audit.events.lock().unwrap().clone()
}

pub fn store_operations(fx: &Fx) -> Vec<(String, bool)> {
    fx.state.store.operations.lock().unwrap().clone()
}

pub fn advance_clock(fx: &Fx, millis: u64) {
    let current = fx.clock.millis.load(std::sync::atomic::Ordering::SeqCst);
    fx.clock.millis.store(
        current.saturating_add(millis),
        std::sync::atomic::Ordering::SeqCst,
    );
}

pub fn insert_task_fields(fx: &Fx, id: &str, fields: BTreeMap<String, JsonValue>) {
    fx.state
        .store()
        .insert(
            "tasks",
            &InsertRecord {
                id: id.to_string(),
                fields,
            },
        )
        .unwrap();
}

#[derive(Default)]
pub(crate) struct FakeStore {
    records: Mutex<BTreeMap<(String, String), StoredRecord>>,
    lock_active: Arc<std::sync::atomic::AtomicBool>,
    operations: Mutex<Vec<(String, bool)>>,
    events: Arc<Mutex<Vec<JsonValue>>>,
}

impl wefton_state_ports::store::StorePort for FakeStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn commit_audited_at_head(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
        obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        wefton_state_ports::store::validate_audited_batch(changes, obligations)?;
        if changes.iter().any(|change| matches!(change, wefton_state_ports::store::AuditedChange::Replace { collection, record } if collection == "tasks" && record.fields.get("failTestCommit") == Some(&JsonValue::Bool(true)))) {
            return Err(fake_error(ErrorCode::Conflict, "injected task conflict"));
        }
        let mut records = self.records.lock().unwrap();
        let mut next = records.clone();
        for change in changes {
            match change {
                wefton_state_ports::store::AuditedChange::Insert { collection, record } => {
                    let key = (collection.clone(), record.id.clone());
                    if next.contains_key(&key) {
                        return Err(fake_error(ErrorCode::Conflict, "duplicate"));
                    }
                    next.insert(
                        key,
                        StoredRecord {
                            id: record.id.clone(),
                            version: 1,
                            fields: record.fields.clone(),
                        },
                    );
                }
                wefton_state_ports::store::AuditedChange::Replace { collection, record } => {
                    let key = (collection.clone(), record.id.clone());
                    if next.get(&key).map(|r| r.version) != Some(record.version) {
                        return Err(fake_error(ErrorCode::Conflict, "version conflict"));
                    }
                    let mut updated = record.clone();
                    updated.version += 1;
                    next.insert(key, updated);
                }
                _ => return Err(fake_error(ErrorCode::InvalidInput, "unsupported batch")),
            }
        }
        *records = next;
        let mut events = self.events.lock().unwrap();
        for obligation in obligations {
            events.push(
                wefton_state_ports::audit::sanitized_audit_event_value(&obligation.event).clone(),
            );
        }
        Ok(DurableCommit { value: () })
    }

    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        let key = (collection.to_string(), id.to_string());
        self.operations.lock().unwrap().push((
            format!("get:{id}"),
            self.lock_active.load(std::sync::atomic::Ordering::SeqCst),
        ));
        Ok(self.records.lock().unwrap().get(&key).cloned())
    }

    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        self.operations.lock().unwrap().push((
            format!("list:{collection}"),
            self.lock_active.load(std::sync::atomic::Ordering::SeqCst),
        ));
        let locked = self.records.lock().unwrap();
        let mut out: Vec<StoredRecord> = Vec::new();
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
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.operations.lock().unwrap().push((
            format!("insert:{}", record.id),
            self.lock_active.load(std::sync::atomic::Ordering::SeqCst),
        ));
        let mut locked = self.records.lock().unwrap();
        let key = (collection.to_string(), record.id.clone());
        if locked.contains_key(&key) {
            return Err(fake_error(ErrorCode::Conflict, "record already exists"));
        }
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        locked.insert(key, stored.clone());
        Ok(DurableCommit { value: stored })
    }

    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.operations.lock().unwrap().push((
            format!("update:{id}"),
            self.lock_active.load(std::sync::atomic::Ordering::SeqCst),
        ));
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
                Ok(DurableCommit { value: committed })
            }
            None => Ok(DurableCommit { value: current }),
        }
    }

    fn update_many(
        &self,
        collection: &str,
        patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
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
        Ok(DurableCommit { value: out })
    }

    fn delete(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        let key = (collection.to_string(), id.to_string());
        let mut records = self.records.lock().unwrap();
        if let Some(version) = expected_version
            && records
                .get(&key)
                .is_some_and(|record| record.version != version)
        {
            return Err(fake_error(ErrorCode::Conflict, "version conflict"));
        }
        Ok(DurableCommit {
            value: records.remove(&key).is_some(),
        })
    }

    fn prune(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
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
        predicate: &dyn Fn(&StoredRecord) -> bool,
        summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        let ids = self.prune(collection, predicate, true)?;
        for id in &ids {
            let record = self
                .get(collection, id)?
                .ok_or_else(|| fake_error(ErrorCode::NotFound, "record not found"))?;
            let archived = summarize(&record)?;
            self.insert(archive_collection, &archived)?;
            self.delete(collection, id, None)?;
        }
        Ok(DurableCommit { value: ids })
    }

    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        self.lock_active
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.operations
            .lock()
            .unwrap()
            .push(("lock".to_string(), true));
        let lock: Box<dyn wefton_state_ports::store::AdvisoryLock> = Box::new(FakeLock {
            active: self.lock_active.clone(),
        });
        Ok(lock)
    }
}

pub(crate) struct FakeState {
    store: FakeStore,
    audit: FakeAudit,
    filesystem: FakeFs,
    credentials: FakeCreds,
}

impl Default for FakeState {
    fn default() -> Self {
        let events = Arc::new(Mutex::new(Vec::new()));
        Self {
            store: FakeStore {
                events: events.clone(),
                ..Default::default()
            },
            audit: FakeAudit { events },
            filesystem: FakeFs,
            credentials: FakeCreds,
        }
    }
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
pub(crate) struct FakeAudit {
    events: Arc<Mutex<Vec<JsonValue>>>,
}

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
        event: &wefton_state_ports::audit::SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditRecord, WeftonError> {
        self.events
            .lock()
            .unwrap()
            .push(wefton_state_ports::audit::sanitized_audit_event_value(event).clone());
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
pub(crate) struct FakeFs;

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
pub(crate) struct FakeCreds;

impl wefton_state_ports::credentials::CredentialPort for FakeCreds {
    fn save(
        &self,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
        _value: &[u8],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<
            wefton_state_ports::credentials::CredentialReference,
        >,
        WeftonError,
    > {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake credentials unavailable",
        ))
    }
    fn acquire(
        &self,
        _reference: &wefton_state_ports::credentials::CredentialReference,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn wefton_state_ports::credentials::CredentialLease>, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake credentials unavailable",
        ))
    }
}

#[test]
fn stale_dispatch_reply_is_fenced_without_retry_or_unsettled_notice() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wefton_contracts::stall_zero::{
        DispatchClaimV1, DispatchOrigin, DispatchPhase, DispatchV1, EndClass, TurnEndEvidenceV1,
        TurnSourceV1,
    };
    use wefton_feature_ports::messages::{
        MessageRecovery, ReplySettlement, reply_settlement_audit,
    };
    use wefton_state_ports::stall_zero::DispatchLedger;

    struct CountingClock(AtomicUsize);
    impl wefton_execution_ports::clock::ClockPort for CountingClock {
        fn now(&self) -> std::time::SystemTime {
            std::time::UNIX_EPOCH + std::time::Duration::from_secs(100)
        }
        fn sleep(&self, _: u64) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
        fn reconcile_clock(
            &self,
            _: &wefton_contracts::platform_policy_records::OperationClock,
        ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError>
        {
            Err(fake_error(ErrorCode::Unsupported, "unused"))
        }
    }
    let fx = fixture::fx();
    let store = fx.state.project_store(PROJECT).unwrap();
    let ledger = DispatchLedger::new(store, PROJECT);
    let dispatch = DispatchV1 {
        project: PROJECT.into(),
        dispatch_id: "dispatch-a".into(),
        request_id: "request-a".into(),
        intent_digest: "digest".into(),
        requester: LEAD.into(),
        target: format!("agent:{WORKER_ID}"),
        task_id: None,
        message_id: Some("M1".into()),
        run_id: None,
        model: None,
        effort: None,
        parent_id: None,
        origin: DispatchOrigin::Rework,
        grant_requirement: None,
        created_at: 1,
        admit_by: 1000,
        generation: 1,
        phase: DispatchPhase::Reserved,
    };
    ledger.reserve(dispatch, Vec::new()).unwrap();
    let source = TurnSourceV1::Message {
        message_id: "M1".into(),
    };
    let old = ledger
        .compare_and_swap(
            "dispatch-a",
            1,
            &mut |row| {
                row.dispatch.phase = DispatchPhase::Running;
                row.source = Some(source.clone());
                Ok(())
            },
            Vec::new(),
        )
        .unwrap();
    let claim = DispatchClaimV1 {
        dispatch: old.dispatch,
        source,
    };
    ledger
        .compare_and_swap(
            "dispatch-a",
            1,
            &mut |row| {
                row.dispatch.generation = 2;
                Ok(())
            },
            Vec::new(),
        )
        .unwrap();
    let addressed = vec!["M1".to_string()];
    let reply = ReplySettlement {
        project_id: PROJECT.into(),
        agent_id: WORKER_ID.into(),
        message_id: "M1".into(),
        turn_id: "turn-a".into(),
        runtime_session_id: "session-a".into(),
        reply: "done".into(),
        audit: reply_settlement_audit(PROJECT, WORKER_ID, "M1", "session-a", "turn-a", &addressed)
            .unwrap(),
        early: false,
        addressed_message_ids: addressed,
    };
    let clock = Arc::new(CountingClock(AtomicUsize::new(0)));
    let settlement = wefton_messages::tasks_messages::recovery_settlement::production_settlement(
        fx.state.clone(),
        clock.clone(),
    );
    settlement.stage_reply(&reply).unwrap();
    let evidence = TurnEndEvidenceV1 {
        agent: Some(WORKER_ID.into()),
        turn_id: Some("turn-a".into()),
        ended_at: 100,
        observed_at: 100,
        class: EndClass::Done,
        reason: "completed".into(),
        need: None,
        cleanup: None,
        reply_ref: None,
        result_ref: None,
        turn_outcome: None,
    };
    assert_eq!(
        settlement
            .settle_dispatch_reply(&reply, &claim, evidence)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    assert_eq!(
        clock.0.load(Ordering::SeqCst),
        0,
        "a stale dispatch cannot become current by waiting"
    );
    assert!(
        store
            .list("recovery-unsettled-noticed", &|_| true)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn settlement_flags_only_authorized_unreported_blockers_and_replays_once() {
    use wefton_feature_ports::messages::{
        MessageRecovery, ReplySettlement, bound_settlement_reply, reply_settlement_audit,
    };
    use wefton_messages::tasks_messages::recovery_settlement::production_settlement;
    use wefton_state_ports::store::StorePort;
    let long = format!("BLOCKER: {}", "界".repeat(600));
    let middle = format!(
        "BLOCKER: waiting\n{}\nTASK_REPORT T1: PARTIAL x\n{}",
        "a".repeat(90_000),
        "b".repeat(90_000),
    );
    let fenced = format!(
        "BLOCKER: waiting\n{}\n```text\nTASK_REPORT T1: PARTIAL x\n```\n{}",
        "a".repeat(90_000),
        "b".repeat(90_000),
    );
    let cases = [
        (middle.as_str(), true, true, false),
        (fenced.as_str(), true, true, true),
        (long.as_str(), true, true, true),
        (
            "BLOCKER: the build VM is down\nnext steps...",
            true,
            true,
            true,
        ),
        ("BLOCKER: x\nTASK_REPORT T1: PARTIAL x", true, true, false),
        ("```\nBLOCKER: x\n```", true, true, false),
        ("Blocker: x", true, true, false),
        ("BLOCKERS: x", true, true, false),
        ("BLOCKER waiting", true, true, true),
        ("  BLOCKER: x  ", true, true, true),
        (
            "BLOCKER: x\n```\nTASK_REPORT T1: PARTIAL x\n```",
            true,
            true,
            true,
        ),
        ("Hello\nBLOCKER: x", true, true, false),
        ("BLOCKER: x", false, true, false),
        ("BLOCKER: x", true, false, false),
    ];
    for (text, assignee, bound, expected) in cases {
        let f = fx();
        let mut request = req(LEAD);
        request.assignee_agent_id = Some(WORKER_ID.into());
        let task = must_create(&f, &request);
        let mut fields = BTreeMap::new();
        if bound {
            fields.insert("task_id".into(), JsonValue::String(task.id.clone()));
        }
        f.state
            .store
            .insert(
                "messages",
                &InsertRecord {
                    id: "M1".into(),
                    fields,
                },
            )
            .unwrap();
        let agent = if assignee { WORKER_ID } else { WORKER2_ID };
        let addressed = vec!["M1".to_string()];
        let reply = ReplySettlement {
            project_id: PROJECT.into(),
            agent_id: agent.into(),
            message_id: "M1".into(),
            turn_id: "turn".into(),
            runtime_session_id: "session".into(),
            reply: bound_settlement_reply(text, None, None),
            audit: reply_settlement_audit(PROJECT, agent, "M1", "session", "turn", &addressed)
                .unwrap(),
            early: false,
            addressed_message_ids: addressed,
        };
        let owner = production_settlement(f.state.clone(), f.clock.clone());
        let before = f.state.store.get("tasks", &task.id).unwrap().unwrap();
        owner.stage_reply_with_text(&reply, text).unwrap();
        owner.settle_reply(&reply).unwrap();
        owner.settle_reply(&reply).unwrap();
        let after = f.state.store.get("tasks", &task.id).unwrap().unwrap();
        assert_eq!(after.version, before.version + u64::from(expected));
        assert_eq!(
            after.fields.get("blocked"),
            Some(&JsonValue::Bool(expected))
        );
        assert_eq!(after.fields.get("state"), before.fields.get("state"));
        if expected {
            let JsonValue::Object(blocker) = after.fields.get("lastBlocker").unwrap() else {
                panic!("missing blocker")
            };
            assert_eq!(
                blocker.get("text"),
                Some(&JsonValue::String(text.lines().next().unwrap().into()))
            );
            assert_eq!(
                blocker.get("messageId"),
                Some(&JsonValue::String("M1".into()))
            );
            assert!(matches!(blocker.get("at"), Some(JsonValue::String(at)) if at.ends_with('Z')));
        }
        let events = audit_events(&f);
        let blocked: Vec<_> = events.iter().filter(|event| matches!(event, JsonValue::Object(fields) if fields.get("action") == Some(&JsonValue::String("task.worker_blocked".into())))).collect();
        assert_eq!(blocked.len(), usize::from(expected));
        if let Some(JsonValue::Object(event)) = blocked.first() {
            assert_eq!(
                event.get("scope"),
                Some(&JsonValue::Object(BTreeMap::from([
                    ("projectId".into(), JsonValue::String(PROJECT.into())),
                    ("agentId".into(), JsonValue::String(agent.into())),
                    ("taskId".into(), JsonValue::String(task.id.clone())),
                    ("messageId".into(), JsonValue::String("M1".into())),
                ])))
            );
            let Some(JsonValue::Object(data)) = event.get("data") else {
                panic!("missing audit data")
            };
            assert_eq!(data.len(), 1);
            assert!(matches!(data.get("outboxKey"), Some(JsonValue::String(_))));
            assert!(!format!("{event:?}").contains(text.lines().next().unwrap()));
        }
        assert_eq!(
            f.state
                .store
                .list("settled-replies", &|_| true)
                .unwrap()
                .len(),
            1
        );
    }
}

#[test]
fn closed_tasks_are_not_blocked_and_long_lines_are_kept_whole() {
    use wefton_feature_ports::messages::{
        MessageRecovery, ReplySettlement, reply_settlement_audit,
    };
    use wefton_messages::tasks_messages::recovery_settlement::production_settlement;
    use wefton_state_ports::store::StorePort;
    for state in ["REPORTED", "DONE", "CANCELLED", "FAILED", "ASSIGNED"] {
        let f = fx();
        let mut request = req(LEAD);
        request.assignee_agent_id = Some(WORKER_ID.into());
        let task = must_create(&f, &request);
        set_state(&f, &task.id, state);
        f.state
            .store
            .insert(
                "messages",
                &InsertRecord {
                    id: "M1".into(),
                    fields: BTreeMap::from([(
                        "task_id".into(),
                        JsonValue::String(task.id.clone()),
                    )]),
                },
            )
            .unwrap();
        let addressed = vec!["M1".to_string()];
        let text = format!("BLOCKER: {}", "é".repeat(600));
        let reply = ReplySettlement {
            project_id: PROJECT.into(),
            agent_id: WORKER_ID.into(),
            message_id: "M1".into(),
            turn_id: "turn".into(),
            runtime_session_id: "session".into(),
            reply: text.clone(),
            audit: reply_settlement_audit(PROJECT, WORKER_ID, "M1", "session", "turn", &addressed)
                .unwrap(),
            early: false,
            addressed_message_ids: addressed,
        };
        let owner = production_settlement(f.state.clone(), f.clock.clone());
        let before = f.state.store.get("tasks", &task.id).unwrap().unwrap();
        owner.stage_reply(&reply).unwrap();
        owner.settle_reply(&reply).unwrap();
        let after = f.state.store.get("tasks", &task.id).unwrap().unwrap();
        assert_eq!(
            after.version,
            before.version + u64::from(state == "ASSIGNED")
        );
        if state == "ASSIGNED" {
            let Some(JsonValue::Object(value)) = after.fields.get("lastBlocker") else {
                panic!("missing blocker")
            };
            assert_eq!(value.get("text"), Some(&JsonValue::String(text.clone())));
        }
    }
}

#[test]
fn failed_task_commit_leaves_staged_reply_retryable() {
    use wefton_feature_ports::messages::{
        MessageRecovery, ReplySettlement, reply_settlement_audit,
    };
    use wefton_messages::tasks_messages::recovery_settlement::production_settlement;
    use wefton_state_ports::store::StorePort;
    let f = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.into());
    let task = must_create(&f, &request);
    raw_set(&f, &task.id, "failTestCommit", JsonValue::Bool(true));
    f.state
        .store
        .insert(
            "messages",
            &InsertRecord {
                id: "M1".into(),
                fields: BTreeMap::from([("task_id".into(), JsonValue::String(task.id.clone()))]),
            },
        )
        .unwrap();
    let addressed = vec!["M1".to_string()];
    let reply = ReplySettlement {
        project_id: PROJECT.into(),
        agent_id: WORKER_ID.into(),
        message_id: "M1".into(),
        turn_id: "turn".into(),
        runtime_session_id: "session".into(),
        reply: "BLOCKER: unavailable".into(),
        audit: reply_settlement_audit(PROJECT, WORKER_ID, "M1", "session", "turn", &addressed)
            .unwrap(),
        early: false,
        addressed_message_ids: addressed,
    };
    let owner = production_settlement(f.state.clone(), f.clock.clone());
    owner.stage_reply(&reply).unwrap();
    assert!(owner.settle_reply(&reply).is_err());
    assert!(
        f.state
            .store
            .list("settled-replies", &|_| true)
            .unwrap()
            .is_empty()
    );
    raw_set(&f, &task.id, "failTestCommit", JsonValue::Bool(false));
    owner.settle_reply(&reply).unwrap();
    assert_eq!(
        f.state
            .store
            .list("settled-replies", &|_| true)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(stored_field(&f, &task.id, "blocked"), JsonValue::Bool(true));
}

/// The door writes one keyed row per settled request in the same commit as
/// the receipt, and a second live turn answering the same message still
/// settles its own receipt instead of tripping over the row.
#[test]
fn settled_request_marker_is_keyed_and_survives_double_settle() {
    use wefton_feature_ports::messages::{
        MessageRecovery, ReplySettlement, reply_settlement_audit,
    };
    use wefton_messages::tasks_messages::recovery_settlement::{
        SETTLED_REQUEST_COLLECTION, production_settlement,
    };
    use wefton_state_ports::store::StorePort;
    let f = fx();
    f.state
        .store
        .insert(
            "messages",
            &InsertRecord {
                id: "M1".into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap();
    let addressed = vec!["M1".to_string()];
    let reply_for = |turn: &str| ReplySettlement {
        project_id: PROJECT.into(),
        agent_id: WORKER_ID.into(),
        message_id: "M1".into(),
        turn_id: turn.into(),
        runtime_session_id: "session".into(),
        reply: format!("answer {turn}"),
        audit: reply_settlement_audit(PROJECT, WORKER_ID, "M1", "session", turn, &addressed)
            .unwrap(),
        early: false,
        addressed_message_ids: addressed.clone(),
    };
    let owner = production_settlement(f.state.clone(), f.clock.clone());
    let first = reply_for("turn-one");
    owner.stage_reply(&first).unwrap();
    owner.settle_reply(&first).unwrap();
    let marker = f
        .state
        .store
        .get(SETTLED_REQUEST_COLLECTION, "M1")
        .unwrap()
        .expect("the door writes the keyed row with the settlement");
    assert_eq!(
        marker.fields.get("message_id"),
        Some(&JsonValue::String("M1".into()))
    );
    let second = reply_for("turn-two");
    owner.stage_reply(&second).unwrap();
    owner.settle_reply(&second).unwrap();
    assert_eq!(
        f.state
            .store
            .list("settled-replies", &|_| true)
            .unwrap()
            .len(),
        2
    );
    assert!(
        f.state
            .store
            .get(SETTLED_REQUEST_COLLECTION, "M1")
            .unwrap()
            .is_some()
    );
}
