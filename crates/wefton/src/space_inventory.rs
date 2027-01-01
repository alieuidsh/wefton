//! Per-space limit inventory: applied records, breach rows, reconcile.
//!
//! Launch trees record their facts in `space-launches` (dashes, not the
//! plan's underscores: the audited-batch admission only allows lowercase,
//! digits and dashes) and breaches in `space-breaches`, each row with its
//! audit event in the same transaction. The stored launch row holds facts
//! only: agent, tree id, start time, the limits it was started with, close
//! time and the final read-back. It holds no status, no enforcement word
//! and no container reference that is filled in later. Every view computes
//! the state at the moment of the question from the row plus the newest
//! observation of the same launch, through [`limit_state`]. Breaches come
//! from one final read of the kernel counters right before the scope is
//! removed; samples are only for the live view.

use std::collections::BTreeMap;
use std::path::Path;
use wefton_execution_ports::process::{LimitResource, LimitStop};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_isolation_rules::space_budget::SpaceBudget;

mod format;
mod json_output;
mod project;
mod reconcile;
mod text_output;
mod usage;
mod view;

pub use format::{
    breach_turn_message, container_shared, format_age, format_bytes, format_day,
    limits_unenforceable, unknown_space,
};
pub use json_output::render_json;
#[cfg(all(test, target_os = "linux"))]
use project::floor_stop_for_project_with_free;
pub use project::reconcile_project;
use project::walk_space;
pub use reconcile::{ReconcileOutcome, finalise_launch, note_kernel_counters, reconcile_space};
pub use text_output::render_text;
pub use usage::{
    DISK_WARN_PCT, UsageFile, inspect_command, policy_configures_checks, read_usage,
    space_disk_roots, usage_fresh,
};
use usage::{
    cpu_role_key, disk_evidence, review_builds_for, row_number, row_number_opt, row_text,
    scope_evidence,
};
pub(crate) use usage::{pool_cores_for, space_measure_roots};
pub use view::{
    AppliedResource, AppliedView, BreachView, InventorySpace, LastTurnView, LiveDisk,
    LiveKindUsage, LiveView, space_view,
};

pub const LAUNCHES: &str = "space-launches";
pub const BREACHES: &str = "space-breaches";
pub const MAX_BREACHES_SHOWN: usize = 20;

fn hex_id(parts: &[&str]) -> String {
    use sha2::Digest;
    let mut hasher = sha2::Sha256::new();
    hasher.update(parts.join("|").as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// One breach per resource per launch: the id is the hex sha256 of
/// `breach|project|space|treeId|launchEpoch|resource`.
pub fn breach_id(
    project_id: &str,
    space_id: &str,
    tree_id: &str,
    epoch: u64,
    resource: &str,
) -> String {
    hex_id(&[
        "breach",
        project_id,
        space_id,
        tree_id,
        &epoch.to_string(),
        resource,
    ])
}

pub fn launch_row_id(space_id: &str, tree_id: &str, epoch: u64) -> String {
    hex_id(&["launch", space_id, tree_id, &epoch.to_string()])
}

/// Live evidence for one limit: the limit file read back from the running
/// scope, and the age of the last sample. `resource` is one of `memory`,
/// `cpu`, `processes`, `disk`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LimitEvidence {
    /// Which limit is asked about.
    pub resource: &'static str,
    /// The numeric limit read back from the running scope (`memory.max`,
    /// `cpu.max` quota, `pids.max`; always `None` for disk, which has no
    /// kernel cap). `None` means missing, `max`, or unparsable.
    pub limit: Option<u64>,
    /// Age of the sample carrying that read-back, or `None` when no sample
    /// from this tree was ever seen.
    pub sample_age_ms: Option<u64>,
    /// Whether the sample observed usage for this resource, proving the
    /// scope answers (for disk: the worktree walk succeeded).
    pub observed: bool,
}

/// The answered state of one limit plus its stable reason token.
/// `confirmed` is true exactly for a confirmed hard cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LimitAnswer {
    pub state: &'static str,
    pub reason: &'static str,
    pub confirmed: bool,
}

/// The one function that answers "what is the state of this limit". Every
/// view (text, JSON) and every stored row calls it at the moment of the
/// question; nothing else in production decides a limit state.
///
/// States: `hard_cap` (the limit file read back numeric from the running
/// scope on a fresh sample), `sampled` (the scope answers but the cap is
/// not in force, so breaches are found by sampling), `unavailable` (no
/// live proof: no sample yet, a stale sample, or an unobserved scope).
pub fn limit_state(evidence: &LimitEvidence) -> LimitAnswer {
    let stale_after = wefton_process::space_observe::SAMPLE_PERIOD_MS
        * wefton_process::space_observe::STALE_PERIODS;
    let fresh = evidence.sample_age_ms.is_some_and(|age| age <= stale_after);
    if fresh && evidence.limit.is_some() {
        return LimitAnswer {
            state: "hard_cap",
            reason: "scope_limit_confirmed",
            confirmed: true,
        };
    }
    if fresh && evidence.observed {
        let reason = match evidence.resource {
            "memory" => "memory_controller_missing",
            "cpu" => "cpu_controller_missing",
            "processes" => "pids_controller_missing",
            _ => "budget_sampled",
        };
        return LimitAnswer {
            state: "sampled",
            reason,
            confirmed: false,
        };
    }
    if evidence.sample_age_ms.is_some() {
        let reason = if fresh {
            match evidence.resource {
                "disk" => "disk_walk_unconfirmed",
                _ => "scope_not_observed",
            }
        } else {
            "sample_stale"
        };
        return LimitAnswer {
            state: "unavailable",
            reason,
            confirmed: false,
        };
    }
    let reason = if evidence.resource == "disk" && !evidence.observed {
        "disk_not_measured"
    } else {
        "awaiting_first_sample"
    };
    LimitAnswer {
        state: "unavailable",
        reason,
        confirmed: false,
    }
}

/// Kernel breach counters read once after the start, before the first
/// sample. Scopes are fresh per launch, so their counters start at 0: any
/// positive baseline is a breach from the start-to-first-sample gap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LaunchBaseline {
    pub oom_kill: Option<u64>,
    pub pids_max_events: Option<u64>,
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn num(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn obligation_key(tag: &str, id: &str) -> String {
    let raw = format!("{tag}:{id}");
    let hex: String = raw.bytes().map(|b| format!("{b:02x}")).collect();
    format!("audit.obligation/{hex}")
}

#[allow(clippy::too_many_arguments)]
fn audited_insert(
    store: &dyn wefton_state_ports::store::StorePort,
    collection: &str,
    record: wefton_state_ports::store::InsertRecord,
    actor: &str,
    action: &str,
    project_id: &str,
    data: BTreeMap<String, JsonValue>,
    key_tag: &str,
) -> Result<(), WeftonError> {
    use wefton_state_ports::store::{AuditObligation, AuditedChange};
    let key = obligation_key(key_tag, &record.id);
    let mut data = data;
    data.insert("outboxKey".to_string(), text(&key));
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        action,
        &text(&format!("project:{project_id}")),
        &JsonValue::Null,
        &JsonValue::Object(data),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    store.commit_audited(
        &[AuditedChange::Insert {
            collection: collection.to_string(),
            record,
        }],
        &[AuditObligation {
            key,
            after_seq: 0,
            event,
        }],
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn launch_fields(
    space_id: &str,
    tree_id: &str,
    epoch: u64,
    mechanism: &str,
    coverage: &str,
    budget: &SpaceBudget,
    baseline: &LaunchBaseline,
    at_ms: u64,
) -> Result<BTreeMap<String, JsonValue>, WeftonError> {
    if !budget.cpu_cores.is_finite() {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "budget cpu cores are not finite".into(),
            details: BTreeMap::from([("reason".into(), text("space_budget_invalid"))]),
        });
    }
    let _ = baseline;
    // Facts only: the limits this launch was started with. No status, no
    // enforcement word and no container reference is stored; views compute
    // those at the moment of the question.
    let fields = BTreeMap::from([
        ("spaceId".into(), text(space_id)),
        ("treeId".into(), text(tree_id)),
        ("launchEpoch".into(), num(epoch)),
        ("mechanism".into(), text(mechanism)),
        ("coverage".into(), text(coverage)),
        ("memoryValue".into(), text(&budget.memory.value)),
        ("memoryBytes".into(), num(budget.memory.amount)),
        ("memorySource".into(), text(budget.memory.source)),
        (
            "cpuCores".into(),
            JsonValue::Number(JsonNumber::Float(budget.cpu_cores)),
        ),
        ("cpuSource".into(), text(budget.cpu_source)),
        ("cpuQuotaBp".into(), num(budget.cpu_quota_bp)),
        ("cpuMachineBp".into(), num(budget.cpu_machine_bp)),
        (
            "cpuWeight".into(),
            num(if budget.cpu_shared {
                u64::from(budget.cpu_weight)
            } else {
                0
            }),
        ),
        ("processesValue".into(), num(budget.processes.amount)),
        ("processesUnit".into(), text(budget.processes.unit)),
        ("processesSource".into(), text(budget.processes.source)),
        ("diskValue".into(), text(&budget.disk.value)),
        ("diskBytes".into(), num(budget.disk.amount)),
        ("diskSource".into(), text(budget.disk.source)),
        ("entriesValue".into(), text(&budget.entries.value)),
        ("entriesLimit".into(), num(budget.entries.amount)),
        ("launchTimeoutMs".into(), num(budget.launch_timeout_ms)),
        ("turnDeadlineMs".into(), num(budget.turn_deadline_ms)),
        ("atMs".into(), num(at_ms)),
    ]);
    Ok(fields)
}

/// Record the launch of one tree: facts only (started limits, start
/// time). A refused launch records nothing. Returns the row id.
/// Idempotent per (space, tree).
#[allow(clippy::too_many_arguments)]
pub fn record_applied(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
    space_id: &str,
    tree_id: &str,
    mechanism: &str,
    coverage: &str,
    budget: &SpaceBudget,
    baseline: &LaunchBaseline,
    actor: &str,
    at_ms: u64,
) -> Result<String, WeftonError> {
    let store = state.project_store(project_id)?;
    let rows = store.list(LAUNCHES, &|row| {
        matches!(row.fields.get("spaceId"), Some(JsonValue::String(space)) if space == space_id)
    })?;
    if let Some(existing) = rows.iter().find(
        |row| matches!(row.fields.get("treeId"), Some(JsonValue::String(tree)) if tree == tree_id),
    ) {
        return Ok(existing.id.clone());
    }
    let epoch = rows
        .iter()
        .filter_map(|row| match row.fields.get("launchEpoch") {
            Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Some(*n),
            _ => None,
        })
        .max()
        .unwrap_or(0)
        + 1;
    let id = launch_row_id(space_id, tree_id, epoch);
    let fields = launch_fields(
        space_id, tree_id, epoch, mechanism, coverage, budget, baseline, at_ms,
    )?;
    let mut audit = BTreeMap::new();
    for key in [
        "spaceId",
        "treeId",
        "launchEpoch",
        "mechanism",
        "coverage",
        "memoryBytes",
        "cpuQuotaBp",
        "processesValue",
        "diskBytes",
    ] {
        if let Some(value) = fields.get(key) {
            audit.insert(key.to_string(), value.clone());
        }
    }
    audited_insert(
        store,
        LAUNCHES,
        wefton_state_ports::store::InsertRecord {
            id: id.clone(),
            fields,
        },
        actor,
        "space.limits.applied",
        project_id,
        audit,
        "space-launch",
    )?;
    Ok(id)
}

/// Final read-back facts captured right before the scope is removed.
#[derive(Debug, Clone, Default)]
pub struct FinalFacts {
    pub cgroup: String,
    pub sample: Option<wefton_process::space_observe::CgroupSample>,
    /// True when the scope existed and its counters could be read.
    pub read_ok: bool,
}

/// The close reason a check run writes for its own row.
pub const CHECK_CLOSED: &str = "check_closed";

fn row_is_closed(row: &wefton_state_ports::store::StoredRecord) -> bool {
    row.fields.contains_key("closedAtMs")
}

/// Close a launch row: store close time and the final read-back facts
/// only. Returns true when this call closed the row.
#[allow(clippy::too_many_arguments)]
pub fn close_launch_row(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
    space_id: &str,
    tree_id: &str,
    reason: &str,
    at_ms: u64,
    finals: &FinalFacts,
) -> Result<bool, WeftonError> {
    let store = state.project_store(project_id)?;
    let rows = store.list(LAUNCHES, &|row| {
        matches!(row.fields.get("spaceId"), Some(JsonValue::String(space)) if space == space_id)
            && matches!(row.fields.get("treeId"), Some(JsonValue::String(tree)) if tree == tree_id)
    })?;
    let Some(row) = rows.first() else {
        return Ok(false);
    };
    // A check's own end wins over a pass that closed its row on a guess
    // while the check still ran (no live sample exists for a check).
    let guessed = reason == CHECK_CLOSED && row_text(row, "closeReason") != CHECK_CLOSED;
    if row_is_closed(row) && !guessed {
        return Ok(false);
    }
    let finals = finals.clone();
    store.update(LAUNCHES, &row.id, None, &mut |current| {
        current.fields.insert("closedAtMs".into(), num(at_ms));
        current.fields.insert("closeReason".into(), text(reason));
        current
            .fields
            .insert("breachesKnown".into(), JsonValue::Bool(finals.read_ok));
        if !finals.cgroup.is_empty() {
            current
                .fields
                .insert("finalCgroup".into(), text(&finals.cgroup));
        }
        if let Some(sample) = &finals.sample {
            for (key, value) in [
                ("finalMemoryMax", sample.memory_max),
                ("finalMemoryCurrent", sample.memory_current),
                // The last measured peaks, stored so the spaces view can say
                // what the last turn used at most after it ended
                ("finalMemoryPeak", sample.memory_peak),
                ("finalCpuQuota", sample.cpu_quota),
                ("finalCpuPeriod", sample.cpu_period),
                ("finalCpuWeight", sample.cpu_weight),
                ("finalCpuUsedUsec", sample.cpu_used_usec),
                ("finalPidsMax", sample.pids_max),
                ("finalPidsCurrent", sample.pids_current),
                ("finalPidsPeak", sample.pids_peak),
            ] {
                if let Some(value) = value {
                    current.fields.insert(key.into(), num(value));
                }
            }
        }
        Ok(None)
    })?;
    Ok(true)
}

/// A breach to record. `limit_value` and `observed_value` are human texts
/// (`6g`, `7.1 GiB`); the amounts ride along in `limit_amount` for JSON.
pub struct BreachParams<'a> {
    pub space_id: &'a str,
    pub tree_id: &'a str,
    pub epoch: u64,
    pub resource: &'a str,
    pub limit_value: &'a str,
    pub unit: &'a str,
    pub observed_value: &'a str,
    pub enforcement: &'a str,
    pub action: &'a str,
    pub detected_by: &'a str,
}

/// Insert a breach row if absent (deterministic id, one transaction with its
/// audit event). Returns the row id, or `None` when it already existed.
pub fn record_breach_if_absent(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
    params: &BreachParams<'_>,
    actor: &str,
    at_ms: u64,
) -> Result<Option<String>, WeftonError> {
    let store = state.project_store(project_id)?;
    let id = breach_id(
        project_id,
        params.space_id,
        params.tree_id,
        params.epoch,
        params.resource,
    );
    if store.get(BREACHES, &id)?.is_some() {
        return Ok(None);
    }
    let fields = BTreeMap::from([
        ("spaceId".into(), text(params.space_id)),
        ("treeId".into(), text(params.tree_id)),
        ("launchEpoch".into(), num(params.epoch)),
        ("resource".into(), text(params.resource)),
        ("limitValue".into(), text(params.limit_value)),
        ("unit".into(), text(params.unit)),
        ("observedValue".into(), text(params.observed_value)),
        ("enforcement".into(), text(params.enforcement)),
        ("action".into(), text(params.action)),
        ("detectedBy".into(), text(params.detected_by)),
        ("atMs".into(), num(at_ms)),
    ]);
    let mut audit = fields.clone();
    audit.insert("recordId".into(), text(&id));
    audited_insert(
        store,
        BREACHES,
        wefton_state_ports::store::InsertRecord {
            id: id.clone(),
            fields,
        },
        actor,
        "space.limits.breach",
        project_id,
        audit,
        "space-breach",
    )?;
    Ok(Some(id))
}

/// Launch rows for one space, oldest epoch first. Rows with an unparsable
/// epoch sort first so reconcile still closes them.
pub fn launch_rows_for_space(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
    space_id: &str,
) -> Result<Vec<wefton_state_ports::store::StoredRecord>, WeftonError> {
    let store = state.project_store(project_id)?;
    let mut rows = store.list(LAUNCHES, &|row| {
        matches!(row.fields.get("spaceId"), Some(JsonValue::String(space)) if space == space_id)
    })?;
    rows.sort_by_key(|row| match row.fields.get("launchEpoch") {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
        _ => 0,
    });
    Ok(rows)
}

/// Breach rows for one space, newest first.
pub fn breach_rows_for_space(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
    space_id: &str,
) -> Result<Vec<wefton_state_ports::store::StoredRecord>, WeftonError> {
    let store = state.project_store(project_id)?;
    let mut rows = store.list(BREACHES, &|row| {
        matches!(row.fields.get("spaceId"), Some(JsonValue::String(space)) if space == space_id)
    })?;
    rows.sort_by_key(|row| match row.fields.get("atMs") {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => std::cmp::Reverse(*n),
        _ => std::cmp::Reverse(0),
    });
    Ok(rows)
}

pub(crate) fn is_disk_stop(resource: &str) -> bool {
    matches!(
        resource,
        "disk"
            | "disk_entries"
            | "kept_builds"
            | "kept_build_entries"
            | "kept_build_depth"
            | "kept_build_unreadable"
            | "disk_floor"
            | "disk_floor_unseen"
    )
}

/// Store the observation that triggered a stop, keyed by launch and resource.
#[allow(clippy::too_many_arguments)]
pub(crate) fn record_disk_limit_stop(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
    space_id: &str,
    tree_id: &str,
    resource: &str,
    observed: u64,
    budget: u64,
    at_ms: u64,
) -> Result<Option<String>, WeftonError> {
    // Both floor decisions share the same breach key. The transport
    // observation keeps the distinction between growth and unreadability.
    let resource = if resource == "disk_floor_unseen" {
        "disk_floor"
    } else {
        resource
    };
    let rows = launch_rows_for_space(state, project_id, space_id)?;
    let Some(row) = rows.iter().find(|row| row_text(row, "treeId") == tree_id) else {
        return Ok(None);
    };
    let epoch = row_number(row, "launchEpoch");
    let unit = match resource {
        "disk_entries" | "kept_build_entries" => "entries",
        "kept_build_depth" => "levels",
        "kept_build_unreadable" => "folders",
        _ => "bytes",
    };
    let display = |value| {
        if unit == "bytes" {
            format_bytes(value)
        } else {
            format!("{value} {unit}")
        }
    };
    record_breach_if_absent(
        state,
        project_id,
        &BreachParams {
            space_id,
            tree_id,
            epoch,
            resource,
            limit_value: &display(budget),
            unit,
            observed_value: &display(observed),
            enforcement: "sampled",
            action: "stopped",
            detected_by: "supervisor",
        },
        &format!("agent:{space_id}"),
        at_ms,
    )
}

/// What the pre-launch floor pass did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FloorOutcome {
    /// Free space at or above the floor.
    Clear,
    /// One space stopped by rule (a) or (b).
    Stopped {
        space_id: String,
        tag: String,
        killed: bool,
    },
    /// Rule (c): nobody is stopped; new launches wait with the reason, and
    /// the leader hears it once (one idempotent marker row).
    Wait { reason: String },
}

#[cfg(all(test, target_os = "linux"))]
#[path = "space_inventory_tests.rs"]
pub(crate) mod tests;
