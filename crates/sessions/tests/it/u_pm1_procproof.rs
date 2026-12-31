#[allow(dead_code, unused_imports)]
#[path = "run_host_launch_support/mod.rs"]
mod run_host_launch_support;
use wefton_contracts::{
    platform_policy_records::*,
    platform_records::*,
    platform_tree_records::*,
    turn_contract::{CleanupStatus, CloseResult},
};
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_sessions::session_command::host_run_record::{
    COLLECTION, ClosePhase, OpenAction, RunIds, record_close, record_open,
};
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
    StorePort, StoredRecord, VersionedPatch,
};
const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";
#[rustfmt::skip]
fn scope() -> PlatformScope { PlatformScope { os: "linux".to_string(), user_identity: "user-fixture".to_string(), data_dir_identity: "data-fixture".to_string(), project_id: Some(PROJECT.to_string()), } }
#[rustfmt::skip]
fn deadline(operation_id: &str) -> PlatformDeadline { PlatformDeadline { operation_id: operation_id.to_string(), phase: "fixture".to_string(), remaining_ms: 10_000, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed, } }
#[rustfmt::skip]
fn work() -> WorkIdentity { WorkIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), project_id: PROJECT.to_string(), agent_id: "a1".to_string(), run_id: "run".to_string(), session_id: "s1".to_string(), turn_id: None, attempt_id: "attempt".to_string(), request_message_ids: Vec::new(), task_ids: Vec::new(), runtime_id: "runtime.r".to_string(), mode: "foreground".to_string(), context_identity_ref: "context-fixture".to_string(), owner_epoch: 1, checkpoint_ref: None, stop_intent_revision: 0, predecessor_attempt_id: None, } }
#[rustfmt::skip]
fn version() -> LaunchVersionIdentity { LaunchVersionIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), runtime_id: "runtime.r".to_string(), mode: "foreground".to_string(), install_id: "install-fixture".to_string(), selected_version: "0.0.0-fixture".to_string(), artifact_identity: "artifact-fixture".to_string(), canonical_executable_identity: "executable-fixture".to_string(), asset_identities: Vec::new(), verification_record_ref: "verification-fixture".to_string(), capability_record_ref: "capability-fixture".to_string(), active_generation: 1, known_good_ref: None, provenance_ref: "provenance-fixture".to_string(), integrity_evidence: IntegrityEvidence::NotPublished, } }
#[rustfmt::skip]
fn lease() -> InstallationLease { InstallationLease { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), lease_id: "lease-fixture".to_string(), runtime_id: "runtime.r".to_string(), install_id: "install-fixture".to_string(), version_identity_ref: "version-ref-fixture".to_string(), purpose: LeasePurpose::RunUse, owner_identity: "owner-fixture".to_string(), owner_epoch: 1, fencing_revision: 1, expires_at_utc: std::time::SystemTime::UNIX_EPOCH, operation_id: "op-lease-fixture".to_string(), } }
#[rustfmt::skip]
fn policy() -> EffectivePolicy { EffectivePolicy { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), actor_ref: "actor-fixture".to_string(), authorization_revision: 1, policy_revision: 7, role: "worker".to_string(), work_access: "read-write".to_string(), approved_root_identities: Vec::new(), reference_roots: Vec::new(), review_roots: Vec::new(), data_mounts: Vec::new(), git_metadata_roots: Vec::new(), git_metadata_authority: None, state_identity: "state-fixture".to_string(), version_evidence: None, sign_in_store_access_ref: "sign-in-fixture".to_string(), install_identity: "install-fixture".to_string(), env_name_allowlist: Vec::new(), secret_ref_names: Vec::new(), network: NetworkPolicy { mode: NetworkMode::None, domain_policy_ref: None, native_cidr_policy_ref: None, }, effective_limits: std::collections::BTreeMap::new(), stop_intent_revision: 0, } }
#[rustfmt::skip]
fn spawn_request() -> BackendSpawnRequest { BackendSpawnRequest { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), work: work(), parent_tree: None, version: version(), lease: lease(), policy: policy(), profile_ref: "profile-fixture".to_string(), runtime_id: "runtime.r".to_string(), mode: "foreground".to_string(), argv_template_ref: "argv-fixture".to_string(), transient_input_ref: "input-fixture".to_string(), deadline: deadline("op-spawn-1"), cancel_ref: "cancel-fixture".to_string(), account_login_ref: None, model: None, effort: None, session_id: None, compact: false, } }
#[rustfmt::skip]
fn owned_tree() -> ProcessTreeIdentity { ProcessTreeIdentity { interface_revision: "r".into(), schema_version: 1, request_id: "q".into(), scope: scope(), reason_code: "test".into(), tree_id: "tree-fixture".into(), work_identity_ref: "w".into(), owner_epoch: 1, boot_identity: "boot".into(), root_pid: 42, root_start_identity: "start".into(), supervision_ref: "scope".into(), supervision_mechanism: SupervisionMechanism::ProcessGroup, assignment_status: AssignmentStatus::Verified, mechanism_evidence_ref: "proof".into(), lifecycle_claim_ref: "claim".into(), backend_invocation_id: "invocation-fixture".into(), launch_version_ref: "v".into(), created_at: std::time::UNIX_EPOCH, last_verified_at: std::time::UNIX_EPOCH } }
#[rustfmt::skip]
fn started() -> StartedTree { StartedTree { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: "req-spawn-1".into(), scope: scope(), reason_code: "reason-spawn-1".into(), work: work(), tree: owned_tree(), selected_version: version(), effective_policy_revision: 7, stdio_refs: vec!["a".into(), "b".into(), "c".into()], spawn_control_ref: None, spawn_control_availability: SpawnControlAvailability::Unavailable, started_at: std::time::UNIX_EPOCH } }

fn ids(session: &str, attempt: &str) -> RunIds {
    let mut ids = RunIds::from_work(&work());
    ids.session_id = session.into();
    ids.attempt_id = attempt.into();
    ids
}

fn tree_row(store: &dyn StorePort) -> StoredRecord {
    store
        .list(COLLECTION, &|row| {
            row.fields.get("kind") == Some(&JsonValue::String("owned-process-tree".into()))
        })
        .unwrap()
        .pop()
        .unwrap()
}

fn launch(store: &dyn StorePort, status: AssignmentStatus) -> RunIds {
    let ids = ids("s1", "attempt");
    let mut started = started();
    started.tree.assignment_status = status;
    started.tree.tree_id = "process-group:42".into();
    started.tree.supervision_ref = started.tree.tree_id.clone();
    record_open(
        store,
        &ids,
        "2026-11-20T00:00:00.000Z",
        OpenAction::Open,
        Some((&spawn_request(), &started, false)),
        Ok("rs1"),
    )
    .unwrap();
    ids
}

fn close(store: &dyn StorePort, ids: &RunIds, cleanup: CleanupStatus) {
    record_close(
        store,
        ids,
        "2026-11-20T00:00:02.000Z",
        ClosePhase::EndOfRun,
        Some(TreeCloseMode::Drain),
        Some(&CloseResult {
            runtime_session_id: "rs1".into(),
            cleanup,
            reason: None,
        }),
    )
    .unwrap();
}

#[test]
fn verified_close_records_typed_process_group_proof() {
    let store = run_host_launch_support::Store::default();
    let ids = launch(&store, AssignmentStatus::NotApplicable);
    let before = tree_row(&store);
    close(&store, &ids, CleanupStatus::CleanupUnconfirmed);
    assert_eq!(tree_row(&store), before);
    assert_eq!(
        before.fields["result"],
        JsonValue::String("unverified".into())
    );
    assert_eq!(
        before.fields["assignmentStatus"],
        JsonValue::String("notapplicable".into())
    );
    assert!(!before.fields.contains_key("closeProof"));
    close(&store, &ids, CleanupStatus::VerifiedStopped);
    let row = tree_row(&store);
    for (key, value) in [
        ("result", "owned"),
        ("reason", "none"),
        ("assignmentStatus", "process_group"),
        ("closeProof", "verified_group"),
        ("closeProofAt", "2026-11-20T00:00:02.000Z"),
    ] {
        assert_eq!(row.fields[key], JsonValue::String(value.into()));
    }
}

#[test]
fn verified_close_does_not_rewrite_other_assignment_statuses() {
    for status in [
        AssignmentStatus::Verified,
        AssignmentStatus::Unverified,
        AssignmentStatus::Failed,
        AssignmentStatus::ProcessGroup,
    ] {
        let store = run_host_launch_support::Store::default();
        let ids = launch(&store, status);
        let before = tree_row(&store);
        close(&store, &ids, CleanupStatus::VerifiedStopped);
        assert_eq!(tree_row(&store), before);
    }
}

/// A store in which another process tree takes the row at the moment the proof
/// is written.
struct TakenOver<'a>(&'a run_host_launch_support::Store);

#[rustfmt::skip]
impl StorePort for TakenOver<'_> {
    fn get(&self, c: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> { self.0.get(c, id) }
    fn list(&self, c: &str, p: &dyn Fn(&StoredRecord) -> bool) -> Result<Vec<StoredRecord>, WeftonError> { self.0.list(c, p) }
    fn insert(&self, c: &str, r: &InsertRecord) -> Result<DurableCommit<StoredRecord>, WeftonError> { self.0.insert(c, r) }
    fn update(&self, c: &str, id: &str, v: Option<u64>, f: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.0.update(c, id, None, &mut |row| {
            for name in ["treeId", "supervisionRef"] { row.fields.insert(name.into(), JsonValue::String("process-group:43".into())); }
            Ok(None)
        })?;
        self.0.update(c, id, v, f)
    }
    fn update_many(&self, c: &str, p: &[VersionedPatch]) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> { self.0.update_many(c, p) }
    fn delete(&self, c: &str, id: &str, v: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> { self.0.delete(c, id, v) }
    fn prune(&self, c: &str, p: &dyn Fn(&StoredRecord) -> bool, l: bool) -> Result<Vec<String>, WeftonError> { self.0.prune(c, p, l) }
    fn archive_and_prune(&self, c: &str, a: &str, p: &dyn Fn(&StoredRecord) -> bool, f: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>) -> Result<DurableCommit<Vec<String>>, WeftonError> { self.0.archive_and_prune(c, a, p, f) }
    fn commit_batch(&self, changes: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> { self.0.commit_batch(changes) }
    fn commit_audited(&self, changes: &[AuditedChange], o: &[AuditObligation]) -> Result<DurableCommit<()>, WeftonError> { self.0.commit_audited(changes, o) }
    fn acquire_file_lock(&self, p: &std::path::Path, o: &LockOptions) -> Result<Box<dyn AdvisoryLock>, WeftonError> { self.0.acquire_file_lock(p, o) }
}

/// The row stands for another process tree by now: the proof of the old one is
/// an error, and is never written on the new one.
#[test]
fn a_proof_is_never_written_on_another_process_tree() {
    let store = run_host_launch_support::Store::default();
    let ids = launch(&store, AssignmentStatus::NotApplicable);
    let closed = record_close(
        &TakenOver(&store),
        &ids,
        "2026-11-20T00:00:02.000Z",
        ClosePhase::EndOfRun,
        Some(TreeCloseMode::Drain),
        Some(&CloseResult {
            runtime_session_id: "rs1".into(),
            cleanup: CleanupStatus::VerifiedStopped,
            reason: None,
        }),
    );
    assert!(closed.is_err());
    let row = tree_row(&store);
    assert_eq!(
        row.fields["treeId"],
        JsonValue::String("process-group:43".into())
    );
    assert!(!row.fields.contains_key("closeProof"));
}

/// A stop and the run it stops close the same record at the same moment. Both
/// must succeed: a stop that worked may not be reported as failed.
#[test]
fn two_closes_at_once_both_succeed() {
    for round in 0..300 {
        let store = run_host_launch_support::Store::default();
        let ids = launch(&store, AssignmentStatus::NotApplicable);
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    start.wait();
                    close(&store, &ids, CleanupStatus::VerifiedStopped);
                });
            }
        });
        assert_eq!(
            tree_row(&store).fields["closeProof"],
            JsonValue::String("verified_group".into()),
            "round {round}"
        );
    }
}
