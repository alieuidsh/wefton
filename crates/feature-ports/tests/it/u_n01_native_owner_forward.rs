#[path = "../../../testkit/src/slot_fixture.rs"]
mod full_slot_fixture;
#[rustfmt::skip]
mod native {
use super::full_slot_fixture;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wefton_contracts::{platform_records as pf, platform_tree_records as pt};
use wefton_feature_ports::{
    compose::{BoundService, bind_service, service_graph, service_handles, open_service_graph, register_service_open_recovery},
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
fn l_default() {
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
    let mut zero = deadline(); zero.remaining_ms = 0;
    let owner: &dyn LifecycleService = &DefaultOwner;
    assert!(owner.resolve_native_owner_refs(&scope(), "", &[], &[], &[], None, &zero).unwrap().is_none());
}
#[test]
fn l_forward_some() {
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
    full_slot_fixture::fill(&handles, Some(wefton_feature_ports::compose::ServiceSlot::Lifecycle)); register_service_open_recovery(&handles, &(Arc::new(|_: &pf::PlatformDeadline| Ok(())) as wefton_feature_ports::compose::ServiceOpenRecoveryAction)).expect("register hook");
    open_service_graph(&mut graph, &deadline()).expect("open graph");
    let (s, d, c) = (scope(), deadline(), claim());
    let (i, w, t) = (
        vec!["install".into()],
        vec!["work".into()],
        vec!["comparison-tree".into()],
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

struct ScriptedOwner { seen: Mutex<Vec<Seen>>, result: R<Resolved> }
impl LifecycleService for ScriptedOwner {
    required!();
    fn resolve_native_owner_refs(&self, s: &pf::PlatformScope, r: &str, i: &[String], w: &[String], t: &[String], c: Option<&pt::LifecycleClaim>, d: &pf::PlatformDeadline) -> R<Resolved> {
        self.seen.lock().unwrap().push((s.clone(), r.into(), i.into(), w.into(), t.into(), c.cloned(), d.clone()));
        self.result.clone()
    }
}
fn call(h: &dyn LifecycleService) -> R<Resolved> { h.resolve_native_owner_refs(&scope(), "runtime", &["install".into()], &["work".into()], &["tree".into()], Some(&claim()), &deadline()) }
fn fixture(result: R<Resolved>, opened: bool) -> (wefton_feature_ports::compose::ServiceGraph, wefton_feature_ports::compose::ServiceHandles, Arc<ScriptedOwner>) {
    let mut graph = service_graph(1).unwrap();
    let h = service_handles(&graph);
    let owner = Arc::new(ScriptedOwner { seen: Mutex::new(Vec::new()), result });
    bind_service(&h, BoundService::Lifecycle(owner.clone())).unwrap();
    full_slot_fixture::fill(&h, Some(wefton_feature_ports::compose::ServiceSlot::Lifecycle)); if opened { register_service_open_recovery(&h, &(Arc::new(|_: &pf::PlatformDeadline| Ok(())) as wefton_feature_ports::compose::ServiceOpenRecoveryAction)).unwrap(); open_service_graph(&mut graph, &deadline()).unwrap(); }
    (graph, h, owner)
}
#[test]
fn l_forward_none() { let (_g, h, o) = fixture(Ok(None), true); assert_eq!(call(&h).unwrap(), None); assert_eq!(o.seen.lock().unwrap().len(), 1); }
#[test]
fn l_empty_tree_result() { let expected = Some((vec![work()], vec![])); let (_g, h, o) = fixture(Ok(expected.clone()), true); assert_eq!(call(&h).unwrap(), expected); assert_eq!(o.seen.lock().unwrap().len(), 1); }
#[test]
fn l_forward_errors() {
    for (code, message) in [(ErrorCode::InvalidInput, "native owner references are required"), (ErrorCode::Forbidden, "native owner scope or owner does not match"), (ErrorCode::StaleEpoch, "native owner claim is stale"), (ErrorCode::IntegrityFailure, "native owner evidence is corrupt"), (ErrorCode::InvalidInput, "native owner resolution deadline is invalid or expired")] {
        let error = WeftonError { code, message: message.into(), details: BTreeMap::new() };
        let (_g, h, o) = fixture(Err(error.clone()), true); assert_eq!(call(&h).unwrap_err(), error); assert_eq!(o.seen.lock().unwrap().len(), 1);
    }
}
#[test]
fn l_injected_errors() {
    let error = WeftonError { code: ErrorCode::IoError, message: "test owner failure".into(), details: BTreeMap::from([("reason".into(), wefton_foundation::core_error::JsonValue::String("test_owner_failure".into())), ("marker".into(), wefton_foundation::core_error::JsonValue::String("test-1".into()))]) };
    let (_g, h, o) = fixture(Err(error.clone()), true); assert_eq!(call(&h).unwrap_err(), error); assert_eq!(o.seen.lock().unwrap().len(), 1);
}
#[test]
fn l_no_default() { let (_g, h, _) = fixture(Ok(Some((vec![work()], vec![tree()]))), true); assert!(call(&h).unwrap().is_some()); assert!(call(&DefaultOwner).unwrap().is_none()); }
#[test]
fn l_unbound() {
    let graph = service_graph(1).unwrap(); let h = service_handles(&graph);
    let error = call(&h).unwrap_err(); assert_eq!(error.code, ErrorCode::NotFound); assert_eq!(error.message, "service slot Lifecycle is not bound"); assert!(error.details.is_empty()); let (_g, control, owner) = fixture(Ok(None), false); assert!(matches!(wefton_feature_ports::compose::bound_service(&control, wefton_feature_ports::compose::ServiceSlot::Lifecycle), Ok(BoundService::Lifecycle(_)))); assert_eq!(call(&control).unwrap_err().message, "service graph recovery is incomplete"); assert!(owner.seen.lock().unwrap().is_empty());
}
#[test]
fn l_not_ready() { let (_g, h, o) = fixture(Ok(None), false); let e = call(&h).unwrap_err(); assert_eq!(e.code, ErrorCode::Forbidden); assert_eq!(e.message, "service graph recovery is incomplete"); assert!(o.seen.lock().unwrap().is_empty()); }
#[test]
fn l_closed() {
    let (mut g, h, o) = fixture(Ok(None), true); wefton_feature_ports::compose::close_service_graph(&mut g, &deadline()).unwrap();
    let e = call(&h).unwrap_err(); assert_eq!(e.code, ErrorCode::Forbidden); assert_eq!(e.message, "service graph is closed"); assert!(o.seen.lock().unwrap().is_empty());
    let (g, h, o) = fixture(Ok(None), true); drop(g); assert_eq!(call(&h).unwrap_err().message, "service graph is closed"); assert!(o.seen.lock().unwrap().is_empty());
}
#[test]
fn l_argument_dimensions() {
    let (_g, h, o) = fixture(Ok(None), true); let mut s = scope(); s.user_identity = "changed".into(); let mut d = deadline(); d.remaining_ms = 0;
    h.resolve_native_owner_refs(&s, "changed", &["changed-install".into()], &["changed-work".into()], &["changed-tree".into()], None, &d).unwrap();
    let seen = o.seen.lock().unwrap(); assert_eq!(seen[0], (s, "changed".into(), vec!["changed-install".into()], vec!["changed-work".into()], vec!["changed-tree".into()], None, d));
    drop(seen); let base = (scope(), "runtime".to_string(), vec!["install".to_string()], vec!["work".to_string()], vec!["tree".to_string()], Some(claim()), deadline()); for n in 0..7 { let mut x = base.clone(); match n { 0 => x.0.user_identity = "different".into(), 1 => x.1 = "different".into(), 2 => x.2.push("different".into()), 3 => x.3.push("different".into()), 4 => x.4.push("different".into()), 5 => x.5 = None, _ => x.6.remaining_ms = 0 }; assert!(h.resolve_native_owner_refs(&x.0, &x.1, &x.2, &x.3, &x.4, x.5.as_ref(), &x.6).unwrap().is_none()); assert_eq!(o.seen.lock().unwrap().last().unwrap(), &x); }
}
#[test]
fn l_guard_retains_owner() {
    struct Paused(std::sync::mpsc::Sender<()>, Mutex<std::sync::mpsc::Receiver<()>>);
    impl LifecycleService for Paused { required!(); fn resolve_native_owner_refs(&self, _: &pf::PlatformScope, _: &str, _: &[String], _: &[String], _: &[String], _: Option<&pt::LifecycleClaim>, _: &pf::PlatformDeadline) -> R<Resolved> { self.0.send(()).unwrap(); self.1.lock().unwrap().recv().unwrap(); Ok(None) } }
    let (entered, seen) = std::sync::mpsc::channel(); let (resume, waiting) = std::sync::mpsc::channel(); let mut g = service_graph(1).unwrap(); let h = service_handles(&g);
    let owner = Arc::new(Paused(entered, Mutex::new(waiting))); let weak = Arc::downgrade(&owner); bind_service(&h, BoundService::Lifecycle(owner.clone())).unwrap(); drop(owner);
    full_slot_fixture::fill(&h, Some(wefton_feature_ports::compose::ServiceSlot::Lifecycle)); let hook: wefton_feature_ports::compose::ServiceOpenRecoveryAction = Arc::new(|_| Ok(())); register_service_open_recovery(&h, &hook).unwrap(); open_service_graph(&mut g, &deadline()).unwrap();
    let h2 = h.clone(); let thread = std::thread::spawn(move || call(&h2)); seen.recv().unwrap(); assert_eq!(wefton_feature_ports::compose::close_service_graph(&mut g, &deadline()).unwrap_err().code, ErrorCode::Conflict);
    drop(g); assert!(weak.upgrade().is_some()); resume.send(()).unwrap(); assert!(thread.join().unwrap().unwrap().is_none()); assert!(weak.upgrade().is_none());
}
}
