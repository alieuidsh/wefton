use super::bootstrap::tests::create_or_replay;
use super::tests::{FakeStore, clock, input, reason};
use super::*;
use crate::turn_dispatch::SendClaimGuard;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::mpsc;
use wefton_contracts::turn_contract::*;
use wefton_execution_ports::{
    clock::ClockPort,
    transport::{RuntimeOpenRequest, TransportPort},
};

#[test]
fn missing_context_refuses_cancellation_without_writing() {
    let store = FakeStore::default();
    let context = validate(input()).unwrap();
    let permit = CancelPermit {
        prior_revision: 7,
        result_revision: 8,
        replay: false,
    };
    let error = cancel_revision(&store, &context, &permit).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        reason(&error),
        Some(&s("turn_context_cancel_revision_unavailable"))
    );
    assert!(store.0.lock().unwrap().is_empty());
}

struct GatedClaim {
    inner: ContextClaimGuard,
    reached: mpsc::SyncSender<()>,
    proceed: mpsc::Receiver<()>,
    after: bool,
}
impl SendClaimGuard for GatedClaim {
    fn claim(&self, boundary: &AtomicU8) -> Result<bool, WeftonError> {
        if !self.after {
            self.reached.send(()).unwrap();
            self.proceed.recv().unwrap();
        }
        let result = self.inner.claim(boundary);
        if self.after {
            self.reached.send(()).unwrap();
            self.proceed.recv().unwrap();
        }
        result
    }
}
struct FixedClock;
impl ClockPort for FixedClock {
    fn now(&self) -> SystemTime {
        UNIX_EPOCH
    }
    fn sleep(&self, _: u64) {
        std::thread::yield_now();
    }
    fn reconcile_clock(
        &self,
        c: &OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Ok(
            wefton_contracts::platform_policy_records::ClockReconcileResult {
                interface_revision: c.interface_revision.clone(),
                schema_version: c.schema_version,
                request_id: c.request_id.clone(),
                scope: c.scope.clone(),
                reason_code: String::new(),
                status:
                    wefton_contracts::platform_policy_records::ClockReconcileStatus::WithinDeadline,
                remaining_ms: c.remaining_ms,
                elapsed_awake_ms: c.elapsed_awake_ms,
                elapsed_suspend_ms: c.elapsed_suspend_ms,
                clock_evidence: ClockEvidence::Verified,
                evidence_ref: None,
            },
        )
    }
}
struct FailingTransport(Arc<AtomicUsize>);
impl TransportPort for FailingTransport {
    fn open_runtime(&self, _: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        panic!("unexpected open")
    }
    fn send_turn(
        &self,
        _: &TurnRequest,
        _: &mut dyn FnMut(TurnEvent),
    ) -> Result<TurnResult, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(WeftonError {
            code: ErrorCode::IoError,
            message: "adapter failed".into(),
            details: BTreeMap::new(),
        })
    }
    fn send_turn_with_acceptance(
        &self,
        request: &TurnRequest,
        _: &mut dyn FnMut(&str) -> Result<(), WeftonError>,
        on_event: &mut dyn FnMut(TurnEvent),
    ) -> Result<TurnResult, WeftonError> {
        self.send_turn(request, on_event)
    }
    fn steer(
        &self,
        _: &wefton_contracts::steer::SteerRequest,
    ) -> Result<wefton_contracts::steer::SteerOutcome, WeftonError> {
        panic!("unexpected steer")
    }
    fn interrupt(&self, _: &CancellationRequest) -> Result<TurnResult, WeftonError> {
        panic!("unexpected interrupt")
    }
    fn resume_runtime(&self, _: &str, _: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        panic!("unexpected resume")
    }
    fn drain(&self, _: &CloseRequest) -> CloseResult {
        panic!("unexpected drain")
    }
}

#[test]
fn cancel_and_claim_order_use_same_worker_boundary() {
    for claim_first in [false, true] {
        let store = FakeStore::default();
        let initial = create_or_replay(&store, input(), &ContextAccess::ProvenNew).unwrap();
        let (reached_tx, reached_rx) = mpsc::sync_channel(0);
        let (proceed_tx, proceed_rx) = mpsc::sync_channel(0);
        let count = Arc::new(AtomicUsize::new(0));
        let guard = GatedClaim {
            inner: ContextClaimGuard {
                lock_store: Arc::new(store.clone()),
                context_store: Arc::new(store.clone()),
                snapshot: initial.clone(),
            },
            reached: reached_tx,
            proceed: proceed_rx,
            after: claim_first,
        };
        let transport = Arc::new(FailingTransport(count.clone()));
        let worker = std::thread::spawn(move || {
            let request = TurnRequest {
                effort: None,
                project_id: "project".into(),
                agent_id: "agent".into(),
                message_id: "m1".into(),
                turn_id: "t1".into(),
                runtime_session_id: "s1".into(),
                context_policy: wefton_contracts::proto_vocab::ContextPolicy::Fresh,
                text: "prompt".into(),
                prompt_member_ids: vec!["m1".into(), "m2".into()],
                timeouts: default_turn_timeouts(),
                deadline: TurnDeadline {
                    expires_at: std::time::Instant::now(),
                    cleanup_budget: Duration::from_secs(1),
                },
                cancellation_ref: "ref".into(),
            };
            let settings = crate::turn_dispatch::TurnDispatchSettings {
                operation_clock: clock(),
                cancellation_revision: 7,
                agent_id: "a1".into(),
                turn_limits: wefton_policy_rules::policy_limits::SessionTurnLimits {
                    max_turn_ms: None,
                    stall_ms: None,
                },
                heartbeat_s: 0,
            };
            let mut supervisor = wefton_session_rules::turn_supervisor::turn_supervisor(
                &wefton_session_rules::turn_supervisor::TurnSupervisorConfig {
                    idle_ms: 100_000,
                    tool_cap_ms: 100_000,
                    total_ms: 100_000,
                    first_event_ms: None,
                },
                0,
            );
            crate::turn_dispatch::dispatch_supervised_guarded(
                &request,
                transport,
                &FixedClock,
                &settings,
                &mut supervisor,
                &mut |_| {},
                Box::new(std::io::sink()),
                Some(Box::new(guard)),
            )
        });
        reached_rx.recv().unwrap();
        assert_eq!(count.load(Ordering::SeqCst), 0);
        let lock = store
            .acquire_file_lock(
                std::path::Path::new("locks/project-p1.lock"),
                &wefton_state_ports::store::default_lock_options(),
            )
            .unwrap();
        let canceled = cancel_revision(
            &store,
            &initial,
            &CancelPermit {
                prior_revision: 7,
                result_revision: 8,
                replay: false,
            },
        )
        .unwrap();
        assert_eq!(canceled.cancel_revision, 8);
        drop(lock);
        proceed_tx.send(()).unwrap();
        let error = worker.join().unwrap().unwrap_err();
        if claim_first {
            assert_eq!(error.code, ErrorCode::IoError);
            assert_eq!(error.message, "adapter failed");
            assert!(!error.details.contains_key("send_state"));
            assert_eq!(count.load(Ordering::SeqCst), 1);
        } else {
            assert_eq!(error.code, ErrorCode::Conflict);
            assert_eq!(error.message, "Turn cancellation revision changed");
            assert_eq!(reason(&error), Some(&s("turn_cancel_revision_changed")));
            assert_eq!(error.details.get("send_state"), Some(&s("not_sent")));
            assert_eq!(count.load(Ordering::SeqCst), 0);
        }
    }
}

#[test]
fn guard_revokes_stale_attempt_and_preserves_decode_error() {
    for malformed in [false, true] {
        let store = FakeStore::default();
        let initial = create_or_replay(&store, input(), &ContextAccess::ProvenNew).unwrap();
        let id = key("p1", "s1", "t1");
        let mut rows = store.0.lock().unwrap();
        let row = rows.get_mut(&(COLLECTION.into(), id)).unwrap();
        if malformed {
            row.fields.remove("attempt");
        } else {
            row.fields.insert("attempt".into(), n(2));
        }
        drop(rows);
        let boundary = AtomicU8::new(0);
        let guard = ContextClaimGuard {
            lock_store: Arc::new(store.clone()),
            context_store: Arc::new(store),
            snapshot: initial,
        };
        let error = guard.claim(&boundary).unwrap_err();
        assert_eq!(boundary.load(Ordering::SeqCst), 2);
        assert_eq!(error.details.get("send_state"), Some(&s("not_sent")));
        if malformed {
            assert_eq!(error.code, ErrorCode::IntegrityFailure);
            assert_eq!(reason(&error), Some(&s("turn_context_attempt_unavailable")));
        } else {
            assert_eq!(error.code, ErrorCode::Conflict);
            assert_eq!(reason(&error), Some(&s("turn_cancel_revision_changed")));
        }
    }
}

#[test]
#[rustfmt::skip]
fn cancellation_and_repair_compete_without_lost_update() {
    let store = FakeStore::default();
    let before = create_or_replay(&store, input(), &ContextAccess::ProvenNew).unwrap();
    let barrier = Arc::new(std::sync::Barrier::new(3));
    let mut joins = Vec::new();
    for cancel in [true, false] {
        let (store, before, barrier) = (store.clone(), before.clone(), barrier.clone());
        joins.push(std::thread::spawn(move || {
            barrier.wait();
            let _lock = store.acquire_file_lock(std::path::Path::new("locks/project-p1.lock"), &wefton_state_ports::store::default_lock_options()).unwrap();
            if cancel { cancel_revision(&store, &before, &CancelPermit { prior_revision: 7, result_revision: 8, replay: false }) }
            else { repair(&store, &before, &RepairPermit { predecessor: tests::work("w1", None), successor: tests::work("w2", Some("w1")) }) }
        }));
    }
    barrier.wait();
    let outcomes: Vec<_> = joins.into_iter().map(|join| join.join().unwrap()).collect();
    assert_eq!(outcomes.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(outcomes.iter().filter(|result| result.as_ref().is_err_and(|e| reason(e) == Some(&s("turn_context_revision_changed")))).count(), 1);
    let row = decode(&store.get(COLLECTION, &key("p1", "s1", "t1")).unwrap().unwrap()).unwrap();
    assert!(matches!((row.attempt, row.cancel_revision, row.work_attempt_id.as_str()), (1, 8, "w1") | (2, 7, "w2")));
    assert_eq!(row.record_revision, 2);
}

struct ProjectState<'a>(&'a FakeStore);
#[rustfmt::skip]
impl wefton_state_ports::store::StatePorts for ProjectState<'_> {
    fn store(&self) -> &dyn StorePort { self.0 }
    fn project_store(&self, project: &str) -> Result<&dyn StorePort, WeftonError> { assert_eq!(project, "p1"); Ok(self.0) }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort { panic!("unexpected audit") }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort { panic!("unexpected filesystem") }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort { panic!("unexpected credentials") }
}

#[test]
fn registered_cancellation_updates_exact_attempt_and_refuses_stale_revision() {
    let store = FakeStore::default();
    let original = create_or_replay(&store, input(), &ContextAccess::ProvenNew).unwrap();
    let state = ProjectState(&store);
    let host = crate::session_command::running_host::RunningHost {
        project: "p1".into(),
        session: "s1".into(),
        turn: "t1".into(),
        actor: "agent:a1".into(),
        attempt: original.work_attempt_id.clone(),
    };
    let mut wrong = host.clone();
    wrong.attempt = "another-attempt".into();
    let error = cancel_registered(
        &state,
        &wrong,
        "a1",
        "runtime.r",
        original.cancel_revision + 1,
    )
    .unwrap_err();
    assert_eq!(reason(&error), Some(&s("turn_work_identity_changed")));
    let error = cancel_registered(
        &state,
        &host,
        "a2",
        "runtime.r",
        original.cancel_revision + 1,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    cancel_registered(
        &state,
        &host,
        "a1",
        "runtime.r",
        original.cancel_revision + 1,
    )
    .unwrap();
    let current = decode(
        &store
            .get(COLLECTION, &key("p1", "s1", "t1"))
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(current.cancel_revision, original.cancel_revision + 1);
    let error = cancel_registered(
        &state,
        &host,
        "a1",
        "runtime.r",
        original.cancel_revision + 1,
    )
    .unwrap_err();
    assert_eq!(reason(&error), Some(&s("turn_context_revision_changed")));
}

struct CancelAuthority {
    deny: bool,
}
#[rustfmt::skip]
impl wefton_feature_ports::intake::EffectAuthorization for CancelAuthority {
    fn authorize_effect(&self, actor: &str, operation: &str, scope: &wefton_feature_ports::intake::EffectScope) -> Result<wefton_feature_ports::intake::EffectEvidence, WeftonError> {
        if self.deny { return Err(WeftonError { code: ErrorCode::Forbidden, message: "effect authorization is not implemented yet".into(), details: BTreeMap::from([("reason".into(), s("authorization_unavailable"))]) }); }
        Ok(wefton_feature_ports::intake::EffectEvidence { decision_id: "decision".into(), principal: actor.into(), operation: operation.into(), scope: scope.clone(), authorization_revision: 1 })
    }
    fn with_effect(&self, _: &wefton_feature_ports::intake::EffectEvidence, _: &str, _: &str, _: &wefton_feature_ports::intake::EffectScope, effect: &mut dyn FnMut() -> Result<(), WeftonError>) -> Result<(), WeftonError> { effect() }
    fn with_native_writer(&self, _: &wefton_feature_ports::intake::EffectEvidence, _: &str, _: &wefton_feature_ports::intake::EffectScope, _: &[wefton_feature_ports::intake::EffectScope], _: &mut dyn FnMut() -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError>) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> { panic!("unexpected") }
}

struct CancelTransport {
    calls: AtomicUsize,
    fail: bool,
    expected_caller: &'static str,
}
#[rustfmt::skip]
impl TransportPort for CancelTransport {
    fn open_runtime(&self, _: &RuntimeOpenRequest) -> Result<String, WeftonError> { panic!("unexpected") }
    fn send_turn(&self, _: &TurnRequest, _: &mut dyn FnMut(TurnEvent)) -> Result<TurnResult, WeftonError> { panic!("unexpected") }
    fn steer(&self, _: &wefton_contracts::steer::SteerRequest) -> Result<wefton_contracts::steer::SteerOutcome, WeftonError> { panic!("unexpected") }
    fn interrupt(&self, request: &CancellationRequest) -> Result<TurnResult, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        assert_eq!(request.caller.as_deref(), Some(self.expected_caller));
        assert_eq!(request.turn_id, "t1");
        assert_eq!(request.revision, 8);
        if self.fail { return Err(WeftonError { code: ErrorCode::IoError, message: "interrupt failed".into(), details: BTreeMap::new() }); }
        Ok(TurnResult { failure_class: None, failure_detail: None, failure_retry_after_ms: None, quota_windows: Vec::new(),  ok: false, status: TurnStatus::Cancelled, reply: None, reason: Some("cancelled".into()), turn_id: "t1".into(), runtime_session_id: "s1".into(), request_message_ids: vec!["m1".into()], addressed_message_ids: vec![], duration_ms: 0, exit_code: None, os_error_code: None, cleanup: CleanupStatus::VerifiedStopped , usage: None, refusals: Vec::new(), })
    }
    fn resume_runtime(&self, _: &str, _: &RuntimeOpenRequest) -> Result<String, WeftonError> { panic!("unexpected") }
    fn drain(&self, _: &CloseRequest) -> CloseResult { panic!("unexpected") }
}
fn external_cancel() -> CancellationRequest {
    CancellationRequest {
        caller: Some("human:alice".into()),
        turn_id: "t1".into(),
        revision: 8,
        reason: CancellationReason {
            reason: "user".into(),
        },
        deadline: TurnDeadline {
            expires_at: std::time::Instant::now() + Duration::from_secs(60),
            cleanup_budget: Duration::from_secs(1),
        },
    }
}

#[test]
fn cancellation_authority_refusal_is_unchanged_and_grant_commits() {
    let store = FakeStore::default();
    let original = create_or_replay(&store, input(), &ContextAccess::ProvenNew).unwrap();
    let state = ProjectState(&store);
    let host = crate::session_command::running_host::RunningHost {
        project: "p1".into(),
        session: "s1".into(),
        turn: "t1".into(),
        actor: "agent:a1".into(),
        attempt: original.work_attempt_id.clone(),
    };
    let context = crate::session_command::run_context::RunContext {
        project_id: "p1".into(),
        agent_id: "a1".into(),
        runtime_plugin_id: "runtime.r".into(),
        actor: "agent:a1".into(),
        model: None,
        ignore_quota: false,
    };
    let request = external_cancel();
    let transport = CancelTransport {
        calls: AtomicUsize::new(0),
        fail: false,
        expected_caller: "human:alice",
    };
    let error = crate::session_command::cancel_authorized(
        &state,
        &CancelAuthority { deny: true },
        &host,
        &context,
        &request,
        &transport,
    )
    .err()
    .unwrap();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(error.message, "effect authorization is not implemented yet");
    assert_eq!(reason(&error), Some(&s("authorization_unavailable")));
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        decode(
            &store
                .get(COLLECTION, &key("p1", "s1", "t1"))
                .unwrap()
                .unwrap()
        )
        .unwrap()
        .cancel_revision,
        7
    );
    let result = crate::session_command::cancel_authorized(
        &state,
        &CancelAuthority { deny: false },
        &host,
        &context,
        &request,
        &transport,
    )
    .ok()
    .unwrap();
    assert_eq!(result.cleanup, CleanupStatus::VerifiedStopped);
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        decode(
            &store
                .get(COLLECTION, &key("p1", "s1", "t1"))
                .unwrap()
                .unwrap()
        )
        .unwrap()
        .cancel_revision,
        8
    );
}

#[test]
fn failed_interrupt_reports_the_committed_cancellation_revision() {
    let store = FakeStore::default();
    let original = create_or_replay(&store, input(), &ContextAccess::ProvenNew).unwrap();
    let state = ProjectState(&store);
    let host = crate::session_command::running_host::RunningHost {
        project: "p1".into(),
        session: "s1".into(),
        turn: "t1".into(),
        actor: "agent:a1".into(),
        attempt: original.work_attempt_id,
    };
    let context = crate::session_command::run_context::RunContext {
        project_id: "p1".into(),
        agent_id: "a1".into(),
        runtime_plugin_id: "runtime.r".into(),
        actor: "agent:a1".into(),
        model: None,
        ignore_quota: false,
    };
    let transport = CancelTransport {
        calls: AtomicUsize::new(0),
        fail: true,
        expected_caller: "human:alice",
    };
    let error = crate::session_command::cancel_authorized(
        &state,
        &CancelAuthority { deny: false },
        &host,
        &context,
        &external_cancel(),
        &transport,
    )
    .err()
    .unwrap();
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(
        error.details.get("cancel_revision_committed"),
        Some(&V::Bool(true))
    );
    assert_eq!(
        decode(
            &store
                .get(COLLECTION, &key("p1", "s1", "t1"))
                .unwrap()
                .unwrap()
        )
        .unwrap()
        .cancel_revision,
        8
    );
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn admitted_actor_is_forwarded_to_the_interrupt() {
    let store = FakeStore::default();
    let original = create_or_replay(&store, input(), &ContextAccess::ProvenNew).unwrap();
    let state = ProjectState(&store);
    let host = crate::session_command::running_host::RunningHost {
        project: "p1".into(),
        session: "s1".into(),
        turn: "t1".into(),
        actor: "agent:a1".into(),
        attempt: original.work_attempt_id,
    };
    let context = crate::session_command::run_context::RunContext {
        project_id: "p1".into(),
        agent_id: "a1".into(),
        runtime_plugin_id: "runtime.r".into(),
        actor: "agent:a1".into(),
        model: None,
        ignore_quota: false,
    };
    let transport = CancelTransport {
        calls: AtomicUsize::new(0),
        fail: false,
        expected_caller: "agent:a1",
    };
    let mut request = external_cancel();
    request.caller = Some("agent:a1".into());
    let result = crate::session_command::cancel_authorized(
        &state,
        &CancelAuthority { deny: false },
        &host,
        &context,
        &request,
        &transport,
    )
    .ok()
    .unwrap();
    assert_eq!(result.cleanup, CleanupStatus::VerifiedStopped);
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn failed_lock_release_reports_committed_revision_without_interrupting() {
    let store = FakeStore::default();
    let original = create_or_replay(&store, input(), &ContextAccess::ProvenNew).unwrap();
    let state = ProjectState(&store);
    let host = crate::session_command::running_host::RunningHost {
        project: "p1".into(),
        session: "s1".into(),
        turn: "t1".into(),
        actor: "agent:a1".into(),
        attempt: original.work_attempt_id,
    };
    let context = crate::session_command::run_context::RunContext {
        project_id: "p1".into(),
        agent_id: "a1".into(),
        runtime_plugin_id: "runtime.r".into(),
        actor: "agent:a1".into(),
        model: None,
        ignore_quota: false,
    };
    let transport = CancelTransport {
        calls: AtomicUsize::new(0),
        fail: false,
        expected_caller: "human:alice",
    };
    store.3.store(true, Ordering::SeqCst);
    let error = crate::session_command::cancel_authorized(
        &state,
        &CancelAuthority { deny: false },
        &host,
        &context,
        &external_cancel(),
        &transport,
    )
    .err()
    .unwrap();
    assert_eq!(
        error.details.get("cancel_revision_committed"),
        Some(&V::Bool(true))
    );
    assert_eq!(
        decode(
            &store
                .get(COLLECTION, &key("p1", "s1", "t1"))
                .unwrap()
                .unwrap()
        )
        .unwrap()
        .cancel_revision,
        8
    );
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
}
