#[path = "../../../feature-ports/tests/it/support/admission_token.rs"]
mod admission_token;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use wefton_contracts::{
    platform_policy_records as ppr, platform_records as pf, turn_contract as tc,
    usage_check_records as uc, usage_outcome_records as uo, usage_records as ur,
};
use wefton_execution_ports::clock::ClockPort;
use wefton_feature_ports::compose::{
    BoundService, ServiceSlot, bind_service, open_service_graph, service_graph, service_handles,
};
use wefton_feature_ports::usage::{self as us, UsageService};
use wefton_foundation::core_error::WeftonError;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_sessions::turn_admission::{
    TurnAdmission, TurnAdmissionKey, TurnAdmissionOutcome, UsageTurnAdmission,
};

#[allow(dead_code, unused_imports)]
#[path = "../../../feature-ports/tests/it/u_n01_graph_owner_support/mod.rs"]
mod support;

type ResultOf<T> = Result<T, WeftonError>;
type Call = (us::TurnReservationRequest, String, Option<String>, bool);
struct Script {
    result: Mutex<ResultOf<us::PreTurnAdmission>>,
    calls: Mutex<Vec<Call>>,
    refunds: Mutex<Vec<(us::TurnReservationRequest, String)>>,
    refund_result: Mutex<ResultOf<bool>>,
}
impl UsageService for Script {
    fn notice_body(&self, _: &uo::UsageNoticeCandidate) -> ResultOf<us::NoticeBody> {
        unreachable!()
    }
    fn check(&self, _: &uc::CheckRequest, _: SystemTime) -> ResultOf<uc::UsageCheckResult> {
        unreachable!()
    }
    fn collect_for_verification(
        &self,
        _: &[String],
        _: &ur::UsageLaunchContext,
    ) -> ResultOf<us::VerificationUsageResult> {
        unreachable!()
    }
    fn quota_before_turn(
        &self,
        _: &str,
        _: &str,
        _pool: &wefton_contracts::model_ids::SeatPool,
        _: bool,
        _: SystemTime,
    ) -> ResultOf<Option<us::QuotaHold>> {
        unreachable!()
    }
    fn budget_status(&self, _: &str, _: &str) -> ResultOf<JsonValue> {
        unreachable!()
    }
    fn usage_status(&self, _: &str, _: &str) -> ResultOf<JsonValue> {
        unreachable!()
    }
    fn admit_turn(
        &self,
        req: &us::TurnReservationRequest,
        actor: &str,
        _pool: &wefton_contracts::model_ids::SeatPool,
        ignore: bool,
        _token: &us::AdmissionToken,
        _lock: &wefton_state_ports::store::project_lock::ProjectLock,
    ) -> ResultOf<us::PreTurnAdmission> {
        self.calls.lock().unwrap().push((
            req.clone(),
            actor.into(),
            _pool.model().map(str::to_owned),
            ignore,
        ));
        self.result.lock().unwrap().clone()
    }
    fn refund_start_failure(&self, req: &us::TurnReservationRequest, id: &str) -> ResultOf<bool> {
        self.refunds.lock().unwrap().push((req.clone(), id.into()));
        self.refund_result.lock().unwrap().clone()
    }
}
struct FixedClock;
impl ClockPort for FixedClock {
    fn now(&self) -> SystemTime {
        t0()
    }
    fn sleep(&self, _: u64) {
        panic!("unexpected sleep")
    }
    fn reconcile_clock(&self, _: &ppr::OperationClock) -> ResultOf<ppr::ClockReconcileResult> {
        unreachable!()
    }
}
fn t0() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_794_614_400)
}
fn reservation(ok: bool, id: Option<&str>) -> us::TurnReservation {
    us::TurnReservation {
        ok,
        reservation_id: id.map(str::to_owned),
        used: 2,
        max: Some(2),
        window_start: None,
        window_ends: None,
        scope: Some(us::BudgetScope::Agent),
    }
}
fn request() -> tc::TurnRequest {
    tc::TurnRequest {
        effort: None,
        project_id: "project".into(),
        agent_id: "agent".into(),
        message_id: "message-from-request".into(),
        turn_id: "turn".into(),
        runtime_session_id: "session".into(),
        context_policy: wefton_contracts::proto_vocab::ContextPolicy::Continue,
        text: "text".into(),
        prompt_member_ids: vec![],
        timeouts: tc::TurnTimeouts {
            idle_ms: 1,
            tool_ms: 2,
            total_ms: 3,
            first_event_ms: 4,
        },
        deadline: tc::TurnDeadline {
            expires_at: Instant::now(),
            cleanup_budget: Duration::ZERO,
        },
        cancellation_ref: "cancel".into(),
    }
}
fn test_pool() -> wefton_contracts::model_ids::SeatPool {
    let key = key();
    wefton_contracts::model_ids::SeatPool::new(
        &key.runtime_plugin_id,
        None,
        key.model.as_deref(),
        None,
    )
}

fn key() -> TurnAdmissionKey {
    TurnAdmissionKey {
        project_id: "project".into(),
        runtime_plugin_id: "runtime".into(),
        agent_id: "agent".into(),
        actor: "actor".into(),
        model: Some("model".into()),
        attempt: 7,
        ignore_quota: true,
    }
}
fn expected() -> us::TurnReservationRequest {
    us::TurnReservationRequest {
        project_id: "project".into(),
        runtime_plugin_id: "runtime".into(),
        agent_id: "agent".into(),
        message_id: "message-from-request".into(),
        attempt: 7,
        now: t0(),
    }
}
fn error() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "Turn admission is unavailable".into(),
        details: [("reason".into(), JsonValue::String("sentinel".into()))]
            .into_iter()
            .collect(),
    }
}
#[test]
#[rustfmt::skip]
fn mapping_and_refund_through_graph() {
    let script = Arc::new(Script {
        result: Mutex::new(Ok(us::PreTurnAdmission::Budget(reservation(
            true,
            Some("R0"),
        )))),
        calls: Mutex::new(vec![]),
        refunds: Mutex::new(vec![]),
        refund_result: Mutex::new(Ok(true)),
    });
    let mut graph = service_graph(4).unwrap();
    let handles = service_handles(&graph);
    let other = support::owner();
    for (slot, service) in support::bindings(&other) {
        if slot != ServiceSlot::Usage {
            bind_service(&handles, service).unwrap();
        }
    }
    bind_service(&handles, BoundService::Usage(script.clone())).unwrap();
    open_service_graph(
        &mut graph,
        &pf::PlatformDeadline {
            operation_id: "test".into(),
            phase: "test".into(),
            remaining_ms: 10,
            absolute_not_after_utc: None,
            clock_evidence: pf::ClockEvidence::Unconfirmed,
        },
    )
    .unwrap();
    let services = Arc::new(handles);
    let admission = UsageTurnAdmission::new(services.clone(), Arc::new(FixedClock));
    let admitted = match admission
        .admit(&request(), &key(), &test_pool(), &admission_token::token("project", "actor"), &admission_token::lock("project"))
        .unwrap()
    {
        TurnAdmissionOutcome::Admitted(a) => a,
        _ => panic!("expected admission"),
    };
    assert_eq!(admitted.reservation(), &expected());
    assert_eq!(admitted.reservation_id(), "R0");
    assert_eq!(
        *script.calls.lock().unwrap(),
        vec![(expected(), "actor".into(), Some("model".into()), true)]
    );
    for result in [Ok(true), Ok(false), Err(error())] {
        *script.refund_result.lock().unwrap() = result.clone();
        script.refunds.lock().unwrap().clear();
        assert_eq!(admission.refund_start_failure(&admitted), result);
        assert_eq!(
            *script.refunds.lock().unwrap(),
            vec![(expected(), "R0".into())]
        );
    }
    let refused = reservation(false, None);
    *script.result.lock().unwrap() = Ok(us::PreTurnAdmission::Budget(refused.clone()));
    assert_eq!(
        admission.admit(&request(), &key(), &test_pool(), &admission_token::token("project", "actor"), &admission_token::lock("project")),
        Ok(TurnAdmissionOutcome::BudgetRefused(refused))
    );
    let hold = us::QuotaHold {
        limits: Vec::new(),
        runtime: "runtime".into(),
        pool: "pool".into(),
        quota_group: wefton_contracts::usage_records::QuotaGroup { pool: "pool".into(), model_scope: None },
        window: "window".into(),
        exhausted: true,
        resets_at: Some(t0()),
        hint: "hint".into(),
        source: us::QuotaHoldSource::Refusal,
    };
    *script.result.lock().unwrap() = Ok(us::PreTurnAdmission::QuotaHeld(hold.clone()));
    assert_eq!(
        admission.admit(&request(), &key(), &test_pool(), &admission_token::token("project", "actor"), &admission_token::lock("project")),
        Ok(TurnAdmissionOutcome::QuotaHeld(hold))
    );
    let data = wefton_testkit::TempDir::new("wefton-outside-quota");
    let gate = wefton_sessions::outside_turn::OutsideGate {
        services,
        state: Arc::new(wefton_testkit::state::FakeStatePorts::new()),
        clock: Arc::new(FixedClock),
        data_dir: data.to_path_buf(),
        scope: pf::PlatformScope {
            os: "linux".into(),
            user_identity: "fixture".into(),
            data_dir_identity: "fixture".into(),
            project_id: Some("project".into()),
        },
        project: Some("project".into()),
        actor: "human:test".into(),
    };
    let held = gate.admit("openai.codex").unwrap_err();
    assert_eq!(held.details.get("quota_source"), Some(&JsonValue::String("refusal".into())));
    assert_eq!(held.details.get("window"), Some(&JsonValue::String("window".into())));
    assert_eq!(held.details.get("reset_at_ms"), Some(&JsonValue::Number(
        wefton_foundation::core_error::JsonNumber::Unsigned(1_794_614_400_000)
    )));
    for id in [None, Some("")] {
        *script.result.lock().unwrap() = Ok(us::PreTurnAdmission::Budget(reservation(true, id)));
        assert_eq!(
            admission
                .admit(&request(), &key(), &test_pool(), &admission_token::token("project", "actor"), &admission_token::lock("project"))
                .unwrap_err()
                .code,
            ErrorCode::IntegrityFailure
        );
    }
    *script.result.lock().unwrap() = Err(error());
    assert_eq!(
        admission.admit(&request(), &key(), &test_pool(), &admission_token::token("project", "actor"), &admission_token::lock("project")),
        Err(error())
    );
}
