#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wefton_contracts::usage_outcome_records::{ReadHealthCandidate, UsageNoticeKey};
use wefton_contracts::usage_records::{
    PoolModelAssociation, ReadingCompleteness, RuntimeCapabilityRecord, UsageBinding,
};
use wefton_feature_ports::agents::{
    AdmittedWorkSummary, AgentLockHandle, AgentLockRequest, AgentRosterEntry, AgentService,
    RetireRequest, SpawnRequest,
};
use wefton_feature_ports::messages::SayRequest;
use wefton_feature_ports::sessions::AskRequest;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_foundation::core_ids::{new_id, opaque_id_text};
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent,
};
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::filesystem::{EntryStat, FilesystemPort};
use wefton_state_ports::store::{
    AdvisoryLock, AuditedChange, DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort,
    StoredRecord, VersionedPatch,
};
use wefton_usage::health::{HealthEpisodes, health_episodes, record_attempt};
use wefton_usage_rules::read_parse::{NormalizedRead, ReadFailureReason, ReadStage};

pub(crate) const PROJECT: &str = "proj-s16a-fixture";
pub(crate) const HEALTH_COLLECTION: &str = "usage_health";

pub(crate) fn fixture_now() -> SystemTime {
    UNIX_EPOCH + Duration::new(1_761_464_400, 42_000_000)
}

pub(crate) fn bind(name: &str, runtime: &str) -> UsageBinding {
    UsageBinding {
        project_id: PROJECT.into(),
        runtime_or_route_id: runtime.into(),
        opaque_source_binding: name.into(),
        pool_model_associations: vec![PoolModelAssociation {
            pool: "codex".into(),
            model_scope: None,
        }],
        selected_at: fixture_now(),
        assigned_at: None,
        statuses: BTreeMap::new(),
        agent_id: Some("agent:lead-1".into()),
        current_turn: None,
        latest_admitted_turn_start: None,
        configured: true,
    }
}

pub(crate) fn failure_read(reason: ReadFailureReason, stage: ReadStage) -> NormalizedRead {
    NormalizedRead {
        windows: Vec::new(),
        completeness: ReadingCompleteness::Unknown,
        missing: Vec::new(),
        reason: Some(reason),
        stage: Some(stage),
    }
}

pub(crate) fn success_read() -> NormalizedRead {
    use wefton_contracts::usage_records::{MeasurementBasis, QuotaIdentity, ResetSemantics};
    use wefton_usage_rules::read_parse::NormalizedWindow;
    NormalizedRead {
        windows: vec![NormalizedWindow {
            quota: QuotaIdentity {
                project_id: PROJECT.into(),
                runtime_or_route_id: "openai.codex".into(),
                opaque_source_id: "bind-codex-a".into(),
                pool: "codex".into(),
                window: "five_hour".into(),
                model_scope: None,
            },
            used_percent: Some(10.0),
            remaining_percent: Some(90.0),
            reset_at_utc: None,
            reset_semantics: ResetSemantics::Unknown,
            basis: MeasurementBasis::Measured,
        }],
        completeness: ReadingCompleteness::Complete,
        missing: Vec::new(),
        reason: None,
        stage: None,
    }
}

#[derive(Clone)]
pub(crate) struct MemLock;

impl AdvisoryLock for MemLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

#[derive(Clone)]
pub(crate) struct MemStore {
    rows: Arc<Mutex<BTreeMap<String, Vec<StoredRecord>>>>,
    bump_after_get: Arc<Mutex<bool>>,
    insert_after_get: Arc<Mutex<bool>>,
    unsupported_batch: Arc<Mutex<bool>>,
}

impl MemStore {
    pub(crate) fn new() -> Self {
        Self {
            rows: Arc::new(Mutex::new(BTreeMap::new())),
            bump_after_get: Arc::new(Mutex::new(false)),
            insert_after_get: Arc::new(Mutex::new(false)),
            unsupported_batch: Arc::new(Mutex::new(false)),
        }
    }

    pub(crate) fn set_unsupported_batch(&self, unsupported: bool) {
        *self.unsupported_batch.lock().unwrap() = unsupported;
    }

    pub(crate) fn race_next_get(&self, insert: bool) {
        if insert {
            *self.insert_after_get.lock().unwrap() = true;
        } else {
            *self.bump_after_get.lock().unwrap() = true;
        }
    }

    pub(crate) fn get_record(&self, collection: &str, id: &str) -> Option<StoredRecord> {
        self.rows
            .lock()
            .unwrap()
            .get(collection)?
            .iter()
            .find(|r| r.id == id)
            .cloned()
    }

    pub(crate) fn patch_fields(
        &self,
        collection: &str,
        id: &str,
        mutator: impl FnOnce(&mut BTreeMap<String, JsonValue>),
    ) {
        let mut rows = self.rows.lock().unwrap();
        if let Some(row) = rows
            .get_mut(collection)
            .and_then(|rows| rows.iter_mut().find(|row| row.id == id))
        {
            mutator(&mut row.fields);
            row.version = row.version.saturating_add(1);
        }
    }
}

impl StorePort for MemStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        let result = self.get_record(collection, id);
        if std::mem::take(&mut *self.bump_after_get.lock().unwrap()) {
            let mut rows = self.rows.lock().unwrap();
            if let Some(row) = rows
                .get_mut(collection)
                .and_then(|rows| rows.iter_mut().find(|row| row.id == id))
            {
                row.version += 1;
            }
        }
        if std::mem::take(&mut *self.insert_after_get.lock().unwrap()) && result.is_none() {
            let mut rows = self.rows.lock().unwrap();
            rows.entry(collection.into())
                .or_default()
                .push(StoredRecord {
                    id: id.to_string(),
                    version: 1,
                    fields: BTreeMap::new(),
                });
        }
        Ok(result)
    }

    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .get(collection)
            .into_iter()
            .flatten()
            .filter(|r| predicate(r))
            .cloned()
            .collect())
    }

    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        let mut rows = self.rows.lock().unwrap();
        let rows = rows.entry(collection.into()).or_default();
        if rows.iter().any(|row| row.id == record.id) {
            return Err(err_conflict());
        }
        rows.push(stored.clone());
        Ok(DurableCommit { value: stored })
    }

    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let mut rows = self.rows.lock().unwrap();
        let rows = rows.get_mut(collection).ok_or_else(err_not_found)?;
        let idx = rows
            .iter()
            .position(|r| r.id == id)
            .ok_or_else(err_not_found)?;
        if let Some(expected) = expected_version
            && rows[idx].version != expected
        {
            return Err(err_conflict());
        }
        let updated = mutator(&mut rows[idx])?.unwrap_or_else(|| rows[idx].clone());
        rows[idx] = updated.clone();
        Ok(DurableCommit { value: updated })
    }

    fn update_many(
        &self,
        collection: &str,
        patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        let mut out = Vec::new();
        for patch in patches {
            let mut rows = self.rows.lock().unwrap();
            let rows = rows.get_mut(collection).ok_or_else(err_not_found)?;
            let idx = rows
                .iter()
                .position(|r| r.id == patch.id)
                .ok_or_else(err_not_found)?;
            if rows[idx].version != patch.version {
                return Err(err_conflict());
            }
            for (key, value) in &patch.patch {
                rows[idx].fields.insert(key.clone(), value.clone());
            }
            rows[idx].version = rows[idx].version.saturating_add(1);
            out.push(rows[idx].clone());
        }
        Ok(DurableCommit { value: out })
    }

    fn commit_batch(&self, changes: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> {
        if *self.unsupported_batch.lock().unwrap() {
            return Err(err_unsupported());
        }
        let mut rows = self.rows.lock().unwrap();
        for change in changes {
            match change {
                AuditedChange::Insert { collection, record } => {
                    if rows
                        .get(collection)
                        .is_some_and(|rows| rows.iter().any(|row| row.id == record.id))
                    {
                        return Err(err_conflict());
                    }
                }
                AuditedChange::Replace { collection, record } => {
                    let row = rows
                        .get(collection)
                        .and_then(|rows| rows.iter().find(|row| row.id == record.id))
                        .ok_or_else(err_not_found)?;
                    if row.version != record.version {
                        return Err(err_conflict());
                    }
                }
                AuditedChange::Delete {
                    collection,
                    id,
                    version,
                } => {
                    let row = rows
                        .get(collection)
                        .and_then(|rows| rows.iter().find(|row| row.id == *id))
                        .ok_or_else(err_not_found)?;
                    if row.version != *version {
                        return Err(err_conflict());
                    }
                }
                AuditedChange::Fence { .. } => return Err(err_unsupported()),
            }
        }
        for change in changes {
            match change {
                AuditedChange::Insert { collection, record } => {
                    rows.entry(collection.clone())
                        .or_default()
                        .push(StoredRecord {
                            id: record.id.clone(),
                            version: 1,
                            fields: record.fields.clone(),
                        });
                }
                AuditedChange::Replace { collection, record } => {
                    if let Some(row) = rows
                        .get_mut(collection)
                        .and_then(|rows| rows.iter_mut().find(|row| row.id == record.id))
                    {
                        row.fields = record.fields.clone();
                        row.version = row.version.saturating_add(1);
                    }
                }
                AuditedChange::Delete { collection, id, .. } => {
                    if let Some(rows) = rows.get_mut(collection) {
                        rows.retain(|row| row.id != *id);
                    }
                }
                AuditedChange::Fence { .. } => {}
            }
        }
        Ok(DurableCommit { value: () })
    }

    fn delete(
        &self,
        collection: &str,
        id: &str,
        _: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        let mut rows = self.rows.lock().unwrap();
        let Some(rows) = rows.get_mut(collection) else {
            return Ok(DurableCommit { value: false });
        };
        let before = rows.len();
        rows.retain(|r| r.id != id);
        Ok(DurableCommit {
            value: rows.len() < before,
        })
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
        _: &std::path::Path,
        _: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        Ok(Box::new(MemLock))
    }
}

pub(crate) struct MemAudit;
impl AuditPort for MemAudit {
    fn read_tail(&self, _: usize, _: &mut dyn FnMut(u64)) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(err_unsupported())
    }
    fn read_since(&self, _: u64, _: &mut dyn FnMut(u64)) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(err_unsupported())
    }
    fn append(
        &self,
        _: &SanitizedAuditEvent,
        _: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        Err(err_unsupported())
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
}

pub(crate) struct MemFs;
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
    fn entry_stat(&self, _: &std::path::Path) -> Result<EntryStat, WeftonError> {
        Err(err_unsupported())
    }

    fn real_path(&self, _: &std::path::Path) -> Result<std::path::PathBuf, WeftonError> {
        Err(err_unsupported())
    }

    fn readable_dir(&self, _: &std::path::Path) -> Result<bool, WeftonError> {
        Err(err_unsupported())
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
}

pub(crate) struct MemCreds;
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

pub(crate) struct MemState {
    store: Arc<MemStore>,
}

impl StatePorts for MemState {
    fn store(&self) -> &dyn StorePort {
        self.store.as_ref()
    }
    fn audit(&self) -> &dyn AuditPort {
        &MemAudit
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        &MemFs
    }
    fn credentials(&self) -> &dyn CredentialPort {
        &MemCreds
    }
    fn project_store(&self, _: &str) -> Result<&dyn StorePort, WeftonError> {
        Err(err_unsupported())
    }
}

pub(crate) struct FakeAgents {
    leader: Mutex<Option<String>>,
    calls: Mutex<Vec<&'static str>>,
    fail_leader: Mutex<bool>,
}

impl FakeAgents {
    pub(crate) fn fail_leader(&self) {
        *self.fail_leader.lock().unwrap() = true;
    }

    pub(crate) fn set_leader(&self, leader: Option<String>) {
        *self.leader.lock().unwrap() = leader;
    }

    pub(crate) fn calls(&self) -> Vec<&'static str> {
        self.calls.lock().unwrap().clone()
    }

    fn note(&self, name: &'static str) {
        self.calls.lock().unwrap().push(name);
    }
}

impl AgentService for FakeAgents {
    fn roster(&self, _: &str) -> Result<Vec<AgentRosterEntry>, WeftonError> {
        self.note("roster");
        Ok(Vec::new())
    }
    fn current_leader(&self, _: &str) -> Result<Option<String>, WeftonError> {
        self.note("current_leader");
        if *self.fail_leader.lock().unwrap() {
            return Err(err_unsupported());
        }
        Ok(self.leader.lock().unwrap().clone())
    }
    fn admitted_work(&self, _: &str) -> Result<Vec<AdmittedWorkSummary>, WeftonError> {
        self.note("admitted_work");
        Ok(Vec::new())
    }
    fn bindings(&self, _: &str) -> Result<Vec<UsageBinding>, WeftonError> {
        self.note("bindings");
        Ok(Vec::new())
    }
    fn capabilities(&self, _: &str) -> Result<Vec<RuntimeCapabilityRecord>, WeftonError> {
        self.note("capabilities");
        Ok(Vec::new())
    }
    fn wait_agent_lock(
        &self,
        _: &AgentLockRequest,
        _: Duration,
    ) -> Result<Box<dyn AgentLockHandle>, WeftonError> {
        Err(err_unsupported())
    }
    fn get_agent(&self, _: &str) -> Result<JsonValue, WeftonError> {
        Err(err_unsupported())
    }
    fn resolve_agent_id(&self, _: &str, _: Option<&str>) -> Result<String, WeftonError> {
        Err(err_unsupported())
    }
    fn list_agent_rows(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
        _: bool,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        Ok(Vec::new())
    }
    fn spawn_agent(&self, _: &SpawnRequest) -> Result<JsonValue, WeftonError> {
        Err(err_unsupported())
    }
    fn retire_agent(&self, _: &RetireRequest) -> Result<Vec<JsonValue>, WeftonError> {
        Err(err_unsupported())
    }
    fn get_agent_refs(&self, _: &str) -> Result<Vec<JsonValue>, WeftonError> {
        Ok(Vec::new())
    }
    fn inspect_agent(&self, _: &str, _: u32) -> Result<JsonValue, WeftonError> {
        Err(err_unsupported())
    }
    fn leader_status(&self, _: &str) -> Result<JsonValue, WeftonError> {
        Err(err_unsupported())
    }
    fn transfer_leadership(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: u64,
    ) -> Result<JsonValue, WeftonError> {
        Err(err_unsupported())
    }
    fn insights_for(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: &[String],
        _: u64,
    ) -> Result<JsonValue, WeftonError> {
        Err(err_unsupported())
    }
    fn say_agent(&self, _: &SayRequest) -> Result<JsonValue, WeftonError> {
        Err(err_unsupported())
    }
    fn ask_agent(&self, _: &AskRequest) -> Result<JsonValue, WeftonError> {
        Err(err_unsupported())
    }
    fn begin_ask(&self, _: &AskRequest) -> Result<JsonValue, WeftonError> {
        Err(err_unsupported())
    }
    fn wait_run(&self, _: &str, _: Duration) -> Result<JsonValue, WeftonError> {
        Err(err_unsupported())
    }
    fn agent_runs(
        &self,
        _: Option<&str>,
        _: Option<&str>,
        _: Option<&str>,
        _: Option<&str>,
        _: bool,
        _: Option<&str>,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        Ok(Vec::new())
    }
    fn request_status(&self, _: &str, _: &str) -> Result<JsonValue, WeftonError> {
        Err(err_unsupported())
    }
    fn runner_status(&self, _: &str, _: &str) -> Result<JsonValue, WeftonError> {
        Err(err_unsupported())
    }
    fn active_worktree_count(&self, _: &str) -> Result<usize, WeftonError> {
        Ok(0)
    }
}

pub(crate) fn parts() -> (Arc<MemStore>, Arc<MemState>, Arc<FakeAgents>) {
    let store = Arc::new(MemStore::new());
    let state = Arc::new(MemState {
        store: Arc::clone(&store),
    });
    let agents = Arc::new(FakeAgents {
        leader: Mutex::new(Some("agent-a".into())),
        calls: Mutex::new(Vec::new()),
        fail_leader: Mutex::new(false),
    });
    (store, state, agents)
}

pub(crate) fn harness() -> (HealthEpisodes, Arc<MemStore>, Arc<FakeAgents>) {
    let (store, state, agents) = parts();
    (health_episodes(state, agents.clone()), store, agents)
}

pub(crate) fn file_health(root: &std::path::Path) -> HealthEpisodes {
    use wefton_storage::{
        st_audit_log::{AuditLogOptions, open_audit_log},
        st_store::{FileStoreOptions, open_file_store, storage_state_ports},
    };

    let store = open_file_store(FileStoreOptions {
        dir: root.to_path_buf(),
        lock_timeout: Duration::from_secs(1),
        max_cache_bytes: 0,
    });
    let audit = open_audit_log(AuditLogOptions {
        file: root.join("audit.jsonl"),
        lock_timeout: Duration::from_secs(1),
        max_segment_bytes: 100_000,
    });
    let state = storage_state_ports(store, audit, Box::new(MemFs), Box::new(MemCreds));
    health_episodes(Arc::new(state), parts().2)
}

pub(crate) fn err_unsupported() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "unsupported".into(),
        details: BTreeMap::new(),
    }
}

pub(crate) fn err_not_found() -> WeftonError {
    WeftonError {
        code: ErrorCode::NotFound,
        message: "not found".into(),
        details: BTreeMap::new(),
    }
}

pub(crate) fn err_conflict() -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: "conflict".into(),
        details: BTreeMap::new(),
    }
}

pub(crate) fn episode_id(candidate: &ReadHealthCandidate) -> String {
    match &candidate.key {
        UsageNoticeKey::ReadHealth {
            failure_episode_id, ..
        } => failure_episode_id.clone(),
        _ => String::new(),
    }
}

pub(crate) fn visible_reason(store: &MemStore) -> Option<String> {
    let rec = store.get_record(HEALTH_COLLECTION, PROJECT)?;
    match rec.fields.get("visible") {
        Some(JsonValue::Object(map)) => match map.get("reason") {
            Some(JsonValue::String(s)) => Some(s.clone()),
            _ => None,
        },
        _ => None,
    }
}

pub(crate) fn overflow_suppressed(store: &MemStore) -> u64 {
    let rec = match store.get_record(HEALTH_COLLECTION, PROJECT) {
        Some(r) => r,
        None => return 0,
    };
    match rec.fields.get("overflow") {
        Some(JsonValue::Object(map)) => match map.get("suppressed") {
            Some(JsonValue::Number(JsonNumber::Unsigned(v))) => *v,
            _ => 0,
        },
        _ => 0,
    }
}

pub(crate) fn max_slot_no(store: &MemStore) -> u64 {
    let rec = match store.get_record(HEALTH_COLLECTION, PROJECT) {
        Some(r) => r,
        None => return 0,
    };
    match rec.fields.get("slots") {
        Some(JsonValue::Array(items)) => items
            .iter()
            .filter_map(|v| {
                let map = v.as_object()?;
                match map.get("slot") {
                    Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Some(*n),
                    _ => None,
                }
            })
            .max()
            .unwrap_or(0),
        _ => 0,
    }
}

pub(crate) fn slot_count(store: &MemStore) -> usize {
    let rec = match store.get_record(HEALTH_COLLECTION, PROJECT) {
        Some(r) => r,
        None => return 0,
    };
    match rec.fields.get("slots") {
        Some(JsonValue::Array(items)) => items
            .iter()
            .filter(|v| {
                let Some(map) = v.as_object() else {
                    return false;
                };
                !map.get("tombstone")
                    .and_then(|x| match x {
                        JsonValue::Bool(b) => Some(*b),
                        _ => None,
                    })
                    .unwrap_or(false)
            })
            .count(),
        _ => 0,
    }
}

pub(crate) fn visible_cap_counts(store: &MemStore) -> Option<(u64, u64, u64)> {
    let rec = store.get_record(HEALTH_COLLECTION, PROJECT)?;
    let map = match rec.fields.get("visible") {
        Some(JsonValue::Object(m)) => m,
        _ => return None,
    };
    let cap = match map.get("cap") {
        Some(JsonValue::Number(JsonNumber::Unsigned(v))) => *v,
        _ => 0,
    };
    let occupied = match map.get("occupied") {
        Some(JsonValue::Number(JsonNumber::Unsigned(v))) => *v,
        _ => 0,
    };
    let pending = match map.get("pending_uncertain") {
        Some(JsonValue::Number(JsonNumber::Unsigned(v))) => *v,
        _ => 0,
    };
    Some((cap, occupied, pending))
}

pub(crate) fn overflow_last(store: &MemStore) -> (String, String) {
    let rec = store.get_record(HEALTH_COLLECTION, PROJECT).unwrap();
    let map = match rec.fields.get("overflow") {
        Some(JsonValue::Object(m)) => m,
        _ => return (String::new(), String::new()),
    };
    let binding = match map.get("last_binding") {
        Some(JsonValue::String(s)) => s.clone(),
        _ => String::new(),
    };
    let reason = match map.get("last_reason") {
        Some(JsonValue::String(s)) => s.clone(),
        _ => String::new(),
    };
    (binding, reason)
}

pub(crate) fn tombstone_slot(store: &MemStore, slot_no: u64, keep_open_index: bool) {
    store.patch_fields(HEALTH_COLLECTION, PROJECT, |fields| {
        let Some(JsonValue::Array(items)) = fields.get_mut("slots") else {
            panic!("missing slots");
        };
        let slot = items
            .iter_mut()
            .filter_map(JsonObjExt::as_object_mut)
            .find(|row| row.get("slot") == Some(&JsonValue::Number(JsonNumber::Unsigned(slot_no))))
            .expect("slot to tombstone");
        let binding = entry_str(slot, "source_binding").expect("source binding");
        let reason = entry_str(slot, "normalized_reason").expect("episode reason");
        slot.insert("tombstone".into(), JsonValue::Bool(true));
        slot.insert("materialized".into(), JsonValue::Bool(false));
        let compacted_at = if keep_open_index {
            UNIX_EPOCH
        } else {
            fixture_now()
        };
        slot.insert("compacted_at".into(), time_json(compacted_at));
        if !keep_open_index {
            slot.insert("episode_open".into(), JsonValue::Bool(false));
            fields
                .get_mut("episodes")
                .and_then(JsonObjExt::as_object_mut)
                .expect("episodes")
                .remove(&format!("{binding}\0{reason}"));
        }
        fields
            .get_mut("bindings")
            .and_then(JsonObjExt::as_object_mut)
            .expect("bindings")
            .remove(&binding);
    });
}

pub(crate) fn mark_slot_delivered_closed(
    store: &MemStore,
    slot_no: u64,
    settled_at: SystemTime,
    episode_ended: SystemTime,
    episode_open: bool,
) {
    store.patch_fields(HEALTH_COLLECTION, PROJECT, |fields| {
        let Some(JsonValue::Array(items)) = fields.get_mut("slots") else {
            return;
        };
        for item in items.iter_mut() {
            let Some(map) = item.as_object_mut() else {
                continue;
            };
            let this = match map.get("slot") {
                Some(JsonValue::Number(JsonNumber::Unsigned(v))) => *v,
                _ => continue,
            };
            if this != slot_no {
                continue;
            }
            map.insert("delivery".into(), JsonValue::String("delivered".into()));
            map.insert(
                "settled_at".into(),
                JsonValue::Number(JsonNumber::Unsigned(
                    settled_at.duration_since(UNIX_EPOCH).unwrap().as_secs(),
                )),
            );
            map.insert(
                "episode_ended_at".into(),
                JsonValue::Number(JsonNumber::Unsigned(
                    episode_ended.duration_since(UNIX_EPOCH).unwrap().as_secs(),
                )),
            );
            map.insert("episode_open".into(), JsonValue::Bool(episode_open));
        }
    });
}

pub(crate) fn fill_slots(
    health: &HealthEpisodes,
    store: &MemStore,
    count: usize,
    delivery: &str,
    episode_open: bool,
) {
    if count == 0 {
        return;
    }
    let base = max_slot_no(store);
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    let _candidate = record_attempt(
        health,
        &bind("bind-fill-0", "openai.codex"),
        &read,
        fixture_now(),
    )
    .unwrap()
    .expect("slot seed");
    if delivery != "pending" {
        mark_slot_delivered_closed(store, base + 1, fixture_now(), fixture_now(), episode_open);
    }
    if count == 1 {
        return;
    }
    let seeded = store
        .get_record(HEALTH_COLLECTION, PROJECT)
        .expect("seeded record")
        .fields;
    let canonicalize_delivered_times = |slot: &mut JsonValue| {
        if delivery != "pending" {
            let row = slot.as_object_mut().expect("seeded slot object");
            for field in ["settled_at", "episode_ended_at"] {
                let Some(JsonValue::Number(JsonNumber::Unsigned(secs))) = row.get(field) else {
                    panic!("expected fixture time in whole seconds");
                };
                let canonical = time_json(UNIX_EPOCH + Duration::from_secs(*secs));
                row.insert(field.into(), canonical);
            }
        }
    };
    let template_slot = match seeded.get("slots") {
        Some(JsonValue::Array(items)) => items.last().cloned().expect("seed slot"),
        _ => panic!("seed slots missing"),
    };
    let template_episode = match seeded.get("episodes") {
        Some(JsonValue::Object(map)) => map
            .get("bind-fill-0\0credential_access")
            .cloned()
            .expect("seed episode row"),
        _ => panic!("seed episodes missing"),
    };
    let template_status = match seeded.get("bindings") {
        Some(JsonValue::Object(map)) => map.get("bind-fill-0").cloned().expect("seed status row"),
        _ => panic!("seed bindings missing"),
    };
    let mut extra_slots = Vec::with_capacity(count - 1);
    let mut extra_episodes = Vec::with_capacity(count - 1);
    let mut extra_statuses = Vec::with_capacity(count - 1);
    for i in 1..count {
        let name = format!("bind-fill-{i}");
        let slot_no = base + i as u64 + 1;
        let episode_id = opaque_id_text(&new_id("hep").expect("unique seed hep id")).to_string();
        let attempt_id = opaque_id_text(&new_id("at").expect("unique seed at id")).to_string();
        let evaluation_id = opaque_id_text(&new_id("ev").expect("unique seed ev id")).to_string();
        let mut slot = template_slot.clone();
        if let Some(map) = slot.as_object_mut() {
            map.insert(
                "slot".into(),
                JsonValue::Number(JsonNumber::Unsigned(slot_no)),
            );
            map.insert("source_binding".into(), JsonValue::String(name.clone()));
            map.insert(
                "failure_episode_id".into(),
                JsonValue::String(episode_id.clone()),
            );
            map.insert("attempt_id".into(), JsonValue::String(attempt_id.clone()));
            map.insert("evaluation_id".into(), JsonValue::String(evaluation_id));
            if let Some(JsonValue::String(body)) = map.get("body").cloned() {
                map.insert(
                    "body".into(),
                    JsonValue::String(body.replace("bind-fill-0", &name)),
                );
            }
        }
        if i + 1 < count {
            canonicalize_delivered_times(&mut slot);
        }
        extra_slots.push(slot);
        let mut episode = template_episode.clone();
        if let Some(map) = episode.as_object_mut() {
            map.insert(
                "failure_episode_id".into(),
                JsonValue::String(episode_id.clone()),
            );
            map.insert(
                "slot".into(),
                JsonValue::Number(JsonNumber::Unsigned(slot_no)),
            );
        }
        extra_episodes.push((format!("{name}\0credential_access"), episode));
        let mut status = template_status.clone();
        if let Some(map) = status.as_object_mut() {
            map.insert("attempt_id".into(), JsonValue::String(attempt_id.clone()));
            map.insert(
                "failure_episode_id".into(),
                JsonValue::String(episode_id.clone()),
            );
        }
        extra_statuses.push((name, status));
    }
    let keyed: Vec<_> = extra_statuses
        .iter()
        .map(|(binding, status)| {
            let JsonValue::Object(mut fields) = status.clone() else {
                panic!("expected seeded binding status");
            };
            fields.insert("binding".into(), JsonValue::String(binding.clone()));
            fields.insert("capacity".into(), JsonValue::Null);
            StoredRecord {
                id: format!("{PROJECT}\u{1f}{binding}"),
                version: 1,
                fields,
            }
        })
        .collect();
    store
        .rows
        .lock()
        .unwrap()
        .entry("usage-health-bindings".into())
        .or_default()
        .extend(keyed);
    store.patch_fields(HEALTH_COLLECTION, PROJECT, |fields| {
        if let Some(JsonValue::Array(items)) = fields.get_mut("slots") {
            canonicalize_delivered_times(items.last_mut().expect("original seeded slot"));
            items.extend(extra_slots);
        }
        if let Some(JsonValue::Object(map)) = fields.get_mut("episodes") {
            map.extend(extra_episodes);
        }
        if let Some(JsonValue::Object(map)) = fields.get_mut("bindings") {
            map.extend(extra_statuses);
        }
        fields.insert(
            "next_slot".into(),
            JsonValue::Number(JsonNumber::Unsigned(base + count as u64 + 1)),
        );
    });
}

pub(crate) fn fixture_number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

pub(crate) fn watermark_retained(store: &MemStore, slot: u64) -> bool {
    slot_entries(store)
        .iter()
        .any(|entry| is_tombstone(entry) && entry.get("slot") == Some(&fixture_number(slot)))
}

pub(crate) fn seed_watermarks_at_boundary(store: &MemStore, now: SystemTime) -> (u64, u64, u64) {
    let next = max_slot_no(store) + 1;
    let cap = wefton_usage::health::candidate_store_cap();
    let last = next + cap - 3;
    store.patch_fields(HEALTH_COLLECTION, PROJECT, |fields| {
        let Some(JsonValue::Array(slots)) = fields.get_mut("slots") else {
            panic!("missing slots");
        };
        let template = slots
            .iter()
            .filter_map(JsonObjExt::as_object)
            .find(|row| is_tombstone(row) && row.get("compacted_at") == Some(&time_json(now)))
            .expect("watermark generated by a real compaction")
            .clone();
        for slot in (next..=last).rev() {
            let at = if slot == last {
                now - Duration::from_secs(2)
            } else {
                now - Duration::from_secs(1)
            };
            let mut row = template.clone();
            row.insert("slot".into(), fixture_number(slot));
            row.insert("compacted_at".into(), time_json(at));
            for (field, prefix) in [
                ("source_binding", "bind-retired"),
                ("failure_episode_id", "hep-retired"),
            ] {
                row.insert(field.into(), JsonValue::String(format!("{prefix}-{slot}")));
            }
            slots.push(JsonValue::Object(row));
        }
        fields.insert("next_slot".into(), fixture_number(last + 1));
    });
    (last, next, next + 1)
}

pub(crate) fn key_matches(candidate: &ReadHealthCandidate, binding: &str, reason: &str) -> bool {
    match &candidate.key {
        UsageNoticeKey::ReadHealth {
            project_id,
            source_binding,
            normalized_reason,
            ..
        } => project_id == PROJECT && source_binding == binding && normalized_reason == reason,
        _ => false,
    }
}

pub(crate) fn slot_entries(store: &MemStore) -> Vec<BTreeMap<String, JsonValue>> {
    let Some(rec) = store.get_record(HEALTH_COLLECTION, PROJECT) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(JsonValue::Array(items)) = rec.fields.get("slots") {
        for item in items {
            if let Some(map) = item.as_object() {
                out.push(map.clone());
            }
        }
    }
    out
}

pub(crate) fn is_tombstone(entry: &BTreeMap<String, JsonValue>) -> bool {
    entry.get("tombstone") == Some(&JsonValue::Bool(true))
}

pub(crate) fn entry_str(entry: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match entry.get(key) {
        Some(JsonValue::String(s)) => Some(s.clone()),
        _ => None,
    }
}

pub(crate) fn entry_u64(entry: &BTreeMap<String, JsonValue>, key: &str) -> Option<u64> {
    match entry.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(v))) => Some(*v),
        _ => None,
    }
}

pub(crate) fn time_json(at: SystemTime) -> JsonValue {
    let d = at.duration_since(UNIX_EPOCH).unwrap();
    JsonValue::Object(BTreeMap::from([
        (
            "secs".into(),
            JsonValue::Number(JsonNumber::Unsigned(d.as_secs())),
        ),
        (
            "nanos".into(),
            JsonValue::Number(JsonNumber::Unsigned(u64::from(d.subsec_nanos()))),
        ),
    ]))
}

pub(crate) fn compacted_count(store: &MemStore) -> u64 {
    let Some(rec) = store.get_record(HEALTH_COLLECTION, PROJECT) else {
        return 0;
    };
    match rec.fields.get("compacted") {
        Some(JsonValue::Number(JsonNumber::Unsigned(v))) => *v,
        _ => 0,
    }
}

pub(crate) fn binding_status(
    store: &MemStore,
    binding: &str,
) -> Option<BTreeMap<String, JsonValue>> {
    let rec = store.get_record(HEALTH_COLLECTION, PROJECT)?;
    if let Some(JsonValue::Object(map)) = rec.fields.get("bindings")
        && let Some(status) = map.get(binding).and_then(|value| value.as_object())
    {
        return Some(status.clone());
    }
    if let Some(JsonValue::Object(map)) = rec.fields.get("overflow_status")
        && map.get("binding").and_then(|value| match value {
            JsonValue::String(text) => Some(text.as_str()),
            _ => None,
        }) == Some(binding)
    {
        let mut status = map.clone();
        status.remove("binding");
        return Some(status);
    }
    let keyed = format!("{PROJECT}\u{1f}{binding}");
    let keyed_rec = store.get_record("usage-health-bindings", &keyed)?;
    let mut status = keyed_rec.fields.clone();
    status.remove("binding");
    Some(status)
}

pub(crate) fn binding_count(store: &MemStore) -> usize {
    let Some(rec) = store.get_record(HEALTH_COLLECTION, PROJECT) else {
        return 0;
    };
    match rec.fields.get("bindings") {
        Some(JsonValue::Object(map)) => map.len(),
        _ => 0,
    }
}

pub(crate) fn episode_count(store: &MemStore) -> usize {
    let Some(rec) = store.get_record(HEALTH_COLLECTION, PROJECT) else {
        return 0;
    };
    match rec.fields.get("episodes") {
        Some(JsonValue::Object(map)) => map.len(),
        _ => 0,
    }
}

pub(crate) fn row_counts(store: &MemStore) -> (usize, usize, usize, usize) {
    let entries = slot_entries(store);
    let tombstones = entries.iter().filter(|entry| is_tombstone(entry)).count();
    (
        entries.len(),
        tombstones,
        binding_count(store),
        episode_count(store),
    )
}

pub(crate) fn episode_keys(store: &MemStore) -> Vec<String> {
    let Some(rec) = store.get_record(HEALTH_COLLECTION, PROJECT) else {
        return Vec::new();
    };
    match rec.fields.get("episodes") {
        Some(JsonValue::Object(map)) => map.keys().cloned().collect(),
        _ => Vec::new(),
    }
}

pub(crate) trait JsonObjExt {
    fn as_object_mut(&mut self) -> Option<&mut BTreeMap<String, JsonValue>>;
    fn as_object(&self) -> Option<&BTreeMap<String, JsonValue>>;
}

impl JsonObjExt for JsonValue {
    fn as_object_mut(&mut self) -> Option<&mut BTreeMap<String, JsonValue>> {
        match self {
            JsonValue::Object(map) => Some(map),
            _ => None,
        }
    }
    fn as_object(&self) -> Option<&BTreeMap<String, JsonValue>> {
        match self {
            JsonValue::Object(map) => Some(map),
            _ => None,
        }
    }
}
