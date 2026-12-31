use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use wefton_contracts::{
    platform_records::{ClockEvidence, PlatformDeadline},
    usage_records::TokenSnapshot,
};
use wefton_feature_ports::{
    compose::{self, BoundService, ServiceSlot},
    usage_reading::TokenSource,
};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

struct Owner(Arc<AtomicUsize>);
impl TokenSource for Owner {
    fn snapshot(&self, project: &str) -> Result<TokenSnapshot, WeftonError> {
        assert_eq!(project, "project");
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(WeftonError {
            code: ErrorCode::IoError,
            message: "test owner failure".into(),
            details: Default::default(),
        })
    }
}
fn deadline() -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "op".into(),
        phase: "open".into(),
        remaining_ms: 1,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Unconfirmed,
    }
}
#[test]
fn g_proxy_no_retain() {
    let mut graph = compose::service_graph(1).unwrap();
    let handles = compose::service_handles(&graph);
    let calls = Arc::new(AtomicUsize::new(0));
    let owner = Arc::new(Owner(calls.clone()));
    let weak = Arc::downgrade(&owner);
    compose::bind_service(&handles, BoundService::Tokens(owner.clone())).unwrap();
    drop(owner);
    let BoundService::Tokens(proxy) =
        compose::bound_service(&handles, ServiceSlot::Tokens).unwrap()
    else {
        panic!("wrong proxy")
    };
    assert_eq!(
        proxy.snapshot("project").unwrap_err().code,
        ErrorCode::Forbidden
    );
    slot_inventory::fill(&handles, Some(ServiceSlot::Tokens));
    compose::register_service_open_recovery(
        &handles,
        &(Arc::new(|_: &PlatformDeadline| Ok(())) as compose::ServiceOpenRecoveryAction),
    )
    .unwrap();
    compose::open_service_graph(&mut graph, &deadline()).unwrap();
    let error = proxy.snapshot("project").unwrap_err();
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(error.message, "test owner failure");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    compose::close_service_graph(&mut graph, &deadline()).unwrap();
    assert!(weak.upgrade().is_none());
    assert_eq!(
        proxy.snapshot("project").unwrap_err().code,
        ErrorCode::Forbidden
    );
    let error = compose::bind_service(
        &handles,
        BoundService::Tokens(Arc::new(Owner(calls.clone()))),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
}

#[test]
fn g_missing_tokens_and_not_ready() {
    let graph = compose::service_graph(1).unwrap();
    let h = compose::service_handles(&graph);
    let error = TokenSource::snapshot(&h, "project").unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.message, "service slot Tokens is not bound");
    assert!(error.details.is_empty());
    let graph = compose::service_graph(1).unwrap();
    let h = compose::service_handles(&graph);
    let calls = Arc::new(AtomicUsize::new(0));
    compose::bind_service(&h, BoundService::Tokens(Arc::new(Owner(calls.clone())))).unwrap();
    assert!(matches!(
        compose::bound_service(&h, ServiceSlot::Tokens),
        Ok(BoundService::Tokens(_))
    ));
    let error = TokenSource::snapshot(&h, "project").unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(error.message, "service graph recovery is incomplete");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}
#[test]
fn g_duplicate_tokens() {
    let mut graph = compose::service_graph(1).unwrap();
    let h = compose::service_handles(&graph);
    let a = Arc::new(AtomicUsize::new(0));
    let b = Arc::new(AtomicUsize::new(0));
    compose::bind_service(&h, BoundService::Tokens(Arc::new(Owner(a.clone())))).unwrap();
    let error =
        compose::bind_service(&h, BoundService::Tokens(Arc::new(Owner(b.clone())))).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.message, "service slot Tokens is already bound");
    assert!(error.details.is_empty());
    slot_inventory::fill(&h, Some(ServiceSlot::Tokens));
    compose::register_service_open_recovery(
        &h,
        &(Arc::new(|_: &PlatformDeadline| Ok(())) as compose::ServiceOpenRecoveryAction),
    )
    .unwrap();
    compose::open_service_graph(&mut graph, &deadline()).unwrap();
    assert_eq!(
        TokenSource::snapshot(&h, "project").unwrap_err().code,
        ErrorCode::IoError
    );
    assert_eq!(a.load(Ordering::SeqCst), 1);
    assert_eq!(b.load(Ordering::SeqCst), 0);
}
#[test]
fn g_open_owner_contract() {
    let mut graph = compose::service_graph(1).unwrap();
    let h = compose::service_handles(&graph);
    let calls = Arc::new(AtomicUsize::new(0));
    compose::bind_service(&h, BoundService::Tokens(Arc::new(Owner(calls.clone())))).unwrap();
    slot_inventory::fill(&h, Some(ServiceSlot::Tokens));
    let hook_calls = Arc::new(AtomicUsize::new(0));
    let seen = hook_calls.clone();
    let sibling = h.clone();
    let error = WeftonError {
        code: ErrorCode::IoError,
        message: "test owner failure".into(),
        details: Default::default(),
    };
    let expected = error.clone();
    compose::register_service_open_recovery(
        &h,
        &(Arc::new(move |_: &PlatformDeadline| {
            seen.fetch_add(1, Ordering::SeqCst);
            assert_eq!(
                TokenSource::snapshot(&sibling, "project")
                    .unwrap_err()
                    .message,
                "service graph recovery is incomplete"
            );
            Err(error.clone())
        }) as compose::ServiceOpenRecoveryAction),
    )
    .unwrap();
    assert_eq!(
        compose::open_service_graph(&mut graph, &deadline()).unwrap_err(),
        expected
    );
    assert_eq!(hook_calls.load(Ordering::SeqCst), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        TokenSource::snapshot(&h, "project").unwrap_err().message,
        "service graph recovery is incomplete"
    );
}
#[test]
fn g_inflight_reentrant_retention() {
    struct Paused {
        entered: std::sync::mpsc::Sender<()>,
        resume: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    }
    impl TokenSource for Paused {
        fn snapshot(&self, _: &str) -> Result<TokenSnapshot, WeftonError> {
            self.entered.send(()).unwrap();
            self.resume.lock().unwrap().recv().unwrap();
            Err(WeftonError {
                code: ErrorCode::IoError,
                message: "done".into(),
                details: Default::default(),
            })
        }
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let (resume, wait) = std::sync::mpsc::channel();
    let mut graph = compose::service_graph(1).unwrap();
    let h = compose::service_handles(&graph);
    let owner = Arc::new(Paused {
        entered: tx,
        resume: std::sync::Mutex::new(wait),
    });
    let weak = Arc::downgrade(&owner);
    compose::bind_service(&h, BoundService::Tokens(owner.clone())).unwrap();
    drop(owner);
    slot_inventory::fill(&h, Some(ServiceSlot::Tokens));
    compose::register_service_open_recovery(
        &h,
        &(Arc::new(|_: &PlatformDeadline| Ok(())) as compose::ServiceOpenRecoveryAction),
    )
    .unwrap();
    compose::open_service_graph(&mut graph, &deadline()).unwrap();
    let sibling = h.clone();
    let thread = std::thread::spawn(move || TokenSource::snapshot(&sibling, "project"));
    rx.recv().unwrap();
    let e = compose::close_service_graph(&mut graph, &deadline()).unwrap_err();
    assert_eq!(e.code, ErrorCode::Conflict);
    assert_eq!(e.message, "service graph has active calls");
    drop(graph);
    assert!(weak.upgrade().is_some());
    resume.send(()).unwrap();
    assert_eq!(thread.join().unwrap().unwrap_err().message, "done");
    assert!(weak.upgrade().is_none());
    assert_eq!(
        TokenSource::snapshot(&h, "project").unwrap_err().message,
        "service graph is closed"
    );
}

struct Recovery;
impl wefton_feature_ports::recovery::RecoveryService for Recovery {
    fn flush(
        &self,
        _: &wefton_contracts::platform_recovery_records::RecoveryFlushRequest,
    ) -> Result<wefton_contracts::platform_recovery_records::RecoveryFlushResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::IoError,
            message: "flush".into(),
            details: Default::default(),
        })
    }
    fn reconcile(
        &self,
        _: &wefton_contracts::platform_recovery_records::RecoveryReconcileRequest,
    ) -> Result<wefton_contracts::platform_recovery_records::RecoveryReconcileResult, WeftonError>
    {
        Err(WeftonError {
            code: ErrorCode::IoError,
            message: "reconcile".into(),
            details: Default::default(),
        })
    }
}
#[test]
fn g_direct_recovery() {
    let mut g = compose::service_graph(1).unwrap();
    let h = compose::service_handles(&g);
    let mut calls = 0;
    let error = compose::with_recovery_call(&h, &mut || {
        calls += 1;
        Ok(7)
    })
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(calls, 0);
    compose::bind_service(&h, BoundService::Recovery(Arc::new(Recovery))).unwrap();
    let error = compose::with_recovery_call(&h, &mut || {
        calls += 1;
        Ok(7)
    })
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(calls, 0);
    slot_inventory::fill(&h, Some(ServiceSlot::Recovery));
    let hook: compose::ServiceOpenRecoveryAction = Arc::new(|_| Ok(()));
    compose::register_service_open_recovery(&h, &hook).unwrap();
    compose::open_service_graph(&mut g, &deadline()).unwrap();
    assert_eq!(
        compose::with_recovery_call(&h, &mut || {
            calls += 1;
            Ok(7)
        })
        .unwrap(),
        7
    );
    assert_eq!(calls, 1);
    let expected = WeftonError {
        code: ErrorCode::IoError,
        message: "test owner failure".into(),
        details: Default::default(),
    };
    assert_eq!(
        compose::with_recovery_call::<()>(&h, &mut || Err(expected.clone())).unwrap_err(),
        expected
    );
    compose::close_service_graph(&mut g, &deadline()).unwrap();
    let error = compose::with_recovery_call(&h, &mut || {
        calls += 1;
        Ok(7)
    })
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(calls, 1);
}
#[test]
#[rustfmt::skip]
fn g_before_effect() {
    let mut graph = compose::service_graph(1).unwrap(); let h = compose::service_handles(&graph);
    slot_inventory::fill(&h, None);
    let hook: compose::ServiceOpenRecoveryAction = Arc::new(|_| Ok(())); compose::register_service_open_recovery(&h, &hook).unwrap(); compose::open_service_graph(&mut graph, &deadline()).unwrap();
    let cleaned = Arc::new(AtomicUsize::new(0)); let cleanup_count = cleaned.clone(); let cleanup = compose::ServiceCleanup { phase: compose::ServiceCleanupPhase::Stores, close: Arc::new(move |_| { cleanup_count.fetch_add(1, Ordering::SeqCst); Ok(()) }) }; let _registration = compose::register_service_cleanup(&h, &cleanup).unwrap();
    let (entered, wait_entered) = std::sync::mpsc::channel(); let (resume, wait_resume) = std::sync::mpsc::channel(); let leaf_handles = h.clone();
    let thread = std::thread::spawn(move || compose::service_effect(&leaf_handles, &mut || { entered.send(()).unwrap(); wait_resume.recv().unwrap(); Ok(7) }));
    wait_entered.recv().unwrap(); let error = compose::close_service_graph(&mut graph, &deadline()).unwrap_err(); assert_eq!(error.code, ErrorCode::Conflict); assert_eq!(error.message, "service graph has active calls"); assert_eq!(error.details, std::collections::BTreeMap::from([("reason".into(), wefton_foundation::core_error::JsonValue::String("service_graph_calls_in_flight".into()))])); assert_eq!(cleaned.load(Ordering::SeqCst), 0);
    resume.send(()).unwrap(); assert_eq!(thread.join().unwrap().unwrap(), 7); compose::close_service_graph(&mut graph, &deadline()).unwrap(); assert_eq!(cleaned.load(Ordering::SeqCst), 1);
    let mut calls = 0; let error = compose::service_effect(&h, &mut || { calls += 1; Ok(()) }).unwrap_err(); assert_eq!(error.code, ErrorCode::Forbidden); assert_eq!(calls, 0);
}

#[rustfmt::skip]
mod slot_inventory {
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wefton_contracts::{
    platform_policy_records as ppr, platform_records as pf, platform_recovery_records as prr,
    platform_tree_records as ptr, proto_envelope as pe, turn_contract as tc,
    usage_check_records as uc, usage_outcome_records as uo, usage_records as ur,
};
use wefton_feature_ports::compose::{
    BoundService, ServiceSlot, bind_service, bound_service, service_handles,
};
use wefton_feature_ports::{
    agents as ag, batch_check as bc, images as im, intake as it, isolation as iso,
    lifecycle as lc, maintenance as mt, messages as me, model_choice as mc, model_tuning as mtn,
    models as mo, plugins as pl, policy as po, projects as pr, recovery as rc,
    review as rv, sessions as se, setup as st, signin as si, skills as sk, updates as up,
    usage as us,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

type R<T> = Result<T, WeftonError>;

struct Mock {
    seen: Mutex<Vec<String>>,
}

fn mock_err(tr: &str, method: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: format!("mock {tr}::{method}"),
        details: BTreeMap::new(),
    }
}

fn new_mock() -> Arc<Mock> {
    Arc::new(Mock {
        seen: Mutex::new(Vec::new()),
    })
}

impl Mock {
    fn note(&self, line: String) {
        if let Ok(mut seen) = self.seen.lock() {
            seen.push(line);
        }
    }
}

macro_rules! mock_impl {
    ($ty:ty, $tr:path, $name:literal, $s:ident; $( fn $m:ident($($a:ident : $t:ty),*) -> $r:ty $(=> $body:block)?; )*) => {
        impl $tr for $ty {
            $( fn $m(&$s $(, $a: $t)*) -> $r { $s.note(format!("{}::{}", $name, stringify!($m))); mock_impl!(@body $name, $m $(, $body)?) } )*
        }
    };
    (@body $name:literal, $m:ident) => { Err(mock_err($name, stringify!($m))) };
    (@body $name:literal, $m:ident, $body:block) => { $body };
}


mock_impl! { Mock, ag::AgentService, "AgentService", self;
    fn roster(_p: &str) -> R<Vec<ag::AgentRosterEntry>>; fn current_leader(_p: &str) -> R<Option<String>>;
    fn admitted_work(_p: &str) -> R<Vec<ag::AdmittedWorkSummary>>; fn bindings(_p: &str) -> R<Vec<ur::UsageBinding>>;
    fn capabilities(_r: &str) -> R<Vec<ur::RuntimeCapabilityRecord>>;
    fn wait_agent_lock(_r: &ag::AgentLockRequest, _w: std::time::Duration) -> R<Box<dyn ag::AgentLockHandle>>;
    fn get_agent(_a: &str) -> R<JsonValue>; fn resolve_agent_id(_r: &str, _p: Option<&str>) -> R<String>;
    fn list_agent_rows(_p: &str, _s: Option<&str>, _ro: Option<&str>, _all: bool) -> R<Vec<JsonValue>>;
    fn spawn_agent(_r: &ag::SpawnRequest) -> R<JsonValue>; fn retire_agent(_r: &ag::RetireRequest) -> R<Vec<JsonValue>>;
    fn get_agent_refs(_a: &str) -> R<Vec<JsonValue>>; fn inspect_agent(_a: &str, _l: u32) -> R<JsonValue>;
    fn leader_status(_p: &str) -> R<JsonValue>;
    fn transfer_leadership(_p: &str, _a: &str, _t: &str, _e: u64) -> R<JsonValue>;
    fn insights_for(_p: &str, _a: &str, _s: Option<&str>, _g: &[String], _m: u64) -> R<JsonValue>;
    fn say_agent(_r: &me::SayRequest) -> R<JsonValue>; fn ask_agent(_r: &se::AskRequest) -> R<JsonValue>;
    fn begin_ask(_r: &se::AskRequest) -> R<JsonValue>;
    fn wait_run(_r: &str, _w: std::time::Duration) -> R<JsonValue>;
    fn agent_runs(_a: Option<&str>, _p: Option<&str>, _f: Option<&str>, _ac: Option<&str>, _fo: bool, _re: Option<&str>) -> R<Vec<JsonValue>>;
    fn request_status(_p: &str, _m: &str) -> R<JsonValue>; fn runner_status(_p: &str, _a: &str) -> R<JsonValue>;
    fn active_worktree_count(_p: &str) -> R<usize>;
}
mock_impl! { Mock, se::SessionService, "SessionService", self;
    fn session_command(_c: &se::SessionCommand) -> R<()>;
    fn start_turn(_r: &tc::TurnRequest, _e: &mut dyn FnMut(tc::TurnEvent)) -> R<tc::TurnResult>;
    fn cancel_turn(_r: &tc::CancellationRequest) -> R<tc::CloseResult>;
    fn close_session(_r: &tc::CloseRequest) -> R<tc::CloseResult>;
    fn assemble_prompt(_s: &str) -> R<se::PromptAssembly>;
    fn claim_work(_i: &ptr::WorkIdentity) -> R<ptr::WorkClaimResult>;
    fn latest_event(_p: &str) -> R<uo::UsageLifecycleEvent>;
    fn run_durations(p: &str, ids: &[String]) -> R<Vec<se::RunDuration>> => {
        self.note(format!("run_durations:{p}:{}", ids.join(",")));
        Ok(vec![se::RunDuration { run_id: ids[0].clone(), turn_ids: Vec::new(), started_at: None, ended_at: None, duration_ms: Some(1500), reason: None }])
    };
    fn ask_agent(_r: &se::AskRequest) -> R<se::AskHandle>; fn begin_ask(_r: &se::AskRequest) -> R<se::AskHandle>;
    fn run_status(_r: &str) -> R<se::RunRecord>; fn wait_run(_r: &str, _w: std::time::Duration) -> R<se::RunRecord>;
    fn agent_runs(_a: Option<&str>, _p: Option<&str>, _f: Option<&str>, _ac: Option<&str>, _fo: bool, _re: Option<&str>) -> R<Vec<se::RunListRow>>;
    fn request_status(_p: &str, _m: &str) -> R<JsonValue>;
    fn stop_session(_a: &str, _ac: &str, _p: Option<&str>, _g: Option<std::time::Duration>, _fu: bool) -> R<JsonValue>;
    fn runner_status(_p: &str, _a: &str) -> R<JsonValue>;
    fn reconcile_runs(_r: &prr::RecoveryReconcileRequest) -> R<Vec<prr::RecoveryItem>>;
}
mock_impl! { Mock, me::MessageRecovery, "MessageRecovery", self;
    fn flush_journal(_r: &prr::RecoveryFlushRequest) -> R<prr::RecoveryFlushResult>;
    fn settle_message(_t: &str) -> R<me::SettlementResult>;
    fn reconcile_work(_r: &prr::RecoveryReconcileRequest) -> R<Vec<prr::RecoveryItem>>;
}
mock_impl! { Mock, me::MessageService, "MessageService", self;
    fn tasks(_p: &str) -> R<Vec<me::TaskSummary>>; fn queued_tasks(_p: &str) -> R<Vec<me::TaskSummary>>;
    fn eligibility(_p: &str, _b: &[String], _e: &str) -> R<ur::EligibilitySnapshot>;
    fn accept_notice(_c: &uo::UsageNoticeCandidate) -> R<uo::UsageDeliveryReceipt>;
    fn receipt(_k: &uo::UsageNoticeKey) -> R<uo::UsageDeliveryReceipt>;
    fn escalate_wake(_i: &uo::WakeEscalationIntent) -> R<uo::UsageDeliveryReceipt>;     fn settle(_t: &str) -> R<me::SettlementResult>;
    fn send(_i: &pe::EnvelopeInput) -> R<pe::Envelope>;
    fn get_task(_t: &str) -> R<JsonValue>;
    fn create_task(_p: &str, _a: &str, _d: &str, _c: &[String], _dep: &[String], _asgn: Option<&str>) -> R<JsonValue>;
    fn delegate_task(_t: &str, _a: &str, _ag: &str) -> R<JsonValue>;
    fn report_task(_t: &str, _a: &str, _ar: &[JsonValue], _ch: &[JsonValue], _s: Option<&str>) -> R<JsonValue>;
    fn cancel_task(_t: &str, _a: &str) -> R<JsonValue>; fn list_tasks(_p: &str) -> R<Vec<JsonValue>>;
    fn inbox(_a: &str, _c: u64, _l: u32) -> R<JsonValue>;
    fn queue(_a: &str, _ac: &str, _c: u64, _l: u32) -> R<JsonValue>;
    fn advance_delivery(_m: &str, _a: &str, _t: wefton_contracts::proto_vocab::DeliveryState, _o: Option<&str>) -> R<JsonValue>;
    fn withdraw_message(_m: &str, _a: &str, _r: &str) -> R<JsonValue>;
    fn say_agent(_r: &me::SayRequest) -> R<JsonValue>; fn wait_for_events(_r: &me::WaitRequest) -> R<JsonValue>;
}
mock_impl! { Mock, rv::ReviewService, "ReviewService", self;
    fn cross_vendor(_t: &str, _r: &str) -> R<bool>;
    fn assign(_t: &str) -> R<rv::ReviewAssignment>; fn evidence(_r: &str) -> R<Vec<rv::EvidenceRef>>; fn packet(_r: &str) -> R<rv::ReviewPacket>;
    fn verdict(_r: &str) -> R<rv::Verdict>;
    fn assign_review(_t: &str, _a: &str, _rv: &str, _f: Option<&str>, _o: bool, _au: Option<&str>) -> R<JsonValue>;
    fn record_review(_t: &str, _a: &str, _rv: &str, _v: &str, _s: Option<&str>, _m: Option<&str>) -> R<JsonValue>;
    fn run_task_checks(_t: &str, _r: Option<u64>, _ld: &std::path::Path, _c: &[String], _w: &std::path::Path) -> R<JsonValue>;
}
mock_impl! { Mock, pr::ProjectService, "ProjectService", self;
    fn projects() -> R<Vec<pr::ProjectRecord>>; fn worktrees(_p: &str) -> R<Vec<pr::WorktreeRecord>>;
    fn select_environment(_p: &str) -> R<pr::EnvironmentSelection>;
    fn set_sandbox(_r: &pr::SandboxSetRequest, _m: Option<&mut pr::SandboxMutation>) -> R<pr::ProjectSandbox>;
    fn active_worktree_count(_p: &str) -> R<usize>;
    fn open_project(_n: &str, _r: Option<&str>, _po: Option<JsonValue>, _a: &str) -> R<pr::ProjectRecord>;
    fn get_project(_p: &str) -> R<pr::ProjectRecord>;
    fn effective_project_limits(_p: &str) -> R<JsonValue>;
    fn prepare_worker_git_copy(_r: &pr::WorkerGitCopyRequest) -> R<pr::WorkerGitCopy>;
    fn hand_back_worker_git(_r: &pr::WorkerGitHandbackRequest)
        -> R<wefton_contracts::platform_policy_records::GitMetadataAuthority>;
    fn release_worker_git_copy(_r: &pr::WorkerGitCopyReleaseRequest) -> R<pr::WorkerGitCopyRelease>;
    fn sync_worker_git(_r: &pr::WorkerGitSyncRequest) -> R<pr::WorkerGitSyncResult>;
}
mock_impl! { Mock, us::UsageService, "UsageService", self;
    fn notice_body(_c: &uo::UsageNoticeCandidate) -> R<us::NoticeBody>;
    fn check(_r: &uc::CheckRequest, _n: std::time::SystemTime) -> R<uc::UsageCheckResult>;
    fn collect_for_verification(_r: &[String], _c: &ur::UsageLaunchContext) -> R<us::VerificationUsageResult>;
    fn quota_before_turn(p: &str, a: &str, _pool: &wefton_contracts::model_ids::SeatPool, i: bool, _now: std::time::SystemTime) -> R<Option<us::QuotaHold>> => {
        let (r, m) = (_pool.runtime(), _pool.model());
        self.note(format!("quota:{p}:{a}:{r}:{m:?}:{i}"));
        Ok(Some(us::QuotaHold { limits: Vec::new(), runtime: r.to_string(), pool: "p".to_string(), quota_group: wefton_contracts::usage_records::QuotaGroup { pool: "p".into(), model_scope: None }, window: "w".to_string(), exhausted: true, resets_at: None, hint: "h".to_string(), source: us::QuotaHoldSource::Refusal }))
    };
    fn budget_status(_p: &str, _a: &str) -> R<JsonValue>; fn usage_status(_p: &str, _a: &str) -> R<JsonValue>;
    fn admit_turn(_r: &us::TurnReservationRequest, _a: &str, _pool: &wefton_contracts::model_ids::SeatPool, _i: bool, _token: &us::AdmissionToken, _lock: &wefton_state_ports::store::project_lock::ProjectLock) -> R<us::PreTurnAdmission> => { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "Turn admission is unavailable".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("turn_admission_unavailable".to_string()))]) }) };
    fn refund_start_failure(_r: &us::TurnReservationRequest, _id: &str) -> R<bool> => { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "Turn admission is unavailable".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("turn_admission_unavailable".to_string()))]) }) };

}
mock_impl! { Mock, sk::SkillService, "SkillService", self;
    fn approved_versions(_c: &sk::SkillCallContext) -> R<Vec<sk::ApprovedContentVersion>>; fn route(_r: &sk::RouteRequest) -> R<sk::RouteResult>;
    fn read(_r: &sk::ReadRequest) -> R<sk::SkillPage>; fn datasets(_c: &sk::SkillCallContext) -> R<Vec<sk::SkillDataset>>;
    fn package(_c: &sk::SkillCallContext, _s: &str) -> R<sk::SkillPackage>;
}
mock_impl! { Mock, mo::ModelService, "ModelService", self;
    fn catalog() -> R<Vec<mo::CatalogEntry>>; fn provider_identity(_p: &str) -> R<mo::CatalogEntry>; fn route(_m: &str) -> R<mo::RoutePolicy>;
    fn cost_policy() -> R<mo::CostPolicy>; fn sync(_r: &mo::SyncRequest) -> R<mo::ModelSyncSummary>;
    fn model_policy(_p: Option<&str>) -> R<JsonValue>;
}
mock_impl! { Mock, pl::PluginService, "PluginService", self;
    fn manifest_inventory() -> R<Vec<pl::ManifestEntry>>; fn approve(_p: &str) -> R<pl::ManifestEntry>; fn probe(_p: &str) -> R<pl::ProbeReport>;
}
mock_impl! { Mock, im::ImageService, "ImageService", self;
    fn verify_candidate(_c: &str) -> R<im::CandidateVerification>; fn project_environment(_p: &str) -> R<im::ProjectEnvironment>;
}
mock_impl! { Mock, iso::IsolationService, "IsolationService", self;
    fn authorize_launch(_r: &pf::BackendSpawnRequest) -> R<iso::AuthorizedLaunch>; fn prepare_mount(_p: &iso::MountPlan) -> R<iso::MountPlan>;
    fn credential_context(_p: &str) -> R<ur::UsageLaunchContext>; fn egress_plan(_p: &str) -> R<iso::EgressPlan>;
    fn launch_context(_p: &str) -> R<ur::UsageLaunchContext>;
}
mock_impl! { Mock, si::SigninService, "SigninService", self;
    fn plan_login(_r: &str) -> R<si::LoginPlan>; fn login_status(_r: &str) -> R<si::LoginStatus>;
    fn credential_reference(_r: &str) -> R<si::CredentialReference>;
    fn earlier_login_store(_r: &str) -> R<Option<si::LoginStoreRecord>>;
}
mock_impl! { Mock, lc::LifecycleService, "LifecycleService", self;
    fn register_tree(_t: &ptr::ProcessTreeIdentity) -> R<ptr::TreeRegistrationResult>;
    fn acquire_claim(_r: &lc::LifecycleClaimAcquireRequest) -> R<ptr::LifecycleClaimResult>;
    fn release_claim(_r: &lc::LifecycleClaimReleaseRequest) -> R<ptr::LifecycleClaimResult>;
    fn liveness(_r: &ptr::TreeLivenessRequest) -> R<ptr::TreeLivenessResult>; fn close(_r: &ptr::TreeCloseRequest) -> R<ptr::TreeCloseResult>;
    fn resolve_native_owner_refs(_s: &pf::PlatformScope, _r: &str, _i: &[String], _w: &[String], _t: &[String], _c: Option<&ptr::LifecycleClaim>, _d: &pf::PlatformDeadline) -> R<Option<(Vec<ptr::WorkIdentity>, Vec<ptr::ProcessTreeIdentity>)>>;
}
mock_impl! { Mock, rc::RecoveryService, "RecoveryService", self;
    fn flush(_r: &prr::RecoveryFlushRequest) -> R<prr::RecoveryFlushResult>;
    fn reconcile(_r: &prr::RecoveryReconcileRequest) -> R<prr::RecoveryReconcileResult>;
}
mock_impl! { Mock, st::SetupService, "SetupService", self;
    fn confirmed_setup() -> R<st::SetupChoice>; fn startup_choices() -> R<Vec<st::SetupChoice>>;
    fn installation_records() -> R<Vec<st::InstallationRecord>>; fn registration_inventory() -> R<Vec<prr::RegistrationInventoryRecord>>;
    fn plan(_r: &st::RegistrationPlanRequest) -> R<prr::RegistrationResult>;
    fn apply(_r: &st::RegistrationApplyRequest, _c: &ptr::LifecycleClaim) -> R<prr::RegistrationResult>;
    fn disable(_r: &st::RegistrationDisableRequest, _c: &ptr::LifecycleClaim) -> R<prr::RegistrationResult>;
    fn remove(_r: &st::RegistrationRemoveRequest, _c: &ptr::LifecycleClaim) -> R<prr::RegistrationResult>;
    fn read_setup_sandbox(_d: Option<&std::path::Path>, _c: &std::path::Path, _e: Option<&str>) -> R<Option<JsonValue>>;
}
mock_impl! { Mock, mt::MaintenanceService, "MaintenanceService", self;
    fn diagnostics(_p: &str) -> R<mt::DiagnosticReport>; fn cleanup(_r: &mt::CleanupRequest) -> R<mt::DiagnosticReport>;
    fn schedule_maintenance(_p: &str) -> R<mt::ScheduledMaintenance>;
    fn read_setup_sandbox(_d: Option<&std::path::Path>, _c: &std::path::Path, _e: Option<&str>) -> R<Option<JsonValue>>;
}
mock_impl! { Mock, po::PolicyService, "PolicyService", self;
    fn approval(_a: &str) -> R<po::ApprovalDecision>; fn guard(_a: &str) -> R<po::GuardDecision>; fn presets() -> R<Vec<po::PolicyPreset>>;
    fn call_policy(_p: &str) -> R<po::PolicyPreset>;
    fn request_approval(_p: &str, _a: &str, _ac: &str, _s: Option<&str>, _r: &str, _e: u64) -> R<JsonValue>;
    fn list_approvals(_p: &str) -> R<Vec<JsonValue>>;
    fn decide_approval(_id: &str, _pr: &str, _d: &str) -> R<JsonValue>;
    fn effective_project_limits(_p: &str) -> R<JsonValue>;
}
mock_impl! { Mock, it::IntakeService, "IntakeService", self;
    fn intake_decision(_c: &str) -> R<it::IntakeDecision>; fn server_catalog(_p: &str) -> R<Vec<it::ServerCatalogEntry>>;
    fn open_authorized_service(_d: &it::IntakeDecision) -> R<it::AuthorizedService>;
    fn propose(_p: &str, _a: &str, _x: &it::IntakeProposal) -> R<JsonValue>;
    fn decide(_k: it::IntakeKind, _i: &str, _p: &str, _d: it::IntakeState, _r: Option<&str>) -> R<JsonValue>;
    fn revoke(_k: it::IntakeKind, _i: &str, _p: &str, _r: Option<&str>) -> R<JsonValue>;
    fn replay(_k: it::IntakeKind, _p: &str, _a: &str) -> R<JsonValue>; fn list(_k: it::IntakeKind, _p: &str) -> R<JsonValue>;
    fn issue_agent_token(_p: &str, _a: &str, _t: u64) -> R<String>;
}
mock_impl! { Mock, up::UpdateService, "UpdateService", self;
    fn select_version(_r: &str) -> R<ppr::VersionSelectionResult>; fn stage(_v: &ppr::LaunchVersionIdentity) -> R<up::StagedVersion>;
    fn lease(_r: &ppr::LeaseRequest) -> R<ppr::LeaseResult>;
    fn lease_for_launch(_r: &ppr::LeaseRequest, _c: &mut dyn up::NativeLaunchCommit) -> R<ppr::LeaseResult> => {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "launch audit fence is unavailable".to_string(),
            details: std::collections::BTreeMap::from([
                ("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audit_fence_unavailable".to_string())),
                ("committed".to_string(), wefton_foundation::core_error::JsonValue::Bool(false)),
                ("keys".to_string(), wefton_foundation::core_error::JsonValue::Array(vec![])),
            ]),
        })
    };
}
mock_impl! { Mock, mc::TierSource, "TierSource", self;
    fn tiers(_p: &str, _a: &str) -> R<mc::TierProjection>;
}
mock_impl! { Mock, mc::ChoiceSource, "ChoiceSource", self;
    fn select(_r: &mc::ChoiceRequest, _t: &mc::TierProjection, _c: &[ur::RuntimeCapabilityRecord], _g: &[mc::Gate], _o: Option<&mc::TaskModelOverride>) -> R<mc::ChoiceSelection>;
    fn admitted_choices(_p: &str, _s: &mc::ChoiceSelector, _a: &str) -> R<Vec<mc::AdmittedChoice>>;
}
mock_impl! { Mock, bc::BatchCheckSource, "BatchCheckSource", self;
    fn evaluate(_p: &mc::BatchPlan, _f: &bc::FrozenBatchInputs) -> R<bc::BatchCheck>;
}
mock_impl! { Mock, wefton_feature_ports::usage_reading::TokenSource, "TokenSource", self;
    fn snapshot(_p: &str) -> R<wefton_contracts::usage_records::TokenSnapshot>;
}
mock_impl! { Mock, iso::LaunchAuthorization, "LaunchAuthorization", self;
    fn authorize(_p: &ppr::EffectivePolicy) -> R<ppr::PolicyDecisionResult>;
    fn authorize_recovery(_r: &ppr::RecoveryPolicyRequest) -> R<ppr::PolicyDecisionResult>;
}
mock_impl! { Mock, sk::EncodingService, "EncodingService", self;
    fn encode(i: &sk::EphemeralText, _r: &sk::ModelRecipe, c: &sk::SkillCallContext) -> R<sk::EncodedVector> => {
        self.note(format!("encode:{i}:{}", c.principal));
        Err(mock_err("EncodingService", "encode"))
    };
}
mock_impl! { Mock, mtn::TuningSource, "TuningSource", self;
    fn view(_p: &str, _r: Option<mtn::TuningRole>, _t: Option<mc::Tier>, _a: &str) -> R<mtn::TuningView>;
    fn pick(_r: &mtn::PickRequest) -> R<mtn::TuningDecision>; fn pin(_r: &mtn::PinRequest) -> R<mtn::TuningMutationResult>;
    fn cap(_r: &mtn::CapRequest) -> R<mtn::TuningMutationResult>;
}
mock_impl! { Mock, it::EffectAuthorization, "EffectAuthorization", self;
    fn authorize_effect(_p: &str, _o: &str, _s: &it::EffectScope) -> R<it::EffectEvidence>;
    fn with_effect(_e: &it::EffectEvidence, _p: &str, _o: &str, _s: &it::EffectScope, _f: &mut dyn FnMut() -> R<()>) -> R<()>;
    fn with_native_writer(_e: &it::EffectEvidence, _p: &str, _s: &it::EffectScope, _r: &[it::EffectScope], _f: &mut dyn FnMut() -> R<ptr::ProcessTreeIdentity>) -> R<ptr::ProcessTreeIdentity>;
}
fn services(owner: &Arc<Mock>) -> Vec<(ServiceSlot, BoundService)> {
    vec![
        (ServiceSlot::Agents, BoundService::Agents(owner.clone())),
        (ServiceSlot::Sessions, BoundService::Sessions(owner.clone())),
        (ServiceSlot::Messages, BoundService::Messages(owner.clone())),
        (ServiceSlot::Review, BoundService::Review(owner.clone())),
        (ServiceSlot::Projects, BoundService::Projects(owner.clone())),
        (ServiceSlot::Usage, BoundService::Usage(owner.clone())),
        (ServiceSlot::Skills, BoundService::Skills(owner.clone())),
        (ServiceSlot::Models, BoundService::Models(owner.clone())),
        (ServiceSlot::Plugins, BoundService::Plugins(owner.clone())),
        (ServiceSlot::Images, BoundService::Images(owner.clone())),
        (ServiceSlot::Isolation, BoundService::Isolation(owner.clone())),
        (ServiceSlot::Signin, BoundService::Signin(owner.clone())),
        (ServiceSlot::Lifecycle, BoundService::Lifecycle(owner.clone())),
        (ServiceSlot::Recovery, BoundService::Recovery(owner.clone())),
        (ServiceSlot::Setup, BoundService::Setup(owner.clone())),
        (ServiceSlot::Maintenance, BoundService::Maintenance(owner.clone())),
        (ServiceSlot::Policy, BoundService::Policy(owner.clone())),
        (ServiceSlot::Intake, BoundService::Intake(owner.clone())),
        (ServiceSlot::Updates, BoundService::Updates(owner.clone())),
        (ServiceSlot::Tiers, BoundService::Tiers(owner.clone())),
        (ServiceSlot::Choices, BoundService::Choices(owner.clone())),
        (ServiceSlot::BatchCheck, BoundService::BatchCheck(owner.clone())),
        (ServiceSlot::Tokens, BoundService::Tokens(owner.clone())),
        (ServiceSlot::Authorization, BoundService::Authorization(owner.clone())),
        (ServiceSlot::Encoding, BoundService::Encoding(owner.clone())),
        (ServiceSlot::Tuning, BoundService::Tuning(owner.clone())),
        (ServiceSlot::MessageRecovery, BoundService::MessageRecovery(owner.clone())),
        (ServiceSlot::Effects, BoundService::Effects(owner.clone())),
    ]
}
pub(super) fn fill(handles: &wefton_feature_ports::compose::ServiceHandles, omit: Option<ServiceSlot>) {
    for (slot, service) in services(&new_mock()) { if Some(slot) != omit { bind_service(handles, service).unwrap(); } }
}
#[test]
fn every_weak_variant_and_duplicate() {
    let g = wefton_feature_ports::compose::service_graph(1).unwrap(); let h = service_handles(&g); let owner = new_mock();
    for (slot, service) in services(&owner) {
        let expected = std::mem::discriminant(&service); bind_service(&h, service.clone()).unwrap();
        let proxy = bound_service(&h, slot.clone()).unwrap(); assert_eq!(std::mem::discriminant(&proxy), expected);
        let error = bind_service(&h, service).unwrap_err(); assert_eq!(error.code, ErrorCode::Conflict); assert_eq!(error.message, format!("service slot {slot:?} is already bound")); assert!(error.details.is_empty());
    }
}
#[test]
fn every_missing_variant_precedes_readiness() {
    for (missing, _) in services(&new_mock()) {
        let g = wefton_feature_ports::compose::service_graph(1).unwrap(); let h = service_handles(&g);
        let full = wefton_feature_ports::compose::service_graph(1).unwrap(); let control = service_handles(&full); for (_, service) in services(&new_mock()) { bind_service(&control, service).unwrap(); }
        assert!(bound_service(&control, missing.clone()).is_ok());
        for (slot, service) in services(&new_mock()) { if slot != missing { bind_service(&h, service).unwrap(); } }
        let error = bound_service(&h, missing.clone()).err().unwrap(); assert_eq!(error.code, ErrorCode::NotFound); assert_eq!(error.message, format!("service slot {missing:?} is not bound")); assert!(error.details.is_empty());
    }
}
#[test]
fn selected_slots_dispatch_to_owners() {
    let mut g = wefton_feature_ports::compose::service_graph(1).unwrap(); let h = service_handles(&g); let owner = new_mock();
    for (_, service) in services(&owner) { bind_service(&h, service).unwrap(); }
    let hook: wefton_feature_ports::compose::ServiceOpenRecoveryAction = Arc::new(|_| Ok(()));
    wefton_feature_ports::compose::register_service_open_recovery(&h, &hook).unwrap(); wefton_feature_ports::compose::open_service_graph(&mut g, &super::deadline()).unwrap();
    macro_rules! check { ($call:expr, $trait:literal, $method:literal) => { assert_eq!($call.err().unwrap(), mock_err($trait, $method)) }; }
    check!(ag::AgentService::roster(&h, "project"), "AgentService", "roster");
    check!(se::SessionService::assemble_prompt(&h, "session"), "SessionService", "assemble_prompt");
    check!(me::MessageService::tasks(&h, "project"), "MessageService", "tasks");
    check!(rv::ReviewService::cross_vendor(&h, "task", "reviewer"), "ReviewService", "cross_vendor");
    check!(pr::ProjectService::projects(&h), "ProjectService", "projects");
    check!(us::UsageService::budget_status(&h, "project", "agent"), "UsageService", "budget_status");
    check!(mo::ModelService::catalog(&h), "ModelService", "catalog");
    check!(pl::PluginService::manifest_inventory(&h), "PluginService", "manifest_inventory");
    check!(im::ImageService::verify_candidate(&h, "candidate"), "ImageService", "verify_candidate");
    check!(iso::IsolationService::egress_plan(&h, "project"), "IsolationService", "egress_plan");
    check!(si::SigninService::login_status(&h, "runtime"), "SigninService", "login_status");
    check!(st::SetupService::confirmed_setup(&h), "SetupService", "confirmed_setup");
    check!(mt::MaintenanceService::diagnostics(&h, "project"), "MaintenanceService", "diagnostics");
    check!(po::PolicyService::presets(&h), "PolicyService", "presets");
    check!(it::IntakeService::intake_decision(&h, "candidate"), "IntakeService", "intake_decision");
    check!(up::UpdateService::select_version(&h, "runtime"), "UpdateService", "select_version");
    check!(mc::TierSource::tiers(&h, "project", "actor"), "TierSource", "tiers");
    check!(wefton_feature_ports::usage_reading::TokenSource::snapshot(&h, "project"), "TokenSource", "snapshot");
    check!(mtn::TuningSource::view(&h, "project", None, None, "actor"), "TuningSource", "view");
    check!(me::MessageRecovery::settle_message(&h, "task"), "MessageRecovery", "settle_message");
    assert_eq!(owner.seen.lock().unwrap().len(), 20);
    let context = sk::SkillCallContext { principal: "person".into(), scope: sk::SkillScope::Project("project".into()), deadline: std::time::UNIX_EPOCH, cancel_ref: "cancel".into() };
    let scope = pf::PlatformScope { os: "os".into(), user_identity: "user".into(), data_dir_identity: "root".into(), project_id: Some("project".into()) };
    let flush = prr::RecoveryFlushRequest { interface_revision: "rev".into(), schema_version: 1, request_id: "request".into(), scope: scope.clone(), reason_code: "reason".into(), event_id: "event".into(), owner_epoch: 1, work_ids: vec!["work".into()], stop_intent_revision: 2, notice_deadline: None, deadline: super::deadline(), cancel_ref: "cancel".into() };
    check!(sk::SkillService::approved_versions(&h, &context), "SkillService", "approved_versions");
    check!(lc::LifecycleService::resolve_native_owner_refs(&h, &scope, "runtime", &["install".into()], &["work".into()], &["tree".into()], None, &super::deadline()), "LifecycleService", "resolve_native_owner_refs");
    check!(rc::RecoveryService::flush(&h, &flush), "RecoveryService", "flush");
    check!(mc::ChoiceSource::admitted_choices(&h, "project", &mc::ChoiceSelector::Task("task".into()), "actor"), "ChoiceSource", "admitted_choices");
    check!(sk::EncodingService::encode(&h, &"text".into(), &sk::ModelRecipe { model_id: "model".into(), dimensions: 384 }, &context), "EncodingService", "encode");
    let effect = it::EffectScope { project_id: Some("project".into()), task_id: None, workspace_root: None, workspace_identity: None, resource: None, runtime_id: None, plugin_id: None, run_id: None };
    check!(it::EffectAuthorization::authorize_effect(&h, "person", "operation", &effect), "EffectAuthorization", "authorize_effect");
    assert_eq!(owner.seen.lock().unwrap().len(), 27);
    let policy = ppr::EffectivePolicy { interface_revision: "rev".into(), schema_version: 1, request_id: "request".into(), scope: scope.clone(), reason_code: "reason".into(), actor_ref: "actor".into(), authorization_revision: 1, policy_revision: 2, role: "role".into(), work_access: "access".into(), approved_root_identities: vec![], reference_roots: vec![], review_roots: vec![], data_mounts: vec![], git_metadata_roots: vec![], git_metadata_authority: None, state_identity: "state".into(), version_evidence: None, sign_in_store_access_ref: "signin".into(), install_identity: "install".into(), env_name_allowlist: vec![], secret_ref_names: vec![], network: ppr::NetworkPolicy { mode: ppr::NetworkMode::None, domain_policy_ref: None, native_cidr_policy_ref: None }, effective_limits: BTreeMap::new(), stop_intent_revision: 3 };
    check!(iso::LaunchAuthorization::authorize(&h, &policy), "LaunchAuthorization", "authorize");
    let plan = mc::BatchPlan { version: 1, plan_id: "plan".into(), revision: 1, project_id: "project".into(), policy_revision: 2, registry_revision: "registry".into(), created_at: std::time::UNIX_EPOCH, content_hash: "hash".into(), tasks: vec![], outside_work_assumption: "fixture".into(), assumptions: vec![] };
    let frozen = bc::FrozenBatchInputs { evaluation_id: "eval".into(), readings: vec![], health: vec![], forecasts: vec![], digests: vec![], pacing: vec![], unused: vec![], eligibility: ur::EligibilitySnapshot { project_id: "project".into(), evaluated_bindings: vec![], readiness: vec![], eligible_agents: None, eligible_queued_task_ids: None, eligible_queued_task_count: None, evaluation_id: "eval".into(), observed_at_utc: std::time::UNIX_EPOCH, unknown: true, reasons: vec![] } };
    check!(bc::BatchCheckSource::evaluate(&h, &plan, &frozen), "BatchCheckSource", "evaluate");
    assert_eq!(owner.seen.lock().unwrap().len(), 29);
    let reconcile = prr::RecoveryReconcileRequest { interface_revision: "rev".into(), schema_version: 1, request_id: "request".into(), scope, reason_code: "reason".into(), recovery_id: "recovery".into(), event_id: "event".into(), owner_epoch: 1, work_ids: vec!["work".into()], checkpoint_revision: 2, stop_intent_revision: 3, deadline: super::deadline(), cancel_ref: "cancel".into() };
    check!(se::SessionService::reconcile_runs(&h, &reconcile), "SessionService", "reconcile_runs");
    check!(me::MessageRecovery::reconcile_work(&h, &reconcile), "MessageRecovery", "reconcile_work");
    assert_eq!(owner.seen.lock().unwrap().len(), 31);
}

#[test]
fn g_recovery_closed() {
    let scope = pf::PlatformScope { os: "os".into(), user_identity: "user".into(), data_dir_identity: "root".into(), project_id: Some("project".into()) };
    let request = prr::RecoveryFlushRequest { interface_revision: "rev".into(), schema_version: 1, request_id: "request".into(), scope, reason_code: "reason".into(), event_id: "event".into(), owner_epoch: 1, work_ids: vec!["work".into()], stop_intent_revision: 2, notice_deadline: None, deadline: super::deadline(), cancel_ref: "cancel".into() };
    for expire in [false, true] {
        let mut graph = wefton_feature_ports::compose::service_graph(1).unwrap(); let h = service_handles(&graph); let owner = new_mock(); bind_service(&h, BoundService::Recovery(owner.clone())).unwrap();
        fill(&h, Some(ServiceSlot::Recovery));
        let hook: wefton_feature_ports::compose::ServiceOpenRecoveryAction = Arc::new(|_| Ok(())); wefton_feature_ports::compose::register_service_open_recovery(&h, &hook).unwrap(); wefton_feature_ports::compose::open_service_graph(&mut graph, &super::deadline()).unwrap();
        assert_eq!(rc::RecoveryService::flush(&h, &request).err().unwrap(), mock_err("RecoveryService", "flush"));
        if !expire { wefton_feature_ports::compose::close_service_graph(&mut graph, &super::deadline()).unwrap(); } drop(graph);
        let error = rc::RecoveryService::flush(&h, &request).err().unwrap(); assert_eq!(error.code, ErrorCode::Unsupported); assert_eq!(error.details.get("reason"), Some(&JsonValue::String("recovery_services_unavailable".into()))); assert_eq!(owner.seen.lock().unwrap().len(), 1);
    }
}

}
