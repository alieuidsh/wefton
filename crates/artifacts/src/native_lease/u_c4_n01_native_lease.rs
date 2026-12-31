use super::{fence_matches, local_lease_bound_ms};
use wefton_contracts::platform_policy_records::{InstallationLease, LeasePurpose};
use wefton_contracts::platform_records::PlatformScope;

fn fixture(revision: u64) -> InstallationLease {
    InstallationLease {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "s15-request-1".into(),
        scope: PlatformScope {
            os: "windows".into(),
            user_identity: "s15-user".into(),
            data_dir_identity: "s15-data-root".into(),
            project_id: Some("s15-project".into()),
        },
        reason_code: "fixture-native".into(),
        lease_id: "lease-1".into(),
        runtime_id: "openai.codex".into(),
        install_id: "install-1".into(),
        version_identity_ref: "verify-1".into(),
        purpose: LeasePurpose::Stage,
        owner_identity: "owner-a".into(),
        owner_epoch: 7,
        fencing_revision: revision,
        expires_at_utc: std::time::UNIX_EPOCH,
        operation_id: "operation-1".into(),
    }
}

#[test]
fn l_local_bound() {
    assert_eq!(local_lease_bound_ms(), 2_000);
}

#[test]
fn l_fence_exact() {
    assert!(fence_matches(&fixture(9), 9));
}

#[test]
fn l_fence_stale_false() {
    assert!(!fence_matches(&fixture(9), 8));
}

#[test]
fn l_fence_max_safe() {
    assert!(fence_matches(&fixture(u64::MAX), u64::MAX));
    assert!(!fence_matches(&fixture(u64::MAX), 0));
}

struct NoCalls;

impl wefton_state_ports::store::StatePorts for NoCalls {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        panic!("unexpected store access")
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        panic!("unexpected audit access")
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        panic!("unexpected filesystem access")
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        panic!("unexpected credentials access")
    }
    fn project_store(
        &self,
        _: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, wefton_foundation::core_error::WeftonError>
    {
        panic!("unexpected project store access")
    }
}

impl wefton_feature_ports::lifecycle::LifecycleService for NoCalls {
    fn register_tree(
        &self,
        _: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeRegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected lifecycle call")
    }
    fn acquire_claim(
        &self,
        input: &wefton_feature_ports::lifecycle::LifecycleClaimAcquireRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::LifecycleClaimResult,
        wefton_foundation::core_error::WeftonError,
    > {
        if input.deadline.remaining_ms == 7 {
            return Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::IoError,
                message: "ERR_DEADLINE".into(),
                details: Default::default(),
            });
        }
        Ok(
            wefton_contracts::platform_tree_records::LifecycleClaimResult {
                interface_revision: input.interface_revision.clone(),
                schema_version: input.schema_version,
                request_id: input.request_id.clone(),
                scope: input.scope.clone(),
                reason_code: input.reason_code.clone(),
                status: wefton_contracts::platform_tree_records::LifecycleClaimStatus::Busy,
                claim: None,
            },
        )
    }
    fn release_claim(
        &self,
        _: &wefton_feature_ports::lifecycle::LifecycleClaimReleaseRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::LifecycleClaimResult,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected lifecycle call")
    }
    fn liveness(
        &self,
        _: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeLivenessResult,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected lifecycle call")
    }
    fn close(
        &self,
        _: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeCloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected lifecycle call")
    }
}

fn request() -> wefton_contracts::platform_policy_records::LeaseRequest {
    let lease = fixture(0);
    wefton_contracts::platform_policy_records::LeaseRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "request".into(),
        scope: lease.scope.clone(),
        reason_code: "fixture".into(),
        operation: wefton_contracts::platform_policy_records::LeaseOperation::Acquire,
        lease,
        expected_fencing_revision: 0,
        expected_install_generation: None,
        work_identity_ref: None,
        tree_identity_ref: None,
        deadline: wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "operation-1".into(),
            phase: "lease".into(),
            remaining_ms: 100,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Verified,
        },
    }
}

fn assert_invalid(
    request: &wefton_contracts::platform_policy_records::LeaseRequest,
    now: std::time::SystemTime,
) {
    let provider = super::native_lease_store(std::sync::Arc::new(NoCalls), fixture(0).scope);
    let error =
        super::lease(&provider, &NoCalls, request, now).expect_err("deadline must be refused");
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::InvalidInput
    );
    assert!(error.message == "lease deadline is expired or out of range");
}

#[test]
fn l_expired_request_deadline() {
    let now = std::time::UNIX_EPOCH;
    let mut input = request();
    input.deadline.remaining_ms = 0;
    assert_invalid(&input, now);
    input.deadline.remaining_ms = 100;
    input.deadline.absolute_not_after_utc = now.checked_sub(std::time::Duration::from_millis(1));
    assert!(input.deadline.absolute_not_after_utc.is_some());
    assert_invalid(&input, now);
}

#[test]
fn l_max_remaining_duration_safe() {
    let mut input = request();
    input.deadline.remaining_ms = u64::MAX;
    let provider = super::native_lease_store(std::sync::Arc::new(NoCalls), fixture(0).scope);
    let error = super::lease(&provider, &NoCalls, &input, std::time::UNIX_EPOCH)
        .expect_err("maximum deadline must be refused");
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::InvalidInput
    );
    assert!(error.message == "lease deadline is expired or out of range");
}

#[test]
fn l_fence_zero() {
    assert!(!fence_matches(&fixture(9), 0));
}

#[test]
fn l_canonical_agy_group_key_is_permitted() {
    assert_eq!(
        super::group_key("google.agy", "host-abc").unwrap(),
        "google.agy--host-abc"
    );
    for alias in wefton_contracts::runtime_list::aliases::AGY_ALIASES {
        assert!(
            super::group_key(alias, "host-abc").is_err(),
            "alias {alias} is not a canonical lease group"
        );
    }
    assert!(super::group_key("google.agy", "").is_err());
}

#[test]
fn l_fence_above() {
    assert!(!fence_matches(&fixture(9), 10));
}

#[test]
fn l_remaining_below_max() {
    let provider = super::native_lease_store(std::sync::Arc::new(NoCalls), fixture(0).scope);
    let mut input = request();
    input.deadline.remaining_ms = u64::MAX - 1;
    let error = super::lease(&provider, &NoCalls, &input, std::time::UNIX_EPOCH)
        .expect_err("finite deadline reaches held operation");
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Unsupported
    );
    assert!(error.message == "native lease admission mapping held (G5, G6, G7)");
}

#[test]
fn l_finite_deadline_control() {
    let provider = super::native_lease_store(std::sync::Arc::new(NoCalls), fixture(0).scope);
    let error = super::lease(&provider, &NoCalls, &request(), std::time::UNIX_EPOCH)
        .expect_err("valid deadline reaches held operation");
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Unsupported
    );
    assert!(error.message == "native lease admission mapping held (G5, G6, G7)");
}

#[test]
fn l_earlier_deadline_wins() {
    let mut input = request();
    input.deadline.remaining_ms = 7;
    let provider = super::native_lease_store(std::sync::Arc::new(NoCalls), fixture(0).scope);
    let error = super::lease(&provider, &NoCalls, &input, std::time::UNIX_EPOCH)
        .expect_err("deadline error must propagate");
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::IoError
    );
    assert_eq!(error.message, "ERR_DEADLINE");
    assert!(error.details.is_empty());
}

use super::LeaseStore;
use std::sync::{Arc, Mutex};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
    StorePort, StoredRecord, VersionedPatch,
};

#[derive(Default)]
struct Memory {
    rows: Mutex<std::collections::BTreeMap<String, StoredRecord>>,
    io: std::sync::atomic::AtomicBool,
    barrier: Mutex<Option<Arc<std::sync::Barrier>>>,
}
fn io_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "ERR_IO".into(),
        details: Default::default(),
    }
}
impl Memory {
    fn check(&self) -> Result<(), WeftonError> {
        if self.io.load(std::sync::atomic::Ordering::SeqCst) {
            Err(io_error())
        } else {
            Ok(())
        }
    }
}
impl wefton_state_ports::store::StatePorts for Memory {
    fn store(&self) -> &dyn StorePort {
        self
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        panic!("unexpected audit")
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        panic!("unexpected filesystem")
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        panic!("unexpected credentials")
    }
    fn project_store(&self, _: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(self)
    }
}
impl StorePort for Memory {
    fn get(&self, _: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        self.check()?;
        Ok(self.rows.lock().unwrap().get(id).cloned())
    }
    fn list(
        &self,
        _: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        self.check()?;
        Ok(self
            .rows
            .lock()
            .unwrap()
            .values()
            .filter(|r| predicate(r))
            .cloned()
            .collect())
    }
    fn insert(
        &self,
        _: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let mut rows = self.rows.lock().unwrap();
        if rows.contains_key(&record.id) {
            return Err(super::failure(ErrorCode::Conflict));
        }
        let row = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        rows.insert(row.id.clone(), row.clone());
        Ok(DurableCommit { value: row })
    }
    fn update(
        &self,
        _: &str,
        id: &str,
        version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let barrier = self.barrier.lock().unwrap().take();
        if let Some(barrier) = barrier {
            barrier.wait();
            barrier.wait();
        }
        let mut rows = self.rows.lock().unwrap();
        let row = rows
            .get_mut(id)
            .ok_or_else(|| super::failure(ErrorCode::NotFound))?;
        if version.is_some_and(|expected| expected != row.version) {
            return Err(super::failure(ErrorCode::Conflict));
        }
        let mut updated = mutator(row)?.expect("replacement");
        updated.version += 1;
        *row = updated.clone();
        Ok(DurableCommit { value: updated })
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
        _: &[AuditedChange],
        _: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        panic!("unexpected audit commit")
    }
    fn acquire_file_lock(
        &self,
        _: &std::path::Path,
        _: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        panic!("unexpected lock")
    }
}
fn provider(memory: Arc<Memory>) -> super::NativeLeaseStore {
    super::native_lease_store(memory, fixture(0).scope)
}
#[test]
fn l_absent_read() {
    let m = Arc::new(Memory::default());
    assert_eq!(provider(m.clone()).read("lease-1").unwrap(), None);
    assert!(m.rows.lock().unwrap().is_empty());
}
#[test]
fn l_absent_list() {
    let m = Arc::new(Memory::default());
    assert!(provider(m.clone()).list("install-1").unwrap().is_empty());
    assert!(m.rows.lock().unwrap().is_empty());
}
#[test]
fn l_write_initial_fence() {
    let q = provider(Arc::new(Memory::default()));
    let mut expected = fixture(0);
    expected.fencing_revision = 1;
    assert_eq!(q.write(&fixture(0), 0).unwrap(), expected);
}
#[test]
fn l_real_writer_read_restart() {
    let m = Arc::new(Memory::default());
    let q = provider(m.clone());
    let grant = q.write(&fixture(0), 0).unwrap();
    drop(q);
    assert_eq!(provider(m).read("lease-1").unwrap(), Some(grant));
}
#[test]
fn l_real_writer_list() {
    let q = provider(Arc::new(Memory::default()));
    let first = q.write(&fixture(0), 0).unwrap();
    let mut second = fixture(0);
    second.lease_id = "lease-2".into();
    let second = q.write(&second, 1).unwrap();
    let mut third = fixture(0);
    third.lease_id = "lease-3".into();
    third.install_id = "install-other".into();
    q.write(&third, 0).unwrap();
    let rows = q.list("install-1").unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.contains(&first));
    assert!(rows.contains(&second));
}
#[test]
fn l_write_stale_fence() {
    let m = Arc::new(Memory::default());
    let q = provider(m.clone());
    let grant = q.write(&fixture(0), 0).unwrap();
    let snapshot = m.rows.lock().unwrap().clone();
    let mut changed = fixture(0);
    changed.expires_at_utc += std::time::Duration::from_secs(1);
    assert_eq!(
        q.write(&changed, 0).unwrap_err().code,
        ErrorCode::StaleEpoch
    );
    assert_eq!(q.read("lease-1").unwrap(), Some(grant));
    assert_eq!(*m.rows.lock().unwrap(), snapshot);
}
#[test]
fn l_remove_stale_fence() {
    let q = provider(Arc::new(Memory::default()));
    let grant = q.write(&fixture(0), 0).unwrap();
    assert_eq!(
        q.remove("lease-1", 0).unwrap_err().code,
        ErrorCode::StaleEpoch
    );
    assert_eq!(q.read("lease-1").unwrap(), Some(grant));
}
#[test]
fn l_remove_current() {
    let m = Arc::new(Memory::default());
    let q = provider(m.clone());
    let grant = q.write(&fixture(0), 0).unwrap();
    q.remove("lease-1", grant.fencing_revision).unwrap();
    drop(q);
    let r = provider(m.clone());
    assert_eq!(r.read("lease-1").unwrap(), None);
    assert!(r.list("install-1").unwrap().is_empty());
    assert_eq!(
        super::decode_group(
            m.rows
                .lock()
                .unwrap()
                .values()
                .next()
                .unwrap()
                .fields
                .clone()
        )
        .unwrap()
        .0,
        1
    );
}
#[test]
fn l_only_an_install_change_moves_the_generation() {
    let m = Arc::new(Memory::default());
    let q = provider(m.clone());
    let head = || {
        let rows = m.rows.lock().unwrap();
        let (high, generation, _) =
            super::decode_group(rows.values().next().unwrap().fields.clone()).unwrap();
        (high, generation)
    };
    // A run lease is shared use: the number moves, the generation does not.
    let mut run = fixture(0);
    run.purpose = LeasePurpose::RunUse;
    run.lease_id = "run-1".into();
    q.write(&run, 0).unwrap();
    assert_eq!(head(), (1, 0));
    // An exclusive hold touches the install: both move, and ending the hold
    // marks the install changed again.
    for (purpose, id, number) in [
        (LeasePurpose::Stage, "stage-1", 2),
        (LeasePurpose::Switch, "switch-1", 3),
        (LeasePurpose::Cleanup, "cleanup-1", 4),
    ] {
        let mut exclusive = fixture(0);
        exclusive.purpose = purpose;
        exclusive.lease_id = id.into();
        q.write(&exclusive, number - 1).unwrap();
        q.remove(id, number).unwrap();
    }
    assert_eq!(head(), (4, 6));
    // Ending shared run use changes neither.
    q.remove("run-1", 1).unwrap();
    assert_eq!(head(), (4, 6));
}

#[test]
fn l_no_aba_after_remove_restart() {
    let m = Arc::new(Memory::default());
    let q = provider(m.clone());
    q.write(&fixture(0), 0).unwrap();
    q.remove("lease-1", 1).unwrap();
    drop(q);
    let r = provider(m);
    let grant = r.write(&fixture(0), 1).unwrap();
    assert_eq!(grant.fencing_revision, 2);
    assert_eq!(
        r.remove("lease-1", 1).unwrap_err().code,
        ErrorCode::StaleEpoch
    );
    assert_eq!(r.read("lease-1").unwrap(), Some(grant));
}
#[test]
fn l_fencing_overflow_error() {
    let m = Arc::new(Memory::default());
    let q = provider(m.clone());
    q.write(&fixture(0), 0).unwrap();
    {
        let mut rows = m.rows.lock().unwrap();
        rows.values_mut()
            .next()
            .unwrap()
            .fields
            .insert("high_water_fence".into(), super::num(u64::MAX));
    }
    let before = m.rows.lock().unwrap().clone();
    assert_eq!(
        q.write(&fixture(0), u64::MAX).unwrap_err().code,
        ErrorCode::InvalidInput
    );
    assert_eq!(*m.rows.lock().unwrap(), before);
}
#[test]
fn l_io_error_not_missing() {
    let m = Arc::new(Memory::default());
    let q = provider(m.clone());
    q.write(&fixture(0), 0).unwrap();
    let before = m.rows.lock().unwrap().clone();
    m.io.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(q.read("lease-1").unwrap_err(), io_error());
    assert_eq!(q.list("install-1").unwrap_err(), io_error());
    assert_eq!(*m.rows.lock().unwrap(), before);
}

#[test]
fn l_write_cas_conflict() {
    let m = Arc::new(Memory::default());
    provider(m.clone()).write(&fixture(0), 0).unwrap();
    let barrier = Arc::new(std::sync::Barrier::new(2));
    *m.barrier.lock().unwrap() = Some(barrier.clone());
    let other = m.clone();
    let task = std::thread::spawn(move || provider(other).write(&fixture(0), 1));
    barrier.wait();
    let mut renewal = fixture(0);
    renewal.expires_at_utc += std::time::Duration::from_secs(120);
    provider(m.clone()).write(&renewal, 1).unwrap();
    renewal.fencing_revision = 2;
    barrier.wait();
    assert_eq!(
        task.join().unwrap().unwrap_err().code,
        ErrorCode::StaleEpoch
    );
    assert_eq!(provider(m).read("lease-1").unwrap(), Some(renewal));
}
#[test]
fn l_remove_cas_conflict() {
    let m = Arc::new(Memory::default());
    provider(m.clone()).write(&fixture(0), 0).unwrap();
    let barrier = Arc::new(std::sync::Barrier::new(2));
    *m.barrier.lock().unwrap() = Some(barrier.clone());
    let other = m.clone();
    let task = std::thread::spawn(move || provider(other).remove("lease-1", 1));
    barrier.wait();
    let grant = provider(m.clone()).write(&fixture(0), 1).unwrap();
    barrier.wait();
    assert_eq!(
        task.join().unwrap().unwrap_err().code,
        ErrorCode::StaleEpoch
    );
    assert_eq!(provider(m).read("lease-1").unwrap(), Some(grant));
}

#[test]
fn codec_golden_and_refusals() {
    let mut l = fixture(0);
    l.interface_revision = "S15-IF-2".into();
    l.request_id = "fixture-request".into();
    l.scope = PlatformScope {
        os: "linux".into(),
        user_identity: "fixture-user".into(),
        data_dir_identity: "/fixture/root".into(),
        project_id: None,
    };
    l.reason_code = "native".into();
    l.fencing_revision = 1;
    l.expires_at_utc = std::time::UNIX_EPOCH + std::time::Duration::from_millis(1_700_000_060_000);
    let fields = super::encode_group(1, 0, &[l.clone()]).unwrap();
    let scope = super::map(vec![
        ("os", super::text("linux")),
        ("user_identity", super::text("fixture-user")),
        ("data_dir_identity", super::text("/fixture/root")),
        ("project_id", super::JsonValue::Null),
    ]);
    let body = super::map(vec![
        ("interface_revision", super::text("S15-IF-2")),
        ("schema_version", super::num(1)),
        ("request_id", super::text("fixture-request")),
        ("scope", super::JsonValue::Object(scope)),
        ("reason_code", super::text("native")),
        ("lease_id", super::text("lease-1")),
        ("runtime_id", super::text("openai.codex")),
        ("install_id", super::text("install-1")),
        ("version_identity_ref", super::text("verify-1")),
        ("purpose", super::text("stage")),
        ("owner_identity", super::text("owner-a")),
        ("owner_epoch", super::num(7)),
        ("fencing_revision", super::num(1)),
        ("expires_at_utc", super::num(1_700_000_060_000)),
        ("operation_id", super::text("operation-1")),
    ]);
    let expected = super::map(vec![
        ("record_version", super::num(1)),
        ("high_water_fence", super::num(1)),
        (
            "leases",
            super::JsonValue::Array(vec![super::JsonValue::Object(body)]),
        ),
    ]);
    assert_eq!(fields, expected);
    assert_eq!(
        super::decode_group(fields.clone()).unwrap(),
        (1, 0, vec![l])
    );
    let mut unknown = fields.clone();
    unknown.insert("extra".into(), super::JsonValue::Null);
    assert_eq!(
        super::decode_group(unknown).unwrap_err().code,
        ErrorCode::IntegrityFailure
    );
    let mut unknown = fields;
    unknown.insert("record_version".into(), super::num(2));
    assert_eq!(
        super::decode_group(unknown).unwrap_err().code,
        ErrorCode::IntegrityFailure
    );
}

#[test]
fn codec_record_without_a_generation_reads_as_generation_zero() {
    let mut l = fixture(0);
    l.purpose = LeasePurpose::RunUse;
    l.fencing_revision = 3;
    // A record written before the generation existed: no install_generation.
    let mut old = super::encode_group(3, 0, &[l.clone()]).unwrap();
    old.remove("install_generation");
    assert_eq!(super::decode_group(old).unwrap(), (3, 0, vec![l.clone()]));
    let mut wrong = super::encode_group(3, 0, &[l]).unwrap();
    wrong.insert("install_generation".into(), super::JsonValue::Null);
    assert_eq!(
        super::decode_group(wrong).unwrap_err().code,
        ErrorCode::IntegrityFailure
    );
}

#[test]
fn l_linux_run_use_unprovable_does_not_access_ports() {
    let mut input = request();
    input.scope.os = "linux".into();
    input.lease.scope = input.scope.clone();
    input.lease.purpose = LeasePurpose::RunUse;
    input.work_identity_ref = Some("work".into());
    input.tree_identity_ref = Some("tree".into());
    let provider = super::native_lease_store(std::sync::Arc::new(NoCalls), input.scope.clone());
    let result = super::lease(&provider, &NoCalls, &input, std::time::UNIX_EPOCH).unwrap();
    assert_eq!(
        result.status,
        wefton_contracts::platform_policy_records::LeaseStatus::Unconfirmed
    );
    assert_eq!(result.lease, None);
}

#[test]
fn l_linux_run_use_missing_refs_is_invalid() {
    let mut input = request();
    input.scope.os = "linux".into();
    input.lease.scope = input.scope.clone();
    input.lease.purpose = LeasePurpose::RunUse;
    let provider = super::native_lease_store(std::sync::Arc::new(NoCalls), input.scope.clone());
    let error = super::lease(&provider, &NoCalls, &input, std::time::UNIX_EPOCH).unwrap_err();
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::InvalidInput
    );
    assert_eq!(error.message, "launch lease handoff is invalid");
    assert!(error.details.is_empty());
}

fn edge_id_case(operation: &str, id: &str) -> bool {
    let q = provider(Arc::new(Memory::default()));
    q.write(&fixture(0), 0).unwrap();
    if !id.is_empty() && operation == "read" {
        assert_eq!(q.read(id).unwrap(), None);
        return true;
    }
    if !id.is_empty() && operation == "list" {
        assert_eq!(q.list(id).unwrap(), Vec::new());
        return true;
    }
    let error = match operation {
        "read" => q.read(id).unwrap_err(),
        "list" => q.list(id).unwrap_err(),
        "remove" => q.remove(id, 1).unwrap_err(),
        _ => panic!("unknown operation"),
    };
    let expected = if id.is_empty() {
        ErrorCode::InvalidInput
    } else {
        ErrorCode::Unsupported
    };
    assert_eq!(error.code, expected);
    assert!(error.message == "invalid native lease record");
    assert!(error.details.is_empty());
    true
}

#[test]
fn edge_read_empty() {
    assert!(edge_id_case("read", ""));
}
#[test]
fn edge_read_space() {
    assert!(edge_id_case("read", " "));
}
#[test]
fn edge_read_unicode() {
    assert!(edge_id_case("read", "租"));
}
#[test]
fn edge_read_unknown() {
    assert!(edge_id_case("read", "unknown"));
}
#[test]
fn edge_list_empty() {
    assert!(edge_id_case("list", ""));
}
#[test]
fn edge_list_space() {
    assert!(edge_id_case("list", " "));
}
#[test]
fn edge_list_unicode() {
    assert!(edge_id_case("list", "租"));
}
#[test]
fn edge_list_unknown() {
    assert!(edge_id_case("list", "unknown"));
}
#[test]
fn edge_remove_empty() {
    assert!(edge_id_case("remove", ""));
}
#[test]
fn edge_remove_space() {
    assert!(edge_id_case("remove", " "));
}
#[test]
fn edge_remove_unicode() {
    assert!(edge_id_case("remove", "租"));
}
#[test]
fn edge_remove_unknown() {
    assert!(edge_id_case("remove", "unknown"));
}

fn edge_duplicate_lease() -> bool {
    let q = provider(Arc::new(Memory::default()));
    let first = q.write(&fixture(0), 0).unwrap();
    let second = q.write(&fixture(0), first.fencing_revision).unwrap();
    assert_eq!(second.fencing_revision, 2);
    assert_eq!(q.read("lease-1").unwrap(), Some(second));
    true
}
#[test]
fn edge_write_duplicate() {
    assert!(edge_duplicate_lease());
}

fn edge_fence_case(operation: &str, expected: u64, succeeds: bool) -> bool {
    let q = provider(Arc::new(Memory::default()));
    q.write(&fixture(0), 0).unwrap();
    let result = if operation == "write" {
        q.write(&fixture(0), expected).map(|_| ())
    } else {
        q.remove("lease-1", expected)
    };
    if succeeds {
        result.unwrap();
        let persisted = q.read("lease-1").unwrap();
        if operation == "write" {
            let mut expected_grant = fixture(0);
            expected_grant.fencing_revision = 2;
            assert_eq!(persisted, Some(expected_grant));
        } else {
            assert_eq!(persisted, None);
        }
    } else {
        let error = result.unwrap_err();
        assert_eq!(error.code, ErrorCode::StaleEpoch);
        assert!(error.message == "invalid native lease record");
        assert!(error.details.is_empty());
    }
    true
}
#[test]
fn edge_write_fence_zero() {
    assert!(edge_fence_case("write", 0, false));
}
#[test]
fn edge_write_fence_below() {
    assert!(edge_fence_case("write", 0, false));
}
#[test]
fn edge_write_fence_at() {
    assert!(edge_fence_case("write", 1, true));
}
#[test]
fn edge_write_fence_above() {
    assert!(edge_fence_case("write", 2, false));
}
#[test]
fn edge_remove_fence_zero() {
    assert!(edge_fence_case("remove", 0, false));
}
#[test]
fn edge_remove_fence_below() {
    assert!(edge_fence_case("remove", 0, false));
}
#[test]
fn edge_remove_fence_at() {
    assert!(edge_fence_case("remove", 1, true));
}
#[test]
fn edge_remove_fence_above() {
    assert!(edge_fence_case("remove", 2, false));
}
#[test]
fn edge_high_water_zero() {
    let q = provider(Arc::new(Memory::default()));
    let grant = q.write(&fixture(0), 0).unwrap();
    assert_eq!(grant.fencing_revision, 1);
}

#[test]
fn edge_high_water_below_max() {
    let m = Arc::new(Memory::default());
    let q = provider(m.clone());
    q.write(&fixture(0), 0).unwrap();
    m.rows
        .lock()
        .unwrap()
        .values_mut()
        .next()
        .unwrap()
        .fields
        .insert("high_water_fence".into(), super::num(u64::MAX - 1));
    let grant = q.write(&fixture(0), u64::MAX - 1).unwrap();
    assert_eq!(grant.fencing_revision, u64::MAX);
    assert_eq!(q.read("lease-1").unwrap(), Some(grant));
}
#[test]
fn edge_high_water_one() {
    let q = provider(Arc::new(Memory::default()));
    q.write(&fixture(0), 0).unwrap();
    assert_eq!(q.write(&fixture(0), 1).unwrap().fencing_revision, 2);
}

#[test]
fn edge_cas_write_success() {
    let q = provider(Arc::new(Memory::default()));
    q.write(&fixture(0), 0).unwrap();
    assert_eq!(q.write(&fixture(0), 1).unwrap().fencing_revision, 2);
}

#[test]
fn edge_cas_remove_success() {
    let q = provider(Arc::new(Memory::default()));
    q.write(&fixture(0), 0).unwrap();
    q.remove("lease-1", 1).unwrap();
    assert_eq!(q.read("lease-1").unwrap(), None);
}

#[test]
fn edge_history_empty() {
    let q = provider(Arc::new(Memory::default()));
    q.write(&fixture(0), 0).unwrap();
    q.remove("lease-1", 1).unwrap();
    assert_eq!(q.write(&fixture(0), 1).unwrap().fencing_revision, 2);
}
#[test]
fn edge_history_duplicate() {
    let m = Arc::new(Memory::default());
    let q = provider(m.clone());
    let grant = q.write(&fixture(0), 0).unwrap();
    m.rows.lock().unwrap().values_mut().next().unwrap().fields =
        super::encode_group(1, 0, &[grant.clone(), grant]).unwrap();
    let next = q.write(&fixture(0), 1).unwrap();
    assert_eq!(q.list("install-1").unwrap(), vec![next]);
}
#[test]
fn edge_backing_available() {
    let q = provider(Arc::new(Memory::default()));
    let grant = q.write(&fixture(0), 0).unwrap();
    assert_eq!(q.read("lease-1").unwrap(), Some(grant.clone()));
    assert_eq!(q.list("install-1").unwrap(), vec![grant]);
}

fn release_evidence(
    lease: &InstallationLease,
) -> (
    wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    wefton_contracts::platform_tree_records::TreeCloseResult,
) {
    use wefton_contracts::platform_tree_records::{
        AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseResult,
        TreeCloseStatus,
    };
    let tree = ProcessTreeIdentity {
        interface_revision: lease.interface_revision.clone(),
        schema_version: lease.schema_version,
        request_id: lease.request_id.clone(),
        scope: lease.scope.clone(),
        reason_code: lease.reason_code.clone(),
        tree_id: "tree-a".into(),
        work_identity_ref: "work-a".into(),
        owner_epoch: lease.owner_epoch,
        boot_identity: "boot".into(),
        root_pid: 42,
        root_start_identity: "start".into(),
        supervision_ref: "job".into(),
        supervision_mechanism: SupervisionMechanism::Job,
        assignment_status: AssignmentStatus::Verified,
        mechanism_evidence_ref: "evidence".into(),
        lifecycle_claim_ref: "claim".into(),
        backend_invocation_id: "invoke".into(),
        launch_version_ref: lease.version_identity_ref.clone(),
        created_at: std::time::UNIX_EPOCH,
        last_verified_at: std::time::UNIX_EPOCH,
    };
    let close = TreeCloseResult {
        interface_revision: lease.interface_revision.clone(),
        schema_version: lease.schema_version,
        request_id: lease.request_id.clone(),
        scope: lease.scope.clone(),
        reason_code: lease.reason_code.clone(),
        status: TreeCloseStatus::VerifiedDead,
        tree_id: tree.tree_id.clone(),
        verified_scopes: vec!["tree".into()],
        unconfirmed_scopes: vec![],
        exit_code: Some(0),
        signal: None,
        pending_operation_id: None,
    };
    (tree, close)
}

#[test]
fn run_use_release_is_fenced_idempotent_and_preserves_other_leases() {
    let memory = Arc::new(Memory::default());
    let store = provider(memory.clone());
    let mut input = fixture(0);
    input.purpose = LeasePurpose::RunUse;
    let granted = store.write(&input, 0).unwrap();
    let mut other_input = input.clone();
    other_input.lease_id = "lease-2".into();
    let other = store.write(&other_input, granted.fencing_revision).unwrap();
    let (tree, close) = release_evidence(&granted);
    let release = super::super::native_version::lease_release::release;
    let mut stale = granted.clone();
    stale.fencing_revision -= 1;
    let before = memory.rows.lock().unwrap().clone();
    assert_eq!(
        release(memory.as_ref(), &stale, &tree, &close)
            .unwrap_err()
            .code,
        ErrorCode::StaleEpoch
    );
    assert_eq!(*memory.rows.lock().unwrap(), before);
    let mut wrong_epoch = granted.clone();
    wrong_epoch.owner_epoch += 1;
    let (wrong_tree, wrong_close) = release_evidence(&wrong_epoch);
    assert_eq!(
        release(memory.as_ref(), &wrong_epoch, &wrong_tree, &wrong_close)
            .unwrap_err()
            .code,
        ErrorCode::StaleEpoch
    );
    assert_eq!(*memory.rows.lock().unwrap(), before);
    let mut unconfirmed = close.clone();
    unconfirmed.status =
        wefton_contracts::platform_tree_records::TreeCloseStatus::CleanupUnconfirmed;
    assert_eq!(
        release(memory.as_ref(), &granted, &tree, &unconfirmed)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(*memory.rows.lock().unwrap(), before);
    assert_eq!(release(memory.as_ref(), &granted, &tree, &close), Ok(true));
    assert_eq!(store.read(&granted.lease_id).unwrap(), None);
    assert_eq!(store.read(&other.lease_id).unwrap(), Some(other));
    assert_eq!(release(memory.as_ref(), &granted, &tree, &close), Ok(false));
    let mut unknown = granted.clone();
    unknown.lease_id = "unknown".into();
    assert_eq!(release(memory.as_ref(), &unknown, &tree, &close), Ok(false));
}

#[test]
fn run_use_service_wrapper_requires_verified_scopes_and_releases() {
    use crate::native_version::u_c4_n01_native_version::{
        ClockSpy, HttpSpy, LifecycleSpy, StateSpy,
    };
    use crate::native_version::{native_update_service, native_version_store};
    use wefton_contracts::platform_tree_records::TreeCloseStatus;

    let memory = Arc::new(Memory::default());
    let store = Arc::new(provider(memory.clone()));
    let mut input = fixture(0);
    input.purpose = LeasePurpose::RunUse;
    let grant = store.write(&input, 0).unwrap();
    let versions = native_version_store(Arc::new(StateSpy), input.scope.clone());
    let service = native_update_service(
        versions,
        store.clone(),
        Arc::new(LifecycleSpy),
        memory.clone(),
        Arc::new(HttpSpy),
        vec![],
        Arc::new(ClockSpy),
    );
    let (tree, mut close) = release_evidence(&grant);
    close.verified_scopes.clear();
    let snapshot = memory.rows.lock().unwrap().clone();
    let error = service
        .release_run_use_after_tree_close(&grant, &tree, &close)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(*memory.rows.lock().unwrap(), snapshot);
    assert_eq!(store.read(&grant.lease_id).unwrap(), Some(grant.clone()));
    close.verified_scopes.push("tree".into());
    assert_eq!(
        service.release_run_use_after_tree_close(&grant, &tree, &close),
        Ok(true)
    );
    assert_eq!(store.read(&grant.lease_id).unwrap(), None);

    let grant = store.write(&input, grant.fencing_revision).unwrap();
    close.status = TreeCloseStatus::AlreadyGone;
    close.verified_scopes.clear();
    assert_eq!(
        service.release_run_use_after_tree_close(&grant, &tree, &close),
        Ok(true)
    );
}

#[test]
fn run_use_release_callback_releases_the_durable_lease_of_its_own_scope() {
    use crate::native_version::run_use_lease_release;
    use crate::native_version::u_c4_n01_native_version::{ClockSpy, HttpSpy, LifecycleSpy};
    use wefton_contracts::platform_tree_records::TreeCloseStatus;

    let memory = Arc::new(Memory::default());
    let store = Arc::new(provider(memory.clone()));
    let mut input = fixture(0);
    input.purpose = LeasePurpose::RunUse;
    let grant = store.write(&input, 0).unwrap();
    let release = run_use_lease_release(
        memory.clone(),
        Arc::new(LifecycleSpy),
        Arc::new(HttpSpy),
        Arc::new(ClockSpy),
    );
    let (tree, mut close) = release_evidence(&grant);
    let confirmed = close.status;
    close.status = TreeCloseStatus::CleanupUnconfirmed;
    assert_eq!(
        (*release)(&grant, &tree, &close).unwrap_err().code,
        ErrorCode::InvalidInput
    );
    assert_eq!(store.read(&grant.lease_id).unwrap(), Some(grant.clone()));
    close.status = confirmed;
    assert_eq!((*release)(&grant, &tree, &close), Ok(true));
    assert_eq!(store.read(&grant.lease_id).unwrap(), None);
    assert_eq!((*release)(&grant, &tree, &close), Ok(false));
}

mod release_project;

struct ProjectState(Arc<Memory>);
impl wefton_state_ports::store::StatePorts for ProjectState {
    fn store(&self) -> &dyn StorePort {
        panic!("global store accessed")
    }
    fn project_store(&self, id: &str) -> Result<&dyn StorePort, WeftonError> {
        assert_eq!(id, "s15-project");
        Ok(self.0.as_ref())
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        panic!("audit accessed")
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        panic!("filesystem accessed")
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        panic!("credentials accessed")
    }
}
struct LaunchCommit {
    work: wefton_contracts::platform_tree_records::WorkIdentity,
    calls: Vec<(
        String,
        Option<u64>,
        std::collections::BTreeMap<String, super::JsonValue>,
    )>,
    error: Option<WeftonError>,
    reclaimed: Vec<String>,
}
impl wefton_feature_ports::updates::NativeLaunchCommit for LaunchCommit {
    fn commit_run_use_reclaiming(
        &mut self,
        group: &str,
        version: Option<u64>,
        fields: &std::collections::BTreeMap<String, super::JsonValue>,
        reclaimed: &[InstallationLease],
    ) -> Result<(), WeftonError> {
        self.reclaimed
            .extend(reclaimed.iter().map(|lease| lease.lease_id.clone()));
        self.commit_run_use(group, version, fields)
    }
    fn identity(&self) -> &wefton_contracts::platform_tree_records::WorkIdentity {
        &self.work
    }
    fn commit_run_use(
        &mut self,
        group: &str,
        version: Option<u64>,
        fields: &std::collections::BTreeMap<String, super::JsonValue>,
    ) -> Result<(), WeftonError> {
        self.calls.push((group.into(), version, fields.clone()));
        match &self.error {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }
}
fn launch_fixture() -> (
    wefton_contracts::platform_policy_records::LeaseRequest,
    LaunchCommit,
) {
    let mut input = request();
    input.scope.os = "linux".into();
    input.lease.scope = input.scope.clone();
    input.lease.purpose = LeasePurpose::RunUse;
    input.lease.fencing_revision = 1;
    input.work_identity_ref = Some("work-1".into());
    input.tree_identity_ref = Some("tree-1".into());
    let work = wefton_contracts::platform_tree_records::WorkIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "work".into(),
        scope: input.scope.clone(),
        reason_code: "launch".into(),
        project_id: "s15-project".into(),
        agent_id: "agent".into(),
        run_id: "run".into(),
        session_id: "session".into(),
        turn_id: None,
        attempt_id: "attempt".into(),
        request_message_ids: vec![],
        task_ids: vec![],
        runtime_id: input.lease.runtime_id.clone(),
        mode: "native".into(),
        context_identity_ref: "context".into(),
        owner_epoch: input.lease.owner_epoch,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    };
    (
        input,
        LaunchCommit {
            work,
            calls: vec![],
            error: None,
            reclaimed: vec![],
        },
    )
}
fn launch(
    state: Arc<Memory>,
    input: &wefton_contracts::platform_policy_records::LeaseRequest,
    commit: &mut LaunchCommit,
) -> Result<wefton_contracts::platform_policy_records::LeaseResult, WeftonError> {
    super::grant_for_launch(
        Arc::new(ProjectState(state)),
        input,
        commit,
        std::time::UNIX_EPOCH,
        None,
    )
}

fn windows_shared(
    previous_expires: std::time::SystemTime,
) -> (
    Arc<Memory>,
    wefton_contracts::platform_policy_records::LeaseRequest,
    LaunchCommit,
    InstallationLease,
) {
    let memory = Arc::new(Memory::default());
    let (mut input, mut commit) = launch_fixture();
    input.scope.os = "windows".into();
    input.lease.scope = input.scope.clone();
    input.lease.install_id = format!("host-{}", "b".repeat(64));
    input.expected_fencing_revision = 1;
    input.expected_install_generation = Some(0);
    input.lease.fencing_revision = 2;
    input.lease.lease_id = "new-lease".into();
    commit.work.scope = input.scope.clone();
    commit.work.mode = "foreground".into();
    let mut previous = input.lease.clone();
    previous.lease_id = "previous-lease".into();
    previous.fencing_revision = 1;
    previous.expires_at_utc = previous_expires;
    memory
        .insert(
            "native-leases",
            &InsertRecord {
                id: format!("openai.codex--{}", input.lease.install_id),
                fields: super::encode_group(1, 0, std::slice::from_ref(&previous)).unwrap(),
            },
        )
        .unwrap();
    (memory, input, commit, previous)
}

fn launch_with(
    state: Arc<Memory>,
    input: &wefton_contracts::platform_policy_records::LeaseRequest,
    commit: &mut LaunchCommit,
    holder: Option<super::InstallHolder>,
) -> Result<wefton_contracts::platform_policy_records::LeaseResult, WeftonError> {
    super::grant_for_launch(
        Arc::new(ProjectState(state)),
        input,
        commit,
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(30),
        holder.as_ref(),
    )
}

fn reason(error: &WeftonError) -> Option<&str> {
    match error.details.get("reason") {
        Some(super::JsonValue::String(text)) => Some(text),
        _ => None,
    }
}

#[test]
fn expired_windows_run_lease_is_reclaimed_only_without_a_live_holder() {
    use wefton_contracts::platform_policy_records::LeaseStatus;
    let expired = std::time::UNIX_EPOCH + std::time::Duration::from_secs(10);
    let held: super::InstallHolder = Arc::new(|| Ok(Some(4242)));
    let (memory, input, mut commit, _) = windows_shared(expired);
    let error = launch_with(memory, &input, &mut commit, Some(held)).unwrap_err();
    assert_eq!(reason(&error), Some("run_lease_held"));
    assert!(error.message.contains("4242") && error.message.contains("previous-lease"));
    assert_eq!(
        error.details.get("pid"),
        Some(&super::JsonValue::String("4242".into()))
    );
    assert!(commit.calls.is_empty());
    let unknown: super::InstallHolder = Arc::new(|| {
        Err(WeftonError {
            code: ErrorCode::Conflict,
            message: "process walk failed".into(),
            details: Default::default(),
        })
    });
    for holder in [Some(unknown), None] {
        let (memory, input, mut commit, _) = windows_shared(expired);
        let error = launch_with(memory, &input, &mut commit, holder).unwrap_err();
        assert_eq!(reason(&error), Some("run_lease_holder_unknown"));
        assert!(commit.calls.is_empty() && commit.reclaimed.is_empty());
    }
    let gone: super::InstallHolder = Arc::new(|| Ok(None));
    let (memory, input, mut commit, _) = windows_shared(expired);
    let granted = launch_with(memory, &input, &mut commit, Some(gone.clone())).unwrap();
    assert_eq!(granted.status, LeaseStatus::Granted);
    assert_eq!(commit.reclaimed, vec!["previous-lease".to_string()]);
    assert_eq!(
        super::decode_group(commit.calls[0].2.clone()).unwrap(),
        (2, 0, vec![input.lease.clone()])
    );
    let live = std::time::UNIX_EPOCH + std::time::Duration::from_secs(60);
    let (memory, input, mut commit, previous) = windows_shared(live);
    let granted = launch_with(memory, &input, &mut commit, Some(held_never())).unwrap();
    assert_eq!(granted.status, LeaseStatus::Granted);
    assert!(commit.reclaimed.is_empty());
    assert_eq!(
        super::decode_group(commit.calls[0].2.clone()).unwrap(),
        (2, 0, vec![previous, input.lease.clone()])
    );
}

#[test]
fn expired_linux_run_lease_is_books_and_never_fails_the_grant() {
    use wefton_contracts::platform_policy_records::LeaseStatus;
    let memory = Arc::new(Memory::default());
    let (mut input, mut commit) = launch_fixture();
    input.lease.install_id = format!("host-{}", "b".repeat(64));
    input.expected_fencing_revision = 1;
    input.expected_install_generation = Some(0);
    input.lease.fencing_revision = 2;
    input.lease.lease_id = "new-lease".into();
    let mut previous = input.lease.clone();
    previous.lease_id = "previous-lease".into();
    previous.fencing_revision = 1;
    previous.expires_at_utc = std::time::UNIX_EPOCH;
    memory
        .insert(
            "native-leases",
            &InsertRecord {
                id: format!("openai.codex--{}", input.lease.install_id),
                fields: super::encode_group(1, 0, std::slice::from_ref(&previous)).unwrap(),
            },
        )
        .unwrap();
    // Expired at the grant's now: an old row of a dead turn.
    let granted = launch(memory, &input, &mut commit).unwrap();
    assert_eq!(granted.status, LeaseStatus::Granted);
    // The old row stays: rows are only books, the round reclaims them.
    assert!(commit.reclaimed.is_empty());
    assert_eq!(
        super::decode_group(commit.calls[0].2.clone()).unwrap(),
        (2, 0, vec![previous, input.lease.clone()])
    );
}

#[test]
fn a_failed_fence_keeps_the_lease_it_would_have_reclaimed() {
    let expired = std::time::UNIX_EPOCH + std::time::Duration::from_secs(10);
    let gone: super::InstallHolder = Arc::new(|| Ok(None));
    let (memory, input, mut commit, previous) = windows_shared(expired);
    commit.error = Some(WeftonError {
        code: ErrorCode::StaleEpoch,
        message: "claim moved".into(),
        details: Default::default(),
    });
    launch_with(memory.clone(), &input, &mut commit, Some(gone)).unwrap_err();
    let row = memory
        .rows
        .lock()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .fields
        .clone();
    assert!(!row.contains_key("install_generation"));
    assert_eq!(super::decode_group(row).unwrap(), (2, 0, vec![previous]));
}

fn held_never() -> super::InstallHolder {
    Arc::new(|| panic!("an unexpired lease needs no holder check"))
}
#[test]
fn launch_grant_prepares_exact_project_after_image() {
    let m = Arc::new(Memory::default());
    let (input, mut commit) = launch_fixture();
    let result = launch(m.clone(), &input, &mut commit).unwrap();
    assert_eq!(
        result.status,
        wefton_contracts::platform_policy_records::LeaseStatus::Granted
    );
    assert_eq!(result.scope, input.scope);
    assert_eq!(result.lease, Some(input.lease.clone()));
    assert_eq!(
        commit.calls,
        vec![(
            "openai.codex--install-1".into(),
            Some(1),
            super::encode_group(1, 0, std::slice::from_ref(&input.lease)).unwrap()
        )]
    );
    // The grant wrote the lease in its own transaction before the commit.
    let rows = m.rows.lock().unwrap();
    assert_eq!(rows.len(), 1);
    let stored = rows.get("openai.codex--install-1").unwrap();
    assert_eq!(stored.fields, commit.calls[0].2);
    let decoded = super::decode_group(commit.calls[0].2.clone()).unwrap();
    assert_eq!(decoded, (1, 0, vec![input.lease]));
}
#[test]
fn launch_grant_accepts_windows_prepared_muse_without_a_tree() {
    let m = Arc::new(Memory::default());
    let (mut input, mut commit) = launch_fixture();
    input.scope.os = "windows".into();
    input.lease.scope = input.scope.clone();
    input.lease.runtime_id = "meta.muse".into();
    input.tree_identity_ref = None;
    commit.work.scope = input.scope.clone();
    commit.work.runtime_id = "meta.muse".into();
    commit.work.mode = "one-shot".into();
    let result = launch(m.clone(), &input, &mut commit).unwrap();
    assert_eq!(
        result.status,
        wefton_contracts::platform_policy_records::LeaseStatus::Granted
    );
    assert_eq!(result.lease, Some(input.lease.clone()));
    assert_eq!(commit.calls.len(), 1);
    assert_eq!(commit.calls[0].0, "meta.muse--install-1");
    let mut with_tree = input.clone();
    with_tree.tree_identity_ref = Some("tree-1".into());
    let (mut input2, mut commit2) = launch_fixture();
    input2.scope.os = "windows".into();
    input2.lease.scope = input2.scope.clone();
    input2.lease.runtime_id = "meta.muse".into();
    commit2.work.scope = input2.scope.clone();
    commit2.work.runtime_id = "meta.muse".into();
    commit2.work.mode = "one-shot".into();
    assert!(launch(m, &with_tree, &mut commit2).is_err());
}

#[test]
fn launch_conflict_and_generation_do_not_call_commit() {
    use wefton_contracts::platform_policy_records::LeaseStatus;
    let m = Arc::new(Memory::default());
    let (mut input, mut commit) = launch_fixture();
    let mut other = input.lease.clone();
    other.purpose = LeasePurpose::Switch;
    other.lease_id = "other".into();
    let key = "openai.codex--install-1";
    m.insert(
        "native-leases",
        &InsertRecord {
            id: key.into(),
            fields: super::encode_group(1, 0, &[other.clone()]).unwrap(),
        },
    )
    .unwrap();
    let busy = launch(m.clone(), &input, &mut commit).unwrap();
    assert_eq!(busy.status, LeaseStatus::Busy);
    assert_eq!(busy.owner_ref, Some(other.owner_identity.clone()));
    assert_eq!(busy.operation_ref, Some(other.operation_id.clone()));
    assert!(commit.calls.is_empty());
    // The switch ended; a neighbour's run lease moved the lease number but
    // not the generation, so this grant takes the next number and succeeds.
    m.rows.lock().unwrap().get_mut(key).unwrap().fields = super::encode_group(1, 0, &[]).unwrap();
    let granted = launch(m.clone(), &input, &mut commit).unwrap();
    assert_eq!(granted.status, LeaseStatus::Granted);
    assert_eq!(granted.lease.as_ref().unwrap().fencing_revision, 2);
    assert_eq!(commit.calls[0].1, Some(2));
    // The install itself changed between plan and grant: refused, and the
    // commit never ran.
    commit.calls.clear();
    input.lease.lease_id = "lease-stale".into();
    input.expected_install_generation = Some(7);
    assert_eq!(
        launch(m.clone(), &input, &mut commit).unwrap().status,
        LeaseStatus::Stale
    );
    assert!(commit.calls.is_empty());
    // The install was removed between plan and grant: refused as well.
    m.rows.lock().unwrap().remove(key);
    input.expected_install_generation = Some(0);
    assert_eq!(
        launch(m.clone(), &input, &mut commit).unwrap().status,
        LeaseStatus::Stale
    );
    assert!(commit.calls.is_empty());
}

#[test]
fn launch_shared_run_use_keeps_unconfirmed_owners_blocked() {
    use wefton_contracts::platform_policy_records::LeaseStatus;
    let memory = Arc::new(Memory::default());
    let (mut input, mut commit) = launch_fixture();
    input.lease.install_id = format!("host-{}", "a".repeat(64));
    input.expected_fencing_revision = 1;
    input.expected_install_generation = Some(0);
    input.lease.fencing_revision = 2;
    input.lease.lease_id = "new-lease".into();
    let mut previous = input.lease.clone();
    previous.lease_id = "previous-lease".into();
    previous.fencing_revision = 1;
    previous.expires_at_utc = std::time::UNIX_EPOCH + std::time::Duration::from_secs(60);
    let key = format!("openai.codex--{}", input.lease.install_id);
    memory
        .insert(
            "native-leases",
            &InsertRecord {
                id: key.clone(),
                fields: super::encode_group(1, 0, &[previous.clone()]).unwrap(),
            },
        )
        .unwrap();

    for invalid in [
        {
            let mut lease = previous.clone();
            lease.version_identity_ref.clear();
            lease
        },
        {
            let mut lease = previous.clone();
            lease.owner_identity.clear();
            lease
        },
        {
            let mut lease = previous.clone();
            lease.purpose = LeasePurpose::RecoveryHold;
            lease
        },
    ] {
        memory.rows.lock().unwrap().get_mut(&key).unwrap().fields =
            super::encode_group(1, 0, &[invalid]).unwrap();
        assert_eq!(
            launch(memory.clone(), &input, &mut commit).unwrap().status,
            LeaseStatus::Unconfirmed
        );
        assert!(commit.calls.is_empty());
    }
    // An old row alone never fails a Linux grant: rows are only books.
    let mut old = previous.clone();
    old.expires_at_utc = std::time::UNIX_EPOCH;
    memory.rows.lock().unwrap().get_mut(&key).unwrap().fields =
        super::encode_group(1, 0, &[old.clone()]).unwrap();
    assert_eq!(
        launch(memory.clone(), &input, &mut commit).unwrap().status,
        LeaseStatus::Granted
    );
    assert_eq!(
        super::decode_group(commit.calls[0].2.clone()).unwrap(),
        (2, 0, vec![old, input.lease.clone()])
    );
    commit.calls.clear();
    memory.rows.lock().unwrap().get_mut(&key).unwrap().fields =
        super::encode_group(1, 0, &[previous.clone()]).unwrap();
    assert_eq!(
        launch(memory, &input, &mut commit).unwrap().status,
        LeaseStatus::Granted
    );
    assert_eq!(
        super::decode_group(commit.calls[0].2.clone()).unwrap(),
        (2, 0, vec![previous.clone(), input.lease.clone()])
    );
    let non_host = Arc::new(Memory::default());
    input.lease.install_id = "install-1".into();
    previous.install_id = input.lease.install_id.clone();
    non_host
        .insert(
            "native-leases",
            &InsertRecord {
                id: "openai.codex--install-1".into(),
                fields: super::encode_group(1, 0, &[previous]).unwrap(),
            },
        )
        .unwrap();
    commit.calls.clear();
    assert_eq!(
        launch(non_host, &input, &mut commit).unwrap().status,
        LeaseStatus::Unconfirmed
    );
    assert!(commit.calls.is_empty());
}

#[test]
fn launch_callback_error_is_unchanged_and_malformed_is_refused() {
    let m = Arc::new(Memory::default());
    let (mut input, mut commit) = launch_fixture();
    let error = io_error();
    commit.error = Some(error.clone());
    assert_eq!(launch(m.clone(), &input, &mut commit).unwrap_err(), error);
    // The lease landed before the commit failed, so the grant took it back:
    // the record is there, with the number spent, but holds no lease.
    let rows = m.rows.lock().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        super::decode_group(rows.get("openai.codex--install-1").unwrap().fields.clone()).unwrap(),
        (1, 0, vec![])
    );
    drop(rows);
    commit.calls.clear();
    input.tree_identity_ref = None;
    assert_eq!(
        launch(m, &input, &mut commit).unwrap_err().code,
        ErrorCode::InvalidInput
    );
    assert!(commit.calls.is_empty());
}

#[test]
fn current_run_lease_requires_live_scoped_fenced_authority() {
    let mut lease = fixture(9);
    lease.purpose = LeasePurpose::RunUse;
    lease.expires_at_utc = std::time::UNIX_EPOCH + std::time::Duration::from_secs(10);
    let scope = lease.scope.clone();
    assert!(super::checked_run_lease(lease.clone(), &scope, std::time::UNIX_EPOCH).is_ok());
    assert_eq!(
        super::checked_run_lease(lease.clone(), &scope, lease.expires_at_utc)
            .unwrap_err()
            .code,
        wefton_foundation::core_error::ErrorCode::PluginNotReady
    );
    lease.fencing_revision = 0;
    assert!(super::checked_run_lease(lease, &scope, std::time::UNIX_EPOCH).is_err());
}

#[test]
fn antigravity_has_a_namespaced_native_lease_group() {
    assert_eq!(
        super::group_key("google.agy", "install-1").unwrap(),
        "google.agy--install-1"
    );
    assert!(super::group_key("untrusted.agy", "install-1").is_err());
}
