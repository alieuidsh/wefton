//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;
use std::time::{Duration, SystemTime};
use wefton_agents::leadership::{
    LeaderLifecycle, acquire_leadership, leadership, release_leadership,
};
use wefton_agents::lease_store::{default_lease_ttl_ms, lease_store};
use wefton_contracts::platform_records::{
    ClockEvidence, PlatformDeadline, PlatformScope, interface_revision, schema_version,
};
use wefton_contracts::platform_recovery_records::{
    LifecycleEvent, LifecycleEventKind, RecoveryFlushRequest, RecoveryFlushStatus,
};
use wefton_contracts::platform_tree_records::LifecycleClaimStatus;
use wefton_feature_ports::lifecycle::{
    LifecycleClaimAcquireRequest, LifecycleClaimReleaseRequest, LifecycleService,
};
use wefton_feature_ports::recovery::RecoveryService;
use wefton_foundation::core_error::ErrorCode;

const PROJECT: &str = "project_a17c0100112233445566778899aabbcc";
const LEADER: &str = "agent_a17c0100112233445566778899aabb01";
const WORKER: &str = "agent_a17c0100112233445566778899aabb02";
const ACTOR: &str = "human:hsvc01op";

fn seed_leader(h: &harness::Prod) {
    h.seed_session_host(PROJECT, LEADER, WORKER);
}

#[test]
fn installed_recovery_provider_flushes_durably_through_message_recovery() {
    let h = harness::Prod::new();
    seed_leader(&h);
    let _ = h
        .state_inputs()
        .state
        .project_store(PROJECT)
        .expect("project store");
    let handles = h.handles();
    let execution = h.execution_inputs();
    let mut scope = execution.platform_scope.clone();
    scope.project_id = Some(PROJECT.into());

    let flush_req = RecoveryFlushRequest {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "hsvc01-flush-1".into(),
        scope: scope.clone(),
        reason_code: "quiesce".into(),
        event_id: "ev-flush-1".into(),
        owner_epoch: 1,
        work_ids: vec!["work-hsvc01".into()],
        stop_intent_revision: 1,
        notice_deadline: None,
        deadline: PlatformDeadline {
            operation_id: "op-flush-1".into(),
            phase: "flush".into(),
            remaining_ms: 5_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Verified,
        },
        cancel_ref: "cancel-flush-1".into(),
    };
    let flushed = handles
        .flush(&flush_req)
        .expect("BoundRecoveryProvider delegates to MessageRecovery::flush_journal");
    assert!(matches!(
        flushed.status,
        RecoveryFlushStatus::Durable | RecoveryFlushStatus::Pending
    ));
    assert_eq!(flushed.request_id, "hsvc01-flush-1");
}

#[test]
fn installed_leader_acquire_registers_real_tree_and_release_deregisters_cleanly() {
    let h = harness::Prod::new();
    seed_leader(&h);
    let state = h.state_inputs().state.clone();
    let execution = h.execution_inputs();
    let handles = h.handles();
    let mut scope = execution.platform_scope.clone();
    scope.project_id = Some(PROJECT.into());

    let ttl = Duration::from_millis(default_lease_ttl_ms());
    let leases = lease_store(state.clone(), ttl).expect("lease store");
    let lc = LeaderLifecycle::new(
        handles.clone(),
        execution.clock.clone(),
        execution.runner_host.clone(),
        execution.platform_scope.clone(),
    );
    let svc = leadership(state.clone(), leases).with_lifecycle(lc);
    let now = SystemTime::now();

    let lease = acquire_leadership(&svc, PROJECT, LEADER, ACTOR, ttl, now)
        .expect("leader acquire registers valid tree with real supervisor");
    assert_eq!(lease.epoch, 1);

    // Real supervisor durable tree registry must contain the live leader tree with real PID, boot id,
    // and a kernel-verifiable root_start_identity that probes AliveMatch!
    let registered = handles
        .list_registered_trees(&scope)
        .expect("list registered trees");
    assert_eq!(registered.len(), 1);
    assert_eq!(registered[0].tree_id, format!("leader:{PROJECT}"));
    assert_eq!(registered[0].root_pid, std::process::id());
    assert!(!registered[0].boot_identity.is_empty());
    assert!(!registered[0].lifecycle_claim_ref.is_empty());
    let liveness = handles
        .liveness(
            &wefton_contracts::platform_tree_records::TreeLivenessRequest {
                interface_revision: interface_revision(),
                schema_version: schema_version(),
                request_id: "hsvc01-leader-live".into(),
                scope: scope.clone(),
                reason_code: "leader_liveness_probe".into(),
                tree: registered[0].clone(),
                fresh: true,
                deadline: PlatformDeadline {
                    operation_id: "hsvc01-leader-live".into(),
                    phase: "liveness".into(),
                    remaining_ms: 2_000,
                    absolute_not_after_utc: None,
                    clock_evidence: ClockEvidence::Verified,
                },
            },
        )
        .expect("probe leader liveness");
    assert_eq!(
        liveness.status,
        wefton_contracts::platform_tree_records::TreeLivenessStatus::AliveMatch,
        "leader tree start identity must be verifiable as AliveMatch by the real supervisor"
    );

    // A second concurrent leadership instance on the same project is refused while held.
    let leases2 = lease_store(state.clone(), ttl).expect("lease store 2");
    let lc2 = LeaderLifecycle::new(
        handles.clone(),
        execution.clock.clone(),
        execution.runner_host.clone(),
        execution.platform_scope.clone(),
    );
    let svc2 = leadership(state, leases2).with_lifecycle(lc2);
    let conflict = acquire_leadership(&svc2, PROJECT, LEADER, ACTOR, ttl, now).unwrap_err();
    assert_eq!(conflict.code, ErrorCode::Conflict);

    // Releasing leadership deregisters the tree and frees the claim so a subsequent acquire succeeds.
    let leader_actor = format!("agent:{LEADER}");
    release_leadership(&svc, PROJECT, &leader_actor, now)
        .expect("leader release deregisters tree and releases claim");
    assert!(
        handles
            .list_registered_trees(&scope)
            .expect("list after release")
            .is_empty()
    );

    let reacquired = acquire_leadership(&svc2, PROJECT, LEADER, ACTOR, ttl, now)
        .expect("second leader acquire succeeds after release");
    assert_eq!(reacquired.epoch, 2);
    assert_eq!(
        handles
            .list_registered_trees(&scope)
            .expect("list after reacquire")
            .len(),
        1
    );
}

#[test]
fn installed_supervisor_quiesce_and_claim_fencing_work_end_to_end() {
    let h = harness::Prod::new();
    seed_leader(&h);
    let _ = h
        .state_inputs()
        .state
        .project_store(PROJECT)
        .expect("project store");
    let handles = h.handles();
    let execution = h.execution_inputs();
    let mut scope = execution.platform_scope.clone();
    scope.project_id = Some(PROJECT.into());

    let resource = format!("session:{PROJECT}:worker-1");
    let epoch0 = handles
        .current_claim_epoch(&scope, &resource)
        .expect("initial claim epoch");
    assert_eq!(epoch0, 0);

    let req1 = LifecycleClaimAcquireRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "hsvc01-claim-1".into(),
        scope: scope.clone(),
        reason_code: "session_run".into(),
        operation_id: "op-claim-1".into(),
        requester_identity: "worker-1".into(),
        deadline: PlatformDeadline {
            operation_id: "op-claim-1".into(),
            phase: "acquire".into(),
            remaining_ms: 5_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Verified,
        },
        data_dir_identity: scope.data_dir_identity.clone(),
        owner_identity: "worker-1".into(),
        owner_epoch: 1,
        expected_fencing_revision: epoch0,
        resource_identity: resource.clone(),
    };
    let acquired = handles.acquire_claim(&req1).expect("acquire claim");
    assert_eq!(acquired.status, LifecycleClaimStatus::Acquired);
    let claim = acquired.claim.expect("claim payload");

    // Concurrent second acquire for the same session resource is Busy.
    let busy = handles.acquire_claim(&req1).expect("concurrent acquire");
    assert_eq!(busy.status, LifecycleClaimStatus::Busy);

    // Release and re-acquire with updated epoch succeeds.
    let release = LifecycleClaimReleaseRequest {
        interface_revision: claim.interface_revision.clone(),
        schema_version: claim.schema_version,
        request_id: "hsvc01-rel-1".into(),
        scope: scope.clone(),
        reason_code: "session_done".into(),
        operation_id: "op-rel-1".into(),
        requester_identity: claim.owner_identity.clone(),
        deadline: PlatformDeadline {
            operation_id: "op-rel-1".into(),
            phase: "release".into(),
            remaining_ms: 5_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Verified,
        },
        data_dir_identity: claim.data_dir_identity.clone(),
        owner_identity: claim.owner_identity.clone(),
        owner_epoch: claim.owner_epoch,
        fencing_revision: claim.fencing_revision,
        resource_identity: claim.resource_identity.clone(),
        claim_ref: claim.claim_ref.clone(),
    };
    assert_eq!(
        handles.release_claim(&release).expect("release").status,
        LifecycleClaimStatus::Released
    );

    // Persist stop intent and run quiesce through real composed Supervisor -> BoundRecoveryProvider.
    let rev = handles
        .persist_stop_intent(&scope, "session_stop")
        .expect("persist stop intent");
    assert_eq!(rev, 1);
    let event = LifecycleEvent {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "hsvc01-quiesce-1".into(),
        scope: PlatformScope {
            project_id: Some(PROJECT.into()),
            ..scope
        },
        reason_code: "session_stop".into(),
        event_id: "ev-quiesce-1".into(),
        event_sequence: rev,
        boot_identity: execution.clock.boot_identity().expect("boot id"),
        login_session_identity: execution.platform_scope.user_identity.clone(),
        event: LifecycleEventKind::IntentionalStop,
        observed_at: execution.clock.now(),
        notice_deadline: None,
        clock_evidence: ClockEvidence::Verified,
        stop_intent_revision: rev,
        relaunch_attempt_ledger_ref: None,
    };
    let (flush, closed) = handles.quiesce(&event).expect("quiesce succeeds");
    assert!(matches!(
        flush.status,
        RecoveryFlushStatus::Durable | RecoveryFlushStatus::Pending
    ));
    assert_eq!(flush.request_id, "hsvc01-quiesce-1");
    assert!(closed.is_empty());
}

#[test]
fn installed_relaunch_ledger_persists_attempts_and_enforces_spacing_and_cap_in_sqlite() {
    use wefton_contracts::platform_recovery_records::{
        RelaunchAdmissionStatus, RelaunchAttemptRecord,
    };
    use wefton_contracts::platform_tree_records::LifecycleClaim;
    use wefton_lifecycle::relaunch_ledger::{RelaunchPolicy, attempts, summary};
    use wefton_lifecycle::supervisor;

    let h = harness::Prod::new();
    seed_leader(&h);
    let execution = h.execution_inputs();
    let mut scope = execution.platform_scope.clone();
    scope.project_id = Some(PROJECT.into());
    let boot = execution.clock.boot_identity().expect("real boot id");
    let (sup, ledger) = wefton::app_entry::host_service_ipc::build_supervisor(
        h.state_inputs(),
        execution,
        &h.handles(),
    );
    let policy = RelaunchPolicy {
        count: 2,
        window_ms: 600_000,
        spacing_ms: 10_000,
    };
    let base = SystemTime::now();
    let mk = |id: &str, offset_secs: u64| RelaunchAttemptRecord {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: format!("req-{id}"),
        scope: scope.clone(),
        reason_code: "crash".into(),
        attempt_id: id.into(),
        started_at_utc: base + Duration::from_secs(offset_secs),
        boot_identity: boot.clone(),
        owner_epoch: 1,
        admission_status: RelaunchAdmissionStatus::Unconfirmed,
        ledger_revision: 0,
    };

    // Fabricated unheld claim must be refused by supervisor::admit_relaunch_with_policy!
    let fake_claim = LifecycleClaim {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "req-fake".into(),
        scope: scope.clone(),
        reason_code: "relaunch".into(),
        data_dir_identity: scope.data_dir_identity.clone(),
        owner_identity: "host-svc".into(),
        owner_epoch: 1,
        fencing_revision: 1,
        resource_identity: "host-svc".into(),
        claim_ref: "i04-fabricated-1".into(),
    };
    let fake_err =
        supervisor::admit_relaunch_with_policy(&sup, &policy, &mk("att-fake", 0), &fake_claim)
            .unwrap_err();
    assert_eq!(fake_err.code, ErrorCode::Forbidden);

    // Acquire a real held claim through the real Supervisor before admitting relaunches.
    let real_claim = sup
        .acquire_claim(&LifecycleClaimAcquireRequest {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "req-real-claim".into(),
            scope: scope.clone(),
            reason_code: "relaunch".into(),
            operation_id: "op-real-claim".into(),
            requester_identity: "host-svc".into(),
            deadline: PlatformDeadline {
                operation_id: "op-real-claim".into(),
                phase: "acquire".into(),
                remaining_ms: 5_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Verified,
            },
            data_dir_identity: scope.data_dir_identity.clone(),
            owner_identity: "host-svc".into(),
            owner_epoch: 1,
            expected_fencing_revision: 0,
            resource_identity: format!("host-svc:{PROJECT}"),
        })
        .expect("acquire real claim")
        .claim
        .expect("claim payload");

    let r1 = supervisor::admit_relaunch_with_policy(&sup, &policy, &mk("att-1", 0), &real_claim)
        .expect("admit 1");
    assert_eq!(r1.status, RelaunchAdmissionStatus::Admitted);
    let r_soon =
        supervisor::admit_relaunch_with_policy(&sup, &policy, &mk("att-soon", 2), &real_claim)
            .expect("spacing");
    assert_eq!(r_soon.status, RelaunchAdmissionStatus::Ineligible);
    let r2 = supervisor::admit_relaunch_with_policy(&sup, &policy, &mk("att-2", 15), &real_claim)
        .expect("admit 2");
    assert_eq!(r2.status, RelaunchAdmissionStatus::Admitted);
    let r3 = supervisor::admit_relaunch_with_policy(&sup, &policy, &mk("att-3", 30), &real_claim)
        .expect("cap");
    assert_eq!(r3.status, RelaunchAdmissionStatus::Exhausted);

    let persisted = attempts(&ledger, &scope).expect("read attempts from sqlite");
    assert_eq!(persisted.len(), 2);
    let sum = summary(&ledger, &scope).expect("summary");
    assert_eq!(sum.admitted_attempts, 2);
    assert_eq!(sum.latest_revision, 2);
}

#[test]
fn installed_two_owner_real_sqlite_session_claim_refusal_release_and_reacquire() {
    use wefton_contracts::platform_tree_records::{
        AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeRegistrationStatus,
    };
    let h = harness::Prod::new();
    seed_leader(&h);
    let execution = h.execution_inputs();
    let mut scope = execution.platform_scope.clone();
    scope.project_id = Some(PROJECT.into());
    let boot = execution.clock.boot_identity().expect("real boot id");
    let pid = execution.runner_host.self_pid().expect("self pid");
    let start_id = execution
        .runner_host
        .owner_start_identity(pid)
        .expect("start id")
        .expect("non-empty start id");

    // Two distinct Supervisor instances sharing the same real SQLite DB and OS file locks.
    let (sup1, _) = wefton::app_entry::host_service_ipc::build_supervisor(
        h.state_inputs(),
        execution,
        &h.handles(),
    );
    let (sup2, _) = wefton::app_entry::host_service_ipc::build_supervisor(
        h.state_inputs(),
        execution,
        &h.handles(),
    );
    let resource = format!("session:{PROJECT}:{WORKER}");
    let req = |owner: &str, epoch: u64, expected: u64| LifecycleClaimAcquireRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: format!("req-{owner}-{epoch}"),
        scope: scope.clone(),
        reason_code: "session_run".into(),
        operation_id: format!("op-{owner}-{epoch}"),
        requester_identity: owner.into(),
        deadline: PlatformDeadline {
            operation_id: format!("op-{owner}-{epoch}"),
            phase: "acquire".into(),
            remaining_ms: 500,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Verified,
        },
        data_dir_identity: scope.data_dir_identity.clone(),
        owner_identity: owner.into(),
        owner_epoch: epoch,
        expected_fencing_revision: expected,
        resource_identity: resource.clone(),
    };

    // Owner 1 acquires epoch 1 and registers a real tree.
    let c1 = sup1
        .acquire_claim(&req("owner-1", 1, 0))
        .expect("owner 1 acquire")
        .claim
        .expect("c1");
    assert_eq!(c1.fencing_revision, 1);
    let tree1 = ProcessTreeIdentity {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "req-two-owner-t1".into(),
        scope: scope.clone(),
        reason_code: "session_run".into(),
        tree_id: format!("session:{PROJECT}:{WORKER}"),
        work_identity_ref: "work:run-two-owner/att-1".into(),
        owner_epoch: 1,
        boot_identity: boot.clone(),
        root_pid: pid,
        root_start_identity: start_id.clone(),
        supervision_ref: format!("session:{PROJECT}:{WORKER}:{pid}"),
        supervision_mechanism: SupervisionMechanism::ProcessGroup,
        assignment_status: AssignmentStatus::NotApplicable,
        mechanism_evidence_ref: format!("session:{PROJECT}:{WORKER}:{pid}"),
        lifecycle_claim_ref: c1.claim_ref.clone(),
        backend_invocation_id: "inv-1".into(),
        launch_version_ref: "v1".into(),
        created_at: SystemTime::now(),
        last_verified_at: SystemTime::now(),
    };
    assert_eq!(
        sup1.register_tree(&tree1).expect("register t1").status,
        TreeRegistrationStatus::Registered
    );

    // Owner 2 (separate Supervisor over same real SQLite + advisory lock file) is refused Busy!
    let busy = sup2
        .acquire_claim(&req("owner-2", 2, 1))
        .expect("concurrent acquire returns Busy");
    assert_eq!(busy.status, LifecycleClaimStatus::Busy);
    assert!(busy.claim.is_none());

    // Owner 1 cannot release while live tree remains registered.
    let release_c1 = LifecycleClaimReleaseRequest {
        interface_revision: c1.interface_revision.clone(),
        schema_version: c1.schema_version,
        request_id: "rel-c1".into(),
        scope: scope.clone(),
        reason_code: "done".into(),
        operation_id: "op-rel-c1".into(),
        requester_identity: c1.owner_identity.clone(),
        deadline: PlatformDeadline {
            operation_id: "op-rel-c1".into(),
            phase: "release".into(),
            remaining_ms: 5_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Verified,
        },
        data_dir_identity: c1.data_dir_identity.clone(),
        owner_identity: c1.owner_identity.clone(),
        owner_epoch: c1.owner_epoch,
        fencing_revision: c1.fencing_revision,
        resource_identity: c1.resource_identity.clone(),
        claim_ref: c1.claim_ref.clone(),
    };
    assert_eq!(
        sup1.release_claim(&release_c1).unwrap_err().code,
        ErrorCode::Conflict
    );

    // Owner 1 deregisters & releases; Owner 2 now reacquires epoch 2 from real SQLite and registers!
    assert!(sup1.deregister_tree(&tree1).expect("deregister t1"));
    assert_eq!(
        sup1.release_claim(&release_c1).expect("release c1").status,
        LifecycleClaimStatus::Released
    );
    let epoch_after = sup2
        .current_claim_epoch(&scope, &resource)
        .expect("read epoch from sqlite");
    assert_eq!(epoch_after, 1);
    let c2 = sup2
        .acquire_claim(&req("owner-2", 2, epoch_after))
        .expect("owner 2 reacquire")
        .claim
        .expect("c2");
    assert_eq!(c2.fencing_revision, 2);
    let mut tree2 = tree1;
    tree2.owner_epoch = 2;
    tree2.lifecycle_claim_ref = c2.claim_ref.clone();
    assert_eq!(
        sup2.register_tree(&tree2).expect("register t2").status,
        TreeRegistrationStatus::Registered
    );
    assert!(sup2.deregister_tree(&tree2).expect("deregister t2"));
}

#[test]
fn overall_p1_3_and_p1_4_installed_session_stop_cleans_cross_process_production_group() {
    use std::collections::BTreeMap;
    use std::io::BufRead;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::UNIX_EPOCH;
    use wefton_contracts::platform_tree_records::{
        AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism,
    };
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_state_ports::store::InsertRecord;

    let h = harness::Prod::new();
    seed_leader(&h);
    let data_dir = h.state_inputs().data_dir.clone();
    let handles = h.handles();
    let exec = h.execution_inputs();
    let mut scope = exec.platform_scope.clone();
    scope.project_id = Some(PROJECT.into());
    let boot = exec.clock.boot_identity().unwrap();

    // Spawn a real external process group (leader + descendant sleep) simulating a live runtime
    // whose outer `wefton session run` host process already died and was reaped.
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", "sleep 300 & echo $!; wait"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);
    let mut group = RuntimeGroup::new(cmd.spawn().expect("spawn live runtime process group"));
    let runtime = &mut group.child;
    let runtime_pid = runtime.id();
    let mut reader = std::io::BufReader::new(runtime.stdout.take().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let desc_pid: u32 = line.trim().parse().expect("descendant pid");
    let stat = std::fs::read_to_string(format!("/proc/{runtime_pid}/stat")).unwrap();
    let ticks = stat
        .rsplit_once(')')
        .unwrap()
        .1
        .split_whitespace()
        .nth(19)
        .unwrap()
        .to_string();

    let run_id = "run-r3-cross-1";
    let resource = format!("session:{PROJECT}:{WORKER}");
    let claim = handles
        .acquire_claim(&LifecycleClaimAcquireRequest {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "req-r3-sess".into(),
            scope: scope.clone(),
            reason_code: "session_run".into(),
            operation_id: "op-r3-sess".into(),
            requester_identity: WORKER.into(),
            deadline: PlatformDeadline {
                operation_id: "op-r3-sess".into(),
                phase: "acquire".into(),
                remaining_ms: 5_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Verified,
            },
            data_dir_identity: scope.data_dir_identity.clone(),
            owner_identity: WORKER.into(),
            owner_epoch: 1,
            expected_fencing_revision: 0,
            resource_identity: resource,
        })
        .unwrap()
        .claim
        .unwrap();
    let tree_id = format!("process-group:{boot}:{runtime_pid}:{ticks}");
    let tree = ProcessTreeIdentity {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "req-r3-tree".into(),
        scope: scope.clone(),
        reason_code: "spawn".into(),
        tree_id: tree_id.clone(),
        work_identity_ref: format!("work:{run_id}/att-1"),
        owner_epoch: 1,
        boot_identity: boot,
        root_pid: runtime_pid,
        root_start_identity: ticks,
        supervision_ref: tree_id.clone(),
        supervision_mechanism: SupervisionMechanism::ProcessGroup,
        assignment_status: AssignmentStatus::NotApplicable,
        mechanism_evidence_ref: tree_id,
        lifecycle_claim_ref: claim.claim_ref,
        backend_invocation_id: String::new(),
        launch_version_ref: String::new(),
        created_at: SystemTime::now(),
        last_verified_at: SystemTime::now(),
    };
    handles.register_tree(&tree).unwrap();

    let mut dead_outer = Command::new("true").spawn().unwrap();
    let dead_outer_pid = dead_outer.id();
    let _ = dead_outer.wait();
    h.state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap()
        .insert(
            "runner-running",
            &InsertRecord {
                id: format!("{PROJECT}:{WORKER}"),
                fields: BTreeMap::from([
                    ("project_id".into(), JsonValue::String(PROJECT.into())),
                    ("agent_id".into(), JsonValue::String(WORKER.into())),
                    (
                        "pid".into(),
                        JsonValue::Number(JsonNumber::Unsigned(u64::from(dead_outer_pid))),
                    ),
                    ("run_id".into(), JsonValue::String(run_id.into())),
                    (
                        "started_at".into(),
                        JsonValue::Number(JsonNumber::Unsigned(
                            SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .unwrap()
                                .as_millis() as u64,
                        )),
                    ),
                ]),
            },
        )
        .unwrap();

    let out = crate::harness::ext::wefton_command()
        .args([
            "session",
            "stop",
            "--agent",
            WORKER,
            "--actor",
            ACTOR,
            "--project",
            PROJECT,
            "--data-dir",
            data_dir.to_str().unwrap(),
            "--grace",
            "1",
        ])
        .env_remove("META_API_KEY")
        .output()
        .expect("run installed session stop");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);

    let gone = group.observed_exit(desc_pid, Duration::from_secs(2));
    assert!(
        out.status.success(),
        "installed session stop must succeed across processes: stdout={stdout} stderr={stderr}"
    );
    let parsed: Vec<serde_json::Value> = stdout
        .lines()
        .filter_map(|l| serde_json::from_str(l.trim()).ok())
        .collect();
    assert!(
        parsed
            .iter()
            .any(|v| v.get("stopped") == Some(&serde_json::Value::Bool(true))),
        "installed session stop must report stopped=true: stdout={stdout} stderr={stderr}"
    );
    assert!(
        gone,
        "runtime descendant must be terminated by cross-process session stop"
    );
    let store = h.state_inputs().state.project_store(PROJECT).unwrap();
    assert!(
        store.list("lifecycle-trees", &|_| true).unwrap().is_empty(),
        "lifecycle-trees must be empty after cross-process session stop"
    );
    assert!(
        store
            .get("runner-running", &format!("{PROJECT}:{WORKER}"))
            .unwrap()
            .is_none(),
        "runner-running row must be cleared after confirmed cleanup"
    );
}

mod pmg17_leader;

mod pmg17_journal;

mod pmg17_exit;
use pmg17_exit::RuntimeGroup;
mod rec03_restart;
