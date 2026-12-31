#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant, SystemTime};
    use wefton_contracts::platform_policy_records::{
        ClockReconcileResult, ClockReconcileStatus, OperationClock,
    };
    use wefton_contracts::platform_records::{ClockEvidence, PlatformScope};
    use wefton_contracts::platform_recovery_records::{RecoveryFlushRequest, RecoveryFlushResult};
    use wefton_contracts::steer::{SteerOutcome, SteerRequest};
    use wefton_contracts::turn_contract::*;
    use wefton_execution_ports::{
        clock::ClockPort,
        transport::{RuntimeOpenRequest, TransportPort},
    };
    use wefton_feature_ports::messages::{MessageRecovery, SettlementResult};
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    use wefton_session_rules::turn_supervisor::{self, ProgressEvent, TurnTimeoutReason};
    use wefton_sessions::turn_dispatch::*;

    struct Fake;
    impl TransportPort for Fake {
        fn open_runtime(&self, _: &RuntimeOpenRequest) -> Result<String, WeftonError> {
            panic!("unexpected launch")
        }
        fn send_turn(
            &self,
            _: &TurnRequest,
            _: &mut dyn FnMut(TurnEvent),
        ) -> Result<TurnResult, WeftonError> {
            panic!("unexpected launch")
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
    impl MessageRecovery for Fake {
        fn flush_journal(
            &self,
            _: &RecoveryFlushRequest,
        ) -> Result<RecoveryFlushResult, WeftonError> {
            panic!("unexpected flush")
        }
        fn settle_message(&self, _: &str) -> Result<SettlementResult, WeftonError> {
            panic!("unexpected settlement")
        }
    }
    #[derive(Default)]
    struct RecordingRecovery(
        std::sync::Mutex<Vec<wefton_feature_ports::messages::ReplySettlement>>,
    );
    impl MessageRecovery for RecordingRecovery {
        fn flush_journal(
            &self,
            _: &RecoveryFlushRequest,
        ) -> Result<RecoveryFlushResult, WeftonError> {
            panic!("unexpected flush")
        }
        fn settle_message(&self, _: &str) -> Result<SettlementResult, WeftonError> {
            panic!("unexpected settlement")
        }
        fn stage_reply(
            &self,
            reply: &wefton_feature_ports::messages::ReplySettlement,
        ) -> Result<SettlementResult, WeftonError> {
            self.0.lock().unwrap().push(reply.clone());
            Ok(SettlementResult)
        }
        fn settle_reply(
            &self,
            reply: &wefton_feature_ports::messages::ReplySettlement,
        ) -> Result<SettlementResult, WeftonError> {
            self.0.lock().unwrap().push(reply.clone());
            Ok(SettlementResult)
        }
    }
    struct FakeClock(u64, ClockReconcileStatus);
    impl ClockPort for FakeClock {
        fn now(&self) -> SystemTime {
            SystemTime::UNIX_EPOCH
        }
        fn sleep(&self, _: u64) {
            panic!("unexpected sleep")
        }
        fn reconcile_clock(&self, c: &OperationClock) -> Result<ClockReconcileResult, WeftonError> {
            Ok(ClockReconcileResult {
                interface_revision: c.interface_revision.clone(),
                schema_version: c.schema_version,
                request_id: c.request_id.clone(),
                scope: c.scope.clone(),
                reason_code: String::new(),
                status: self.1.clone(),
                remaining_ms: 100,
                elapsed_awake_ms: self.0,
                elapsed_suspend_ms: 0,
                clock_evidence: ClockEvidence::Verified,
                evidence_ref: None,
            })
        }
    }
    struct FailingClock;
    impl ClockPort for FailingClock {
        fn now(&self) -> SystemTime {
            SystemTime::UNIX_EPOCH
        }
        fn sleep(&self, _: u64) {
            panic!("unexpected sleep")
        }
        fn reconcile_clock(&self, _: &OperationClock) -> Result<ClockReconcileResult, WeftonError> {
            Err(WeftonError {
                code: ErrorCode::IoError,
                message: "clock unavailable".into(),
                details: [("reason".into(), JsonValue::String("clock_failed".into()))]
                    .into_iter()
                    .collect(),
            })
        }
    }
    fn operation_clock() -> OperationClock {
        OperationClock {
            interface_revision: String::new(),
            schema_version: 1,
            request_id: String::new(),
            scope: PlatformScope {
                os: String::new(),
                user_identity: String::new(),
                data_dir_identity: String::new(),
                project_id: None,
            },
            reason_code: String::new(),
            operation_id: String::new(),
            boot_identity: String::new(),
            owner_epoch: 0,
            started_utc: SystemTime::UNIX_EPOCH,
            remaining_ms: 100,
            elapsed_awake_ms: 0,
            elapsed_suspend_ms: 0,
            absolute_not_after_utc: None,
            phase: String::new(),
            cancel_revision: 0,
            clock_evidence: ClockEvidence::Verified,
        }
    }
    fn request() -> TurnRequest {
        TurnRequest {
            effort: None,
            project_id: "project".into(),
            agent_id: "agent".into(),
            message_id: "a".into(),
            turn_id: "turn".into(),
            runtime_session_id: "session".into(),
            context_policy: wefton_contracts::proto_vocab::ContextPolicy::Fresh,
            text: String::new(),
            prompt_member_ids: vec!["a".into()],
            timeouts: default_turn_timeouts(),
            deadline: TurnDeadline {
                expires_at: Instant::now(),
                cleanup_budget: Duration::ZERO,
            },
            cancellation_ref: String::new(),
        }
    }
    fn result() -> TurnResult {
        TurnResult {
            failure_class: None,
            failure_detail: None,
            failure_retry_after_ms: None,
            quota_windows: Vec::new(),
            refusals: Vec::new(),
            ok: true,
            status: TurnStatus::Completed,
            reply: Some("reply".into()),
            reason: None,
            turn_id: "turn".into(),
            runtime_session_id: "session".into(),
            request_message_ids: vec!["a".into(), "b".into()],
            addressed_message_ids: vec!["a".into(), "b".into(), "c".into(), "a".into()],
            duration_ms: 0,
            exit_code: None,
            os_error_code: None,
            cleanup: CleanupStatus::VerifiedStopped,
            usage: None,
        }
    }
    #[test]
    fn correlation_and_fenced_blocks() {
        assert_eq!(correlate_reply(&request(), &result()), vec!["a", "b"]);
        let mut wrong = result();
        wrong.turn_id = "other".into();
        assert!(correlate_reply(&request(), &wrong).is_empty());
        let text = "intro\n```\nREPLY_TO b\n```\nREPLY_TO b\nanswer b\nREPLY_TO a\nanswer a";
        assert_eq!(
            reply_for_request(text, "a", true),
            "intro\n```\nREPLY_TO b\n```\nanswer a"
        );
        assert_eq!(reply_for_request(text, "b", false), "answer b");
    }
    #[test]
    fn settlement_stages_then_settles_the_same_correlated_reply() {
        let owner = RecordingRecovery::default();
        assert!(settle_reply(&request(), &result(), &owner).is_ok());
        let calls = owner.0.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(calls[0] == calls[1]);
        assert_eq!(calls[0].project_id, "project");
        assert_eq!(calls[0].agent_id, "agent");
        assert_eq!(calls[0].addressed_message_ids, ["a", "b"]);
        let event = wefton_state_ports::audit::sanitized_audit_event_value(&calls[0].audit.event);
        let JsonValue::Object(event) = event else {
            panic!("audit event")
        };
        assert_eq!(
            event.get("actor"),
            Some(&JsonValue::String("agent:agent".into()))
        );
        assert_eq!(
            event.get("action"),
            Some(&JsonValue::String("reply.settle".into()))
        );
        let Some(JsonValue::Object(scope)) = event.get("scope") else {
            panic!("scope")
        };
        assert_eq!(
            scope.get("session_id"),
            Some(&JsonValue::String(request().runtime_session_id))
        );
        assert_eq!(
            scope.get("turn_id"),
            Some(&JsonValue::String(request().turn_id))
        );
        let Some(JsonValue::Object(data)) = event.get("data") else {
            panic!("data")
        };
        assert_eq!(
            data.get("addressed_message_ids"),
            Some(&JsonValue::Array(vec![
                JsonValue::String("a".into()),
                JsonValue::String("b".into())
            ]))
        );
    }

    #[test]
    fn settlement_rejects_wrong_message_ids_before_owner_effect() {
        let owner = RecordingRecovery::default();
        let mut wrong = result();
        wrong.addressed_message_ids = vec!["other".into()];
        assert_eq!(
            settle_reply(&request(), &wrong, &owner).unwrap_err().code,
            ErrorCode::InvalidInput
        );
        assert!(owner.0.lock().unwrap().is_empty());
    }

    #[test]
    fn settlement_fails_closed_before_owner_effect() {
        assert_eq!(
            settle_reply(&request(), &result(), &Fake).unwrap_err().code,
            ErrorCode::Unsupported
        );
    }

    #[test]
    fn unconfirmed_clock_before_send_has_not_sent_evidence() {
        let settings = TurnDispatchSettings {
            operation_clock: operation_clock(),
            cancellation_revision: 7,
            agent_id: "agent".into(),
            turn_limits: wefton_policy_rules::policy_limits::SessionTurnLimits {
                max_turn_ms: None,
                stall_ms: None,
            },
            heartbeat_s: 0,
        };
        let mut state =
            turn_supervisor::turn_supervisor(&turn_supervisor::default_turn_supervisor_config(), 0);
        let error = dispatch_turn(
            &request(),
            std::sync::Arc::new(Fake),
            &FakeClock(0, ClockReconcileStatus::ClockUnconfirmed),
            &settings,
            &mut state,
            &mut |_| panic!("unexpected event"),
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(
            error.message,
            "session coordinator state is not wired yet (reason: clock_unconfirmed)"
        );
        assert!(
            matches!(error.details.get("reason"), Some(JsonValue::String(value)) if value == "clock_unconfirmed"),
            "reason field"
        );
        assert!(
            matches!(error.details.get("send_state"), Some(JsonValue::String(value)) if value == "not_sent"),
            "send_state field"
        );
        assert!(
            matches!(error.details.get("attempt"), Some(JsonValue::String(value)) if value == "turn"),
            "attempt field"
        );
    }
    #[test]
    fn clock_error_before_send_preserves_details_and_adds_evidence() {
        let settings = TurnDispatchSettings {
            operation_clock: operation_clock(),
            cancellation_revision: 7,
            agent_id: "agent".into(),
            turn_limits: wefton_policy_rules::policy_limits::SessionTurnLimits {
                max_turn_ms: None,
                stall_ms: None,
            },
            heartbeat_s: 0,
        };
        let mut state =
            turn_supervisor::turn_supervisor(&turn_supervisor::default_turn_supervisor_config(), 0);
        let error = dispatch_turn(
            &request(),
            std::sync::Arc::new(Fake),
            &FailingClock,
            &settings,
            &mut state,
            &mut |_| panic!("unexpected event"),
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::IoError);
        assert_eq!(error.message, "clock unavailable");
        assert!(
            matches!(error.details.get("reason"), Some(JsonValue::String(value)) if value == "clock_failed"),
            "reason field"
        );
        assert!(
            matches!(error.details.get("send_state"), Some(JsonValue::String(value)) if value == "not_sent"),
            "send_state field"
        );
        assert!(
            matches!(error.details.get("attempt"), Some(JsonValue::String(value)) if value == "turn"),
            "attempt field"
        );
    }
    #[test]
    fn supervisor_checks_deadline_before_chatty_progress_and_fires_once() {
        let config = turn_supervisor::TurnSupervisorConfig {
            idle_ms: 10,
            tool_cap_ms: 50,
            total_ms: 100,
            first_event_ms: None,
        };
        let mut state = turn_supervisor::turn_supervisor(&config, 0);
        let progress = ProgressEvent::Output { bytes: 1 };
        assert_eq!(
            drive_turn_supervisor(
                &mut state,
                &FakeClock(10, ClockReconcileStatus::WithinDeadline),
                &operation_clock(),
                &progress
            )
            .unwrap(),
            Some(TurnTimeoutReason::TimeoutIdle)
        );
        assert_eq!(
            drive_turn_supervisor(
                &mut state,
                &FakeClock(11, ClockReconcileStatus::Expired),
                &operation_clock(),
                &progress
            )
            .unwrap(),
            None
        );
    }
}

mod dispatch_tests {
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
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    use wefton_policy_rules::policy_limits::SessionTurnLimits;
    use wefton_session_rules::turn_supervisor::{
        TurnSupervisorConfig, turn_supervisor, turn_supervisor_from_hand_over,
    };
    use wefton_sessions::turn_dispatch::{TurnDispatchSettings, dispatch_turn};

    struct Clock {
        tick: Arc<AtomicU64>,
        active: Arc<AtomicBool>,
        fail_after_send: bool,
        step: u64,
        suspend_after_activity: u64,
        cleanup_started: Option<Arc<(Mutex<bool>, Condvar)>>,
        interrupt_gate: Option<Arc<(Mutex<bool>, Condvar)>>,
    }
    impl ClockPort for Clock {
        fn now(&self) -> SystemTime {
            SystemTime::UNIX_EPOCH
        }
        fn sleep(&self, _: u64) {
            panic!("dispatch must wait for channel activity")
        }
        fn elapsed_origin(&self) -> Box<dyn Fn() -> Duration + Send + Sync> {
            let tick = self.tick.clone();
            let start = tick.load(Ordering::SeqCst);
            if let Some(started) = &self.cleanup_started {
                let (lock, signal) = &**started;
                *lock.lock().unwrap() = true;
                signal.notify_all();
            }
            let interrupt_gate = self.interrupt_gate.clone();
            Box::new(move || {
                if let Some(gate) = &interrupt_gate {
                    let (lock, signal) = &**gate;
                    let guard = lock.lock().unwrap();
                    drop(
                        signal
                            .wait_while(guard, |interrupted| !*interrupted)
                            .unwrap(),
                    );
                }
                Duration::from_millis(tick.load(Ordering::SeqCst).saturating_sub(start))
            })
        }
        fn reconcile_clock(&self, c: &OperationClock) -> Result<ClockReconcileResult, WeftonError> {
            if self.fail_after_send && self.active.load(Ordering::SeqCst) {
                return Err(WeftonError {
                    code: ErrorCode::IoError,
                    message: "clock failure".into(),
                    details: [("reason".into(), JsonValue::String("fake_clock".into()))]
                        .into_iter()
                        .collect(),
                });
            }
            let now = if self.step != 0 && self.active.load(Ordering::SeqCst) {
                self.tick.fetch_add(self.step, Ordering::SeqCst) + self.step
            } else {
                self.tick.load(Ordering::SeqCst)
            };
            let suspended = if self.active.load(Ordering::SeqCst) {
                self.suspend_after_activity
            } else {
                0
            };
            let total = now.saturating_add(suspended);
            Ok(ClockReconcileResult {
                interface_revision: c.interface_revision.clone(),
                schema_version: c.schema_version,
                request_id: c.request_id.clone(),
                scope: c.scope.clone(),
                reason_code: String::new(),
                status: if total >= c.remaining_ms {
                    ClockReconcileStatus::Expired
                } else {
                    ClockReconcileStatus::WithinDeadline
                },
                remaining_ms: c.remaining_ms.saturating_sub(total),
                elapsed_awake_ms: now,
                elapsed_suspend_ms: suspended,
                clock_evidence: ClockEvidence::Verified,
                evidence_ref: None,
            })
        }
    }
    #[derive(Clone, Copy)]
    enum Mode {
        Complete,
        Cancel,
        Error,
        ClockError,
        Stall,
        Wait,
        Late,
        Activity,
        ActivityComplete,
        PromptAfterStartup,
        SuspendAfterOutput,
    }
    struct Runtime {
        mode: Mode,
        tick: Arc<AtomicU64>,
        active: Arc<AtomicBool>,
        gate: Arc<(Mutex<bool>, Condvar)>,
        interrupted: Arc<Mutex<Vec<CancellationRequest>>>,
        cleanup_started: Option<Arc<(Mutex<bool>, Condvar)>>,
    }
    impl TransportPort for Runtime {
        fn open_runtime(&self, _: &RuntimeOpenRequest) -> Result<String, WeftonError> {
            panic!("unexpected open")
        }
        fn send_turn_observed(
            &self,
            request: &TurnRequest,
            _accept: Option<wefton_execution_ports::transport::TurnAcceptCallback<'_>>,
            activity: &mut dyn FnMut(wefton_execution_ports::transport::TurnActivity),
            emit: &mut dyn FnMut(TurnEvent),
        ) -> Result<TurnResult, WeftonError> {
            if matches!(self.mode, Mode::PromptAfterStartup) {
                self.tick.store(128_955, Ordering::SeqCst);
            }
            activity(wefton_execution_ports::transport::TurnActivity::PromptHandedOver);
            self.send_turn(request, emit)
        }
        fn send_turn(
            &self,
            request: &TurnRequest,
            emit: &mut dyn FnMut(TurnEvent),
        ) -> Result<TurnResult, WeftonError> {
            match self.mode {
                Mode::Error => {
                    return Err(WeftonError {
                        code: ErrorCode::IoError,
                        message: "transport failure".into(),
                        details: [("reason".into(), JsonValue::String("fake".into()))]
                            .into_iter()
                            .collect(),
                    });
                }
                Mode::Stall => emit(TurnEvent {
                    turn_id: request.turn_id.clone(),
                    runtime_session_id: request.runtime_session_id.clone(),
                    request_message_ids: request.prompt_member_ids.clone(),
                    observed_at: SystemTime::UNIX_EPOCH,
                    event: TurnEventKind::Progress {
                        detail: JsonValue::Object(
                            [("kind".into(), JsonValue::String("thought".into()))]
                                .into_iter()
                                .collect(),
                        ),
                    },
                }),
                Mode::Activity => {
                    // The exact Progress shape session_rpc_turn emits for
                    // app-server activity notifications.
                    for _ in 0..30 {
                        emit(TurnEvent {
                            turn_id: request.turn_id.clone(),
                            runtime_session_id: request.runtime_session_id.clone(),
                            request_message_ids: request.prompt_member_ids.clone(),
                            observed_at: SystemTime::UNIX_EPOCH,
                            event: TurnEventKind::Progress {
                                detail: JsonValue::Object(
                                    [("item_id".into(), JsonValue::String("item-1".into()))]
                                        .into_iter()
                                        .collect(),
                                ),
                            },
                        });
                    }
                }
                Mode::Late => {
                    emit(TurnEvent {
                        turn_id: request.turn_id.clone(),
                        runtime_session_id: request.runtime_session_id.clone(),
                        request_message_ids: request.prompt_member_ids.clone(),
                        observed_at: SystemTime::UNIX_EPOCH,
                        event: TurnEventKind::Completed {
                            reply: "late".into(),
                        },
                    });
                    self.tick.store(20, Ordering::SeqCst);
                }
                Mode::PromptAfterStartup | Mode::SuspendAfterOutput => {
                    for text in ["review", " answer"] {
                        emit(TurnEvent {
                            turn_id: request.turn_id.clone(),
                            runtime_session_id: request.runtime_session_id.clone(),
                            request_message_ids: request.prompt_member_ids.clone(),
                            observed_at: SystemTime::UNIX_EPOCH,
                            event: TurnEventKind::Text { text: text.into() },
                        });
                    }
                }
                Mode::ActivityComplete => {
                    // Activity-only stream (the Progress shape
                    // session_rpc_turn emits for app-server item
                    // notifications), then a terminal event: the turn runs
                    // longer than first_event_ms with sub-idle gaps.
                    for _ in 0..60 {
                        emit(TurnEvent {
                            turn_id: request.turn_id.clone(),
                            runtime_session_id: request.runtime_session_id.clone(),
                            request_message_ids: request.prompt_member_ids.clone(),
                            observed_at: SystemTime::UNIX_EPOCH,
                            event: TurnEventKind::Progress {
                                detail: JsonValue::Object(
                                    [("item_id".into(), JsonValue::String("item-1".into()))]
                                        .into_iter()
                                        .collect(),
                                ),
                            },
                        });
                    }
                    emit(TurnEvent {
                        turn_id: request.turn_id.clone(),
                        runtime_session_id: request.runtime_session_id.clone(),
                        request_message_ids: request.prompt_member_ids.clone(),
                        observed_at: SystemTime::UNIX_EPOCH,
                        event: TurnEventKind::Completed {
                            reply: "done".into(),
                        },
                    });
                }
                _ => {}
            }
            if matches!(
                self.mode,
                Mode::Stall | Mode::Wait | Mode::ClockError | Mode::Activity
            ) {
                if matches!(self.mode, Mode::Wait | Mode::ClockError) {
                    self.active.store(true, Ordering::SeqCst);
                }
                let (lock, signal) = &*self.gate;
                let guard = lock.lock().unwrap();
                drop(signal.wait_while(guard, |done| !*done).unwrap());
            }
            Ok(TurnResult {
                failure_class: None,
                failure_detail: None,
                failure_retry_after_ms: None,
                quota_windows: Vec::new(),
                refusals: Vec::new(),
                ok: !matches!(self.mode, Mode::Cancel),
                status: if matches!(self.mode, Mode::Cancel) {
                    TurnStatus::Cancelled
                } else {
                    TurnStatus::Completed
                },
                reply: Some("answer".into()),
                reason: if matches!(self.mode, Mode::Cancel) {
                    Some("adapter_cancelled".into())
                } else {
                    None
                },
                turn_id: request.turn_id.clone(),
                runtime_session_id: request.runtime_session_id.clone(),
                request_message_ids: request.prompt_member_ids.clone(),
                addressed_message_ids: vec![],
                duration_ms: 7,
                exit_code: None,
                os_error_code: None,
                cleanup: CleanupStatus::VerifiedStopped,
                usage: None,
            })
        }
        fn steer(&self, _: &SteerRequest) -> Result<SteerOutcome, WeftonError> {
            panic!("unexpected steer")
        }
        fn interrupt(&self, request: &CancellationRequest) -> Result<TurnResult, WeftonError> {
            if let Some(started) = &self.cleanup_started {
                let (lock, signal) = &**started;
                let guard = lock.lock().unwrap();
                drop(signal.wait_while(guard, |started| !*started).unwrap());
            }
            self.interrupted.lock().unwrap().push(request.clone());
            let (lock, signal) = &*self.gate;
            *lock.lock().unwrap() = true;
            signal.notify_all();
            Ok(TurnResult {
                failure_class: None,
                failure_detail: None,
                failure_retry_after_ms: None,
                quota_windows: Vec::new(),
                refusals: Vec::new(),
                ok: false,
                status: TurnStatus::TimedOut,
                reply: None,
                reason: None,
                turn_id: request.turn_id.clone(),
                runtime_session_id: "session".into(),
                request_message_ids: vec![],
                addressed_message_ids: vec![],
                duration_ms: 0,
                exit_code: None,
                os_error_code: None,
                cleanup: CleanupStatus::VerifiedStopped,
                usage: None,
            })
        }
        fn resume_runtime(&self, _: &str, _: &RuntimeOpenRequest) -> Result<String, WeftonError> {
            panic!("unexpected resume")
        }
        fn drain(&self, _: &CloseRequest) -> CloseResult {
            panic!("unexpected drain")
        }
    }
    fn operation() -> OperationClock {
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
            operation_id: "operation".into(),
            boot_identity: "boot".into(),
            owner_epoch: 1,
            started_utc: SystemTime::UNIX_EPOCH,
            remaining_ms: 100,
            elapsed_awake_ms: 0,
            elapsed_suspend_ms: 0,
            absolute_not_after_utc: None,
            phase: "turn".into(),
            cancel_revision: 1,
            clock_evidence: ClockEvidence::Verified,
        }
    }
    fn input() -> TurnRequest {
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
                expires_at: Instant::now(),
                cleanup_budget: Duration::from_millis(1000),
            },
            cancellation_ref: "ref".into(),
        }
    }
    fn run(
        mode: Mode,
        max: Option<u64>,
        stall: Option<u64>,
        remaining: u64,
        heartbeat: u64,
    ) -> (Result<TurnResult, WeftonError>, Vec<CancellationRequest>) {
        run_with_supervisor(mode, max, stall, remaining, heartbeat, 10000, 10000)
    }
    fn run_with_supervisor(
        mode: Mode,
        max: Option<u64>,
        stall: Option<u64>,
        remaining: u64,
        heartbeat: u64,
        idle_ms: u64,
        total_ms: u64,
    ) -> (Result<TurnResult, WeftonError>, Vec<CancellationRequest>) {
        run_with_first_event(
            mode,
            max,
            stall,
            remaining,
            heartbeat,
            (idle_ms, total_ms, None),
        )
    }
    fn run_with_first_event(
        mode: Mode,
        max: Option<u64>,
        stall: Option<u64>,
        remaining: u64,
        heartbeat: u64,
        limits: (u64, u64, Option<u64>),
    ) -> (Result<TurnResult, WeftonError>, Vec<CancellationRequest>) {
        run_after_start(mode, max, stall, remaining, heartbeat, limits, None)
    }
    /// `started` is what the start of the runtime took of the operation, for
    /// a supervisor that counts silence from the hand-over.
    fn run_after_start(
        mode: Mode,
        max: Option<u64>,
        stall: Option<u64>,
        remaining: u64,
        heartbeat: u64,
        (idle_ms, total_ms, first_event_ms): (u64, u64, Option<u64>),
        started: Option<u64>,
    ) -> (Result<TurnResult, WeftonError>, Vec<CancellationRequest>) {
        let tick = Arc::new(AtomicU64::new(started.unwrap_or(0)));
        let active = Arc::new(AtomicBool::new(false));
        let interrupted = Arc::new(Mutex::new(Vec::new()));

        let cleanup_started = matches!(
            mode,
            Mode::Wait | Mode::Stall | Mode::ClockError | Mode::Activity
        )
        .then(|| Arc::new((Mutex::new(false), Condvar::new())));
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let runtime = Runtime {
            mode,
            tick: tick.clone(),
            active: active.clone(),
            gate: gate.clone(),
            interrupted: interrupted.clone(),
            cleanup_started: cleanup_started.clone(),
        };
        let clock = Clock {
            tick,
            suspend_after_activity: if matches!(mode, Mode::SuspendAfterOutput) {
                900_000
            } else {
                0
            },
            active: active.clone(),
            fail_after_send: matches!(mode, Mode::ClockError),
            step: match mode {
                Mode::Wait if heartbeat > 0 => 50,
                Mode::Stall | Mode::Wait | Mode::Activity | Mode::ActivityComplete => 1,
                _ => 0,
            },
            interrupt_gate: cleanup_started.as_ref().map(|_| gate),
            cleanup_started,
        };
        let mut op = operation();
        op.remaining_ms = remaining;
        let settings = TurnDispatchSettings {
            operation_clock: op,
            cancellation_revision: 42,
            agent_id: "agent".into(),
            turn_limits: SessionTurnLimits {
                max_turn_ms: max,
                stall_ms: stall,
            },
            heartbeat_s: heartbeat,
        };
        let supervisor = match started {
            Some(_) => turn_supervisor_from_hand_over,
            None => turn_supervisor,
        };
        let mut state = supervisor(
            &TurnSupervisorConfig {
                idle_ms,
                tool_cap_ms: 10000,
                total_ms,
                first_event_ms,
            },
            0,
        );
        let output = dispatch_turn(
            &input(),
            Arc::new(runtime),
            &clock,
            &settings,
            &mut state,
            &mut |event| {
                assert!(
                    !matches!(mode, Mode::Late)
                        || !matches!(event.event, TurnEventKind::Completed { .. }),
                    "late terminal event escaped"
                );
                active.store(true, Ordering::SeqCst);
            },
        );
        if started.is_some()
            && let Ok(result) = &output
            && result.reason.as_deref() == Some("timeout_idle")
        {
            let silence = state.silence_at_timeout.expect("measured silence");
            assert_eq!(silence.awake_ms, idle_ms);
            assert!(silence.since_prompt);
        }
        let calls = interrupted.lock().unwrap().clone();
        (output, calls)
    }
    #[test]
    fn success_and_adapter_cancel_are_forwarded() {
        let (success, _) = run(Mode::Complete, None, None, 100, 0);
        assert_eq!(success.unwrap().reply.as_deref(), Some("answer"));
        let (cancel, calls) = run(Mode::Cancel, None, None, 100, 0);
        let cancel = cancel.unwrap();
        assert_eq!(cancel.status, TurnStatus::Cancelled);
        assert_eq!(cancel.reason.as_deref(), Some("adapter_cancelled"));
        assert!(calls.is_empty());
    }
    #[test]
    fn adapter_error_is_unchanged() {
        let (error, calls) = run(Mode::Error, None, None, 100, 0);
        let error = error.unwrap_err();
        assert_eq!(error.code, ErrorCode::IoError);
        assert_eq!(error.message, "transport failure");
        assert!(
            matches!(error.details.get("reason"), Some(JsonValue::String(value)) if value == "fake"),
            "reason field"
        );
        assert!(!error.details.contains_key("send_state"));
        assert!(!error.details.contains_key("attempt"));
        assert!(calls.is_empty());
    }
    #[test]
    fn clock_error_after_send_preserves_details_without_not_sent() {
        let (result, calls) = run(Mode::ClockError, None, None, 100, 0);
        let error = result.unwrap_err();
        assert_eq!(error.code, ErrorCode::IoError);
        assert_eq!(error.message, "clock failure");
        assert!(
            matches!(error.details.get("reason"), Some(JsonValue::String(value)) if value == "fake_clock"),
            "reason field"
        );
        assert!(!error.details.contains_key("send_state"));
        assert!(!error.details.contains_key("attempt"));
        assert!(
            matches!(calls.as_slice(), [call] if call.turn_id == "turn" && call.revision == 42 && call.reason.reason == "supervision_error")
        );
    }
    #[test]
    fn thought_stall_interrupts_with_supplied_revision() {
        let (result, calls) = run(Mode::Stall, None, Some(5), 100, 0);
        let result = result.unwrap();
        assert_eq!(result.reason.as_deref(), Some("timeout_stall"));
        assert!(
            matches!(calls.as_slice(), [call] if call.turn_id == "turn" && call.revision == 42 && call.reason.reason == "timeout_stall" && call.deadline.cleanup_budget == Duration::from_millis(1000))
        );
    }
    #[test]
    fn maximum_and_operation_deadline_interrupt() {
        for (max, remaining, reason) in
            [(Some(5), 100, "max_turn_time"), (None, 5, "timeout_total")]
        {
            let (result, calls) = run(Mode::Wait, max, None, remaining, 0);
            assert_eq!(result.unwrap().reason.as_deref(), Some(reason));
            assert!(
                matches!(calls.as_slice(), [call] if call.turn_id == "turn" && call.revision == 42 && call.reason.reason == reason && call.deadline.cleanup_budget == Duration::from_millis(1000))
            );
        }
    }
    #[test]
    fn late_success_loses_to_deadline() {
        let (result, _) = run(Mode::Late, Some(10), None, 100, 0);
        assert_eq!(result.unwrap().reason.as_deref(), Some("max_turn_time"));
    }
    #[test]
    fn activity_progress_resets_idle_and_silence_times_out() {
        let (result, calls) =
            run_with_supervisor(Mode::Activity, None, None, 100000, 0, 10, 100000);
        let result = result.unwrap();
        assert_eq!(result.reason.as_deref(), Some("timeout_idle"));
        assert!(
            result.duration_ms > 10,
            "periodic activity progress must push the idle deadline out, got {}",
            result.duration_ms
        );
        assert!(
            matches!(calls.as_slice(), [call] if call.turn_id == "turn" && call.revision == 42 && call.reason.reason == "timeout_idle"),
            "{calls:?}"
        );
    }
    #[test]
    fn silence_times_out_idle() {
        let (result, calls) = run_with_supervisor(Mode::Wait, None, None, 100000, 0, 10, 100000);
        let result = result.unwrap();
        assert_eq!(result.reason.as_deref(), Some("timeout_idle"));
        assert_eq!(result.duration_ms, 10);
        assert!(
            matches!(calls.as_slice(), [call] if call.turn_id == "turn" && call.revision == 42 && call.reason.reason == "timeout_idle"),
            "{calls:?}"
        );
    }
    #[test]
    fn activity_only_past_first_event_completes_without_timeout() {
        // (b): an activity-only stream (no agentMessage text) with sub-idle
        // gaps whose total length exceeds first_event_ms must not time out.
        // D32 only ran the supervisor with first_event_ms: None, so this
        // first-event path was uncovered.
        let (result, calls) = run_with_first_event(
            Mode::ActivityComplete,
            None,
            None,
            100000,
            0,
            (10000, 100000, Some(20)),
        );
        let result = result.unwrap();
        assert_eq!(result.reason.as_deref(), None);
        // The dispatch loop reads the (fake) clock once per consumed event, so
        // the 60 activity events span 60+ ticks: well past first_event_ms (20).
        assert!(calls.is_empty(), "{calls:?}");
    }
    #[test]
    fn silence_with_first_event_budget_still_times_out_idle() {
        // (c): a fully silent turn still hits the idle limit even when a
        // first-event budget is configured.
        let (result, calls) =
            run_with_first_event(Mode::Wait, None, None, 100000, 0, (10, 100000, Some(50)));
        let result = result.unwrap();
        assert_eq!(result.reason.as_deref(), Some("timeout_idle"));
        assert_eq!(result.duration_ms, 10);
        assert!(
            matches!(calls.as_slice(), [call] if call.turn_id == "turn" && call.revision == 42 && call.reason.reason == "timeout_idle"),
            "{calls:?}"
        );
    }
    #[test]
    fn a_slow_start_is_not_silence_of_the_runtime() {
        let limits = (10, 1000, Some(10));
        let run =
            |mode, started| run_after_start(mode, None, None, 100000, 0, limits, Some(started));
        let (result, calls) = run(Mode::Complete, 500);
        assert_eq!(result.unwrap().reply.as_deref(), Some("answer"));
        assert!(calls.is_empty(), "{calls:?}");
        // Silence after the hand-over is still ended.
        let (result, calls) = run(Mode::Wait, 500);
        let result = result.unwrap();
        assert_eq!(result.reason.as_deref(), Some("timeout_idle"));
        assert!((510..=511).contains(&result.duration_ms));
        assert_eq!(calls.len(), 1, "{calls:?}");
        // A start that used up the total is named so, and nothing is sent.
        let (result, calls) = run(Mode::Complete, 1000);
        let result = result.unwrap();
        assert_eq!(result.reason.as_deref(), Some("timeout_total"));
        assert_eq!(result.reply, None);
        assert!(calls.is_empty(), "{calls:?}");
    }
    #[test]
    fn idlefalse_slow_muse_start_does_not_consume_first_event_budget() {
        for mode in [Mode::PromptAfterStartup, Mode::SuspendAfterOutput] {
            let (result, calls) = run_after_start(
                mode,
                None,
                None,
                1_000_000,
                0,
                (600_000, 1_000_000, Some(120_000)),
                Some(0),
            );
            assert_eq!(result.unwrap().reply.as_deref(), Some("answer"));
            assert!(calls.is_empty(), "{calls:?}");
        }
    }

    #[test]
    fn heartbeat_does_not_keep_turn_alive() {
        let (result, calls) = run(Mode::Wait, Some(1010), None, 5000, 1);
        assert_eq!(result.unwrap().reason.as_deref(), Some("max_turn_time"));
        assert!(
            matches!(calls.as_slice(), [call] if call.turn_id == "turn" && call.revision == 42 && call.reason.reason == "max_turn_time" && call.deadline.cleanup_budget == Duration::from_millis(1000))
        );
    }
    #[test]
    fn huge_heartbeat_interval_is_rejected_before_dispatch() {
        let (result, calls) = run(Mode::Wait, Some(5), None, 100, u64::MAX);
        let error = result.unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(error.message, "invalid heartbeat interval");
        assert!(
            matches!(error.details.get("reason"), Some(JsonValue::String(value)) if value == "heartbeat_invalid"),
            "reason field"
        );
        assert!(
            matches!(error.details.get("send_state"), Some(JsonValue::String(value)) if value == "not_sent"),
            "send_state field"
        );
        assert!(
            matches!(error.details.get("attempt"), Some(JsonValue::String(value)) if value == "turn"),
            "attempt field"
        );
        assert_eq!(calls, Vec::new());
    }
    #[test]
    fn cancel_and_deadline_preserve_outcomes() {
        let (cancel, calls) = run(Mode::Cancel, None, None, 100, 0);
        let cancel = cancel.unwrap();
        assert_eq!(cancel.status, TurnStatus::Cancelled);
        assert_eq!(cancel.reason.as_deref(), Some("adapter_cancelled"));
        assert!(calls.is_empty());
        let (timeout, calls) = run(Mode::Wait, Some(5), None, 100, 0);
        let timeout = timeout.unwrap();
        assert_eq!(timeout.status, TurnStatus::TimedOut);
        assert_eq!(timeout.reason.as_deref(), Some("max_turn_time"));
        assert_eq!(timeout.duration_ms, 5);
        assert!(
            matches!(calls.as_slice(), [call] if call.reason.reason == "max_turn_time" && call.revision == 42)
        );
    }
}
