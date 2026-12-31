use std::sync::Arc;
use wefton_feature_ports::compose::{BoundService, bind_service, service_handles};
use wefton_feature_ports::sessions::{
    AskHandle, AskRequest, AskStatus, FinalizeOutcome, PromptAssembly, RunDuration, RunListRow,
    RunRecord, RunStatus, SessionCommand, SessionService,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

#[path = "u_n01_graph_owner_support/mod.rs"]
pub mod compose_fixture_support;

fn finish_open(
    graph: &mut wefton_feature_ports::compose::ServiceGraph,
    handles: &wefton_feature_ports::compose::ServiceHandles,
) {
    let owner = compose_fixture_support::owner();
    for (slot, service) in compose_fixture_support::bindings(&owner) {
        if let Err(error) = wefton_feature_ports::compose::bound_service(handles, slot) {
            assert_eq!(error.code, ErrorCode::NotFound);
            wefton_feature_ports::compose::bind_service(handles, service).expect("bind filler");
        }
    }
    wefton_feature_ports::compose::open_service_graph(graph, &compose_fixture_support::deadline())
        .expect("open graph");
}

type R<T> = Result<T, WeftonError>;

fn record() -> RunRecord {
    RunRecord {
        model: None,
        effort: None,
        run_id: "run_1".into(),
        project_id: Some("project_1".into()),
        agent_id: "agent_1".into(),
        status: RunStatus::Running,
        started_at: Some(std::time::UNIX_EPOCH),
        last_activity_at: None,
        last_event: None,
        failure_summary: None,
        ended_at: None,
        exit_code: None,
        held: false,
        held_reason: None,
        request_message_id: Some("msg_1".into()),
        reply_message_id: None,
        reply: None,
        reply_type: None,
        task_status: None,
        older_reply: false,
        pid: Some(42),
        log_path: None,
        reason_code: None,
        next_step: None,
        withdrawal_reason: None,
        message: None,
        details: JsonValue::Null,
    }
}

struct Fake;
macro_rules! unused_methods {
    ($(fn $name:ident($($arg:ident: $ty:ty),*) -> $ret:ty;)*) => {
        $(fn $name(&self, $($arg: $ty),*) -> $ret { panic!("unexpected method") })*
    };
}
impl SessionService for Fake {
    unused_methods! {
        fn session_command(_c: &SessionCommand) -> R<()>;
        fn start_turn(_r: &wefton_contracts::turn_contract::TurnRequest, _e: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent)) -> R<wefton_contracts::turn_contract::TurnResult>;
        fn cancel_turn(_r: &wefton_contracts::turn_contract::CancellationRequest) -> R<wefton_contracts::turn_contract::CloseResult>;
        fn close_session(_r: &wefton_contracts::turn_contract::CloseRequest) -> R<wefton_contracts::turn_contract::CloseResult>;
        fn assemble_prompt(_s: &str) -> R<PromptAssembly>;
        fn claim_work(_i: &wefton_contracts::platform_tree_records::WorkIdentity) -> R<wefton_contracts::platform_tree_records::WorkClaimResult>;
        fn latest_event(_p: &str) -> R<wefton_contracts::usage_outcome_records::UsageLifecycleEvent>;
        fn run_durations(_p: &str, _r: &[String]) -> R<Vec<RunDuration>>;
        fn ask_agent(_r: &AskRequest) -> R<AskHandle>;
        fn begin_ask(_r: &AskRequest) -> R<AskHandle>;
        fn wait_run(_r: &str, _t: std::time::Duration) -> R<RunRecord>;
        fn agent_runs(_a: Option<&str>, _p: Option<&str>, _f: Option<&str>, _actor: Option<&str>, _force: bool, _reason: Option<&str>) -> R<Vec<RunListRow>>;
        fn request_status(_p: &str, _r: &str) -> R<JsonValue>;
        fn stop_session(_a: &str, _actor: &str, _p: Option<&str>, _g: Option<std::time::Duration>, _force: bool) -> R<JsonValue>;
        fn runner_status(_p: &str, _actor: &str) -> R<JsonValue>;
    }
    fn run_status(&self, run_id: &str) -> R<RunRecord> {
        assert_eq!(run_id, "run_1");
        Ok(record())
    }
}

#[test]
fn all_status_variants_exist() {
    let runs = [
        RunStatus::Running,
        RunStatus::Done,
        RunStatus::Failed,
        RunStatus::Skipped,
    ];
    let asks = [
        AskStatus::Running,
        AskStatus::Done,
        AskStatus::Skipped,
        AskStatus::OlderReply,
    ];
    assert_eq!(runs.len(), 4);
    assert_eq!(asks.len(), 4);
}

#[test]
fn finalize_outcomes_belong_to_each_row() {
    let error = WeftonError {
        code: ErrorCode::IoError,
        message: "failed".into(),
        details: Default::default(),
    };
    let rows: Vec<_> = [
        FinalizeOutcome::NotRequested,
        FinalizeOutcome::Finalized,
        FinalizeOutcome::AlreadyFinal,
        FinalizeOutcome::Failed(error.clone()),
    ]
    .into_iter()
    .map(|finalize| RunListRow {
        run: record(),
        finalize,
    })
    .collect();
    assert_eq!(rows[0].finalize, FinalizeOutcome::NotRequested);
    assert_eq!(rows[1].finalize, FinalizeOutcome::Finalized);
    assert_eq!(rows[2].finalize, FinalizeOutcome::AlreadyFinal);
    assert_eq!(rows[3].finalize, FinalizeOutcome::Failed(error));
}

#[test]
fn typed_record_passes_unchanged_through_weak_handles() {
    let mut graph_for_handles_1 =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph_for_handles_1);
    assert!(bind_service(&handles, BoundService::Sessions(Arc::new(Fake))).is_ok());
    finish_open(&mut graph_for_handles_1, &handles);
    assert_eq!(handles.run_status("run_1"), Ok(record()));
}
