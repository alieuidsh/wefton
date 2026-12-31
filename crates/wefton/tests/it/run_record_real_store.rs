#![cfg(any(target_os = "linux", windows))]

use std::{sync::Arc, time::Duration};
use wefton_contracts::{
    platform_policy_records::*,
    platform_records::*,
    platform_tree_records::*,
    turn_contract::{CleanupStatus, CloseResult, TurnResult, TurnStatus},
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_sessions::session_command::host_run_record::{
    COLLECTION, ClosePhase, EventCounts, OpenAction, RunIds, record_close, record_open, record_turn,
};
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort, StoredRecord};
use wefton_storage::{
    st_audit_log::{AuditLogOptions, open_audit_log},
    st_store::{FileStoreOptions, StorageStatePorts, open_file_store, storage_state_ports},
};

const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";
const SECRET: &str = "SECRET-PROMPT-TOKEN";

struct Fixture {
    _temp: tempfile::TempDir,
    state: Arc<StorageStatePorts>,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        std::fs::create_dir(&repo).unwrap();
        std::fs::create_dir(root.join("locks")).unwrap();
        let store = open_file_store(FileStoreOptions {
            dir: root.clone(),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        let audit = open_audit_log(AuditLogOptions {
            file: root.join("audit.log"),
            lock_timeout: Duration::from_secs(2),
            max_segment_bytes: 5_000_000,
        });
        let fs = Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&root).unwrap());
        let creds = wefton_host_state::signin_store::host_credential_store(&root, vec![]).unwrap();
        let state = Arc::new(storage_state_ports(
            store,
            audit,
            Box::new(fs.as_ref().clone()),
            Box::new(creds),
        ));
        state
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: PROJECT.into(),
                    fields: [
                        ("name".into(), JsonValue::String("project".into())),
                        (
                            "repo".into(),
                            JsonValue::String(repo.to_str().unwrap().into()),
                        ),
                        (
                            "createdAt".into(),
                            JsonValue::String("2026-01-01T00:00:00.000Z".into()),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
        Self { _temp: temp, state }
    }
    fn project(&self) -> &dyn StorePort {
        self.state.project_store(PROJECT).unwrap()
    }
    fn rows(&self) -> Vec<StoredRecord> {
        self.project().list(COLLECTION, &|_| true).unwrap()
    }
}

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

fn turn_result(reply: &str, reason: Option<&str>) -> TurnResult {
    TurnResult {
        failure_class: None,
        failure_detail: None,
        failure_retry_after_ms: None,
        quota_windows: Vec::new(),
        refusals: Vec::new(),
        ok: true,
        status: TurnStatus::Completed,
        reply: Some(reply.into()),
        reason: reason.map(str::to_owned),
        turn_id: "t1".into(),
        runtime_session_id: "rs1".into(),
        request_message_ids: vec!["m1".into()],
        addressed_message_ids: vec!["m1".into()],
        duration_ms: 12,
        exit_code: Some(0),
        os_error_code: None,
        cleanup: CleanupStatus::VerifiedStopped,
        usage: None,
    }
}

fn closed(reason: Option<&str>) -> CloseResult {
    CloseResult {
        runtime_session_id: "rs1".into(),
        cleanup: CleanupStatus::VerifiedStopped,
        reason: reason.map(str::to_owned),
    }
}

fn write_attempt(store: &dyn StorePort, ids: &RunIds, at: &str) {
    let (request, started) = (spawn_request(), started());
    record_open(
        store,
        ids,
        at,
        OpenAction::Open,
        Some((&request, &started, false)),
        Ok("rs1"),
    )
    .unwrap();
    let turn = turn_result("reply text", None);
    record_turn(
        store,
        ids,
        at,
        "t1",
        Ok(&turn),
        &EventCounts::default(),
        None,
    )
    .unwrap();
    record_close(
        store,
        ids,
        at,
        ClosePhase::EndOfRun,
        Some(TreeCloseMode::Drain),
        Some(&closed(None)),
    )
    .unwrap();
}

fn field<'a>(row: &'a StoredRecord, name: &str) -> &'a JsonValue {
    row.fields
        .get(name)
        .unwrap_or_else(|| panic!("row {} has no {name}: {:?}", row.id, row.fields))
}

fn text<'a>(row: &'a StoredRecord, name: &str) -> &'a str {
    match field(row, name) {
        JsonValue::String(value) => value,
        other => panic!("{name} is not a string: {other:?}"),
    }
}

fn by_kind<'a>(rows: &'a [StoredRecord], kind: &str) -> &'a StoredRecord {
    let mut found = rows.iter().filter(|row| text(row, "kind") == kind);
    let row = found.next().unwrap_or_else(|| panic!("no {kind} row"));
    assert!(found.next().is_none(), "two {kind} rows");
    row
}

#[test]
fn run_record_names_verified_outer_bubblewrap_policy() {
    let fixture = Fixture::new();
    let (request, started) = (spawn_request(), started());
    record_open(
        fixture.project(),
        &ids("outer", "attempt"),
        "2026-11-20T00:00:00.000Z",
        OpenAction::Open,
        Some((&request, &started, true)),
        Ok("rpc"),
    )
    .unwrap();
    let rows = fixture.rows();
    let isolation = by_kind(&rows, "isolation");
    assert_eq!(text(isolation, "innerSandbox"), "disabled");
    assert_eq!(
        text(isolation, "innerSandboxReason"),
        "verified_outer_bubblewrap"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn process_group_evidence_requires_verified_cleanup_of_its_runtime() {
    use wefton_execution_ports::process::{ProcessPort, ProcessSpawnRequest, SpawnControls};

    let fixture = Fixture::new();
    let store = fixture.project();
    let ids = ids("s1", "attempt");
    let at = "2026-11-20T00:00:00.000Z";
    let process = wefton_process::tree_supervision::native_tree_supervisor(false);
    let mut started = started();
    let child = process
        .spawn(&ProcessSpawnRequest {
            command: "/bin/sleep".into(),
            argv: vec!["30".into()],
            cwd: fixture._temp.path().into(),
            controls: SpawnControls::none(),
            environment: Default::default(),
            deadline: deadline("group-spawn"),
        })
        .unwrap();
    started.tree = child.tree.clone();
    assert_eq!(
        started.tree.assignment_status,
        AssignmentStatus::NotApplicable
    );
    assert_eq!(
        wefton_process::process_group::live_descendants(&started.tree).unwrap(),
        vec![started.tree.root_pid]
    );
    record_open(
        store,
        &ids,
        at,
        OpenAction::Open,
        Some((&spawn_request(), &started, false)),
        Ok("rs1"),
    )
    .unwrap();
    let record = |done: &CloseResult| {
        record_close(
            store,
            &ids,
            at,
            ClosePhase::EndOfRun,
            Some(TreeCloseMode::Drain),
            Some(done),
        )
        .unwrap();
    };
    let mut unconfirmed = closed(Some("cleanup_unconfirmed"));
    unconfirmed.cleanup = CleanupStatus::CleanupUnconfirmed;
    record(&unconfirmed);
    assert_eq!(
        text(by_kind(&fixture.rows(), "owned-process-tree"), "result"),
        "unverified"
    );

    let proof = process
        .close_tree(&TreeCloseRequest {
            interface_revision: started.tree.interface_revision.clone(),
            schema_version: started.tree.schema_version,
            request_id: "group-close".into(),
            scope: started.tree.scope.clone(),
            reason_code: "test".into(),
            tree: started.tree.clone(),
            mode: TreeCloseMode::Cancel,
            reason: "test".into(),
            deadline: deadline("group-close"),
            cancel_ref: String::new(),
        })
        .unwrap();
    assert_eq!(proof.status, TreeCloseStatus::VerifiedDead);
    assert_eq!(
        proof.verified_scopes,
        vec![started.tree.supervision_ref.clone()]
    );
    assert!(proof.unconfirmed_scopes.is_empty());
    assert!(!std::path::Path::new(&format!("/proc/{}", started.tree.root_pid)).exists());
    let verified = closed(None);
    record(&CloseResult {
        runtime_session_id: "other-session".into(),
        ..verified.clone()
    });
    assert_eq!(
        text(by_kind(&fixture.rows(), "owned-process-tree"), "result"),
        "unverified"
    );
    record(&verified);
    let rows = fixture.rows();
    let tree = by_kind(&rows, "owned-process-tree");
    assert_eq!(text(tree, "result"), "owned");
    assert_eq!(text(tree, "assignmentStatus"), "process_group");
    assert_eq!(text(tree, "reason"), "none");
}

#[test]
fn run_record_real_roundtrip() {
    let fixture = Fixture::new();
    write_attempt(
        fixture.project(),
        &ids("s1", "attempt"),
        "2026-11-20T00:00:00.000Z",
    );
    let rows = fixture.rows();
    assert_eq!(rows.len(), 4);
    let common = [
        "kind",
        "projectId",
        "agentId",
        "runId",
        "sessionId",
        "attemptId",
        "runtimeId",
        "taskIds",
        "at",
        "action",
        "result",
        "reason",
    ];
    for row in &rows {
        for name in common {
            field(row, name);
        }
        let kind = text(row, "kind");
        assert!(row.id.starts_with("r-"), "row id pattern: {}", row.id);
        assert!(row.id.ends_with(&format!("-{kind}")), "{}", row.id);
        assert_eq!(text(row, "projectId"), PROJECT);
        assert_eq!(text(row, "at"), "2026-11-20T00:00:00.000Z");
    }
    let isolation = by_kind(&rows, "isolation");
    assert_eq!(text(isolation, "result"), "started");
    for name in [
        "leaseId",
        "installId",
        "profileRef",
        "spawnRequestId",
        "backendInvocationId",
        "launchVersionRef",
        "effectivePolicyRevision",
        "startedAt",
        "runtimeSessionId",
    ] {
        field(isolation, name);
    }
    assert_eq!(text(isolation, "leaseId"), "lease-fixture");
    let tree = by_kind(&rows, "owned-process-tree");
    assert_eq!(text(tree, "result"), "owned");
    for name in [
        "treeId",
        "rootPid",
        "rootStartIdentity",
        "bootIdentity",
        "ownerEpoch",
        "supervisionMechanism",
        "assignmentStatus",
        "supervisionRef",
        "lifecycleClaimRef",
        "backendInvocationId",
    ] {
        field(tree, name);
    }
    assert_eq!(text(tree, "treeId"), "tree-fixture");
    let rpc = by_kind(&rows, "native-rpc");
    assert_eq!(text(rpc, "result"), "completed");
    for name in [
        "turnId",
        "runtimeSessionId",
        "requestMessageIds",
        "status",
        "ok",
        "durationMs",
        "exitCode",
        "osErrorCode",
        "turnCleanup",
        "events",
    ] {
        field(rpc, name);
    }
    let cleanup = by_kind(&rows, "cleanup");
    assert_eq!(text(cleanup, "result"), "verified_stopped");
    assert_eq!(text(cleanup, "phase"), "end_of_run");
    assert_eq!(text(cleanup, "mode"), "drain");
    assert_eq!(text(cleanup, "treeId"), "tree-fixture");
}

#[test]
fn run_record_rows_hold_no_secret_text() {
    let fixture = Fixture::new();
    let store = fixture.project();
    let run = ids("s1", "attempt");
    let (request, started) = (spawn_request(), started());
    let mut turn = turn_result(SECRET, Some(SECRET));
    turn.os_error_code = Some(SECRET.into());
    let refusal = WeftonError {
        code: ErrorCode::Conflict,
        message: SECRET.into(),
        details: [("reason".into(), JsonValue::String(SECRET.into()))].into(),
    };
    record_open(
        store,
        &run,
        "2026-11-20T00:00:00.000Z",
        OpenAction::Open,
        Some((&request, &started, false)),
        Err(&refusal),
    )
    .unwrap();
    record_turn(
        store,
        &run,
        "2026-11-20T00:00:00.000Z",
        "t1",
        Ok(&turn),
        &EventCounts::default(),
        None,
    )
    .unwrap();
    record_close(
        store,
        &run,
        "2026-11-20T00:00:00.000Z",
        ClosePhase::EndOfRun,
        Some(TreeCloseMode::Drain),
        Some(&closed(Some(SECRET))),
    )
    .unwrap();
    let other = ids("s1", "attempt-two");
    record_turn(
        store,
        &other,
        "2026-11-20T00:00:01.000Z",
        "t2",
        Err(&refusal),
        &EventCounts::default(),
        None,
    )
    .unwrap();
    let rows = fixture.rows();
    assert_eq!(rows.len(), 5);
    for row in &rows {
        assert!(
            !format!("{:?}", row.fields).contains(SECRET),
            "secret text stored in {}",
            row.id
        );
    }
    assert_eq!(
        text(by_kind(&rows[..], "isolation"), "reason"),
        "unspecified"
    );
    let attempt_rpc = rows
        .iter()
        .find(|row| text(row, "kind") == "native-rpc" && text(row, "attemptId") == "attempt")
        .unwrap();
    assert_eq!(text(attempt_rpc, "reason"), "unspecified");
    let other_rpc = rows
        .iter()
        .find(|row| text(row, "attemptId") == "attempt-two")
        .unwrap();
    assert_eq!(text(other_rpc, "reason"), "unspecified");
    assert_eq!(text(by_kind(&rows[..], "cleanup"), "reason"), "unspecified");
}

#[test]
fn run_record_is_bounded() {
    let fixture = Fixture::new();
    let store = fixture.project();
    write_attempt(store, &ids("s-other", "only"), "2026-11-19T00:00:00.000Z");
    for index in 0..12 {
        write_attempt(
            store,
            &ids("s1", &format!("attempt-{index:02}")),
            &format!("2026-11-20T00:00:{index:02}.000Z"),
        );
    }
    let rows = fixture.rows();
    let mut kept = std::collections::BTreeMap::<String, usize>::new();
    for row in rows.iter().filter(|row| text(row, "sessionId") == "s1") {
        *kept.entry(text(row, "attemptId").to_string()).or_default() += 1;
    }
    let expected: Vec<String> = (4..12).map(|index| format!("attempt-{index:02}")).collect();
    assert_eq!(kept.keys().cloned().collect::<Vec<_>>(), expected);
    assert!(kept.values().all(|count| *count <= 4), "{kept:?}");
    for row in &rows {
        assert!(
            serde_json::to_string(&to_serde(&JsonValue::Object(row.fields.clone())))
                .unwrap()
                .len()
                < 4096,
            "row {} is too large",
            row.id
        );
    }
    let untouched = rows
        .iter()
        .filter(|row| text(row, "sessionId") == "s-other")
        .count();
    assert_eq!(untouched, 4, "another session is not pruned");
}

#[test]
fn run_record_replace_same_attempt() {
    let fixture = Fixture::new();
    let store = fixture.project();
    let run = ids("s1", "attempt");
    record_close(
        store,
        &run,
        "2026-11-20T00:00:00.000Z",
        ClosePhase::AbandonedLaunch,
        None,
        None,
    )
    .unwrap();
    let first = fixture.rows();
    assert_eq!(first.len(), 1);
    assert_eq!(text(&first[0], "result"), "not_closed");
    record_close(
        store,
        &run,
        "2026-11-20T00:00:05.000Z",
        ClosePhase::EndOfRun,
        Some(TreeCloseMode::Drain),
        Some(&closed(None)),
    )
    .unwrap();
    let second = fixture.rows();
    assert_eq!(second.len(), 1, "same attempt and kind: one row");
    assert_eq!(second[0].id, first[0].id);
    assert!(second[0].version > first[0].version);
    assert_eq!(text(&second[0], "result"), "verified_stopped");
    assert_eq!(text(&second[0], "at"), "2026-11-20T00:00:05.000Z");
}

#[test]
fn run_record_collection_routes_to_project_store() {
    let fixture = Fixture::new();
    let record = InsertRecord {
        id: "r-probe".into(),
        fields: [("kind".into(), JsonValue::String("probe".into()))].into(),
    };
    assert!(
        fixture.state.store().insert(COLLECTION, &record).is_err(),
        "the global store does not take the run record collection"
    );
    fixture.project().insert(COLLECTION, &record).unwrap();
    assert_eq!(fixture.rows().len(), 1);
}

fn to_serde(value: &JsonValue) -> serde_json::Value {
    match value {
        JsonValue::Null => serde_json::Value::Null,
        JsonValue::Bool(flag) => serde_json::Value::Bool(*flag),
        JsonValue::Number(JsonNumber::Unsigned(number)) => (*number).into(),
        JsonValue::Number(JsonNumber::Signed(number)) => (*number).into(),
        JsonValue::Number(JsonNumber::Float(number)) => serde_json::json!(*number),
        JsonValue::String(text) => serde_json::Value::String(text.clone()),
        JsonValue::Array(items) => items.iter().map(to_serde).collect(),
        JsonValue::Object(map) => map
            .iter()
            .map(|(key, item)| (key.clone(), to_serde(item)))
            .collect(),
    }
}

#[test]
fn run_record_rows_with_max_length_ids_stay_under_4kib() {
    for filler in ['x', '"'] {
        let fixture = Fixture::new();
        let store = fixture.project();
        let long = |index: usize| {
            let mut id = format!("{index:02}-");
            id.extend(std::iter::repeat_n(filler, 253));
            id
        };
        let mut run = ids("s1", "attempt");
        run.task_ids = (0..16).map(long).collect();
        let (request, started) = (spawn_request(), started());
        record_open(
            store,
            &run,
            "2026-11-20T00:00:00.000Z",
            OpenAction::Open,
            Some((&request, &started, false)),
            Ok("rs1"),
        )
        .unwrap();
        let mut turn = turn_result("reply text", None);
        turn.request_message_ids = (0..16).map(long).collect();
        record_turn(
            store,
            &run,
            "2026-11-20T00:00:00.000Z",
            "t1",
            Ok(&turn),
            &EventCounts::default(),
            None,
        )
        .unwrap();
        record_close(
            store,
            &run,
            "2026-11-20T00:00:00.000Z",
            ClosePhase::EndOfRun,
            Some(TreeCloseMode::Drain),
            Some(&closed(None)),
        )
        .unwrap();
        let rows = fixture.rows();
        assert_eq!(rows.len(), 4);
        for row in &rows {
            let json =
                serde_json::to_string(&to_serde(&JsonValue::Object(row.fields.clone()))).unwrap();
            assert!(json.len() < 4096, "row {} is {} bytes", row.id, json.len());
        }
        let rpc = by_kind(&rows[..], "native-rpc");
        assert_eq!(text(rpc, "result"), "completed", "the row keeps its result");
        assert_eq!(text(rpc, "turnId"), "t1");
        for row in &rows {
            assert_eq!(row.fields.get("truncated"), Some(&JsonValue::Bool(true)));
            assert_eq!(unsigned_field(row, "taskIdsTotal"), 16, "{}", row.id);
            let kept = list_field(row, "taskIds");
            assert!(!kept.is_empty() && kept.len() <= 16, "{}", row.id);
            for (index, id) in kept.iter().enumerate() {
                assert_eq!(*id, long(index).chars().take(96).collect::<String>());
            }
        }
        assert_eq!(unsigned_field(rpc, "requestMessageIdsTotal"), 16);
        let kept = list_field(rpc, "requestMessageIds");
        assert!(!kept.is_empty() && kept.len() <= 16);
        for (index, id) in kept.iter().enumerate() {
            assert_eq!(*id, long(index).chars().take(96).collect::<String>());
        }
    }
}

fn unsigned_field(row: &StoredRecord, name: &str) -> u64 {
    match row.fields.get(name) {
        Some(JsonValue::Number(JsonNumber::Unsigned(number))) => *number,
        other => panic!("field {name} is not an unsigned number: {other:?}"),
    }
}

fn list_field<'a>(row: &'a StoredRecord, name: &str) -> Vec<&'a str> {
    match row.fields.get(name) {
        Some(JsonValue::Array(items)) => items
            .iter()
            .map(|item| match item {
                JsonValue::String(value) => value.as_str(),
                other => panic!("list {name} holds a non-string: {other:?}"),
            })
            .collect(),
        other => panic!("field {name} is not a list: {other:?}"),
    }
}

#[test]
fn run_record_marks_lists_cut_at_sixteen() {
    let fixture = Fixture::new();
    let store = fixture.project();
    let mut run = ids("s1", "attempt");
    run.task_ids = (0..20).map(|index| format!("task-{index}")).collect();
    let mut turn = turn_result("reply text", None);
    turn.request_message_ids = (0..18).map(|index| format!("msg-{index}")).collect();
    record_turn(
        store,
        &run,
        "2026-11-20T00:00:00.000Z",
        "t1",
        Ok(&turn),
        &EventCounts::default(),
        None,
    )
    .unwrap();
    let rows = fixture.rows();
    let rpc = by_kind(&rows[..], "native-rpc");
    assert_eq!(rpc.fields.get("truncated"), Some(&JsonValue::Bool(true)));
    assert_eq!(unsigned_field(rpc, "taskIdsTotal"), 20);
    assert_eq!(unsigned_field(rpc, "requestMessageIdsTotal"), 18);
    let tasks = list_field(rpc, "taskIds");
    assert_eq!(tasks.len(), 16);
    assert_eq!((tasks[0], tasks[15]), ("task-0", "task-15"));
    assert_eq!(list_field(rpc, "requestMessageIds").len(), 16);
}

#[test]
fn run_record_untouched_rows_carry_no_marker() {
    let fixture = Fixture::new();
    write_attempt(
        fixture.project(),
        &ids("s1", "attempt"),
        "2026-11-20T00:00:00.000Z",
    );
    for row in fixture.rows() {
        assert!(!row.fields.contains_key("truncated"), "{}", row.id);
        assert!(!row.fields.contains_key("taskIdsTotal"), "{}", row.id);
        assert!(
            !row.fields.contains_key("requestMessageIdsTotal"),
            "{}",
            row.id
        );
    }
}

#[test]
fn cleanup_joins_the_selected_host_attempt_instead_of_the_dispatch_run() {
    let fixture = Fixture::new();
    let mut first = work();
    first.run_id = "run-host-06".into();
    first.attempt_id = "attempt-06".into();
    let mut second = first.clone();
    second.run_id = "run-ask-07".into();
    second.attempt_id = "attempt-07".into();
    write_attempt(
        fixture.project(),
        &RunIds::from_work(&first),
        "2026-11-20T00:00:06.000Z",
    );
    write_attempt(
        fixture.project(),
        &RunIds::from_work(&second),
        "2026-11-20T00:00:07.000Z",
    );
    let rows = fixture.rows();
    assert!(
        !rows
            .iter()
            .any(|row| text(row, "runId") == "run-dispatch-05")
    );
    let selected = rows
        .iter()
        .find(|row| text(row, "kind") == "owned-process-tree" && text(row, "runId") == first.run_id)
        .unwrap();
    assert_eq!(text(selected, "result"), "owned");
    let joins: Vec<_> = rows
        .iter()
        .filter(|row| {
            text(row, "kind") == "cleanup"
                && [
                    "projectId",
                    "agentId",
                    "runId",
                    "sessionId",
                    "attemptId",
                    "treeId",
                ]
                .iter()
                .all(|key| field(row, key) == field(selected, key))
        })
        .collect();
    let [closed] = joins.as_slice() else {
        panic!("expected one cleanup row for the selected host attempt");
    };
    assert_eq!(text(closed, "result"), "verified_stopped");
}

#[test]
fn run_record_multibyte_strings_with_empty_lists_stay_under_4kib() {
    let fixture = Fixture::new();
    let store = fixture.project();
    let four_byte_256: String = std::iter::repeat_n('🦀', 256).collect();
    let mut run = ids("s1", "attempt");
    run.project_id = four_byte_256.clone();
    run.agent_id = four_byte_256.clone();
    run.run_id = four_byte_256.clone();
    run.session_id = four_byte_256.clone();
    run.attempt_id = four_byte_256.clone();
    run.runtime_id = four_byte_256.clone();
    run.task_ids.clear();

    let (mut request, mut started) = (spawn_request(), started());
    request.lease.lease_id = four_byte_256.clone();
    request.lease.install_id = four_byte_256.clone();
    request.profile_ref = four_byte_256.clone();
    request.request_id = four_byte_256.clone();
    started.tree.backend_invocation_id = four_byte_256.clone();
    started.tree.launch_version_ref = four_byte_256.clone();
    started.tree.tree_id = four_byte_256.clone();
    started.tree.root_start_identity = four_byte_256.clone();
    started.tree.boot_identity = four_byte_256.clone();

    record_open(
        store,
        &run,
        &four_byte_256,
        OpenAction::Open,
        Some((&request, &started, false)),
        Ok(&four_byte_256),
    )
    .unwrap();

    let mut boundary_run = ids("s-boundary", "attempt-boundary");
    let three_byte_95: String = std::iter::repeat_n('ह', 95).collect();
    boundary_run.project_id = three_byte_95.clone();
    boundary_run.agent_id = three_byte_95.clone();
    boundary_run.run_id = three_byte_95.clone();
    boundary_run.session_id = three_byte_95.clone();
    boundary_run.attempt_id = three_byte_95.clone();
    boundary_run.runtime_id = three_byte_95.clone();
    boundary_run.task_ids.clear();
    let (mut breq, mut bstart) = (spawn_request(), started.clone());
    breq.lease.lease_id = three_byte_95.clone();
    breq.lease.install_id = three_byte_95.clone();
    breq.profile_ref = three_byte_95.clone();
    breq.request_id = three_byte_95.clone();
    bstart.tree.backend_invocation_id = three_byte_95.clone();
    bstart.tree.launch_version_ref = three_byte_95.clone();
    bstart.tree.tree_id = three_byte_95.clone();
    bstart.tree.root_start_identity = three_byte_95.clone();
    bstart.tree.boot_identity = three_byte_95.clone();
    bstart.tree.supervision_ref = three_byte_95.clone();
    bstart.tree.lifecycle_claim_ref = three_byte_95.clone();
    record_open(
        store,
        &boundary_run,
        &three_byte_95,
        OpenAction::Open,
        Some((&breq, &bstart, false)),
        Ok(&three_byte_95),
    )
    .unwrap();

    let rows = fixture.rows();
    assert_eq!(rows.len(), 4);
    for row in &rows {
        let json =
            serde_json::to_string(&to_serde(&JsonValue::Object(row.fields.clone()))).unwrap();
        assert!(json.len() < 4096, "row {} is {} bytes", row.id, json.len());
        assert_eq!(row.fields.get("truncated"), Some(&JsonValue::Bool(true)));
        assert!(matches!(
            text(row, "kind"),
            "isolation" | "owned-process-tree"
        ));
    }
}
