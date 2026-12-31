//! The books of check runs. A check is a launch like a turn: its limits are
//! resolved here from the request's own project and space, by the resolver a
//! turn uses; the same value goes to the backend and into the launch row;
//! and the row is closed with what the kernel said at the check's end.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use wefton_execution_ports::isolation_backend::{
    CheckExecutionRequest, CheckExecutionResult, CheckOutputCallback, CheckScopeBudget,
    IsolationBackend,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_isolation_rules::space_budget::SpaceBudget;
use wefton_state_ports::store::StatePorts;

/// The check backend: resolves limits and keeps the books around the real
/// backend's check run. Every other call forwards unchanged.
pub(crate) struct CheckBooksBackend {
    inner: Arc<dyn IsolationBackend>,
    state: Arc<dyn StatePorts>,
    /// Checks of a leader's batch: there is no space of their own.
    batch: bool,
    data_dir: std::path::PathBuf,
}

impl CheckBooksBackend {
    pub(crate) fn new(
        inner: Arc<dyn IsolationBackend>,
        state: Arc<dyn StatePorts>,
        batch: bool,
        data_dir: std::path::PathBuf,
    ) -> Self {
        Self {
            inner,
            state,
            batch,
            data_dir,
        }
    }

    /// The budget of one check run, from the same settings as a turn of that
    /// project and space. A leader's checks (and batch checks) take the
    /// project's worker limits. Settings that cannot be read refuse the
    /// check; nothing falls back to built-in values in silence.
    pub(crate) fn budget(
        &self,
        project_id: &str,
        space_id: &str,
    ) -> Result<(SpaceBudget, String), WeftonError> {
        let project = self
            .state
            .store()
            .get("projects", project_id)?
            .ok_or_else(|| no_limits("the project of the check was not found"))?;
        let Some(JsonValue::Object(policy)) = project.fields.get("policy") else {
            return Err(no_limits("the project has no readable settings"));
        };
        let stored_limits = policy.get("limits").cloned().unwrap_or(JsonValue::Null);
        let sandbox = match policy.get("sandbox") {
            Some(sandbox) => wefton_isolation_rules::iso_policy::normalize_sandbox(sandbox)?,
            None => None,
        };
        let row = self
            .state
            .project_store(project_id)?
            .get("agents", space_id)?;
        let (role, leader_check) = match &row {
            Some(row) => match row.fields.get("role") {
                Some(JsonValue::String(role)) if role == "leader" => ("worker", true),
                Some(JsonValue::String(role)) if !role.is_empty() => (role.as_str(), false),
                _ => ("worker", false),
            },
            None if self.batch => ("worker", true),
            None => return Err(no_limits("the space of the check was not found")),
        };
        if self.batch || leader_check {
            let budget = wefton_isolation_rules::space_budget::resolve_leader_check(
                &stored_limits,
                sandbox.as_ref(),
                &wefton_isolation_rules::space_budget::HostCaps::linux(),
            )?;
            return Ok((budget, "worker".into()));
        }
        let check_role = role;
        // A check reads the `check` CPU key; a reviewer's check may build,
        // so it resolves the worker's memory default like a review.
        let review_builds = matches!(check_role, "reviewer" | "dispatcher");
        let budget = wefton_isolation_rules::space_budget::resolve_with(
            &stored_limits,
            sandbox.as_ref(),
            check_role,
            &wefton_isolation_rules::space_budget::HostCaps::linux(),
            &wefton_isolation_rules::space_budget::ResolveOpts {
                review_builds,
                is_check: true,
            },
        )?;
        Ok((budget, check_role.to_string()))
    }
}

/// The enforced limits of one check run: the check's own ask where the
/// person set it, the project budget otherwise, and never above the
/// budget. A value above the budget is clamped down; the enforced value
/// is echoed back with the run, so the clamp is never hidden. Each value
/// also records which setting raises it: the check's own definition, or
/// the project's budget. Raising the named setting is the only change
/// that raises the enforced value, so the comparison is strict: asking
/// exactly the budget binds on the budget.
pub(crate) fn effective(
    budget: &SpaceBudget,
    asked: &wefton_execution_ports::isolation_backend::CheckLimitsRequest,
    deadline_ms: u64,
    role: &str,
    data_dir: &std::path::Path,
) -> CheckScopeBudget {
    use wefton_execution_ports::isolation_backend::{CheckLimitRaise, CheckLimitRaises};
    use wefton_policy_rules::policy_limits::parse_memory_bytes;
    let wall_ms = deadline_ms.min(budget.turn_deadline_ms);
    let wall_s = wall_ms / 1000;
    let cpu_seconds = asked.cpu_s.min(wall_s).max(1);
    let memory = match asked.memory.as_deref().and_then(parse_memory_bytes) {
        Some(bytes) if bytes <= budget.memory.amount => asked.memory.clone().unwrap_or_default(),
        _ => budget.memory.value.clone(),
    };
    let processes = asked
        .processes
        .map(|asked| asked.min(budget.processes.amount))
        .unwrap_or(budget.processes.amount);
    let scratch_bytes = match asked.write.as_deref().and_then(parse_memory_bytes) {
        Some(bytes) => bytes.min(budget.cargo_home.amount),
        None => budget.cargo_home.amount,
    };
    let ask_wall_ms = u128::from(asked.wall_s) * 1000;
    let wall = if ask_wall_ms < u128::from(budget.turn_deadline_ms) {
        CheckLimitRaise {
            own: true,
            key: "wall_s",
        }
    } else {
        CheckLimitRaise {
            own: false,
            key: "turn",
        }
    };
    // Processor time binds on the wall clock first: past it, the wall's
    // setting raises the processor time too.
    let cpu = if asked.cpu_s < wall_s {
        CheckLimitRaise {
            own: true,
            key: "cpu_s",
        }
    } else {
        wall.clone()
    };
    let memory_raise = match asked.memory.as_deref().and_then(parse_memory_bytes) {
        Some(bytes) if bytes < budget.memory.amount => CheckLimitRaise {
            own: true,
            key: "memory",
        },
        _ => CheckLimitRaise {
            own: false,
            key: "memory",
        },
    };
    let processes_raise = match asked.processes {
        Some(asked) if asked < budget.processes.amount => CheckLimitRaise {
            own: true,
            key: "processes",
        },
        _ => CheckLimitRaise {
            own: false,
            key: "pidsLimit",
        },
    };
    let write = match asked.write.as_deref().and_then(parse_memory_bytes) {
        Some(bytes) if bytes < budget.cargo_home.amount => CheckLimitRaise {
            own: true,
            key: "write",
        },
        _ => CheckLimitRaise {
            own: false,
            key: "cargo_home",
        },
    };
    // Cores have no key in a check's definition. A person's own value caps
    // the scope hard, and `cpu.check` overrides wherever that value came
    // from; otherwise the pool all agents share is what bounds the check.
    let cores = CheckLimitRaise {
        own: false,
        key: match budget.cpu_scope_cap_bp {
            Some(cap) if cap < budget.cpu_quota_bp => "cpu.check",
            _ => "cpu.total",
        },
    };
    CheckScopeBudget {
        memory,
        processes,
        cpu_cores: budget.cpu_cores,
        cpu_shared: budget.cpu_shared,
        cpu_pool_required: budget.cpu_pool_required,
        launch_timeout_ms: budget.launch_timeout_ms,
        data_dir: data_dir.to_string_lossy().into_owned(),
        cpu_pool_bp: budget.cpu_quota_bp,
        cpu_scope_cap_bp: budget.cpu_scope_cap_bp,
        cpu_weight: budget.cpu_weight,
        cpu_seconds,
        scratch_bytes,
        wall_ms,
        raise: CheckLimitRaises {
            wall,
            cpu,
            memory: memory_raise,
            processes: processes_raise,
            write,
            cores,
        },
        role: role.into(),
    }
}

/// The budget as this one check is held to it, for the launch row: the
/// enforced numbers of [`effective`], so the inventory shows what the
/// kernel got and not what the project would have allowed.
fn booked(budget: &SpaceBudget, enforced: &CheckScopeBudget) -> SpaceBudget {
    let mut row = budget.clone();
    if let Some(bytes) = wefton_policy_rules::policy_limits::parse_memory_bytes(&enforced.memory)
        && bytes < row.memory.amount
    {
        row.memory.value = enforced.memory.clone();
        row.memory.amount = bytes;
        row.memory.source = "check_definition";
    }
    if enforced.processes < row.processes.amount {
        row.processes.value = enforced.processes.to_string();
        row.processes.amount = enforced.processes;
        row.processes.source = "check_definition";
    }
    row.turn_deadline_ms = enforced.wall_ms;
    row
}

fn no_limits(cause: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!("check limits cannot be read: {cause} / 無法讀取檢查的限額"),
        details: [(
            "reason".into(),
            JsonValue::String("check_limits_unavailable".into()),
        )]
        .into(),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or_default()
}

/// The final facts of one check run as the books take them. Breaches are
/// known only when a breach counter was answered.
fn final_facts(result: &CheckExecutionResult) -> crate::space_inventory::FinalFacts {
    let Some(facts) = &result.facts else {
        return crate::space_inventory::FinalFacts::default();
    };
    crate::space_inventory::FinalFacts {
        cgroup: facts
            .cgroup
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default(),
        sample: Some(wefton_process::space_observe::CgroupSample {
            memory_current: facts.memory_current,
            memory_peak: facts.memory_peak,
            memory_max: facts.memory_max,
            cpu_used_usec: facts.cpu_used_usec,
            cpu_quota: facts.cpu_quota,
            cpu_period: facts.cpu_period,
            cpu_weight: facts.cpu_weight,
            pids_current: facts.pids_current,
            pids_peak: facts.pids_peak,
            pids_max: facts.pids_max,
            oom_kill: facts.oom_kill,
            pids_max_events: facts.pids_max_events,
            ..Default::default()
        }),
        read_ok: facts.oom_kill.is_some() || facts.pids_max_events.is_some(),
    }
}

impl IsolationBackend for CheckBooksBackend {
    fn engine_command(
        &self,
        argv: &[String],
        timeout: std::time::Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        self.inner.engine_command(argv, timeout)
    }

    fn engine_command_tail(
        &self,
        argv: &[String],
        timeout: std::time::Duration,
        max_bytes: usize,
    ) -> Result<(i32, Vec<u8>, bool), WeftonError> {
        self.inner.engine_command_tail(argv, timeout, max_bytes)
    }

    fn probe(
        &self,
        request: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> Result<wefton_contracts::platform_records::BackendProbeResult, WeftonError> {
        self.inner.probe(request)
    }

    fn spawn(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        self.inner.spawn(request)
    }

    fn network_apply(
        &self,
        request: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::NetworkApplyResult, WeftonError> {
        self.inner.network_apply(request)
    }

    fn exec_bounded(
        &self,
        request: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::BoundedExecResult, WeftonError> {
        self.inner.exec_bounded(request)
    }

    fn run_check(
        &self,
        request: &CheckExecutionRequest,
        clock: &dyn wefton_execution_ports::clock::ClockPort,
        cancel: &dyn Fn() -> Result<bool, WeftonError>,
        on_output: &mut CheckOutputCallback<'_>,
    ) -> Result<CheckExecutionResult, WeftonError> {
        let (budget, role) = self.budget(&request.project_id, &request.space_id)?;
        let asked = request
            .check_limits
            .as_ref()
            .ok_or_else(|| no_limits("the check asked for no limits of its own"))?;
        // One value: the backend enforces it and the row records it.
        let mut request = request.clone();
        let enforced = effective(
            &budget,
            asked,
            request.deadline.remaining_ms,
            &role,
            &self.data_dir,
        );
        request.deadline.remaining_ms = enforced.wall_ms;
        let budget = booked(&budget, &enforced);
        request.limits = Some(enforced);
        let (project, space) = (request.project_id.clone(), request.space_id.clone());
        // An empty run id falls back to the task, then the operation, so
        // two such checks never share one `check-` row.
        let run = if !request.run_id.is_empty() {
            request.run_id.as_str()
        } else if !request.task_id.is_empty() {
            request.task_id.as_str()
        } else {
            request.deadline.operation_id.as_str()
        };
        let tree = format!("check-{run}");
        let actor = format!("agent:{space}");
        // Books are best-effort and never fail the check itself.
        let launch = crate::space_inventory::record_applied(
            self.state.as_ref(),
            &project,
            &space,
            &tree,
            "cgroup_scope",
            "whole_space",
            &budget,
            &crate::space_inventory::LaunchBaseline::default(),
            &actor,
            now_ms(),
        );
        let result = self.inner.run_check(&request, clock, cancel, on_output);
        let finals = result.as_ref().map(final_facts).unwrap_or_default();
        if let Ok(id) = launch
            && finals
                .sample
                .as_ref()
                .is_some_and(|s| s.oom_kill.is_some_and(|n| n > 0))
            && std::path::Path::new(&finals.cgroup)
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(wefton_isolation_backends::bwrap_launch::is_own_scope)
        {
            let _ = super::memory_notice::report(self.state.as_ref(), &project, &id, now_ms());
        }
        let _ = crate::space_inventory::finalise_launch(
            self.state.as_ref(),
            &project,
            &space,
            &tree,
            &finals,
            crate::space_inventory::CHECK_CLOSED,
            &actor,
            now_ms(),
        );
        result
    }

    fn run_usage_query(
        &self,
        request: &wefton_execution_ports::isolation_backend::UsageQueryLaunchRequest,
    ) -> Result<String, WeftonError> {
        self.inner.run_usage_query(request)
    }
}
