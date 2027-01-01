#![allow(dead_code)]

use super::*;
use std::sync::Mutex;
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::credentials::CredentialPort;
use wefton_state_ports::filesystem::FilesystemPort;
use wefton_state_ports::store::{
    DurableCommit, InsertRecord, StatePorts, StorePort, VersionedPatch,
};

fn unsupported(what: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!("fake port does not support {what}"),
        details: BTreeMap::new(),
    }
}

pub(crate) struct FakeStore {
    inner: Mutex<BTreeMap<(String, String), StoredRecord>>,
    pub(crate) obligations: Mutex<Vec<wefton_state_ports::store::AuditObligation>>,
    fail_get: Mutex<Vec<String>>,
    pub(crate) miss_once: Mutex<Option<(String, String)>>,
}

impl FakeStore {
    fn new() -> Self {
        FakeStore {
            inner: Mutex::new(BTreeMap::new()),
            obligations: Mutex::new(Vec::new()),
            fail_get: Mutex::new(Vec::new()),
            miss_once: Mutex::new(None),
        }
    }

    pub(crate) fn seed(&self, collection: &str, record: StoredRecord) {
        self.inner
            .lock()
            .expect("fake store lock")
            .insert((collection.to_string(), record.id.clone()), record);
    }

    /// Makes the next `get` calls on `collection` fail, so tests can induce
    /// a real store read failure through the production path.
    pub(crate) fn fail_get_for(&self, collection: &str) {
        self.fail_get
            .lock()
            .expect("fake store lock")
            .push(collection.to_string());
    }
}

impl StorePort for FakeStore {
    #[rustfmt::skip]
    fn commit_audited_at_head(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
        obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        wefton_state_ports::store::validate_audited_batch(changes, obligations)?;
        let mut rows = self.inner.lock().expect("fake store lock");
        let [wefton_state_ports::store::AuditedChange::Replace { collection, record }] = changes else {
            return Err(unsupported("batch shape"));
        };
        let key = (collection.clone(), record.id.clone());
        if rows.get(&key).map(|old| old.version) != Some(record.version) {
            return Err(WeftonError { code: ErrorCode::Conflict, message: "version conflict".into(), details: BTreeMap::new() });
        }
        let mut next = record.clone();
        next.version = next.version.checked_add(1).ok_or_else(|| unsupported("version overflow"))?;
        rows.insert(key, next);
        self.obligations.lock().expect("fake audit lock").extend_from_slice(obligations);
        Ok(DurableCommit { value: () })
    }
    fn commit_audited(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
        obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        use wefton_state_ports::store::AuditedChange;
        wefton_state_ports::store::validate_audited_batch(changes, obligations)?;
        let conflict = |message: &str| WeftonError {
            code: ErrorCode::Conflict,
            message: message.to_string(),
            details: BTreeMap::new(),
        };
        let mut rows = self.inner.lock().expect("fake store lock");
        let mut next_rows = rows.clone();
        for change in changes {
            match change {
                AuditedChange::Insert { collection, record } => {
                    let key = (collection.clone(), record.id.clone());
                    if next_rows.contains_key(&key) {
                        return Err(conflict("record already exists"));
                    }
                    next_rows.insert(
                        key,
                        StoredRecord {
                            id: record.id.clone(),
                            version: 1,
                            fields: record.fields.clone(),
                        },
                    );
                }
                AuditedChange::Replace { collection, record } => {
                    let key = (collection.clone(), record.id.clone());
                    if next_rows.get(&key).map(|old| old.version) != Some(record.version) {
                        return Err(conflict("version conflict"));
                    }
                    let mut next = record.clone();
                    next.version += 1;
                    next_rows.insert(key, next);
                }
                AuditedChange::Delete {
                    collection,
                    id,
                    version,
                } => {
                    let key = (collection.clone(), id.clone());
                    if next_rows.get(&key).map(|old| old.version) != Some(*version) {
                        return Err(conflict("version conflict"));
                    }
                    next_rows.remove(&key);
                }
                AuditedChange::Fence { .. } => return Err(unsupported("fence")),
            }
        }
        *rows = next_rows;
        self.obligations
            .lock()
            .expect("fake audit lock")
            .extend_from_slice(obligations);
        Ok(DurableCommit { value: () })
    }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        if self
            .miss_once
            .lock()
            .unwrap()
            .take_if(|(c, key)| c.as_str() == collection && key.as_str() == id)
            .is_some()
        {
            return Ok(None);
        }
        if self
            .fail_get
            .lock()
            .expect("fake store lock")
            .contains(&collection.to_string())
        {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: format!("r5 fake store failed get on {collection}"),
                details: BTreeMap::new(),
            });
        }
        Ok(self
            .inner
            .lock()
            .expect("fake store lock")
            .get(&(collection.to_string(), id.to_string()))
            .cloned())
    }

    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Ok(self
            .inner
            .lock()
            .expect("fake store lock")
            .iter()
            .filter(|((coll, _), _)| coll == collection)
            .map(|(_, record)| record.clone())
            .filter(|record| predicate(record))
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
        self.seed(collection, stored.clone());
        Ok(DurableCommit { value: stored })
    }

    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let mut guard = self.inner.lock().expect("fake store lock");
        let key = (collection.to_string(), id.to_string());
        let current = guard.get(&key).cloned().ok_or_else(|| WeftonError {
            code: ErrorCode::NotFound,
            message: "agent not found".to_string(),
            details: BTreeMap::new(),
        })?;
        if let Some(expected) = expected_version
            && current.version != expected
        {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "version conflict".to_string(),
                details: BTreeMap::new(),
            });
        }
        let mut draft = current.clone();
        match mutator(&mut draft)? {
            Some(next) => {
                let committed = StoredRecord {
                    version: current.version + 1,
                    ..next
                };
                guard.insert(key, committed.clone());
                Ok(DurableCommit { value: committed })
            }
            None => Ok(DurableCommit { value: current }),
        }
    }

    fn update_many(
        &self,
        collection: &str,
        patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        let mut guard = self.inner.lock().expect("fake store lock");
        let mut out = Vec::new();
        for patch in patches {
            let key = (collection.to_string(), patch.id.clone());
            let current = guard.get(&key).cloned().ok_or_else(|| WeftonError {
                code: ErrorCode::NotFound,
                message: "record not found".to_string(),
                details: BTreeMap::new(),
            })?;
            if current.version != patch.version {
                return Err(WeftonError {
                    code: ErrorCode::Conflict,
                    message: "version conflict".to_string(),
                    details: BTreeMap::new(),
                });
            }
            let mut next = current.clone();
            for (key, value) in &patch.patch {
                next.fields.insert(key.clone(), value.clone());
            }
            next.version += 1;
            guard.insert(key, next.clone());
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
        let mut guard = self.inner.lock().expect("fake store lock");
        let key = (collection.to_string(), id.to_string());
        if let Some(record) = guard.get(&key)
            && expected_version.is_some_and(|version| version != record.version)
        {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "version conflict".to_string(),
                details: BTreeMap::new(),
            });
        }
        Ok(DurableCommit {
            value: guard.remove(&key).is_some(),
        })
    }

    fn prune(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        let mut guard = self.inner.lock().expect("fake store lock");
        let ids: Vec<String> = guard
            .iter()
            .filter(|((coll, _), record)| coll == collection && predicate(record))
            .map(|((_, id), _)| id.clone())
            .collect();
        if !dry_run {
            for id in &ids {
                guard.remove(&(collection.to_string(), id.clone()));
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
        let mut guard = self.inner.lock().expect("fake store lock");
        let victims: Vec<StoredRecord> = guard
            .iter()
            .filter(|((coll, _), record)| coll == collection && predicate(record))
            .map(|(_, record)| record.clone())
            .collect();
        let mut ids = Vec::new();
        for victim in &victims {
            let summary = summarize(victim)?;
            guard.insert(
                (archive_collection.to_string(), summary.id.clone()),
                StoredRecord {
                    id: summary.id.clone(),
                    version: 1,
                    fields: summary.fields.clone(),
                },
            );
            guard.remove(&(collection.to_string(), victim.id.clone()));
            ids.push(victim.id.clone());
        }
        Ok(DurableCommit { value: ids })
    }

    fn acquire_file_lock(
        &self,
        lock_file: &std::path::Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        if lock_file != std::path::Path::new("locks/effect-authorization.lock") {
            let rows = self.inner.lock().unwrap();
            assert!(
                rows.iter().any(|((collection, _), row)| {
                    collection == "projects"
                        && lock_file
                            == std::path::Path::new(&format!("locks/project-{}.lock", row.id))
                }),
                "unexpected lock {lock_file:?}"
            );
        }
        Ok(Box::new(AuthorityLock))
    }
}

struct AuthorityLock;
impl wefton_state_ports::store::AdvisoryLock for AuthorityLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

struct FakeAudit {
    records: Mutex<Vec<wefton_state_ports::audit::AuditRecord>>,
}
struct FakeFilesystem;
struct FakeCredentials;

impl AuditPort for FakeAudit {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        Ok(Vec::new())
    }
    fn read_since(
        &self,
        after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        Ok(self
            .records
            .lock()
            .expect("audit lock")
            .iter()
            .filter(|record| record.seq > after_seq)
            .cloned()
            .collect())
    }
    fn append(
        &self,
        _event: &wefton_state_ports::audit::SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditRecord, WeftonError> {
        Err(unsupported("audit append"))
    }
    fn verify(
        &self,
        _options: &wefton_state_ports::audit::AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> {
        Err(unsupported("audit verify"))
    }
    fn archive(
        &self,
        _request: &wefton_state_ports::audit::AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> {
        Err(unsupported("audit archive"))
    }
}

impl FilesystemPort for FakeFilesystem {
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
        Err(unsupported("entry_stat"))
    }
    fn real_path(&self, path: &std::path::Path) -> Result<std::path::PathBuf, WeftonError> {
        Ok(path.to_path_buf())
    }
    fn readable_dir(&self, _path: &std::path::Path) -> Result<bool, WeftonError> {
        Ok(false)
    }
    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
        Err(unsupported("checked_path"))
    }
    fn acquire(
        &self,
        _request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> {
        Err(unsupported("acquire"))
    }
}

impl CredentialPort for FakeCredentials {
    fn save(
        &self,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
        _value: &[u8],
    ) -> Result<DurableCommit<wefton_state_ports::credentials::CredentialReference>, WeftonError>
    {
        Err(unsupported("save"))
    }
    fn acquire(
        &self,
        _reference: &wefton_state_ports::credentials::CredentialReference,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn wefton_state_ports::credentials::CredentialLease>, WeftonError> {
        Err(unsupported("acquire"))
    }
}

pub(crate) struct FakePorts {
    pub(crate) store: FakeStore,
    audit: FakeAudit,
    filesystem: FakeFilesystem,
    credentials: FakeCredentials,
}

impl FakePorts {
    pub(crate) fn seed_audit(&self, record: wefton_state_ports::audit::AuditRecord) {
        self.audit.records.lock().expect("audit lock").push(record);
    }
    pub(crate) fn new() -> Self {
        FakePorts {
            store: FakeStore::new(),
            audit: FakeAudit {
                records: Mutex::new(Vec::new()),
            },
            filesystem: FakeFilesystem,
            credentials: FakeCredentials,
        }
    }
}

impl StatePorts for FakePorts {
    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(&self.store)
    }
    fn store(&self) -> &dyn StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        &self.filesystem
    }
    fn credentials(&self) -> &dyn CredentialPort {
        &self.credentials
    }
}

pub(crate) struct FakeClock {
    pub(crate) seconds: std::sync::atomic::AtomicU64,
    pub(crate) calls: std::sync::atomic::AtomicUsize,
}

impl FakeClock {
    pub(crate) fn new(seconds: u64) -> Self {
        Self {
            seconds: std::sync::atomic::AtomicU64::new(seconds),
            calls: std::sync::atomic::AtomicUsize::new(0),
        }
    }
}

impl wefton_execution_ports::clock::ClockPort for FakeClock {
    fn now(&self) -> SystemTime {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        sys_secs(self.seconds.load(std::sync::atomic::Ordering::SeqCst))
    }

    fn sleep(&self, _ms: u64) {}

    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(unsupported("reconcile clock"))
    }
}

#[path = "encode_agent.rs"]
mod agent_record;
pub(crate) use agent_record::encode_agent;

pub(crate) fn fmt_iso(moment: SystemTime) -> String {
    let duration = moment.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO);
    let days = (duration.as_secs() / 86_400) as i64;
    let clock = duration.as_secs() % 86_400;
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let day_of_era = z - era * 146097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36524 - day_of_era / 146096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    let full_year = if month <= 2 { year + 1 } else { year };
    let millis = duration.subsec_millis();
    format!(
        "{full_year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        clock / 3600,
        clock % 3600 / 60,
        clock % 60
    )
}

pub(crate) fn put_project(ports: &FakePorts, id: &str, name: &str) {
    let mut fields = BTreeMap::new();
    string_field(&mut fields, "name", name);
    string_field(&mut fields, "createdAt", &fmt_iso(sys_secs(1_700_000_000)));
    ports.store.seed(
        "projects",
        StoredRecord {
            id: id.to_string(),
            version: 1,
            fields,
        },
    );
}

pub(crate) fn base_agent(id: &str, project: &str, created_secs: u64) -> AgentRecord {
    AgentRecord {
        id: id.to_string(),
        project_id: project.to_string(),
        name: None,
        role: AgentRole::Worker,
        runtime_plugin_id: "test.runtime".to_string(),
        model_id: None,
        model_selection: ModelSelection {
            model: ModelSelectionSource::Cell,
            effort: ModelSelectionSource::Cell,
        },
        effort: None,
        parent_agent_id: None,
        spawned_by_agent_id: None,
        permissions: Vec::new(),
        worktree: None,
        worktree_of: None,
        purpose: None,
        options: None,
        refs: Vec::new(),
        status: AgentStatus::Idle,
        created_at: sys_secs(created_secs),
        current_turn: None,
        retired_at: None,
        retired_by: None,
    }
}

pub(crate) fn encode_turn(turn: &CurrentTurn) -> JsonValue {
    let mut fields = BTreeMap::new();
    string_field(&mut fields, "turnId", &turn.turn_id);
    string_field(&mut fields, "sessionId", &turn.session_id);
    string_field(&mut fields, "messageId", &turn.message_id);
    string_field(&mut fields, "startedAt", &fmt_iso(turn.started_at));
    match turn.last_event_at {
        Some(moment) => string_field(&mut fields, "lastEventAt", &fmt_iso(moment)),
        None => {
            fields.insert("lastEventAt".to_string(), JsonValue::Null);
        }
    }
    fields.insert("write".to_string(), JsonValue::Bool(turn.write));
    match &turn.run_id {
        Some(run) => string_field(&mut fields, "runId", run),
        None => {
            fields.insert("runId".to_string(), JsonValue::Null);
        }
    }
    if let Some(epoch) = &turn.owner_epoch {
        string_field(&mut fields, "ownerEpoch", epoch);
    }
    JsonValue::Object(fields)
}

pub(crate) struct MessageSeed<'a> {
    pub(crate) id: &'a str,
    pub(crate) project: &'a str,
    pub(crate) from: &'a str,
    pub(crate) to: &'a str,
    pub(crate) kind: &'a str,
    pub(crate) state: &'a str,
    pub(crate) seq: i64,
    pub(crate) queued_at: Option<&'a str>,
}

pub(crate) fn put_message(ports: &FakePorts, seed: &MessageSeed<'_>) {
    let mut fields = BTreeMap::new();
    string_field(&mut fields, "project_id", seed.project);
    string_field(&mut fields, "from", seed.from);
    string_field(&mut fields, "to", seed.to);
    string_field(&mut fields, "type", seed.kind);
    string_field(&mut fields, "delivery_state", seed.state);
    fields.insert(
        "seq".to_string(),
        JsonValue::Number(JsonNumber::Signed(seed.seq)),
    );
    match seed.queued_at {
        Some(moment) => string_field(&mut fields, "queued_at", moment),
        None => {
            fields.insert("queued_at".to_string(), JsonValue::Null);
        }
    }
    ports.store.seed(
        "messages",
        StoredRecord {
            id: seed.id.to_string(),
            version: 1,
            fields,
        },
    );
}

pub(crate) fn put_session(ports: &FakePorts, agent_id: &str, transport: &str, write_access: &str) {
    let mut fields = BTreeMap::new();
    string_field(&mut fields, "transport", transport);
    string_field(&mut fields, "writeAccess", write_access);
    string_field(&mut fields, "createdAt", &fmt_iso(sys_secs(1_700_000_100)));
    ports.store.seed(
        "runtime-sessions",
        StoredRecord {
            id: agent_id.to_string(),
            version: 1,
            fields,
        },
    );
}

pub(crate) fn refs_fixture(ports: &FakePorts) -> (String, Vec<String>) {
    put_project(ports, "proj-a", "alpha");
    let mut holder = base_agent(
        "agent_000000000000000000000000000091",
        "proj-a",
        1_700_000_091,
    );
    holder.worktree = Some("/work/holder".to_string());
    put_agent(ports, &holder);
    let mut targets = Vec::new();
    for (index, suffix) in [
        "092", "093", "094", "095", "096", "097", "098", "099", "100",
    ]
    .iter()
    .enumerate()
    {
        let mut target = base_agent(
            &format!("agent_000000000000000000000000000{suffix}"),
            "proj-a",
            1_700_000_092 + index as u64,
        );
        target.worktree = Some(format!("/work/target-{suffix}"));
        put_agent(ports, &target);
        targets.push(target.id.clone());
    }
    (holder.id.clone(), targets)
}

pub(crate) fn string_field(fields: &mut BTreeMap<String, JsonValue>, key: &str, value: &str) {
    fields.insert(key.to_string(), JsonValue::String(value.to_string()));
}

pub(crate) fn reason_of(error: &WeftonError) -> Option<String> {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => Some(reason.clone()),
        _ => None,
    }
}

pub(crate) fn carol_fixture(ports: &FakePorts, turn: Option<CurrentTurn>) -> AgentRecord {
    put_project(ports, "proj-a", "alpha");
    let mut carol = base_agent(
        "agent_000000000000000000000000000001",
        "proj-a",
        1_700_000_010,
    );
    carol.name = Some("carol".to_string());
    carol.current_turn = turn;
    put_agent(ports, &carol);
    carol
}

pub(crate) fn registry_of(ports: Arc<FakePorts>) -> wefton_agents::agent_registry::AgentRegistry {
    let state: Arc<dyn wefton_state_ports::store::StatePorts> = ports;
    wefton_agents::agent_registry::agent_registry(
        state,
        Arc::new(agent_registry_fakes::FakeClock::new(0)),
    )
}

pub(crate) fn sys_secs(secs: u64) -> SystemTime {
    UNIX_EPOCH
        .checked_add(Duration::from_secs(secs))
        .expect("fixture time")
}

pub(crate) fn put_agent(ports: &FakePorts, agent: &AgentRecord) {
    ports.store.seed("agents", encode_agent(agent));
}

pub(crate) fn scoped_audit_fixture() -> Arc<FakePorts> {
    let ports = Arc::new(FakePorts::new());
    put_project(&ports, "proj-a", "alpha");
    put_agent(&ports, &base_agent("idle", "proj-a", 1_700_000_001));
    for (seq, scope, time) in [(1, "agent:idle", 20), (2, "agent:other", 30)] {
        ports.seed_audit(wefton_state_ports::audit::AuditRecord {
            seq,
            ts: sys_secs(time),
            actor: "human:operator".to_string(),
            action: "agent.spawn".to_string(),
            scope: JsonValue::String(scope.to_string()),
            correlation_id: JsonValue::Null,
            data: JsonValue::Null,
            prev_hash: String::new(),
            hash: String::new(),
            raw: wefton_foundation::core_error::JsonValue::Null,
        });
    }
    ports
}

pub(crate) fn matching_audit_fixture() -> Arc<FakePorts> {
    let ports = Arc::new(FakePorts::new());
    put_project(&ports, "proj-a", "alpha");
    let idle = base_agent("idle", "proj-a", 1_700_000_001);
    let mut busy = base_agent("busy", "proj-a", 1_700_000_002);
    busy.status = AgentStatus::Busy;
    busy.current_turn = Some(CurrentTurn {
        turn_id: "turn".to_string(),
        session_id: "session".to_string(),
        message_id: "message".to_string(),
        started_at: sys_secs(10),
        last_event_at: Some(sys_secs(11)),
        write: false,
        run_id: None,
        owner_epoch: None,
    });
    put_agent(&ports, &idle);
    put_agent(&ports, &busy);
    for (seq, agent, time) in [(1, "idle", 20), (2, "busy", 30)] {
        ports.seed_audit(wefton_state_ports::audit::AuditRecord {
            seq,
            ts: sys_secs(time),
            actor: format!("agent:{agent}"),
            action: "message.send".to_string(),
            scope: JsonValue::String("project:proj-a".to_string()),
            correlation_id: JsonValue::Null,
            data: JsonValue::Null,
            prev_hash: String::new(),
            hash: String::new(),
            raw: wefton_foundation::core_error::JsonValue::Null,
        });
    }
    ports
}
