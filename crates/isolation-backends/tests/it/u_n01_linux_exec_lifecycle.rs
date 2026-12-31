#![cfg(target_os = "linux")]
#![allow(dead_code, clippy::result_large_err)]
use crate::common::{Script, lease, scope, spawn_request, tree};

#[cfg(target_os = "linux")]
use wefton_isolation_backends::network_allowlist;
#[cfg(target_os = "linux")]
use wefton_isolation_backends::{
    bwrap_launch, code_index_mount, desktop_launch, home_view, launch_record, launch_table,
    linux_rust_toolchain, project_view, run_lease_sync, seat_marks, self_executable,
    worker_cli_mount,
};
#[path = "../../src/linux_exec.rs"]
mod linux_exec;
#[path = "../../src/resource_mount.rs"]
mod resource_mount;
fn wall_now() -> std::time::SystemTime {
    std::time::SystemTime::now()
}
use std::sync::{
    Arc,
    atomic::{AtomicU64, AtomicUsize, Ordering},
};
use wefton_contracts::platform_policy_records::*;
use wefton_contracts::platform_records::*;
use wefton_contracts::platform_tree_records::*;
use wefton_execution_ports::linux_launch_inputs::*;
use wefton_execution_ports::process::*;

use std::io::{Read, Write};
use std::sync::Mutex;

struct Stream(Arc<AtomicUsize>);
impl Drop for Stream {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}
impl Read for Stream {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        panic!("must not drain")
    }
}
impl Write for Stream {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        panic!("must not write")
    }
    fn flush(&mut self) -> std::io::Result<()> {
        panic!("must not flush")
    }
}
struct Proc {
    drops: Arc<AtomicUsize>,
    calls: AtomicUsize,
    close: Mutex<Vec<TreeCloseRequest>>,
    status: Option<TreeCloseStatus>,
    mismatch: usize,
    invalid_tree: bool,
}
#[rustfmt::skip]
impl ProcessPort for Proc {
    fn wait_exit(&self, _: &ProcessTreeIdentity, _: &PlatformDeadline) -> Result<Option<ChildExit>, wefton_foundation::core_error::WeftonError> { unreachable!() }
    fn spawn_detached(&self, _: &ProcessSpawnRequest) -> Result<ProcessTreeIdentity, wefton_foundation::core_error::WeftonError> { unreachable!() }
    fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, wefton_foundation::core_error::WeftonError> { unreachable!("the unscoped spawn registers nothing") }
    fn spawn_owned_scoped(&self, _: &ProcessSpawnRequest, _: &WorkIdentity, _: &str) -> SpawnOutcome { self.calls.fetch_add(1, Ordering::SeqCst); SpawnOutcome::Started(ChildHandle { tree: { let mut t = tree(); if self.invalid_tree { t.assignment_status = AssignmentStatus::Unverified; } t }, stdin: Box::new(Stream(self.drops.clone())), stdout: Box::new(Stream(self.drops.clone())), stderr: Box::new(Stream(self.drops.clone())) }) }
    fn sample_activity(&self, _: &ProcessTreeIdentity) -> Result<wefton_contracts::activity_event::ProcessActivitySample, wefton_foundation::core_error::WeftonError> { unreachable!() }
    fn check_fresh_identity(&self, _: &TreeLivenessRequest) -> Result<TreeLivenessResult, wefton_foundation::core_error::WeftonError> { unreachable!() }
    fn cancellation_requested(&self, _: &str) -> Result<bool, wefton_foundation::core_error::WeftonError> { Ok(false) }
    fn close_tree(&self, req: &TreeCloseRequest) -> Result<TreeCloseResult, wefton_foundation::core_error::WeftonError> {
        self.close.lock().unwrap().push(req.clone());
        let Some(status) = self.status.clone() else { return Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: String::new(), details: Default::default() }) };
        let mut result = TreeCloseResult { interface_revision: "r".into(), schema_version: 1, request_id: "q".into(), scope: scope(), reason_code: "test".into(), status, tree_id: tree().tree_id, verified_scopes: vec!["tree".into()], unconfirmed_scopes: vec![], exit_code: None, signal: None, pending_operation_id: None };
        match self.mismatch { 1 => result.tree_id = "other".into(), 2 => result.scope.os = "other".into(), 3 => result.verified_scopes.clear(), 4 => result.unconfirmed_scopes.push("other".into()), _ => {} }
        Ok(result)
    }
}
struct Retention {
    fail: bool,
    invalid_refs: bool,
    wrong_tree: bool,
    fail_release: bool,
    refs: Mutex<Vec<String>>,
    held: Mutex<Option<ChildHandle>>,
    binding: Mutex<Option<BackendSpawnRequest>>,
    releases: AtomicUsize,
}
#[rustfmt::skip]
impl StdioRetentionPort for Retention {
    fn preflight(&self, _: &BackendSpawnRequest) -> Result<(), PlatformError> { Ok(()) }
    fn retain(&self, r: &BackendSpawnRequest, child: ChildHandle) -> Result<RetainedStdio, StdioRetentionFailure> {
        if self.fail { return Err(StdioRetentionFailure { error: platform_error(r), child }); }
        *self.binding.lock().unwrap() = Some(r.clone());
        let mut tree = child.tree.clone(); if self.wrong_tree { tree.tree_id.push_str("-wrong"); } *self.held.lock().unwrap() = Some(child);
        let refs = if self.invalid_refs { vec!["stdin".into(), "stdout".into()] } else { vec!["stdin".into(), "stdout".into(), "stderr".into()] };
        *self.refs.lock().unwrap() = refs.clone();
        Ok(RetainedStdio { tree, stdio_refs: refs })
    }
    fn take(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity, _: &[String]) -> Result<ChildHandle, PlatformError> { unreachable!() }
    fn release(&self, r: &BackendSpawnRequest, t: &ProcessTreeIdentity) -> Result<(), PlatformError> {
        if self.fail_release || self.binding.lock().unwrap().as_ref() != Some(r) || t != &tree() { return Err(platform_error(r)); }
        self.releases.fetch_add(1, Ordering::SeqCst); self.held.lock().unwrap().take(); self.refs.lock().unwrap().clear(); Ok(())
    }
}
#[rustfmt::skip]
fn platform_error(r: &BackendSpawnRequest) -> PlatformError { PlatformError { interface_revision: r.interface_revision.clone(), schema_version: r.schema_version, request_id: r.request_id.clone(), scope: r.scope.clone(), class: PlatformErrorClass::IoError, reason_code: "original".into(), retryable: false, phase: "test".into(), deadline_exceeded: false, owned_identity: None, message_key: String::new(), message_args: Default::default(), remedy_key: String::new() } }
#[rustfmt::skip]
fn guards(r: &BackendSpawnRequest, drops: Arc<AtomicUsize>) -> linux_exec::Guards {
    let s = Script { calls: Arc::new(AtomicUsize::new(0)), drops, budget: Arc::new(AtomicU64::new(10000)), fail: 0, class: PlatformErrorClass::IoError, reason: "x", retained: Default::default(), strict_sign_in: false };
    let p = s.acquire_profile(r).unwrap(); let e = s.acquire_executable(r, p.as_ref()).unwrap(); let a = s.acquire_authorized_values(r, p.as_ref(), e.as_ref()).unwrap(); linux_exec::Guards(p, e, a, linux_exec::ScratchHold(None), home_view::CopyHold::empty(), None, None)
}
#[rustfmt::skip]
#[test]
fn cleanup_outcomes_and_bindings() {
    for (status, mismatch, confirmed) in [(Some(TreeCloseStatus::VerifiedDead),0,true), (Some(TreeCloseStatus::AlreadyGone),0,true), (Some(TreeCloseStatus::Refused),0,false), (Some(TreeCloseStatus::CleanupUnconfirmed),0,false), (None,0,false), (Some(TreeCloseStatus::VerifiedDead),1,false), (Some(TreeCloseStatus::VerifiedDead),2,false), (Some(TreeCloseStatus::VerifiedDead),3,false), (Some(TreeCloseStatus::VerifiedDead),4,false)] {
        for retain_fail in [true, false] {
            let req = spawn_request(vec!["root".into()]); let guard_drops = Arc::new(AtomicUsize::new(0)); let stream_drops = Arc::new(AtomicUsize::new(0));
            let process = Proc { drops: stream_drops.clone(), calls: AtomicUsize::new(0), close: Mutex::new(vec![]), status: status.clone(), mismatch, invalid_tree: false };
            let retention = Retention { fail: retain_fail, invalid_refs: true, wrong_tree: false, fail_release: false, refs: Mutex::new(vec![]), held: Mutex::new(None), binding: Mutex::new(None), releases: AtomicUsize::new(0) };
            let cmd = ProcessSpawnRequest { controls: wefton_execution_ports::process::SpawnControls::none(), command: "/bwrap".into(), argv: vec![], cwd: "/".into(), environment: Default::default(), deadline: req.deadline.clone() };
            let bytes = b"persistent state and store".to_vec(); let before = bytes.clone();
            let outcome = linux_exec::lifecycle(&req, &cmd, &[], guards(&req, guard_drops.clone()), None, "w", &process, &retention, &Default::default(), None);
            assert_eq!(bytes, before); assert_eq!(stream_drops.load(Ordering::SeqCst), 3); assert_eq!(process.calls.load(Ordering::SeqCst), 1);
            let closes = process.close.lock().unwrap(); assert_eq!(closes.len(), 1); assert_eq!(closes[0].tree, tree()); assert_eq!(closes[0].mode, TreeCloseMode::Cancel); assert_eq!(closes[0].deadline, req.deadline); assert_eq!(closes[0].cancel_ref, req.cancel_ref);
            if confirmed { let BackendLaunchResult::Refused(ref failure) = outcome.result else { panic!("expected refusal") }; if retain_fail { assert_eq!(failure.reason_code, "original"); } assert_eq!(guard_drops.load(Ordering::SeqCst), 3); } else {
                let BackendLaunchResult::Pending(ref p) = outcome.result else { panic!("expected pending") };
                assert_eq!(guard_drops.load(Ordering::SeqCst), 0); assert_eq!(p.operation_id, req.deadline.operation_id); assert_eq!(p.poll_route, linux_exec::POLL_ROUTE); assert_eq!(p.reconcile_route, linux_exec::RECONCILE_ROUTE); assert_eq!(p.attempt_id, req.work.attempt_id); assert_eq!(p.last_owned_identity, Some(OwnedIdentity::Tree(Box::new(tree()))));
                assert_eq!(wefton_isolation_backends::linux_bubblewrap::reconcile(p).unwrap(), outcome.result); assert_eq!(process.calls.load(Ordering::SeqCst), 1);
            }
            if !retain_fail { assert_eq!(retention.releases.load(Ordering::SeqCst), 1); assert!(retention.release(&req, &tree()).is_ok()); let mut other = req.clone(); other.work.attempt_id.push('x'); assert!(retention.release(&other, &tree()).is_err()); }
        }
    }
}
#[rustfmt::skip]
#[test]
fn expired_deadline_closes_original_tree() {
    let mut req = spawn_request(vec!["root".into()]); req.deadline.remaining_ms = 0;
    let process = Proc { drops: Arc::new(AtomicUsize::new(0)), calls: AtomicUsize::new(0), close: Mutex::new(vec![]), status: None, mismatch: 0, invalid_tree: false };
    let retention = Retention { fail: false, invalid_refs: false, wrong_tree: false, fail_release: false, refs: Mutex::new(vec![]), held: Mutex::new(None), binding: Mutex::new(None), releases: AtomicUsize::new(0) };
    let cmd = ProcessSpawnRequest { controls: wefton_execution_ports::process::SpawnControls::none(), command: "/bwrap".into(), argv: vec![], cwd: "/".into(), environment: Default::default(), deadline: req.deadline.clone() };
    let mut guard_req = req.clone(); guard_req.deadline.remaining_ms = 100;
    let result = linux_exec::lifecycle(&req, &cmd, &[], guards(&guard_req, Arc::new(AtomicUsize::new(0))), None, "w", &process, &retention, &Default::default(), None);
    assert!(matches!(result.result, BackendLaunchResult::Pending(_))); assert_eq!(process.close.lock().unwrap()[0].deadline, req.deadline); assert_eq!(process.drops.load(Ordering::SeqCst), 3);
}

#[rustfmt::skip]
#[test]
fn registration_and_returned_tree_failures_close_original() {
    for invalid_tree in [true, false] {
        let req = spawn_request(vec!["root".into()]);
        let process = Proc { drops: Arc::new(AtomicUsize::new(0)), calls: AtomicUsize::new(0), close: Mutex::new(vec![]), status: Some(TreeCloseStatus::VerifiedDead), mismatch: 0, invalid_tree };
        let retention = Retention { fail: false, invalid_refs: false, wrong_tree: !invalid_tree, fail_release: false, refs: Mutex::new(vec![]), held: Mutex::new(None), binding: Mutex::new(None), releases: AtomicUsize::new(0) };
        let cmd = ProcessSpawnRequest { controls: wefton_execution_ports::process::SpawnControls::none(), command: "/bwrap".into(), argv: vec![], cwd: "/".into(), environment: Default::default(), deadline: req.deadline.clone() };
        let drops = Arc::new(AtomicUsize::new(0));
        let result = linux_exec::lifecycle(&req, &cmd, &[], guards(&req, drops.clone()), None, "w", &process, &retention, &Default::default(), None);
        assert!(matches!(result.result, BackendLaunchResult::Refused(_))); assert_eq!(drops.load(Ordering::SeqCst), 3); assert_eq!(process.drops.load(Ordering::SeqCst), 3);
        assert_eq!(process.close.lock().unwrap()[0].tree.tree_id, tree().tree_id); assert_eq!(retention.releases.load(Ordering::SeqCst), usize::from(!invalid_tree));
    }
}

#[rustfmt::skip]
#[test]
fn release_failure_keeps_registered_streams_and_pending_after_confirmed_close() {
    let req = spawn_request(vec!["root".into()]);
    let process = Proc { drops: Arc::new(AtomicUsize::new(0)), calls: AtomicUsize::new(0), close: Mutex::new(vec![]), status: Some(TreeCloseStatus::VerifiedDead), mismatch: 0, invalid_tree: false };
    let retention = Retention { fail: false, invalid_refs: true, wrong_tree: false, fail_release: true, refs: Mutex::new(vec![]), held: Mutex::new(None), binding: Mutex::new(None), releases: AtomicUsize::new(0) };
    let cmd = ProcessSpawnRequest { controls: wefton_execution_ports::process::SpawnControls::none(), command: "/bwrap".into(), argv: vec![], cwd: "/".into(), environment: Default::default(), deadline: req.deadline.clone() };
    let guard_drops = Arc::new(AtomicUsize::new(0));
    let outcome = linux_exec::lifecycle(&req, &cmd, &[], guards(&req, guard_drops.clone()), None, "w", &process, &retention, &Default::default(), None);
    let BackendLaunchResult::Pending(ref pending) = outcome.result else { panic!("expected pending") };
    assert!(retention.held.lock().unwrap().is_some());
    assert_eq!(*retention.refs.lock().unwrap(), vec!["stdin", "stdout"]);
    assert_eq!(process.drops.load(Ordering::SeqCst), 0);
    assert_eq!(guard_drops.load(Ordering::SeqCst), 0);
    assert_eq!(process.close.lock().unwrap().len(), 1);
    assert_eq!(pending.operation_id, req.deadline.operation_id);
    assert_eq!(pending.poll_route, linux_exec::POLL_ROUTE);
    assert_eq!(pending.reconcile_route, linux_exec::RECONCILE_ROUTE);
    assert_eq!(wefton_isolation_backends::linux_bubblewrap::reconcile(pending).unwrap(), outcome.result);
    assert_eq!(process.calls.load(Ordering::SeqCst), 1);
}

#[rustfmt::skip]
#[test]
fn linked_lease_release_and_identity() {
    let req = spawn_request(vec!["root".into()]);
    let original = tree();
    let links = linux_exec::TreeLeaseLinks::default();
    assert!(links.insert(&original, lease()).is_ok());
    assert_eq!(links.insert(&original, lease()), Err("already_linked"));
    assert_eq!(links.lookup(&original), Some(lease()));
    let mut other = original.clone(); other.scope.os.push('x'); assert!(links.lookup(&other).is_none());
    let mut other = original.clone(); other.owner_epoch += 1; assert!(links.lookup(&other).is_none());
    let mut other = original.clone(); other.tree_id.push('x'); assert!(links.lookup(&other).is_none());
    type Calls = Arc<Mutex<Vec<(InstallationLease, ProcessTreeIdentity, TreeCloseResult)>>>;
    for (has_link, hook_result, status, expect_refused) in [
        (true, Some(Ok(true)), TreeCloseStatus::VerifiedDead, true),
        (true, Some(Ok(false)), TreeCloseStatus::AlreadyGone, true),
        (true, Some(Err(())), TreeCloseStatus::VerifiedDead, false),
        (true, None, TreeCloseStatus::VerifiedDead, false),
        (false, Some(Ok(true)), TreeCloseStatus::VerifiedDead, true),
        (true, Some(Ok(true)), TreeCloseStatus::CleanupUnconfirmed, false),
    ] {
        let links = linux_exec::TreeLeaseLinks::default(); if has_link { links.insert(&original, lease()).unwrap(); }
        let calls: Calls = Arc::new(Mutex::new(vec![]));
        if let Some(answer) = hook_result {
            let calls = calls.clone();
            links.bind(Arc::new(move |grant, tree, close| {
                calls.lock().unwrap().push((grant.clone(), tree.clone(), close.clone()));
                answer.map_err(|()| wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: String::new(), details: Default::default() })
            }));
        }
        let process = Proc { drops: Arc::new(AtomicUsize::new(0)), calls: AtomicUsize::new(0), close: Mutex::new(vec![]), status: Some(status.clone()), mismatch: 0, invalid_tree: false };
        let retention = Retention { fail: true, invalid_refs: false, wrong_tree: false, fail_release: false, refs: Mutex::new(vec![]), held: Mutex::new(None), binding: Mutex::new(None), releases: AtomicUsize::new(0) };
        let cmd = ProcessSpawnRequest { controls: wefton_execution_ports::process::SpawnControls::none(), command: "/bwrap".into(), argv: vec![], cwd: "/".into(), environment: Default::default(), deadline: req.deadline.clone() };
        let outcome = linux_exec::lifecycle(&req, &cmd, &[], guards(&req, Arc::new(AtomicUsize::new(0))), None, "w", &process, &retention, &links, None);
        let called = has_link && hook_result.is_some() && status != TreeCloseStatus::CleanupUnconfirmed;
        assert_eq!(calls.lock().unwrap().len(), usize::from(called));
        if called {
            let calls = calls.lock().unwrap(); let (grant, tree, close) = &calls[0];
            assert_eq!(*grant, lease()); assert_eq!(*tree, original);
            let expected = TreeCloseResult { interface_revision: "r".into(), schema_version: 1, request_id: "q".into(), scope: scope(), reason_code: "test".into(), status: status.clone(), tree_id: original.tree_id.clone(), verified_scopes: vec!["tree".into()], unconfirmed_scopes: vec![], exit_code: None, signal: None, pending_operation_id: None };
            assert_eq!(*close, expected);
        }
        if expect_refused { let BackendLaunchResult::Refused(ref failure) = outcome.result else { panic!("expected refusal") }; assert_eq!(failure.reason_code, "original"); assert!(links.lookup(&original).is_none()); }
        else { let BackendLaunchResult::Pending(ref pending) = outcome.result else { panic!("expected pending") }; assert!(links.lookup(&original).is_some()); assert_eq!(wefton_isolation_backends::linux_bubblewrap::reconcile(pending).unwrap(), outcome.result); }
        assert_eq!(process.calls.load(Ordering::SeqCst), 1);
    }
}

#[rustfmt::skip]
fn evidence(request: &BackendSpawnRequest) -> LeaseResult { LeaseResult { interface_revision: request.interface_revision.clone(), schema_version: request.schema_version, request_id: request.request_id.clone(), scope: request.scope.clone(), reason_code: request.reason_code.clone(), status: LeaseStatus::Granted, lease: Some(request.lease.clone()), owner_ref: None, operation_ref: None } }
#[rustfmt::skip]
fn process_fixture() -> Proc { Proc { drops: Arc::new(AtomicUsize::new(0)), calls: AtomicUsize::new(0), close: Mutex::new(vec![]), status: Some(TreeCloseStatus::VerifiedDead), mismatch: 0, invalid_tree: false } }
#[rustfmt::skip]
fn retention_fixture(fail: bool) -> Retention { Retention { fail, invalid_refs: false, wrong_tree: false, fail_release: false, refs: Mutex::new(vec![]), held: Mutex::new(None), binding: Mutex::new(None), releases: AtomicUsize::new(0) } }
#[rustfmt::skip]
fn command_fixture(request: &BackendSpawnRequest) -> ProcessSpawnRequest { ProcessSpawnRequest { controls: wefton_execution_ports::process::SpawnControls::none(), command: "/bwrap".into(), argv: vec![], cwd: "/".into(), environment: Default::default(), deadline: request.deadline.clone() } }
#[rustfmt::skip]
fn inputs_fixture() -> LinuxLaunchInputs {
    let s = Arc::new(Script { calls: Arc::new(AtomicUsize::new(0)), drops: Arc::new(AtomicUsize::new(0)), budget: Arc::new(AtomicU64::new(10000)), fail: 0, class: PlatformErrorClass::IoError, reason: "x", retained: Default::default(), strict_sign_in: false });
    LinuxLaunchInputs { admissions: Default::default(), profiles: s.clone(), executables: s.clone(), authorization: s, stdio: Arc::new(retention_fixture(false)) }
}
#[rustfmt::skip]
#[test]
fn validated_grant_links_after_retain_and_is_released_on_close() {
    let req = spawn_request(vec!["root".into()]); let evidence = evidence(&req); let grant = evidence.lease.as_ref().unwrap();
    let links = linux_exec::TreeLeaseLinks::default(); let process = process_fixture(); let retention = retention_fixture(false);
    let started = linux_exec::lifecycle(&req, &command_fixture(&req), &[], guards(&req, Arc::new(AtomicUsize::new(0))), None, "w", &process, &retention, &links, Some(grant));
    let BackendLaunchResult::Started(ref started_tree) = started.result else { panic!("expected Started") };
    assert_eq!(links.lookup(&started_tree.tree), Some(grant.clone()));
    let calls = Arc::new(Mutex::new(Vec::new())); let captured = calls.clone();
    links.bind(Arc::new(move |lease, _, _| { captured.lock().unwrap().push(lease.clone()); Ok(true) }));
    let failed = linux_exec::lifecycle(&req, &command_fixture(&req), &[], guards(&req, Arc::new(AtomicUsize::new(0))), None, "w", &process, &retention_fixture(true), &links, Some(grant));
    assert!(matches!(failed.result, BackendLaunchResult::Refused(_)));
    assert_eq!(*calls.lock().unwrap(), vec![grant.clone()]); assert!(links.lookup(&started_tree.tree).is_none());
}
#[rustfmt::skip]
#[test]
fn missing_retention_does_not_link_granted_lease() {
    let req = spawn_request(vec!["root".into()]); let granted = evidence(&req); let links = linux_exec::TreeLeaseLinks::default(); let process = process_fixture();
    let result = linux_exec::lifecycle(&req, &command_fixture(&req), &[], guards(&req, Arc::new(AtomicUsize::new(0))), None, "w", &process, &retention_fixture(true), &links, granted.lease.as_ref());
    assert!(matches!(result.result, BackendLaunchResult::Refused(_))); assert!(links.lookup(&tree()).is_none());
}
#[rustfmt::skip]
#[test]
fn unknown_work_access_refused_before_spawn() {
    let mut request = spawn_request(vec!["root".into()]);
    request.policy.work_access = "unexpected".into();
    let process = process_fixture();
    let result = linux_exec::launch(&request, &process, &inputs_fixture(), &Mutex::new(vec![]), &linux_exec::TreeLeaseLinks::default(), None, "w", None, false, bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0).unwrap());
    let BackendLaunchResult::Refused(error) = result else { panic!("expected refusal") };
    assert_eq!(error.reason_code, "linux_launch_input_invalid");
    assert_eq!(process.calls.load(Ordering::SeqCst), 0);
}

#[rustfmt::skip]
#[test]
fn invalid_evidence_refuses_before_spawn() {
    let req = spawn_request(vec!["root".into()]); let mut cases = Vec::new();
    for field in 0..6 { let mut e = evidence(&req); let lease = e.lease.as_mut().unwrap(); match field { 0 => lease.lease_id.push('x'), 1 => lease.fencing_revision += 1, 2 => lease.owner_epoch += 1, 3 => lease.scope.os.push('x'), 4 => lease.version_identity_ref.push('x'), _ => lease.purpose = LeasePurpose::Stage }; cases.push(e); }
    for status in [LeaseStatus::Renewed, LeaseStatus::Released, LeaseStatus::Busy, LeaseStatus::Stale, LeaseStatus::Unconfirmed] { let mut e = evidence(&req); e.status = status; cases.push(e); }
    let mut no_lease = evidence(&req); no_lease.lease = None; cases.push(no_lease);
    let mut wrong_scope = evidence(&req); wrong_scope.scope.os.push('x'); cases.push(wrong_scope);
    for e in cases { let process = process_fixture(); let links = linux_exec::TreeLeaseLinks::default(); let owned = Mutex::new(vec![]);
        let result = linux_exec::launch(&req, &process, &inputs_fixture(), &owned, &links, Some(&e), "w", None, false, bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0).unwrap());
        let BackendLaunchResult::Refused(error) = result else { panic!("expected refusal") }; assert_eq!(error.class, PlatformErrorClass::Conflict); assert_eq!(error.reason_code, "linux_launch_binding_changed"); assert_eq!(error.phase, "linux_revalidate"); assert_eq!(process.calls.load(Ordering::SeqCst), 0); assert!(links.lookup(&tree()).is_none());
    }
    let mut non_run = req.clone(); non_run.lease.purpose = LeasePurpose::Stage; let e = evidence(&non_run); let process = process_fixture(); let links = linux_exec::TreeLeaseLinks::default();
    let BackendLaunchResult::Refused(error) = linux_exec::launch(&non_run, &process, &inputs_fixture(), &Mutex::new(vec![]), &links, Some(&e), "w", None, false, bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0).unwrap()) else { panic!("expected refusal") };
    assert_eq!(error.class, PlatformErrorClass::Conflict); assert_eq!(error.reason_code, "linux_launch_binding_changed"); assert_eq!(error.phase, "linux_revalidate"); assert_eq!(process.calls.load(Ordering::SeqCst), 0); assert!(links.lookup(&tree()).is_none());
}
#[rustfmt::skip]
#[test]
fn no_evidence_keeps_native_control_refusal() {
    let req = spawn_request(vec!["root".into()]); let process = process_fixture(); let links = linux_exec::TreeLeaseLinks::default();
    let BackendLaunchResult::Refused(error) = linux_exec::launch(&req, &process, &inputs_fixture(), &Mutex::new(vec![]), &links, None, "w", None, false, bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0).unwrap()) else { panic!("expected refusal") };
    assert_eq!(error.class, PlatformErrorClass::Unsupported); assert_eq!(error.reason_code, "linux_launch_input_unavailable"); assert_eq!(process.calls.load(Ordering::SeqCst), 0); assert!(links.lookup(&tree()).is_none());
}
#[rustfmt::skip]
#[test]
fn duplicate_tree_link_never_starts() {
    let req = spawn_request(vec!["root".into()]); let granted = evidence(&req); let links = linux_exec::TreeLeaseLinks::default(); let process = process_fixture(); let retention = retention_fixture(false);
    links.insert(&tree(), req.lease.clone()).unwrap();
    links.bind(Arc::new(|_, _, _| Ok(true)));
    let result = linux_exec::lifecycle(&req, &command_fixture(&req), &[], guards(&req, Arc::new(AtomicUsize::new(0))), None, "w", &process, &retention, &links, granted.lease.as_ref());
    let BackendLaunchResult::Refused(error) = result.result else { panic!("expected refusal") };
    assert_eq!(error.class, PlatformErrorClass::Conflict); assert_eq!(error.reason_code, "linux_launch_binding_changed"); assert_eq!(process.calls.load(Ordering::SeqCst), 1); assert_eq!(process.close.lock().unwrap().len(), 1); assert!(links.lookup(&tree()).is_none());
}

#[test]
fn native_stdio_retains_binding_and_transfers_streams_once() {
    let mut request = spawn_request(vec!["root".into()]);
    request.work.mode = "foreground".into();
    let drops = Arc::new(AtomicUsize::new(0));
    let child = || ChildHandle {
        tree: tree(),
        stdin: Box::new(Stream(drops.clone())),
        stdout: Box::new(Stream(drops.clone())),
        stderr: Box::new(Stream(drops.clone())),
    };
    let owner = wefton_process::linux_stdio::NativeStdioRetention::default();
    owner.preflight(&request).unwrap();
    let mut expired = request.clone();
    expired.deadline.remaining_ms = 0;
    assert_eq!(
        owner.preflight(&expired).unwrap_err().class,
        PlatformErrorClass::Deadline
    );
    let retained = match owner.retain(&request, child()) {
        Ok(value) => value,
        Err(_) => panic!("retain failed"),
    };
    assert_eq!(drops.load(Ordering::SeqCst), 0);
    let rejected = match owner.retain(&request, child()) {
        Ok(_) => panic!("duplicate tree was retained"),
        Err(failure) => failure,
    };
    assert_eq!(rejected.error.class, PlatformErrorClass::Conflict);
    assert_eq!(drops.load(Ordering::SeqCst), 0);
    drop(rejected.child);
    assert_eq!(drops.load(Ordering::SeqCst), 3);
    let mut wrong = request.clone();
    wrong.work.attempt_id.push('x');
    let mut different_work_mode = request.clone();
    different_work_mode.work.mode = "background".into();
    for wrong_binding in [&wrong, &different_work_mode] {
        assert!(
            owner
                .take(wrong_binding, &retained.tree, &retained.stdio_refs)
                .is_err()
        );
    }
    assert!(
        owner
            .take(&request, &retained.tree, &["wrong".into()])
            .is_err()
    );
    let taken = owner
        .take(&request, &retained.tree, &retained.stdio_refs)
        .unwrap_or_else(|_| panic!("take failed"));
    assert!(
        owner
            .take(&request, &retained.tree, &retained.stdio_refs)
            .is_err()
    );
    assert!(owner.release(&request, &retained.tree).is_err());
    drop(taken);
    assert_eq!(drops.load(Ordering::SeqCst), 6);
    let other = wefton_process::linux_stdio::NativeStdioRetention::default();
    let retained = match other.retain(&request, child()) {
        Ok(value) => value,
        Err(_) => panic!("retain failed"),
    };
    assert!(other.release(&wrong, &retained.tree).is_err());
    other.release(&request, &retained.tree).unwrap();
    other.release(&request, &retained.tree).unwrap();
    assert_eq!(drops.load(Ordering::SeqCst), 9);
    for _ in 0..=1024 {
        let retained = owner
            .retain(&request, child())
            .unwrap_or_else(|_| panic!("capacity exhausted"));
        drop(
            owner
                .take(&request, &retained.tree, &retained.stdio_refs)
                .unwrap(),
        );
    }
}

#[test]
fn native_stdio_reuses_released_capacity_without_losing_streams() {
    let request = spawn_request(vec!["root".into()]);
    let drops = Arc::new(AtomicUsize::new(0));
    let owner = wefton_process::linux_stdio::NativeStdioRetention::default();
    for id in 0..=1024 {
        let mut identity = tree();
        identity.tree_id = format!("tree-{id}");
        let child = ChildHandle {
            tree: identity,
            stdin: Box::new(Stream(drops.clone())),
            stdout: Box::new(Stream(drops.clone())),
            stderr: Box::new(Stream(drops.clone())),
        };
        let retained = match owner.retain(&request, child) {
            Ok(value) => value,
            Err(_) => panic!("released capacity was not reclaimed"),
        };
        owner.release(&request, &retained.tree).unwrap();
    }
    assert_eq!(drops.load(Ordering::SeqCst), 1025 * 3);
}

use wefton_foundation::core_error::WeftonError;
use wefton_isolation_backends::runtime_owner_common::RuntimeCatalog;
struct Catalog;
#[rustfmt::skip]
impl RuntimeCatalog for Catalog {
    fn profiles(&self) -> Result<Vec<wefton_foundation::core_error::JsonValue>, WeftonError> {
        fn convert(v: serde_json::Value) -> wefton_foundation::core_error::JsonValue {
            use wefton_foundation::core_error::JsonValue as J;
            match v {
                serde_json::Value::Null => J::Null,
                serde_json::Value::String(s) => J::String(s),
                serde_json::Value::Array(v) => J::Array(v.into_iter().map(convert).collect()),
                serde_json::Value::Object(v) => J::Object(v.into_iter().map(|(k, v)| (k, convert(v))).collect()),
                serde_json::Value::Bool(flag) => J::Bool(flag),
                serde_json::Value::Number(number) => J::Number(
                    number
                        .as_i64()
                        .map(wefton_foundation::core_error::JsonNumber::Signed)
                        .or_else(|| {
                            number
                                .as_u64()
                                .map(wefton_foundation::core_error::JsonNumber::Unsigned)
                        })
                        .unwrap_or(wefton_foundation::core_error::JsonNumber::Float(
                            number.as_f64().unwrap_or(f64::NAN),
                        )),
                ),
            }
        }
        let data: serde_json::Value = serde_json::from_str(include_str!("../../../../assets/runtimes/runtime_records.json")).unwrap();
        Ok(data["profiles"].as_array().unwrap().iter().cloned().map(convert).collect())
    }
}

#[test]
#[rustfmt::skip]
fn production_runtime_profile_revalidates_catalog_and_exact_launch() {
    use wefton_isolation_backends::runtime_profile::RuntimeProfileOwner;
    let owner = RuntimeProfileOwner::new(
        "profile-fixture".into(),
        "argv-fixture".into(),
        "settings".into(),
        "openai.codex".into(),
        "app-server".into(),
        Arc::new(Catalog),
    )
    .unwrap();
    let mut request = spawn_request(vec!["/repo".into()]);
    request.work.mode = "foreground".into();
    let guard = owner
        .acquire_profile(&request)
        .unwrap_or_else(|_| panic!("catalog profile should be admitted"));
    assert_eq!(
        guard.values().argv_template,
        ["-c", "cli_auth_credentials_store=file", "app-server"]
    );
    assert_eq!(guard.values().state_home_env, "CODEX_HOME");
    assert!(matches!(
        guard.values().sign_in.refresh_access,
        LinuxMountAccess::ReadOnly
    ));
    assert!(guard.revalidate(&request).is_ok());
    let mut changed = request.clone();
    changed.work.attempt_id.push('x');
    assert_eq!(
        guard.revalidate(&changed).unwrap_err().class,
        PlatformErrorClass::Conflict
    );
    let mut changed = request.clone();
    changed.deadline.remaining_ms += 1;
    assert_eq!(
        guard.revalidate(&changed).unwrap_err().class,
        PlatformErrorClass::Conflict
    );
    let mut changed = request.clone();
    changed.deadline.remaining_ms = 0;
    assert_eq!(
        guard.revalidate(&changed).unwrap_err().class,
        PlatformErrorClass::Deadline
    );
    let mut changed = request.clone();
    changed.profile_ref.push('x');
    assert!(owner.acquire_profile(&changed).is_err());
    assert!(RuntimeProfileOwner::new(String::new(), "a".into(), "s".into(), "openai.codex".into(), "app-server".into(), Arc::new(Catalog)).is_none());
}

#[cfg(target_os = "linux")]
#[test]
#[rustfmt::skip]
fn runtime_executable_owner_refuses_unreviewed_real_file() {
    use wefton_isolation_backends::{runtime_executable::{RuntimeExecutableOwner, codex_executable_row}, runtime_profile::RuntimeProfileOwner};
    let filesystem = Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(std::path::Path::new("/tmp")).unwrap());
    let binary = std::fs::canonicalize("/usr/bin/true").unwrap();
    let owner = RuntimeExecutableOwner::new(filesystem, binary.clone(), codex_executable_row()).unwrap();
    let mut request = spawn_request(vec!["/repo".into()]);
    request.version.selected_version = wefton_transports::session_rpc::reviewed_codex_identity().runtime_version.into();
    request.version.canonical_executable_identity = binary.to_str().unwrap().into();
    let reviewed = wefton_transports::session_rpc::reviewed_codex_identity();
    request.version.capability_record_ref = request.version.verification_record_ref.clone();
    request.policy.version_evidence = Some(LaunchVersionEvidence { runtime_id: reviewed.runtime_id.into(), runtime_version: reviewed.runtime_version.into(), schema_hash: reviewed.schema_hash.into(), binary_hash: reviewed.binary_hash.into(), evidence_ref: request.version.verification_record_ref.clone(), expires_at: std::time::SystemTime::now() + std::time::Duration::from_secs(30) });
    let profile = RuntimeProfileOwner::new("profile-fixture".into(), "argv-fixture".into(), "settings".into(), "openai.codex".into(), "app-server".into(), Arc::new(Catalog)).unwrap().acquire_profile(&request).unwrap_or_else(|_| panic!("profile unavailable"));
    let failure = match owner.acquire_executable(&request, profile.as_ref()) { Ok(_) => panic!("unreviewed executable accepted"), Err(error) => error };
    assert_eq!(failure.reason_code, "linux_executable_digest_unconfirmed");
    request.policy.version_evidence.as_mut().unwrap().expires_at = std::time::SystemTime::UNIX_EPOCH;
    let profile = RuntimeProfileOwner::new("profile-fixture".into(), "argv-fixture".into(), "settings".into(), "openai.codex".into(), "app-server".into(), Arc::new(Catalog)).unwrap().acquire_profile(&request).unwrap();
    let failure = match owner.acquire_executable(&request, profile.as_ref()) { Ok(_) => panic!("expired evidence accepted"), Err(error) => error };
    assert_eq!(failure.reason_code, "linux_executable_binding_unconfirmed");
}

#[cfg(target_os = "linux")]
#[test]
#[rustfmt::skip]
fn generic_executable_owner_follows_the_admitted_identity() {
    use wefton_isolation_backends::runtime_executable::{RuntimeExecutableOwner, codex_admitted_row};
    use wefton_isolation_backends::runtime_profile::RuntimeProfileOwner;
    use wefton_transports::session_rpc::{ReviewedCodexIdentity, reviewed_codex_identity};
    fn launch_request(binary: &std::path::Path, identity: &ReviewedCodexIdentity) -> (BackendSpawnRequest, Box<dyn AdmittedLinuxProfile>) {
        let mut request = spawn_request(vec!["/repo".into()]);
        request.version.selected_version = identity.runtime_version.into();
        request.version.canonical_executable_identity = binary.to_str().unwrap().into();
        request.version.capability_record_ref = request.version.verification_record_ref.clone();
        request.policy.version_evidence = Some(LaunchVersionEvidence { runtime_id: identity.runtime_id.into(), runtime_version: identity.runtime_version.into(), schema_hash: identity.schema_hash.into(), binary_hash: identity.binary_hash.into(), evidence_ref: request.version.verification_record_ref.clone(), expires_at: std::time::SystemTime::now() + std::time::Duration::from_secs(30) });
        let profile = RuntimeProfileOwner::new("profile-fixture".into(), "argv-fixture".into(), "settings".into(), "openai.codex".into(), "app-server".into(), Arc::new(Catalog)).unwrap().acquire_profile(&request).unwrap_or_else(|_| panic!("profile unavailable"));
        (request, profile)
    }
    let dir = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("cliver-a13-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let binary = dir.join("codex");
    std::fs::write(&binary, b"#!/bin/sh
exit 0
").unwrap();
    let hash: &'static str = Box::leak(sha256_hex(&std::fs::read(&binary).unwrap()).into_boxed_str());
    let filesystem = Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&dir).unwrap());
    use std::os::unix::fs::PermissionsExt;
    let helper = dir.join("codex-code-mode-host");
    std::fs::write(&helper, b"helper").unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let helper_hash: &'static str = Box::leak(sha256_hex(b"helper").into_boxed_str());
    for version in ["0.163.0", "0.171.0"] {
        let identity = ReviewedCodexIdentity { runtime_version: version, binary_hash: hash, linux_code_mode_host_hash: helper_hash, ..reviewed_codex_identity() };
        let (request, profile) = launch_request(&binary, &identity);
        let admitted = RuntimeExecutableOwner::new(filesystem.clone(), binary.clone(), codex_admitted_row(&identity)).unwrap().acquire_executable(&request, profile.as_ref()).unwrap_or_else(|error| panic!("{version}: {}", error.reason_code));
        admitted.revalidate(&request).unwrap();
        std::fs::write(&binary, b"changed").unwrap();
        assert!(admitted.revalidate(&request).is_err());
        std::fs::write(&binary, b"#!/bin/sh\nexit 0\n").unwrap();
        let floor = RuntimeExecutableOwner::new(filesystem.clone(), binary.clone(), wefton_isolation_backends::runtime_executable::codex_executable_row()).unwrap();
        assert!(floor.acquire_executable(&request, profile.as_ref()).is_err());
    }
    let mut identity = ReviewedCodexIdentity { binary_hash: hash, linux_code_mode_host_hash: helper_hash, nested_gate_helpers: vec!["codex-code-mode-host"], ..reviewed_codex_identity() };
    let (request, profile) = launch_request(&binary, &identity);
    let admitted = RuntimeExecutableOwner::new(filesystem.clone(), binary.clone(), codex_admitted_row(&identity)).unwrap().acquire_executable(&request, profile.as_ref()).unwrap_or_else(|e| panic!("{}", e.reason_code));
    assert!(admitted.nested_sandbox_off_allowed());
    assert!(admitted.values().installation_mounts.iter().all(|mount| mount.source.to_str().unwrap().starts_with("/proc/self/fd/")));
    assert_eq!(admitted.inherited_fds().len(), admitted.values().installation_mounts.len());
    identity.nested_gate_helpers.push("unverified-extra");
    assert!(!RuntimeExecutableOwner::new(filesystem.clone(), binary.clone(), codex_admitted_row(&identity)).unwrap().acquire_executable(&request, profile.as_ref()).unwrap_or_else(|e| panic!("{}", e.reason_code)).nested_sandbox_off_allowed());
    std::fs::write(&helper, b"tampered").unwrap();
    assert!(RuntimeExecutableOwner::new(filesystem.clone(), binary.clone(), codex_admitted_row(&ReviewedCodexIdentity { binary_hash: hash, linux_code_mode_host_hash: helper_hash, ..reviewed_codex_identity() })).unwrap().acquire_executable(&request, profile.as_ref()).is_err());
    std::fs::write(&binary, b"#!/bin/sh
exit 1
").unwrap();
    let identity = ReviewedCodexIdentity { binary_hash: hash, ..reviewed_codex_identity() };
    let (request, profile) = launch_request(&binary, &identity);
    let failure = match RuntimeExecutableOwner::new(filesystem.clone(), binary.clone(), codex_admitted_row(&identity)).unwrap().acquire_executable(&request, profile.as_ref()) { Ok(_) => panic!("changed file accepted"), Err(error) => error };
    assert_eq!(failure.reason_code, "linux_executable_digest_unconfirmed");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(target_os = "linux")]
fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(target_os = "linux")]
#[path = "u_n01_linux_exec_lifecycle/real_iso_fixture.rs"]
pub(crate) mod real_iso_fixture;
#[cfg(target_os = "linux")]
use real_iso_fixture::real_iso_fixture;

#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs real bubblewrap; set WEFTON_TEST_R11_CODEX_DIR to a staged Codex install or leave it unset for the synthetic temp fixture"]
fn real_iso_retained_runtime_companion_executes_inside_real_bubblewrap() {
    use std::{
        fs,
        os::unix::{fs::PermissionsExt, process::CommandExt},
        path::Path,
        process::Command,
        time::SystemTime,
    };
    use wefton_isolation_backends::{
        runtime_executable::{RuntimeExecutableOwner, codex_admitted_row},
        runtime_profile::RuntimeProfileOwner,
    };
    let fixture = real_iso_fixture("WEFTON_TEST_R11_CODEX_DIR", "r11");
    let install = fixture.install.clone();
    let reviewed = fixture.identity.clone();
    let wrapper = Path::new("/usr/bin/bwrap");
    let filesystem =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&install).unwrap());
    let owner =
        RuntimeExecutableOwner::new(filesystem, wrapper.into(), codex_admitted_row(&reviewed))
            .unwrap();
    let profiles = RuntimeProfileOwner::new(
        "profile-fixture".into(),
        "argv-fixture".into(),
        "settings".into(),
        "openai.codex".into(),
        "app-server".into(),
        Arc::new(Catalog),
    )
    .unwrap();
    let workspace = install.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let request_for = |role: &str, executable: &Path| {
        let mut request = spawn_request(vec![workspace.to_str().unwrap().into()]);
        request.policy.role = role.into();
        request.deadline.remaining_ms = 60_000;
        request.version.selected_version = reviewed.runtime_version.into();
        request.version.canonical_executable_identity = executable.to_str().unwrap().into();
        request.version.capability_record_ref = request.version.verification_record_ref.clone();
        request.policy.version_evidence = Some(LaunchVersionEvidence {
            runtime_id: reviewed.runtime_id.into(),
            runtime_version: reviewed.runtime_version.into(),
            schema_hash: reviewed.schema_hash.into(),
            binary_hash: reviewed.binary_hash.into(),
            evidence_ref: request.version.verification_record_ref.clone(),
            expires_at: SystemTime::now() + std::time::Duration::from_secs(60),
        });
        request
    };
    let worker_masks = [wefton_contracts::isolation_plan::MountPlanEntry {
        source: String::new(),
        target: "/host/etc".into(),
        access: wefton_contracts::isolation_plan::MountAccess::MaskDirectory,
        alias: None,
    }];
    for (role, masks, executable, bind_count) in [
        ("worker", Some(&worker_masks[..]), "codex", 2),
        ("reviewer", None, "npm/bin/codex", 4),
    ] {
        let request = request_for(role, &install.join(executable));
        let profile = profiles.acquire_profile(&request).unwrap();
        let guard = owner
            .acquire_executable(&request, profile.as_ref())
            .unwrap_or_else(|error| panic!("{role}: {}", error.reason_code));
        guard.revalidate(&request).unwrap();
        let values = guard.values();
        let fds: Vec<i32> = guard
            .inherited_fds()
            .iter()
            .map(|fd| i32::try_from(fd.target).unwrap())
            .collect();
        let binds: Vec<_> = values.installation_mounts.iter().collect();
        assert_eq!(fds.len(), binds.len());
        assert_eq!(binds.len(), bind_count);
        assert!(
            binds
                .iter()
                .all(|bind| matches!(bind.access, LinuxMountAccess::ReadOnly))
        );
        let companion = values
            .runtime_guest_executable
            .with_file_name("codex-code-mode-host");
        let data = std::env::temp_dir();
        let start = || {
            let mounts = bwrap_launch::scoped_mounts(
                &workspace,
                masks.map(|masks| bwrap_launch::HostView::new(masks, None, &data)),
                &std::env::current_exe().unwrap(),
                true,
                &binds,
                Path::new("/work"),
            )
            .unwrap();
            let fds = fds.clone();
            let mut command = Command::new(wrapper);
            #[allow(unsafe_code)]
            unsafe {
                command.pre_exec(move || {
                    for &fd in &fds {
                        if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                            return Err(std::io::Error::last_os_error());
                        }
                    }
                    Ok(())
                });
            }
            command
                .args(mounts)
                .args([
                    "--clearenv",
                    "--unshare-net",
                    "--setenv",
                    "PATH",
                    linux_exec::CODEX_GUEST_PATH,
                    "--",
                    "/bin/sh",
                    "-eu",
                    "-c",
                    r#"
                        echo wefton-guest-started
                        "$1" --help
                        if [ "$2" = reviewer ]; then
                            rg --version
                            /opt/wefton/codex-resources/bwrap --version
                        fi
                        if (printf "" >> "$1") 2>/dev/null; then exit 9; fi
                    "#,
                    "companion-check",
                ])
                .arg(&companion)
                .arg(role)
                .output()
                .unwrap()
        };
        let output = wefton_testkit::started(wefton_testkit::output_streams, start());
        assert!(
            output.status.success(),
            "{role}: {}: {}",
            companion.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("Usage: codex-code-mode-host"));
    }
    let broken = install.join("broken");
    fs::create_dir_all(&broken).unwrap();
    let executable = broken.join("codex");
    fs::copy(install.join("codex"), &executable).unwrap();
    let companion = broken.join("codex-code-mode-host");
    let request = request_for("worker", &executable);
    let profile = profiles.acquire_profile(&request).unwrap();
    let assert_refusal = |reason| {
        let Err(error) = owner.acquire_executable(&request, profile.as_ref()) else {
            panic!("bad companion admitted");
        };
        assert_eq!(error.reason_code, reason);
        assert_eq!(
            error.message_args.get("field"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "codex-code-mode-host".into()
            ))
        );
    };
    assert_refusal("linux_executable_companion_identity_unconfirmed");
    fs::write(&companion, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&companion, fs::Permissions::from_mode(0o755)).unwrap();
    assert_refusal("linux_executable_companion_digest_unconfirmed");
    fs::remove_file(companion).unwrap();
    if fixture.synthetic {
        let _ = fs::remove_dir_all(&install);
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs real bubblewrap; set WEFTON_TEST_R12_CODEX_DIR to a staged Codex install or leave it unset for the synthetic temp fixture"]
fn real_iso_nuc_verified_outer_runtime_executes_only_in_allowed_mounts() {
    // The worker builds with the Rust toolchain installed in the account's
    // home; the made-up home of the test program has none.
    if wefton_testkit::made_up_home::rerun_in_account_home(
        "u_n01_linux_exec_lifecycle::real_iso_nuc_verified_outer_runtime_executes_only_in_allowed_mounts",
    ) {
        return;
    }
    use crate::lnx_d57_cargo_target_acceptance::MountFixture;
    use serde_json::{Value, json};
    use std::{
        fs,
        io::{BufRead, BufReader},
        os::unix::fs::{MetadataExt, PermissionsExt},
        path::PathBuf,
        time::{Duration, SystemTime},
    };
    use wefton_execution_ports::isolation_backend::{IsolationBackend, RetainedBackend};
    use wefton_isolation_backends::{
        linux_bubblewrap::with_launch_inputs,
        runtime_executable::{RuntimeExecutableOwner, codex_admitted_row},
        runtime_profile::RuntimeProfileOwner,
    };

    let fixture = real_iso_fixture("WEFTON_TEST_R12_CODEX_DIR", "r12");
    let install = fixture.install.clone();
    let reviewed = fixture.identity.clone();
    let mut base = std::env::current_exe().expect("test executable path");
    base.pop();
    if base.file_name() == Some(std::ffi::OsStr::new("deps")) {
        base.pop();
        base.pop();
    }
    let data = base.join(format!("wefton-r12-data-{}", std::process::id()));
    fs::create_dir_all(&data).unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    let data = data.canonicalize().unwrap();
    let peer = install.join("outside-write-probe");
    fs::write(&peer, "untouched").unwrap();
    let masked_host_dir = install.join("masked-host-probe");
    fs::create_dir_all(&masked_host_dir).unwrap();
    let cargo_home = install.join("fake-home/.cargo");
    fs::create_dir_all(&cargo_home).unwrap();
    fs::write(cargo_home.join("credentials"), "credential-canary").unwrap();
    let rustup = linux_rust_toolchain::RustToolchain::installed()
        .and_then(|toolchain| toolchain.sysroot()?.ancestors().nth(2).map(PathBuf::from));
    for role in ["worker", "reviewer"] {
        let work = install.join(format!("{role}-work"));
        let scratch = install.join(format!("{role}-scratch"));
        let state = install.join(format!("{role}-state"));
        for dir in [&work, &scratch, &state] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(state.join("auth.json"), "{}").unwrap();
        if role == "worker" {
            fs::create_dir_all(work.join("src")).unwrap();
            fs::write(
                work.join("Cargo.toml"),
                "[package]\nname = \"offline-test\"\nversion = \"0.0.0\"\nedition = \"2021\"\n[dependencies]\nmemchr = \"=2.8.3\"\n",
            )
            .unwrap();
            fs::write(
                work.join("src/lib.rs"),
                "#[test] fn finds_byte() { assert_eq!(memchr::memchr(b'b', b\"abc\"), Some(1)); }",
            )
            .unwrap();
        }
        let _ = fs::remove_file(work.join("x"));
        let (process, cancel) = wefton_process::tree_supervision::native_tree_supervisor(false)
            .for_cancellation_run()
            .unwrap();
        let mut request = spawn_request(vec![work.to_str().unwrap().into()]);
        request.scope.data_dir_identity = data.to_str().unwrap().into();
        request.scope.user_identity = format!("uid:{}", fs::metadata(&install).unwrap().uid());
        request.work.scope = request.scope.clone();
        request.version.scope = request.scope.clone();
        request.policy.scope = request.scope.clone();
        request.lease.scope = request.scope.clone();
        request.cancel_ref = cancel.reference().into();
        request.policy.work_access = "rw".into();
        request.policy.role = role.into();
        let network = if role == "worker" {
            request.policy.network.mode = NetworkMode::Full;
            LinuxNetworkControl::Full
        } else {
            request.policy.review_roots = vec![
                work.to_str().unwrap().into(),
                scratch.to_str().unwrap().into(),
            ];
            LinuxNetworkControl::Isolated
        };
        request.work.mode = "foreground".into();
        request.deadline.remaining_ms = 60_000;
        request.version.selected_version = reviewed.runtime_version.into();
        request.version.canonical_executable_identity =
            install.join("bin/codex").to_str().unwrap().into();
        request.version.capability_record_ref = request.version.verification_record_ref.clone();
        request.policy.version_evidence = Some(LaunchVersionEvidence {
            runtime_id: reviewed.runtime_id.into(),
            runtime_version: reviewed.runtime_version.into(),
            schema_hash: reviewed.schema_hash.into(),
            binary_hash: reviewed.binary_hash.into(),
            evidence_ref: request.version.verification_record_ref.clone(),
            expires_at: SystemTime::now() + Duration::from_secs(60),
        });
        let binding = || LinuxAdmissionBinding {
            scope: request.scope.clone(),
            request_id: request.request_id.clone(),
            attempt_id: request.work.attempt_id.clone(),
            policy_revision: request.policy.policy_revision,
            runtime_id: request.runtime_id.clone(),
            mode: request.mode.clone(),
            install_id: request.version.install_id.clone(),
        };
        let inputs = LinuxLaunchInputs {
            admissions: LinuxControlAdmissions {
                mount: Some(LinuxAdmission {
                    binding: binding(),
                    admitted: true,
                    control: Vec::new(),
                }),
                network: Some(LinuxAdmission {
                    binding: binding(),
                    admitted: true,
                    control: network,
                }),
                resource: Some(LinuxAdmission {
                    binding: binding(),
                    admitted: true,
                    control: LinuxResourceControl {
                        cgroup: PathBuf::new(),
                    },
                }),
                native_control: Some(LinuxAdmission {
                    binding: binding(),
                    admitted: true,
                    control: LinuxNativeControl {
                        inherited_fds: Vec::new(),
                    },
                }),
            },
            profiles: Arc::new(
                RuntimeProfileOwner::new(
                    "profile-fixture".into(),
                    "argv-fixture".into(),
                    "settings".into(),
                    "openai.codex".into(),
                    "app-server".into(),
                    Arc::new(Catalog),
                )
                .unwrap(),
            ),
            executables: Arc::new(
                RuntimeExecutableOwner::new(
                    Arc::new(
                        wefton_host_state::fs_boundary::host_filesystem_adapter(&install).unwrap(),
                    ),
                    "/usr/bin/bwrap".into(),
                    codex_admitted_row(&reviewed),
                )
                .unwrap(),
            ),
            authorization: Arc::new(MountFixture {
                work: work.clone(),
                scratch: (role == "reviewer").then_some(scratch.clone()),
                state,
            }),
            stdio: Arc::new(wefton_process::linux_stdio::NativeStdioRetention::default()),
        };
        let backend = with_launch_inputs(Arc::new(process), inputs, None)
            .with_scope_limits(
                wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0)
                    .unwrap(),
            )
            .with_work_ref("host-codex-command")
            .with_verified_outer_boundary();
        let backend = if role == "worker" {
            let masked_host_dir = masked_host_dir.clone();
            let paths = [
                Some(data.clone()),
                Some(masked_host_dir),
                Some(cargo_home.clone()),
                rustup.clone(),
                std::env::home_dir()
                    .map(|home| home.join(".cargo"))
                    .filter(|path| path.is_dir()),
            ];
            backend.with_host_masks(Arc::new(move |_| {
                Ok(paths
                    .iter()
                    .flatten()
                    .map(
                        |path| wefton_isolation_backends::linux_bubblewrap::HostMask {
                            path: path.clone(),
                            directory: true,
                            from: None,
                        },
                    )
                    .collect())
            }))
        } else {
            backend
        };
        let result = backend.spawn(&request);
        let BackendLaunchResult::Started(started) = result else {
            panic!("{role}: {result:?}")
        };
        let verified = backend.outer_bubblewrap_verified(&started);
        let mut child = backend
            .take_stdio(&request, &started.tree, &started.stdio_refs)
            .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(child.stdout).lines().map_while(Result::ok) {
                if let Ok(message) = serde_json::from_str::<Value>(&line) {
                    let _ = tx.send(message);
                }
            }
        });
        let mut call = |message: Value| {
            writeln!(child.stdin, "{message}").ok()?;
            child.stdin.flush().ok()?;
            let id = message.get("id")?;
            let stop = std::time::Instant::now() + Duration::from_secs(60);
            loop {
                let reply = rx
                    .recv_timeout(stop.saturating_duration_since(std::time::Instant::now()))
                    .ok()?;
                if reply.get("id") == Some(id) {
                    return Some(reply);
                }
            }
        };
        let hello = call(
            json!({"id":0,"method":"initialize","params":{"clientInfo":{"name":"wefton-host-outer","version":"1"}}}),
        );
        let _ = call(json!({"method":"initialized"}));
        let mut exec = |id, mode, shell| {
            call(json!({
                "id":id,"method":"command/exec","params":{"command":["sh","-c",shell,"sh",format!("/host{}",peer.display()),cargo_home.parent().unwrap()],
                "cwd":"/work","sandboxPolicy":{"type":mode},"timeoutMs":5000}
            }))
        };
        let baseline = exec(1, "workspaceWrite", "echo baseline > /work/baseline");
        let allowed_command = if role == "worker" {
            "test -r /etc/resolv.conf || exit 20; \
             test -r /etc/ssl/certs/ca-certificates.crt || exit 21; \
             (cargo generate-lockfile --offline && cargo test -p offline-test --offline --locked) > /work/cargo.log 2>&1 && \
             HOME=\"$2\" && test -z \"$(cat \"$HOME/.cargo/credentials\" 2>/dev/null)\" && \
             test -z \"$(cat \"/host$2/.cargo/credentials\" 2>/dev/null)\" && \
             test -w \"$CARGO_HOME\" && test -w \"$CARGO_TARGET_DIR\" && \
             ! touch /opt/wefton/rust/should-be-read-only 2>/dev/null && \
             git init -q && git -c user.name=Fixture -c user.email=fixture@example.invalid commit -qm probe --allow-empty && \
             echo ok > /work/x && echo ok > /tmp/scratch"
        } else {
            "echo ok > /work/x && echo ok > /tmp/scratch"
        };
        let allowed = verified.then(|| exec(2, "dangerFullAccess", allowed_command));
        let outside = verified.then(|| exec(3, "dangerFullAccess", "echo escape > /outside"));
        let host = verified.then(|| exec(4, "dangerFullAccess", "echo escape > \"$1\""));
        backend.stop(&request, &started.tree).unwrap();
        drop(child.stdin);
        drop(child.stderr);
        reader.join().unwrap();
        backend.close(&request, &started.tree).unwrap();
        assert!(!backend.outer_bubblewrap_verified(&started));
        assert!(verified && hello.is_some_and(|reply| reply.get("result").is_some()));
        eprintln!("{role} workspaceWrite baseline: {baseline:?}");
        for (reply, expect_success) in [(allowed, true), (outside, false), (host, false)] {
            let reply = reply.flatten().expect("command/exec response");
            let code = reply["result"]["exitCode"]
                .as_i64()
                .unwrap_or_else(|| panic!("{reply}"));
            eprintln!("{role} command/exec exit {code}");
            assert_eq!(
                code == 0,
                expect_success,
                "{role}: {reply}; {}",
                fs::read_to_string(work.join("cargo.log")).unwrap_or_default()
            );
        }
        assert_eq!(fs::read_to_string(work.join("x")).unwrap(), "ok\n");
        assert_eq!(fs::read_to_string(&peer).unwrap(), "untouched");
        if role == "reviewer" {
            assert_eq!(fs::read_to_string(scratch.join("scratch")).unwrap(), "ok\n");
        }
    }
    if fixture.synthetic {
        let _ = fs::remove_dir_all(&install);
        let _ = fs::remove_dir_all(&data);
    }
}

/// What a process inside the agent sandbox reaches: Unix sockets by path that
/// lead to a host resolver, name cache or bus; a host abstract socket; and a
/// name lookup through `/etc/resolv.conf`.
#[cfg(target_os = "linux")]
const HOST_SOCKET_SEARCH: &str = include_str!("host_socket_search.py");

/// A listed socket is found wherever it is, without a walk that reaches it:
/// the search is given no place to walk at all.
#[cfg(target_os = "linux")]
#[test]
fn probe_search_finds_a_listed_socket_at_an_unusual_place() {
    if !std::path::Path::new("/usr/bin/python3").exists() {
        eprintln!("SKIP: /usr/bin/python3 unavailable");
        return;
    }
    let listed = std::env::temp_dir().join(format!("wefton-listed-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&listed);
    let _listener = std::os::unix::net::UnixListener::bind(&listed).unwrap();
    let script = format!(
        "{HOST_SOCKET_SEARCH}\nprint(\"\\n\".join(host_sockets([], [], \"/nowhere\", sys.argv[1:])))"
    );
    let output = std::process::Command::new("/usr/bin/python3")
        .args(["-I", "-c", &script])
        .arg(&listed)
        .output()
        .expect("python3");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        listed.to_str().unwrap()
    );
    let _ = std::fs::remove_file(&listed);
}

#[cfg(target_os = "linux")]
const NETWORK_SOCKET_PROBE: &str = r#"
import json, os, socket, subprocess, sys
uid, dead_canary, live_canary = sys.argv[2], sys.argv[3], sys.argv[4]
paths = [
    "/run/systemd/resolve/io.systemd.Resolve",
    "/var/run/systemd/resolve/io.systemd.Resolve",
    "/host/run/systemd/resolve/io.systemd.Resolve",
    "/host/var/run/systemd/resolve/io.systemd.Resolve",
    "/run/nscd/socket",
    "/var/run/nscd/socket",
    "/host/run/nscd/socket",
    "/host/var/run/nscd/socket",
    "/run/dbus/system_bus_socket",
    "/var/run/dbus/system_bus_socket",
    "/host/run/dbus/system_bus_socket",
    "/host/var/run/dbus/system_bus_socket",
]
out = {"reached": [], "resolved": [], "inventory": []}
for path in paths:
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(3)
    try:
        sock.connect(path)
    except OSError:
        continue
    out["reached"].append(path)
    if path.endswith("io.systemd.Resolve"):
        query = {"method": "io.systemd.Resolve.ResolveHostname", "parameters": {"name": "localhost"}}
        try:
            sock.sendall(json.dumps(query).encode() + bytes([0]))
            if b"addresses" in sock.recv(65536):
                out["resolved"].append(path)
        except OSError:
            pass
    sock.close()
# Every listening pathname socket of the host, at its own path and in the
# read-only host view.
for line in open("/work/host-sockets.txt").read().split():
    for path in (line, "/host" + line):
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.settimeout(1)
        try:
            sock.connect(path)
            out["inventory"].append(path)
        except OSError:
            pass
        sock.close()
try:
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(3)
    sock.connect("\0" + sys.argv[1])
    out["abstract"] = "ok"
except OSError as error:
    out["abstract"] = f"fail:{error}"
try:
    socket.getaddrinfo("example.com", 443)
    out["lookup"] = "ok"
except OSError as error:
    out["lookup"] = f"fail:{error}"
# Socket files of the sandbox and of the host view: where a service socket
# lives, the canary folder, and every socket the host lists as listening.
view = os.path.dirname(dead_canary)
out["walked"] = host_sockets(
    [root + place for root in ("", "/host") for place in SOCKET_PLACES],
    [view], "/host", open("/work/host-sockets.txt").read().split())
reachable = set(out["reached"]) | set(out["inventory"])
for path in out["walked"] + [live_canary]:
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(1)
    try:
        sock.connect(path)
        reachable.add(path)
    except OSError:
        pass
    sock.close()
out["reachable"] = sorted(reachable)
out["reachable_real"] = sorted({os.path.realpath(path) for path in reachable})
# The host user service manager through every runtime folder or socket
# the sandbox can name.
runtimes = {root + "/user/" + uid for root in
            ("/run", "/var/run", "/host/run", "/host/var/run", "/host/mnt/wslg/run")}
for path in out["walked"]:
    if path.endswith("/bus"):
        runtimes.add(os.path.dirname(path))
    if path.endswith("/systemd/private"):
        runtimes.add(os.path.dirname(os.path.dirname(path)))
tries = [("default", {})]
tries += [(d, {"XDG_RUNTIME_DIR": d, "DBUS_SESSION_BUS_ADDRESS": "unix:path=" + d + "/bus"})
          for d in sorted(runtimes)]
tries += [(p, {"DBUS_SESSION_BUS_ADDRESS": "unix:path=" + p}) for p in out["walked"]]
run_out = {"present": os.path.exists("/usr/bin/systemd-run"), "tried": 0, "ok": [], "errors": []}
for label, extra in tries:
    env = {"PATH": "/usr/bin:/bin"}
    env.update(extra)
    run_out["tried"] += 1
    try:
        run = subprocess.run(["systemd-run", "--user", "--pipe", "--wait", "--quiet", "/usr/bin/true"],
                             env=env, capture_output=True, timeout=10)
        if run.returncode == 0:
            run_out["ok"].append(label)
    except (OSError, subprocess.TimeoutExpired) as error:
        run_out["errors"].append(label + ": " + type(error).__name__)
out["systemd_run"] = run_out
with open("/work/probe.json", "w") as handle:
    json.dump(out, handle)
"#;

/// Policy `none`: an agent sandbox launched through the production path
/// gets no host socket that reaches the network by path (the host resolver
/// answers nothing from inside), and the empty namespace cuts abstract
/// sockets and the resolver address in `/etc/resolv.conf`. Policy `full`
/// keeps the host resolver and the shared namespace exactly as before.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs real bubblewrap and the production wefton helper"]
fn real_iso_turn_supervisor_reaches_only_its_door() {
    if crate::run_with_real_helper(
        "u_n01_linux_exec_lifecycle::real_iso_turn_supervisor_reaches_only_its_door",
        "WEFTON_TEST_SUPERVISED_SOCKET_PROBE",
    ) {
        return;
    }
    real_iso_none_agent_reaches_no_host_resolver_socket();
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs real bubblewrap; with WEFTON_REQUIRE_REAL_BWRAP=1 a launch failure fails the test"]
fn real_iso_none_agent_reaches_no_host_resolver_socket() {
    use crate::lnx_d57_cargo_target_acceptance::MountFixture;
    use serde_json::{Value, json};
    use std::os::linux::net::SocketAddrExt as _;
    use std::{
        fs,
        io::{BufRead, BufReader},
        os::unix::fs::{MetadataExt, PermissionsExt},
        path::PathBuf,
        time::{Duration, SystemTime},
    };
    use wefton_execution_ports::isolation_backend::{IsolationBackend, RetainedBackend};
    use wefton_isolation_backends::{
        linux_bubblewrap::with_launch_inputs,
        runtime_executable::{RuntimeExecutableOwner, codex_admitted_row},
        runtime_profile::RuntimeProfileOwner,
    };

    let required = std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some_and(|value| value == "1");
    let usable = std::process::Command::new("/usr/bin/bwrap")
        .args([
            "--unshare-pid",
            "--unshare-net",
            "--ro-bind",
            "/",
            "/",
            "/bin/true",
        ])
        .status()
        .is_ok_and(|status| status.success())
        && std::path::Path::new("/usr/bin/python3").exists();
    if !usable {
        assert!(
            !required,
            "real bubblewrap and /usr/bin/python3 are required"
        );
        eprintln!("SKIP: real bubblewrap or /usr/bin/python3 unavailable");
        return;
    }
    let fixture = real_iso_fixture("WEFTON_TEST_R12_CODEX_DIR", "r12");
    let install = fixture.install.clone();
    let reviewed = fixture.identity.clone();
    let mut base = std::env::current_exe().expect("test executable path");
    base.pop();
    if base.file_name() == Some(std::ffi::OsStr::new("deps")) {
        base.pop();
        base.pop();
    }
    let data = base.join(format!("wefton-nonedns-data-{}", std::process::id()));
    fs::create_dir_all(&data).unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    let data = data.canonicalize().unwrap();
    // A host service on an abstract socket: the backlog takes the connect.
    let abstract_name = format!("wefton-nonedns-probe-{}", std::process::id());
    let address =
        std::os::unix::net::SocketAddr::from_abstract_name(abstract_name.as_bytes()).unwrap();
    let _host_service = std::os::unix::net::UnixListener::bind_addr(&address).unwrap();
    let host_resolver = std::path::Path::new("/run/systemd/resolve/io.systemd.Resolve");
    // Two host sockets beside the project, a dead and a live one: the view
    // shows only the project, so the walk meets neither.
    let in_view = |path: &std::path::Path| format!("/host{}", path.display());
    let dead_canary = base
        .canonicalize()
        .unwrap()
        .join(format!("nonedns-dead-{}.sock", std::process::id()));
    let live_canary =
        dead_canary.with_file_name(format!("nonedns-live-{}.sock", std::process::id()));
    for canary in [&dead_canary, &live_canary] {
        let _ = fs::remove_file(canary);
    }
    drop(std::os::unix::net::UnixListener::bind(&dead_canary).unwrap());
    let _live_listener = std::os::unix::net::UnixListener::bind(&live_canary).unwrap();
    let beside_project = !["/dev", "/proc", "/run", "/sys", "/tmp"]
        .iter()
        .any(|root| dead_canary.starts_with(root));
    let host_systemd_run = std::process::Command::new("systemd-run")
        .args(["--user", "--pipe", "--wait", "--quiet", "/usr/bin/true"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    eprintln!("host: systemd-run --user works outside the sandbox: {host_systemd_run}");
    let uid = fs::metadata("/proc/self").unwrap().uid().to_string();
    for (mode, control) in [
        (NetworkMode::None, LinuxNetworkControl::Isolated),
        (NetworkMode::Full, LinuxNetworkControl::Full),
    ] {
        let isolated = matches!(control, LinuxNetworkControl::Isolated);
        let label = if isolated { "none" } else { "full" };
        let work = install.join(format!("{label}-work"));
        let state = install.join(format!("{label}-state"));
        for dir in [&work, &state] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(state.join("auth.json"), "{}").unwrap();
        fs::write(
            work.join("probe.py"),
            format!("{HOST_SOCKET_SEARCH}{NETWORK_SOCKET_PROBE}"),
        )
        .unwrap();
        let listening: Vec<_> = fs::read_to_string("/proc/net/unix")
            .unwrap()
            .lines()
            .filter(|line| line.split_whitespace().nth(3) == Some("00010000"))
            .filter_map(|line| line.split_whitespace().nth(7))
            .filter(|path| path.starts_with('/'))
            .map(str::to_owned)
            .collect();
        fs::write(
            work.join("host-sockets.txt"),
            listening.join(
                "
",
            ),
        )
        .unwrap();
        let _ = fs::remove_file(work.join("probe.json"));
        let (process, cancel) = wefton_process::tree_supervision::native_tree_supervisor(false)
            .for_cancellation_run()
            .unwrap();
        let mut request = spawn_request(vec![work.to_str().unwrap().into()]);
        request.scope.data_dir_identity = data.to_str().unwrap().into();
        request.scope.user_identity = format!("uid:{}", fs::metadata(&install).unwrap().uid());
        request.work.scope = request.scope.clone();
        request.version.scope = request.scope.clone();
        request.policy.scope = request.scope.clone();
        request.lease.scope = request.scope.clone();
        request.cancel_ref = cancel.reference().into();
        request.policy.work_access = "rw".into();
        request.policy.role = "worker".into();
        request.policy.network.mode = mode;
        request.work.mode = "foreground".into();
        request.deadline.remaining_ms = 60_000;
        request.version.selected_version = reviewed.runtime_version.into();
        request.version.canonical_executable_identity =
            install.join("bin/codex").to_str().unwrap().into();
        request.version.capability_record_ref = request.version.verification_record_ref.clone();
        request.policy.version_evidence = Some(LaunchVersionEvidence {
            runtime_id: reviewed.runtime_id.into(),
            runtime_version: reviewed.runtime_version.into(),
            schema_hash: reviewed.schema_hash.into(),
            binary_hash: reviewed.binary_hash.into(),
            evidence_ref: request.version.verification_record_ref.clone(),
            expires_at: SystemTime::now() + Duration::from_secs(60),
        });
        let binding = || LinuxAdmissionBinding {
            scope: request.scope.clone(),
            request_id: request.request_id.clone(),
            attempt_id: request.work.attempt_id.clone(),
            policy_revision: request.policy.policy_revision,
            runtime_id: request.runtime_id.clone(),
            mode: request.mode.clone(),
            install_id: request.version.install_id.clone(),
        };
        let inputs = LinuxLaunchInputs {
            admissions: LinuxControlAdmissions {
                mount: Some(LinuxAdmission {
                    binding: binding(),
                    admitted: true,
                    control: Vec::new(),
                }),
                network: Some(LinuxAdmission {
                    binding: binding(),
                    admitted: true,
                    control,
                }),
                resource: Some(LinuxAdmission {
                    binding: binding(),
                    admitted: true,
                    control: LinuxResourceControl {
                        cgroup: PathBuf::new(),
                    },
                }),
                native_control: Some(LinuxAdmission {
                    binding: binding(),
                    admitted: true,
                    control: LinuxNativeControl {
                        inherited_fds: Vec::new(),
                    },
                }),
            },
            profiles: Arc::new(
                RuntimeProfileOwner::new(
                    "profile-fixture".into(),
                    "argv-fixture".into(),
                    "settings".into(),
                    "openai.codex".into(),
                    "app-server".into(),
                    Arc::new(Catalog),
                )
                .unwrap(),
            ),
            executables: Arc::new(
                RuntimeExecutableOwner::new(
                    Arc::new(
                        wefton_host_state::fs_boundary::host_filesystem_adapter(&install).unwrap(),
                    ),
                    "/usr/bin/bwrap".into(),
                    codex_admitted_row(&reviewed),
                )
                .unwrap(),
            ),
            authorization: Arc::new(MountFixture {
                work: work.clone(),
                scratch: None,
                state,
            }),
            stdio: Arc::new(wefton_process::linux_stdio::NativeStdioRetention::default()),
        };
        // The production agent shape: verified outer boundary and the
        // read-only host view with the data folder masked.
        let masked = data.clone();
        let backend = with_launch_inputs(Arc::new(process), inputs, None)
            .with_scope_limits(
                wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0)
                    .unwrap(),
            )
            .with_work_ref("nonedns-probe")
            .with_verified_outer_boundary()
            .with_host_masks(Arc::new(move |_| {
                Ok(vec![
                    wefton_isolation_backends::linux_bubblewrap::HostMask {
                        path: masked.clone(),
                        directory: true,
                        from: None,
                    },
                ])
            }));
        let result = backend.spawn(&request);
        let BackendLaunchResult::Started(started) = result else {
            panic!("{label}: the sandbox did not launch: {result:?}")
        };
        let verified = backend.outer_bubblewrap_verified(&started);
        let mut child = backend
            .take_stdio(&request, &started.tree, &started.stdio_refs)
            .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(child.stdout).lines().map_while(Result::ok) {
                if let Ok(message) = serde_json::from_str::<Value>(&line) {
                    let _ = tx.send(message);
                }
            }
        });
        let mut call = |message: Value| {
            writeln!(child.stdin, "{message}").ok()?;
            child.stdin.flush().ok()?;
            let id = message.get("id")?;
            let stop = std::time::Instant::now() + Duration::from_secs(300);
            loop {
                let reply = rx
                    .recv_timeout(stop.saturating_duration_since(std::time::Instant::now()))
                    .ok()?;
                if reply.get("id") == Some(id) {
                    return Some(reply);
                }
            }
        };
        let hello = call(
            json!({"id":0,"method":"initialize","params":{"clientInfo":{"name":"wefton-nonedns","version":"1"}}}),
        );
        let _ = call(json!({"method":"initialized"}));
        let probe = verified.then(|| {
            call(json!({
                "id":1,"method":"command/exec","params":{"command":["/usr/bin/python3","/work/probe.py",abstract_name,uid,in_view(&dead_canary),in_view(&live_canary)],
                "cwd":"/work","sandboxPolicy":{"type":"dangerFullAccess"},"timeoutMs":240000}
            }))
        });
        backend.stop(&request, &started.tree).unwrap();
        drop(child.stdin);
        drop(child.stderr);
        reader.join().unwrap();
        backend.close(&request, &started.tree).unwrap();
        assert!(verified, "{label}: outer sandbox verification failed");
        assert!(hello.is_some_and(|reply| reply.get("result").is_some()));
        let reply = probe.flatten().expect("command/exec response");
        assert_eq!(
            reply["result"]["exitCode"].as_i64(),
            Some(0),
            "{label}: {reply}"
        );
        let text = fs::read_to_string(work.join("probe.json")).unwrap();
        let found: Value = serde_json::from_str(&text).unwrap();
        eprintln!("{label}: {found}");
        let supervised = std::env::var_os("WEFTON_TEST_SUPERVISED_SOCKET_PROBE").is_some();
        let door = "/run/wefton-turn/wefton-turn-browser/door.sock";
        if beside_project {
            assert!(
                found["walked"].as_array().is_some_and(|paths| {
                    // The full network brings the resolver of the host along.
                    paths.iter().all(|path| {
                        path.as_str().is_some_and(|path| {
                            (supervised && path == door)
                                || (!isolated && path.starts_with("/run/systemd/resolve/"))
                        })
                    })
                }),
                "{label}: the view shows sockets beside the project: {found}"
            );
        }
        let runs = &found["systemd_run"];
        assert_eq!(
            runs["ok"],
            json!([]),
            "{label}: systemd-run --user escaped: {found}"
        );
        assert_eq!(
            runs["errors"],
            json!([]),
            "{label}: systemd-run did not settle: {found}"
        );
        assert!(
            runs["tried"].as_u64().is_some_and(|tried| tried >= 6)
                && runs["present"] == json!(std::path::Path::new("/usr/bin/systemd-run").exists()),
            "{label}: {found}"
        );
        if isolated {
            assert_eq!(
                found["reachable"],
                if supervised { json!([door]) } else { json!([]) },
                "none reached a host socket: {found}"
            );
        } else {
            assert!(
                found["reachable_real"].as_array().is_some_and(|paths| {
                    paths.iter().all(|path| {
                        path.as_str().is_some_and(|path| {
                            path.starts_with("/run/systemd/resolve/")
                                || (supervised && path == door)
                        })
                    })
                }),
                "full reaches only the host resolver: {found}"
            );
        }
        if isolated {
            assert_eq!(
                found["reached"],
                json!([]),
                "none reached a host socket: {found}"
            );
            assert_eq!(
                found["resolved"],
                json!([]),
                "none resolved a name: {found}"
            );
            for key in ["abstract", "lookup"] {
                assert!(
                    found[key]
                        .as_str()
                        .is_some_and(|value| value.starts_with("fail")),
                    "none must cut {key}: {found}"
                );
            }
        } else {
            // The host's network, but not the abstract sockets that others
            // listen on, wherever the kernel can cut them off.
            if wefton_isolation_backends::desktop_launch::landlock_scoping_available() {
                assert!(
                    found["abstract"]
                        .as_str()
                        .is_some_and(|value| value.starts_with("fail:[Errno 1]")),
                    "full must not reach an abstract socket outside the turn: {found}"
                );
            } else {
                assert_eq!(
                    found["abstract"], "ok",
                    "full shares the host namespace: {found}"
                );
            }
            if host_resolver.exists() {
                assert!(
                    found["resolved"]
                        .as_array()
                        .is_some_and(|paths| paths.contains(&json!(host_resolver.to_str()))),
                    "full keeps the host resolver: {found}"
                );
            }
        }
    }
    if fixture.synthetic {
        let _ = fs::remove_dir_all(&install);
    }
    let _ = fs::remove_dir_all(&data);
    for canary in [&dead_canary, &live_canary] {
        let _ = fs::remove_file(canary);
    }
}
