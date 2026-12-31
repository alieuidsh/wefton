use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use wefton_contracts::platform_policy_records::{ClockReconcileResult, OperationClock};
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_execution_ports::clock::ClockPort;
use wefton_foundation::core_error::{ErrorCode, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;
use wefton_messages::msg_failures::{
    clear_message_failures, clear_retry_failures, message_failures, message_failures_store,
    record_message_failure,
};
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent,
};
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::filesystem::{EntryKind, FilesystemBoundary, FilesystemPort};
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort, StoredRecord,
    VersionedPatch,
};

struct FixedClock(std::time::SystemTime);

impl ClockPort for FixedClock {
    fn now(&self) -> std::time::SystemTime {
        self.0
    }
    fn sleep(&self, _ms: u64) {}
    fn reconcile_clock(
        &self,
        _clock: &OperationClock,
    ) -> Result<ClockReconcileResult, WeftonError> {
        Err(port_err())
    }
}

fn fixed_time() -> std::time::SystemTime {
    std::time::UNIX_EPOCH + std::time::Duration::new(1_700_000_000, 123_000_000)
}

fn fixed_clock() -> Arc<dyn ClockPort> {
    Arc::new(FixedClock(fixed_time()))
}

#[path = "common/failure_fs.rs"]
mod failure_fs;
use failure_fs::{Boundary, FakeFs, Shared, full, new_model};

struct NoLock {
    model: Shared,
}

impl AdvisoryLock for NoLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        let mut model = self.model.lock().expect("lock");
        model.events.push("release");
        Ok(())
    }
}

struct FakeStore {
    model: Shared,
}

impl StorePort for FakeStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, _collection: &str, _id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Ok(None)
    }
    fn list(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Ok(Vec::new())
    }
    fn insert(
        &self,
        _collection: &str,
        _record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(port_err())
    }
    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(port_err())
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(port_err())
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        Err(port_err())
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(port_err())
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(port_err())
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &Path,
        _options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        let mut model = self.model.lock().expect("lock");
        model.events.push("acquire");
        if model.fail_lock
            || !model
                .dirs
                .contains_key(&full(Path::new("message-failures")))
        {
            return Err(port_err());
        }
        Ok(Box::new(NoLock {
            model: Arc::clone(&self.model),
        }))
    }
}

struct NoAudit;

impl AuditPort for NoAudit {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Ok(Vec::new())
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Ok(Vec::new())
    }
    fn append(
        &self,
        _event: &SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        Err(port_err())
    }
    fn verify(
        &self,
        _options: &AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        Err(port_err())
    }
    fn archive(
        &self,
        _request: &AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        Err(port_err())
    }
}

struct NoCreds;

impl CredentialPort for NoCreds {
    fn save(
        &self,
        _context: &UsageLaunchContext,
        _value: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        Err(port_err())
    }
    fn acquire(
        &self,
        _reference: &CredentialReference,
        _context: &UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        Err(port_err())
    }
}

struct FakeState {
    store: FakeStore,
    audit: NoAudit,
    fs: FakeFs,
    creds: NoCreds,
}

impl StatePorts for FakeState {
    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        Err(port_err())
    }
    fn store(&self) -> &dyn StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        &self.fs
    }
    fn credentials(&self) -> &dyn CredentialPort {
        &self.creds
    }
}

fn port_err() -> WeftonError {
    wefton_error(
        ErrorCode::Unsupported,
        "port stub",
        &BTreeMap::new(),
        &held_value_registry(),
    )
}

fn state(model: &Shared) -> Arc<dyn StatePorts> {
    Arc::new(FakeState {
        store: FakeStore {
            model: Arc::clone(model),
        },
        audit: NoAudit,
        fs: FakeFs {
            model: Arc::clone(model),
        },
        creds: NoCreds,
    })
}

#[test]
fn t21_absent_failures() {
    let model = new_model();
    let store = message_failures_store(state(&model), fixed_clock());
    let record = message_failures(&store, "msg-a").expect("read");
    assert_eq!(record.count, 0);
    assert_eq!(record.at, None);
}

#[test]
fn t21_failure_count() {
    let model = new_model();
    let instant = std::time::UNIX_EPOCH + std::time::Duration::new(1_731_440_405, 123_000_000);
    let store = message_failures_store(state(&model), Arc::new(FixedClock(instant)));
    let count = record_message_failure(&store, "msg-a", "process_exited").expect("record");
    assert_eq!(count, 1);
    let model = model.lock().expect("lock");
    let bytes = model
        .files
        .get(&full(Path::new("message-failures/msg-a.json")))
        .expect("file");
    assert_eq!(
        std::str::from_utf8(bytes).expect("utf8"),
        r#"{"count":1,"reason":"process_exited","at":"2024-11-12T19:40:05.123Z"}"#
    );
}

#[test]
fn t21_clear_one() {
    let model = new_model();
    let failures =
        message_failures_store(state(&model), Arc::new(FixedClock(std::time::UNIX_EPOCH)));
    assert_eq!(
        record_message_failure(&failures, "msg-a", "turn_failed").expect("record a"),
        1
    );
    assert_eq!(
        record_message_failure(&failures, "msg-b", "turn_failed").expect("record b"),
        1
    );
    clear_message_failures(&failures, "msg-a").expect("clear");
    assert_eq!(
        message_failures(&failures, "msg-a").expect("read a").count,
        0
    );
    assert_eq!(
        message_failures(&failures, "msg-b").expect("read b").count,
        1
    );
    let model = model.lock().expect("lock");
    let bytes = model
        .files
        .get(&full(Path::new("message-failures/msg-b.json")))
        .expect("file");
    assert_eq!(
        std::str::from_utf8(bytes).expect("utf8"),
        r#"{"count":1,"reason":"turn_failed","at":"1970-01-01T00:00:00.000Z"}"#
    );
}

#[test]
fn t21_clear_retry_failures_propagates_stat_errors() {
    let model = new_model();
    let failures = message_failures_store(state(&model), fixed_clock());
    model.lock().expect("lock").fail_stat = true;
    // A failed existence check is never accepted as absence: retry cleanup
    // fails closed instead of silently skipping the record.
    let error = clear_retry_failures(&failures, "msg-a").expect_err("stat failure propagates");
    assert_eq!(error.code, ErrorCode::Unsupported);
}

#[test]
fn fake_owned_identity_uses_model_kind() {
    let model = new_model();
    let boundary = Boundary { model };
    let directory = boundary
        .create_directory(Path::new("directory.with.dot"))
        .expect("directory");
    let file = boundary
        .create_file(Path::new("file_without_dot"), b"", 0o644)
        .expect("file");
    assert_eq!(directory.identity().kind, EntryKind::Directory);
    assert_eq!(file.identity().kind, EntryKind::File);
}

#[test]
fn record_lock_covers_read_and_write() {
    let model = new_model();
    let store = message_failures_store(state(&model), fixed_clock());
    assert_eq!(
        record_message_failure(&store, "msg-a", "failed").expect("record"),
        1
    );
    assert!(
        model.lock().expect("lock").events == ["acquire", "read", "write", "release"],
        "lock covers read and write"
    );
}

#[test]
fn lock_failure_is_returned_without_writing() {
    let model = new_model();
    let store = message_failures_store(state(&model), fixed_clock());
    model.lock().expect("lock").fail_lock = true;
    let error = record_message_failure(&store, "msg-a", "failed").expect_err("lock error");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "port stub");
    let m = model.lock().expect("lock");
    assert!(m.dirs.contains_key(&full(Path::new("message-failures"))));
    assert!(m.files.is_empty());
    drop(m);
    assert_eq!(message_failures(&store, "msg-a").expect("read").count, 0);
}

#[test]
fn recorded_reason_and_missing_time() {
    let model = new_model();
    let store = message_failures_store(state(&model), fixed_clock());
    assert_eq!(
        record_message_failure(&store, "msg-a", "process_exited").expect("record"),
        1
    );
    let record = message_failures(&store, "msg-a").expect("read");
    assert_eq!(record.reason.as_deref(), Some("process_exited"));
    assert_eq!(
        record.at,
        Some(std::time::UNIX_EPOCH + std::time::Duration::new(1_700_000_000, 123_000_000))
    );
    let model = model.lock().expect("lock");
    let bytes = model
        .files
        .get(&full(Path::new("message-failures/msg-a.json")))
        .expect("file");
    let text = std::str::from_utf8(bytes).expect("utf8");
    assert_eq!(
        text,
        r#"{"count":1,"reason":"process_exited","at":"2023-11-14T22:13:20.123Z"}"#
    );
}

#[test]
fn reason_escape_round_trip() {
    let model = new_model();
    let store = message_failures_store(state(&model), fixed_clock());
    let reason = "comma, quote \" slash \\ newline\n café and \"at\":";
    assert_eq!(
        record_message_failure(&store, "msg-a", reason).expect("record"),
        1
    );
    assert_eq!(
        message_failures(&store, "msg-a")
            .expect("read")
            .reason
            .as_deref(),
        Some(reason)
    );
}

#[test]
fn id_classes_and_duplicate_record() {
    let model = new_model();
    let store = message_failures_store(state(&model), fixed_clock());
    let id79 = "a".repeat(79);
    let id80 = "a".repeat(80);
    let id81 = "a".repeat(81);
    for id in ["", " ", "é", id79.as_str(), id80.as_str(), id81.as_str()] {
        assert_eq!(record_message_failure(&store, id, "").expect("record"), 1);
        assert_eq!(
            message_failures(&store, id)
                .expect("read")
                .reason
                .as_deref(),
            Some("")
        );
    }
    assert_eq!(
        record_message_failure(&store, &id80, "again").expect("record"),
        2
    );
    assert_eq!(message_failures(&store, "unknown").expect("read").count, 0);
    let m = model.lock().expect("lock");
    assert!(
        m.files
            .contains_key(&full(Path::new(&format!("message-failures/{id80}.json"))))
    );
    let hashed = m
        .files
        .keys()
        .filter(|p| p.file_stem().is_some_and(|s| s.len() == 32))
        .count();
    assert_eq!(hashed, 4);
    assert!(m.files.contains_key(&full(Path::new(
        "message-failures/6c62272e07bb014262b821756295c58d.json"
    ))));
}

#[test]
fn reference_json_reason_escapes() {
    let model = new_model();
    model.lock().expect("lock").files.insert(
        full(Path::new("message-failures/msg-a.json")),
        br#"{"count":1,"reason":"\n\r\t\b\f\/\u00e9\ud83d\ude00"}"#.to_vec(),
    );
    let store = message_failures_store(state(&model), fixed_clock());
    assert_eq!(
        message_failures(&store, "msg-a")
            .expect("read")
            .reason
            .as_deref(),
        Some("\n\r\t\u{8}\u{c}/é😀")
    );
}

#[test]
fn clear_unusual_ids() {
    let model = new_model();
    let store = message_failures_store(state(&model), fixed_clock());
    for id in ["", " ", "é"] {
        assert_eq!(
            record_message_failure(&store, id, "failed").expect("record"),
            1
        );
        clear_message_failures(&store, id).expect("clear");
        assert_eq!(message_failures(&store, id).expect("read").count, 0);
    }
}

#[test]
fn reason_string_ends_at_unescaped_quote() {
    let model = new_model();
    let path = full(Path::new("message-failures/msg-a.json"));
    let store = message_failures_store(state(&model), fixed_clock());
    for body in [
        br#"{"count":1,"reason":"a,b\"c\\d at:","at":null}"#.as_slice(),
        br#"{"count":1,"reason":"a,b\"c\\d at:"}"#.as_slice(),
        br#"{"count":1,"reason":"a,b\"c\\d at:"   }"#.as_slice(),
    ] {
        model
            .lock()
            .expect("lock")
            .files
            .insert(path.clone(), body.to_vec());
        assert_eq!(
            message_failures(&store, "msg-a")
                .expect("read")
                .reason
                .as_deref(),
            Some("a,b\"c\\d at:")
        );
    }
}

#[test]
fn repeated_reads_return_same_count() {
    let model = new_model();
    let store = message_failures_store(state(&model), fixed_clock());
    assert_eq!(
        record_message_failure(&store, "msg-a", "failed").expect("record"),
        1
    );
    assert_eq!(message_failures(&store, "msg-a").expect("read").count, 1);
    assert_eq!(message_failures(&store, "msg-a").expect("read").count, 1);
}

#[test]
fn unknown_id_records_first_failure() {
    let model = new_model();
    let store = message_failures_store(state(&model), fixed_clock());
    assert_eq!(
        record_message_failure(&store, "unknown", "failed").expect("record"),
        1
    );
    assert_eq!(message_failures(&store, "unknown").expect("read").count, 1);
}

#[test]
fn whitespace_and_repeated_reason_round_trip() {
    let model = new_model();
    let store = message_failures_store(state(&model), fixed_clock());
    assert_eq!(
        record_message_failure(&store, "msg-a", " ").expect("record"),
        1
    );
    assert_eq!(
        message_failures(&store, "msg-a")
            .expect("read")
            .reason
            .as_deref(),
        Some(" ")
    );
    assert_eq!(
        record_message_failure(&store, "msg-a", " ").expect("record"),
        2
    );
    assert_eq!(
        message_failures(&store, "msg-a")
            .expect("read")
            .reason
            .as_deref(),
        Some(" ")
    );
}

#[test]
fn clear_unknown_and_repeated_id() {
    let model = new_model();
    let store = message_failures_store(state(&model), fixed_clock());
    clear_message_failures(&store, "unknown").expect("clear unknown");
    assert_eq!(message_failures(&store, "unknown").expect("read").count, 0);
    assert_eq!(
        record_message_failure(&store, "msg-a", "failed").expect("record"),
        1
    );
    clear_message_failures(&store, "msg-a").expect("clear");
    clear_message_failures(&store, "msg-a").expect("clear again");
    assert_eq!(message_failures(&store, "msg-a").expect("read").count, 0);
}

#[test]
fn clear_id_length_boundaries() {
    let model = new_model();
    let store = message_failures_store(state(&model), fixed_clock());
    for length in [79, 80, 81] {
        let id = "a".repeat(length);
        assert_eq!(
            record_message_failure(&store, &id, "failed").expect("record"),
            1
        );
        clear_message_failures(&store, &id).expect("clear");
        assert_eq!(message_failures(&store, &id).expect("read").count, 0);
    }
}

#[test]
fn records_pre_epoch_time_exactly() {
    let model = new_model();
    let before_epoch = std::time::UNIX_EPOCH - std::time::Duration::new(5, 500_000);
    let store = message_failures_store(state(&model), Arc::new(FixedClock(before_epoch)));
    assert_eq!(
        record_message_failure(&store, "msg-a", "failed").expect("record"),
        1
    );
    assert_eq!(
        message_failures(&store, "msg-a").expect("read").at,
        Some(std::time::UNIX_EPOCH - std::time::Duration::from_millis(5_001))
    );
    let model = model.lock().expect("lock");
    let bytes = model
        .files
        .get(&full(Path::new("message-failures/msg-a.json")))
        .expect("file");
    assert_eq!(
        std::str::from_utf8(bytes).expect("utf8"),
        r#"{"count":1,"reason":"failed","at":"1969-12-31T23:59:54.999Z"}"#
    );
}

#[test]
fn epoch_and_submillisecond_are_stored_as_milliseconds() {
    for instant in [
        std::time::UNIX_EPOCH,
        std::time::UNIX_EPOCH + std::time::Duration::from_micros(500),
    ] {
        let model = new_model();
        let store = message_failures_store(state(&model), Arc::new(FixedClock(instant)));
        assert_eq!(
            record_message_failure(&store, "msg-a", "failed").expect("record"),
            1
        );
        assert_eq!(
            message_failures(&store, "msg-a").expect("read").at,
            Some(std::time::UNIX_EPOCH)
        );
        let model = model.lock().expect("lock");
        let bytes = model
            .files
            .get(&full(Path::new("message-failures/msg-a.json")))
            .expect("file");
        assert_eq!(
            std::str::from_utf8(bytes).expect("utf8"),
            r#"{"count":1,"reason":"failed","at":"1970-01-01T00:00:00.000Z"}"#
        );
    }
}
