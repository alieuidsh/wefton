//! Failing tests for the kernel-OFD run-lease change.
//!
//! Each test below fails on the tip under review and passes once the fault
//! is repaired. They use the real kernel lock (host-state is a
//! dev-dependency) and a fake audit log that mirrors the production one
//! (`crates/storage/src/st_audit_log.rs`: keyed dedup by `outboxKey`, a
//! same-key-different-event replay fails with `audit_key_collision`).

use super::{
    ExclusiveHold, HoldError, InstallExclusion, reclaim_run_use_for_exclusive,
    tidy_idle_install_leases,
};
use std::collections::BTreeMap;
use std::sync::Mutex;
use wefton_contracts::platform_policy_records::{InstallationLease, LeasePurpose};
use wefton_contracts::platform_records::PlatformScope;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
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

fn windows_scope() -> PlatformScope {
    PlatformScope {
        os: "windows".into(),
        user_identity: "user-fixture".into(),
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

fn fixed_now() -> std::time::SystemTime {
    ms(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_735_000_000))
}

fn lease_in(
    id: &str,
    runtime: &str,
    install: &str,
    owner: &str,
    scope: PlatformScope,
    expires: std::time::SystemTime,
) -> InstallationLease {
    InstallationLease {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "s15-request-1".into(),
        scope,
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

fn lease(
    id: &str,
    runtime: &str,
    install: &str,
    owner: &str,
    expires: std::time::SystemTime,
) -> InstallationLease {
    lease_in(id, runtime, install, owner, scope(), expires)
}

/// The production audit log's keyed-append rule
/// (`st_audit_log.rs::append_one`): the first append of an `outboxKey`
/// lands; the same event again dedups to its row; the same key with a
/// different event (another actor included: `same_event` compares the
/// actor) fails with an integrity error.
struct DedupAudit {
    rows: Mutex<BTreeMap<String, (JsonValue, u64)>>,
}

impl DedupAudit {
    fn new() -> Self {
        Self {
            rows: Mutex::new(BTreeMap::new()),
        }
    }

    fn len(&self) -> usize {
        self.rows.lock().unwrap().len()
    }
}

fn event_key(event: &wefton_state_ports::audit::SanitizedAuditEvent) -> Option<String> {
    let value = wefton_state_ports::audit::sanitized_audit_event_value(event);
    let JsonValue::Object(fields) = value else {
        return None;
    };
    let JsonValue::Object(data) = fields.get("data")? else {
        return None;
    };
    match data.get("outboxKey") {
        Some(JsonValue::String(key)) => Some(key.clone()),
        _ => None,
    }
}

fn same_event(stored: &JsonValue, event: &JsonValue) -> bool {
    let (JsonValue::Object(row), JsonValue::Object(next)) = (stored, event) else {
        return false;
    };
    ["actor", "action", "scope", "correlationId", "data"]
        .iter()
        .all(|field| row.get(*field) == next.get(*field))
}

impl wefton_state_ports::audit::AuditPort for DedupAudit {
    fn append(
        &self,
        event: &wefton_state_ports::audit::SanitizedAuditEvent,
        on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditRecord, WeftonError> {
        let value = wefton_state_ports::audit::sanitized_audit_event_value(event).clone();
        let mut rows = self.rows.lock().unwrap();
        let seq = if let Some(key) = event_key(event) {
            if let Some((stored, seq)) = rows.get(&key) {
                if !same_event(stored, &value) {
                    return Err(WeftonError {
                        code: ErrorCode::IntegrityFailure,
                        message: "audit_key_collision".into(),
                        details: BTreeMap::new(),
                    });
                }
                *seq
            } else {
                let seq = rows.len() as u64 + 1;
                rows.insert(key, (value, seq));
                seq
            }
        } else {
            let seq = rows.len() as u64 + 1;
            rows.insert(format!("unkeyed-{seq}"), (value, seq));
            seq
        };
        on_read(seq);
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
        unimplemented!("rows are counted, not read")
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        unimplemented!("rows are counted, not read")
    }
    fn verify(
        &self,
        _options: &wefton_state_ports::audit::AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> {
        unimplemented!("rows are counted, not verified")
    }
    fn archive(
        &self,
        _request: &wefton_state_ports::audit::AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> {
        unimplemented!("rows are counted, not archived")
    }
}

struct Harness {
    store: wefton_testkit::store::FakeStore,
    audit: DedupAudit,
    filesystem: wefton_testkit::filesystem::FakeFilesystemPort,
    credentials: wefton_testkit::credentials::FakeCredentialPort,
}

impl Harness {
    fn new() -> Self {
        Self {
            store: wefton_testkit::store::FakeStore::new(),
            audit: DedupAudit::new(),
            filesystem: wefton_testkit::filesystem::FakeFilesystemPort::new(),
            credentials: wefton_testkit::credentials::FakeCredentialPort::new(),
        }
    }

    fn seed_group(&self, runtime: &str, install: &str, leases: &[InstallationLease]) {
        let key = super::group_key(runtime, install).unwrap();
        let high = leases
            .iter()
            .map(|row| row.fencing_revision)
            .max()
            .unwrap_or(0);
        let fields = super::encode_group(high, 1, leases).unwrap();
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
        self.audit.len()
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

fn data_dir(label: &str) -> (wefton_testkit::TempDir, std::path::PathBuf) {
    let scratch = wefton_testkit::TempDir::new(&format!("wefton-leaselock-break-{label}"));
    let data: std::path::PathBuf = scratch.as_ref().to_path_buf();
    (scratch, data)
}

/// HALF WAY: a reclaim files its audits and then the store write fails
/// (crash, disk error). Whoever comes next must still finish the removal:
/// the audit key says what was reclaimed, never who filed it, so the same
/// key with the same content replays as "already told", not a collision.
#[test]
fn break_reclaim_replay_by_another_actor_is_idempotent() {
    let harness = Harness::new();
    let (_scratch, data) = data_dir("replay");
    let now = fixed_now();
    let install_id = install("replay");
    harness.seed_group(
        RUNTIME,
        &install_id,
        &[
            lease("lease-1", RUNTIME, &install_id, "agent-amy.oncall", now),
            lease("lease-2", RUNTIME, &install_id, "agent-bo.oncall", now),
        ],
    );
    let exclusion = DataDirExclusion { data: data.clone() };

    // First run: audits land, the removal write dies.
    harness.store.reset_writes(Some(1));
    let _held = exclusion.hold_exclusive(RUNTIME, &install_id).unwrap();
    let failed = reclaim_run_use_for_exclusive(&harness, &scope(), RUNTIME, &install_id);
    assert_eq!(failed.unwrap_err().code, ErrorCode::IoError);
    assert_eq!(harness.group(RUNTIME, &install_id).len(), 2);
    assert_eq!(harness.audits(), 2);
    drop(_held);
    harness.store.reset_writes(None);

    // Whoever comes next finishes it: the same key with the same content
    // is "already told", not a collision, and the removal goes through.
    let _held = exclusion.hold_exclusive(RUNTIME, &install_id).unwrap();
    let removed = reclaim_run_use_for_exclusive(&harness, &scope(), RUNTIME, &install_id)
        .expect("another actor's replay finishes the removal");
    assert_eq!(removed, 2);
    assert!(harness.group(RUNTIME, &install_id).is_empty());
    assert_eq!(harness.audits(), 2, "no duplicate audit rows");
}

/// BOUNDS AND IDENTITY: the row cap guards the record being reclaimed.
/// Rows of other scopes in the same group are never touched by this
/// reclaim, so they must not count towards its cap: a Linux switch must
/// go through while the group also holds rows filed elsewhere.
#[test]
fn break_foreign_scope_rows_do_not_block_a_linux_reclaim() {
    let harness = Harness::new();
    let (_scratch, data) = data_dir("cap");
    let now = fixed_now();
    let install_id = install("cap");
    let mut rows: Vec<InstallationLease> = (0..16_385)
        .map(|index| {
            lease_in(
                &format!("win-{index:05}"),
                RUNTIME,
                &install_id,
                "agent-win",
                windows_scope(),
                now,
            )
        })
        .collect();
    for index in 0..3 {
        rows.push(lease(
            &format!("lease-{index}"),
            RUNTIME,
            &install_id,
            "agent-old",
            now,
        ));
    }
    harness.seed_group(RUNTIME, &install_id, &rows);
    let exclusion = DataDirExclusion { data: data.clone() };

    let _held = exclusion.hold_exclusive(RUNTIME, &install_id).unwrap();
    let removed = reclaim_run_use_for_exclusive(&harness, &scope(), RUNTIME, &install_id)
        .expect("foreign rows do not block a Linux reclaim");
    assert_eq!(removed, 3);
    let kept = harness.group(RUNTIME, &install_id);
    assert_eq!(kept.len(), 16_385);
    assert!(kept.iter().all(|row| row.scope.os == "windows"));
    assert_eq!(harness.audits(), 3);
}

/// The round's tidy must look at every row's scope, not just the first
/// row's: a group whose first row was filed elsewhere still holds this
/// project's Linux rows, and they must go once the install is free.
#[test]
fn break_tidy_reclaims_linux_rows_when_another_scope_is_first() {
    let harness = Harness::new();
    let (_scratch, data) = data_dir("tidy-scope");
    let exclusion = DataDirExclusion { data: data.clone() };
    let now = fixed_now();
    let install_id = install("tidyscope");
    harness.seed_group(
        RUNTIME,
        &install_id,
        &[
            lease_in(
                "win-1",
                RUNTIME,
                &install_id,
                "agent-win",
                windows_scope(),
                now,
            ),
            lease("lease-1", RUNTIME, &install_id, "agent-old", now),
            lease("lease-2", RUNTIME, &install_id, "agent-old", now),
        ],
    );

    assert_eq!(tidy_idle_install_leases(&harness, PROJECT, &exclusion), 2);
    let kept = harness.group(RUNTIME, &install_id);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].scope.os, "windows");
    assert_eq!(harness.audits(), 2);
}

/// The tidy cap says "the next round continues": the tail past the cap
/// must be reached by a later round, not starved forever when the list
/// order is stable.
#[test]
fn break_tidy_second_round_continues_past_the_group_cap() {
    let harness = Harness::new();
    let (_scratch, data) = data_dir("tidy-cap");
    let exclusion = DataDirExclusion { data: data.clone() };
    let now = fixed_now();
    for index in 0..1025 {
        let install_id = install(&format!("g{index:04}"));
        harness.seed_group(
            RUNTIME,
            &install_id,
            &[lease(
                &format!("lease-{index:04}"),
                RUNTIME,
                &install_id,
                "agent-old",
                now,
            )],
        );
    }

    assert_eq!(
        tidy_idle_install_leases(&harness, PROJECT, &exclusion),
        1024
    );
    assert_eq!(
        tidy_idle_install_leases(&harness, PROJECT, &exclusion),
        1,
        "the next round continues past the cap"
    );
    assert_eq!(harness.audits(), 1025);
}
