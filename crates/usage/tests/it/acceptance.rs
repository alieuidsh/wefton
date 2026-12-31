#[path = "../../../feature-ports/tests/it/support/admission_token.rs"]
mod admission_token;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use wefton_execution_ports::isolation_backend::IsolationBackend;
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::store::{StatePorts, StorePort};

struct Poison(AtomicUsize);
impl Poison {
    fn called(&self) -> ! {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected constructor call")
    }
}
impl StatePorts for Poison {
    fn store(&self) -> &dyn StorePort {
        self.called()
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.called()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.called()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.called()
    }
    fn project_store(&self, _: &str) -> Result<&dyn StorePort, WeftonError> {
        self.called()
    }
}
macro_rules! poison_methods {
    ($(fn $name:ident(&self $(, $arg:ident: $arg_ty:ty)* $(,)?) -> $ret:ty;)+) => {
        $(fn $name(&self, $($arg: $arg_ty),*) -> $ret { self.called() })+
    };
}

impl wefton_execution_ports::process::ProcessPort for Poison {
    poison_methods! {
        fn wait_exit(&self, _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity, _deadline: &wefton_contracts::platform_records::PlatformDeadline) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError>;
        fn spawn_detached(&self, _request: &wefton_execution_ports::process::ProcessSpawnRequest) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError>;
        fn spawn(&self, _request: &wefton_execution_ports::process::ProcessSpawnRequest) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError>;
        fn check_fresh_identity(&self, _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError>;
        fn sample_activity(&self, _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError>;
        fn close_tree(&self, _request: &wefton_contracts::platform_tree_records::TreeCloseRequest) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError>;
    }
}

impl IsolationBackend for Poison {
    poison_methods! {
        fn engine_command( &self, _argv: &[String], _timeout: std::time::Duration, ) -> Result<(i32, Vec<u8>, Vec<u8>), wefton_foundation::core_error::WeftonError>;
        fn engine_command_tail( &self, _argv: &[String], _timeout: std::time::Duration, _max_bytes: usize, ) -> Result<(i32, Vec<u8>, bool), wefton_foundation::core_error::WeftonError>;
        fn probe( &self, _request: &wefton_contracts::platform_records::BackendProbeRequest, ) -> Result< wefton_contracts::platform_records::BackendProbeResult, wefton_foundation::core_error::WeftonError, >;
        fn spawn( &self, _request: &wefton_contracts::platform_records::BackendSpawnRequest, ) -> wefton_contracts::platform_records::BackendLaunchResult;
        fn network_apply( &self, _request: &wefton_contracts::platform_records::NetworkApplyRequest, ) -> Result< wefton_execution_ports::isolation_backend::NetworkApplyResult, wefton_foundation::core_error::WeftonError, >;
        fn exec_bounded( &self, _request: &wefton_contracts::platform_records::BoundedExecRequest, ) -> Result< wefton_execution_ports::isolation_backend::BoundedExecResult, wefton_foundation::core_error::WeftonError, >;
        fn run_check( &self, _request: &wefton_execution_ports::isolation_backend::CheckExecutionRequest, _clock: &dyn wefton_execution_ports::clock::ClockPort, _cancel: &dyn Fn() -> Result<bool, wefton_foundation::core_error::WeftonError>, _on_output: &mut wefton_execution_ports::isolation_backend::CheckOutputCallback<'_>, ) -> Result< wefton_execution_ports::isolation_backend::CheckExecutionResult, wefton_foundation::core_error::WeftonError, >;
    }
}

impl wefton_feature_ports::agents::AgentService for Poison {
    poison_methods! {
        fn roster( &self, _project_id: &str, ) -> Result<Vec<wefton_feature_ports::agents::AgentRosterEntry>, wefton_foundation::core_error::WeftonError>;
        fn current_leader( &self, _project_id: &str, ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError>;
        fn admitted_work( &self, _project_id: &str, ) -> Result<Vec<wefton_feature_ports::agents::AdmittedWorkSummary>, wefton_foundation::core_error::WeftonError>;
        fn bindings( &self, _project_id: &str, ) -> Result< Vec<wefton_contracts::usage_records::UsageBinding>, wefton_foundation::core_error::WeftonError, >;
        fn capabilities( &self, _runtime_id: &str, ) -> Result< Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, wefton_foundation::core_error::WeftonError, >;
        fn wait_agent_lock( &self, _request: &wefton_feature_ports::agents::AgentLockRequest, _wait: std::time::Duration, ) -> Result<Box<dyn wefton_feature_ports::agents::AgentLockHandle>, wefton_foundation::core_error::WeftonError>;
        fn get_agent( &self, _agent_id: &str, ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
        fn resolve_agent_id( &self, _reference: &str, _project_id: Option<&str>, ) -> Result<String, wefton_foundation::core_error::WeftonError>;
        fn list_agent_rows( &self, _project_id: &str, _status: Option<&str>, _role: Option<&str>, _all: bool, ) -> Result< Vec<wefton_foundation::core_error::JsonValue>, wefton_foundation::core_error::WeftonError, >;
        fn spawn_agent( &self, _request: &wefton_feature_ports::agents::SpawnRequest, ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
        fn retire_agent( &self, _request: &wefton_feature_ports::agents::RetireRequest, ) -> Result< Vec<wefton_foundation::core_error::JsonValue>, wefton_foundation::core_error::WeftonError, >;
        fn get_agent_refs( &self, _agent_id: &str, ) -> Result< Vec<wefton_foundation::core_error::JsonValue>, wefton_foundation::core_error::WeftonError, >;
        fn inspect_agent( &self, _agent_id: &str, _limit: u32, ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
        fn leader_status( &self, _project_id: &str, ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
        fn transfer_leadership( &self, _project_id: &str, _actor: &str, _target_agent_id: &str, _expected_epoch: u64, ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
        fn insights_for( &self, _project_id: &str, _actor: &str, _since: Option<&str>, _group_by: &[String], _min_sample: u64, ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
        fn say_agent( &self, _request: &wefton_feature_ports::messages::SayRequest, ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
        fn ask_agent( &self, _request: &wefton_feature_ports::sessions::AskRequest, ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
        fn begin_ask( &self, _request: &wefton_feature_ports::sessions::AskRequest, ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
        fn wait_run( &self, _run_id: &str, _timeout: std::time::Duration, ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
        fn agent_runs( &self, _agent: Option<&str>, _project_id: Option<&str>, _finalize: Option<&str>, _actor: Option<&str>, _force: bool, _reason: Option<&str>, ) -> Result< Vec<wefton_foundation::core_error::JsonValue>, wefton_foundation::core_error::WeftonError, >;
        fn request_status( &self, _project_id: &str, _request_message_id: &str, ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
        fn runner_status( &self, _project_id: &str, _actor: &str, ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
        fn active_worktree_count( &self, _project_id: &str, ) -> Result<usize, wefton_foundation::core_error::WeftonError>;
    }
}

impl wefton_feature_ports::messages::MessageService for Poison {
    poison_methods! {
        fn tasks( &self, _project_id: &str, ) -> Result<Vec<wefton_feature_ports::messages::TaskSummary>, wefton_foundation::core_error::WeftonError>;
        fn queued_tasks( &self, _project_id: &str, ) -> Result<Vec<wefton_feature_ports::messages::TaskSummary>, wefton_foundation::core_error::WeftonError>;
        fn eligibility( &self, _project_id: &str, _evaluated_bindings: &[String], _evaluation_id: &str, ) -> Result< wefton_contracts::usage_records::EligibilitySnapshot, wefton_foundation::core_error::WeftonError, >;
        fn accept_notice( &self, _candidate: &wefton_contracts::usage_outcome_records::UsageNoticeCandidate, ) -> Result< wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, wefton_foundation::core_error::WeftonError, >;
        fn receipt( &self, _key: &wefton_contracts::usage_outcome_records::UsageNoticeKey, ) -> Result< wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, wefton_foundation::core_error::WeftonError, >;
        fn escalate_wake( &self, _intent: &wefton_contracts::usage_outcome_records::WakeEscalationIntent, ) -> Result< wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, wefton_foundation::core_error::WeftonError, >;
        fn settle( &self, _task_id: &str, ) -> Result<wefton_feature_ports::messages::SettlementResult, wefton_foundation::core_error::WeftonError>;
        fn send( &self, _input: &wefton_contracts::proto_envelope::EnvelopeInput, ) -> Result< wefton_contracts::proto_envelope::Envelope, wefton_foundation::core_error::WeftonError, >;
        fn get_task( &self, _task_id: &str, ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
        fn create_task( &self, _project_id: &str, _actor: &str, _description: &str, _acceptance_criteria: &[String], _dependencies: &[String], _assignee_agent_id: Option<&str>, ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
        fn delegate_task( &self, _task_id: &str, _actor: &str, _agent_id: &str, ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
        fn report_task( &self, _task_id: &str, _actor: &str, _artifacts: &[wefton_foundation::core_error::JsonValue], _checks: &[wefton_foundation::core_error::JsonValue], _summary: Option<&str>, ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
        fn cancel_task( &self, _task_id: &str, _actor: &str, ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
        fn list_tasks( &self, _project_id: &str, ) -> Result< Vec<wefton_foundation::core_error::JsonValue>, wefton_foundation::core_error::WeftonError, >;
        fn inbox( &self, _agent_id: &str, _cursor: u64, _limit: u32, ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
        fn queue( &self, _agent_id: &str, _actor: &str, _cursor: u64, _limit: u32, ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
        fn advance_delivery( &self, _message_id: &str, _actor: &str, _to: wefton_contracts::proto_vocab::DeliveryState, _outcome: Option<&str>, ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
        fn withdraw_message( &self, _message_id: &str, _actor: &str, _reason: &str, ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
        fn say_agent( &self, _request: &wefton_feature_ports::messages::SayRequest, ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
        fn wait_for_events( &self, _request: &wefton_feature_ports::messages::WaitRequest, ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    }
}

impl wefton_feature_ports::plugins::PluginService for Poison {
    poison_methods! {
        fn manifest_inventory( &self, ) -> Result<Vec<wefton_feature_ports::plugins::ManifestEntry>, wefton_foundation::core_error::WeftonError>;
        fn approve( &self, _plugin_id: &str, ) -> Result<wefton_feature_ports::plugins::ManifestEntry, wefton_foundation::core_error::WeftonError>;
        fn probe( &self, _plugin_id: &str, ) -> Result<wefton_feature_ports::plugins::ProbeReport, wefton_foundation::core_error::WeftonError>;
    }
}

impl wefton_feature_ports::isolation::IsolationService for Poison {
    poison_methods! {
        fn authorize_launch( &self, _request: &wefton_contracts::platform_records::BackendSpawnRequest, ) -> Result<wefton_feature_ports::isolation::AuthorizedLaunch, wefton_foundation::core_error::WeftonError>;
        fn prepare_mount( &self, _plan: &wefton_feature_ports::isolation::MountPlan, ) -> Result<wefton_feature_ports::isolation::MountPlan, wefton_foundation::core_error::WeftonError>;
        fn credential_context( &self, _project_id: &str, ) -> Result< wefton_contracts::usage_records::UsageLaunchContext, wefton_foundation::core_error::WeftonError, >;
        fn egress_plan( &self, _project_id: &str, ) -> Result<wefton_feature_ports::isolation::EgressPlan, wefton_foundation::core_error::WeftonError>;
        fn launch_context( &self, _project_id: &str, ) -> Result< wefton_contracts::usage_records::UsageLaunchContext, wefton_foundation::core_error::WeftonError, >;
    }
}

fn retained_count(input: usize) -> usize {
    let receipt_state = Arc::new(Poison(AtomicUsize::new(0)));
    let support_state = Arc::new(Poison(AtomicUsize::new(0)));
    let report_state = Arc::new(Poison(AtomicUsize::new(0)));
    let support_agents = Arc::new(Poison(AtomicUsize::new(0)));
    let support_messages = Arc::new(Poison(AtomicUsize::new(0)));
    let agents = Arc::new(Poison(AtomicUsize::new(0)));
    let messages = Arc::new(Poison(AtomicUsize::new(0)));
    let plugins = Arc::new(Poison(AtomicUsize::new(0)));
    let isolation = Arc::new(Poison(AtomicUsize::new(0)));
    let backend = Arc::new(Poison(AtomicUsize::new(0)));
    let read_state = Arc::new(wefton_usage::read_state::read_state(support_state.clone()));
    let health = Arc::new(wefton_usage::health::health_episodes(
        support_state.clone(),
        support_agents.clone(),
    ));
    let budget = Arc::new(wefton_usage::budget::budget_ledger(
        support_state.clone(),
        support_agents.clone(),
        support_messages.clone(),
    ));
    let receipts = Arc::new(wefton_usage::accounting::receipt_store(
        receipt_state.clone(),
    ));
    let query = Arc::new(wefton_usage::read_query::read_query(
        isolation.clone(),
        backend.clone(),
        read_state.clone(),
        health.clone(),
    ));
    let _report = wefton_usage::report_service::report_service(
        report_state.clone(),
        agents.clone(),
        messages.clone(),
        plugins.clone(),
        receipts.clone(),
        budget.clone(),
        query.clone(),
    );
    for port in [
        &receipt_state,
        &support_state,
        &report_state,
        &support_agents,
        &support_messages,
        &agents,
        &messages,
        &plugins,
        &isolation,
        &backend,
    ] {
        assert_eq!(port.0.load(Ordering::SeqCst), 0);
    }
    match input {
        0 => Arc::strong_count(&receipt_state),
        1 => Arc::strong_count(&isolation),
        2 => Arc::strong_count(&backend),
        3 => Arc::strong_count(&read_state),
        4 => Arc::strong_count(&health),
        5 => Arc::strong_count(&report_state),
        6 => Arc::strong_count(&agents),
        7 => Arc::strong_count(&messages),
        8 => Arc::strong_count(&plugins),
        9 => Arc::strong_count(&receipts),
        10 => Arc::strong_count(&budget),
        11 => Arc::strong_count(&query),
        _ => panic!("unknown input"),
    }
}

#[test]
fn receipt_store_retains_state() {
    assert_eq!(retained_count(0), 2);
}

#[test]
fn read_query_retains_isolation() {
    assert_eq!(retained_count(1), 2);
}

#[test]
fn read_query_retains_backend() {
    assert_eq!(retained_count(2), 2);
}

#[test]
fn read_query_retains_read_state() {
    assert_eq!(retained_count(3), 2);
}

#[test]
fn read_query_retains_health() {
    assert_eq!(retained_count(4), 2);
}

#[test]
fn report_service_retains_state() {
    assert_eq!(retained_count(5), 2);
}

#[test]
fn report_service_retains_agents() {
    assert_eq!(retained_count(6), 2);
}

#[test]
fn report_service_retains_messages() {
    assert_eq!(retained_count(7), 2);
}

#[test]
fn report_service_retains_plugins() {
    assert_eq!(retained_count(8), 2);
}

#[test]
fn report_service_retains_receipts() {
    assert_eq!(retained_count(9), 2);
}

#[test]
fn report_service_retains_budget() {
    assert_eq!(retained_count(10), 2);
}

#[test]
fn report_service_retains_query() {
    assert_eq!(retained_count(11), 2);
}

use crate::budget_fakes;

impl wefton_feature_ports::usage_reading::UsageRead for Poison {
    fn snapshot(
        &self,
        _: &wefton_contracts::usage_records::UsageBinding,
    ) -> Result<wefton_contracts::usage_records::UsageReadSnapshot, WeftonError> {
        self.called()
    }
}
impl wefton_feature_ports::usage_notice::ForecastSource for Poison {
    fn forecast(
        &self,
        _: &wefton_contracts::usage_records::QuotaIdentity,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageForecast, WeftonError> {
        self.called()
    }
}

#[test]
#[rustfmt::skip]
fn admission_stays_closed_and_refund_uses_report_ledger() {
    use wefton_feature_ports::usage::{TurnReservationRequest, UsageService};
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    use wefton_usage::budget::{TurnReservationRequest as LedgerRequest, reserve_turn};
    let poison = Arc::new(Poison(AtomicUsize::new(0)));
    let (ledger, store, _, _) = budget_fakes::fixture(budget_fakes::agents(vec![], None));
    let ledger = Arc::new(ledger);
    let graph = wefton_feature_ports::compose::service_graph(1).unwrap();
    let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    let receipts = Arc::new(wefton_usage::accounting::receipt_store(poison.clone()));
    let state = Arc::new(wefton_usage::read_state::read_state(poison.clone()));
    let health = Arc::new(wefton_usage::health::health_episodes(
        poison.clone(),
        poison.clone(),
    ));
    let query = Arc::new(wefton_usage::read_query::read_query(
        poison.clone(),
        poison.clone(),
        state,
        health,
    ));
    let report = Arc::new(wefton_usage::report_service::report_service(
        poison.clone(),
        Arc::new(budget_fakes::agents(vec![], Some("a1".into()))),
        poison.clone(),
        poison.clone(),
        receipts,
        ledger.clone(),
        query,
    ));
    let pacing = Arc::new(wefton_usage::pacing_compose::pacing_compose(
        budget_fakes::binding_state(),
        poison.clone(),
        handles.clone(),
        handles,
        poison.clone(),
        poison.clone(),
        report.clone(),
    ));
    assert_eq!(poison.0.load(Ordering::SeqCst), 0);
    let request = TurnReservationRequest {
        project_id: "p1".into(),
        runtime_plugin_id: "runtime.r".into(),
        agent_id: "a1".into(),
        message_id: "m1".into(),
        attempt: 0,
        now: budget_fakes::ms(1_794_614_400_000),
    };
    for token in [
        admission_token::token("other", "agent:a1"),
        admission_token::token("p1", "agent:other"),
    ] {
        let error = pacing
            .admit_turn(&request, "agent:a1", &wefton_contracts::model_ids::SeatPool::new(&request.runtime_plugin_id, None, Some("model.m"), None), false, &token, &admission_token::lock("p1"))
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("turn_admission_token_mismatch".into()))
        );
    }
    for ignore in [false, true] {
        let error = pacing
            .admit_turn(&request, "agent:a1", &wefton_contracts::model_ids::SeatPool::new(&request.runtime_plugin_id, None, Some("model.m"), None), ignore, &admission_token::token("p1", "agent:a1"), &admission_token::lock("p1"))
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound); assert_eq!(error.message, "service slot Projects is not bound"); assert_eq!(error.details.get("reason"), None);
        assert!(store.rows.lock().unwrap().is_empty());
    }
    let key = LedgerRequest {
        project_id: request.project_id.clone(),
        runtime_plugin_id: request.runtime_plugin_id.clone(),
        agent_id: request.agent_id.clone(),
        message_id: request.message_id.clone(),
        attempt: request.attempt,
        now: request.now,
    };
    let id = reserve_turn(&ledger, &key, &budget_fakes::secondary_limits(2, None))
        .unwrap()
        .reservation_id
        .unwrap();
    let later = TurnReservationRequest {
        now: budget_fakes::ms(1_794_614_401_000),
        ..request
    };
    assert!(pacing.refund_start_failure(&later, &id).unwrap());
    assert!(!pacing.refund_start_failure(&later, &id).unwrap());
    assert_eq!(store.rows.lock().unwrap().len(), 2);
    assert_eq!(poison.0.load(Ordering::SeqCst), 0);
    assert_eq!(
        pacing.quota_before_turn(
            "p1",
            "agent:a1",
            &wefton_contracts::model_ids::SeatPool::new("runtime.r", None, Some("model.m"), None),
            true,
            std::time::UNIX_EPOCH
        ),
        Ok(None)
    );
    let quota_error = pacing
        .quota_before_turn(
            "p1",
            "agent:a1",
            &wefton_contracts::model_ids::SeatPool::new("runtime.r", None, Some("model.m"), None),
            false,
            std::time::UNIX_EPOCH,
        )
        .unwrap_err();
    assert_eq!(quota_error.code, ErrorCode::NotFound);
    assert_eq!(quota_error.message, "service slot Projects is not bound");
    assert_eq!(quota_error.details.get("reason"), None);
    assert_eq!(store.rows.lock().unwrap().len(), 2);
    let mut check = wefton_contracts::usage_check_records::CheckRequest {
        runtime: None,
        lang: wefton_contracts::usage_check_records::Language::En,
        step: None,
        if_stale: true,
        sandbox: None,
        project: None,
        actor: "human:operator".into(),
    };
    let err = wefton_usage::report_service::usage_check(&report, &check, later.now).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(
        err.message,
        "--if-stale requires a project"
    );
    check.project = Some("p1".into());
    check.step = Some(51);
    let err = wefton_usage::report_service::usage_check(&report, &check, later.now).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(err.message, "--step must be a whole number from 1 to 50");
    check.step = Some(50);
    let err = wefton_usage::report_service::usage_check(&report, &check, later.now).unwrap_err();
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(err.message, "Usage check is unavailable");
    assert_eq!(poison.0.load(Ordering::SeqCst), 0);
    let sources = Arc::new(wefton_usage::pool_sources::pool_sources(
        poison.clone(),
        budget_fakes::fake_filesystem(),
    ));
    let views = wefton_usage::status_tokens::usage_views(
        poison.clone(),
        Arc::new(budget_fakes::agents(vec![], Some("a1".into()))),
        poison.clone(),
        pacing.clone(),
        sources,
    );
    // Usage_status is implemented; with no bindings the view is
    // Ok with zero rows and no state access.
    let view =
        wefton_usage::status_tokens::usage_status(&views, "p1", "human:operator", later.now)
            .expect("usage status view must build");
    assert!(view.rows.is_empty());
    assert_eq!(poison.0.load(Ordering::SeqCst), 0);
    let forwarded = pacing.check(&check, later.now).unwrap_err();
    assert_eq!(forwarded, err);
    check.step = Some(0);
    let forwarded = pacing.check(&check, later.now).unwrap_err();
    assert_eq!(forwarded.code, ErrorCode::InvalidInput);
    assert_eq!(
        forwarded.message,
        "--step must be a whole number from 1 to 50"
    );
    assert_eq!(poison.0.load(Ordering::SeqCst), 0);
    // PacingCompose::usage_status now builds status JSON; this
    // fixture's handles have no Agents slot bound, so it refuses there.
    let error = pacing
        .usage_status("p1", "human:operator")
        .expect_err("unbound Agents slot must refuse");
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.message, "service slot Agents is not bound");
}

#[allow(dead_code, unused_imports)]
#[path = "../../../lifecycle/tests/it/u_c4_n01_og_lifecycle_support/mod.rs"]
mod construction_ports;

#[test]
fn construct_binds_both_owners_without_port_calls() {
    use construction_ports::{RecordingClock, RecordingExecution};
    use wefton_feature_ports::compose::{
        BoundService, ServiceSlot, bound_service, service_graph, service_handles,
    };
    struct NoGit;
    impl wefton_execution_ports::process::GitRunPort for NoGit {
        fn run_git(
            &self,
            _: &std::path::Path,
            _: &[String],
            _: &wefton_contracts::child_env::ChildEnvironment,
            _: Option<&[u8]>,
            _repo: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
            panic!("unexpected Git call")
        }
    }
    let state = Arc::new(Poison(AtomicUsize::new(0)));
    let clock = Arc::new(RecordingClock::default());
    let execution = Arc::new(RecordingExecution::default());
    let state_inputs = wefton_state_ports::compose::StateInputs {
        state: state.clone(),
        filesystem: execution.clone(),
        folder_guard: execution.clone(),
        token_issuer: execution.clone(),
        token_verifier: execution.clone(),
        held: Arc::new(wefton_foundation::redact::held_value_registry()),
        data_dir: "/fixture".into(),
    };
    let execution_inputs = wefton_execution_ports::compose::ExecutionInputs {
        process: execution.clone(),
        probe: execution.clone(),
        backend: execution.clone(),
        verification_probe: None,
        retained_backend: None,
        registration: execution.clone(),
        http: execution.clone(),
        clock: clock.clone(),
        platform_scope: wefton_contracts::platform_records::PlatformScope {
            os: "fixture".into(),
            user_identity: "user".into(),
            data_dir_identity: "/fixture".into(),
            project_id: None,
        },
        transports: vec![],
        status_exclusion: execution.clone(),
        child_environment: Default::default(),
        git_run: Arc::new(NoGit),
        runner_host: execution.clone(),
        os_events: execution.clone(),
        runtime_probe_inputs: execution.clone(),
    };
    let graph = service_graph(1).unwrap();
    let handles = Arc::new(service_handles(&graph));
    wefton_usage::pacing_compose::construct(&state_inputs, &execution_inputs, &handles).unwrap();
    assert!(matches!(
        bound_service(&handles, ServiceSlot::Usage),
        Ok(BoundService::Usage(_))
    ));
    assert!(matches!(
        bound_service(&handles, ServiceSlot::BatchCheck),
        Ok(BoundService::BatchCheck(_))
    ));
    assert_eq!(state.0.load(Ordering::SeqCst), 0);
    assert_eq!(execution.0.load(Ordering::SeqCst), 0);
    assert_eq!(clock.0.load(Ordering::SeqCst), 0);
    let conflicted_graph = service_graph(1).unwrap();
    let conflicted_handles = Arc::new(service_handles(&conflicted_graph));
    wefton_feature_ports::compose::bind_service(
        &conflicted_handles,
        BoundService::BatchCheck(Arc::new(wefton_usage::batch_present::BatchCheckService)),
    )
    .unwrap();
    let error = wefton_usage::pacing_compose::construct(
        &state_inputs,
        &execution_inputs,
        &conflicted_handles,
    )
    .unwrap_err();
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Conflict
    );
    assert_eq!(error.message, "service slot BatchCheck is already bound");
    assert!(
        matches!(bound_service(&conflicted_handles, ServiceSlot::Usage), Err(error) if error.code == wefton_foundation::core_error::ErrorCode::NotFound)
    );
    assert!(matches!(
        bound_service(&conflicted_handles, ServiceSlot::BatchCheck),
        Ok(BoundService::BatchCheck(_))
    ));
    assert_eq!(state.0.load(Ordering::SeqCst), 0);
    assert_eq!(execution.0.load(Ordering::SeqCst), 0);
    assert_eq!(clock.0.load(Ordering::SeqCst), 0);

    let first_conflict_graph = service_graph(1).unwrap();
    let first_conflict_handles = Arc::new(service_handles(&first_conflict_graph));
    let existing_usage = construction_ports::graph_fixtures::owner();
    wefton_feature_ports::compose::bind_service(
        &first_conflict_handles,
        BoundService::Usage(existing_usage),
    )
    .unwrap();
    let error = wefton_usage::pacing_compose::construct(
        &state_inputs,
        &execution_inputs,
        &first_conflict_handles,
    )
    .unwrap_err();
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Conflict
    );
    assert_eq!(error.message, "service slot Usage is already bound");
    assert!(matches!(
        bound_service(&first_conflict_handles, ServiceSlot::Usage),
        Ok(BoundService::Usage(_))
    ));
    assert!(
        matches!(bound_service(&first_conflict_handles, ServiceSlot::BatchCheck), Err(error) if error.code == wefton_foundation::core_error::ErrorCode::NotFound)
    );
    assert_eq!(state.0.load(Ordering::SeqCst), 0);
    assert_eq!(execution.0.load(Ordering::SeqCst), 0);
    assert_eq!(clock.0.load(Ordering::SeqCst), 0);

    let duplicate_graph = service_graph(1).unwrap();
    let duplicate_handles = Arc::new(service_handles(&duplicate_graph));
    let error = wefton_feature_ports::compose::bind_service_pair(
        &duplicate_handles,
        BoundService::BatchCheck(Arc::new(wefton_usage::batch_present::BatchCheckService)),
        BoundService::BatchCheck(Arc::new(wefton_usage::batch_present::BatchCheckService)),
    )
    .unwrap_err();
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Conflict
    );
    assert!(
        matches!(bound_service(&duplicate_handles, ServiceSlot::BatchCheck), Err(error) if error.code == wefton_foundation::core_error::ErrorCode::NotFound)
    );
    let concurrent_graph = service_graph(1).unwrap();
    let concurrent_handles = Arc::new(service_handles(&concurrent_graph));
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let outcomes = std::thread::scope(|scope| {
        let runs: Vec<_> = (0..2)
            .map(|_| {
                let handles = concurrent_handles.clone();
                let barrier = barrier.clone();
                scope.spawn(move || {
                    let owner = construction_ports::graph_fixtures::owner();
                    barrier.wait();
                    wefton_feature_ports::compose::bind_service_pair(
                        &handles,
                        BoundService::Usage(owner.clone()),
                        BoundService::BatchCheck(owner),
                    )
                })
            })
            .collect();
        runs.into_iter()
            .map(|run| run.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(outcomes.iter().filter(|result| result.is_ok()).count(), 1);
    assert!(matches!(
        bound_service(&concurrent_handles, ServiceSlot::Usage),
        Ok(BoundService::Usage(_))
    ));
    assert!(matches!(
        bound_service(&concurrent_handles, ServiceSlot::BatchCheck),
        Ok(BoundService::BatchCheck(_))
    ));
}

use crate::read_state_fakes as status_read_fakes;

impl wefton_feature_ports::usage_notice::UnusedSource for Poison {
    fn annotations(
        &self,
        _: &str,
    ) -> Result<Vec<wefton_contracts::usage_outcome_records::UnusedAnnotation>, WeftonError> {
        self.called()
    }
}

#[test]
fn status_reads_live_bindings_and_preserves_authorization_and_io_errors() {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let poison = Arc::new(Poison(AtomicUsize::new(0)));
    let agents = Arc::new(budget_fakes::agents(
        vec![status_read_fakes::binding("p1", "runtime.r", "source-a")],
        Some("leader".into()),
    ));
    let broken = status_read_fakes::FakePorts::broken();
    let source = Arc::new(wefton_usage::pool_sources::pool_sources(
        broken.clone(),
        budget_fakes::fake_filesystem(),
    ));
    let views = wefton_usage::status_tokens::usage_views(
        broken,
        agents.clone(),
        poison.clone(),
        poison.clone(),
        source,
    );
    let now = status_read_fakes::at("2026-11-14T00:00:00.000Z");
    let forbidden =
        wefton_usage::status_tokens::usage_status(&views, "p1", "agent:other", now).unwrap_err();
    assert_eq!(forbidden.code, ErrorCode::Forbidden);
    assert_eq!(
        forbidden.details.get("reason"),
        Some(&JsonValue::String("usage_actor_refused".into()))
    );
    let error =
        wefton_usage::status_tokens::usage_status(&views, "p1", "agent:leader", now).unwrap_err();
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(error.message, "fake store unavailable");
    let sentinel = WeftonError {
        code: ErrorCode::IoError,
        message: "leader read failed".into(),
        details: Default::default(),
    };
    *agents.leader_fail_until.lock().unwrap() = 1;
    *agents.leader_failure.lock().unwrap() = Some(sentinel.clone());
    assert_eq!(
        wefton_usage::status_tokens::usage_status(&views, "p1", "agent:leader", now),
        Err(sentinel)
    );
    let healthy = status_read_fakes::FakePorts::working();
    let source = Arc::new(wefton_usage::pool_sources::pool_sources(
        healthy.clone(),
        budget_fakes::fake_filesystem(),
    ));
    let views = wefton_usage::status_tokens::usage_views(
        healthy,
        agents,
        poison.clone(),
        poison.clone(),
        source,
    );
    // With a working store the leader gets a view; the single
    // configured binding has no readings, so its row is not-known.
    let view = wefton_usage::status_tokens::usage_status(&views, "p1", "agent:leader", now)
        .expect("leader usage status must build");
    assert_eq!(view.rows.len(), 1);
    assert_eq!(view.rows[0].used_percent, None);
    assert_eq!(view.rows[0].remaining_percent, None);
    assert_eq!(
        view.rows[0].reason,
        Some("usage_field_not_known".to_string())
    );
    assert_eq!(poison.0.load(Ordering::SeqCst), 0);
}

#[test]
fn usage_check_reads_saved_state_and_propagates_errors() {
    use wefton_contracts::usage_check_records::{CheckRequest, Language};
    use wefton_foundation::core_error::ErrorCode;
    let poison = Arc::new(Poison(AtomicUsize::new(0)));
    let broken = status_read_fakes::FakePorts::broken();
    let agents = Arc::new(budget_fakes::agents(
        vec![status_read_fakes::binding("p1", "runtime.r", "source-a")],
        Some("leader".into()),
    ));
    let (ledger, _, _, _) = budget_fakes::fixture(budget_fakes::agents(vec![], None));
    let reads = Arc::new(wefton_usage::read_state::read_state(broken.clone()));
    let health = Arc::new(wefton_usage::health::health_episodes(
        broken.clone(),
        agents.clone(),
    ));
    let query = Arc::new(wefton_usage::read_query::read_query(
        poison.clone(),
        poison.clone(),
        reads,
        health,
    ));
    let report = wefton_usage::report_service::report_service(
        broken.clone(),
        agents.clone(),
        poison.clone(),
        poison.clone(),
        Arc::new(wefton_usage::accounting::receipt_store(broken)),
        Arc::new(ledger),
        query,
    );
    let mut request = CheckRequest {
        runtime: Some("runtime.r".into()),
        lang: Language::En,
        step: None,
        if_stale: true,
        sandbox: None,
        project: Some("p1".into()),
        actor: "agent:other".into(),
    };
    let now = status_read_fakes::at("2026-11-14T00:00:00.000Z");
    let error = wefton_usage::report_service::usage_check(&report, &request, now).unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    request.actor = "agent:leader".into();
    let error = wefton_usage::report_service::usage_check(&report, &request, now).unwrap_err();
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(error.message, "fake store unavailable");
    assert_eq!(poison.0.load(Ordering::SeqCst), 0);
}

struct PolicyProject(
    std::sync::Mutex<Result<wefton_foundation::core_error::JsonValue, WeftonError>>,
);
impl PolicyProject {
    fn called(&self) -> ! {
        panic!("unexpected project operation")
    }
}
impl wefton_feature_ports::projects::ProjectService for PolicyProject {
    poison_methods! {
        fn projects(&self) -> Result<Vec<wefton_feature_ports::projects::ProjectRecord>, WeftonError>;
        fn worktrees(&self, _project_id: &str) -> Result<Vec<wefton_feature_ports::projects::WorktreeRecord>, WeftonError>;
        fn select_environment(&self, _project_id: &str) -> Result<wefton_feature_ports::projects::EnvironmentSelection, WeftonError>;
        fn set_sandbox(&self, _request: &wefton_feature_ports::projects::SandboxSetRequest, _mutate: Option<&mut wefton_feature_ports::projects::SandboxMutation>) -> Result<wefton_feature_ports::projects::ProjectSandbox, WeftonError>;
        fn active_worktree_count(&self, _project_id: &str) -> Result<usize, WeftonError>;
        fn open_project(&self, _name: &str, _repo: Option<&str>, _policy: Option<wefton_foundation::core_error::JsonValue>, _actor: &str) -> Result<wefton_feature_ports::projects::ProjectRecord, WeftonError>;
        fn get_project(&self, _project_id: &str) -> Result<wefton_feature_ports::projects::ProjectRecord, WeftonError>;
    }
    fn effective_project_limits(
        &self,
        _: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
        self.0.lock().unwrap().clone()
    }
}

#[test]
fn quota_override_and_policy_bypass_leave_ledger_and_notice_untouched() {
    quota_override_fixture(false);
}

#[test]
fn admission_rejects_changed_session_for_same_attempt_and_epoch() {
    quota_override_fixture(true);
}

#[rustfmt::skip]
fn quota_override_fixture(check_rebind: bool) {
    use wefton_feature_ports::compose::{
        BoundService, ServiceSlot, bind_service, open_service_graph, service_graph, service_handles,
    };
    use wefton_feature_ports::usage::UsageService;
    use wefton_foundation::core_error::{ErrorCode, JsonValue as V};
    let owner = construction_ports::graph_fixtures::owner();
    let mut graph = service_graph(8).unwrap();
    let handles = Arc::new(service_handles(&graph));
    for (slot, service) in construction_ports::graph_fixtures::bindings(&owner) {
        if slot != ServiceSlot::Projects {
            bind_service(&handles, service).unwrap();
        }
    }
    let usage = V::Object(std::collections::BTreeMap::from([(
        "block_on_exhausted".into(),
        V::Bool(false),
    )]));
    let limits = V::Object(std::collections::BTreeMap::from([("usage".into(), usage)]));
    let policy = Arc::new(PolicyProject(std::sync::Mutex::new(Ok(limits))));
    bind_service(&handles, BoundService::Projects(policy.clone())).unwrap();
    open_service_graph(&mut graph, &construction_ports::graph_fixtures::deadline()).unwrap();
    let poison = Arc::new(Poison(AtomicUsize::new(0)));
    let (ledger, store, messages, audit) =
        budget_fakes::fixture(budget_fakes::agents(vec![], None));
    let reads = Arc::new(wefton_usage::read_state::read_state(poison.clone()));
    let health = Arc::new(wefton_usage::health::health_episodes(
        poison.clone(),
        poison.clone(),
    ));
    let query = Arc::new(wefton_usage::read_query::read_query(
        poison.clone(),
        poison.clone(),
        reads,
        health,
    ));
    let report = Arc::new(wefton_usage::report_service::report_service(
        poison.clone(),
        poison.clone(),
        poison.clone(),
        poison.clone(),
        Arc::new(wefton_usage::accounting::receipt_store(poison.clone())),
        Arc::new(ledger.clone()),
        query,
    ));
    let bind_state = budget_fakes::binding_state();
    let pacing = wefton_usage::pacing_compose::pacing_compose(
        bind_state.clone(),
        poison.clone(),
        handles.clone(),
        handles,
        poison.clone(),
        poison.clone(),
        report,
    );
    assert_eq!(
        pacing.quota_before_turn(
            "p1",
            "agent:a1",
            &wefton_contracts::model_ids::SeatPool::new("runtime.r", None, Some("model.m"), None),
            false,
            std::time::UNIX_EPOCH
        ),
        Ok(None)
    );
    let admission = wefton_feature_ports::usage::TurnReservationRequest {
        project_id: "p1".into(),
        runtime_plugin_id: "runtime.r".into(),
        agent_id: "a1".into(),
        message_id: "m1".into(),
        attempt: 1,
        now: budget_fakes::ms(1_794_873_600_000),
    };
    *policy.0.lock().unwrap() = Ok(V::Object(std::collections::BTreeMap::from([("budget".into(), V::Object(std::collections::BTreeMap::from([("default".into(), V::Object(std::collections::BTreeMap::from([("max_turns".into(), V::String("not-a-number".into()))])))])))])));
    let invalid_budget = pacing.admit_turn(&admission, "agent:a1", &wefton_contracts::model_ids::SeatPool::new(&admission.runtime_plugin_id, None, Some("model.m"), None), true, &admission_token::token("p1", "agent:a1"), &admission_token::lock("p1")).unwrap_err();
    assert_eq!(invalid_budget.code, ErrorCode::InvalidInput);
    assert_eq!(invalid_budget.details.get("reason"), Some(&V::String("budget_policy_invalid".into())));
    assert_eq!(invalid_budget.details.get("field"), Some(&V::String("budget.default.max_turns".into())));
    assert!(bind_state.project_store("p1").unwrap().list("budget-attempt-map", &|_| true).unwrap().is_empty());
    assert!(store.rows.lock().unwrap().is_empty());
    assert!(audit.records().is_empty());
    assert_eq!(messages.send_count(), 0);
    *policy.0.lock().unwrap() = Ok(V::Object(std::collections::BTreeMap::from([("usage".into(), V::Object(std::collections::BTreeMap::from([("block_on_exhausted".into(), V::Bool(false))])))])));
    let held_lock =
        wefton_state_ports::store::project_lock::ProjectLock::acquire(bind_state.store(), "p1")
            .unwrap();
    for _ in 0..2 {
        let err = pacing
            .admit_turn(&admission, "agent:a1", &wefton_contracts::model_ids::SeatPool::new(&admission.runtime_plugin_id, None, Some("model.m"), None), true, &admission_token::token("p1", "agent:a1"), &held_lock)
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Unsupported); assert_eq!(err.message, "Budget audit relay unavailable");
    }
    if check_rebind {
        let original = admission_token::token("p1", "agent:a1");
        let mut changed_work = original.work().clone();
        changed_work.session_id = "different-session".into();
        let changed = wefton_feature_ports::usage::__mint_from_session_grant("p1", "agent:a1", &changed_work);
        let err = pacing.admit_turn(&admission, "agent:a1", &wefton_contracts::model_ids::SeatPool::new(&admission.runtime_plugin_id, None, Some("model.m"), None), true, &changed, &held_lock).unwrap_err();
        assert_eq!(err.code, ErrorCode::Conflict);
        assert_eq!(err.details.get("reason"), Some(&V::String("budget_attempt_evidence_changed".into())));
        return;
    }
    let rows = bind_state
        .project_store("p1")
        .unwrap()
        .list("budget-attempt-map", &|_| true)
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].fields.get("work"), Some(&V::String("w1".into())));
    held_lock.release().unwrap();
    for ignore in [false, true] {
        let error = pacing
            .admit_turn(&admission, "agent:a1", &wefton_contracts::model_ids::SeatPool::new(&admission.runtime_plugin_id, None, Some("model.m"), None), ignore, &admission_token::token("p1", "agent:a1"), &admission_token::lock("p1"))
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(error.message, "Budget audit relay unavailable");
        assert!(store.rows.lock().unwrap().is_empty());
        assert!(audit.records().is_empty());
        assert_eq!(messages.send_count(), 0);
    }
    let failure = WeftonError {
        code: ErrorCode::IoError,
        message: "policy read failed".into(),
        details: Default::default(),
    };
    *policy.0.lock().unwrap() = Err(failure.clone());
    assert_eq!(
        pacing.quota_before_turn(
            "p1",
            "agent:a1",
            &wefton_contracts::model_ids::SeatPool::new("runtime.r", None, None, None),
            false,
            std::time::UNIX_EPOCH
        ),
        Err(failure)
    );
    assert_eq!(
        pacing.quota_before_turn(
            "p1",
            "agent:a1",
            &wefton_contracts::model_ids::SeatPool::new("runtime.r", None, None, None),
            true,
            std::time::UNIX_EPOCH
        ),
        Ok(None)
    );
    *policy.0.lock().unwrap() = Ok(V::Object(std::collections::BTreeMap::from([(
        "usage".into(),
        V::Object(std::collections::BTreeMap::from([(
            "block_on_exhausted".into(),
            V::String("no".into()),
        )])),
    )])));
    let invalid = pacing
        .quota_before_turn(
            "p1",
            "agent:a1",
            &wefton_contracts::model_ids::SeatPool::new("runtime.r", None, None, None),
            false,
            std::time::UNIX_EPOCH,
        )
        .unwrap_err();
    assert_eq!(invalid.code, ErrorCode::InvalidInput);
    assert_eq!(
        invalid.details.get("reason"),
        Some(&V::String("usage_limits_invalid".into()))
    );
    *policy.0.lock().unwrap() = Ok(V::Object(Default::default()));
    let unavailable = pacing
        .quota_before_turn(
            "p1",
            "agent:a1",
            &wefton_contracts::model_ids::SeatPool::new("runtime.r", None, None, None),
            false,
            std::time::UNIX_EPOCH,
        )
        .unwrap_err();
    assert_eq!(unavailable.code, ErrorCode::Unsupported);
    assert_eq!(unavailable.message, "unsupported");
    assert!(store.rows.lock().unwrap().is_empty());
    assert_eq!(messages.send_count(), 0);
    assert!(audit.records().is_empty());
    assert_eq!(poison.0.load(Ordering::SeqCst), 0);


    let policy_value = V::Object(std::collections::BTreeMap::from([(
        "budget".into(),
        V::Object(std::collections::BTreeMap::from([(
            "default".into(),
            V::Object(std::collections::BTreeMap::from([(
                "max_turns".into(),
                V::Number(wefton_foundation::core_error::JsonNumber::Unsigned(3)),
            )])),
        )])),
    )]));
    *policy.0.lock().unwrap() = Ok(policy_value.clone());
    let checked = wefton_usage::budget::checked_budget_limits(&policy_value).unwrap();
    let reservation_request = wefton_usage::budget::TurnReservationRequest {
        project_id: admission.project_id.clone(),
        runtime_plugin_id: admission.runtime_plugin_id.clone(),
        agent_id: admission.agent_id.clone(),
        message_id: admission.message_id.clone(),
        attempt: admission.attempt,
        now: admission.now,
    };
    let first =
        wefton_usage::budget::reserve_turn(&ledger, &reservation_request, &checked).unwrap();
    let existing = store.rows.lock().unwrap().clone();
    let held = pacing
        .admit_turn(&admission, "agent:a1", &wefton_contracts::model_ids::SeatPool::new(&admission.runtime_plugin_id, None, Some("model.m"), None), true, &admission_token::token("p1", "agent:a1"), &admission_token::lock("p1"))
        .unwrap_err();
    assert_eq!(held.code, ErrorCode::Unsupported); assert_eq!(held.message, "Budget audit relay unavailable");
    assert_eq!(*store.rows.lock().unwrap(), existing);
    assert_eq!(
        wefton_usage::budget::reserve_turn(&ledger, &reservation_request, &checked).unwrap(),
        first
    );
    let mut different = admission.clone();
    different.attempt += 1;
    let held = pacing
        .admit_turn(&different, "agent:a1", &wefton_contracts::model_ids::SeatPool::new(&different.runtime_plugin_id, None, Some("model.m"), None), true, &admission_token::token("p1", "agent:a1"), &admission_token::lock("p1"))
        .unwrap_err();
    assert_eq!(held.code, ErrorCode::Unsupported); assert_eq!(held.message, "Budget audit relay unavailable");
    assert_eq!(*store.rows.lock().unwrap(), existing);
    assert!(audit.records().is_empty());
    assert_eq!(messages.send_count(), 0);
}

struct UsageIsolation {
    context:
        std::sync::Mutex<Result<wefton_contracts::usage_records::UsageLaunchContext, WeftonError>>,
    calls: AtomicUsize,
}
impl UsageIsolation {
    fn called(&self) -> ! {
        panic!("unexpected isolation operation")
    }
}
impl wefton_feature_ports::isolation::IsolationService for UsageIsolation {
    poison_methods! {
        fn authorize_launch(&self, _request: &wefton_contracts::platform_records::BackendSpawnRequest) -> Result<wefton_feature_ports::isolation::AuthorizedLaunch, WeftonError>;
        fn prepare_mount(&self, _plan: &wefton_feature_ports::isolation::MountPlan) -> Result<wefton_feature_ports::isolation::MountPlan, WeftonError>;
        fn credential_context(&self, _project_id: &str) -> Result<wefton_contracts::usage_records::UsageLaunchContext, WeftonError>;
        fn egress_plan(&self, _project_id: &str) -> Result<wefton_feature_ports::isolation::EgressPlan, WeftonError>;
    }
    fn launch_context(
        &self,
        _: &str,
    ) -> Result<wefton_contracts::usage_records::UsageLaunchContext, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.context.lock().unwrap().clone()
    }
}

#[test]
fn scoped_usage_query_refuses_missing_launcher_without_losing_evidence() {
    use wefton_feature_ports::usage_reading::UsageRead;
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let state = status_read_fakes::FakePorts::working();
    let poison = Arc::new(Poison(AtomicUsize::new(0)));
    let context = wefton_contracts::usage_records::UsageLaunchContext {
        effective_os_identity: "user".into(),
        launch_context_ref: "context".into(),
        credential_reference: Some("opaque-credential".into()),
        access_requirements: vec!["read".into()],
    };
    let isolation = Arc::new(UsageIsolation {
        context: std::sync::Mutex::new(Ok(context.clone())),
        calls: AtomicUsize::new(0),
    });
    let read_state = Arc::new(wefton_usage::read_state::read_state(state.clone()));
    let health = Arc::new(wefton_usage::health::health_episodes(
        state.clone(),
        poison.clone(),
    ));
    let query = wefton_usage::read_query::read_query(
        isolation.clone(),
        poison.clone(),
        read_state.clone(),
        health,
    );
    let binding = status_read_fakes::binding("p1", "openai.codex", "source-a");
    let family = wefton_usage_rules::read_parse::source_families()
        .unwrap()
        .into_iter()
        .find(|entry| entry.runtime == "openai.codex")
        .unwrap();
    let now = status_read_fakes::at("2026-11-14T00:00:00.000Z");
    assert_eq!(wefton_usage::read_query::query_timeout_seconds(), 45);
    let error = wefton_usage::read_query::run_scoped_query(&query, &context, &binding, &family)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "usage_scoped_launcher_unavailable".into()
        ))
    );
    assert!(!format!("{error:?}").contains("opaque-credential"));
    assert_eq!(
        wefton_usage::read_query::collect_binding(&query, &binding, &family, now),
        Err(error)
    );
    assert_eq!(isolation.calls.load(Ordering::SeqCst), 1);
    assert!(state.store.raw_records().is_empty());
    assert_eq!(poison.0.load(Ordering::SeqCst), 0);
    let launch_error = WeftonError {
        code: ErrorCode::IoError,
        message: "context unavailable".into(),
        details: Default::default(),
    };
    *isolation.context.lock().unwrap() = Err(launch_error.clone());
    assert_eq!(
        wefton_usage::read_query::collect_binding(&query, &binding, &family, now),
        Err(launch_error)
    );
    // A failure before the program is started is recorded with time and
    // cause like any other failed attempt.
    assert!(!state.store.raw_records().is_empty());
    let snapshot = read_state.snapshot(&binding).unwrap();
    assert_eq!(
        snapshot.health.latest_attempt.status,
        wefton_contracts::usage_records::ReadAttemptStatus::Failed
    );
    assert_eq!(snapshot.health.latest_attempt.observed_at_utc, now);
    let mut wrong = binding.clone();
    wrong.runtime_or_route_id = "other".into();
    let error =
        wefton_usage::read_query::collect_binding(&query, &wrong, &family, now).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(isolation.calls.load(Ordering::SeqCst), 2);

    let receipts = Arc::new(wefton_usage::accounting::receipt_store(state.clone()));
    let budget = Arc::new(wefton_usage::budget::budget_ledger(
        state.clone(),
        poison.clone(),
        poison.clone(),
    ));
    let report = wefton_usage::report_service::report_service(
        state.clone(),
        poison.clone(),
        poison.clone(),
        poison.clone(),
        receipts,
        budget,
        Arc::new(query),
    );
    let mut request = wefton_usage::report_service::UsageRequest {
        runtime: None,
        lang: wefton_contracts::usage_check_records::Language::En,
        sandbox: None,
        project: None,
        actor: "leader".into(),
    };
    let error = wefton_usage::report_service::query_usage(&report, &request, now).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "usage_project_context_unavailable".into()
        ))
    );
    request.project = Some("p1".into());
    request.sandbox = Some("sandbox".into());
    let error = wefton_usage::report_service::query_usage(&report, &request, now).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "usage_sandbox_context_unavailable".into()
        ))
    );
    assert_eq!(
        wefton_usage::report_service::deliver_alerts(&report, "p1", &[]),
        Ok(false)
    );
    let schedule = wefton_usage::collection_schedule::collection_schedule(
        state.clone(),
        poison.clone(),
        poison.clone(),
        Arc::new(report),
    );
    let err = wefton_usage::collection_schedule::run_single_flight(
        &schedule,
        "p1",
        wefton_usage::collection_schedule::CollectionTrigger::RunnerTimer,
        true,
        "leader",
    )
    .unwrap_err();
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("usage_check_clock_unavailable".into()))
    );
    state.store.set_busy();
    let skipped = wefton_usage::collection_schedule::run_single_flight(
        &schedule,
        "p1",
        wefton_usage::collection_schedule::CollectionTrigger::RunnerTimer,
        true,
        "leader",
    )
    .unwrap();
    assert_eq!(
        skipped.skipped,
        Some(wefton_contracts::usage_check_records::CheckSkip::UsageCheckRunning)
    );
    assert_eq!(poison.0.load(Ordering::SeqCst), 0);
}

#[test]
fn blocked_window_commits_once_and_survives_reopen() {
    use wefton_feature_ports::usage::QuotaHold;
    let state = status_read_fakes::FakePorts::working();
    state.store.enable_audited();
    let mut hold = QuotaHold {
        limits: Vec::new(),
        runtime: "openai.codex".into(),
        pool: "subscription".into(),
        quota_group: wefton_contracts::usage_records::QuotaGroup {
            pool: "subscription".into(),
            model_scope: None,
        },
        window: "unknown".into(),
        exhausted: true,
        resets_at: Some(status_read_fakes::at("2026-11-14T00:00:00.000Z")),
        hint: "hold".into(),
        source: wefton_feature_ports::usage::QuotaHoldSource::Refusal,
    };
    let record = |h: &QuotaHold| {
        wefton_usage::pacing_compose::record_blocked_window(state.as_ref(), "p1", "agent:a1", h)
    };
    assert_eq!(record(&hold), Ok(true));
    let reopened = state.reopen();
    assert_eq!(
        wefton_usage::pacing_compose::record_blocked_window(
            reopened.as_ref(),
            "p1",
            "agent:a1",
            &hold
        ),
        Ok(false)
    );
    assert_eq!(reopened.store.raw_records().len(), 2);
    hold.window = "daily".into();
    assert_eq!(
        wefton_usage::pacing_compose::record_blocked_window(
            reopened.as_ref(),
            "p1",
            "agent:a1",
            &hold
        ),
        Ok(true)
    );
    assert_eq!(reopened.store.raw_records().len(), 4);
    let broken = status_read_fakes::FakePorts::working();
    assert_eq!(
        wefton_usage::pacing_compose::record_blocked_window(
            broken.as_ref(),
            "p1",
            "agent:a1",
            &hold
        )
        .unwrap_err()
        .code,
        wefton_foundation::core_error::ErrorCode::Unsupported
    );
    assert!(broken.store.raw_records().is_empty());
}

#[cfg(unix)]
#[test]
fn rt12a_muse_and_grok_command_stubs() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;
    use wefton_contracts::usage_records::UsageLaunchContext;
    use wefton_isolation::usage_source::{
        UsageSourceCommand, UsageSourcePort, launch_usage_source,
    };
    use wefton_usage_rules::read_parse::{
        ParseOutcome, parse_source_output, select_family, source_families,
    };

    struct FixturePort;
    impl UsageSourcePort for FixturePort {
        fn launch(
            &self,
            _: &UsageLaunchContext,
            command: &UsageSourceCommand<'_>,
            _: Option<&str>,
            _: Duration,
        ) -> Result<String, WeftonError> {
            let output = std::process::Command::new(command.executable)
                .args(command.args)
                .output()
                .expect("fixture command runs");
            assert!(output.status.success());
            assert!(output.stderr.is_empty());
            Ok(String::from_utf8(output.stdout).expect("fixture is UTF-8"))
        }
    }
    let launch = UsageLaunchContext {
        effective_os_identity: "fixture".into(),
        launch_context_ref: "fixture".into(),
        credential_reference: None,
        access_requirements: vec![],
    };
    let fixtures = [
        (
            "meta.muse",
            r#"{"schemaVersion":1,"window":{"usedPercent":0,"resetsAtMs":1796381270000},"weekly":{"usedPercent":0,"resetsAtMs":1796381270000}}"#,
            2,
        ),
        (
            "xai.grok",
            r#"{"status":"active","plan":"pro","period":"monthly","usedPercent":2.4038,"resetsAt":"2026-12-02T19:11:32Z","payAsYouGo":{"mode":"unlimited","usedCents":125}}"#,
            1,
        ),
    ];
    let temp = tempfile::tempdir().unwrap();
    for (index, (runtime, fixture, count)) in fixtures.into_iter().enumerate() {
        let path = temp.path().join(format!("fixture-{index}"));
        std::fs::write(&path, format!("#!/bin/sh\n[ \"$1\" = usage ] && [ \"$2\" = --json ] || exit 1\nprintf '%s\\n' '{fixture}'\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut family = select_family(&source_families().unwrap(), runtime).unwrap();
        family.command = path.to_str().unwrap().into();
        let command = UsageSourceCommand {
            executable: &family.command,
            args: &family.args,
            stdin: &family.stdin,
            until: family.until.as_deref(),
            runtime,
            digest: None,
            turn: None,
        };
        let output = launch_usage_source(&FixturePort, &launch, &command, None).unwrap();
        assert!(
            matches!(parse_source_output(&family, &output), ParseOutcome::Windows(rows) if rows.len() == count)
        );
    }
}

struct ReadyPlugins {
    entries: Vec<wefton_feature_ports::plugins::ManifestEntry>,
}

impl wefton_feature_ports::plugins::PluginService for ReadyPlugins {
    fn manifest_inventory(
        &self,
    ) -> Result<Vec<wefton_feature_ports::plugins::ManifestEntry>, WeftonError> {
        Ok(self.entries.clone())
    }
    fn approve(
        &self,
        _plugin_id: &str,
    ) -> Result<wefton_feature_ports::plugins::ManifestEntry, WeftonError> {
        panic!("unexpected plugin approve")
    }
    fn probe(
        &self,
        _plugin_id: &str,
    ) -> Result<wefton_feature_ports::plugins::ProbeReport, WeftonError> {
        panic!("unexpected plugin probe")
    }
}

fn usage_report_for(
    seats: Vec<wefton_contracts::usage_records::UsageBinding>,
    runtimes: &[&str],
    routes: &[(&str, &str)],
) -> std::sync::Arc<wefton_usage::report_service::ReportService> {
    use wefton_contracts::proto_vocab::{CapabilityLevel, PluginState};
    use wefton_contracts::usage_records::{ModeCapability, RuntimeCapabilityRecord};
    use wefton_foundation::core_error::JsonValue;
    let at = status_read_fakes::at("2026-11-14T00:00:00.000Z");
    let capabilities: Vec<RuntimeCapabilityRecord> = runtimes
        .iter()
        .map(|runtime| RuntimeCapabilityRecord {
            runtime_id: (*runtime).into(),
            runtime_version: "v".into(),
            modes: vec![ModeCapability {
                mode: "default".into(),
                capabilities: std::collections::BTreeMap::from([(
                    "usage-reading".into(),
                    CapabilityLevel::Native,
                )]),
            }],
            probed_at: at,
            evidence_refs: Vec::new(),
        })
        .collect();
    let agents = Arc::new(budget_fakes::agents_with_capabilities(
        seats,
        Some("agent-leader".into()),
        capabilities,
    ));
    let plugins = Arc::new(ReadyPlugins {
        entries: runtimes
            .iter()
            .map(|runtime| wefton_feature_ports::plugins::ManifestEntry {
                id: (*runtime).into(),
                state: PluginState::Ready,
                path: None,
                plugin_version: "v".into(),
                digest: String::new(),
                command: None,
                serve: false,
                report_tested_at: None,
                report_status: None,
                fixture: false,
                manifest: JsonValue::Null,
            })
            .collect(),
    });
    let state = status_read_fakes::FakePorts::working();
    state
        .store()
        .insert(
            "projects",
            &wefton_state_ports::store::InsertRecord {
                id: "p1".into(),
                fields: std::collections::BTreeMap::new(),
            },
        )
        .expect("seed project");
    for (provider, model) in routes {
        state
            .store()
            .insert(
                wefton_usage::api_route::PROVIDERS,
                &wefton_state_ports::store::InsertRecord {
                    id: (*provider).into(),
                    fields: std::collections::BTreeMap::from([(
                        "model".to_owned(),
                        wefton_foundation::core_error::JsonValue::String((*model).into()),
                    )]),
                },
            )
            .expect("seed api route");
    }
    let poison = Arc::new(Poison(AtomicUsize::new(0)));
    let context = wefton_contracts::usage_records::UsageLaunchContext {
        effective_os_identity: "user".into(),
        launch_context_ref: "context".into(),
        credential_reference: None,
        access_requirements: vec!["read".into()],
    };
    let isolation = Arc::new(UsageIsolation {
        context: std::sync::Mutex::new(Ok(context)),
        calls: AtomicUsize::new(0),
    });
    let read_state = Arc::new(wefton_usage::read_state::read_state(state.clone()));
    let health = Arc::new(wefton_usage::health::health_episodes(
        state.clone(),
        agents.clone(),
    ));
    let query = Arc::new(wefton_usage::read_query::read_query(
        isolation,
        poison.clone(),
        read_state,
        health,
    ));
    std::sync::Arc::new(wefton_usage::report_service::report_service(
        state.clone(),
        agents,
        poison.clone(),
        plugins,
        Arc::new(wefton_usage::accounting::receipt_store(state.clone())),
        Arc::new(wefton_usage::budget::budget_ledger(
            state.clone(),
            poison.clone(),
            poison.clone(),
        )),
        query,
    ))
}

fn usage_request(runtime: Option<&str>) -> wefton_usage::report_service::UsageRequest {
    wefton_usage::report_service::UsageRequest {
        runtime: runtime.map(str::to_owned),
        lang: wefton_contracts::usage_check_records::Language::En,
        sandbox: None,
        project: Some("p1".into()),
        actor: "human:review".into(),
    }
}

#[test]
fn usage_answers_once_per_setup_runtime_whatever_the_seats() {
    // Usage belongs to the sign-in of a runtime: a leader and two
    // workers of one runtime get one answer for it, and the same
    // runtime answers with no seat at all. Seats play no part.
    use wefton_contracts::usage_records::PoolModelAssociation;
    let mut leader = status_read_fakes::binding("p1", "meta.muse", "source-a");
    leader.agent_id = Some("agent-leader".into());
    leader.pool_model_associations = vec![PoolModelAssociation {
        pool: "default".into(),
        model_scope: Some("m-leader".into()),
    }];
    let mut worker_a = status_read_fakes::binding("p1", "meta.muse", "source-a");
    worker_a.agent_id = Some("agent-w1".into());
    let mut worker_b = status_read_fakes::binding("p1", "meta.muse", "source-b");
    worker_b.agent_id = Some("agent-w2".into());
    let now = status_read_fakes::at("2026-11-14T00:00:00.000Z");
    for seats in [vec![leader, worker_a, worker_b], Vec::new()] {
        let report = usage_report_for(seats, &["meta.muse"], &[]);
        let snapshots =
            wefton_usage::report_service::query_usage(&report, &usage_request(None), now)
                .expect("usage answers");
        assert_eq!(snapshots.len(), 1, "one answer for the runtime");
        assert_eq!(snapshots[0].binding.runtime_or_route_id, "meta.muse");
        assert_eq!(
            snapshots[0].binding.opaque_source_binding,
            "meta.muse:signin"
        );
        assert!(snapshots[0].binding.agent_id.is_none());
    }
}

#[test]
fn usage_answers_each_setup_runtime_and_names_what_is_not_setup() {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let now = status_read_fakes::at("2026-11-14T00:00:00.000Z");
    let report = usage_report_for(Vec::new(), &["meta.muse", "openai.codex"], &[]);
    let snapshots = wefton_usage::report_service::query_usage(&report, &usage_request(None), now)
        .expect("usage answers");
    let mut runtimes: Vec<&str> = snapshots
        .iter()
        .map(|snapshot| snapshot.binding.runtime_or_route_id.as_str())
        .collect();
    runtimes.sort_unstable();
    assert_eq!(runtimes, ["meta.muse", "openai.codex"]);
    let snapshots =
        wefton_usage::report_service::query_usage(&report, &usage_request(Some("meta.muse")), now)
            .expect("filtered");
    assert_eq!(snapshots.len(), 1, "the filter keeps its runtime");
    assert_eq!(snapshots[0].binding.runtime_or_route_id, "meta.muse");
    let error = wefton_usage::report_service::query_usage(
        &report,
        &usage_request(Some("other.runtime")),
        now,
    )
    .unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("usage_runtime_not_setup".into()))
    );
    assert_eq!(
        error.details.get("runtime"),
        Some(&JsonValue::String("other.runtime".into()))
    );
    let empty = usage_report_for(Vec::new(), &[], &[]);
    let error =
        wefton_usage::report_service::query_usage(&empty, &usage_request(None), now).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("usage_no_runtime_setup".into()))
    );
    let mut missing = usage_request(None);
    missing.project = Some("missing".into());
    let error = wefton_usage::report_service::query_usage(&report, &missing, now).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.message, "project not found");
}

#[test]
fn usage_between_turns_records_the_asked_failure_then_holds_its_pause() {
    // No authorization, no launcher: the ask still records its failure
    // with time and cause; the next ask inside the pause reuses the
    // stored answer, and the one after the pause asks again.
    use wefton_contracts::usage_records::ReadAttemptStatus;
    let now = status_read_fakes::at("2026-11-14T00:00:00.000Z");
    let report = usage_report_for(Vec::new(), &["google.agy"], &[]);
    let first = wefton_usage::report_service::query_usage(&report, &usage_request(None), now)
        .expect("usage answers");
    assert_eq!(first.len(), 1);
    assert_eq!(
        first[0].health.latest_attempt.status,
        ReadAttemptStatus::Failed
    );
    let reason = first[0].health.latest_attempt.reason.as_deref().unwrap();
    assert!(reason.contains("launcher_unavailable"), "{reason}");
    assert_eq!(first[0].attempts.len(), 1);
    let second = wefton_usage::report_service::query_usage(&report, &usage_request(None), now)
        .expect("usage answers inside the pause");
    assert_eq!(second[0].attempts.len(), 1);
    let later = now + std::time::Duration::from_secs(61);
    let third = wefton_usage::report_service::query_usage(&report, &usage_request(None), later)
        .expect("usage asks again after the pause");
    assert_eq!(third[0].attempts.len(), 2);
}

#[test]
fn usage_pi_answers_the_limits_of_the_persons_api_routes() {
    // pi has no sign-in and no usage source: one day window per API
    // route with today against its limit; no routes names the cause.
    use wefton_contracts::usage_records::ReadAttemptStatus;
    let now = status_read_fakes::at("2026-11-14T00:00:00.000Z");
    let report = usage_report_for(Vec::new(), &["pi.pi"], &[("openrouter", "x/model")]);
    let snapshots = wefton_usage::report_service::query_usage(&report, &usage_request(None), now)
        .expect("pi answers");
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].binding.runtime_or_route_id, "pi.pi");
    assert_eq!(snapshots[0].readings.len(), 1);
    let reading = &snapshots[0].readings[0];
    assert_eq!(reading.quota.pool, "openrouter");
    assert_eq!(reading.quota.window, "day");
    assert_eq!(reading.used_percent, Some(0.0));
    assert_eq!(reading.remaining_percent, Some(100.0));
    assert!(reading.reset_at_utc.is_some());
    assert_eq!(
        snapshots[0].health.latest_attempt.status,
        ReadAttemptStatus::Success
    );
    let bare = usage_report_for(Vec::new(), &["pi.pi"], &[]);
    let snapshots = wefton_usage::report_service::query_usage(&bare, &usage_request(None), now)
        .expect("pi answers without routes");
    assert_eq!(snapshots.len(), 1);
    assert!(snapshots[0].readings.is_empty());
    assert_eq!(
        snapshots[0].health.latest_attempt.reason.as_deref(),
        Some("api_route_not_configured")
    );
}
