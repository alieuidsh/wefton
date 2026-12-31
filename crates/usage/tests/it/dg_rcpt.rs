use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_execution_ports::clock::ClockPort;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort, StoredRecord,
    VersionedPatch,
};
use wefton_usage::accounting::{
    ReceiptOpenRequest, ReceiptOutcome, ReceiptPurpose, accounting_retention_days, open_receipt,
    prune_receipts, receipt_store,
};

const NOW_SECS: u64 = 1_795_305_600;
const DAY: u64 = 86_400;
const PROJECT: &str = "project";
const AGENT: &str = "agent";

fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(NOW_SECS)
}

fn days_ago(days: u64) -> SystemTime {
    now() - Duration::from_secs(days * DAY)
}

fn month_of(days_ago_count: u64) -> String {
    let days = ((NOW_SECS - days_ago_count * DAY) / DAY) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    year += i64::from(month <= 2);
    format!("{year:04}-{month:02}")
}

struct FixedClock;
impl ClockPort for FixedClock {
    fn now(&self) -> SystemTime {
        now()
    }
    fn sleep(&self, _ms: u64) {}
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "reconcile is unavailable in this test".into(),
            details: BTreeMap::new(),
        })
    }
}

fn test_error(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: "test store failure".into(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

struct MemStore {
    records: std::sync::Mutex<BTreeMap<(String, String), StoredRecord>>,
    batches: AtomicUsize,
}

impl MemStore {
    fn new() -> MemStore {
        MemStore {
            records: std::sync::Mutex::new(BTreeMap::new()),
            batches: AtomicUsize::new(0),
        }
    }

    fn locked(&self) -> std::sync::MutexGuard<'_, BTreeMap<(String, String), StoredRecord>> {
        self.records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

struct MemLock;

impl AdvisoryLock for MemLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

impl StorePort for MemStore {
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Ok(self
            .locked()
            .get(&(collection.to_string(), id.to_string()))
            .cloned())
    }

    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Ok(self
            .locked()
            .iter()
            .filter(|((name, _), _)| name == collection)
            .map(|(_, record)| record.clone())
            .filter(|record| predicate(record))
            .collect())
    }

    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let mut locked = self.locked();
        let key = (collection.to_string(), record.id.clone());
        if locked.contains_key(&key) {
            return Err(test_error(
                ErrorCode::Conflict,
                "test record already exists",
            ));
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
        let mut locked = self.locked();
        let key = (collection.to_string(), id.to_string());
        let Some(current) = locked.get(&key).cloned() else {
            return Err(test_error(ErrorCode::NotFound, "test record not found"));
        };
        if expected_version.is_some_and(|version| version != current.version) {
            return Err(test_error(ErrorCode::Conflict, "test version conflict"));
        }
        let mut working = current.clone();
        match mutator(&mut working)? {
            Some(next) => {
                let stored = StoredRecord {
                    id: next.id.clone(),
                    version: current.version + 1,
                    fields: next.fields.clone(),
                };
                locked.insert(key, stored.clone());
                Ok(DurableCommit { value: stored })
            }
            None => Ok(DurableCommit { value: current }),
        }
    }

    fn update_many(
        &self,
        collection: &str,
        patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        let mut locked = self.locked();
        let mut updated = Vec::new();
        for patch in patches {
            let key = (collection.to_string(), patch.id.clone());
            let Some(current) = locked.get(&key).cloned() else {
                return Err(test_error(ErrorCode::NotFound, "test record not found"));
            };
            if current.version != patch.version {
                return Err(test_error(ErrorCode::Conflict, "test version conflict"));
            }
            let stored = StoredRecord {
                id: patch.id.clone(),
                version: current.version + 1,
                fields: patch.patch.clone(),
            };
            locked.insert(key, stored.clone());
            updated.push(stored);
        }
        Ok(DurableCommit { value: updated })
    }

    fn delete(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        let mut locked = self.locked();
        let key = (collection.to_string(), id.to_string());
        match locked.get(&key) {
            Some(current) if expected_version.is_some_and(|version| version != current.version) => {
                Err(test_error(ErrorCode::Conflict, "test version conflict"))
            }
            _ => Ok(DurableCommit {
                value: locked.remove(&key).is_some(),
            }),
        }
    }

    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(test_error(
            ErrorCode::Unsupported,
            "test prune is unsupported",
        ))
    }

    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(test_error(
            ErrorCode::Unsupported,
            "test archive_and_prune is unsupported",
        ))
    }

    fn commit_batch(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
    ) -> Result<DurableCommit<()>, WeftonError> {
        use wefton_state_ports::store::AuditedChange;
        self.batches.fetch_add(1, Ordering::SeqCst);
        let mut locked = self.locked();
        for change in changes {
            match change {
                AuditedChange::Insert { collection, record } => {
                    let key = (collection.clone(), record.id.clone());
                    if locked.contains_key(&key) {
                        return Err(test_error(
                            ErrorCode::Conflict,
                            "test record already exists",
                        ));
                    }
                    locked.insert(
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
                    let version = match locked.get(&key) {
                        Some(current) => current.version,
                        None => {
                            return Err(test_error(ErrorCode::NotFound, "test record not found"));
                        }
                    };
                    if version != record.version {
                        return Err(test_error(ErrorCode::Conflict, "test version conflict"));
                    }
                    locked.insert(
                        key,
                        StoredRecord {
                            id: record.id.clone(),
                            version: version + 1,
                            fields: record.fields.clone(),
                        },
                    );
                }
                AuditedChange::Delete {
                    collection,
                    id,
                    version,
                } => {
                    let key = (collection.clone(), id.clone());
                    match locked.get(&key) {
                        Some(current) if current.version != *version => {
                            return Err(test_error(ErrorCode::Conflict, "test version conflict"));
                        }
                        Some(_) => {
                            locked.remove(&key);
                        }
                        None => {
                            return Err(test_error(ErrorCode::NotFound, "test record not found"));
                        }
                    }
                }
                _ => {
                    return Err(test_error(
                        ErrorCode::Unsupported,
                        "test audited change is unsupported",
                    ));
                }
            }
        }
        Ok(DurableCommit { value: () })
    }

    fn commit_audited(
        &self,
        _changes: &[wefton_state_ports::store::AuditedChange],
        _obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        Err(test_error(
            ErrorCode::Unsupported,
            "test commit_audited is unsupported",
        ))
    }

    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        Ok(Box::new(MemLock))
    }
}

struct TestPorts {
    store: MemStore,
}

impl StatePorts for TestPorts {
    fn store(&self) -> &dyn StorePort {
        &self.store
    }
    fn project_store(&self, project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        if project_id.is_empty() {
            return Err(test_error(ErrorCode::NotFound, "test project not found"));
        }
        Ok(&self.store)
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        unimplemented!("accounting retention never touches the audit port")
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        unimplemented!("accounting retention never touches the filesystem port")
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        unimplemented!("accounting retention never touches the credential port")
    }
}

struct Env {
    _temp: tempfile::TempDir,
    ports: Arc<TestPorts>,
}

fn setup() -> Env {
    let temp = tempfile::Builder::new()
        .prefix("dg rcpt 中文 ")
        .tempdir()
        .expect("temp dir");
    Env {
        _temp: temp,
        ports: Arc::new(TestPorts {
            store: MemStore::new(),
        }),
    }
}

fn request(attempt: &str, started_at: SystemTime) -> ReceiptOpenRequest {
    ReceiptOpenRequest {
        project_id: PROJECT.into(),
        agent_id: AGENT.into(),
        attempt_id: Some(attempt.into()),
        collector_instance_id: None,
        purpose: ReceiptPurpose::Task,
        started_at: Some(started_at),
        task_id: None,
        run_id: None,
        request_id: None,
        runtime: Some("runtime".into()),
        host_id: None,
        session_id: None,
        turn_id: None,
    }
}

fn open_and_close<P: StatePorts + 'static>(
    ports: &Arc<P>,
    attempt: &str,
    started: SystemTime,
    ended: SystemTime,
) {
    let store = receipt_store(ports.clone());
    let writer = open_receipt(&store, &request(attempt, started), &FixedClock).expect("open");
    writer
        .finish(ReceiptOutcome::Success, ended)
        .expect("finish");
}

fn open_only<P: StatePorts + 'static>(ports: &Arc<P>, attempt: &str, started: SystemTime) {
    let store = receipt_store(ports.clone());
    open_receipt(&store, &request(attempt, started), &FixedClock).expect("open");
}

fn insert_notice(store: &dyn StorePort, id: &str, month: &str) {
    store
        .insert(
            "accounting-notices",
            &InsertRecord {
                id: id.into(),
                fields: BTreeMap::from([
                    ("month".into(), JsonValue::String(month.into())),
                    ("kind".into(), JsonValue::String("budget".into())),
                    ("policy_id".into(), JsonValue::String("policy".into())),
                    ("observed".into(), JsonValue::String("1.00".into())),
                    ("basis".into(), JsonValue::Null),
                    ("delivered".into(), JsonValue::Bool(false)),
                ]),
            },
        )
        .expect("insert notice");
}

fn present(store: &dyn StorePort, collection: &str, id: &str) -> bool {
    store.get(collection, id).expect("get").is_some()
}

fn field_text(row: &StoredRecord, key: &str) -> String {
    match row.fields.get(key) {
        Some(JsonValue::String(value)) => value.clone(),
        other => panic!("field {key} is not a string: {other:?}"),
    }
}

fn field_u64(row: &StoredRecord, key: &str) -> u64 {
    match row.fields.get(key) {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(value))) => {
            *value
        }
        other => panic!("field {key} is not an unsigned number: {other:?}"),
    }
}

#[test]
fn retention_days_is_90() {
    assert_eq!(accounting_retention_days(), 90);
}

#[test]
fn empty_project_is_refused() {
    let env = setup();
    let store = receipt_store(env.ports.clone());
    let error = prune_receipts(&store, "", now()).expect_err("empty project must fail");
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn prune_removes_only_closed_old_rows_and_publishes_the_watermark_first() {
    let env = setup();
    let ports = env.ports.clone();
    let project: &dyn StorePort = ports.project_store(PROJECT).expect("project store");

    open_and_close(&ports, "old-closed", days_ago(100), days_ago(91));
    open_and_close(&ports, "cutoff-closed", days_ago(100), days_ago(90));
    open_and_close(&ports, "recent-closed", days_ago(90), days_ago(89));
    open_only(&ports, "old-open", days_ago(200));
    open_only(&ports, "recent-open", days_ago(1));
    insert_notice(project, "notice-old", &month_of(120));
    insert_notice(project, "notice-new", &month_of(0));
    project
        .insert(
            "accounting-receipts",
            &InsertRecord {
                id: "corrupt-receipt".into(),
                fields: BTreeMap::from([("outcome".into(), JsonValue::String("success".into()))]),
            },
        )
        .expect("insert corrupt receipt");
    project
        .insert(
            "accounting-notices",
            &InsertRecord {
                id: "corrupt-notice".into(),
                fields: BTreeMap::from([("month".into(), JsonValue::String("not-a-month".into()))]),
            },
        )
        .expect("insert corrupt notice");

    let store = receipt_store(ports.clone());
    let result = prune_receipts(&store, PROJECT, now()).expect("prune");

    assert_eq!(
        result.removed, 2,
        "both revisions of the 91-day-old closed attempt"
    );
    assert_eq!(result.removed_notices, 1, "only the four-month-old notice");
    assert_eq!(result.pinned, 1, "only the 200-day-old open attempt");
    assert_eq!(result.diagnostics.len(), 2, "two corrupt rows");
    assert!(
        result
            .diagnostics
            .iter()
            .any(|item| item.contains("corrupt-receipt")),
        "diagnostics name the corrupt receipt: {result:?}"
    );
    assert!(
        result
            .diagnostics
            .iter()
            .any(|item| item.contains("corrupt-notice")),
        "diagnostics name the corrupt notice: {result:?}"
    );

    let watermark = project
        .get("accounting-retention", "day-watermark")
        .expect("get watermark")
        .expect("watermark published");
    assert_eq!(field_text(&watermark, "day"), "2026-11-22");
    assert_eq!(field_u64(&watermark, "cutoff_seconds"), NOW_SECS - 90 * DAY);
    assert_eq!(field_u64(&watermark, "cutoff_nanos"), 0);

    assert!(!present(
        project,
        "accounting-receipts",
        &namespace_of("old-closed")
    ));
    assert!(!present(
        project,
        "accounting-receipts",
        &revision_of("old-closed", 1)
    ));
    assert!(present(
        project,
        "accounting-receipts",
        &namespace_of("cutoff-closed")
    ));
    assert!(present(
        project,
        "accounting-receipts",
        &namespace_of("recent-closed")
    ));
    assert!(present(
        project,
        "accounting-receipts",
        &namespace_of("old-open")
    ));
    assert!(present(
        project,
        "accounting-receipts",
        &namespace_of("recent-open")
    ));
    assert!(present(project, "accounting-receipts", "corrupt-receipt"));
    assert!(!present(project, "accounting-notices", "notice-old"));
    assert!(present(project, "accounting-notices", "notice-new"));
    assert!(present(project, "accounting-notices", "corrupt-notice"));

    let again = prune_receipts(&store, PROJECT, now()).expect("second prune");
    assert_eq!(again.removed, 0);
    assert_eq!(again.removed_notices, 0);
    assert_eq!(again.pinned, 1, "the old open attempt is still pinned");
    assert_eq!(again.diagnostics.len(), 2, "corrupt rows still reported");
}

fn namespace_of(attempt: &str) -> String {
    revision_of(attempt, 0)
}

fn revision_of(attempt: &str, revision: u64) -> String {
    let mut hex = String::new();
    for byte in attempt.bytes() {
        use std::fmt::Write;
        write!(hex, "{byte:02x}").expect("hex");
    }
    format!("{hex}-{revision:020}")
}

#[test]
fn prune_deletes_in_chunks() {
    let env = setup();
    let ports = env.ports.clone();
    for index in 0..70 {
        open_and_close(
            &ports,
            &format!("chunked-{index}"),
            days_ago(100),
            days_ago(91),
        );
    }
    let store = receipt_store(ports.clone());
    let result = prune_receipts(&store, PROJECT, now()).expect("chunked prune");
    assert_eq!(result.removed, 140);
    assert_eq!(result.removed_notices, 0);
    assert_eq!(result.pinned, 0);
    assert!(
        ports.store.batches.load(Ordering::SeqCst) >= 2,
        "deletes went out in more than one batch"
    );
    let again = prune_receipts(&store, PROJECT, now()).expect("second prune");
    assert_eq!(again.removed, 0);
}

#[test]
fn prune_supports_stores_without_batch_commit() {
    struct SingleDelete {
        inner: MemStore,
        batches: AtomicUsize,
    }
    impl StorePort for SingleDelete {
        fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
            self.inner.get(collection, id)
        }
        fn list(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            self.inner.list(collection, predicate)
        }
        fn insert(
            &self,
            collection: &str,
            record: &InsertRecord,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            self.inner.insert(collection, record)
        }
        fn update(
            &self,
            collection: &str,
            id: &str,
            expected_version: Option<u64>,
            mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            self.inner.update(collection, id, expected_version, mutator)
        }
        fn update_many(
            &self,
            collection: &str,
            patches: &[VersionedPatch],
        ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
            self.inner.update_many(collection, patches)
        }
        fn delete(
            &self,
            collection: &str,
            id: &str,
            expected_version: Option<u64>,
        ) -> Result<DurableCommit<bool>, WeftonError> {
            self.inner.delete(collection, id, expected_version)
        }
        fn prune(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
            dry_run: bool,
        ) -> Result<Vec<String>, WeftonError> {
            self.inner.prune(collection, predicate, dry_run)
        }
        fn archive_and_prune(
            &self,
            collection: &str,
            archive_collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
            summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
        ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
            self.inner
                .archive_and_prune(collection, archive_collection, predicate, summarize)
        }
        fn commit_batch(
            &self,
            _changes: &[wefton_state_ports::store::AuditedChange],
        ) -> Result<DurableCommit<()>, WeftonError> {
            self.batches.fetch_add(1, Ordering::SeqCst);
            Err(test_error(
                ErrorCode::Unsupported,
                "batch commit is not supported here",
            ))
        }
        fn commit_audited(
            &self,
            changes: &[wefton_state_ports::store::AuditedChange],
            obligations: &[wefton_state_ports::store::AuditObligation],
        ) -> Result<DurableCommit<()>, WeftonError> {
            self.inner.commit_audited(changes, obligations)
        }
        fn acquire_file_lock(
            &self,
            lock_file: &std::path::Path,
            options: &LockOptions,
        ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
            self.inner.acquire_file_lock(lock_file, options)
        }
    }

    struct RefusingPorts {
        inner: SingleDelete,
    }
    impl StatePorts for RefusingPorts {
        fn store(&self) -> &dyn StorePort {
            &self.inner
        }
        fn project_store(&self, project_id: &str) -> Result<&dyn StorePort, WeftonError> {
            if project_id.is_empty() {
                return Err(test_error(ErrorCode::NotFound, "test project not found"));
            }
            Ok(&self.inner)
        }
        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
            unimplemented!("accounting retention never touches the audit port")
        }
        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            unimplemented!("accounting retention never touches the filesystem port")
        }
        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            unimplemented!("accounting retention never touches the credential port")
        }
    }

    let ports = Arc::new(RefusingPorts {
        inner: SingleDelete {
            inner: MemStore::new(),
            batches: AtomicUsize::new(0),
        },
    });
    assert_eq!(
        ports.inner.commit_batch(&[]).expect_err("no batch").code,
        ErrorCode::Unsupported
    );
    open_and_close(&ports, "batchless-old", days_ago(100), days_ago(91));
    open_only(&ports, "batchless-open", days_ago(200));

    let store = receipt_store(ports.clone());
    let result = prune_receipts(&store, PROJECT, now()).expect("prune without batch");
    assert_eq!(result.removed, 2, "both revisions go without batch commits");
    assert_eq!(result.pinned, 1);
    assert!(
        ports.inner.batches.load(Ordering::SeqCst) >= 1,
        "the pass attempted the batch API before falling back"
    );

    let project: &dyn StorePort = &ports.inner.inner;
    assert!(!present(
        project,
        "accounting-receipts",
        &namespace_of("batchless-old")
    ));
    assert!(!present(
        project,
        "accounting-receipts",
        &revision_of("batchless-old", 1)
    ));
    assert!(present(
        project,
        "accounting-receipts",
        &namespace_of("batchless-open")
    ));
}
