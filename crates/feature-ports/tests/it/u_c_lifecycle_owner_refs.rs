#[allow(dead_code)]
#[path = "u_n01_graph_owner_support/mod.rs"]
mod graph_fixtures;

fn open_with_other_slots(
    graph: &mut graph_fixtures::ServiceGraph,
    slot: graph_fixtures::ServiceSlot,
) {
    let handles = graph_fixtures::service_handles(graph);
    assert!(
        wefton_feature_ports::compose::bound_service(&handles, slot.clone()).is_ok(),
        "target slot must be bound"
    );
    let owner = graph_fixtures::owner();
    for (candidate, service) in graph_fixtures::bindings(&owner) {
        if candidate != slot {
            graph_fixtures::bind_service(&handles, service).unwrap();
        }
    }
    graph_fixtures::open_service_graph(graph, &graph_fixtures::deadline()).unwrap();
}

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wefton_contracts::{platform_records as pf, platform_tree_records as pt};
use wefton_feature_ports::{
    compose::{BoundService, bind_service, service_graph, service_handles},
    lifecycle::{LifecycleClaimAcquireRequest, LifecycleClaimReleaseRequest, LifecycleService},
};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

type R<T> = Result<T, WeftonError>;
type Resolved = Option<(Vec<pt::WorkIdentity>, Vec<pt::ProcessTreeIdentity>)>;
type Seen = (
    pf::PlatformScope,
    String,
    Vec<String>,
    Vec<String>,
    Vec<String>,
    Option<pt::LifecycleClaim>,
    pf::PlatformDeadline,
);

fn refusal() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "owner refusal".into(),
        details: BTreeMap::new(),
    }
}
macro_rules! required {
    () => {
        fn register_tree(&self, _: &pt::ProcessTreeIdentity) -> R<pt::TreeRegistrationResult> {
            Err(refusal())
        }
        fn acquire_claim(&self, _: &LifecycleClaimAcquireRequest) -> R<pt::LifecycleClaimResult> {
            Err(refusal())
        }
        fn release_claim(&self, _: &LifecycleClaimReleaseRequest) -> R<pt::LifecycleClaimResult> {
            Err(refusal())
        }
        fn liveness(&self, _: &pt::TreeLivenessRequest) -> R<pt::TreeLivenessResult> {
            Err(refusal())
        }
        fn close(&self, _: &pt::TreeCloseRequest) -> R<pt::TreeCloseResult> {
            Err(refusal())
        }
    };
}
struct DefaultOwner;
impl LifecycleService for DefaultOwner {
    required!();
}
struct RecordingOwner {
    seen: Mutex<Vec<Seen>>,
    fail: bool,
}
impl LifecycleService for RecordingOwner {
    required!();
    fn resolve_native_owner_refs(
        &self,
        s: &pf::PlatformScope,
        r: &str,
        i: &[String],
        w: &[String],
        t: &[String],
        c: Option<&pt::LifecycleClaim>,
        d: &pf::PlatformDeadline,
    ) -> R<Resolved> {
        self.seen.lock().unwrap().push((
            s.clone(),
            r.into(),
            i.to_vec(),
            w.to_vec(),
            t.to_vec(),
            c.cloned(),
            d.clone(),
        ));
        if self.fail {
            Err(refusal())
        } else {
            Ok(Some((vec![work()], vec![tree()])))
        }
    }
}
fn scope() -> pf::PlatformScope {
    pf::PlatformScope {
        os: "fixture".into(),
        user_identity: "user".into(),
        data_dir_identity: "root".into(),
        project_id: Some("project".into()),
    }
}
fn deadline() -> pf::PlatformDeadline {
    pf::PlatformDeadline {
        operation_id: "op".into(),
        phase: "phase".into(),
        remaining_ms: 23,
        absolute_not_after_utc: None,
        clock_evidence: pf::ClockEvidence::Unconfirmed,
    }
}
fn claim() -> pt::LifecycleClaim {
    pt::LifecycleClaim {
        interface_revision: "rev".into(),
        schema_version: 1,
        request_id: "request".into(),
        scope: scope(),
        reason_code: "reason".into(),
        data_dir_identity: "root".into(),
        owner_identity: "owner".into(),
        owner_epoch: 2,
        fencing_revision: 3,
        resource_identity: "resource".into(),
        claim_ref: "claim".into(),
    }
}
fn work() -> pt::WorkIdentity {
    pt::WorkIdentity {
        interface_revision: "rev".into(),
        schema_version: 1,
        request_id: "request".into(),
        scope: scope(),
        reason_code: "reason".into(),
        project_id: "project".into(),
        agent_id: "agent".into(),
        run_id: "run".into(),
        session_id: "session".into(),
        turn_id: Some("turn".into()),
        attempt_id: "attempt".into(),
        request_message_ids: vec!["message".into()],
        task_ids: vec!["task".into()],
        runtime_id: "runtime".into(),
        mode: "mode".into(),
        context_identity_ref: "context".into(),
        owner_epoch: 2,
        checkpoint_ref: None,
        stop_intent_revision: 4,
        predecessor_attempt_id: None,
    }
}
fn tree() -> pt::ProcessTreeIdentity {
    pt::ProcessTreeIdentity {
        interface_revision: "rev".into(),
        schema_version: 1,
        request_id: "request".into(),
        scope: scope(),
        reason_code: "reason".into(),
        tree_id: "tree".into(),
        work_identity_ref: "work".into(),
        owner_epoch: 2,
        boot_identity: "boot".into(),
        root_pid: 42,
        root_start_identity: "start".into(),
        supervision_ref: "supervision".into(),
        supervision_mechanism: pt::SupervisionMechanism::Job,
        assignment_status: pt::AssignmentStatus::Verified,
        mechanism_evidence_ref: "evidence".into(),
        lifecycle_claim_ref: "claim".into(),
        backend_invocation_id: "invocation".into(),
        launch_version_ref: "launch".into(),
        created_at: std::time::UNIX_EPOCH,
        last_verified_at: std::time::UNIX_EPOCH,
    }
}
macro_rules! fields { ($a:expr, $b:expr; $($f:ident),+ $(,)?) => { $(assert!($a.$f == $b.$f, concat!("field ", stringify!($f)));)+ }; }

#[test]
fn lor_default_is_fail_closed() {
    let result = DefaultOwner.resolve_native_owner_refs(
        &scope(),
        "runtime",
        &["install".into()],
        &["work".into()],
        &["tree".into()],
        Some(&claim()),
        &deadline(),
    );
    assert!(matches!(result, Ok(None)), "default must return Ok(None)");
}

#[test]
fn lor_forwarder_passes_all_seven_inputs() {
    let mut graph = service_graph(1).expect("graph");
    let handles = service_handles(&graph);
    let owner = Arc::new(RecordingOwner {
        seen: Mutex::new(vec![]),
        fail: false,
    });
    assert!(matches!(
        bind_service(&handles, BoundService::Lifecycle(owner.clone())),
        Ok(())
    ));
    open_with_other_slots(&mut graph, graph_fixtures::ServiceSlot::Lifecycle);
    let (s, d, c) = (scope(), deadline(), claim());
    let (i, w, t) = (
        vec!["install".into()],
        vec!["work".into()],
        vec!["tree".into()],
    );
    let result = handles
        .resolve_native_owner_refs(&s, "runtime", &i, &w, &t, Some(&c), &d)
        .expect("forwarded result")
        .expect("owner evidence");
    let seen = owner.seen.lock().unwrap();
    let [(rs, rr, ri, rw, rt, rc, rd)] = seen.as_slice() else {
        panic!("expected exactly one call")
    };
    assert!(rs == &s, "scope forwarded");
    assert_eq!(rr, "runtime");
    assert!(ri == &i, "installs forwarded");
    assert!(rw == &w, "work refs forwarded");
    assert!(rt == &t, "tree refs forwarded");
    assert!(rc.as_ref() == Some(&c), "claim forwarded");
    assert!(rd == &d, "deadline forwarded");
    let ([actual_work], [actual_tree]) = (result.0.as_slice(), result.1.as_slice()) else {
        panic!("expected one work and one tree")
    };
    let expected_work = work();
    let expected_tree = tree();
    fields!(actual_work, expected_work; interface_revision, schema_version, request_id, scope, reason_code, project_id, agent_id, run_id, session_id, turn_id, attempt_id, request_message_ids, task_ids, runtime_id, mode, context_identity_ref, owner_epoch, checkpoint_ref, stop_intent_revision, predecessor_attempt_id);
    fields!(actual_tree, expected_tree; interface_revision, schema_version, request_id, scope, reason_code, tree_id, work_identity_ref, owner_epoch, boot_identity, root_pid, root_start_identity, supervision_ref, supervision_mechanism, assignment_status, mechanism_evidence_ref, lifecycle_claim_ref, backend_invocation_id, launch_version_ref, created_at, last_verified_at);
}

#[test]
fn lor_forwarder_propagates_error_and_unbound() {
    let mut graph = service_graph(1).expect("graph");
    let handles = service_handles(&graph);
    let owner = Arc::new(RecordingOwner {
        seen: Mutex::new(vec![]),
        fail: true,
    });
    assert!(matches!(
        bind_service(&handles, BoundService::Lifecycle(owner.clone())),
        Ok(())
    ));
    open_with_other_slots(&mut graph, graph_fixtures::ServiceSlot::Lifecycle);
    let error = handles
        .resolve_native_owner_refs(
            &scope(),
            "runtime",
            &["install".into()],
            &["work".into()],
            &["tree".into()],
            Some(&claim()),
            &deadline(),
        )
        .expect_err("owner error");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "owner refusal");
    assert!(error.details == BTreeMap::new(), "empty details");
    let unbound_graph = service_graph(1).expect("graph");
    let unbound = service_handles(&unbound_graph);
    let error = unbound
        .resolve_native_owner_refs(
            &scope(),
            "runtime",
            &["install".into()],
            &["work".into()],
            &["tree".into()],
            Some(&claim()),
            &deadline(),
        )
        .expect_err("unbound error");
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.message, "service slot Lifecycle is not bound");
    assert!(error.details == BTreeMap::new(), "empty details");
}

#[test]
#[should_panic(expected = "target slot must be bound")]
fn open_with_other_slots_requires_target_binding() {
    let mut graph = graph_fixtures::service_graph(1).expect("test graph");
    open_with_other_slots(&mut graph, graph_fixtures::ServiceSlot::Agents);
}
