//! Regression test for the retry state kept when releasing leadership fails.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_agents::leadership::{
    LeaderLifecycle, acquire_leadership, leadership, release_leadership,
};
use wefton_agents::lease_store::lease_store;
use wefton_contracts::{
    platform_policy_records as policy, platform_records as records, platform_tree_records as tree,
};
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::runner_host::{
    RunnerHostPort, RunnerTerminationOutcome, RunnerTerminationPolicy,
};
use wefton_feature_ports::lifecycle::{
    LifecycleClaimAcquireRequest, LifecycleClaimReleaseRequest, LifecycleService,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::credentials::CredentialPort;
use wefton_state_ports::filesystem::FilesystemPort;
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
    StatePorts, StorePort, StoredRecord, VersionedPatch,
};

type R<T> = Result<T, WeftonError>;

#[derive(Default)]
struct MemStore {
    fail_expiry: AtomicBool,
    locks: Mutex<Vec<std::path::PathBuf>>,
    rows: Mutex<BTreeMap<(String, String), StoredRecord>>,
}

struct DummyLock;
impl AdvisoryLock for DummyLock {
    fn touch(&self) -> R<()> {
        Ok(())
    }
    fn release(self: Box<Self>) -> R<()> {
        Ok(())
    }
}

impl StorePort for MemStore {
    fn get(&self, col: &str, id: &str) -> R<Option<StoredRecord>> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .get(&(col.into(), id.into()))
            .cloned())
    }
    fn list(&self, col: &str, pred: &dyn Fn(&StoredRecord) -> bool) -> R<Vec<StoredRecord>> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|((c, _), r)| c == col && pred(r))
            .map(|(_, r)| r.clone())
            .collect())
    }
    fn insert(&self, col: &str, rec: &InsertRecord) -> R<DurableCommit<StoredRecord>> {
        let mut map = self.rows.lock().unwrap();
        let stored = StoredRecord {
            id: rec.id.clone(),
            version: 1,
            fields: rec.fields.clone(),
        };
        map.insert((col.into(), rec.id.clone()), stored.clone());
        Ok(DurableCommit { value: stored })
    }
    fn update(
        &self,
        col: &str,
        id: &str,
        expected: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> R<Option<StoredRecord>>,
    ) -> R<DurableCommit<StoredRecord>> {
        let mut map = self.rows.lock().unwrap();
        if col == "leases" && self.fail_expiry.swap(false, Ordering::SeqCst) {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "expiry failure".into(),
                details: Default::default(),
            });
        }
        let row = map
            .get_mut(&(col.into(), id.into()))
            .ok_or_else(|| WeftonError {
                code: ErrorCode::NotFound,
                message: "missing".into(),
                details: Default::default(),
            })?;
        if let Some(v) = expected
            && row.version != v
        {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "mismatch".into(),
                details: Default::default(),
            });
        }
        if let Some(replaced) = mutator(row)? {
            *row = replaced;
        }
        row.version += 1;
        Ok(DurableCommit { value: row.clone() })
    }
    fn update_many(&self, _: &str, _: &[VersionedPatch]) -> R<DurableCommit<Vec<StoredRecord>>> {
        unreachable!()
    }
    fn commit_batch(&self, changes: &[AuditedChange]) -> R<DurableCommit<()>> {
        let conflict = |message: &str| WeftonError {
            code: ErrorCode::Conflict,
            message: message.into(),
            details: Default::default(),
        };
        let mut map = self.rows.lock().unwrap();
        // Validate all first so the batch is atomic, like the real store.
        for change in changes {
            match change {
                AuditedChange::Insert { collection, record } => {
                    if map.contains_key(&(collection.clone(), record.id.clone())) {
                        return Err(conflict("already exists"));
                    }
                }
                AuditedChange::Replace { collection, record } => {
                    let current = map.get(&(collection.clone(), record.id.clone()));
                    if current.is_none_or(|row| row.version != record.version) {
                        return Err(conflict("version mismatch"));
                    }
                }
                AuditedChange::Delete {
                    collection,
                    id,
                    version,
                } => {
                    let current = map.get(&(collection.clone(), id.clone()));
                    if current.is_none_or(|row| row.version != *version) {
                        return Err(conflict("version mismatch"));
                    }
                }
                AuditedChange::Fence { .. } => {}
            }
        }
        for change in changes {
            match change {
                AuditedChange::Insert { collection, record } => {
                    let stored = StoredRecord {
                        id: record.id.clone(),
                        version: 1,
                        fields: record.fields.clone(),
                    };
                    map.insert((collection.clone(), record.id.clone()), stored);
                }
                AuditedChange::Replace { collection, record } => {
                    let mut next = record.clone();
                    next.version += 1;
                    map.insert((collection.clone(), record.id.clone()), next);
                }
                AuditedChange::Delete { collection, id, .. } => {
                    map.remove(&(collection.clone(), id.clone()));
                }
                AuditedChange::Fence { .. } => {}
            }
        }
        Ok(DurableCommit { value: () })
    }
    fn delete(&self, col: &str, id: &str, _: Option<u64>) -> R<DurableCommit<bool>> {
        Ok(DurableCommit {
            value: self
                .rows
                .lock()
                .unwrap()
                .remove(&(col.into(), id.into()))
                .is_some(),
        })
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
    fn acquire_file_lock(&self, path: &Path, _: &LockOptions) -> R<Box<dyn AdvisoryLock>> {
        self.locks.lock().unwrap().push(path.to_owned());
        Ok(Box::new(DummyLock))
    }
}

struct NoopAudit(AtomicBool);
impl AuditPort for NoopAudit {
    fn read_tail(
        &self,
        _: usize,
        _: &mut dyn FnMut(u64),
    ) -> R<Vec<wefton_state_ports::audit::AuditRecord>> {
        Ok(vec![])
    }
    fn read_since(
        &self,
        _: u64,
        _: &mut dyn FnMut(u64),
    ) -> R<Vec<wefton_state_ports::audit::AuditRecord>> {
        Ok(vec![])
    }
    fn append(
        &self,
        _: &wefton_state_ports::audit::SanitizedAuditEvent,
        _: &mut dyn FnMut(u64),
    ) -> R<wefton_state_ports::audit::AuditRecord> {
        if self.0.swap(false, Ordering::SeqCst) {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "audit failure".into(),
                details: Default::default(),
            });
        }
        Ok(wefton_state_ports::audit::AuditRecord {
            seq: 1,
            ts: UNIX_EPOCH,
            actor: "human:op".into(),
            action: "lease".into(),
            scope: JsonValue::Null,
            correlation_id: JsonValue::Null,
            data: JsonValue::Null,
            prev_hash: String::new(),
            hash: "h1".into(),
            raw: JsonValue::Null,
        })
    }
    fn verify(
        &self,
        _: &wefton_state_ports::audit::AuditVerifyOptions,
        _: &mut dyn FnMut(u64),
    ) -> R<wefton_state_ports::audit::AuditVerification> {
        unreachable!()
    }
    fn archive(
        &self,
        _: &wefton_state_ports::audit::AuditArchiveRequest,
        _: &mut dyn FnMut(u64),
    ) -> R<wefton_state_ports::audit::AuditArchiveResult> {
        unreachable!()
    }
}

struct MemState {
    store: MemStore,
    audit: NoopAudit,
}

impl StatePorts for MemState {
    fn store(&self) -> &dyn StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        unreachable!()
    }
    fn credentials(&self) -> &dyn CredentialPort {
        unreachable!()
    }
    fn project_store(&self, _: &str) -> R<&dyn StorePort> {
        Ok(&self.store)
    }
}

struct FixedClock;
impl ClockPort for FixedClock {
    fn boot_identity(&self) -> R<String> {
        Ok("00000000-0000-0000-0000-000000000001".into())
    }
    fn now(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(10_000)
    }
    fn sleep(&self, _: u64) {}
    fn reconcile_clock(&self, _: &policy::OperationClock) -> R<policy::ClockReconcileResult> {
        unreachable!()
    }
}

struct FixedHost;
impl RunnerHostPort for FixedHost {
    fn daemon_spawn_request(
        &self,
        _: &str,
    ) -> R<wefton_execution_ports::process::ProcessSpawnRequest> {
        unreachable!()
    }
    fn self_pid(&self) -> R<u32> {
        Ok(12345)
    }
    fn process_start_identity(&self, _: u32, _: Duration) -> R<Option<SystemTime>> {
        Ok(Some(UNIX_EPOCH + Duration::from_secs(5_000)))
    }
    fn owner_start_identity(&self, _: u32) -> R<Option<String>> {
        Ok(Some("linux:00000000-0000-0000-0000-000000000001:42".into()))
    }
    fn terminate_tree(
        &self,
        _: u32,
        _: Option<SystemTime>,
        _: RunnerTerminationPolicy,
        _: Duration,
    ) -> R<RunnerTerminationOutcome> {
        unreachable!()
    }
}

struct FlakyLifecycle {
    fail_deregister_once: AtomicBool,
    fail_release_once: AtomicBool,
    deregister_calls: AtomicUsize,
    release_calls: AtomicUsize,
    claim_released: AtomicBool,
}

impl LifecycleService for FlakyLifecycle {
    fn current_claim_epoch(&self, _: &records::PlatformScope, _: &str) -> R<u64> {
        Ok(0)
    }
    fn register_tree(&self, t: &tree::ProcessTreeIdentity) -> R<tree::TreeRegistrationResult> {
        Ok(tree::TreeRegistrationResult {
            interface_revision: t.interface_revision.clone(),
            schema_version: t.schema_version,
            request_id: t.request_id.clone(),
            scope: t.scope.clone(),
            reason_code: t.reason_code.clone(),
            status: tree::TreeRegistrationStatus::Registered,
            tree: Some(t.clone()),
        })
    }
    fn deregister_tree(&self, _: &tree::ProcessTreeIdentity) -> R<bool> {
        self.deregister_calls.fetch_add(1, Ordering::SeqCst);
        if self.fail_deregister_once.swap(false, Ordering::SeqCst) {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "transient deregister failure".into(),
                details: Default::default(),
            });
        }
        Ok(true)
    }
    fn acquire_claim(&self, req: &LifecycleClaimAcquireRequest) -> R<tree::LifecycleClaimResult> {
        self.claim_released.store(false, Ordering::SeqCst);
        Ok(tree::LifecycleClaimResult {
            interface_revision: req.interface_revision.clone(),
            schema_version: req.schema_version,
            request_id: req.request_id.clone(),
            scope: req.scope.clone(),
            reason_code: req.reason_code.clone(),
            status: tree::LifecycleClaimStatus::Acquired,
            claim: Some(tree::LifecycleClaim {
                interface_revision: req.interface_revision.clone(),
                schema_version: req.schema_version,
                request_id: req.request_id.clone(),
                scope: req.scope.clone(),
                reason_code: req.reason_code.clone(),
                data_dir_identity: req.data_dir_identity.clone(),
                owner_identity: req.owner_identity.clone(),
                owner_epoch: req.owner_epoch,
                fencing_revision: 1,
                resource_identity: req.resource_identity.clone(),
                claim_ref: "claim-flaky-1".into(),
            }),
        })
    }
    fn release_claim(&self, req: &LifecycleClaimReleaseRequest) -> R<tree::LifecycleClaimResult> {
        self.release_calls.fetch_add(1, Ordering::SeqCst);
        if self.fail_release_once.swap(false, Ordering::SeqCst) {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "transient release failure".into(),
                details: Default::default(),
            });
        }
        self.claim_released.store(true, Ordering::SeqCst);
        Ok(tree::LifecycleClaimResult {
            interface_revision: req.interface_revision.clone(),
            schema_version: req.schema_version,
            request_id: req.request_id.clone(),
            scope: req.scope.clone(),
            reason_code: req.reason_code.clone(),
            status: tree::LifecycleClaimStatus::Released,
            claim: None,
        })
    }
    fn liveness(&self, _: &tree::TreeLivenessRequest) -> R<tree::TreeLivenessResult> {
        unreachable!()
    }
    fn close(&self, _: &tree::TreeCloseRequest) -> R<tree::TreeCloseResult> {
        unreachable!()
    }
}

#[test]
fn part4_p1_2_leader_release_retains_retry_state_across_deregister_and_release_failures() {
    check_release(false);
}

#[test]
fn pmg17_leader_release_write() {
    check_release(true);
}

fn setup(
    expiry: bool,
) -> (
    Arc<MemState>,
    Arc<FlakyLifecycle>,
    wefton_agents::leadership::Leadership,
    wefton_agents::lease_store::LeaseStore,
) {
    let state = Arc::new(MemState {
        store: MemStore::default(),
        audit: NoopAudit(AtomicBool::new(false)),
    });
    state
        .store
        .insert(
            "agents",
            &InsertRecord {
                id: "leader-1".into(),
                fields: BTreeMap::from([
                    ("id".into(), JsonValue::String("leader-1".into())),
                    ("projectId".into(), JsonValue::String("proj-lead".into())),
                    ("role".into(), JsonValue::String("leader".into())),
                    ("status".into(), JsonValue::String("ACTIVE".into())),
                ]),
            },
        )
        .unwrap();

    let flaky = Arc::new(FlakyLifecycle {
        fail_deregister_once: AtomicBool::new(!expiry),
        fail_release_once: AtomicBool::new(!expiry),
        deregister_calls: AtomicUsize::new(0),
        release_calls: AtomicUsize::new(0),
        claim_released: AtomicBool::new(false),
    });
    let ttl = Duration::from_secs(60);
    let leases = lease_store(state.clone(), ttl).unwrap();
    let leases_check = leases.clone();
    let scope = records::PlatformScope {
        os: "linux".into(),
        user_identity: "u1".into(),
        data_dir_identity: "d1".into(),
        project_id: None,
    };
    let lc = LeaderLifecycle::new(
        flaky.clone(),
        Arc::new(FixedClock),
        Arc::new(FixedHost),
        scope,
    );
    let svc = leadership(state.clone(), leases).with_lifecycle(lc);
    (state, flaky, svc, leases_check)
}

#[test]
fn leadership_order_acquire_and_compensate() {
    let (state, _, svc, _) = setup(true);
    let now = UNIX_EPOCH + Duration::from_secs(10_000);
    let ttl = Duration::from_secs(60);
    let acquire = |at, fail| {
        state.audit.0.store(fail, Ordering::SeqCst);
        let result = acquire_leadership(&svc, "proj-lead", "leader-1", "human:op", ttl, at);
        let locks = std::mem::take(&mut *state.store.locks.lock().unwrap());
        assert_eq!(
            locks,
            [
                Path::new("locks/effect-authorization.lock"),
                Path::new("locks/project-proj-lead.lock")
            ]
        );
        result
    };
    assert_eq!(acquire(now, true).unwrap_err().message, "audit failure");
    assert!(state.store.get("leases", "proj-lead").unwrap().is_none());
    let first = acquire(now, false).unwrap();
    let before = state
        .store
        .get("leases", "proj-lead")
        .unwrap()
        .unwrap()
        .fields;
    let later = now + Duration::from_secs(1);
    assert_eq!(acquire(later, true).unwrap_err().message, "audit failure");
    assert_eq!(
        state
            .store
            .get("leases", "proj-lead")
            .unwrap()
            .unwrap()
            .fields,
        before
    );
    assert_eq!(acquire(later, false).unwrap().epoch, first.epoch);
    assert_eq!(acquire(later + ttl, false).unwrap().epoch, first.epoch + 1);
}

fn check_release(expiry: bool) {
    let (state, flaky, svc, leases_check) = setup(expiry);
    let now = UNIX_EPOCH + Duration::from_secs(10_000);
    let ttl = Duration::from_secs(60);

    let acquired = acquire_leadership(&svc, "proj-lead", "leader-1", "human:op", ttl, now).unwrap();

    if expiry {
        state.store.fail_expiry.store(true, Ordering::SeqCst);
        let err = release_leadership(&svc, "proj-lead", "agent:leader-1", now).unwrap_err();
        assert_eq!(err.message, "expiry failure");
        assert!(
            wefton_agents::lease_store::lease_status(&leases_check, "proj-lead", now)
                .unwrap()
                .unwrap()
                .live
        );
        assert!(
            !flaky.claim_released.load(Ordering::SeqCst),
            "live lease left unfenced"
        );
        release_leadership(&svc, "proj-lead", "agent:leader-1", now).unwrap();
        assert!(flaky.claim_released.load(Ordering::SeqCst));
        assert!(
            !wefton_agents::lease_store::lease_status(&leases_check, "proj-lead", now)
                .unwrap()
                .unwrap()
                .live
        );
        let next = acquire_leadership(&svc, "proj-lead", "leader-1", "human:op", ttl, now).unwrap();
        assert_eq!(next.epoch, acquired.epoch + 1);
        state.audit.0.store(true, Ordering::SeqCst);
        assert!(release_leadership(&svc, "proj-lead", "agent:leader-1", now).is_err());
        assert!(flaky.claim_released.load(Ordering::SeqCst));
        assert!(
            !wefton_agents::lease_store::lease_status(&leases_check, "proj-lead", now)
                .unwrap()
                .unwrap()
                .live
        );
        return;
    }
    // 1st release attempt fails at deregister_tree -> ownership & lease retained (still live!) for retry.
    let err1 = release_leadership(&svc, "proj-lead", "agent:leader-1", now).unwrap_err();
    assert_eq!(err1.code, ErrorCode::IoError);
    assert_eq!(flaky.deregister_calls.load(Ordering::SeqCst), 1);
    assert_eq!(flaky.release_calls.load(Ordering::SeqCst), 0);
    let after1 = wefton_agents::lease_store::lease_status(&leases_check, "proj-lead", now)
        .unwrap()
        .expect("lease must remain present after deregister failure");
    assert!(
        after1.live,
        "lease must remain live after deregister failure"
    );
    assert_eq!(after1.epoch, acquired.epoch);
    assert_eq!(after1.leader_id, "leader-1");

    // 2nd release attempt succeeds at deregister_tree, fails at release_claim -> claim retry & live lease retained!
    let err2 = release_leadership(&svc, "proj-lead", "agent:leader-1", now).unwrap_err();
    assert_eq!(err2.code, ErrorCode::IoError);
    assert_eq!(flaky.deregister_calls.load(Ordering::SeqCst), 2);
    assert_eq!(flaky.release_calls.load(Ordering::SeqCst), 1);
    assert!(!flaky.claim_released.load(Ordering::SeqCst));
    let after2 = wefton_agents::lease_store::lease_status(&leases_check, "proj-lead", now)
        .unwrap()
        .expect("lease must remain present after claim release failure");
    assert!(
        after2.live,
        "lease must remain live after claim release failure"
    );
    assert_eq!(after2.epoch, acquired.epoch);

    // 3rd release attempt skips already-deregistered tree, retries release_claim, and releases lease!
    release_leadership(&svc, "proj-lead", "agent:leader-1", now).unwrap();
    assert_eq!(flaky.deregister_calls.load(Ordering::SeqCst), 2);
    assert_eq!(flaky.release_calls.load(Ordering::SeqCst), 2);
    assert!(flaky.claim_released.load(Ordering::SeqCst));
    let after3 = wefton_agents::lease_store::lease_status(&leases_check, "proj-lead", now).unwrap();
    assert!(
        after3.as_ref().is_none_or(|v| !v.live),
        "lease must no longer be live once release succeeds (got {after3:?})"
    );
}
