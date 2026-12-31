use crate::budget_fakes;

use budget_fakes::*;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::filesystem::FilesystemPort;
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
    StatePorts, StorePort, StoredRecord, VersionedPatch,
};
use wefton_usage::budget::{
    BudgetLedger, TurnReservationRequest, budget_ledger, budget_usage, refund_start_failure,
    reserve_turn,
};

struct CountingStore {
    batch_store: Option<Arc<dyn StorePort>>,
    inner: Arc<MemStore>,
    locks: AtomicUsize,
}

impl StorePort for CountingStore {
    fn commit_batch(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.batch_store
            .as_deref()
            .unwrap_or(self.inner.as_ref())
            .commit_batch(changes)
    }
    fn get(&self, c: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        self.inner.get(c, id)
    }
    fn list(
        &self,
        c: &str,
        p: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        self.inner.list(c, p)
    }
    fn insert(
        &self,
        c: &str,
        r: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.inner.insert(c, r)
    }
    fn update(
        &self,
        c: &str,
        id: &str,
        v: Option<u64>,
        f: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.inner.update(c, id, v, f)
    }
    fn update_many(
        &self,
        c: &str,
        p: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        self.inner.update_many(c, p)
    }
    fn delete(
        &self,
        c: &str,
        id: &str,
        v: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        self.inner.delete(c, id, v)
    }
    fn prune(
        &self,
        c: &str,
        p: &dyn Fn(&StoredRecord) -> bool,
        dry: bool,
    ) -> Result<Vec<String>, WeftonError> {
        self.inner.prune(c, p, dry)
    }
    fn archive_and_prune(
        &self,
        c: &str,
        a: &str,
        p: &dyn Fn(&StoredRecord) -> bool,
        f: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        self.inner.archive_and_prune(c, a, p, f)
    }
    fn commit_audited(
        &self,
        c: &[AuditedChange],
        o: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.inner.commit_audited(c, o)
    }
    fn acquire_file_lock(
        &self,
        path: &Path,
        options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        self.locks.fetch_add(1, Ordering::SeqCst);
        self.inner.acquire_file_lock(path, options)
    }
}

struct MemFs;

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

struct CountingState {
    store: Arc<CountingStore>,
    audit: Arc<MemAudit>,
}

impl StatePorts for CountingState {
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
    fn project_store(&self, _: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(self.store.as_ref())
    }
}

fn setup() -> (BudgetLedger, Arc<CountingStore>) {
    let (_, inner, messages, audit) = fixture(agents(vec![binding("example.secondary")], None));
    let store = Arc::new(CountingStore {
        inner,
        batch_store: None,
        locks: AtomicUsize::new(0),
    });
    let state = Arc::new(CountingState {
        store: store.clone(),
        audit,
    });
    let ledger = budget_ledger(
        state,
        Arc::new(agents(vec![binding("example.secondary")], None)),
        messages,
    );
    (ledger, store)
}

fn request(project: &str) -> TurnReservationRequest {
    TurnReservationRequest {
        project_id: project.into(),
        runtime_plugin_id: "example.secondary".into(),
        agent_id: "a".into(),
        message_id: "m".into(),
        attempt: 1,
        now: ms(1),
    }
}

fn assert_rejected(project: &str) {
    let (ledger, store) = setup();
    let expected = WeftonError {
        code: ErrorCode::InvalidInput,
        message: "invalid project id".into(),
        details: BTreeMap::new(),
    };
    let limits = secondary_limits(3, None);
    assert_eq!(
        refund_start_failure(&ledger, &request(project), "id").unwrap_err(),
        expected
    );
    assert_eq!(
        budget_usage(&ledger, project, "example.secondary", &limits, ms(1)).unwrap_err(),
        expected
    );
    assert_eq!(store.locks.load(Ordering::SeqCst), 0);
    assert_eq!(*store.inner.list_calls.lock().unwrap(), 0);
    assert!(store.inner.rows.lock().unwrap().is_empty());
}

#[test]
fn synthetic_nul_project_is_rejected() {
    assert_rejected("p\u{0}q");
}

#[test]
fn synthetic_dot_project_is_rejected() {
    assert_rejected(".");
}

#[test]
fn valid_project_reservation_is_read_and_refunded() {
    let (ledger, store) = setup();
    let limits = secondary_limits(3, None);
    let req = request("p");
    let reservation = reserve_turn(&ledger, &req, &limits).unwrap();
    let reservation_id = reservation.reservation_id.unwrap();
    assert_eq!(
        budget_usage(&ledger, "p", "example.secondary", &limits, ms(1))
            .unwrap()
            .used,
        1
    );
    assert!(refund_start_failure(&ledger, &req, &reservation_id).unwrap());
    assert_eq!(
        budget_usage(&ledger, "p", "example.secondary", &limits, ms(1))
            .unwrap()
            .used,
        0
    );
    assert_eq!(store.locks.load(Ordering::SeqCst), 4);
    let rows = store.inner.rows.lock().unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows.iter() {
        assert!(row.id.starts_with("reservation_"));
        wefton_foundation::core_ids::validate_id(&row.id).unwrap();
    }
    assert_ne!(rows[0].id, rows[1].id);
    assert_eq!(
        rows[0],
        StoredRecord {
            id: rows[0].id.clone(),
            version: 1,
            fields: BTreeMap::from([
                ("kind".into(), JsonValue::String("reservation".into())),
                (
                    "ts".into(),
                    JsonValue::String("1970-01-01T00:00:00.001Z".into()),
                ),
                (
                    "runtimePluginId".into(),
                    JsonValue::String("example.secondary".into()),
                ),
                ("agentId".into(), JsonValue::String("a".into())),
                ("messageId".into(), JsonValue::String("m".into())),
                ("attempt".into(), JsonValue::Number(JsonNumber::Unsigned(1))),
                ("epoch".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
                ("projectId".into(), JsonValue::String("p".into())),
            ]),
        }
    );
    assert_eq!(
        rows[1],
        StoredRecord {
            id: rows[1].id.clone(),
            version: 1,
            fields: BTreeMap::from([
                ("kind".into(), JsonValue::String("refund".into())),
                (
                    "ts".into(),
                    JsonValue::String("1970-01-01T00:00:00.001Z".into()),
                ),
                (
                    "runtimePluginId".into(),
                    JsonValue::String("example.secondary".into()),
                ),
                ("agentId".into(), JsonValue::String("a".into())),
                ("messageId".into(), JsonValue::String("m".into())),
                ("attempt".into(), JsonValue::Number(JsonNumber::Unsigned(1))),
                ("epoch".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
                ("reservationId".into(), JsonValue::String(reservation_id)),
                ("projectId".into(), JsonValue::String("p".into())),
            ]),
        }
    );
}

#[derive(Default)]
struct RecordingBatchStore {
    calls: std::sync::Mutex<Vec<(usize, usize)>>,
    fail: std::sync::atomic::AtomicBool,
}
impl StorePort for RecordingBatchStore {
    fn commit_batch(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.calls
            .lock()
            .unwrap()
            .push((changes.as_ptr() as usize, changes.len()));
        if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
            Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Conflict,
                message: "injected".into(),
                details: std::collections::BTreeMap::from([(
                    "reason".into(),
                    wefton_foundation::core_error::JsonValue::String("fixture".into()),
                )]),
            })
        } else {
            Ok(DurableCommit { value: () })
        }
    }
    fn get(&self, _: &str, _: &str) -> Result<Option<StoredRecord>, WeftonError> {
        panic!("unexpected get")
    }
    fn list(
        &self,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        panic!("unexpected list")
    }
    fn insert(
        &self,
        _: &str,
        _: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        panic!("unexpected insert")
    }
    fn update(
        &self,
        _: &str,
        _: &str,
        _: Option<u64>,
        _: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        panic!("unexpected update")
    }
    fn update_many(
        &self,
        _: &str,
        _: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        panic!("unexpected update_many")
    }
    fn delete(&self, _: &str, _: &str, _: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> {
        panic!("unexpected delete")
    }
    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>, WeftonError> {
        panic!("unexpected prune")
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        panic!("unexpected archive")
    }
    fn commit_audited(
        &self,
        _: &[wefton_state_ports::store::AuditedChange],
        _: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        panic!("unexpected audited commit")
    }
    fn acquire_file_lock(
        &self,
        _: &std::path::Path,
        _: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        panic!("unexpected lock")
    }
}
#[test]
fn commit_batch_forwards_slice_and_outcome() {
    let recording = Arc::new(RecordingBatchStore::default());
    let (_, original) = setup();
    let wrapper = CountingStore {
        inner: original.inner.clone(),
        locks: AtomicUsize::new(0),
        batch_store: Some(recording.clone()),
    };
    let changes = [
        wefton_state_ports::store::AuditedChange::Delete {
            collection: "first".into(),
            id: "one".into(),
            version: 1,
        },
        wefton_state_ports::store::AuditedChange::Delete {
            collection: "second".into(),
            id: "two".into(),
            version: 2,
        },
    ];
    let receipt = wrapper.commit_batch(&changes).unwrap();
    assert_eq!(receipt.value, ());
    assert_eq!(
        recording.calls.lock().unwrap().as_slice(),
        &[(changes.as_ptr() as usize, changes.len())]
    );
    recording
        .fail
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let error = wrapper.commit_batch(&changes).unwrap_err();
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Conflict
    );
    assert_eq!(error.message, "injected");
    assert_eq!(error.details.keys().collect::<Vec<_>>(), vec!["reason"]);
    assert!(
        matches!(error.details.get("reason"), Some(wefton_foundation::core_error::JsonValue::String(s)) if s == "fixture")
    );
    assert_eq!(
        recording.calls.lock().unwrap().as_slice(),
        &[
            (changes.as_ptr() as usize, changes.len()),
            (changes.as_ptr() as usize, changes.len())
        ]
    );
}
