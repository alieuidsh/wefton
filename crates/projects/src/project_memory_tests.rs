use super::*;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::platform_policy_records::{ClockReconcileResult, OperationClock};
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent,
};
use wefton_state_ports::store::{AdvisoryLock, DurableCommit, StorePort, VersionedPatch};

type R<T> = Result<T, WeftonError>;

struct FrozenClock(SystemTime);
impl ClockPort for FrozenClock {
    fn now(&self) -> SystemTime {
        self.0
    }
    fn sleep(&self, _: u64) {}
    fn reconcile_clock(&self, _: &OperationClock) -> R<ClockReconcileResult> {
        unreachable!()
    }
}

struct NoopLock;
impl AdvisoryLock for NoopLock {
    fn touch(&self) -> R<()> {
        Ok(())
    }
    fn release(self: Box<Self>) -> R<()> {
        Ok(())
    }
}

struct TransactionalFakeStore {
    rows: Mutex<BTreeMap<(String, String), StoredRecord>>,
    audit_events: Mutex<Vec<AuditObligation>>,
    fail_audit: AtomicBool,
}

impl TransactionalFakeStore {
    fn new() -> Self {
        Self {
            rows: Mutex::new(BTreeMap::new()),
            audit_events: Mutex::new(Vec::new()),
            fail_audit: AtomicBool::new(false),
        }
    }

    fn seed(&self, collection: &str, id: &str, fields: BTreeMap<String, JsonValue>) {
        self.rows.lock().unwrap().insert(
            (collection.to_string(), id.to_string()),
            StoredRecord {
                id: id.to_string(),
                version: 1,
                fields,
            },
        );
    }
}

impl StorePort for TransactionalFakeStore {
    fn get(&self, collection: &str, id: &str) -> R<Option<StoredRecord>> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .get(&(collection.to_string(), id.to_string()))
            .cloned())
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> R<Vec<StoredRecord>> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|((c, _), _)| c == collection)
            .map(|(_, row)| row.clone())
            .filter(predicate)
            .collect())
    }
    fn insert(&self, _: &str, _: &InsertRecord) -> R<DurableCommit<StoredRecord>> {
        panic!("project_memory must commit atomically via commit_audited_at_head, not bare insert")
    }
    fn update(
        &self,
        _: &str,
        _: &str,
        _: Option<u64>,
        _: &mut dyn FnMut(&mut StoredRecord) -> R<Option<StoredRecord>>,
    ) -> R<DurableCommit<StoredRecord>> {
        unreachable!()
    }
    fn update_many(&self, _: &str, _: &[VersionedPatch]) -> R<DurableCommit<Vec<StoredRecord>>> {
        unreachable!()
    }
    fn delete(&self, _: &str, _: &str, _: Option<u64>) -> R<DurableCommit<bool>> {
        panic!("project_memory must commit atomically via commit_audited_at_head, not bare delete")
    }
    fn prune(&self, _: &str, _: &dyn Fn(&StoredRecord) -> bool, _: bool) -> R<Vec<String>> {
        unreachable!()
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: &mut dyn FnMut(&StoredRecord) -> R<InsertRecord>,
    ) -> R<DurableCommit<Vec<String>>> {
        unreachable!()
    }
    fn commit_audited(&self, _: &[AuditedChange], _: &[AuditObligation]) -> R<DurableCommit<()>> {
        unreachable!()
    }
    fn commit_audited_at_head(
        &self,
        changes: &[AuditedChange],
        obligations: &[AuditObligation],
    ) -> R<DurableCommit<()>> {
        wefton_state_ports::store::validate_audited_batch(changes, obligations)?;
        if self.fail_audit.load(Ordering::SeqCst) {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "injected audit failure".into(),
                details: BTreeMap::from([(
                    "reason".into(),
                    JsonValue::String("audit_injected_fault".into()),
                )]),
            });
        }
        let mut rows = self.rows.lock().unwrap();
        let mut staged = rows.clone();
        for change in changes {
            match change {
                AuditedChange::Insert { collection, record } => {
                    let key = (collection.clone(), record.id.clone());
                    assert!(!staged.contains_key(&key), "duplicate insert {key:?}");
                    staged.insert(
                        key,
                        StoredRecord {
                            id: record.id.clone(),
                            version: 1,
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
                    let existing = staged.remove(&key).expect("delete target must exist");
                    assert_eq!(existing.version, *version, "delete version must match");
                }
                _ => unreachable!(),
            }
        }
        *rows = staged;
        self.audit_events
            .lock()
            .unwrap()
            .extend(obligations.iter().cloned());
        Ok(DurableCommit { value: () })
    }
    fn acquire_file_lock(&self, _: &Path, _: &LockOptions) -> R<Box<dyn AdvisoryLock>> {
        Ok(Box::new(NoopLock))
    }
}

struct PanicAudit;
impl AuditPort for PanicAudit {
    fn append(&self, _: &SanitizedAuditEvent, _: &mut dyn FnMut(u64)) -> R<AuditRecord> {
        panic!("project_memory must audit inside commit_audited_at_head, not standalone append")
    }
    fn read_tail(&self, _: usize, _: &mut dyn FnMut(u64)) -> R<Vec<AuditRecord>> {
        unreachable!()
    }
    fn read_since(&self, _: u64, _: &mut dyn FnMut(u64)) -> R<Vec<AuditRecord>> {
        unreachable!()
    }
    fn verify(&self, _: &AuditVerifyOptions, _: &mut dyn FnMut(u64)) -> R<AuditVerification> {
        unreachable!()
    }
    fn archive(&self, _: &AuditArchiveRequest, _: &mut dyn FnMut(u64)) -> R<AuditArchiveResult> {
        unreachable!()
    }
}

struct FakeState {
    global: TransactionalFakeStore,
    project_a: TransactionalFakeStore,
    project_b: TransactionalFakeStore,
    audit: PanicAudit,
}

impl StatePorts for FakeState {
    fn store(&self) -> &dyn StorePort {
        &self.global
    }
    fn audit(&self) -> &dyn AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        unreachable!()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        unreachable!()
    }
    fn project_store(&self, project_id: &str) -> R<&dyn StorePort> {
        match project_id {
            "proj_a" => Ok(&self.project_a),
            "proj_b" => Ok(&self.project_b),
            _ => Err(WeftonError {
                code: ErrorCode::NotFound,
                message: "project not found".into(),
                details: BTreeMap::new(),
            }),
        }
    }
}

fn fixture_state(max_entries_a: u64) -> FakeState {
    let state = FakeState {
        global: TransactionalFakeStore::new(),
        project_a: TransactionalFakeStore::new(),
        project_b: TransactionalFakeStore::new(),
        audit: PanicAudit,
    };
    let policy = JsonValue::Object(BTreeMap::from([(
        "limits".into(),
        JsonValue::Object(BTreeMap::from([(
            "project_memory".into(),
            JsonValue::Object(BTreeMap::from([(
                "max_entries".into(),
                JsonValue::Number(JsonNumber::Unsigned(max_entries_a)),
            )])),
        )])),
    )]));
    state.global.seed(
        "projects",
        "proj_a",
        BTreeMap::from([
            ("name".into(), JsonValue::String("alpha".into())),
            ("policy".into(), policy),
        ]),
    );
    state.global.seed(
        "projects",
        "proj_b",
        BTreeMap::from([("name".into(), JsonValue::String("beta".into()))]),
    );
    state.project_a.seed(
        "agents",
        "agent_a1",
        BTreeMap::from([
            ("projectId".into(), JsonValue::String("proj_a".into())),
            ("status".into(), JsonValue::String("IDLE".into())),
        ]),
    );
    state.project_a.seed(
        "agents",
        "agent_retired",
        BTreeMap::from([
            ("projectId".into(), JsonValue::String("proj_a".into())),
            ("status".into(), JsonValue::String("RETIRED".into())),
        ]),
    );
    state
}

#[test]
fn failed_audit_leaves_memory_unchanged_for_insert_prune_and_remove() {
    let state = fixture_state(2);
    let clock = FrozenClock(UNIX_EPOCH + Duration::from_secs(1_760_000_000));
    let host = MemoryCaller::HostOperator("human:lead".into());

    let e1 = add_memory(&state, &clock, "proj_a", &host, "first entry").unwrap();
    let e2 = add_memory(&state, &clock, "proj_a", &host, "second entry").unwrap();
    assert_eq!(e1.entry.seq, 1);
    assert_eq!(e2.entry.seq, 2);
    assert_eq!(state.project_a.audit_events.lock().unwrap().len(), 2);

    // Fault-inject audit failure during an add that would also prune entry #1.
    state.project_a.fail_audit.store(true, Ordering::SeqCst);
    let err = add_memory(
        &state,
        &clock,
        "proj_a",
        &host,
        "third entry triggers prune",
    )
    .unwrap_err();
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("audit_injected_fault".into()))
    );

    // Memory MUST remain unchanged: e1 and e2 still present, third entry absent.
    let entries = list_memory(&state, "proj_a", &host).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].id, e1.entry.id);
    assert_eq!(entries[1].id, e2.entry.id);

    // Fault-inject audit failure during remove: e1 must remain intact.
    let err = remove_memory(&state, "proj_a", &host, &e1.entry.id).unwrap_err();
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("audit_injected_fault".into()))
    );
    let entries = list_memory(&state, "proj_a", &host).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].id, e1.entry.id);

    // Clear fault: third entry commits atomically with prune of e1 (same millisecond!).
    state.project_a.fail_audit.store(false, Ordering::SeqCst);
    let e3 = add_memory(&state, &clock, "proj_a", &host, "third entry succeeds").unwrap();
    assert_eq!(e3.entry.seq, 3);
    assert_eq!(e3.pruned_ids, vec![e1.entry.id.clone()]);
    let entries = list_memory(&state, "proj_a", &host).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].id, e2.entry.id);
    assert_eq!(entries[1].id, e3.entry.id);
    // Audit batch emitted both project.memory.add and project.memory.pruned atomically.
    assert_eq!(state.project_a.audit_events.lock().unwrap().len(), 4);
}

#[test]
fn host_model_claim_writes_and_reads_no_memory() {
    let state = fixture_state(10);
    let clock = FrozenClock(UNIX_EPOCH + Duration::from_secs(1_760_000_000));
    let host = MemoryCaller::HostOperator("model:atlas".into());
    assert!(add_memory(&state, &clock, "proj_a", &host, "model entry").is_err());
    assert!(list_memory(&state, "proj_a", &host).is_err());
    let bad = MemoryCaller::HostOperator("bogus".into());
    assert!(list_memory(&state, "proj_a", &bad).is_err());
}

#[test]
fn channel_agent_scoped_to_own_project_and_remove_stays_host_only() {
    let state = fixture_state(10);
    let clock = FrozenClock(UNIX_EPOCH + Duration::from_secs(1_760_000_000));
    let host = MemoryCaller::HostOperator("human:lead".into());
    let agent_a = MemoryCaller::ChannelAgent {
        project_id: "proj_a".into(),
        agent_id: "agent_a1".into(),
    };
    let retired_a = MemoryCaller::ChannelAgent {
        project_id: "proj_a".into(),
        agent_id: "agent_retired".into(),
    };

    let added = add_memory(&state, &clock, "proj_a", &agent_a, "from worker").unwrap();
    assert_eq!(added.entry.author, "agent:agent_a1");

    // Own project list succeeds.
    assert_eq!(list_memory(&state, "proj_a", &agent_a).unwrap().len(), 1);

    // Cross-project read and write are refused.
    assert_eq!(
        list_memory(&state, "proj_b", &agent_a)
            .unwrap_err()
            .details
            .get("reason"),
        Some(&JsonValue::String("project_memory_forbidden".into()))
    );
    assert_eq!(
        add_memory(&state, &clock, "proj_b", &agent_a, "escape")
            .unwrap_err()
            .details
            .get("reason"),
        Some(&JsonValue::String("project_memory_forbidden".into()))
    );

    // Retired agent is refused.
    assert_eq!(
        list_memory(&state, "proj_a", &retired_a)
            .unwrap_err()
            .details
            .get("reason"),
        Some(&JsonValue::String("project_memory_forbidden".into()))
    );

    // Remove stays host-only.
    assert_eq!(
        remove_memory(&state, "proj_a", &agent_a, &added.entry.id)
            .unwrap_err()
            .details
            .get("reason"),
        Some(&JsonValue::String("project_memory_remove_host_only".into()))
    );
    // Host operator can remove cleanly.
    let removed = remove_memory(&state, "proj_a", &host, &added.entry.id).unwrap();
    assert_eq!(removed.id, added.entry.id);
}
