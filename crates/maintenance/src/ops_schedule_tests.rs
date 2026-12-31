use super::*;
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent,
};
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
    StorePort, StoredRecord, VersionedPatch,
};

fn stub_error(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

struct FakeStore {
    records: Mutex<HashMap<(String, String), StoredRecord>>,
    update_conflicts: Mutex<usize>,
}

impl FakeStore {
    fn new() -> Self {
        Self::default()
    }
}

impl Default for FakeStore {
    fn default() -> Self {
        FakeStore {
            records: Mutex::new(HashMap::new()),
            update_conflicts: Mutex::new(0),
        }
    }
}

impl StorePort for FakeStore {
    fn get(&self, _collection: &str, _id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Ok(self
            .records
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
        Err(stub_error(ErrorCode::Unsupported, "fake store has no list"))
    }
    fn insert(
        &self,
        _collection: &str,
        _record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let mut records = self.records.lock().unwrap();
        let key = (_collection.to_string(), _record.id.clone());
        if records.contains_key(&key) {
            return Err(stub_error(ErrorCode::Conflict, "record already exists"));
        }
        let stored = StoredRecord {
            id: _record.id.clone(),
            version: 1,
            fields: _record.fields.clone(),
        };
        records.insert(key, stored.clone());
        Ok(DurableCommit { value: stored })
    }
    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if *self.update_conflicts.lock().unwrap() > 0 {
            *self.update_conflicts.lock().unwrap() -= 1;
            return Err(stub_error(ErrorCode::Conflict, "injected version conflict"));
        }
        let mut records = self.records.lock().unwrap();
        let key = (_collection.to_string(), _id.to_string());
        let current = records
            .get(&key)
            .cloned()
            .ok_or_else(|| stub_error(ErrorCode::NotFound, "record not found"))?;
        if let Some(expected) = _expected_version
            && current.version != expected
        {
            return Err(stub_error(ErrorCode::Conflict, "version mismatch"));
        }
        let mut draft = current.clone();
        let next = _mutator(&mut draft)?.unwrap_or(draft);
        let committed = StoredRecord {
            id: _id.to_string(),
            version: current.version + 1,
            fields: next.fields,
        };
        records.insert(key, committed.clone());
        Ok(DurableCommit { value: committed })
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(stub_error(
            ErrorCode::Unsupported,
            "fake store has no update_many",
        ))
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        Err(stub_error(
            ErrorCode::Unsupported,
            "fake store has no delete",
        ))
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(stub_error(
            ErrorCode::Unsupported,
            "fake store has no prune",
        ))
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(stub_error(
            ErrorCode::Unsupported,
            "fake store has no archive_and_prune",
        ))
    }
    fn commit_audited(
        &self,
        _changes: &[AuditedChange],
        _obligations: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        Err(stub_error(
            ErrorCode::Unsupported,
            "fake store has no commit_audited",
        ))
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        Err(stub_error(
            ErrorCode::Unsupported,
            "fake store has no file locks",
        ))
    }
}

struct FakeAudit {
    records: Vec<AuditRecord>,
    seen: Mutex<Vec<usize>>,
}

impl FakeAudit {
    fn record(seq: u64, action: &str, project: &str, ts: std::time::SystemTime) -> AuditRecord {
        AuditRecord {
            seq,
            ts,
            actor: "human:operator".to_string(),
            action: action.to_string(),
            scope: JsonValue::String(project.to_string()),
            correlation_id: JsonValue::Null,
            data: JsonValue::Null,
            prev_hash: String::new(),
            hash: String::new(),
            raw: JsonValue::Null,
        }
    }
}

impl AuditPort for FakeAudit {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        self.seen.lock().unwrap().push(_limit);
        Ok(self
            .records
            .iter()
            .skip(self.records.len().saturating_sub(_limit))
            .cloned()
            .collect())
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(stub_error(
            ErrorCode::Unsupported,
            "fake audit has no read_since",
        ))
    }
    fn append(
        &self,
        _event: &SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        Err(stub_error(
            ErrorCode::Unsupported,
            "fake audit has no append",
        ))
    }
    fn verify(
        &self,
        _options: &AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        Err(stub_error(
            ErrorCode::Unsupported,
            "fake audit has no verify",
        ))
    }
    fn archive(
        &self,
        _request: &AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        Err(stub_error(
            ErrorCode::Unsupported,
            "fake audit has no archive",
        ))
    }
}

const PROJECT: &str = "p";

fn noise_after(pass: std::time::SystemTime, count: usize) -> Vec<AuditRecord> {
    let mut records = vec![FakeAudit::record(1, "maintenance.pass", PROJECT, pass)];
    for seq in 0..count {
        records.push(FakeAudit::record(
            seq as u64 + 2,
            "f30.noise",
            PROJECT,
            pass + std::time::Duration::from_secs(seq as u64 + 1),
        ));
    }
    records
}

#[test]
fn deep_scan_finds_pass_at_max_depth() {
    let store = FakeStore::new();
    let pass = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let audit = FakeAudit {
        records: noise_after(pass, LAST_PASS_SCAN_MAX - 1),
        seen: Mutex::new(Vec::new()),
    };
    let found = last_completed_pass_at(&store, &audit, PROJECT).expect("due-check reads the scan");
    assert_eq!(found, LastPass::Found(pass));
    assert_eq!(
        *audit.seen.lock().unwrap(),
        [LAST_PASS_SCAN_MAX.saturating_add(1)]
    );
}

#[test]
fn pass_beyond_max_reads_as_unknown() {
    let store = FakeStore::new();
    let pass = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let audit = FakeAudit {
        records: noise_after(pass, LAST_PASS_SCAN_MAX),
        seen: Mutex::new(Vec::new()),
    };
    let found = last_completed_pass_at(&store, &audit, PROJECT).expect("due-check reads the scan");
    assert_eq!(found, LastPass::Unknown);
    assert_eq!(
        *audit.seen.lock().unwrap(),
        [LAST_PASS_SCAN_MAX.saturating_add(1)]
    );
}

#[test]
#[allow(clippy::assertions_on_constants, clippy::int_plus_one)]
fn unknown_window_stays_buriable_within_test_timeout() {
    // Reaching Unknown through the real audit log means burying
    // LAST_PASS_SCAN_MAX integrity-checked events, and every append
    // re-verifies the whole hash chain (quadratic). The entry test
    // schedule_unknown_history_reports_history_incomplete must finish
    // inside the gate timeout, so the window has a ceiling. The floor
    // keeps the deepest covered backstop reachable: one audit-only pass
    // under LAST_PASS_SCAN_LIMIT noise (1,025 records) must still read
    // as a complete history, never as truncated.
    assert!(
        LAST_PASS_SCAN_MAX >= LAST_PASS_SCAN_LIMIT + 1,
        "window must cover the buried-audit-only backstop"
    );
    assert!(
        LAST_PASS_SCAN_MAX <= 1536,
        "window must stay buriable inside the gate timeout"
    );
}

#[test]
fn empty_history_reads_as_none_in_complete_history() {
    let store = FakeStore::new();
    let audit = FakeAudit {
        records: Vec::new(),
        seen: Mutex::new(Vec::new()),
    };
    let found = last_completed_pass_at(&store, &audit, PROJECT).expect("due-check reads the scan");
    assert_eq!(found, LastPass::NoneInCompleteHistory);
    assert_eq!(
        *audit.seen.lock().unwrap(),
        [LAST_PASS_SCAN_MAX.saturating_add(1)]
    );
}

#[test]
fn short_history_without_pass_reads_as_none_in_complete_history() {
    let store = FakeStore::new();
    let base = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let mut records = Vec::new();
    for seq in 0..10 {
        records.push(FakeAudit::record(
            seq as u64 + 1,
            "f30.noise",
            PROJECT,
            base + std::time::Duration::from_secs(seq as u64),
        ));
    }
    let audit = FakeAudit {
        records,
        seen: Mutex::new(Vec::new()),
    };
    let found = last_completed_pass_at(&store, &audit, PROJECT).expect("due-check reads the scan");
    assert_eq!(found, LastPass::NoneInCompleteHistory);
}

#[test]
fn stored_pass_short_circuits_to_small_window() {
    let store = FakeStore::new();
    let buried = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let indexed = buried + std::time::Duration::from_secs(3_600);
    let audit = FakeAudit {
        records: noise_after(buried, LAST_PASS_SCAN_LIMIT + 500),
        seen: Mutex::new(Vec::new()),
    };
    record_completed_pass(&store, PROJECT, indexed).expect("index records the pass");
    let found = last_completed_pass_at(&store, &audit, PROJECT).expect("due-check reads the index");
    assert_eq!(found, LastPass::Found(indexed));
    assert_eq!(*audit.seen.lock().unwrap(), [LAST_PASS_SCAN_LIMIT]);
}

#[test]
fn recent_audit_pass_wins_over_older_index() {
    let store = FakeStore::new();
    let indexed = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let audit_pass = indexed + std::time::Duration::from_secs(3_600);
    let audit = FakeAudit {
        records: vec![FakeAudit::record(
            1,
            "maintenance.pass",
            PROJECT,
            audit_pass,
        )],
        seen: Mutex::new(Vec::new()),
    };
    record_completed_pass(&store, PROJECT, indexed).expect("index records the pass");
    let found = last_completed_pass_at(&store, &audit, PROJECT).expect("due-check reads both");
    assert_eq!(found, LastPass::Found(audit_pass));
}

#[test]
fn corrupt_index_record_fails_closed_before_audit() {
    let store = FakeStore::new();
    store
        .insert(
            LAST_PASS_COLLECTION,
            &InsertRecord {
                id: PROJECT.to_string(),
                fields: BTreeMap::from([(
                    "junk".to_string(),
                    JsonValue::String("junk".to_string()),
                )]),
            },
        )
        .expect("seed corrupt index record");
    let audit_pass = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let audit = FakeAudit {
        records: vec![FakeAudit::record(
            1,
            "maintenance.pass",
            PROJECT,
            audit_pass,
        )],
        seen: Mutex::new(Vec::new()),
    };
    let error = last_completed_pass_at(&store, &audit, PROJECT).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("maintenance_clock_invalid".into()))
    );
    assert!(audit.seen.lock().unwrap().is_empty());
}

#[test]
fn latest_indexed_pass_after_backward_clock_jump_wins_over_old_audit_time() {
    let store = FakeStore::new();
    let now = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let future = now + std::time::Duration::from_secs(86_400);
    let audit = FakeAudit {
        records: vec![
            FakeAudit::record(1, "maintenance.pass", PROJECT, future),
            FakeAudit::record(2, "maintenance.pass", PROJECT, now),
            FakeAudit::record(3, "maintenance.pass", "other", future),
        ],
        seen: Mutex::new(Vec::new()),
    };
    let read = || last_completed_pass_at(&store, &audit, PROJECT).unwrap();
    record_completed_pass(&store, PROJECT, future).unwrap();
    record_pass_at_completion(&store, PROJECT, now, Some(now)).unwrap();
    assert_eq!(read(), LastPass::Found(now));
}

#[test]
fn delayed_indexed_audit_append_does_not_look_like_a_clock_jump() {
    let store = FakeStore::new();
    let now = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    record_completed_pass(&store, PROJECT, now).unwrap();
    let mut event = FakeAudit::record(
        1,
        "maintenance.pass",
        PROJECT,
        now + std::time::Duration::from_secs(90),
    );
    event.data = JsonValue::Object(BTreeMap::from([(
        "gate".into(),
        JsonValue::String(crate::ops_maintenance::MAINTENANCE_GATE.into()),
    )]));
    let audit = FakeAudit {
        records: vec![event],
        seen: Mutex::new(Vec::new()),
    };
    assert_eq!(
        last_completed_pass_at(&store, &audit, PROJECT).unwrap(),
        LastPass::Found(now)
    );
}

#[test]
fn record_keeps_newest_time() {
    let store = FakeStore::new();
    let empty = FakeAudit {
        records: Vec::new(),
        seen: Mutex::new(Vec::new()),
    };
    let first = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let older = first - std::time::Duration::from_secs(60);
    let newer = first + std::time::Duration::from_secs(60);
    record_completed_pass(&store, PROJECT, first).expect("index records the pass");
    record_completed_pass(&store, PROJECT, older).expect("older pass keeps the index");
    let found = last_completed_pass_at(&store, &empty, PROJECT).expect("due-check reads");
    assert_eq!(found, LastPass::Found(first));
    record_completed_pass(&store, PROJECT, newer).expect("newer pass moves the index");
    let found = last_completed_pass_at(&store, &empty, PROJECT).expect("due-check reads");
    assert_eq!(found, LastPass::Found(newer));
}

#[test]
fn record_retries_version_conflict() {
    let store = FakeStore::new();
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let new = old + std::time::Duration::from_secs(60);
    let empty = FakeAudit {
        records: Vec::new(),
        seen: Mutex::new(Vec::new()),
    };
    record_completed_pass(&store, PROJECT, old).expect("index records the pass");
    *store.update_conflicts.lock().unwrap() = 1;
    record_completed_pass(&store, PROJECT, new).expect("conflict retries and records");
    let found = last_completed_pass_at(&store, &empty, PROJECT).expect("due-check reads");
    assert_eq!(found, LastPass::Found(new));
}

struct FakeProjects;

impl wefton_feature_ports::projects::ProjectService for FakeProjects {
    fn effective_project_limits(&self, _project_id: &str) -> Result<JsonValue, WeftonError> {
        Ok(JsonValue::Object(Default::default()))
    }
    fn projects(&self) -> Result<Vec<wefton_feature_ports::projects::ProjectRecord>, WeftonError> {
        Err(stub_error(ErrorCode::Unsupported, "no projects"))
    }
    fn worktrees(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::projects::WorktreeRecord>, WeftonError> {
        Err(stub_error(ErrorCode::Unsupported, "no worktrees"))
    }
    fn select_environment(
        &self,
        _project_id: &str,
    ) -> Result<wefton_feature_ports::projects::EnvironmentSelection, WeftonError> {
        Err(stub_error(ErrorCode::Unsupported, "no environment"))
    }
    fn set_sandbox(
        &self,
        _request: &wefton_feature_ports::projects::SandboxSetRequest,
        _mutate: Option<&mut wefton_feature_ports::projects::SandboxMutation>,
    ) -> Result<wefton_feature_ports::projects::ProjectSandbox, WeftonError> {
        Err(stub_error(ErrorCode::Unsupported, "no sandbox"))
    }
    fn active_worktree_count(&self, _project_id: &str) -> Result<usize, WeftonError> {
        Err(stub_error(ErrorCode::Unsupported, "no count"))
    }
    fn open_project(
        &self,
        _name: &str,
        _repo: Option<&str>,
        _policy: Option<JsonValue>,
        _actor: &str,
    ) -> Result<wefton_feature_ports::projects::ProjectRecord, WeftonError> {
        Err(stub_error(ErrorCode::Unsupported, "no open"))
    }
    fn get_project(
        &self,
        _project_id: &str,
    ) -> Result<wefton_feature_ports::projects::ProjectRecord, WeftonError> {
        Err(stub_error(ErrorCode::Unsupported, "no project"))
    }
}

fn backward_timer(last: LastPass, now: std::time::SystemTime) -> PassTimer {
    PassTimer {
        projects: std::sync::Arc::new(FakeProjects),
        project_id: PROJECT.to_string(),
        run: std::sync::Arc::new(std::sync::Mutex::new(Box::new(|| {
            Err(stub_error(ErrorCode::IoError, "no pass"))
        }) as MaintenancePassRun)),
        now: Box::new(move || now),
        say: std::sync::Arc::new(std::sync::Mutex::new(
            Box::new(|_: &str| {}) as Box<dyn FnMut(&str) + Send>
        )),
        last_pass: Box::new(move || Ok(last.clone())),
        in_flight: std::sync::Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new())),
    }
}

#[test]
fn tick_reads_a_backward_clock_jump_as_due() {
    let base = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let mut skewed = backward_timer(
        LastPass::Found(base + std::time::Duration::from_millis(HOST_RETENTION_CLAIM_SKEW_MS)),
        base,
    );
    assert!(!skewed.tick().unwrap(), "audit clock skew is not a jump");
    let mut jumped = backward_timer(
        LastPass::Found(base + std::time::Duration::from_secs(86_400)),
        base,
    );
    assert!(jumped.tick().unwrap(), "a backward jump reads due");
    jumped
        .settle(std::time::Duration::from_secs(5))
        .expect("settle");
    let mut fresh = backward_timer(
        LastPass::Found(base),
        base + std::time::Duration::from_secs(60),
    );
    assert!(!fresh.tick().unwrap(), "a fresh pass reads not due");
}
