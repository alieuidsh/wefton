//! ACCEPTANCE:
use super::*;
#[test]
fn pmg17_leader_conflict() {
    use wefton_agents::leadership::leader_status;
    let h = harness::Prod::new();
    seed_leader(&h);
    let state = h.state_inputs().state.clone();
    let execution = h.execution_inputs();
    let handles = h.handles();
    let mut scope = execution.platform_scope.clone();
    scope.project_id = Some(PROJECT.into());
    let ttl = Duration::from_secs(60);
    let service = || {
        leadership(state.clone(), lease_store(state.clone(), ttl).unwrap()).with_lifecycle(
            LeaderLifecycle::new(
                handles.clone(),
                execution.clock.clone(),
                execution.runner_host.clone(),
                scope.clone(),
            ),
        )
    };
    let a = service();
    let b = service();
    let now = SystemTime::now();
    let first = acquire_leadership(&a, PROJECT, LEADER, ACTOR, ttl, now).unwrap();
    let store = state.project_store(PROJECT).unwrap();
    let row = || store.get("leases", PROJECT).unwrap().unwrap();
    let before = row();
    let trees = || handles.list_registered_trees(&scope).unwrap();
    let original = trees();
    let later = now + Duration::from_secs(1);
    let err = acquire_leadership(&b, PROJECT, LEADER, ACTOR, ttl, later).unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert!(err.message.contains("lifecycle_claim_busy"));
    assert_eq!(trees(), original);
    assert_eq!(
        leader_status(&b, PROJECT, later).unwrap().state,
        wefton_agents::leadership::LeaderState::Live
    );
    assert_eq!(row().version, before.version);
    assert_eq!(row().fields, before.fields);
    wefton_agents::leadership::renew_leadership(
        &a,
        PROJECT,
        &format!("agent:{LEADER}"),
        ttl,
        later,
    )
    .unwrap();
    let renewed = row();
    assert!(renewed.version > before.version);
    assert!(acquire_leadership(&b, PROJECT, LEADER, ACTOR, ttl, later).is_err());
    assert_eq!(row().version, renewed.version);
    assert_eq!(row().fields, renewed.fields);
    assert_eq!(trees(), original);
    drop(a);
    assert!(trees().is_empty());
    assert_eq!(first.epoch, 1);
}
#[test]
fn pmg17_leader_transfer() {
    use wefton_agents::leadership::transfer_leadership_as_operator;
    let h = harness::Prod::new();
    seed_leader(&h);
    let state = h.state_inputs().state.clone();
    let execution = h.execution_inputs();
    let handles = h.handles();
    let mut scope = execution.platform_scope.clone();
    scope.project_id = Some(PROJECT.into());
    let ttl = Duration::from_secs(60);
    let service = || {
        leadership(state.clone(), lease_store(state.clone(), ttl).unwrap()).with_lifecycle(
            LeaderLifecycle::new(
                handles.clone(),
                execution.clock.clone(),
                execution.runner_host.clone(),
                scope.clone(),
            ),
        )
    };
    let a = service();
    let b = service();
    let now = SystemTime::now();
    let first = acquire_leadership(&a, PROJECT, LEADER, ACTOR, ttl, now).unwrap();
    let store = state.project_store(PROJECT).unwrap();
    store
        .update("agents", WORKER, None, &mut |r| {
            r.fields.insert(
                "role".into(),
                wefton_foundation::core_error::JsonValue::String("leader".into()),
            );
            Ok(None)
        })
        .unwrap();
    let trees = || handles.list_registered_trees(&scope).unwrap();
    let original = trees();
    assert!(transfer_leadership_as_operator(&a, PROJECT, ACTOR, WORKER, 0, now).is_err());
    assert_eq!(trees(), original);
    let next =
        transfer_leadership_as_operator(&a, PROJECT, ACTOR, WORKER, first.epoch, now).unwrap();
    assert_eq!(next.epoch, first.epoch + 1);
    assert!(
        !trees().contains(&original[0]),
        "former leader retained ownership"
    );
    acquire_leadership(&b, PROJECT, WORKER, ACTOR, ttl, now).unwrap();
    drop(a);
    let current = trees();
    assert_eq!(current.len(), 1);
    assert_eq!(current[0].owner_epoch, next.epoch);
    release_leadership(&b, PROJECT, &format!("agent:{WORKER}"), now).unwrap();
    assert!(trees().is_empty());
}

#[test]
fn probe_new_leadership_lifecycle_abba_deadlock() {
    let h = harness::Prod::new_in(&std::env::temp_dir().canonicalize().unwrap());
    seed_leader(&h);
    let state = h.state_inputs().state.clone();
    let execution = h.execution_inputs();

    let mut scope = execution.platform_scope.clone();
    scope.project_id = Some(PROJECT.into());
    let ttl = Duration::from_secs(60);
    let service = || {
        leadership(state.clone(), lease_store(state.clone(), ttl).unwrap()).with_lifecycle(
            LeaderLifecycle::new(
                std::sync::Arc::new(
                    wefton::app_entry::host_service_ipc::build_supervisor(
                        h.state_inputs(),
                        execution,
                        &h.handles(),
                    )
                    .0,
                ),
                execution.clock.clone(),
                execution.runner_host.clone(),
                scope.clone(),
            ),
        )
    };
    let a = service();
    let b = service();
    let now = SystemTime::now();
    acquire_leadership(&a, PROJECT, LEADER, ACTOR, ttl, now).unwrap();

    std::thread::scope(|s| {
        let waiter = s.spawn(|| acquire_leadership(&b, PROJECT, LEADER, ACTOR, ttl, now));
        std::thread::sleep(Duration::from_millis(150));
        assert!(!waiter.is_finished());
        let start = std::time::Instant::now();
        release_leadership(&a, PROJECT, &format!("agent:{LEADER}"), now).unwrap();
        eprintln!("release {:?}", start.elapsed());
        assert!(start.elapsed() < Duration::from_secs(60));
        let _ = waiter.join().unwrap();
    });
}

#[test]
fn probe_new_claim_slot_wait() {
    let h = harness::Prod::new_in(&std::env::temp_dir().canonicalize().unwrap());
    seed_leader(&h);
    let execution = h.execution_inputs();
    let mut scope = execution.platform_scope.clone();
    scope.project_id = Some(PROJECT.into());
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

    // Release this independent claim while another project is contended.
    let c1 = sup1
        .acquire_claim(&req("owner-1", 1, 0))
        .expect("owner 1 acquire")
        .claim
        .expect("c1");
    assert_eq!(c1.fencing_revision, 1);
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

    let mut other = req("other", 1, 0);
    let other_project = "project_a17c0100112233445566778899aabbcd";
    h.seed_project(other_project);
    other.scope.project_id = Some(other_project.into());
    other.resource_identity = format!("session:{other_project}:{WORKER}");
    sup2.acquire_claim(&other).unwrap().claim.unwrap();
    std::thread::scope(|s| {
        let waiter = s.spawn(|| sup1.acquire_claim(&other));
        std::thread::sleep(Duration::from_millis(80));
        assert!(!waiter.is_finished());
        assert_eq!(
            sup1.release_claim(&release_c1).unwrap().status,
            LifecycleClaimStatus::Released
        );
        waiter.join().unwrap().unwrap();
    });
}
