use super::turn_dispatch_gated::{adapter_result, operation, turn_dispatch};
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use turn_dispatch::worker::{WAIT_PROBE, WaitProbe, WaitStage};
use wefton_contracts::platform_policy_records::{
    ClockReconcileResult, ClockReconcileStatus, OperationClock,
};
use wefton_contracts::platform_records::ClockEvidence;
use wefton_contracts::steer::{SteerOutcome, SteerRequest};
use wefton_contracts::turn_contract::*;
use wefton_execution_ports::{
    clock::ClockPort,
    transport::{RuntimeOpenRequest, TransportPort},
};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_policy_rules::policy_limits::SessionTurnLimits;
use wefton_session_rules::turn_supervisor::{
    TurnSupervisorConfig, TurnSupervisorState, turn_supervisor,
};

const HANG_GUARD: Duration = Duration::from_secs(3);
const LONG_RECHECK_MS: u64 = 10_000;
type TurnOutcome = Result<TurnResult, WeftonError>;

pub(super) fn receive<T>(rx: &Receiver<T>, waiting_for: &str) -> T {
    rx.recv_timeout(HANG_GUARD)
        .unwrap_or_else(|error| panic!("waiting for {waiting_for}: {error}"))
}

#[derive(Default)]
pub(super) struct ScriptClock {
    tick: AtomicU64,
    cleanup: AtomicBool,
    reads: AtomicUsize,
    after_scan: Mutex<Option<mpsc::Sender<()>>>,
}

impl ScriptClock {
    pub(super) fn signal_after_idle_wait(&self, tx: mpsc::Sender<()>) {
        *self.after_scan.lock().unwrap() = Some(tx);
    }
}

impl ClockPort for ScriptClock {
    fn now(&self) -> SystemTime {
        SystemTime::UNIX_EPOCH
    }

    fn sleep(&self, _: u64) {
        panic!("dispatch used clock.sleep instead of waiting for a notification")
    }

    fn elapsed_origin(&self) -> Box<dyn Fn() -> Duration + Send + Sync> {
        self.cleanup.store(true, SeqCst);
        let start = Instant::now();
        Box::new(move || start.elapsed())
    }

    fn reconcile_clock(&self, op: &OperationClock) -> Result<ClockReconcileResult, WeftonError> {
        if self.reads.fetch_add(1, SeqCst) == 2
            && let Some(tx) = self.after_scan.lock().unwrap().take()
        {
            tx.send(()).unwrap();
        }
        let tick = self.tick.load(SeqCst);
        Ok(ClockReconcileResult {
            interface_revision: op.interface_revision.clone(),
            schema_version: op.schema_version,
            request_id: op.request_id.clone(),
            scope: op.scope.clone(),
            reason_code: String::new(),
            status: if tick >= op.remaining_ms {
                ClockReconcileStatus::Expired
            } else {
                ClockReconcileStatus::WithinDeadline
            },
            remaining_ms: op.remaining_ms.saturating_sub(tick),
            elapsed_awake_ms: tick,
            elapsed_suspend_ms: 0,
            clock_evidence: ClockEvidence::Verified,
            evidence_ref: None,
        })
    }
}

type SendScript = dyn FnOnce(&TurnRequest, &mut dyn FnMut(TurnEvent)) -> TurnOutcome + Send;
type InterruptScript = dyn FnOnce(&CancellationRequest) -> TurnOutcome + Send;

pub(super) struct ScriptTransport {
    send: Mutex<Option<Box<SendScript>>>,
    interrupt: Mutex<Option<Box<InterruptScript>>>,
}

impl ScriptTransport {
    pub(super) fn new(
        send: impl FnOnce(&TurnRequest, &mut dyn FnMut(TurnEvent)) -> TurnOutcome + Send + 'static,
    ) -> Self {
        Self::with_interrupt(send, |_| panic!("unexpected interrupt"))
    }

    fn with_interrupt(
        send: impl FnOnce(&TurnRequest, &mut dyn FnMut(TurnEvent)) -> TurnOutcome + Send + 'static,
        interrupt: impl FnOnce(&CancellationRequest) -> TurnOutcome + Send + 'static,
    ) -> Self {
        Self {
            send: Mutex::new(Some(Box::new(send))),
            interrupt: Mutex::new(Some(Box::new(interrupt))),
        }
    }
}

impl TransportPort for ScriptTransport {
    fn open_runtime(&self, _: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        panic!("unexpected open")
    }

    fn send_turn(&self, request: &TurnRequest, emit: &mut dyn FnMut(TurnEvent)) -> TurnOutcome {
        self.send.lock().unwrap().take().unwrap()(request, emit)
    }

    fn send_turn_with_acceptance(
        &self,
        request: &TurnRequest,
        _: &mut dyn FnMut(&str) -> Result<(), WeftonError>,
        emit: &mut dyn FnMut(TurnEvent),
    ) -> TurnOutcome {
        self.send_turn(request, emit)
    }

    fn steer(&self, _: &SteerRequest) -> Result<SteerOutcome, WeftonError> {
        panic!("unexpected steer")
    }

    fn interrupt(&self, request: &CancellationRequest) -> TurnOutcome {
        self.interrupt.lock().unwrap().take().unwrap()(request)
    }

    fn resume_runtime(&self, _: &str, _: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        panic!("unexpected resume")
    }

    fn drain(&self, _: &CloseRequest) -> CloseResult {
        panic!("unexpected drain")
    }
}

pub(super) fn text(request: &TurnRequest) -> TurnEvent {
    TurnEvent {
        turn_id: request.turn_id.clone(),
        runtime_session_id: request.runtime_session_id.clone(),
        request_message_ids: request.prompt_member_ids.clone(),
        observed_at: SystemTime::UNIX_EPOCH,
        event: TurnEventKind::Text {
            text: "output".into(),
        },
    }
}

pub(super) fn request() -> TurnRequest {
    TurnRequest {
        effort: None,
        project_id: "project".into(),
        agent_id: "agent".into(),
        message_id: "a".into(),
        turn_id: "turn".into(),
        runtime_session_id: "session".into(),
        context_policy: wefton_contracts::proto_vocab::ContextPolicy::Fresh,
        text: "prompt".into(),
        prompt_member_ids: vec!["a".into()],
        timeouts: default_turn_timeouts(),
        deadline: TurnDeadline {
            expires_at: Instant::now() + Duration::from_secs(60),
            cleanup_budget: HANG_GUARD,
        },
        cancellation_ref: "ref".into(),
    }
}

fn inputs(remaining_ms: u64) -> (OperationClock, TurnSupervisorState) {
    let mut op = operation();
    op.remaining_ms = remaining_ms;
    let state = turn_supervisor(
        &TurnSupervisorConfig {
            idle_ms: 60_000,
            tool_cap_ms: 60_000,
            total_ms: 60_000,
            first_event_ms: None,
        },
        0,
    );
    (op, state)
}

pub(super) fn public_settings() -> (
    wefton_sessions::turn_dispatch::TurnDispatchSettings,
    TurnSupervisorState,
) {
    let (operation_clock, state) = inputs(60_000);
    (
        wefton_sessions::turn_dispatch::TurnDispatchSettings {
            operation_clock,
            cancellation_revision: 42,
            agent_id: "agent".into(),
            turn_limits: SessionTurnLimits {
                max_turn_ms: None,
                stall_ms: None,
            },
            heartbeat_s: 0,
        },
        state,
    )
}

fn dispatch(
    clock: &ScriptClock,
    runtime: ScriptTransport,
    remaining_ms: u64,
    heartbeat_s: u64,
    on_event: &mut dyn FnMut(TurnEvent),
    writer: Box<dyn Write + Send>,
) -> TurnOutcome {
    let (operation_clock, mut state) = inputs(remaining_ms);
    let settings = turn_dispatch::TurnDispatchSettings {
        operation_clock,
        cancellation_revision: 42,
        agent_id: "agent".into(),
        turn_limits: SessionTurnLimits {
            max_turn_ms: None,
            stall_ms: None,
        },
        heartbeat_s,
    };
    turn_dispatch::dispatch_supervised(
        &request(),
        Arc::new(runtime),
        clock,
        &settings,
        &mut state,
        on_event,
        writer,
    )
}

fn probe(recheck_ms: u64, observe: impl FnMut(WaitStage<'_>) + 'static) {
    WAIT_PROBE.set(Some(WaitProbe {
        recheck_ms,
        observe: Box::new(observe),
    }));
}

fn repeat(probe: fn()) {
    let passed = std::thread::scope(|scope| {
        let runs: Vec<_> = (0..20).map(|_| scope.spawn(probe)).collect();
        runs.into_iter()
            .map(|run| usize::from(run.join().is_ok()))
            .sum::<usize>()
    });
    assert_eq!(passed, 20, "{passed}/20 production-dispatch probes passed");
    eprintln!("{passed}/20 production-dispatch probes passed");
}

fn ordering(before_registration: bool) {
    let (emit_tx, emit_rx) = mpsc::channel();
    let (published_tx, published_rx) = mpsc::channel();
    let (seen_tx, seen_rx) = mpsc::channel();
    let runtime = ScriptTransport::new(move |request, emit| {
        receive(&emit_rx, "permission to emit");
        emit(text(request));
        if before_registration {
            published_tx.send(()).unwrap();
        }
        receive(&seen_rx, "event observation before any fallback timeout");
        Ok(adapter_result(request))
    });
    let mut emit = Some(emit_tx);
    let mut first_wake = true;
    probe(LONG_RECHECK_MS, move |phase| match phase {
        WaitStage::BeforeRegister if before_registration => {
            if let Some(emit) = emit.take() {
                emit.send(()).unwrap();
                receive(&published_rx, "notification published before registration");
            }
        }
        WaitStage::Registering(lock) if first_wake => {
            assert!(
                !before_registration,
                "notification published before register was lost"
            );
            assert!(matches!(
                lock.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            ));
            emit.take().unwrap().send(()).unwrap();
        }
        WaitStage::Returned(woken) if first_wake => {
            assert!(woken, "first wait did not return on a notification");
            first_wake = false;
        }
        _ => {}
    });
    let clock = ScriptClock::default();
    let budget = if before_registration {
        clock.tick.store(5995, SeqCst);
        6000
    } else {
        60_000
    };
    let result = dispatch(
        &clock,
        runtime,
        budget,
        0,
        &mut |event| {
            assert!(matches!(event.event, TurnEventKind::Text { .. }));
            seen_tx
                .send(())
                .expect("parked dispatch did not observe the event before the hang guard");
        },
        Box::new(io::sink()),
    )
    .unwrap();
    assert_eq!(result.status, TurnStatus::Completed);
}

#[test]
fn event_published_before_registration_is_not_lost() {
    repeat(|| ordering(true));
}

#[test]
fn event_wakes_the_registered_waiter() {
    repeat(|| ordering(false));
}

#[test]
fn completion_wakes_dispatch_without_any_turn_event() {
    let (finish_tx, finish_rx) = mpsc::channel();
    let runtime = ScriptTransport::new(move |request, _| {
        receive(&finish_rx, "dispatcher registering for completion");
        Ok(adapter_result(request))
    });
    let mut finish = Some(finish_tx);
    let mut first_wake = true;
    probe(HANG_GUARD.as_millis() as u64, move |phase| match phase {
        WaitStage::Registering(lock) if first_wake => {
            assert!(matches!(
                lock.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            ));
            finish.take().unwrap().send(()).unwrap();
        }
        WaitStage::Returned(woken) if first_wake => {
            assert!(woken, "send completion did not notify the dispatcher");
            first_wake = false;
        }
        _ => {}
    });
    let result = dispatch(
        &ScriptClock::default(),
        runtime,
        60_000,
        0,
        &mut |_| panic!("unexpected event"),
        Box::new(io::sink()),
    )
    .unwrap();
    assert_eq!(result.status, TurnStatus::Completed);
}

fn idle_latency(idle_for: Duration) -> Duration {
    let (emit_tx, emit_rx) = mpsc::channel();
    let (published_tx, published_rx) = mpsc::channel();
    let (seen_tx, seen_rx) = mpsc::channel();
    let runtime = ScriptTransport::new(move |request, emit| {
        emit_rx
            .recv_timeout(idle_for + HANG_GUARD)
            .expect("idle dispatch reached its emission gate");
        let emitted = Instant::now();
        emit(text(request));
        published_tx.send(emitted).unwrap();
        receive(&seen_rx, "idle event observation");
        Ok(adapter_result(request))
    });
    let start = Instant::now();
    let mut emit = Some(emit_tx);
    let emitted = Arc::new(Mutex::new(None));
    let published = Arc::clone(&emitted);
    probe(50, move |phase| {
        if matches!(phase, WaitStage::BeforeRegister)
            && start.elapsed() >= idle_for
            && let Some(emit) = emit.take()
        {
            emit.send(()).unwrap();
            *published.lock().unwrap() = Some(receive(&published_rx, "idle event publication"));
        }
    });
    let mut delivery = None;
    let clock = ScriptClock::default();
    let result = dispatch(
        &clock,
        runtime,
        60_000,
        0,
        &mut |_| {
            delivery = Some(emitted.lock().unwrap().take().unwrap().elapsed());
            seen_tx.send(()).unwrap();
        },
        Box::new(io::sink()),
    )
    .unwrap();
    assert_eq!(result.status, TurnStatus::Completed);
    assert!(
        clock.reads.load(SeqCst) <= 200,
        "too many clock rechecks during idle"
    );
    delivery.unwrap()
}

#[test]
fn idle_five_seconds_bounds_rechecks_and_event_delivery_latency() {
    let fastest = std::thread::scope(|scope| {
        let runs: Vec<_> = (0..20)
            .map(|_| scope.spawn(|| idle_latency(Duration::from_secs(5))))
            .collect();
        runs.into_iter()
            .map(|run| run.join().unwrap())
            .min()
            .unwrap()
    });
    assert!(
        fastest < Duration::from_secs(60),
        "fastest event delivery: {fastest:?}"
    );
    eprintln!("20/20 five-second idle probes delivered; fastest: {fastest:?}");
}

fn cleanup(error_path: bool, wrong_receipt: bool, wrong_session: bool) -> TurnOutcome {
    let clock = Arc::new(ScriptClock::default());
    let (started_tx, started_rx) = mpsc::channel();
    let (control_tx, control_rx) = mpsc::channel();
    let (stop_tx, stop_rx) = mpsc::channel();
    let runtime = ScriptTransport::with_interrupt(
        move |request, emit| {
            if error_path {
                let mut invalid = text(request);
                invalid.turn_id = "unrelated".into();
                emit(invalid);
            } else {
                started_tx.send(()).unwrap();
            }
            receive(&stop_rx, "interrupt allowing the send worker to finish");
            Ok(adapter_result(request))
        },
        move |_| {
            receive(&control_rx, "cleanup registering for control completion");
            stop_tx.send(()).unwrap();
            let mut receipt = adapter_result(&request());
            if wrong_session {
                receipt.runtime_session_id = "another-session".into();
            }
            if wrong_receipt {
                receipt.turn_id = "another-turn".into();
            }
            Ok(receipt)
        },
    );
    let mut control = Some(control_tx);
    let probe_clock = Arc::clone(&clock);
    probe(50, move |phase| match phase {
        WaitStage::BeforeRegister if !error_path && !probe_clock.cleanup.load(SeqCst) => {
            receive(&started_rx, "send worker entering transport before timeout");
            probe_clock.tick.store(5, SeqCst);
        }
        WaitStage::Registering(_) if probe_clock.cleanup.load(SeqCst) => {
            if let Some(control) = control.take() {
                control.send(()).unwrap();
            }
        }
        WaitStage::Returned(woken) if probe_clock.cleanup.load(SeqCst) => {
            assert!(woken, "cleanup waited for a timeout instead of its workers");
        }
        _ => {}
    });
    dispatch(
        &clock,
        runtime,
        if error_path { 60_000 } else { 5 },
        0,
        &mut |_| panic!("unexpected event"),
        Box::new(io::sink()),
    )
}

#[test]
fn timeout_cleanup_wakes_for_send_and_interrupt_completion() {
    let result = cleanup(false, false, false).unwrap();
    assert_eq!(result.status, TurnStatus::TimedOut);
    assert_eq!(result.cleanup, CleanupStatus::VerifiedStopped);
}

#[test]
fn error_cleanup_wakes_for_send_and_interrupt_completion() {
    let error = cleanup(true, false, false).unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    assert_eq!(error.message, "turn event identity mismatch");
}

#[test]
fn timeout_does_not_accept_another_turns_stop_receipt() {
    let result = cleanup(false, true, false).unwrap();
    assert_eq!(result.status, TurnStatus::TimedOut);
    assert_eq!(result.cleanup, CleanupStatus::CleanupUnconfirmed);
}

#[test]
fn timeout_does_not_accept_another_sessions_stop_receipt() {
    let result = cleanup(false, false, true).unwrap();
    assert_eq!(result.cleanup, CleanupStatus::CleanupUnconfirmed);
}

struct Writer {
    entered: mpsc::Sender<()>,
    release: Receiver<()>,
    panic: bool,
}

impl Write for Writer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.entered.send(()).unwrap();
        receive(&self.release, "normal cleanup waiting for writer");
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        assert!(!self.panic, "scripted writer exit without completion");
    }
}

fn writer_cleanup(panic: bool) -> TurnResult {
    let (entered, entered_rx) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let runtime = ScriptTransport::new(move |request, emit| {
        emit(text(request));
        receive(&entered_rx, "heartbeat writer entered");
        Ok(adapter_result(request))
    });
    let mut release = Some(release);
    probe(50, move |phase| {
        if matches!(phase, WaitStage::WriterWait) {
            release.take().unwrap().send(()).unwrap();
        }
    });
    let clock = ScriptClock::default();
    dispatch(
        &clock,
        runtime,
        60_000,
        1,
        &mut |_| clock.tick.store(1000, SeqCst),
        Box::new(Writer {
            entered,
            release: release_rx,
            panic,
        }),
    )
    .unwrap()
}

#[test]
fn normal_cleanup_wakes_for_heartbeat_writer_completion() {
    assert_eq!(
        writer_cleanup(false).cleanup,
        CleanupStatus::VerifiedStopped
    );
}

#[test]
fn writer_exit_without_completion_remains_unconfirmed() {
    assert_eq!(
        writer_cleanup(true).cleanup,
        CleanupStatus::CleanupUnconfirmed
    );
}

#[test]
fn heartbeat_offered_while_the_mailbox_is_busy_still_reaches_the_writer() {
    let (entered, entered_rx) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let runtime = ScriptTransport::new(move |request, emit| {
        emit(text(request));
        receive(&entered_rx, "heartbeat writer entered");
        Ok(adapter_result(request))
    });
    let (held_tx, held_rx) = mpsc::channel();
    let (free_tx, free_rx) = mpsc::channel();
    let (seen_tx, seen_rx) = mpsc::channel();
    let mut free_rx = Some(free_rx);
    let mut free_tx = Some(free_tx);
    let mut release = Some(release);
    probe(50, move |phase| match phase {
        WaitStage::BeforeOffer(mailbox) if free_rx.is_some() => {
            // The writer thread is inside its own critical section while the
            // supervisor offers the due snapshot.
            drop(mailbox.hold_until(held_tx.clone(), free_rx.take().unwrap()));
            receive(&held_rx, "mailbox held by the writer side");
        }
        WaitStage::OfferContended => {
            seen_tx.send(()).unwrap();
            if let Some(free) = free_tx.take() {
                free.send(()).unwrap();
            }
        }
        WaitStage::AfterOffer => {
            if let Some(free) = free_tx.take() {
                free.send(()).unwrap();
            }
        }
        WaitStage::WriterWait => {
            release.take().unwrap().send(()).unwrap();
        }
        _ => {}
    });
    let clock = ScriptClock::default();
    let result = dispatch(
        &clock,
        runtime,
        60_000,
        1,
        &mut |_| clock.tick.store(1000, SeqCst),
        Box::new(Writer {
            entered,
            release: release_rx,
            panic: false,
        }),
    )
    .unwrap();
    assert_eq!(result.cleanup, CleanupStatus::VerifiedStopped);
    assert!(
        seen_rx.try_recv().is_ok(),
        "the offer never met the busy mailbox"
    );
}

#[test]
fn first_event_timeout_closes_the_unclaimed_send_boundary() {
    struct BlockedClaim {
        entered: mpsc::Sender<()>,
        release: Receiver<()>,
        dropped: mpsc::Sender<()>,
    }

    impl turn_dispatch::SendClaimGuard for BlockedClaim {
        fn claim(&self, boundary: &std::sync::atomic::AtomicU8) -> Result<bool, WeftonError> {
            self.entered.send(()).unwrap();
            receive(&self.release, "claim release");
            Ok(boundary.compare_exchange(0, 1, SeqCst, SeqCst).is_ok())
        }
    }

    impl Drop for BlockedClaim {
        fn drop(&mut self) {
            self.dropped.send(()).unwrap();
        }
    }

    let (entered, worker_entered) = mpsc::channel();
    let (release, worker_release) = mpsc::channel();
    let (dropped, worker_dropped) = mpsc::channel();
    let clock = Arc::new(ScriptClock::default());
    let supervisor_clock = Arc::clone(&clock);
    let mut waiting = Some(worker_entered);
    probe(50, move |stage| {
        if matches!(stage, WaitStage::BeforeRegister)
            && let Some(worker_entered) = waiting.take()
        {
            receive(&worker_entered, "worker blocked in claim");
            supervisor_clock.tick.store(10, SeqCst);
        }
    });
    let sent = Arc::new(AtomicBool::new(false));
    let transport_sent = Arc::clone(&sent);
    let release_from_interrupt = release.clone();
    let request = request();
    let receipt = adapter_result(&request);
    let transport = ScriptTransport::with_interrupt(
        move |request, _| {
            transport_sent.store(true, SeqCst);
            Ok(adapter_result(request))
        },
        move |_| {
            let _ = release_from_interrupt.send(());
            Ok(receipt)
        },
    );
    let mut supervisor = turn_supervisor(
        &TurnSupervisorConfig {
            idle_ms: 60_000,
            tool_cap_ms: 60_000,
            total_ms: 60_000,
            first_event_ms: Some(10),
        },
        0,
    );
    let settings = turn_dispatch::TurnDispatchSettings {
        operation_clock: operation(),
        cancellation_revision: 42,
        agent_id: "agent".into(),
        turn_limits: SessionTurnLimits {
            max_turn_ms: None,
            stall_ms: None,
        },
        heartbeat_s: 0,
    };
    let outcome = turn_dispatch::dispatch_supervised_guarded(
        &request,
        Arc::new(transport),
        clock.as_ref(),
        &settings,
        &mut supervisor,
        &mut |_| panic!("unexpected event"),
        Box::new(io::sink()),
        Some(Box::new(BlockedClaim {
            entered,
            release: worker_release,
            dropped,
        })),
    );
    WAIT_PROBE.set(None);
    let _ = release.send(());
    receive(&worker_dropped, "worker released claim");
    assert!(
        !sent.load(SeqCst),
        "transport sent after first-event timeout"
    );
    let error = outcome.unwrap_err();
    assert_eq!(
        error.details.get("send_state"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "not_sent".into()
        ))
    );
}

#[test]
fn recovery_hold_after_claim_closes_boundary_without_sending() {
    use std::sync::atomic::AtomicU8;
    use wefton_foundation::core_error::JsonValue;

    struct Held;
    impl turn_dispatch::SendClaimGuard for Held {
        fn claim(&self, boundary: &AtomicU8) -> Result<bool, WeftonError> {
            boundary.compare_exchange(0, 1, SeqCst, SeqCst).unwrap();
            Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "recovery_run_held".into(),
                details: Default::default(),
            })
        }
    }

    let boundary = Arc::new(AtomicU8::new(0));
    let (operation_clock, mut supervisor) = inputs(60_000);
    let error = turn_dispatch::dispatch_supervised_observed(
        &request(),
        Arc::new(ScriptTransport::new(|_, _| panic!("held turn sent"))),
        &ScriptClock::default(),
        &turn_dispatch::TurnDispatchSettings {
            operation_clock,
            cancellation_revision: 42,
            agent_id: "agent".into(),
            turn_limits: SessionTurnLimits {
                max_turn_ms: None,
                stall_ms: None,
            },
            heartbeat_s: 0,
        },
        &mut supervisor,
        &mut |_| panic!("unexpected event"),
        Box::new(io::sink()),
        Some(Box::new(Held)),
        None,
        boundary.clone(),
        None,
    )
    .unwrap_err();
    assert_eq!(error.message, "recovery_run_held");
    assert_eq!(boundary.load(SeqCst), 2);
    assert_eq!(
        error.details["send_state"],
        JsonValue::String("not_sent".into())
    );
}
