use super::*;

type AdmitCall = (us::TurnReservationRequest, String, Option<String>, bool);

struct TurnScript {
    admits: Mutex<Vec<AdmitCall>>,
    refunds: Mutex<Vec<(us::TurnReservationRequest, String)>>,
    calls: Mutex<Vec<String>>,
}

fn turn_request() -> us::TurnReservationRequest {
    us::TurnReservationRequest {
        project_id: "p1".into(),
        runtime_plugin_id: "runtime.r".into(),
        agent_id: "a1".into(),
        message_id: "m1".into(),
        attempt: 1,
        now: std::time::UNIX_EPOCH + std::time::Duration::from_secs(123),
    }
}
fn turn_result() -> us::PreTurnAdmission {
    us::PreTurnAdmission::Budget(us::TurnReservation {
        ok: true,
        reservation_id: Some("R0".into()),
        used: 1,
        max: Some(2),
        window_start: Some(std::time::UNIX_EPOCH),
        window_ends: None,
        scope: None,
    })
}
fn turn_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "Turn admission is unavailable".into(),
        details: BTreeMap::from([(
            "reason".into(),
            JsonValue::String("turn_admission_unavailable".into()),
        )]),
    }
}
fn unbound_usage_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::NotFound,
        message: "service slot Usage is not bound".into(),
        details: BTreeMap::new(),
    }
}
impl TurnScript {
    fn note(&self, call: String) {
        self.calls.lock().unwrap().push(call);
    }
}
mock_impl! { TurnScript, us::UsageService, "UsageService", self;
    fn notice_body(_c: &uo::UsageNoticeCandidate) -> R<us::NoticeBody>;
    fn check(_r: &uc::CheckRequest, _n: std::time::SystemTime) -> R<uc::UsageCheckResult>;
    fn collect_for_verification(_r: &[String], _c: &ur::UsageLaunchContext) -> R<us::VerificationUsageResult>;
    fn quota_before_turn(_p: &str, _a: &str, _pool: &wefton_contracts::model_ids::SeatPool, _i: bool, _now: std::time::SystemTime) -> R<Option<us::QuotaHold>>;
    fn budget_status(_p: &str, _a: &str) -> R<JsonValue>;
    fn usage_status(_p: &str, _a: &str) -> R<JsonValue>;
    fn admit_turn(r: &us::TurnReservationRequest, a: &str, _pool: &wefton_contracts::model_ids::SeatPool, i: bool, _token: &us::AdmissionToken, _lock: &wefton_state_ports::store::project_lock::ProjectLock) -> R<us::PreTurnAdmission> => {
        self.admits.lock().unwrap().push((r.clone(), a.into(), _pool.model().map(str::to_owned), i));
        if i { Ok(turn_result()) } else { Err(turn_error()) }
    };
    fn refund_start_failure(r: &us::TurnReservationRequest, id: &str) -> R<bool> => {
        self.refunds.lock().unwrap().push((r.clone(), id.into()));
        if id == "R0" { Ok(true) } else { Err(turn_error()) }
    };
}

#[test]
#[rustfmt::skip]
fn pre_turn_admit_forwarding() {
    let mut graph_for_usage = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let graph_for_unbound_usage =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let script = Arc::new(TurnScript {
        admits: Mutex::new(vec![]),
        refunds: Mutex::new(vec![]),
        calls: Mutex::new(vec![]),
    });
    let h = service_handles(&graph_for_usage);
    assert_eq!(
        bind_service(&h, BoundService::Usage(script.clone())),
        Ok(())
    );
    finish_open(&mut graph_for_usage, &h);
    let r = turn_request();
    let token = super::admission_token::token("p1", "human:a");
    assert_eq!(
        h.admit_turn(&r, "human:a", &wefton_contracts::model_ids::SeatPool::new(&r.runtime_plugin_id, None, Some("model-a"), None), true, &token, &super::admission_token::lock("p1")),
        Ok(turn_result())
    );
    assert_eq!(
        h.admit_turn(&r, "human:a", &wefton_contracts::model_ids::SeatPool::new(&r.runtime_plugin_id, None, Some("model-a"), None), false, &token, &super::admission_token::lock("p1")),
        Err(turn_error())
    );
    assert!(
        script.admits.lock().unwrap().as_slice()
            == [
                (r.clone(), "human:a".into(), Some("model-a".into()), true),
                (r.clone(), "human:a".into(), Some("model-a".into()), false)
            ],
        "admit arguments forwarded unchanged"
    );
    assert_eq!(
        service_handles(&graph_for_unbound_usage).admit_turn(&r, "human:a", &wefton_contracts::model_ids::SeatPool::new(&r.runtime_plugin_id, None, Some("model-a"), None), true, &token, &super::admission_token::lock("p1")),
        Err(unbound_usage_error())
    );
    assert_eq!(
        err_of(h.budget_status("p1", "human:a")).message,
        "mock UsageService::budget_status"
    );
    assert_eq!(
        *script.calls.lock().unwrap(),
        vec!["UsageService::budget_status"]
    );
}

#[test]
fn pre_turn_refund_forwarding() {
    let mut graph_for_usage = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let graph_for_unbound_usage =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let script = Arc::new(TurnScript {
        admits: Mutex::new(vec![]),
        refunds: Mutex::new(vec![]),
        calls: Mutex::new(vec![]),
    });
    let h = service_handles(&graph_for_usage);
    assert_eq!(
        bind_service(&h, BoundService::Usage(script.clone())),
        Ok(())
    );
    finish_open(&mut graph_for_usage, &h);
    let r = turn_request();
    assert_eq!(h.refund_start_failure(&r, "R0"), Ok(true));
    assert_eq!(h.refund_start_failure(&r, "R1"), Err(turn_error()));
    assert!(
        script.refunds.lock().unwrap().as_slice()
            == [(r.clone(), "R0".into()), (r.clone(), "R1".into())],
        "refund arguments forwarded unchanged"
    );
    assert_eq!(
        service_handles(&graph_for_unbound_usage).refund_start_failure(&r, "R0"),
        Err(unbound_usage_error())
    );
}
