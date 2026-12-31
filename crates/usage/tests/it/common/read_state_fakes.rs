use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::usage_records::{
    MeasurementBasis, PoolModelAssociation, QuotaIdentity, QuotaReading, ReadAttempt,
    ReadAttemptStatus, ReadingCompleteness, ReadingValidity, ResetSemantics, UsageBinding,
    UsageBindingHealth, UsageReadSnapshot, UsageSourceEvidence,
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_foundation::core_ids::{new_id, opaque_id_text};
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort, StoredRecord,
};
use wefton_usage::read_state::{ReadState, reading_validity, record_read};
use wefton_usage_rules::read_parse::{NormalizedRead, NormalizedWindow};

fn fake_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "fake store unavailable".to_string(),
        details: BTreeMap::new(),
    }
}

pub struct FakeStore {
    records: Mutex<BTreeMap<(String, String), StoredRecord>>,
    fail: Mutex<bool>,
    audited: Mutex<bool>,
    busy: Mutex<bool>,
}

impl FakeStore {
    fn with_data() -> FakeStore {
        FakeStore {
            records: Mutex::new(BTreeMap::new()),
            fail: Mutex::new(false),
            audited: Mutex::new(false),
            busy: Mutex::new(false),
        }
    }

    fn broken(&self) -> bool {
        *self
            .fail
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[allow(dead_code)]
    pub fn enable_audited(&self) {
        *self.audited.lock().unwrap() = true;
    }

    #[allow(dead_code)]
    pub fn set_busy(&self) {
        *self.busy.lock().unwrap() = true;
    }

    pub fn raw_records(&self) -> Vec<StoredRecord> {
        self.records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .cloned()
            .collect()
    }
}

struct FakeLock;

impl AdvisoryLock for FakeLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }

    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

impl StorePort for FakeStore {
    fn commit_audited(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
        obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        if !*self.audited.lock().unwrap() {
            return Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Unsupported,
                message: "audited commit not implemented".into(),
                details: std::collections::BTreeMap::from([(
                    "reason".into(),
                    wefton_foundation::core_error::JsonValue::String(
                        "audited_commit_not_implemented".into(),
                    ),
                )]),
            });
        }
        wefton_state_ports::store::validate_audited_batch(changes, obligations)?;
        let mut records = self.records.lock().unwrap();
        for change in changes {
            let wefton_state_ports::store::AuditedChange::Insert { collection, record } = change
            else {
                return Err(fake_error());
            };
            if records.contains_key(&(collection.clone(), record.id.clone())) {
                return Err(WeftonError {
                    code: wefton_foundation::core_error::ErrorCode::Conflict,
                    message: "exists".into(),
                    details: Default::default(),
                });
            }
        }
        for change in changes {
            let wefton_state_ports::store::AuditedChange::Insert { collection, record } = change
            else {
                unreachable!()
            };
            records.insert(
                (collection.clone(), record.id.clone()),
                StoredRecord {
                    id: record.id.clone(),
                    version: 1,
                    fields: record.fields.clone(),
                },
            );
        }
        for obligation in obligations {
            records.insert(
                ("test-audit-obligations".into(), obligation.key.clone()),
                StoredRecord {
                    id: obligation.key.clone(),
                    version: 1,
                    fields: BTreeMap::from([(
                        "event".into(),
                        wefton_state_ports::audit::sanitized_audit_event_value(&obligation.event)
                            .clone(),
                    )]),
                },
            );
        }
        Ok(DurableCommit { value: () })
    }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        if self.broken() {
            return Err(fake_error());
        }
        Ok(self
            .records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&(collection.to_string(), id.to_string()))
            .cloned())
    }

    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        if self.broken() {
            return Err(fake_error());
        }
        let locked = self
            .records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut out: Vec<StoredRecord> = Vec::new();
        for ((name, _), record) in locked.iter() {
            if name == collection && predicate(record) {
                out.push(record.clone());
            }
        }
        Ok(out)
    }

    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if self.broken() {
            return Err(fake_error());
        }
        let mut records = self
            .records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let key = (collection.to_string(), record.id.clone());
        if records.contains_key(&key) {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "fake record already exists".to_string(),
                details: BTreeMap::new(),
            });
        }
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        records.insert(key, stored.clone());
        Ok(DurableCommit { value: stored })
    }

    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if self.broken() {
            return Err(fake_error());
        }
        let mut records = self
            .records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let key = (collection.to_string(), id.to_string());
        let Some(current) = records.get(&key).cloned() else {
            return Err(WeftonError {
                code: ErrorCode::NotFound,
                message: "fake record not found".to_string(),
                details: BTreeMap::new(),
            });
        };
        if expected_version.is_some_and(|version| version != current.version) {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "fake version conflict".to_string(),
                details: BTreeMap::new(),
            });
        }
        let mut working = current.clone();
        match mutator(&mut working)? {
            Some(next) => {
                let stored = StoredRecord {
                    id: next.id.clone(),
                    version: current.version + 1,
                    fields: next.fields.clone(),
                };
                records.insert(key, stored.clone());
                Ok(DurableCommit { value: stored })
            }
            None => Ok(DurableCommit { value: current }),
        }
    }

    fn update_many(
        &self,
        _collection: &str,
        _patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(fake_error())
    }

    fn delete(
        &self,
        collection: &str,
        id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        if self.broken() {
            return Err(fake_error());
        }
        Ok(DurableCommit {
            value: self
                .records
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&(collection.to_string(), id.to_string()))
                .is_some(),
        })
    }

    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(fake_error())
    }

    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(fake_error())
    }

    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        if *self.busy.lock().unwrap() {
            return Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::IoError,
                message: "busy".into(),
                details: BTreeMap::from([(
                    "reason".into(),
                    wefton_foundation::core_error::JsonValue::String("lock_timeout".into()),
                )]),
            });
        }
        Ok(Box::new(FakeLock))
    }
}

struct FakeAudit;
struct FakeFilesystem;
struct FakeCredentials;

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
        Err(fake_error())
    }

    fn verify(
        &self,
        _options: &wefton_state_ports::audit::AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> {
        Err(fake_error())
    }

    fn archive(
        &self,
        _request: &wefton_state_ports::audit::AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> {
        Err(fake_error())
    }
}

impl wefton_state_ports::filesystem::FilesystemPort for FakeFilesystem {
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
        Err(fake_error())
    }

    fn real_path(&self, _path: &std::path::Path) -> Result<std::path::PathBuf, WeftonError> {
        Err(fake_error())
    }

    fn readable_dir(&self, _path: &std::path::Path) -> Result<bool, WeftonError> {
        Err(fake_error())
    }

    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
        Err(fake_error())
    }

    fn acquire(
        &self,
        _request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> {
        Err(fake_error())
    }
}

impl wefton_state_ports::credentials::CredentialPort for FakeCredentials {
    fn save(
        &self,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
        _value: &[u8],
    ) -> Result<DurableCommit<wefton_state_ports::credentials::CredentialReference>, WeftonError>
    {
        Err(fake_error())
    }

    fn acquire(
        &self,
        _reference: &wefton_state_ports::credentials::CredentialReference,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn wefton_state_ports::credentials::CredentialLease>, WeftonError> {
        Err(fake_error())
    }
}

pub struct FakePorts {
    pub store: FakeStore,
    audit: FakeAudit,
    filesystem: FakeFilesystem,
    credentials: FakeCredentials,
}

impl FakePorts {
    pub fn working() -> Arc<FakePorts> {
        Arc::new(FakePorts {
            store: FakeStore::with_data(),
            audit: FakeAudit,
            filesystem: FakeFilesystem,
            credentials: FakeCredentials,
        })
    }

    #[allow(dead_code)]
    pub fn reopen(&self) -> Arc<FakePorts> {
        let reopened = Self::working();
        *reopened.store.records.lock().unwrap() = self.store.records.lock().unwrap().clone();
        *reopened.store.audited.lock().unwrap() = *self.store.audited.lock().unwrap();
        reopened
    }

    pub fn broken() -> Arc<FakePorts> {
        Arc::new(FakePorts {
            store: FakeStore {
                records: Mutex::new(BTreeMap::new()),
                fail: Mutex::new(true),
                audited: Mutex::new(false),
                busy: Mutex::new(false),
            },
            audit: FakeAudit,
            filesystem: FakeFilesystem,
            credentials: FakeCredentials,
        })
    }
}

impl StatePorts for FakePorts {
    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(&self.store)
    }

    fn store(&self) -> &dyn StorePort {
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
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let shifted = if month <= 2 { year - 1 } else { year };
    let era = if shifted >= 0 { shifted } else { shifted - 399 } / 400;
    let year_of_era = shifted - era * 400;
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146097 + day_of_era - 719468
}

pub fn at(iso: &str) -> SystemTime {
    let (date, time) = iso.split_once('T').unwrap_or((iso, "00:00:00Z"));
    let year: i64 = date[0..4].parse().unwrap_or(1970);
    let month: i64 = date[5..7].parse().unwrap_or(1);
    let day: i64 = date[8..10].parse().unwrap_or(1);
    let hour: i64 = time[0..2].parse().unwrap_or(0);
    let minute: i64 = time[3..5].parse().unwrap_or(0);
    let (second, millis) = match time[6..].split_once('.') {
        Some((second, rest)) => (
            second.parse().unwrap_or(0),
            rest.trim_end_matches('Z').parse().unwrap_or(0),
        ),
        None => (time[6..].trim_end_matches('Z').parse().unwrap_or(0), 0),
    };
    let days = days_from_civil(year, month, day);
    let whole = days * 86400 + hour * 3600 + minute * 60 + second;
    if whole >= 0 {
        UNIX_EPOCH + Duration::from_secs(whole as u64) + Duration::from_millis(millis)
    } else {
        UNIX_EPOCH - Duration::from_secs(whole.unsigned_abs()) + Duration::from_millis(millis)
    }
}

pub fn binding(project: &str, runtime: &str, source: &str) -> UsageBinding {
    UsageBinding {
        project_id: project.to_string(),
        runtime_or_route_id: runtime.to_string(),
        opaque_source_binding: source.to_string(),
        pool_model_associations: vec![PoolModelAssociation {
            pool: "codex".to_string(),
            model_scope: None,
        }],
        selected_at: at("2026-10-26T06:00:00Z"),
        assigned_at: None,
        statuses: BTreeMap::new(),
        agent_id: Some("agent-test".to_string()),
        current_turn: None,
        latest_admitted_turn_start: None,
        configured: true,
    }
}

pub fn seed_text(store: &FakeStore, collection: &str, id: &str, name: &str, text: &str) {
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.to_string(),
                fields: BTreeMap::from([(name.to_string(), JsonValue::String(text.to_string()))]),
            },
        )
        .expect("seed record");
}

pub fn record_contains(record: &StoredRecord, needle: &str) -> bool {
    fn walk(value: &JsonValue, needle: &str) -> bool {
        match value {
            JsonValue::String(text) => text.contains(needle),
            JsonValue::Array(items) => items.iter().any(|item| walk(item, needle)),
            JsonValue::Object(fields) => fields.values().any(|field| walk(field, needle)),
            JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) => false,
        }
    }
    record.fields.values().any(|field| walk(field, needle))
}

pub fn quota(
    project: &str,
    runtime: &str,
    source: &str,
    pool: &str,
    window: &str,
) -> QuotaIdentity {
    QuotaIdentity {
        project_id: project.to_string(),
        runtime_or_route_id: runtime.to_string(),
        opaque_source_id: source.to_string(),
        pool: pool.to_string(),
        window: window.to_string(),
        model_scope: None,
    }
}

pub fn prev_reading(
    identity: QuotaIdentity,
    used: f64,
    observed: SystemTime,
    reset: SystemTime,
    episode: &str,
) -> QuotaReading {
    QuotaReading {
        quota: identity,
        record_id: "read_prev".to_string(),
        sequence: 7,
        observed_at_utc: observed,
        used_percent: Some(used),
        remaining_percent: Some(100.0 - used),
        reset_at_utc: Some(reset),
        reset_semantics: ResetSemantics::Unknown,
        quota_episode_id: episode.to_string(),
        source_evidence: UsageSourceEvidence {
            source_id: "openai.codex".to_string(),
            source_version: None,
            runtime_version: None,
            probed_at: None,
            evidence_refs: Vec::new(),
        },
        basis: Some(MeasurementBasis::Measured),
        completeness: ReadingCompleteness::Complete,
        validity: ReadingValidity::Valid,
        reason: None,
        history_incomplete: false,
    }
}

pub fn success_health(
    project: &str,
    source: &str,
    last_success: Option<SystemTime>,
    attempt_at: SystemTime,
) -> UsageBindingHealth {
    UsageBindingHealth {
        project_id: project.to_string(),
        opaque_source_binding: source.to_string(),
        latest_attempt: ReadAttempt {
            attempt_id: "attempt_prev".to_string(),
            observed_at_utc: attempt_at,
            status: ReadAttemptStatus::Success,
            reason: None,
        },
        last_success_at: last_success,
        failure_episode_id: None,
    }
}

pub fn failed_health(
    project: &str,
    source: &str,
    last_success: Option<SystemTime>,
    attempt_at: SystemTime,
) -> UsageBindingHealth {
    let mut health = success_health(project, source, last_success, attempt_at);
    health.latest_attempt.status = ReadAttemptStatus::Failed;
    health.latest_attempt.reason = Some("read_failure".to_string());
    health
}

pub fn validity_case(
    check_minutes: u64,
    fresh_age_secs: u64,
    bound_secs: u64,
) -> (ReadingValidity, ReadingValidity) {
    let observed = at("2026-10-26T06:00:00Z");
    let reading = prev_reading(
        quota("p", "openai.codex", "bind-a", "codex", "weekly"),
        10.0,
        observed,
        at("2026-10-29T00:00:00Z"),
        "episode-a",
    );
    let health = success_health("p", "bind-a", Some(observed), observed);
    let young = reading_validity(
        &reading,
        &health,
        check_minutes,
        observed + Duration::from_secs(fresh_age_secs),
    );
    let old = reading_validity(
        &reading,
        &health,
        check_minutes,
        observed + Duration::from_secs(bound_secs),
    );
    (young, old)
}

pub struct HistoryFill<'a> {
    pub project: &'a str,
    pub runtime: &'a str,
    pub source: &'a str,
    pub used: f64,
    pub reset: SystemTime,
    pub observed: SystemTime,
}

fn weekly_save(
    state: &ReadState,
    seed: &HistoryFill<'_>,
) -> Result<UsageReadSnapshot, WeftonError> {
    let read = NormalizedRead {
        windows: vec![NormalizedWindow {
            quota: quota(seed.project, seed.runtime, seed.source, "codex", "weekly"),
            used_percent: Some(seed.used),
            remaining_percent: Some(100.0 - seed.used),
            reset_at_utc: Some(seed.reset),
            reset_semantics: ResetSemantics::Unknown,
            basis: MeasurementBasis::Measured,
        }],
        completeness: ReadingCompleteness::Complete,
        missing: Vec::new(),
        reason: None,
        stage: None,
    };
    record_read(
        state,
        &binding(seed.project, seed.runtime, seed.source),
        &read,
        seed.observed,
    )
}

pub fn fill_history_to_overflow(
    state: &ReadState,
    ports: &Arc<FakePorts>,
    seed: HistoryFill<'_>,
) -> Result<UsageReadSnapshot, WeftonError> {
    weekly_save(state, &seed)?;
    const READ_BINDINGS_COLLECTION: &str = "usage-read-bindings";
    let (id, version) = ports
        .store
        .raw_records()
        .into_iter()
        .find_map(|record| {
            let project_ok = record.fields.get("project_id")
                == Some(&JsonValue::String(seed.project.to_string()));
            let source_ok = record.fields.get("opaque_source_binding")
                == Some(&JsonValue::String(seed.source.to_string()));
            (project_ok && source_ok).then(|| (record.id.clone(), record.version))
        })
        .expect("seeded binding record");
    ports
        .store
        .update(
            READ_BINDINGS_COLLECTION,
            &id,
            Some(version),
            &mut |record| {
                let Some(JsonValue::Object(history)) = record.fields.get_mut("history") else {
                    panic!("seed history missing");
                };
                assert_eq!(history.len(), 1, "expected one weekly history");
                let Some(JsonValue::Array(items)) = history.values_mut().next() else {
                    panic!("seed samples missing");
                };
                let template = items.first().cloned().expect("seed sample");
                for i in 2..=1024u64 {
                    let mut sample = template.clone();
                    let JsonValue::Object(map) = &mut sample else {
                        panic!("seed sample is not an object");
                    };
                    let id = new_id("read")?;
                    map.insert(
                        "record_id".into(),
                        JsonValue::String(opaque_id_text(&id).into()),
                    );
                    map.insert(
                        "sequence".into(),
                        JsonValue::Number(JsonNumber::Unsigned(i)),
                    );
                    items.push(sample);
                }
                let latest_reading = items.last().cloned().expect("latest seeded reading");
                for field in ["readings", "last_good"] {
                    record
                        .fields
                        .insert(field.into(), JsonValue::Array(vec![latest_reading.clone()]));
                }
                fill_attempts(record, 1024)?;
                record.fields.insert(
                    "next_sequence".into(),
                    JsonValue::Number(JsonNumber::Unsigned(1025)),
                );
                Ok(Some(record.clone()))
            },
        )
        .expect("bulk seed histories");
    weekly_save(state, &seed)
}

pub fn fill_attempts(record: &mut StoredRecord, count: usize) -> Result<(), WeftonError> {
    let Some(JsonValue::Array(attempts)) = record.fields.get_mut("attempts") else {
        panic!("seed attempts missing");
    };
    let [JsonValue::Object(template)] = attempts.as_slice() else {
        panic!("expected one seed attempt");
    };
    let template = template.clone();
    for _ in 2..=count {
        let mut attempt = template.clone();
        let id = new_id("attempt")?;
        let text = opaque_id_text(&id);
        attempt.insert("attempt_id".into(), JsonValue::String(text.into()));
        attempts.push(JsonValue::Object(attempt));
    }
    let latest_attempt = attempts.last().cloned().expect("latest seeded attempt");
    let Some(JsonValue::Object(health)) = record.fields.get_mut("health") else {
        panic!("seed health missing");
    };
    health.insert("latest_attempt".into(), latest_attempt);
    Ok(())
}
