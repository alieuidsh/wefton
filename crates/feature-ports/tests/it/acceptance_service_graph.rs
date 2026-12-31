#[path = "u_n01_graph_owner_support/mod.rs"]
pub mod graph_fixtures;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wefton_contracts::usage_records as ur;
use wefton_feature_ports::compose::{
    BoundService, ServiceHandles, ServiceSlot, bind_service, bound_service, service_handles,
};
use wefton_feature_ports::{
    batch_check as bc, intake as it, maintenance as mt, model_choice as mc, model_tuning as mtn,
    skills as sk,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

type R<T> = Result<T, WeftonError>;

fn mock_err(tr: &str, method: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: format!("mock {tr}::{method}"),
        details: BTreeMap::new(),
    }
}

macro_rules! mock_impl {
    ($ty:ty, $tr:path, $name:literal, $s:ident; $( fn $m:ident($($a:ident : $t:ty),*) -> $r:ty $(=> $body:block)?; )*) => {
        impl $tr for $ty {
            $( fn $m(&$s $(, $a: $t)*) -> $r { mock_impl!(@body $name, $m $(, $body)?) } )*
        }
    };
    (@body $name:literal, $m:ident) => { Err(mock_err($name, stringify!($m))) };
    (@body $name:literal, $m:ident, $body:block) => { $body };
}

fn err_of<T>(r: R<T>) -> WeftonError {
    r.err().unwrap_or_else(|| panic!("expected an Err, got Ok"))
}

fn bind_ok(h: &ServiceHandles, b: BoundService) {
    assert!(matches!(bind_service(h, b), Ok(())));
}

fn call_context() -> sk::SkillCallContext {
    sk::SkillCallContext {
        principal: "human:a".to_string(),
        scope: sk::SkillScope::Project("p-1".to_string()),
        deadline: std::time::UNIX_EPOCH,
        cancel_ref: "c-1".to_string(),
    }
}

#[derive(Default)]
struct GraphForwarderFake {
    calls: Mutex<Vec<String>>,
}

impl GraphForwarderFake {
    fn record(&self, request: String) {
        self.calls.lock().expect("record request").push(request);
    }
}

mock_impl! { GraphForwarderFake, sk::SkillService, "SkillService", self;
    fn approved_versions(_context: &sk::SkillCallContext) -> R<Vec<sk::ApprovedContentVersion>> => {
        self.record(format!("Skills:{}", _context.principal));
        Err(mock_err("SkillService", "approved_versions"))
    };
    fn route(_request: &sk::RouteRequest) -> R<sk::RouteResult>;
    fn read(_request: &sk::ReadRequest) -> R<sk::SkillPage>;
    fn datasets(_context: &sk::SkillCallContext) -> R<Vec<sk::SkillDataset>>;
    fn package(_context: &sk::SkillCallContext, _skill_id: &str) -> R<sk::SkillPackage>;
}
mock_impl! { GraphForwarderFake, mt::MaintenanceService, "MaintenanceService", self;
    fn diagnostics(_project_id: &str) -> R<mt::DiagnosticReport>;
    fn cleanup(_request: &mt::CleanupRequest) -> R<mt::DiagnosticReport>;
    fn schedule_maintenance(_project_id: &str) -> R<mt::ScheduledMaintenance>;
    fn read_setup_sandbox(
        _data_dir: Option<&std::path::Path>,
        _cwd: &std::path::Path,
        _explicit: Option<&str>
    ) -> R<Option<JsonValue>>;
    fn retention_sweep(_project_id: &str) -> R<mt::DiagnosticReport> => {
        self.record(format!("Maintenance:{_project_id}"));
        Err(mock_err("MaintenanceService", "retention_sweep"))
    };
}
mock_impl! { GraphForwarderFake, it::IntakeService, "IntakeService", self;
    fn intake_decision(_candidate_id: &str) -> R<it::IntakeDecision> => {
        self.record(format!("Intake:{_candidate_id}"));
        Err(mock_err("IntakeService", "intake_decision"))
    };
    fn server_catalog(_project_id: &str) -> R<Vec<it::ServerCatalogEntry>>;
    fn open_authorized_service(_decision: &it::IntakeDecision) -> R<it::AuthorizedService>;
    fn propose(_project_id: &str, _actor: &str, _proposal: &it::IntakeProposal) -> R<JsonValue>;
    fn decide(
        _kind: it::IntakeKind,
        _id: &str,
        _principal: &str,
        _decision: it::IntakeState,
        _rationale: Option<&str>
    ) -> R<JsonValue>;
    fn revoke(
        _kind: it::IntakeKind,
        _id: &str,
        _principal: &str,
        _rationale: Option<&str>
    ) -> R<JsonValue>;
    fn replay(_kind: it::IntakeKind, _project_id: &str, _actor: &str) -> R<JsonValue>;
    fn list(_kind: it::IntakeKind, _project_id: &str) -> R<JsonValue>;
    fn issue_agent_token(_project_id: &str, _agent_id: &str, _ttl_seconds: u64) -> R<String>;
}
mock_impl! { GraphForwarderFake, mc::TierSource, "TierSource", self;
    fn tiers(_project_id: &str, _actor: &str) -> R<mc::TierProjection> => {
        self.record(format!("Tiers:{_project_id}:{_actor}"));
        Err(mock_err("TierSource", "tiers"))
    };
}
mock_impl! { GraphForwarderFake, mc::ChoiceSource, "ChoiceSource", self;
    fn select(
        _request: &mc::ChoiceRequest,
        _tiers: &mc::TierProjection,
        _capability: &[ur::RuntimeCapabilityRecord],
        _gates: &[mc::Gate],
        _override: Option<&mc::TaskModelOverride>
    ) -> R<mc::ChoiceSelection>;
    fn admitted_choices(
        _project_id: &str,
        _selector: &mc::ChoiceSelector,
        _actor: &str
    ) -> R<Vec<mc::AdmittedChoice>> => {
        self.record(format!("Choices:{_project_id}:{_selector:?}:{_actor}"));
        Err(mock_err("ChoiceSource", "admitted_choices"))
    };
}
mock_impl! { GraphForwarderFake, bc::BatchCheckSource, "BatchCheckSource", self;
    fn evaluate(
        _plan: &mc::BatchPlan,
        _frozen_inputs: &bc::FrozenBatchInputs
    ) -> R<bc::BatchCheck> => {
        self.record(format!("BatchCheck:{}:{}", _plan.plan_id, _frozen_inputs.evaluation_id));
        Err(mock_err("BatchCheckSource", "evaluate"))
    };
}
mock_impl! { GraphForwarderFake, mtn::TuningSource, "TuningSource", self;
    fn view(
        _project_id: &str,
        _role: Option<mtn::TuningRole>,
        _tier: Option<mc::Tier>,
        _actor: &str
    ) -> R<mtn::TuningView> => {
        self.record(format!("Tuning:{_project_id}:{_role:?}:{_tier:?}:{_actor}"));
        Err(mock_err("TuningSource", "view"))
    };
    fn pick(_request: &mtn::PickRequest) -> R<mtn::TuningDecision>;
    fn pin(_request: &mtn::PinRequest) -> R<mtn::TuningMutationResult>;
    fn cap(_request: &mtn::CapRequest) -> R<mtn::TuningMutationResult>;
}

fn exact_graph_error(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: BTreeMap::from([("reason".to_string(), JsonValue::String(reason.to_string()))]),
    }
}

fn expected_closed_graph() -> WeftonError {
    exact_graph_error(
        ErrorCode::Forbidden,
        "service graph is closed",
        "service_graph_closed",
    )
}

#[test]
fn service_graph_zero_capacity_is_invalid() {
    assert_eq!(
        err_of(wefton_feature_ports::compose::service_graph(0)),
        exact_graph_error(
            ErrorCode::InvalidInput,
            "service graph cleanup budget is invalid",
            "service_graph_cleanup_budget_invalid",
        ),
    );
}

#[test]
fn handles_after_graph_drop_are_closed() {
    let graph = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph);
    let fake = Arc::new(GraphForwarderFake::default());
    bind_ok(&handles, BoundService::Skills(fake.clone()));
    drop(graph);
    assert_eq!(
        err_of(sk::SkillService::approved_versions(
            &handles,
            &call_context()
        )),
        expected_closed_graph(),
    );
    assert_eq!(
        err_of(bind_service(&handles, BoundService::Skills(fake.clone()))),
        expected_closed_graph(),
    );
    assert_eq!(
        err_of(bound_service(&handles, ServiceSlot::Skills)),
        expected_closed_graph(),
    );
    assert!(fake.calls.lock().expect("recorded calls").is_empty());
}

#[test]
fn live_graph_forwards_and_refuses_as_before() {
    let mut graph = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph);
    let first = Arc::new(GraphForwarderFake::default());
    let second = Arc::new(GraphForwarderFake::default());
    bind_ok(&handles, BoundService::Skills(first.clone()));
    assert_eq!(
        err_of(sk::SkillService::approved_versions(
            &handles,
            &call_context()
        )),
        exact_graph_error(
            ErrorCode::Forbidden,
            "service graph recovery is incomplete",
            "service_graph_not_ready",
        ),
    );
    let siblings = graph_fixtures::owner();
    let bindings = graph_fixtures::bindings(&siblings);
    assert_eq!(bindings.len(), 28, "all graph slots");
    for (slot, service) in bindings {
        if slot != ServiceSlot::Skills {
            bind_ok(&handles, service);
        }
    }
    graph_fixtures::open_service_graph(&mut graph, &graph_fixtures::deadline()).unwrap();
    assert_eq!(
        err_of(sk::SkillService::approved_versions(
            &handles,
            &call_context()
        )),
        mock_err("SkillService", "approved_versions"),
    );
    assert_eq!(
        *first.calls.lock().expect("first calls"),
        vec!["Skills:human:a".to_string()],
    );
    assert_eq!(
        err_of(bind_service(&handles, BoundService::Skills(second.clone()))),
        WeftonError {
            code: ErrorCode::Conflict,
            message: "service slot Skills is already bound".to_string(),
            details: BTreeMap::new(),
        },
    );
    assert!(second.calls.lock().expect("second calls").is_empty());
}

#[test]
fn new_forwarders_reach_their_slots() {
    let fake = Arc::new(GraphForwarderFake::default());
    let context = call_context();
    let selector = mc::ChoiceSelector::Task("task-choice".to_string());
    let plan = mc::BatchPlan {
        version: 1,
        plan_id: "plan-batch".to_string(),
        revision: 7,
        project_id: "project-batch".to_string(),
        policy_revision: 3,
        registry_revision: "registry-batch".to_string(),
        created_at: std::time::UNIX_EPOCH,
        content_hash: "hash-batch".to_string(),
        tasks: Vec::new(),
        outside_work_assumption: "fixture".to_string(),
        assumptions: Vec::new(),
    };
    let frozen = bc::FrozenBatchInputs {
        evaluation_id: "evaluation-batch".to_string(),
        readings: Vec::new(),
        health: Vec::new(),
        forecasts: Vec::new(),
        digests: Vec::new(),
        pacing: Vec::new(),
        unused: Vec::new(),
        eligibility: ur::EligibilitySnapshot {
            project_id: "project-batch".to_string(),
            evaluated_bindings: Vec::new(),
            readiness: Vec::new(),
            eligible_agents: None,
            eligible_queued_task_ids: None,
            eligible_queued_task_count: None,
            evaluation_id: "evaluation-batch".to_string(),
            observed_at_utc: std::time::UNIX_EPOCH,
            unknown: true,
            reasons: Vec::new(),
        },
    };
    macro_rules! route {
        ($variant:ident, $handles:ident, $call:expr, $trait:literal, $method:literal) => {{
            let mut graph = wefton_feature_ports::compose::service_graph(1).expect("test graph");
            let $handles = service_handles(&graph);
            assert_eq!(
                err_of($call),
                WeftonError {
                    code: ErrorCode::NotFound,
                    message: format!("service slot {} is not bound", stringify!($variant)),
                    details: BTreeMap::new(),
                },
            );
            bind_ok(&$handles, BoundService::$variant(fake.clone()));
            let siblings = graph_fixtures::owner();
            let bindings = graph_fixtures::bindings(&siblings);
            assert_eq!(bindings.len(), 28, "all graph slots");
            for (slot, service) in bindings {
                if slot != ServiceSlot::$variant {
                    bind_ok(&$handles, service);
                }
            }
            graph_fixtures::open_service_graph(&mut graph, &graph_fixtures::deadline()).unwrap();
            assert_eq!(err_of($call), mock_err($trait, $method));
        }};
    }
    route!(
        Skills,
        handles,
        sk::SkillService::approved_versions(&handles, &context),
        "SkillService",
        "approved_versions"
    );
    route!(
        Maintenance,
        handles,
        mt::MaintenanceService::retention_sweep(&handles, "project-maintenance"),
        "MaintenanceService",
        "retention_sweep"
    );
    route!(
        Intake,
        handles,
        it::IntakeService::intake_decision(&handles, "candidate-intake"),
        "IntakeService",
        "intake_decision"
    );
    route!(
        Tiers,
        handles,
        mc::TierSource::tiers(&handles, "project-tiers", "actor-tiers"),
        "TierSource",
        "tiers"
    );
    route!(
        Choices,
        handles,
        mc::ChoiceSource::admitted_choices(&handles, "project-choice", &selector, "actor-choice"),
        "ChoiceSource",
        "admitted_choices"
    );
    route!(
        BatchCheck,
        handles,
        bc::BatchCheckSource::evaluate(&handles, &plan, &frozen),
        "BatchCheckSource",
        "evaluate"
    );
    route!(
        Tuning,
        handles,
        mtn::TuningSource::view(&handles, "project-tuning", None, None, "actor-tuning"),
        "TuningSource",
        "view"
    );
    assert_eq!(
        *fake.calls.lock().expect("recorded requests"),
        vec![
            format!("Skills:{}", context.principal),
            "Maintenance:project-maintenance".to_string(),
            "Intake:candidate-intake".to_string(),
            "Tiers:project-tiers:actor-tiers".to_string(),
            format!("Choices:project-choice:{selector:?}:actor-choice"),
            "BatchCheck:plan-batch:evaluation-batch".to_string(),
            "Tuning:project-tuning:None:None:actor-tuning".to_string(),
        ],
    );
}
