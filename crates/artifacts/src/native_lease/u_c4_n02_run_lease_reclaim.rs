//! The lock world's books: a free install lock reclaims every run-use row,
//! a held one refuses the exclusive use, and a grant never fails on an old
//! row. Uses the real kernel lock (host-state is a dev-dependency).

use super::{
    ExclusiveHold, HoldError, InstallExclusion, reclaim_run_use_for_exclusive,
    tidy_idle_install_leases,
};
use std::sync::Mutex;
use wefton_contracts::platform_policy_records::{InstallationLease, LeasePurpose};
use wefton_contracts::platform_records::PlatformScope;
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_state_ports::store::{StatePorts, StorePort, StoredRecord};

const PROJECT: &str = "reclaim-project";
const RUNTIME: &str = "openai.codex";

fn scope() -> PlatformScope {
    PlatformScope {
        os: "linux".into(),
        user_identity: "uid:1".into(),
        data_dir_identity: "/data".into(),
        project_id: Some(PROJECT.into()),
    }
}

fn install(tag: &str) -> String {
    format!("host-{tag:0<64}")
}

/// Whole milliseconds: the group codec refuses sub-millisecond times.
fn ms(time: std::time::SystemTime) -> std::time::SystemTime {
    let millis = time
        .duration_since(std::time::UNIX_EPOCH)
        .map(|held| held.as_millis())
        .unwrap_or(0);
    std::time::UNIX_EPOCH + std::time::Duration::from_millis(millis as u64)
}

fn lease(
    id: &str,
    runtime: &str,
    install: &str,
    owner: &str,
    expires: std::time::SystemTime,
) -> InstallationLease {
    InstallationLease {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "s15-request-1".into(),
        scope: scope(),
        reason_code: "fixture".into(),
        lease_id: id.into(),
        runtime_id: runtime.into(),
        install_id: install.into(),
        version_identity_ref: "verify-1".into(),
        purpose: LeasePurpose::RunUse,
        owner_identity: owner.into(),
        owner_epoch: 7,
        fencing_revision: 1,
        expires_at_utc: expires,
        operation_id: "operation-1".into(),
    }
}

struct RecordingAudit {
    events: Mutex<Vec<wefton_state_ports::audit::SanitizedAuditEvent>>,
}

impl wefton_state_ports::audit::AuditPort for RecordingAudit {
    fn append(
        &self,
        event: &wefton_state_ports::audit::SanitizedAuditEvent,
        on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditRecord, WeftonError> {
        let mut events = self.events.lock().unwrap();
        let seq = events.len() as u64 + 1;
        on_read(seq);
        events.push(event.clone());
        Ok(wefton_state_ports::audit::AuditRecord {
            seq,
            ts: std::time::SystemTime::UNIX_EPOCH,
            actor: String::new(),
            action: String::new(),
            scope: JsonValue::Null,
            correlation_id: JsonValue::Null,
            data: JsonValue::Null,
            prev_hash: String::new(),
            hash: String::new(),
            raw: JsonValue::Null,
        })
    }
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        unimplemented!("records are counted, not read")
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        unimplemented!("records are counted, not read")
    }
    fn verify(
        &self,
        _options: &wefton_state_ports::audit::AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> {
        unimplemented!("records are counted, not verified")
    }
    fn archive(
        &self,
        _request: &wefton_state_ports::audit::AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> {
        unimplemented!("records are counted, not archived")
    }
}

struct Harness {
    store: wefton_testkit::store::FakeStore,
    audit: RecordingAudit,
    filesystem: wefton_testkit::filesystem::FakeFilesystemPort,
    credentials: wefton_testkit::credentials::FakeCredentialPort,
}

impl Harness {
    fn new() -> Self {
        Self {
            store: wefton_testkit::store::FakeStore::new(),
            audit: RecordingAudit {
                events: Mutex::new(Vec::new()),
            },
            filesystem: wefton_testkit::filesystem::FakeFilesystemPort::new(),
            credentials: wefton_testkit::credentials::FakeCredentialPort::new(),
        }
    }

    fn seed_group(&self, runtime: &str, install: &str, leases: &[InstallationLease]) {
        let high = leases
            .iter()
            .map(|row| row.fencing_revision)
            .max()
            .unwrap_or(0);
        self.seed_group_counters(runtime, install, high, 1, leases);
    }

    fn seed_group_counters(
        &self,
        runtime: &str,
        install: &str,
        high: u64,
        generation: u64,
        leases: &[InstallationLease],
    ) {
        let key = super::group_key(runtime, install).unwrap();
        let fields = super::encode_group(high, generation, leases).unwrap();
        self.store.seed(
            super::COLLECTION,
            StoredRecord {
                id: key,
                version: 1,
                fields,
            },
        );
    }

    fn group(&self, runtime: &str, install: &str) -> Vec<InstallationLease> {
        let key = super::group_key(runtime, install).unwrap();
        let Some(record) = self.store.get(super::COLLECTION, &key).unwrap() else {
            return Vec::new();
        };
        super::decode_group(record.fields).unwrap().2
    }

    fn audits(&self) -> usize {
        self.audit.events.lock().unwrap().len()
    }
}

impl StatePorts for Harness {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        &self.store
    }
    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
        Ok(&self.store)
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

struct DataDirExclusion {
    data: std::path::PathBuf,
}

/// Held only for its `Drop`: dropping the hold frees the exclusive lock.
#[allow(dead_code)]
struct Hold(wefton_host_state::run_locks::RunLock);
impl ExclusiveHold for Hold {}

impl InstallExclusion for DataDirExclusion {
    fn hold_exclusive(
        &self,
        runtime: &str,
        install: &str,
    ) -> Result<Box<dyn ExclusiveHold>, HoldError> {
        use wefton_host_state::run_locks::{TakeError, run_key, take_exclusive};
        match take_exclusive(&self.data, &run_key(runtime, install)) {
            Ok(held) => Ok(Box::new(Hold(held))),
            Err(TakeError::Busy) => Err(HoldError::Busy),
            Err(TakeError::Unsupported) => Err(HoldError::Unsupported),
            Err(TakeError::Io(_)) => Err(HoldError::Unavailable),
        }
    }
}

/// A scratch data folder and its path. The guard cleans up on drop; the
/// row times below are fixed, so no wall clock is read anywhere.
fn data_dir(label: &str) -> (wefton_testkit::TempDir, std::path::PathBuf) {
    let scratch = wefton_testkit::TempDir::new(&format!("wefton-leaselock-{label}"));
    let data: std::path::PathBuf = scratch.as_ref().to_path_buf();
    (scratch, data)
}

/// The row-time base: fixed, whole milliseconds, far from the epoch edges
/// the rows probe. The lock decides, never the clock.
fn fixed_now() -> std::time::SystemTime {
    ms(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_735_000_000))
}

#[test]
fn free_lock_reclaims_300_old_rows_with_one_audit_each() {
    use std::time::Duration;
    let harness = Harness::new();
    let (_scratch, data) = data_dir("reclaim");
    let exclusion = DataDirExclusion { data: data.clone() };
    let now = fixed_now();
    let install_a = install("a");
    // 300 rows of dead turns: long expired, expiring in the future, tiny and
    // huge epochs, every owner shape. (Leases carry no pid on main.)
    let mut rows: Vec<InstallationLease> = (0..300)
        .map(|index| {
            let expires = match index % 4 {
                0 => now.checked_sub(Duration::from_secs(86400 * 30)).unwrap(),
                1 => now.checked_add(Duration::from_secs(86400 * 30)).unwrap(),
                2 => std::time::UNIX_EPOCH,
                _ => now,
            };
            let mut row = lease(
                &format!("lease-{index:03}"),
                RUNTIME,
                &install_a,
                &format!("agent-{}.oncall", index % 7),
                expires,
            );
            row.owner_epoch = 1 + (index as u64 % 5);
            row
        })
        .collect();
    // A switch row of this install stays: only run-use rows go.
    let mut switch = lease("switch-1", RUNTIME, &install_a, "human:test", now);
    switch.purpose = LeasePurpose::Switch;
    rows.push(switch);
    harness.seed_group(RUNTIME, &install_a, &rows);
    // Another install's rows stay untouched.
    let install_b = install("b");
    let other = lease("lease-other", RUNTIME, &install_b, "agent-x", now);
    harness.seed_group(RUNTIME, &install_b, std::slice::from_ref(&other));

    let _held = exclusion.hold_exclusive(RUNTIME, &install_a).unwrap();
    let removed = reclaim_run_use_for_exclusive(&harness, &scope(), RUNTIME, &install_a).unwrap();
    assert_eq!(removed, 300);
    assert_eq!(harness.audits(), 300);
    let kept = harness.group(RUNTIME, &install_a);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].purpose, LeasePurpose::Switch);
    let untouched = harness.group(RUNTIME, &install_b);
    assert_eq!(untouched.len(), 1);
    assert_eq!(untouched[0].lease_id, "lease-other");
    // Nothing left to reclaim: a second pass is a no-op with no audits.
    let again = reclaim_run_use_for_exclusive(&harness, &scope(), RUNTIME, &install_a).unwrap();
    assert_eq!(again, 0);
    assert_eq!(harness.audits(), 300);
}

#[test]
fn busy_keeps_every_row_and_frees_when_the_turn_ends() {
    let harness = Harness::new();
    let (_scratch, data) = data_dir("busy");
    let exclusion = DataDirExclusion { data: data.clone() };
    let now = fixed_now();
    let install_id = install("c");
    let rows = vec![
        lease("lease-1", RUNTIME, &install_id, "agent-amy.oncall", now),
        lease("lease-2", RUNTIME, &install_id, "agent-bo.oncall", now),
    ];
    harness.seed_group(RUNTIME, &install_id, &rows);

    // A live turn holds the shared lock: the exclusive use is busy.
    let _turn = wefton_host_state::run_locks::take_shared(
        &data,
        &wefton_host_state::run_locks::run_key(RUNTIME, &install_id),
        std::time::Duration::from_secs(0),
    )
    .unwrap();
    assert!(matches!(
        exclusion.hold_exclusive(RUNTIME, &install_id),
        Err(HoldError::Busy)
    ));
    // Every row stays while busy, with no audits.
    assert_eq!(harness.group(RUNTIME, &install_id).len(), 2);
    assert_eq!(harness.audits(), 0);
    drop(_turn);
    // The turn ends: the same exclusive take goes through at once.
    let _held = exclusion.hold_exclusive(RUNTIME, &install_id).unwrap();
}

#[test]
fn lock_is_the_decision_no_preview_race() {
    // A check-then-take race cannot slip a turn past the switch: the take
    // itself is the decision, in the kernel.
    let (_scratch, data) = data_dir("race");
    let exclusion = DataDirExclusion { data: data.clone() };
    let install_id = install("d");
    let key = wefton_host_state::run_locks::run_key(RUNTIME, &install_id);
    assert!(wefton_host_state::run_locks::take_exclusive(&data, &key).is_ok());
    // A turn starts between the check and the take.
    let _turn =
        wefton_host_state::run_locks::take_shared(&data, &key, std::time::Duration::from_secs(0))
            .unwrap();
    assert!(matches!(
        exclusion.hold_exclusive(RUNTIME, &install_id),
        Err(HoldError::Busy)
    ));
    drop(_turn);
    assert!(exclusion.hold_exclusive(RUNTIME, &install_id).is_ok());
}

#[test]
fn tidy_removes_only_free_installs_and_retries_next_round() {
    let harness = Harness::new();
    let (_scratch, data) = data_dir("tidy");
    let exclusion = DataDirExclusion { data: data.clone() };
    let now = fixed_now();
    let install_free = install("e");
    let install_live = install("f");
    harness.seed_group(
        RUNTIME,
        &install_free,
        &[lease(
            "lease-free",
            RUNTIME,
            &install_free,
            "agent-old",
            now,
        )],
    );
    harness.seed_group(
        RUNTIME,
        &install_live,
        &[lease(
            "lease-live",
            RUNTIME,
            &install_live,
            "agent-now",
            now,
        )],
    );
    let _turn = wefton_host_state::run_locks::take_shared(
        &data,
        &wefton_host_state::run_locks::run_key(RUNTIME, &install_live),
        std::time::Duration::from_secs(0),
    )
    .unwrap();

    assert_eq!(tidy_idle_install_leases(&harness, PROJECT, &exclusion), 1);
    assert!(harness.group(RUNTIME, &install_free).is_empty());
    assert_eq!(harness.group(RUNTIME, &install_live).len(), 1);
    assert_eq!(harness.audits(), 1);
    // The turn ends: the next round finishes it.
    drop(_turn);
    assert_eq!(tidy_idle_install_leases(&harness, PROJECT, &exclusion), 1);
    assert!(harness.group(RUNTIME, &install_live).is_empty());
    assert_eq!(harness.audits(), 2);
}

/// An emptied group stays as an empty record: the record is still there
/// (not deleted) with its counters (`high_water_fence`, the install
/// generation) untouched. Red when the reclaim deletes the record.
#[test]
fn an_emptied_group_stays_as_a_record_with_its_counters() {
    let harness = Harness::new();
    let (_scratch, data) = data_dir("empty-kept");
    let exclusion = DataDirExclusion { data: data.clone() };
    let install_id = install("g");
    let mut row = lease(
        "lease-1",
        RUNTIME,
        &install_id,
        "agent-amy.oncall",
        fixed_now(),
    );
    row.fencing_revision = 41;
    harness.seed_group_counters(RUNTIME, &install_id, 41, 7, std::slice::from_ref(&row));
    let _held = exclusion.hold_exclusive(RUNTIME, &install_id).unwrap();
    let removed = reclaim_run_use_for_exclusive(&harness, &scope(), RUNTIME, &install_id).unwrap();
    assert_eq!(removed, 1);
    assert_eq!(harness.audits(), 1);
    let key = super::group_key(RUNTIME, &install_id).unwrap();
    let record = harness
        .store
        .get(super::COLLECTION, &key)
        .unwrap()
        .expect("the emptied record stays, not deleted");
    let (high, generation, leases) = super::decode_group(record.fields).unwrap();
    assert!(leases.is_empty(), "the rows went");
    assert_eq!(high, 41, "the lease number only grows");
    assert_eq!(generation, 7, "the install generation stays");
}

/// A launch commit that only records its identity: the grant below lands
/// on an emptied group, so no fencing runs.
struct GrantCommit {
    work: wefton_contracts::platform_tree_records::WorkIdentity,
}

impl wefton_feature_ports::updates::NativeLaunchCommit for GrantCommit {
    fn identity(&self) -> &wefton_contracts::platform_tree_records::WorkIdentity {
        &self.work
    }
    fn commit_run_use(
        &mut self,
        _group: &str,
        _version: Option<u64>,
        _fields: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    ) -> Result<(), WeftonError> {
        Ok(())
    }
}

fn grant_request(
    lease: InstallationLease,
    generation: u64,
) -> (
    wefton_contracts::platform_policy_records::LeaseRequest,
    GrantCommit,
) {
    let work = wefton_contracts::platform_tree_records::WorkIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "work".into(),
        scope: lease.scope.clone(),
        reason_code: "launch".into(),
        project_id: PROJECT.into(),
        agent_id: "agent".into(),
        run_id: "run".into(),
        session_id: "session".into(),
        turn_id: None,
        attempt_id: "attempt".into(),
        request_message_ids: vec![],
        task_ids: vec![],
        runtime_id: lease.runtime_id.clone(),
        mode: "native".into(),
        context_identity_ref: "context".into(),
        owner_epoch: lease.owner_epoch,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    };
    let request = wefton_contracts::platform_policy_records::LeaseRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "request".into(),
        scope: lease.scope.clone(),
        reason_code: "fixture".into(),
        operation: wefton_contracts::platform_policy_records::LeaseOperation::Acquire,
        lease,
        expected_fencing_revision: 0,
        expected_install_generation: Some(generation),
        work_identity_ref: Some("work-1".into()),
        tree_identity_ref: Some("tree-1".into()),
        deadline: wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "operation-1".into(),
            phase: "lease".into(),
            remaining_ms: 100,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Verified,
        },
    };
    (request, GrantCommit { work })
}

/// A start after the tidy with the old generation is granted: the tidy
/// kept the record with its generation, so the planned generation still
/// matches. Red (Stale) when the tidy deleted the record.
#[test]
fn a_start_after_the_tidy_with_the_old_generation_is_granted() {
    use wefton_contracts::platform_policy_records::LeaseStatus;
    let harness = Harness::new();
    let (_scratch, data) = data_dir("grant-after-tidy");
    let exclusion = DataDirExclusion { data: data.clone() };
    let install_id = install("h");
    let row = lease("lease-old", RUNTIME, &install_id, "agent-old", fixed_now());
    harness.seed_group_counters(RUNTIME, &install_id, 5, 7, std::slice::from_ref(&row));
    assert_eq!(tidy_idle_install_leases(&harness, PROJECT, &exclusion), 1);
    let state: std::sync::Arc<dyn StatePorts> = std::sync::Arc::new(harness);
    let fresh = lease("lease-new", RUNTIME, &install_id, "agent-new", fixed_now());
    let (request, mut commit) = grant_request(fresh, 7);
    let outcome = super::grant_for_launch(state, &request, &mut commit, fixed_now(), None).unwrap();
    assert_eq!(
        outcome.status,
        LeaseStatus::Granted,
        "the old generation still matches the kept record"
    );
    assert_eq!(
        outcome.lease.as_ref().unwrap().fencing_revision,
        6,
        "the next lease number follows the kept high water fence"
    );
}

/// An exclusion with a busy front: the named installs refuse, the rest go
/// through the real kernel lock.
struct BusyFront<'a> {
    inner: &'a DataDirExclusion,
    busy: Vec<String>,
}

impl InstallExclusion for BusyFront<'_> {
    fn hold_exclusive(
        &self,
        runtime: &str,
        install: &str,
    ) -> Result<Box<dyn ExclusiveHold>, HoldError> {
        if self.busy.iter().any(|held| held == install) {
            return Err(HoldError::Busy);
        }
        self.inner.hold_exclusive(runtime, install)
    }
}

/// 1,024 busy groups in front do not stop the tidy: busy groups never
/// count toward the round's cap, so the round always reaches past them.
/// Red (nothing reclaimed) when busy groups consume the cap.
#[test]
fn a_thousand_and_twenty_four_busy_groups_in_front_do_not_stop_the_tidy() {
    let harness = Harness::new();
    let (_scratch, data) = data_dir("busy-front");
    let exclusion = DataDirExclusion { data: data.clone() };
    let now = fixed_now();
    // The store lists in key order: every busy group sorts before the
    // free one, like a full cap of live installs in front.
    let mut busy = Vec::new();
    for n in 0..1024u32 {
        let install_id = install(&format!("b{n:04}"));
        busy.push(install_id.clone());
        harness.seed_group(
            RUNTIME,
            &install_id,
            &[lease(
                &format!("busy-{n}"),
                RUNTIME,
                &install_id,
                "agent-busy",
                now,
            )],
        );
    }
    let free = install("z9");
    harness.seed_group(
        RUNTIME,
        &free,
        &[lease("lease-free", RUNTIME, &free, "agent-old", now)],
    );
    let front = BusyFront {
        inner: &exclusion,
        busy,
    };
    assert_eq!(tidy_idle_install_leases(&harness, PROJECT, &front), 1);
    assert!(
        harness.group(RUNTIME, &free).is_empty(),
        "the round reached past the busy front"
    );
    assert_eq!(harness.audits(), 1);
}
