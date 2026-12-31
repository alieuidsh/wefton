use std::sync::Arc;

struct PoisonState;
impl wefton_state_ports::store::StatePorts for PoisonState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        panic!("unexpected sibling call")
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        panic!("unexpected sibling call")
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        panic!("unexpected sibling call")
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        panic!("unexpected sibling call")
    }
    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, wefton_foundation::core_error::WeftonError>
    {
        panic!("unexpected sibling call")
    }
}
struct PoisonAgents;
impl wefton_feature_ports::agents::AgentService for PoisonAgents {
    fn roster(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_feature_ports::agents::AgentRosterEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected sibling call")
    }
    fn current_leader(
        &self,
        _project_id: &str,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        panic!("unexpected sibling call")
    }
    fn admitted_work(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_feature_ports::agents::AdmittedWorkSummary>,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected sibling call")
    }
    fn bindings(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_contracts::usage_records::UsageBinding>,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected sibling call")
    }
    fn capabilities(
        &self,
        _runtime_id: &str,
    ) -> Result<
        Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected sibling call")
    }
    fn wait_agent_lock(
        &self,
        _request: &wefton_feature_ports::agents::AgentLockRequest,
        _wait: std::time::Duration,
    ) -> Result<
        Box<dyn wefton_feature_ports::agents::AgentLockHandle>,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected sibling call")
    }
    fn get_agent(
        &self,
        _agent_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        panic!("unexpected sibling call")
    }
    fn resolve_agent_id(
        &self,
        _reference: &str,
        _project_id: Option<&str>,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        panic!("unexpected sibling call")
    }
    fn list_agent_rows(
        &self,
        _project_id: &str,
        _status: Option<&str>,
        _role: Option<&str>,
        _all: bool,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected sibling call")
    }
    fn spawn_agent(
        &self,
        _request: &wefton_feature_ports::agents::SpawnRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        panic!("unexpected sibling call")
    }
    fn retire_agent(
        &self,
        _request: &wefton_feature_ports::agents::RetireRequest,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected sibling call")
    }
    fn get_agent_refs(
        &self,
        _agent_id: &str,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected sibling call")
    }
    fn inspect_agent(
        &self,
        _agent_id: &str,
        _limit: u32,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        panic!("unexpected sibling call")
    }
    fn leader_status(
        &self,
        _project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        panic!("unexpected sibling call")
    }
    fn transfer_leadership(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        panic!("unexpected sibling call")
    }
    fn insights_for(
        &self,
        _project_id: &str,
        _actor: &str,
        _since: Option<&str>,
        _group_by: &[String],
        _min_sample: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        panic!("unexpected sibling call")
    }
    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        panic!("unexpected sibling call")
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        panic!("unexpected sibling call")
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        panic!("unexpected sibling call")
    }
    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: std::time::Duration,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        panic!("unexpected sibling call")
    }
    fn agent_runs(
        &self,
        _agent: Option<&str>,
        _project_id: Option<&str>,
        _finalize: Option<&str>,
        _actor: Option<&str>,
        _force: bool,
        _reason: Option<&str>,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected sibling call")
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        panic!("unexpected sibling call")
    }
    fn runner_status(
        &self,
        _project_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        panic!("unexpected sibling call")
    }
    fn active_worktree_count(
        &self,
        _project_id: &str,
    ) -> Result<usize, wefton_foundation::core_error::WeftonError> {
        panic!("unexpected sibling call")
    }
}
struct PoisonTokens;
impl wefton_feature_ports::usage_reading::TokenSource for PoisonTokens {
    fn snapshot(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_contracts::usage_records::TokenSnapshot,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected query call")
    }
}
struct PoisonClock;
impl wefton_execution_ports::clock::ClockPort for PoisonClock {
    fn now(&self) -> std::time::SystemTime {
        panic!("unexpected clock read")
    }
    fn sleep(&self, _ms: u64) {
        panic!("unexpected sleep")
    }
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::ClockReconcileResult,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected clock reconciliation")
    }
    fn elapsed_origin(&self) -> Box<dyn Fn() -> std::time::Duration + Send + Sync> {
        panic!("unexpected clock read")
    }
}

fn retention_counts() -> ([usize; 4], [usize; 4], [usize; 4]) {
    let state = Arc::new(PoisonState);
    let agents = Arc::new(PoisonAgents);
    let tokens = Arc::new(PoisonTokens);
    let clock = Arc::new(PoisonClock);
    let query =
        wefton_messages::msg_query::message_query(state.clone(), agents.clone(), tokens.clone());
    let counts = || {
        [
            Arc::strong_count(&state),
            Arc::strong_count(&agents),
            Arc::strong_count(&tokens),
            Arc::strong_count(&clock),
        ]
    };
    let before = counts();
    let waiter = wefton_messages::wait_events::event_waiter(
        state.clone(),
        agents.clone(),
        query,
        clock.clone(),
    );
    let during = counts();
    drop(waiter);
    (before, during, counts())
}

#[test]
fn waiter_supplied_table() {
    struct Case {
        name: &'static str,
        expect: &'static str,
    }
    const CASES: &[Case] = &[
        Case {
            name: "waiter_state_supplied",
            expect: "state retained without calls",
        },
        Case {
            name: "waiter_agents_supplied",
            expect: "agents retained without calls",
        },
        Case {
            name: "waiter_query_supplied",
            expect: "query retained without calls",
        },
        Case {
            name: "waiter_clock_supplied",
            expect: "same clock retained without reads",
        },
    ];
    crate::check_cases(
        CASES,
        |case| case.name,
        |case| {
            let (before, during, after) = retention_counts();
            assert!(
                before == [2, 2, 2, 1] && during == [3, 3, 2, 2] && after == [1, 1, 1, 1],
                "case {}: {}",
                case.name,
                case.expect
            );
        },
    );
}
