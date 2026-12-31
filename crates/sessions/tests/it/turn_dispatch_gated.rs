#![allow(missing_docs)]

pub use wefton_sessions::turn_progress;
#[allow(dead_code)]
#[path = "../../src/turn_dispatch.rs"]
pub(super) mod turn_dispatch;

use std::io::{self, Write};
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant, SystemTime};
use wefton_contracts::platform_policy_records::{
    ClockReconcileResult, ClockReconcileStatus, OperationClock,
};
use wefton_contracts::platform_records::{ClockEvidence, PlatformScope};
use wefton_contracts::steer::{SteerOutcome, SteerRequest};
use wefton_contracts::turn_contract::*;
use wefton_execution_ports::{
    clock::ClockPort,
    transport::{RuntimeOpenRequest, TransportPort},
};
use wefton_foundation::core_error::WeftonError;
use wefton_policy_rules::policy_limits::SessionTurnLimits;
use wefton_session_rules::turn_supervisor::{self, TurnSupervisorConfig};

#[derive(Default)]
struct Gate {
    entered: AtomicBool,
    released: Mutex<bool>,
    signal: Condvar,
    writer_finished: AtomicBool,
    send_calls: std::sync::atomic::AtomicUsize,
}
struct BlockingWriter(Arc<Gate>);
impl Write for BlockingWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let guard = self.0.released.lock().unwrap();
        self.0.entered.store(true, Ordering::SeqCst);
        self.0.signal.notify_all();
        let guard = self
            .0
            .signal
            .wait_while(guard, |released| !*released)
            .unwrap();
        self.0.writer_finished.store(true, Ordering::SeqCst);
        self.0.signal.notify_all();
        drop(guard);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
struct Clock(AtomicU64);
impl ClockPort for Clock {
    fn now(&self) -> SystemTime {
        SystemTime::UNIX_EPOCH
    }
    fn sleep(&self, _: u64) {
        panic!("dispatch must wait for channel activity")
    }
    fn reconcile_clock(&self, c: &OperationClock) -> Result<ClockReconcileResult, WeftonError> {
        let elapsed = self.0.load(Ordering::SeqCst);
        Ok(ClockReconcileResult {
            interface_revision: c.interface_revision.clone(),
            schema_version: c.schema_version,
            request_id: c.request_id.clone(),
            scope: c.scope.clone(),
            reason_code: String::new(),
            status: ClockReconcileStatus::WithinDeadline,
            remaining_ms: c.remaining_ms.saturating_sub(elapsed),
            elapsed_awake_ms: elapsed,
            elapsed_suspend_ms: 0,
            clock_evidence: ClockEvidence::Verified,
            evidence_ref: None,
        })
    }
}
struct Runtime(Arc<Gate>, bool);
impl TransportPort for Runtime {
    fn open_runtime(&self, _: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        panic!("unexpected open")
    }
    fn send_turn(
        &self,
        request: &TurnRequest,
        emit: &mut dyn FnMut(TurnEvent),
    ) -> Result<TurnResult, WeftonError> {
        self.0.send_calls.fetch_add(1, Ordering::SeqCst);
        let event = |event| TurnEvent {
            turn_id: request.turn_id.clone(),
            runtime_session_id: request.runtime_session_id.clone(),
            request_message_ids: request.prompt_member_ids.clone(),
            observed_at: SystemTime::UNIX_EPOCH,
            event,
        };
        emit(event(TurnEventKind::Progress {
            detail: wefton_foundation::core_error::JsonValue::Null,
        }));
        let guard = self.0.released.lock().unwrap();
        drop(
            self.0
                .signal
                .wait_while(guard, |_| !self.0.entered.load(Ordering::SeqCst))
                .unwrap(),
        );
        emit(event(TurnEventKind::Completed {
            reply: "answer".into(),
        }));
        if self.1 {
            Err(adapter_error())
        } else {
            Ok(adapter_result(request))
        }
    }
    fn steer(&self, _: &SteerRequest) -> Result<SteerOutcome, WeftonError> {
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
fn adapter_error() -> WeftonError {
    WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IoError,
        message: "adapter error".into(),
        details: [(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String("fake".into()),
        )]
        .into_iter()
        .collect(),
    }
}
pub(super) fn adapter_result(request: &TurnRequest) -> TurnResult {
    TurnResult {
        failure_class: None,
        failure_detail: None,
        failure_retry_after_ms: None,
        quota_windows: Vec::new(),
        refusals: Vec::new(),
        ok: true,
        status: TurnStatus::Completed,
        reply: Some("answer".into()),
        reason: Some("adapter-reason".into()),
        turn_id: request.turn_id.clone(),
        runtime_session_id: request.runtime_session_id.clone(),
        request_message_ids: request.prompt_member_ids.clone(),
        addressed_message_ids: vec![request.message_id.clone()],
        duration_ms: 73,
        exit_code: Some(0),
        os_error_code: None,
        cleanup: CleanupStatus::VerifiedStopped,
        usage: None,
    }
}
pub(super) fn operation() -> OperationClock {
    OperationClock {
        interface_revision: "v".into(),
        schema_version: 1,
        request_id: "a".into(),
        scope: PlatformScope {
            os: "fake".into(),
            user_identity: "user".into(),
            data_dir_identity: "dir".into(),
            project_id: None,
        },
        reason_code: String::new(),
        operation_id: "op".into(),
        boot_identity: "boot".into(),
        owner_epoch: 1,
        started_utc: SystemTime::UNIX_EPOCH,
        remaining_ms: 1_000_000_000,
        elapsed_awake_ms: 0,
        elapsed_suspend_ms: 0,
        absolute_not_after_utc: None,
        phase: "turn".into(),
        cancel_revision: 1,
        clock_evidence: ClockEvidence::Verified,
    }
}
#[test]
fn blocked_heartbeat_writer_does_not_block_cleanup_or_publish_terminal_event() {
    for fail in [false, true] {
        let gate = Arc::new(Gate::default());
        let clock = Clock(AtomicU64::new(0));
        let request = TurnRequest {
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
                expires_at: Instant::now(),
                cleanup_budget: Duration::from_millis(10),
            },
            cancellation_ref: "ref".into(),
        };
        let settings = turn_dispatch::TurnDispatchSettings {
            operation_clock: operation(),
            cancellation_revision: 42,
            agent_id: "agent".into(),
            turn_limits: SessionTurnLimits {
                max_turn_ms: None,
                stall_ms: None,
            },
            heartbeat_s: 1,
        };
        let mut state = turn_supervisor::turn_supervisor(
            &TurnSupervisorConfig {
                idle_ms: 1_000_000_000,
                tool_cap_ms: 1_000_000_000,
                total_ms: 1_000_000_000,
                first_event_ms: None,
            },
            0,
        );
        let mut terminal_events = 0;
        let outcome = turn_dispatch::dispatch_supervised(
            &request,
            Arc::new(Runtime(gate.clone(), fail)),
            &clock,
            &settings,
            &mut state,
            &mut |event| {
                if matches!(
                    event.event,
                    TurnEventKind::Completed { .. } | TurnEventKind::Failed { .. }
                ) {
                    terminal_events += 1;
                }
                clock.0.store(1000, Ordering::SeqCst);
            },
            Box::new(BlockingWriter(gate.clone())),
        );
        if fail {
            assert_eq!(outcome.unwrap_err(), adapter_error());
        } else {
            let mut expected = adapter_result(&request);
            expected.cleanup = CleanupStatus::CleanupUnconfirmed;
            assert_eq!(outcome.unwrap(), expected);
        }
        assert_eq!(terminal_events, 0);
        assert!(gate.entered.load(Ordering::SeqCst));
        assert!(!gate.writer_finished.load(Ordering::SeqCst));
        *gate.released.lock().unwrap() = true;
        gate.signal.notify_all();
        let guard = gate.released.lock().unwrap();
        drop(
            gate.signal
                .wait_while(guard, |_| !gate.writer_finished.load(Ordering::SeqCst))
                .unwrap(),
        );
    }
    for fail_on in [1, 2] {
        turn_dispatch::worker::FAIL_ON_SPAWN.set(fail_on);
        let gate = Arc::new(Gate::default());
        let clock = Clock(AtomicU64::new(0));
        let request = TurnRequest {
            effort: None,
            project_id: "project".into(),
            agent_id: "agent".into(),
            message_id: "a".into(),
            turn_id: "spawn-turn".into(),
            runtime_session_id: "session".into(),
            context_policy: wefton_contracts::proto_vocab::ContextPolicy::Fresh,
            text: String::new(),
            prompt_member_ids: vec!["a".into()],
            timeouts: default_turn_timeouts(),
            deadline: TurnDeadline {
                expires_at: Instant::now(),
                cleanup_budget: Duration::from_millis(10),
            },
            cancellation_ref: "ref".into(),
        };
        let settings = turn_dispatch::TurnDispatchSettings {
            operation_clock: operation(),
            cancellation_revision: 42,
            agent_id: "agent".into(),
            turn_limits: SessionTurnLimits {
                max_turn_ms: None,
                stall_ms: None,
            },
            heartbeat_s: 1,
        };
        let mut state = turn_supervisor::turn_supervisor(
            &TurnSupervisorConfig {
                idle_ms: 1_000_000_000,
                tool_cap_ms: 1_000_000_000,
                total_ms: 1_000_000_000,
                first_event_ms: None,
            },
            0,
        );
        let error = turn_dispatch::dispatch_supervised(
            &request,
            Arc::new(Runtime(gate.clone(), false)),
            &clock,
            &settings,
            &mut state,
            &mut |_| panic!("unexpected event"),
            Box::new(io::sink()),
        )
        .unwrap_err();
        assert_eq!(
            error.code,
            wefton_foundation::core_error::ErrorCode::IoError
        );
        assert_eq!(error.message, "Turn supervision could not start");
        assert!(
            matches!(error.details.get("reason"), Some(wefton_foundation::core_error::JsonValue::String(value)) if value == "turn_supervision_start_failed"),
            "reason field"
        );
        assert!(
            matches!(error.details.get("send_state"), Some(wefton_foundation::core_error::JsonValue::String(value)) if value == "not_sent"),
            "send_state field"
        );
        assert!(
            matches!(error.details.get("attempt"), Some(wefton_foundation::core_error::JsonValue::String(value)) if value == "spawn-turn"),
            "attempt field"
        );
        assert_eq!(gate.send_calls.load(Ordering::SeqCst), 0);
    }
}

mod prepare_reply_refusals {
    use super::turn_dispatch;
    use wefton_contracts::turn_contract::{CleanupStatus, TurnRequest, TurnResult, TurnStatus};

    fn request() -> TurnRequest {
        TurnRequest {
            project_id: "p".into(),
            agent_id: "worker-1".into(),
            message_id: "m-1".into(),
            turn_id: "t-1".into(),
            runtime_session_id: "s-1".into(),
            context_policy: wefton_contracts::proto_vocab::ContextPolicy::Fresh,
            effort: None,
            text: "brief".into(),
            prompt_member_ids: vec!["m-1".into()],
            timeouts: wefton_contracts::turn_contract::TurnTimeouts {
                idle_ms: 1,
                tool_ms: 1,
                total_ms: 1,
                first_event_ms: 1,
            },
            deadline: wefton_contracts::turn_contract::TurnDeadline {
                expires_at: super::Instant::now() + super::Duration::from_secs(60),
                cleanup_budget: super::Duration::from_secs(1),
            },
            cancellation_ref: "c-1".into(),
        }
    }

    fn result(reply: &str, reason: Option<&str>) -> TurnResult {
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
            turn_id: "t-1".into(),
            runtime_session_id: "s-1".into(),
            request_message_ids: vec!["m-1".into()],
            addressed_message_ids: vec!["m-1".into()],
            duration_ms: 1,
            exit_code: None,
            os_error_code: None,
            cleanup: CleanupStatus::VerifiedStopped,
            usage: None,
        }
    }

    #[test]
    fn settled_reply_is_exactly_what_the_agent_wrote() {
        // The directive classifier reads the settled reply, so the
        // turn's refusals never stand in it: they travel as fields
        // of the result and are told where they are shown.
        let mut answered = result("the answer", None);
        answered.refusals = vec![wefton_contracts::turn_contract::TurnRefusal {
            kind: "edit".into(),
            title: "Create".into(),
            reason: "DeniedKind".into(),
        }];
        let settlement = turn_dispatch::prepare_reply_with_saver(&request(), &answered, None)
            .expect("refused answer settles");
        assert_eq!(settlement.reply, "the answer");
    }

    #[test]
    fn settled_reply_without_refusals_is_the_answer() {
        let settlement =
            turn_dispatch::prepare_reply_with_saver(&request(), &result("the answer", None), None)
                .expect("answer settles");
        assert_eq!(settlement.reply, "the answer");
        let settlement = turn_dispatch::prepare_reply_with_saver(
            &request(),
            &result("the answer", Some("cancelled")),
            None,
        )
        .expect("other reasons settle unchanged");
        assert_eq!(settlement.reply, "the answer");
    }

    #[test]
    fn a_full_size_answer_with_refusals_still_settles() {
        // No prefix is added to the reply, so a valid 64 KiB answer
        // stays deliverable no matter the refusals.
        let mut answered = result(
            &"a".repeat(wefton_feature_ports::messages::MAX_SETTLEMENT_REPLY_BYTES),
            None,
        );
        answered.refusals = vec![wefton_contracts::turn_contract::TurnRefusal {
            kind: "edit".into(),
            title: "Create".into(),
            reason: "DeniedKind".into(),
        }];
        let settlement = turn_dispatch::prepare_reply_with_saver(&request(), &answered, None)
            .expect("a full-size refused answer settles");
        assert_eq!(
            settlement.reply.len(),
            wefton_feature_ports::messages::MAX_SETTLEMENT_REPLY_BYTES
        );
    }

    #[test]
    fn one_byte_over_64kib_and_5mb_and_cjk_cut_settle_cleanly() {
        let limit = wefton_feature_ports::messages::MAX_SETTLEMENT_REPLY_BYTES;
        // Exactly 64 KiB: unchanged byte for byte.
        let exact = "a".repeat(limit);
        let settled_exact =
            turn_dispatch::prepare_reply_with_saver(&request(), &result(&exact, None), None)
                .expect("64 KiB exactly settles");
        assert_eq!(settled_exact.reply, exact);

        // One byte more than 64 KiB: settles within limit, keeps head & tail and omitted count.
        let over_one = format!("HEAD-{}TAIL", "x".repeat(limit + 1 - 9));
        assert_eq!(over_one.len(), limit + 1);
        let settled_over =
            turn_dispatch::prepare_reply_with_saver(&request(), &result(&over_one, None), None)
                .expect("64 KiB + 1 settles");
        assert!(settled_over.reply.len() <= limit);
        assert!(settled_over.reply.starts_with("HEAD-"));
        assert!(settled_over.reply.ends_with("TAIL"));
        assert!(settled_over.reply.contains("bytes omitted"));
        assert!(settled_over.reply.contains("full answer was not kept"));

        // 5 MB answer: settles within limit, keeps head & tail.
        let five_mb = format!("START-5MB-{}-END-5MB", "b".repeat(5 * 1024 * 1024));
        let settled_5mb =
            turn_dispatch::prepare_reply_with_saver(&request(), &result(&five_mb, None), None)
                .expect("5 MB settles");
        assert!(settled_5mb.reply.len() <= limit);
        assert!(settled_5mb.reply.starts_with("START-5MB-"));
        assert!(settled_5mb.reply.ends_with("-END-5MB"));
        assert!(settled_5mb.reply.contains("bytes omitted"));

        // Cut in the middle of a 3-byte Chinese character ("中" = 3 bytes).
        // Repeat enough "中" plus leading offset bytes so limit/2 lands mid-character.
        let cjk = format!("頭{}{}", "中".repeat(limit / 2), "尾");
        let settled_cjk =
            turn_dispatch::prepare_reply_with_saver(&request(), &result(&cjk, None), None)
                .expect("CJK long reply settles on char boundaries");
        assert!(settled_cjk.reply.len() <= limit);
        assert!(settled_cjk.reply.starts_with("頭中"));
        assert!(settled_cjk.reply.ends_with("中尾"));
        assert!(settled_cjk.reply.contains("bytes omitted"));
    }
}
