use super::*;

/// One parsed usage file. Missing files and unparsable bodies are `None` at
/// the call site; unknown counters inside a parsed file stay `None`, never 0.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UsageFile {
    pub tree_id: String,
    pub sampled_at_ms: u64,
    pub memory_current: Option<u64>,
    pub memory_peak: Option<u64>,
    /// Numeric `memory.max` read back from the scope (`None` when missing,
    /// `max`, or unparsable): the only proof of a memory cap.
    pub memory_max: Option<u64>,
    pub cpu_used_usec: Option<u64>,
    pub cpu_throttled_usec: Option<u64>,
    /// Numeric quota from `cpu.max`, when the scope has a CPU quota.
    pub cpu_quota: Option<u64>,
    /// The period is also present for the kernel's uncapped `max` value.
    pub cpu_period: Option<u64>,
    pub cpu_weight: Option<u64>,
    pub cpu_slowed: bool,
    /// True when the run slice (all agents together), not this scope's own
    /// cap, throttled most periods in the last minute.
    pub cpu_slowed_pool: bool,
    pub pids_current: Option<u64>,
    pub pids_peak: Option<u64>,
    pub pids_max: Option<u64>,
    pub oom_kill: Option<u64>,
    pub pids_max_events: Option<u64>,
    pub pids_at_cap_samples: u32,
    pub killed_for: Option<String>,
    pub limit_observed: Option<u64>,
    pub limit_budget: Option<u64>,
    pub cgroup: String,
}

impl UsageFile {
    pub(crate) fn disk_stop(&self) -> Option<(&str, u64, u64)> {
        let resource = self.killed_for.as_deref()?;
        is_disk_stop(resource).then_some((resource, self.limit_observed?, self.limit_budget?))
    }
}

fn usage_number(body: &serde_json::Value, key: &str) -> Option<u64> {
    body.get(key)?.as_u64()
}

fn usage_text(body: &serde_json::Value, key: &str) -> Option<String> {
    body.get(key)?.as_str().map(str::to_owned)
}

/// Read and parse a space usage file. `None` when the file is missing or
/// unparsable (callers tell those apart by existence when they must).
pub fn read_usage(data_dir: &Path, space_id: &str) -> Option<UsageFile> {
    let path = wefton_process::space_observe::usage_path(data_dir, space_id)?;
    let bytes = wefton_foundation::fs_probe::read_regular_file_bounded(&path, 64 * 1024).ok()?;
    let body: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    if body.get("schema")?.as_u64()? != 1 {
        return None;
    }
    let mut usage = UsageFile {
        tree_id: usage_text(&body, "treeId").unwrap_or_default(),
        sampled_at_ms: body.get("sampledAtMs")?.as_u64()?,
        memory_current: usage_number(&body, "memoryCurrent"),
        memory_peak: usage_number(&body, "memoryPeak"),
        memory_max: usage_number(&body, "memoryMax"),
        cpu_used_usec: usage_number(&body, "cpuUsedUsec"),
        cpu_throttled_usec: usage_number(&body, "cpuThrottledUsec"),
        cpu_quota: usage_number(&body, "cpuQuota"),
        cpu_period: usage_number(&body, "cpuPeriod"),
        cpu_weight: usage_number(&body, "cpuWeight"),
        cpu_slowed: body
            .get("cpuSlowed")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        cpu_slowed_pool: body
            .get("cpuSlowedPool")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        pids_current: usage_number(&body, "pidsCurrent"),
        pids_peak: usage_number(&body, "pidsPeak"),
        pids_max: usage_number(&body, "pidsMax"),
        oom_kill: usage_number(&body, "oomKill"),
        pids_max_events: usage_number(&body, "pidsMaxEvents"),
        pids_at_cap_samples: body
            .get("pidsAtCapSamples")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
            .try_into()
            .unwrap_or(u32::MAX),
        killed_for: usage_text(&body, "killedFor"),
        limit_observed: usage_number(&body, "limitObserved"),
        limit_budget: usage_number(&body, "limitBudget"),
        cgroup: usage_text(&body, "cgroup").unwrap_or_default(),
    };
    if usage.killed_for.is_none()
        && let Some(stop) = wefton_process::space_observe::read_external_limit_stop(
            data_dir,
            space_id,
            &usage.tree_id,
        )
    {
        usage.killed_for = Some(stop.resource.name().into());
        usage.limit_observed = stop.observed;
        usage.limit_budget = stop.budget;
    }
    Some(usage)
}

/// True when the sample is fresh enough to show as live.
pub fn usage_fresh(usage: &UsageFile, now_ms: u64) -> bool {
    let stale_after = wefton_process::space_observe::SAMPLE_PERIOD_MS
        * wefton_process::space_observe::STALE_PERIODS;
    now_ms.saturating_sub(usage.sampled_at_ms) <= stale_after
}

/// Build the live evidence for one scope limit from the tree's sample.
/// `file` is the sample matched to the row, or `None` when the tree never
/// sampled. CPU counts as observed when any usage counter is present:
/// `cpu.stat` alone never proves a cap, but memory or tasks counters prove
/// the scope answers, so a missing `cpu.max` reads `sampled`, not unknown.
pub(super) fn scope_evidence(
    resource: &'static str,
    file: Option<&UsageFile>,
    now_ms: u64,
) -> LimitEvidence {
    let Some(file) = file else {
        return LimitEvidence {
            resource,
            limit: None,
            sample_age_ms: None,
            observed: false,
        };
    };
    let (limit, observed) = match resource {
        "memory" => (file.memory_max, file.memory_current.is_some()),
        "cpu" => (
            file.cpu_quota,
            file.cpu_used_usec.is_some()
                || file.cpu_period.is_some()
                || file.memory_current.is_some()
                || file.pids_current.is_some(),
        ),
        "processes" => (file.pids_max, file.pids_current.is_some()),
        _ => (None, false),
    };
    LimitEvidence {
        resource,
        limit,
        sample_age_ms: Some(now_ms.saturating_sub(file.sampled_at_ms)),
        observed,
    }
}

/// Build the live evidence for the disk budget. The walk just ran, so its
/// age is zero; without a worktree no sample exists at all.
pub(super) fn disk_evidence(walked: bool, walk_ok: bool) -> LimitEvidence {
    LimitEvidence {
        resource: "disk",
        limit: None,
        sample_age_ms: walked.then_some(0),
        observed: walk_ok,
    }
}

/// Disk use at or above this share of the budget warns
pub const DISK_WARN_PCT: u64 = 80;

/// Roots for both disk budgets. Work and ordinary scratch charge the
/// seat. Retained targets and private build scratch charge the build budget.
pub(crate) fn space_measure_roots(
    data_dir: &Path,
    project_id: &str,
    space_id: &str,
    work: Option<&str>,
) -> Vec<wefton_process::space_disk::DiskRoot> {
    #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
    let mut roots = space_disk_roots(data_dir, project_id, work);
    #[cfg(target_os = "linux")]
    {
        use wefton_host_state::scratch;
        use wefton_process::space_disk::{DiskRoot, KIND_BUILD_SCRATCH, KIND_TEMP};
        for (kind, path) in [
            (
                KIND_TEMP,
                scratch::space_root(data_dir, project_id, space_id),
            ),
            (
                KIND_BUILD_SCRATCH,
                scratch::build_space_root(data_dir, project_id, space_id),
            ),
        ] {
            if path.is_dir() {
                roots.push(DiskRoot {
                    kind: kind.into(),
                    path,
                });
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = space_id;
    roots
}

/// The worktree (the clone the sandbox fills) plus, on Linux, the kept
/// cargo build folder bound into its sandboxes: the seat's scratch folder
/// counts too, added by [`walk_space`] under kind `temp`. Pure reads;
/// missing folders simply count nothing.
pub fn space_disk_roots(
    data_dir: &Path,
    project_id: &str,
    worktree: Option<&str>,
) -> Vec<wefton_process::space_disk::DiskRoot> {
    let mut roots = Vec::new();
    let Some(worktree) = worktree.map(Path::new).filter(|root| root.is_dir()) else {
        return roots;
    };
    roots.push(wefton_process::space_disk::DiskRoot {
        kind: wefton_process::space_disk::KIND_WORK.to_string(),
        path: worktree.to_path_buf(),
    });
    // The kept build slot is a Linux construct; elsewhere the worktree is
    // the whole budget.
    #[cfg(target_os = "linux")]
    if let Some(kept) =
        wefton_host_state::cargo_targets::kept_target_for(data_dir, project_id, worktree)
    {
        roots.push(wefton_process::space_disk::DiskRoot {
            kind: wefton_process::space_disk::KIND_KEPT_BUILDS.to_string(),
            path: kept,
        });
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (data_dir, project_id);
    roots
}

/// The command that shows one space's limits, peaks and breaches. Every
/// breach names it, so a stopped turn ends with the reason and the command.
pub fn inspect_command(space_id: &str) -> String {
    use wefton_contracts::printed_commands::PrintedCommand;
    PrintedCommand::limits_spaces(Some(space_id)).render("wefton")
}

/// The `cpu` key for one role: workers (and fellow builders) share the
/// worker key, reviewers (and dispatchers) the reviewer key.
pub(super) fn cpu_role_key(role: &str) -> &'static str {
    match role {
        "worker" | "engineer" | "researcher" => "worker",
        _ => "reviewer",
    }
}

/// True when the project configures checks (review or sandbox checks): a
/// review in such a project may build, so a reviewer resolves the worker's
/// memory default instead of the small review one.
pub fn policy_configures_checks(policy: &BTreeMap<String, JsonValue>) -> bool {
    fn non_empty(value: &JsonValue) -> bool {
        match value {
            JsonValue::Array(items) => !items.is_empty(),
            JsonValue::Object(map) => !map.is_empty(),
            _ => false,
        }
    }
    policy.get("required_checks").is_some_and(non_empty)
        || policy.get("sandbox_checks").is_some_and(non_empty)
}

/// The resolved pool cores for one role in this project: the stored
/// `cpu.total`, else the computed pool. The slice-slowed message names this
/// number. Reads the project record; anything unreadable resolves the
/// computed pool.
pub(crate) fn pool_cores_for(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
    role: &str,
) -> f64 {
    let host = wefton_isolation_rules::space_budget::HostCaps::linux();
    let policy = state
        .store()
        .get("projects", project_id)
        .ok()
        .flatten()
        .and_then(|record| match record.fields.get("policy") {
            Some(JsonValue::Object(policy)) => Some(policy.clone()),
            _ => None,
        });
    let stored = policy
        .as_ref()
        .and_then(|policy| policy.get("limits"))
        .cloned()
        .unwrap_or(JsonValue::Null);
    let sandbox = policy
        .as_ref()
        .and_then(|policy| policy.get("sandbox"))
        .and_then(|value| wefton_isolation_rules::iso_policy::normalize_sandbox(value).ok())
        .flatten();
    let review_builds = policy.is_some_and(|policy| policy_configures_checks(&policy))
        && matches!(role, "reviewer" | "dispatcher");
    wefton_isolation_rules::space_budget::resolve_with(
        &stored,
        sandbox.as_ref(),
        role,
        &host,
        &wefton_isolation_rules::space_budget::ResolveOpts {
            review_builds,
            is_check: false,
        },
    )
    .map(|budget| budget.cpu_pool_cores)
    .unwrap_or_else(|_| {
        wefton_isolation_rules::space_budget::cpu_machine_pool_cores(host.logical_cpus)
    })
}

/// Whether a launch of `role` in this project resolves the worker's memory
/// default: a reviewer (or dispatcher) in a project that configures checks
/// may build, so it gets the worker's default. Reads the project record;
/// anything unreadable resolves the small review default.
pub(super) fn review_builds_for(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
    role: &str,
) -> bool {
    if !matches!(role, "reviewer" | "dispatcher") {
        return false;
    }
    state
        .store()
        .get("projects", project_id)
        .ok()
        .flatten()
        .and_then(|record| match record.fields.get("policy") {
            Some(JsonValue::Object(policy)) => Some(policy.clone()),
            _ => None,
        })
        .is_some_and(|policy| policy_configures_checks(&policy))
}

pub(super) fn row_text(row: &wefton_state_ports::store::StoredRecord, key: &str) -> String {
    match row.fields.get(key) {
        Some(JsonValue::String(text)) => text.clone(),
        _ => String::new(),
    }
}

pub(super) fn row_number(row: &wefton_state_ports::store::StoredRecord, key: &str) -> u64 {
    match row.fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
        _ => 0,
    }
}

pub(super) fn row_number_opt(
    row: &wefton_state_ports::store::StoredRecord,
    key: &str,
) -> Option<u64> {
    match row.fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Some(*n),
        _ => None,
    }
}
