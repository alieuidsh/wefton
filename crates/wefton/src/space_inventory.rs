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
fn scope_evidence(resource: &'static str, file: Option<&UsageFile>, now_ms: u64) -> LimitEvidence {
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
fn disk_evidence(walked: bool, walk_ok: bool) -> LimitEvidence {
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
fn cpu_role_key(role: &str) -> &'static str {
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
fn review_builds_for(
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

fn row_text(row: &wefton_state_ports::store::StoredRecord, key: &str) -> String {
    match row.fields.get(key) {
        Some(JsonValue::String(text)) => text.clone(),
        _ => String::new(),
    }
}

fn row_number(row: &wefton_state_ports::store::StoredRecord, key: &str) -> u64 {
    match row.fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
        _ => 0,
    }
}

fn row_number_opt(row: &wefton_state_ports::store::StoredRecord, key: &str) -> Option<u64> {
    match row.fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Some(*n),
        _ => None,
    }
}

/// What one reconcile pass did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReconcileOutcome {
    pub breaches: Vec<String>,
    pub closed: Vec<String>,
    pub killed: bool,
    /// Rule (c) of the host floor: nobody is stopped, but the launching
    /// space must wait with this reason instead of piling on.
    pub floor_wait: Option<String>,
}

/// Record breaches from the one final counter read. Scopes are fresh per
/// launch, so counters start at 0: any positive counter is a breach of the
/// whole life of the launch. Deterministic ids make a second read a no-op.
fn record_final_breaches(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
    space_id: &str,
    row: &wefton_state_ports::store::StoredRecord,
    sample: &wefton_process::space_observe::CgroupSample,
    actor: &str,
    at_ms: u64,
) -> Result<Vec<String>, WeftonError> {
    let mut recorded = Vec::new();
    let tree_id = row_text(row, "treeId");
    let epoch = row_number(row, "launchEpoch");
    let file = UsageFile {
        tree_id: tree_id.clone(),
        sampled_at_ms: at_ms,
        memory_current: sample.memory_current,
        memory_peak: sample.memory_peak,
        memory_max: sample.memory_max,
        cpu_used_usec: sample.cpu_used_usec,
        cpu_throttled_usec: sample.cpu_throttled_usec,
        cpu_quota: sample.cpu_quota,
        cpu_period: sample.cpu_period,
        cpu_weight: sample.cpu_weight,
        cpu_slowed: false,
        cpu_slowed_pool: false,
        pids_current: sample.pids_current,
        pids_peak: sample.pids_peak,
        pids_max: sample.pids_max,
        oom_kill: sample.oom_kill,
        pids_max_events: sample.pids_max_events,
        pids_at_cap_samples: 0,
        killed_for: None,
        limit_observed: None,
        limit_budget: None,
        cgroup: String::new(),
    };
    if sample.oom_kill.is_some_and(|count| count > 0) {
        let observed = sample
            .memory_peak
            .map(format_bytes)
            .unwrap_or_else(|| format!("oom_kill {}", sample.oom_kill.unwrap_or(0)));
        let limit = row_text(row, "memoryValue");
        let enforcement = limit_state(&scope_evidence("memory", Some(&file), at_ms));
        if record_breach_if_absent(
            state,
            project_id,
            &BreachParams {
                space_id,
                tree_id: &tree_id,
                epoch,
                resource: "memory",
                limit_value: &limit,
                unit: "bytes",
                observed_value: &observed,
                enforcement: enforcement.state,
                action: "stopped",
                detected_by: "kernel_counter",
            },
            actor,
            at_ms,
        )?
        .is_some()
        {
            recorded.push(format!("memory:{tree_id}"));
        }
    }
    if sample.pids_max_events.is_some_and(|count| count > 0) {
        let observed = sample
            .pids_peak
            .map(|peak| peak.to_string())
            .unwrap_or_else(|| sample.pids_max_events.unwrap_or(0).to_string());
        let limit = row_number(row, "processesValue").to_string();
        let unit = row_text(row, "processesUnit");
        let enforcement = limit_state(&scope_evidence("processes", Some(&file), at_ms));
        if record_breach_if_absent(
            state,
            project_id,
            &BreachParams {
                space_id,
                tree_id: &tree_id,
                epoch,
                resource: "processes",
                limit_value: &limit,
                unit: &unit,
                observed_value: &observed,
                enforcement: enforcement.state,
                action: "refused_new",
                detected_by: "kernel_counter",
            },
            actor,
            at_ms,
        )?
        .is_some()
        {
            recorded.push(format!("processes:{tree_id}"));
        }
    }
    Ok(recorded)
}

/// The one final counter read, right before the scope is removed.
/// Records every breach of the launch's whole life (counters start at 0
/// in a fresh scope) and returns the recorded tags. Also works after the
/// row closed, so a final read that lands late still records its breach;
/// deterministic ids make it idempotent.
pub fn note_kernel_counters(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
    space_id: &str,
    tree_id: &str,
    sample: &wefton_process::space_observe::CgroupSample,
    actor: &str,
    at_ms: u64,
) -> Result<Vec<String>, WeftonError> {
    let rows = launch_rows_for_space(state, project_id, space_id)?;
    let Some(row) = rows.iter().find(|row| row_text(row, "treeId") == tree_id) else {
        return Ok(Vec::new());
    };
    record_final_breaches(state, project_id, space_id, row, sample, actor, at_ms)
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

/// Finalise one launch: record breaches from the final read, then close
/// the row with those facts. When the read was not possible the row closes
/// with `breachesKnown = false`, never with a claim of no breaches.
#[allow(clippy::too_many_arguments)]
pub fn finalise_launch(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
    space_id: &str,
    tree_id: &str,
    finals: &FinalFacts,
    reason: &str,
    actor: &str,
    at_ms: u64,
) -> Result<Vec<String>, WeftonError> {
    let mut recorded = Vec::new();
    if finals.read_ok
        && let Some(sample) = &finals.sample
    {
        recorded =
            note_kernel_counters(state, project_id, space_id, tree_id, sample, actor, at_ms)?;
    }
    close_launch_row(state, project_id, space_id, tree_id, reason, at_ms, finals)?;
    Ok(recorded)
}

/// Remove a space's reconcile stop files once the victim's end has been
/// recorded with its reason. The `<id>.stop` file goes only when a breach
/// row persists the reason for the tree it names: a victim in another
/// process reads the file after its scope dies, which can land after the
/// pass that closes its row, so removing it with the row would lose the
/// reason for the victim's own failure. The lock and pending files carry
/// no reason and go with the rows.
fn remove_recorded_space_stop_files(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
    data_dir: &Path,
    space_id: &str,
) -> Result<(), WeftonError> {
    let recorded = match wefton_process::space_observe::external_stop_claim(data_dir, space_id) {
        None => true,
        Some((tree, resource)) => {
            let resource = if resource == "disk_floor_unseen" {
                "disk_floor"
            } else {
                resource.as_str()
            };
            breach_rows_for_space(state, project_id, space_id)?
                .iter()
                .any(|row| row_text(row, "treeId") == tree && row_text(row, "resource") == resource)
        }
    };
    if recorded {
        wefton_process::space_observe::remove_space_stop_files(data_dir, space_id);
    } else {
        wefton_process::space_observe::remove_space_stop_side_files(data_dir, space_id);
    }
    Ok(())
}

/// Settle launch rows without storing any state. Samples are only for
/// the live view: this pass never derives breaches or enforcement from
/// them. It recovers a row for a sampled tree that has none, finalises
/// left scopes whose processes are gone (reading their counters, closing
/// the row, removing the empty scope), records a disk breach for the
/// latest launch, and closes superseded rows. A scope that cannot be
/// read closes with breaches not known.
#[allow(clippy::too_many_arguments)]
pub fn reconcile_space(
    state: &dyn wefton_state_ports::store::StatePorts,
    data_dir: &Path,
    project_id: &str,
    space_id: &str,
    budget: &SpaceBudget,
    disk_root: Option<&Path>,
    now_ms: u64,
    actor: &str,
) -> Result<ReconcileOutcome, WeftonError> {
    let mut outcome = ReconcileOutcome::default();
    let mut rows = launch_rows_for_space(state, project_id, space_id)?;
    let usage = read_usage(data_dir, space_id);
    if let Some(file) = usage.as_ref()
        && !file.tree_id.is_empty()
        && !rows
            .iter()
            .any(|row| row_text(row, "treeId") == file.tree_id)
    {
        record_applied(
            state,
            project_id,
            space_id,
            &file.tree_id,
            "cgroup_scope",
            "whole_space",
            budget,
            &LaunchBaseline::default(),
            actor,
            now_ms,
        )?;
        rows = launch_rows_for_space(state, project_id, space_id)?;
    }
    if rows.is_empty() {
        remove_recorded_space_stop_files(state, project_id, data_dir, space_id)?;
        return Ok(outcome);
    }
    let disk_walk = walk_space(data_dir, project_id, space_id, disk_root, false);
    // The walk is a lower bound even mid-pass: a half pass already over
    // the budget still stops the space, so no unconfirmed filter.
    let disk = disk_walk.as_ref();
    if let Some(measured) = disk {
        wefton_process::space_disk::note_look_total(space_id, measured.total);
    }
    let last = rows.len() - 1;
    let mut open_rows = 0;
    for (index, row) in rows.iter().enumerate() {
        let tree_id = row_text(row, "treeId");
        let file = usage.as_ref().filter(|file| file.tree_id == tree_id);
        // A process can be closed before the persisted sample is relayed
        // to the books. Keep the original amounts on retry.
        if let Some((resource, observed, limit)) = file.and_then(UsageFile::disk_stop)
            && record_disk_limit_stop(
                state, project_id, space_id, &tree_id, resource, observed, limit, now_ms,
            )?
            .is_some()
        {
            outcome.breaches.push(format!("{resource}:{tree_id}"));
        }
        if row_is_closed(row) {
            continue;
        }
        open_rows += 1;
        let epoch = row_number(row, "launchEpoch");
        let row_at = row_number(row, "atMs");
        let is_latest = index == last;
        let cgroup = file.map(|f| f.cgroup.clone()).unwrap_or_default();
        let fresh = file.is_some_and(|f| usage_fresh(f, now_ms));
        // An active disk stop applies to the latest launch only.
        if is_latest && let Some(disk) = disk.as_ref() {
            // The limit counts the walked total plus the held-open blocks,
            // one sum everywhere.
            let over_bytes = budget.disk.amount > 0 && disk.total >= budget.disk.amount;
            let over_entries =
                budget.entries.amount > 0 && disk.walk.seat_entries() >= budget.entries.amount;
            if over_bytes || over_entries {
                let live = fresh
                    && !cgroup.is_empty()
                    && !wefton_process::space_observe::cgroup_procs_empty(Path::new(&cgroup));
                if live {
                    let stop = if over_bytes {
                        LimitStop::new(
                            LimitResource::Disk,
                            Some(disk.total),
                            Some(budget.disk.amount),
                        )
                    } else {
                        LimitStop::new(
                            LimitResource::Entries,
                            Some(disk.walk.seat_entries()),
                            Some(budget.entries.amount),
                        )
                    };
                    outcome.killed = wefton_process::space_observe::stop_from_reconcile(
                        data_dir,
                        space_id,
                        &tree_id,
                        Path::new(&cgroup),
                        &stop,
                        std::time::Instant::now()
                            + std::time::Duration::from_millis(
                                wefton_isolation_rules::space_budget::LAUNCH_CLEANUP_MS,
                            ),
                    );
                }
                let disk_answer = limit_state(&disk_evidence(true, true));
                if over_bytes
                    && record_breach_if_absent(
                        state,
                        project_id,
                        &BreachParams {
                            space_id,
                            tree_id: &tree_id,
                            epoch,
                            resource: "disk",
                            limit_value: &budget.disk.value,
                            unit: "bytes",
                            observed_value: &format_bytes(disk.total),
                            enforcement: disk_answer.state,
                            action: "stopped",
                            detected_by: if live { "disk_sample" } else { "reconcile" },
                        },
                        actor,
                        now_ms,
                    )?
                    .is_some()
                {
                    outcome.breaches.push(format!("disk:{tree_id}"));
                }
                if over_entries
                    && record_breach_if_absent(
                        state,
                        project_id,
                        &BreachParams {
                            space_id,
                            tree_id: &tree_id,
                            epoch,
                            resource: "disk_entries",
                            limit_value: &budget.entries.value,
                            unit: "entries",
                            observed_value: &format!("{} entries", disk.walk.seat_entries()),
                            enforcement: disk_answer.state,
                            action: "stopped",
                            detected_by: if live { "disk_sample" } else { "reconcile" },
                        },
                        actor,
                        now_ms,
                    )?
                    .is_some()
                {
                    outcome.breaches.push(format!("disk_entries:{tree_id}"));
                }
            }
        }
        let stale_window = wefton_process::space_observe::SAMPLE_PERIOD_MS
            * wefton_process::space_observe::STALE_PERIODS;
        let row_age_ms = now_ms.saturating_sub(row_at);
        if !is_latest {
            // Superseded: its scope is gone. Try a final read if it still exists.
            let finals = final_facts_for(&cgroup);
            let recorded = finalise_launch(
                state,
                project_id,
                space_id,
                &tree_id,
                &finals,
                "superseded",
                actor,
                now_ms,
            )?;
            outcome.breaches.extend(recorded);
            outcome.closed.push(row.id.clone());
            remove_empty_scope(&cgroup);
        } else if !fresh && row_age_ms > stale_window {
            // Latest tree provably gone or left behind after a crash: read
            // the left scope if it still exists, close, remove it.
            let cgroup_gone =
                cgroup.is_empty() || !Path::new(&cgroup).join("cgroup.procs").exists();
            if cgroup_gone || wefton_process::space_observe::cgroup_procs_empty(Path::new(&cgroup))
            {
                let finals = final_facts_for(&cgroup);
                let recorded = finalise_launch(
                    state,
                    project_id,
                    space_id,
                    &tree_id,
                    &finals,
                    "tree_gone",
                    actor,
                    now_ms,
                )?;
                outcome.breaches.extend(recorded);
                outcome.closed.push(row.id.clone());
                remove_empty_scope(&cgroup);
            }
        }
    }
    // The stop files go with the space's launches: once every row this
    // pass saw open is closed, the lock and pending files are removed,
    // and the stop file itself goes only once the victim's end is
    // recorded with its reason (a victim in another process may still
    // be reading it).
    if open_rows == outcome.closed.len() {
        remove_recorded_space_stop_files(state, project_id, data_dir, space_id)?;
    }
    Ok(outcome)
}

fn final_facts_for(cgroup: &str) -> FinalFacts {
    if cgroup.is_empty() || !Path::new(cgroup).is_dir() {
        return FinalFacts {
            cgroup: cgroup.to_string(),
            sample: None,
            read_ok: false,
        };
    }
    let sample = wefton_process::space_observe::sample_cgroup(Path::new(cgroup));
    let read_ok = sample.oom_kill.is_some() || sample.pids_max_events.is_some();
    FinalFacts {
        cgroup: cgroup.to_string(),
        sample: Some(sample),
        read_ok,
    }
}

fn remove_empty_scope(cgroup: &str) {
    if cgroup.is_empty() {
        return;
    }
    let path = Path::new(cgroup);
    if path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.ends_with(".scope"))
        && wefton_process::space_observe::cgroup_procs_empty(path)
    {
        let _ = std::fs::remove_dir(path);
    }
}

/// The host floor: what the walk cannot see (deleted files held open
/// still fill the disk) is caught here, not by the count. When free space
/// of the data disk drops below the disk floor, the live space that grew
/// most since its last look is stopped, and the reason says so. A space
/// without a baseline only notes one this round; when nothing grew, the
/// filler sits outside the spaces and nothing is stopped.
fn floor_stop_for_project(
    state: &dyn wefton_state_ports::store::StatePorts,
    data_dir: &Path,
    project_id: &str,
    spaces: &[(String, String, Option<String>)],
    now_ms: u64,
    actor: &str,
) -> FloorOutcome {
    let free = wefton_host_state::storage_report::volume_free_bytes(data_dir);
    let Some(free) = free else {
        return FloorOutcome::Clear;
    };
    floor_stop_for_project_with_free(state, data_dir, project_id, spaces, now_ms, actor, free)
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

/// The floor pass with the free bytes injected: production reads the data
/// disk, tests inject a full one.
fn floor_stop_for_project_with_free(
    state: &dyn wefton_state_ports::store::StatePorts,
    data_dir: &Path,
    project_id: &str,
    spaces: &[(String, String, Option<String>)],
    now_ms: u64,
    actor: &str,
    free: u64,
) -> FloorOutcome {
    use wefton_process::space_disk::FloorDecision;
    let floor = wefton_policy_rules::policy_limits::DISK_FLOOR_BYTES;
    if free >= floor {
        return FloorOutcome::Clear;
    }
    struct Candidate {
        space_id: String,
        tree_id: String,
        cgroup: String,
        growth: Option<u64>,
        partial: bool,
    }
    let mut measured: Vec<Candidate> = Vec::new();
    for (space_id, _, worktree) in spaces {
        // Only a live tree can fill the disk: a fresh usage sample of a
        // tree that still holds processes.
        let live = read_usage(data_dir, space_id).filter(|file| {
            !file.tree_id.is_empty()
                && usage_fresh(file, now_ms)
                && !file.cgroup.is_empty()
                && !wefton_process::space_observe::cgroup_procs_empty(Path::new(&file.cgroup))
        });
        let Some(file) = live else {
            continue;
        };
        // Launch-time reconciliation measures seats. The running watch
        // accounts for kept build growth through its own samples.
        let Some(measured_space) = walk_space(
            data_dir,
            project_id,
            space_id,
            worktree.as_deref().map(Path::new),
            false,
        ) else {
            continue;
        };
        let previous = wefton_process::space_disk::last_look_total(space_id);
        wefton_process::space_disk::note_look_total(space_id, measured_space.total);
        measured.push(Candidate {
            space_id: space_id.clone(),
            tree_id: file.tree_id.clone(),
            cgroup: file.cgroup.clone(),
            growth: previous.map(|prev| measured_space.total.saturating_sub(prev)),
            partial: measured_space.partial,
        });
    }
    let looks: Vec<wefton_process::space_disk::FloorCandidate> = measured
        .iter()
        .map(|candidate| wefton_process::space_disk::FloorCandidate {
            space_id: candidate.space_id.clone(),
            growth: candidate.growth,
            partial: candidate.partial,
        })
        .collect();
    match wefton_process::space_disk::decide_floor(free, floor, &looks) {
        FloorDecision::Clear => FloorOutcome::Clear,
        FloorDecision::Stop { space_id, growth } => {
            let Some(victim) = measured
                .iter()
                .find(|candidate| candidate.space_id == space_id)
            else {
                return FloorOutcome::Clear;
            };
            let limit = if growth.is_some() {
                LimitResource::DiskFloor
            } else {
                LimitResource::DiskFloorUnseen
            };
            let rows = launch_rows_for_space(state, project_id, &victim.space_id).ok();
            let row = rows.as_ref().and_then(|rows| {
                rows.iter()
                    .rev()
                    .find(|row| !row_is_closed(row))
                    .or_else(|| rows.last())
            });
            let tree_id = row.map(|row| row_text(row, "treeId")).unwrap_or_default();
            let epoch = row.map(|row| row_number(row, "launchEpoch")).unwrap_or(0);
            let killed = wefton_process::space_observe::stop_from_reconcile(
                data_dir,
                &victim.space_id,
                &victim.tree_id,
                Path::new(&victim.cgroup),
                &LimitStop::new(limit, Some(free), Some(floor)),
                std::time::Instant::now()
                    + std::time::Duration::from_millis(
                        wefton_isolation_rules::space_budget::LAUNCH_CLEANUP_MS,
                    ),
            );
            let answer = limit_state(&disk_evidence(true, true));
            let observed = if let Some(grew) = growth {
                format!(
                    "data disk free {} below floor {}; {} grew most (+{})",
                    format_bytes(free),
                    format_bytes(floor),
                    victim.space_id,
                    format_bytes(grew),
                )
            } else {
                format!(
                    "data disk free {} below floor {}; {} size cannot be seen (a folder cannot be listed)",
                    format_bytes(free),
                    format_bytes(floor),
                    victim.space_id,
                )
            };
            let tag = if tree_id.is_empty() {
                victim.tree_id.clone()
            } else {
                tree_id.clone()
            };
            record_breach_if_absent(
                state,
                project_id,
                &BreachParams {
                    space_id: &victim.space_id,
                    tree_id: if tree_id.is_empty() {
                        &victim.tree_id
                    } else {
                        &tree_id
                    },
                    epoch,
                    resource: "disk_floor",
                    limit_value: &format_bytes(floor),
                    unit: "bytes",
                    observed_value: &observed,
                    enforcement: answer.state,
                    action: if killed { "stopped" } else { "stop_refused" },
                    detected_by: "disk_floor",
                },
                actor,
                now_ms,
            )
            .ok()
            .flatten();
            FloorOutcome::Stopped {
                space_id: victim.space_id.clone(),
                tag: format!("disk_floor:{tag}"),
                killed,
            }
        }
        FloorDecision::Wait { reason: _ } => {
            // Rule (c): nobody is stopped, but no new launch may pile on.
            // One idempotent marker row per tree, so the leader hears the
            // wait reason once no matter how many launches queue behind it.
            let reason = "data disk free space is below the floor, and no space grew enough to be the filler, so new launches wait; free space on the data disk and retry / 資料磁碟可用空間已低於下限，且沒有空間增長到足以判定為填充者，因此新的啟動等待；請釋放資料磁碟空間後重試"
                .to_string();
            if let Some((launching, _, _)) = spaces.first() {
                let file = read_usage(data_dir, launching)
                    .filter(|file| !file.tree_id.is_empty() && usage_fresh(file, now_ms));
                let (tree_id, epoch) = file
                    .map(|file| {
                        let epoch = launch_rows_for_space(state, project_id, launching)
                            .ok()
                            .and_then(|rows| {
                                rows.iter()
                                    .rev()
                                    .find(|row| row_text(row, "treeId") == file.tree_id)
                                    .map(|row| row_number(row, "launchEpoch"))
                            })
                            .unwrap_or(0);
                        (file.tree_id, epoch)
                    })
                    .unwrap_or_default();
                let answer = limit_state(&disk_evidence(true, true));
                record_breach_if_absent(
                    state,
                    project_id,
                    &BreachParams {
                        space_id: launching,
                        tree_id: &tree_id,
                        epoch,
                        resource: "disk_floor",
                        limit_value: &format_bytes(floor),
                        unit: "bytes",
                        observed_value: &reason,
                        enforcement: answer.state,
                        action: "waiting",
                        detected_by: "disk_floor",
                    },
                    actor,
                    now_ms,
                )
                .ok()
                .flatten();
            }
            FloorOutcome::Wait { reason }
        }
    }
}

/// Reconcile every space of a project: the binding space with its disk
/// sample, the others on counters alone (cheap). Best-effort per space: one
/// bad row never blocks the rest.
#[allow(clippy::too_many_arguments)]
pub fn reconcile_project(
    state: &dyn wefton_state_ports::store::StatePorts,
    data_dir: &Path,
    project_id: &str,
    spaces: &[(String, String, Option<String>)],
    stored_limits: &JsonValue,
    sandbox: Option<&wefton_isolation_rules::iso_policy::SandboxPolicy>,
    disk_for: Option<&str>,
    now_ms: u64,
    actor: &str,
) -> BTreeMap<String, ReconcileOutcome> {
    let host = wefton_isolation_rules::space_budget::HostCaps::linux();
    let mut outcomes = BTreeMap::new();
    for (space_id, role, worktree) in spaces {
        let review_builds = review_builds_for(state, project_id, role);
        let Ok(budget) = wefton_isolation_rules::space_budget::resolve_with(
            stored_limits,
            sandbox,
            role,
            &host,
            &wefton_isolation_rules::space_budget::ResolveOpts {
                review_builds,
                is_check: false,
            },
        ) else {
            continue;
        };
        let disk_root = if disk_for == Some(space_id.as_str()) {
            worktree.as_deref().map(Path::new)
        } else {
            None
        };
        if let Ok(outcome) = reconcile_space(
            state, data_dir, project_id, space_id, &budget, disk_root, now_ms, actor,
        ) {
            outcomes.insert(space_id.clone(), outcome);
        }
    }
    match floor_stop_for_project(state, data_dir, project_id, spaces, now_ms, actor) {
        FloorOutcome::Clear => {}
        FloorOutcome::Stopped {
            space_id,
            tag,
            killed,
        } => {
            let outcome = outcomes.entry(space_id).or_default();
            outcome.killed = killed;
            outcome.breaches.push(tag);
        }
        FloorOutcome::Wait { reason } => {
            // New launches wait with the reason instead of piling on: the
            // launching space carries it out of the reconcile.
            let launching = disk_for
                .filter(|space| spaces.iter().any(|(id, _, _)| id.as_str() == *space))
                .or_else(|| spaces.first().map(|(id, _, _)| id.as_str()));
            if let Some(launching) = launching {
                outcomes
                    .entry(launching.to_string())
                    .or_default()
                    .floor_wait = Some(reason);
            }
        }
    }
    outcomes
}

/// One measure of what a space holds on the disk: its work folder, the kept
/// build slot bound into its sandboxes, and the scratch folder of its seat
/// (kind `temp`). The walk counts those roots to the end over several
/// bounded [`DiskWalker`] looks on one walker, which keeps its position,
/// plus the allocated blocks its own processes hold open without a name.
/// A part that could not be read is named as not counted: the total
/// is a lower bound with a mark, never zero and never silently complete.
/// Only a deadline spent mid-pass leaves the count unconfirmed, so the
/// spaces view says "still counting" only while that is true. The live
/// view includes the kept slot separately; the pre-launch reconcile
/// and floor passes use the same measurement for the seat only.
///
/// [`DiskWalker`]: wefton_process::space_disk::DiskWalker
fn walk_space(
    data_dir: &Path,
    project_id: &str,
    space_id: &str,
    work: Option<&Path>,
    include_kept: bool,
) -> Option<wefton_process::space_disk::MeasuredSpace> {
    let mut roots = space_measure_roots(
        data_dir,
        project_id,
        space_id,
        work.and_then(|work| work.to_str()),
    );
    if !include_kept {
        roots.retain(|root| !root.is_kept_build());
    }
    if roots.is_empty() {
        return None;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let walk = wefton_process::space_disk::walk_roots(&roots, deadline);
    // The held-open blocks come from the space's own live scope, if the
    // usage file names one; readers with no live scope walk alone.
    let cgroup = read_usage(data_dir, space_id)
        .map(|file| file.cgroup)
        .unwrap_or_default();
    let held = match (
        cgroup.is_empty(),
        wefton_process::space_disk::data_device(data_dir),
    ) {
        (false, Some(dev)) => {
            wefton_process::space_disk::held_open_usage(Path::new(&cgroup), dev, &roots, deadline)
        }
        _ => Default::default(),
    };
    let total = walk.seat_allocated().saturating_add(held.seat);
    let partial = !walk.exact;
    Some(wefton_process::space_disk::MeasuredSpace {
        walk,
        held_open: held.seat,
        total,
        partial,
    })
}

/// `1.2 GiB`, `512 MiB`, `7 B`: the one human size format for text output.
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// `2026-11-14` (UTC) for a millisecond timestamp. Standard library
/// only: days since the epoch to a civil date.
pub fn format_day(at_ms: u64) -> String {
    let days = (at_ms / 86_400_000) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let month_part = (5 * doy + 2) / 153;
    let day = doy - (153 * month_part + 2) / 5 + 1;
    let month = if month_part < 10 {
        month_part + 3
    } else {
        month_part - 9
    };
    year += i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// `2 s ago`, `5 min ago`, `just now`.
pub fn format_age(age_ms: u64) -> String {
    if age_ms < 1000 {
        "just now".to_string()
    } else if age_ms < 60_000 {
        format!("{} s ago", age_ms / 1000)
    } else if age_ms < 3_600_000 {
        format!("{} min ago", age_ms / 60_000)
    } else {
        format!("{} h ago", age_ms / 3_600_000)
    }
}

/// No space with this id in this project.
pub fn unknown_space(space_id: &str) -> WeftonError {
    use wefton_contracts::printed_commands::PrintedCommand;
    let list = PrintedCommand::limits_spaces(None).render("wefton");
    WeftonError {
        code: ErrorCode::NotFound,
        message: format!(
            "No space with this id in this project; list spaces with: {list} / 此專案沒有這個空間 ID；請用 {list} 列出空間"
        ),
        details: BTreeMap::from([
            ("reason".into(), text("space_unknown")),
            ("space".into(), text(space_id)),
        ]),
    }
}

/// Launch refused: this space's limit container is already bound to another
/// live space.
pub fn container_shared(space_id: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: "Launch refused: this space's limit container is already bound to another space / 已拒絕啟動：此空間的限額容器已綁定另一個空間"
            .into(),
        details: BTreeMap::from([
            ("reason".into(), text("space_limits_container_shared")),
            ("space".into(), text(space_id)),
        ]),
    }
}

/// Launch refused: this host cannot hard-cap a resource for this space.
pub fn limits_unenforceable(resource: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!(
            "Launch refused: this host cannot hard-cap {resource} for this space / 已拒絕啟動：此主機無法對此空間的 {resource} 設定硬性上限"
        ),
        details: BTreeMap::from([
            ("reason".into(), text("space_limits_unenforceable")),
            ("resource".into(), text(resource)),
        ]),
    }
}

/// Turn-outcome message for a limit breach: the stable token, the English
/// line, and the Traditional Chinese line. `None` for resources with no
/// breach message.
pub fn breach_turn_message(resource: &str) -> Option<(&'static str, &'static str, &'static str)> {
    match resource {
        "memory" => Some((
            "space_memory_cap",
            "The space exceeded its memory cap and was stopped",
            "空間超出記憶體上限，已停止",
        )),
        "processes" => Some((
            "space_process_cap",
            "The space stayed at its process cap and was stopped",
            "空間持續達到處理程序上限，已停止",
        )),
        "disk" => Some((
            "space_disk_budget",
            "The space exceeded its disk budget and was stopped",
            "空間超出磁碟預算，已停止",
        )),
        "disk_entries" => Some((
            "space_disk_entries",
            "The space counted more entries than its cap and was stopped",
            "空間項目數超出上限，已停止",
        )),
        "disk_floor" => Some((
            "space_disk_floor",
            "The data disk ran below its free-space floor and this space had grown most, so it was stopped",
            "資料磁碟可用空間低於下限，此空間增長最多，因此停止",
        )),
        "kept_builds" => Some((
            "space_kept_build_cap",
            "The kept build folder exceeded its cache cap and the turn was stopped",
            "保留的建置資料夾超出快取上限，回合已停止",
        )),
        "kept_build_entries" => Some((
            "space_kept_build_entries",
            "The kept build folder counted more entries than its cap and the turn was stopped",
            "保留的建置資料夾項目數超出上限，回合已停止",
        )),
        "kept_build_depth" => Some((
            "space_kept_build_depth",
            "The build folder is deeper than wefton can bound and the turn was stopped",
            "建置資料夾深度超出 wefton 可測量的上限，回合已停止",
        )),
        "kept_build_unreadable" => Some((
            "space_kept_build_unreadable",
            "The build folder could not be read and the turn was stopped",
            "無法讀取建置資料夾，回合已停止",
        )),
        "disk_floor_unseen" => Some((
            "space_disk_floor_unseen",
            "The data disk ran below its free-space floor and the turn's folders could not be listed",
            "資料磁碟可用空間低於下限，且無法列出此回合的資料夾",
        )),
        "launch_timeout" => Some((
            "space_launch_timeout",
            "The launch did not become ready in time and was stopped",
            "啟動未在時限內就緒，已停止",
        )),
        _ => None,
    }
}

/// One applied resource. `enforcement` is the limit state answered at the
/// moment of the question, `reason` its stable reason token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedResource {
    pub value: String,
    pub amount: u64,
    pub unit: String,
    pub enforcement: String,
    pub reason: String,
}

/// The applied section of one space: `applied` (an open launch), `closed`
/// (the last launch ended), `unknown` (a launch was recorded but its limits
/// were never read back from the running scope), or `not_applied` (no
/// launch was ever recorded; fail-closed, hence the fallback).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedView {
    pub status: String,
    pub tree_id: Option<String>,
    pub epoch: Option<u64>,
    pub mechanism: Option<String>,
    pub container_ref: Option<String>,
    pub coverage: Option<String>,
    pub fallback: String,
    pub memory: Option<AppliedResource>,
    pub cpu_quota_bp: Option<u64>,
    /// The weight the launch recorded: what the scope carries when no
    /// per-scope quota applies. The live budget may resolve differently
    /// on another machine; the applied line names what the scope got.
    pub cpu_weight: Option<u32>,
    pub cpu_enforcement: Option<String>,
    pub cpu_reason: Option<String>,
    pub processes: Option<AppliedResource>,
    pub disk: Option<AppliedResource>,
    pub entries: Option<AppliedResource>,
    pub launch_timeout_ms: Option<u64>,
    pub turn_deadline_ms: Option<u64>,
    /// For a closed launch: whether the final counter read succeeded.
    pub breaches_known: Option<bool>,
    /// Stored final peaks of a closed launch: what the last turn used at
    /// most. `None` for rows that predate peak storage and for open rows.
    pub final_memory_peak: Option<u64>,
    pub final_pids_peak: Option<u64>,
    pub final_cpu_used_usec: Option<u64>,
}

/// Live counters: `recorded`, `stale` (values withheld), `unconfirmed`
/// (present but unparsable), or `not_measured` (no sample yet).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LiveKindUsage {
    pub allocated: u64,
    pub partial: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LiveDisk {
    pub total_allocated: u64,
    /// Allocated bytes held open without a name by the scope's own
    /// processes: counted in the total above, shown as `of it N held open`.
    pub held_open_bytes: u64,
    pub total_logical: u64,
    pub entries: u64,
    pub kept_entries: u64,
    pub kept_cache_bytes: u64,
    /// The kept folder's own entry cap (setting
    /// `retention.build_cache_project_entries`, else the default).
    pub kept_entries_cap: u64,
    pub by_kind: BTreeMap<String, LiveKindUsage>,
    pub unreadable_entries: u64,
    pub links_skipped: u64,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveView {
    pub status: String,
    pub sampled_at_ms: Option<u64>,
    pub age_ms: Option<u64>,
    pub memory_current: Option<u64>,
    pub memory_peak: Option<u64>,
    pub cpu_used_usec: Option<u64>,
    pub cpu_throttled_usec: Option<u64>,
    pub cpu_slowed: bool,
    pub cpu_slowed_pool: bool,
    pub pids_current: Option<u64>,
    pub pids_peak: Option<u64>,
    pub at_cap_memory: bool,
    pub at_cap_processes: bool,
    pub disk: Option<LiveDisk>,
    pub disk_status: String,
    /// Whole percent of the disk budget now used (`None` when unmeasured
    /// or the budget is zero).
    pub disk_pct: Option<u64>,
    /// True once use reaches [`DISK_WARN_PCT`] of the disk budget.
    pub disk_near_budget: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreachView {
    pub id: String,
    pub resource: String,
    pub limit_value: String,
    pub unit: String,
    pub observed_value: String,
    pub enforcement: String,
    pub action: String,
    pub detected_by: String,
    pub at_ms: u64,
}

/// The last agent turn of a space: the last launch row that is not a
/// check row, plus the breaches recorded for its tree. What the spaces view
/// says about the last turn after it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastTurnView {
    pub tree_id: String,
    pub epoch: u64,
    pub closed: bool,
    pub memory_value: String,
    pub processes_value: u64,
    pub processes_unit: String,
    pub cpu_quota_bp: u64,
    pub disk_value: String,
    pub memory_peak: Option<u64>,
    pub pids_peak: Option<u64>,
    /// Breaches recorded for this tree (untruncated count).
    pub breaches: u64,
    /// Whether the final counter read succeeded (`None` while open).
    pub breaches_known: Option<bool>,
    /// Newest breach of this tree, when there is one.
    pub latest_breach_at_ms: Option<u64>,
    /// Resource and action of the newest breach, when there is one. An
    /// action of `stopped` means the turn ended on this breach.
    pub latest_breach_resource: Option<String>,
    pub latest_breach_action: Option<String>,
}

/// One space of the inventory.
pub struct InventorySpace {
    pub space_id: String,
    pub role: String,
    pub worktree: Option<String>,
    pub budget: SpaceBudget,
    /// `running` (a fresh sample), `idle` (nothing runs now), `never_started`
    /// (no launch since the limits update), or `unknown` (a stale sample of
    /// a possibly live tree, a launch without any sample, or a sample
    /// without a launch row).
    pub state: String,
    pub applied: AppliedView,
    pub live: LiveView,
    pub last_turn: Option<LastTurnView>,
    pub breaches: Vec<BreachView>,
    pub breaches_truncated: bool,
    pub pending_next_launch: bool,
}

/// The applied section of the latest launch row: the one computed view.
/// Status, container reference and every enforcement word are computed at
/// the moment of the question from the row plus the newest observation of
/// the same launch (matching tree id). No observation yet reads as not
/// known yet. A closed row answers from its final read-back facts.
fn applied_view(
    rows: &[wefton_state_ports::store::StoredRecord],
    usage: Option<&UsageFile>,
    disk_walk: Option<&wefton_process::space_disk::DiskUsage>,
    now_ms: u64,
) -> AppliedView {
    let none = || AppliedView {
        status: "not_applied".to_string(),
        tree_id: None,
        epoch: None,
        mechanism: None,
        container_ref: None,
        coverage: None,
        fallback: "launch_refused".to_string(),
        memory: None,
        cpu_quota_bp: None,
        cpu_weight: None,
        cpu_enforcement: None,
        cpu_reason: None,
        processes: None,
        disk: None,
        entries: None,
        launch_timeout_ms: None,
        turn_deadline_ms: None,
        breaches_known: None,
        final_memory_peak: None,
        final_pids_peak: None,
        final_cpu_used_usec: None,
    };
    let Some(row) = rows.last() else {
        return none();
    };
    let closed = row_is_closed(row);
    let file = usage.filter(|file| file.tree_id == row_text(row, "treeId"));
    let status = if closed {
        "closed".to_string()
    } else if file.is_some() {
        "applied".to_string()
    } else {
        "unknown".to_string()
    };
    let breaches_known = if closed {
        match row.fields.get("breachesKnown") {
            Some(JsonValue::Bool(value)) => Some(*value),
            _ => Some(false),
        }
    } else {
        None
    };
    let final_evidence = |resource: &'static str| -> LimitEvidence {
        let (limit, observed) = match resource {
            "memory" => (
                row.fields.get("finalMemoryMax").and_then(|v| {
                    if let JsonValue::Number(JsonNumber::Unsigned(n)) = v {
                        Some(*n)
                    } else {
                        None
                    }
                }),
                row.fields.contains_key("finalMemoryCurrent"),
            ),
            "cpu" => (
                row.fields.get("finalCpuQuota").and_then(|v| {
                    if let JsonValue::Number(JsonNumber::Unsigned(n)) = v {
                        Some(*n)
                    } else {
                        None
                    }
                }),
                row.fields.contains_key("finalCpuUsedUsec")
                    || row.fields.contains_key("finalCpuPeriod")
                    || row.fields.contains_key("finalMemoryCurrent"),
            ),
            "processes" => (
                row.fields.get("finalPidsMax").and_then(|v| {
                    if let JsonValue::Number(JsonNumber::Unsigned(n)) = v {
                        Some(*n)
                    } else {
                        None
                    }
                }),
                row.fields.contains_key("finalPidsCurrent"),
            ),
            _ => (None, false),
        };
        // Closed rows answer from final facts as read at close time.
        LimitEvidence {
            resource,
            limit,
            sample_age_ms: Some(0),
            observed,
        }
    };
    let answer = |resource: &'static str| -> (String, String) {
        let evidence = if closed {
            final_evidence(resource)
        } else {
            scope_evidence(resource, file, now_ms)
        };
        let answer = limit_state(&evidence);
        (answer.state.to_string(), answer.reason.to_string())
    };
    let disk_answer: (String, String) = {
        let answer = match disk_walk {
            Some(walk) => limit_state(&disk_evidence(
                true,
                walk.status != wefton_process::space_disk::DiskStatus::Unconfirmed,
            )),
            None => limit_state(&disk_evidence(false, false)),
        };
        (answer.state.to_string(), answer.reason.to_string())
    };
    let memory = answer("memory");
    let scope_quota = if closed {
        row_number_opt(row, "finalCpuQuota")
    } else {
        file.and_then(|file| file.cpu_quota)
    };
    let period = if closed {
        row_number_opt(row, "finalCpuPeriod")
    } else {
        file.and_then(|file| file.cpu_period)
    };
    let mut cpu = answer("cpu");
    // A measured period with no numeric quota is the kernel's "max" state.
    // Usage counters alone can also come from a scope with no CPU controller.
    let measured_weight = if closed {
        row_number_opt(row, "finalCpuWeight")
    } else {
        file.and_then(|file| file.cpu_weight)
    };
    let cpu_weight = measured_weight
        .filter(|&weight| {
            period.is_some()
                && (1..100).contains(&weight)
                && row_number_opt(row, "cpuWeight") == Some(weight)
        })
        .and_then(|weight| u32::try_from(weight).ok());
    if scope_quota.is_none() && cpu.0 == "sampled" && cpu_weight.is_some() {
        cpu = ("shared".into(), "shared_cpu_pool".into());
    }
    let processes = answer("processes");
    let container_ref = if closed {
        let value = row_text(row, "finalCgroup");
        if value.is_empty() { None } else { Some(value) }
    } else {
        file.map(|f| f.cgroup.clone()).filter(|c| !c.is_empty())
    };
    AppliedView {
        status,
        tree_id: Some(row_text(row, "treeId")),
        epoch: Some(row_number(row, "launchEpoch")),
        mechanism: Some(row_text(row, "mechanism")),
        container_ref,
        coverage: Some(row_text(row, "coverage")),
        fallback: "none".to_string(),
        memory: Some(AppliedResource {
            value: row_text(row, "memoryValue"),
            amount: row_number(row, "memoryBytes"),
            unit: "bytes".to_string(),
            enforcement: memory.0,
            reason: memory.1,
        }),
        cpu_quota_bp: scope_quota
            .zip(period)
            .filter(|&(_, period)| period > 0)
            .map(|(quota, period)| quota.saturating_mul(10_000) / period),
        cpu_weight,
        cpu_enforcement: Some(cpu.0),
        cpu_reason: Some(cpu.1),
        processes: Some(AppliedResource {
            value: row_number(row, "processesValue").to_string(),
            amount: row_number(row, "processesValue"),
            unit: row_text(row, "processesUnit"),
            enforcement: processes.0,
            reason: processes.1,
        }),
        disk: Some(AppliedResource {
            value: row_text(row, "diskValue"),
            amount: row_number(row, "diskBytes"),
            unit: "bytes".to_string(),
            enforcement: disk_answer.0.clone(),
            reason: disk_answer.1.clone(),
        }),
        entries: Some(AppliedResource {
            value: row_text(row, "entriesValue"),
            amount: row_number(row, "entriesLimit"),
            unit: "entries".to_string(),
            enforcement: disk_answer.0,
            reason: disk_answer.1,
        }),
        launch_timeout_ms: Some(row_number(row, "launchTimeoutMs")),
        turn_deadline_ms: Some(row_number(row, "turnDeadlineMs")),
        breaches_known,
        final_memory_peak: row_number_opt(row, "finalMemoryPeak"),
        final_pids_peak: row_number_opt(row, "finalPidsPeak"),
        final_cpu_used_usec: row_number_opt(row, "finalCpuUsedUsec"),
    }
}

#[allow(clippy::too_many_arguments)]
fn live_view(
    data_dir: &Path,
    space_id: &str,
    usage: Option<&UsageFile>,
    disk_walk: Option<&wefton_process::space_disk::MeasuredSpace>,
    budget: &SpaceBudget,
    applied_memory: Option<u64>,
    applied_disk: Option<u64>,
    kept_entries_cap: u64,
    now_ms: u64,
) -> LiveView {
    let stale_after = wefton_process::space_observe::SAMPLE_PERIOD_MS
        * wefton_process::space_observe::STALE_PERIODS;
    // `seen` carries the sample time even when stale; `fresh` carries live
    // counter values only. Stale values stay withheld, but their age shows.
    let (status, seen, fresh) = match usage.as_ref() {
        None => {
            let missing = wefton_process::space_observe::usage_path(data_dir, space_id)
                .is_none_or(|path| !path.exists());
            if missing {
                ("not_measured", None, None)
            } else {
                ("unconfirmed", None, None)
            }
        }
        Some(file) => {
            let age = now_ms.saturating_sub(file.sampled_at_ms);
            if age <= stale_after {
                (
                    "recorded",
                    Some((file.sampled_at_ms, age)),
                    Some((file, age)),
                )
            } else {
                ("stale", Some((file.sampled_at_ms, age)), None)
            }
        }
    };
    // Disk is sampled live at read time (a read-only walk writes nothing);
    // the walk ran once up front and is shared with the applied section.
    // The total counts the walked sum plus the held-open blocks.
    let disk_status = match disk_walk.as_ref() {
        None => "not_measured".to_string(),
        Some(measured)
            if measured.walk.status == wefton_process::space_disk::DiskStatus::Unconfirmed =>
        {
            "unconfirmed".to_string()
        }
        // Exactness comes from the walker's `exact`, nowhere else.
        Some(measured) if measured.walk.exact => "recorded".to_string(),
        Some(_) => "partial".to_string(),
    };
    // An unfinished pass shows its lower bound (the render says it is
    // still counting); only a missing walk shows nothing.
    let disk = disk_walk.map(|measured| {
        let walk = &measured.walk;
        LiveDisk {
            total_allocated: measured.total,
            held_open_bytes: measured.held_open,
            total_logical: walk.total_logical.saturating_sub(
                walk.by_kind
                    .get(wefton_process::space_disk::KIND_KEPT_BUILDS)
                    .map_or(0, |usage| usage.logical),
            ),
            entries: walk.seat_entries(),
            kept_entries: walk.kept_entries,
            kept_cache_bytes: walk.kept_charge,
            kept_entries_cap,
            by_kind: walk
                .by_kind
                .iter()
                .map(|(kind, usage)| {
                    (
                        kind.clone(),
                        LiveKindUsage {
                            allocated: usage.allocated,
                            partial: usage.partial,
                        },
                    )
                })
                .collect(),
            unreadable_entries: walk.unreadable_entries,
            links_skipped: walk.links_skipped,
            status: disk_status.clone(),
        }
    });
    let (memory, peak, cpu_used, cpu_throttled, pids, pids_peak) = match fresh {
        Some((file, _)) => (
            file.memory_current,
            file.memory_peak,
            file.cpu_used_usec,
            file.cpu_throttled_usec,
            file.pids_current,
            file.pids_peak,
        ),
        None => (None, None, None, None, None, None),
    };
    // At-cap compares against the running tree's cap (the applied row),
    // not the configured value: a mid-turn `limits set` does not move the
    // cgroup cap. Without an applied row the configured value stands in.
    let cap = applied_memory
        .filter(|amount| *amount > 0)
        .unwrap_or(budget.memory.amount);
    // The disk warning compares against the same effective cap: the
    // running tree's budget, else the configured one.
    let disk_cap = applied_disk
        .filter(|amount| *amount > 0)
        .unwrap_or(budget.disk.amount);
    let disk_total = disk.as_ref().map(|live| live.total_allocated);
    let disk_pct = match (disk_total, disk_cap) {
        (Some(total), cap) if cap > 0 => {
            Some((total as u128 * 100 / cap as u128).min(u128::from(u64::MAX)) as u64)
        }
        _ => None,
    };
    let disk_near_budget = match (disk_total, disk_cap) {
        (Some(total), cap) => {
            cap > 0 && (total as u128) * 100 >= (cap as u128) * (DISK_WARN_PCT as u128)
        }
        _ => false,
    };
    LiveView {
        status: status.to_string(),
        sampled_at_ms: seen.map(|(at, _)| at),
        age_ms: seen.map(|(_, age)| age),
        memory_current: memory,
        memory_peak: peak,
        cpu_used_usec: cpu_used,
        cpu_throttled_usec: cpu_throttled,
        cpu_slowed: fresh.is_some_and(|(file, _)| file.cpu_slowed),
        cpu_slowed_pool: fresh.is_some_and(|(file, _)| file.cpu_slowed_pool),
        pids_current: pids,
        pids_peak,
        at_cap_memory: memory
            .is_some_and(|current| cap > 0 && (current as u128) * 100 >= (cap as u128) * 99),
        at_cap_processes: match (pids, usage.as_ref().and_then(|file| file.pids_max)) {
            (Some(current), Some(max)) => max > 0 && current >= max,
            _ => false,
        },
        disk,
        disk_status,
        disk_pct,
        disk_near_budget,
    }
}

/// Build one space view. Pure read: no store row, no audit record, no signal.
#[allow(clippy::too_many_arguments)]
pub fn space_view(
    state: &dyn wefton_state_ports::store::StatePorts,
    data_dir: &Path,
    project_id: &str,
    space_id: &str,
    role: &str,
    worktree: Option<&str>,
    stored_limits: &JsonValue,
    sandbox: Option<&wefton_isolation_rules::iso_policy::SandboxPolicy>,
    now_ms: u64,
) -> Result<InventorySpace, WeftonError> {
    let host = wefton_isolation_rules::space_budget::HostCaps {
        windows: cfg!(windows),
        ..wefton_isolation_rules::space_budget::HostCaps::linux()
    };
    let review_builds = review_builds_for(state, project_id, role);
    let budget = wefton_isolation_rules::space_budget::resolve_with(
        stored_limits,
        sandbox,
        role,
        &host,
        &wefton_isolation_rules::space_budget::ResolveOpts {
            review_builds,
            is_check: false,
        },
    )?;
    let launches = launch_rows_for_space(state, project_id, space_id)?;
    // One usage read and one disk measure per view; both are pure reads,
    // and both sections share them so text and JSON answer from the same
    // facts. The measure counts the walked total plus the held-open blocks.
    let usage = read_usage(data_dir, space_id);
    let measured = walk_space(
        data_dir,
        project_id,
        space_id,
        worktree.map(Path::new),
        true,
    );
    let applied = applied_view(
        &launches,
        usage.as_ref(),
        measured.as_ref().map(|measured| &measured.walk),
        now_ms,
    );
    let applied_memory = applied.memory.as_ref().map(|memory| memory.amount);
    let applied_disk = applied.disk.as_ref().map(|disk| disk.amount);
    // The kept folder's own entry cap, from the same retention
    // resolver and setting the running watch enforces. Off Linux
    // there is no kept slot, so the cap never renders.
    #[cfg(target_os = "linux")]
    let kept_entries_cap = wefton_policy_rules::policy_limits::retention_limits_of(stored_limits)
        .ok()
        .and_then(|retention| {
            wefton_policy_rules::policy_limits::cargo_cache_settings(&retention).2
        })
        .unwrap_or(wefton_host_state::cargo_targets::DEFAULT_PROJECT_ENTRIES);
    #[cfg(not(target_os = "linux"))]
    let kept_entries_cap = 0;
    let live = live_view(
        data_dir,
        space_id,
        usage.as_ref(),
        measured.as_ref(),
        &budget,
        applied_memory,
        applied_disk,
        kept_entries_cap,
        now_ms,
    );
    // A final sample can stay fresh after closure. Keep the measurements
    // but never use them to resurrect a closed tree or a previous launch.
    let open_tree_dead = launches.last().is_some_and(|row| {
        if row_is_closed(row) {
            return false;
        }
        let file = usage
            .as_ref()
            .filter(|file| file.tree_id == row_text(row, "treeId"));
        file.is_some_and(|file| {
            !file.cgroup.is_empty()
                && wefton_process::space_observe::cgroup_procs_empty(Path::new(&file.cgroup))
        })
    });
    let state_text = if applied.status == "closed" || open_tree_dead {
        "idle"
    } else if live.status == "recorded" && (launches.is_empty() || applied.status == "applied") {
        "running"
    } else if launches.is_empty() {
        if usage.is_some() {
            "unknown"
        } else {
            "never_started"
        }
    } else {
        "unknown"
    };
    let all_breaches = breach_rows_for_space(state, project_id, space_id)?;
    // The last agent turn: the last row that is not a check row. Checks
    // share the space's rows but are not turns.
    let last_turn = launches
        .iter()
        .rev()
        .find(|row| !row_text(row, "treeId").starts_with("check-"))
        .map(|row| {
            let tree_id = row_text(row, "treeId");
            let tree_breaches: Vec<&wefton_state_ports::store::StoredRecord> = all_breaches
                .iter()
                .filter(|breach| row_text(breach, "treeId") == tree_id)
                .collect();
            let closed = row_is_closed(row);
            LastTurnView {
                tree_id,
                epoch: row_number(row, "launchEpoch"),
                closed,
                memory_value: row_text(row, "memoryValue"),
                processes_value: row_number(row, "processesValue"),
                processes_unit: row_text(row, "processesUnit"),
                cpu_quota_bp: row_number(row, "cpuQuotaBp"),
                disk_value: row_text(row, "diskValue"),
                memory_peak: row_number_opt(row, "finalMemoryPeak"),
                pids_peak: row_number_opt(row, "finalPidsPeak"),
                breaches: tree_breaches.len() as u64,
                breaches_known: if closed {
                    match row.fields.get("breachesKnown") {
                        Some(JsonValue::Bool(value)) => Some(*value),
                        _ => Some(false),
                    }
                } else {
                    None
                },
                // Breach rows arrive newest first.
                latest_breach_at_ms: tree_breaches
                    .first()
                    .map(|breach| row_number(breach, "atMs")),
                latest_breach_resource: tree_breaches
                    .first()
                    .map(|breach| row_text(breach, "resource"))
                    .filter(|resource| !resource.is_empty()),
                latest_breach_action: tree_breaches
                    .first()
                    .map(|breach| row_text(breach, "action"))
                    .filter(|action| !action.is_empty()),
            }
        });
    let breaches_truncated = all_breaches.len() > MAX_BREACHES_SHOWN;
    let breaches = all_breaches
        .into_iter()
        .take(MAX_BREACHES_SHOWN)
        .map(|row| BreachView {
            id: row.id.clone(),
            resource: row_text(&row, "resource"),
            limit_value: row_text(&row, "limitValue"),
            unit: row_text(&row, "unit"),
            observed_value: row_text(&row, "observedValue"),
            enforcement: row_text(&row, "enforcement"),
            action: row_text(&row, "action"),
            detected_by: row_text(&row, "detectedBy"),
            at_ms: row_number(&row, "atMs"),
        })
        .collect();
    // Configured limits differ from the limits the live launch was
    // started with. Needs no observation and no stored status. A check may
    // ask for less than the space is allowed: that is no pending change.
    let check_is_last = launches
        .last()
        .is_some_and(|row| row_text(row, "treeId").starts_with("check-"));
    // The CPU comparison uses what the launch really sets on the scope
    // (the cap, else the role's own quota for an unshared role, else
    // nothing): comparing with the cap alone reports a change pending
    // for every unshared role for ever. Other systems' launches set no
    // cgroup quota, so they keep the stored cap comparison.
    #[cfg(target_os = "linux")]
    let expected_cpu_quota_bp =
        wefton_isolation_rules::space_budget::expected_scope_quota_bp(&budget);
    #[cfg(not(target_os = "linux"))]
    let expected_cpu_quota_bp = budget.cpu_scope_cap_bp;
    let pending_next_launch = !check_is_last
        && applied.status != "closed"
        && applied.status != "not_applied"
        && (applied
            .memory
            .as_ref()
            .is_some_and(|memory| memory.amount != budget.memory.amount)
            || applied.cpu_quota_bp != expected_cpu_quota_bp
            || applied
                .processes
                .as_ref()
                .is_some_and(|pids| pids.amount != budget.processes.amount)
            || applied
                .disk
                .as_ref()
                .is_some_and(|disk| disk.amount != budget.disk.amount));
    Ok(InventorySpace {
        space_id: space_id.to_string(),
        role: role.to_string(),
        worktree: worktree.map(str::to_string),
        budget,
        state: state_text.to_string(),
        applied,
        live,
        last_turn,
        breaches,
        breaches_truncated,
        pending_next_launch,
    })
}

fn ms_to_human(usec: u64) -> String {
    if usec < 1000 {
        format!("{usec} us")
    } else if usec < 60_000_000 {
        format!("{} ms", usec / 1000)
    } else {
        format!("{} s", usec / 1_000_000)
    }
}

/// Plain words first, then one line per space and resource. The state line
/// and the last-turn summary say what is true in English and Traditional
/// Chinese; the resource lines keep the machine tokens the JSON form
/// carries, except the never-started segment, which reads as a fault and
/// is plain words in text (the JSON form keeps `not_applied`).
pub fn render_text(project_id: &str, spaces: &[InventorySpace], cpu_degraded: bool) -> String {
    let mut out = format!("project {project_id} spaces {}\n", spaces.len());
    for space in spaces {
        let id = &space.space_id;
        let role = &space.role;
        let age = space
            .live
            .age_ms
            .map(format_age)
            .unwrap_or_else(|| space.live.status.clone());
        let applied = &space.applied;
        // State: what is true right now, in plain words.
        match space.state.as_str() {
            "running" => out.push_str(&format!(
                "{id} {role} running: a sandbox is running now / 執行中：沙盒正在運行\n"
            )),
            "idle" => out.push_str(&format!(
                "{id} {role} idle: no sandbox is running now / 閒置：目前沒有沙盒在運行\n"
            )),
            "never_started" => out.push_str(&format!(
                "{id} {role} never started since the limits update / 自限額更新後尚未啟動\n"
            )),
            _ if applied.status == "not_applied" => out.push_str(&format!(
                "{id} {role} ran before, but no launch was recorded / 曾經運行，但沒有啟動紀錄\n"
            )),
            _ if space.live.status == "stale" => out.push_str(&format!(
                "{id} {role} stale: last sample {age} ago, running state unknown / 取樣過時：上次取樣為 {age} 前，運行狀態未知\n"
            )),
            _ => out.push_str(&format!(
                "{id} {role} no sample yet / 尚無取樣\n"
            )),
        }
        // Memory.
        let cfg = &space.budget.memory;
        let mut line = format!("{id} {role} memory {} {} | ", cfg.value, cfg.source);
        match (&applied.status.as_str(), &applied.memory) {
            (s, Some(memory)) if *s == "applied" || *s == "closed" || *s == "unknown" => {
                line.push_str(&format!(
                    "applied {} {} {} | ",
                    memory.value,
                    memory.enforcement,
                    applied.mechanism.as_deref().unwrap_or("?"),
                ));
            }
            _ => line.push_str("never started / 尚未啟動 | "),
        }
        match space.live.status.as_str() {
            "recorded" => {
                let current = space
                    .live
                    .memory_current
                    .map(format_bytes)
                    .unwrap_or_else(|| "unknown".into());
                let peak = space
                    .live
                    .memory_peak
                    .map(format_bytes)
                    .unwrap_or_else(|| "unknown".into());
                line.push_str(&format!("live {current} peak {peak}"));
                if space.live.at_cap_memory {
                    line.push_str(" atCap");
                }
            }
            "stale" if space.state == "idle" => {
                // Nothing runs now: the stored last peak is the truth.
                let peak = applied
                    .final_memory_peak
                    .map(format_bytes)
                    .unwrap_or_else(|| "not recorded".into());
                line.push_str(&format!("ended peak {peak}"));
            }
            "stale" => line.push_str("live stale, values withheld"),
            other => line.push_str(&format!("live {other}")),
        }
        line.push_str(&format!(" | {age}\n"));
        out.push_str(&line);
        // CPU: the slice carries the pool; each scope carries its weight
        // plus a hard cap of its own exactly when a person set one.
        let mut line = format!(
            "{id} {role} cpu {:.1} cores {} machine {}bp",
            space.budget.cpu_cores, space.budget.cpu_source, space.budget.cpu_machine_bp
        );
        if space.budget.cpu_shared {
            line.push_str(&format!(
                " configured pool {:.1} cores CPUWeight={}",
                space.budget.cpu_pool_cores, space.budget.cpu_weight
            ));
        }
        if let Some(clamped) = space.budget.cpu_clamped_from {
            line.push_str(&format!(" clampedFrom {clamped}bp"));
        }
        if let Some(cap) = space.budget.cpu_scope_cap_bp {
            line.push_str(&format!(" scope cap {cap}bp"));
            if space.budget.cpu_shared && cap > space.budget.cpu_quota_bp {
                line.push_str(" (also bounded by the pool)");
            }
        } else if space.budget.cpu_shared {
            line.push_str(if cpu_degraded {
                " scope weight unverified on this machine"
            } else {
                " scope shares by weight"
            });
        }
        line.push_str(" | ");
        match applied.status.as_str() {
            s if s == "applied" || s == "closed" || s == "unknown" => {
                match applied.cpu_quota_bp {
                    Some(quota) => line.push_str(&format!(
                        "applied {}bp {} | ",
                        quota,
                        applied.cpu_enforcement.as_deref().unwrap_or("?"),
                    )),
                    // Weight only under the slice pool: no per-scope quota.
                    // The recorded launch weight names what the scope
                    // carries; the live budget is what the next launch
                    // would resolve.
                    None if applied.cpu_weight.is_some() => line.push_str(&format!(
                        "applied weight {} {} | ",
                        applied.cpu_weight.unwrap_or_default(),
                        applied.cpu_enforcement.as_deref().unwrap_or("?"),
                    )),
                    None => line.push_str(&format!(
                        "applied {} | ",
                        applied.cpu_enforcement.as_deref().unwrap_or("?"),
                    )),
                }
            }
            _ => line.push_str("never started / 尚未啟動 | "),
        }
        match space.live.status.as_str() {
            "recorded" => {
                let used = space
                    .live
                    .cpu_used_usec
                    .map(ms_to_human)
                    .unwrap_or_else(|| "unknown".into());
                let throttled = space
                    .live
                    .cpu_throttled_usec
                    .map(ms_to_human)
                    .unwrap_or_else(|| "unknown".into());
                line.push_str(&format!("live used {used} throttled {throttled}"));
                if space.live.cpu_slowed {
                    // Throttled by its own cap: the line names that key and
                    // the command that lifts it. A check tree slowed by the
                    // check value names the check key, never the role's.
                    let key = if applied
                        .tree_id
                        .as_deref()
                        .is_some_and(|tree| tree.starts_with("check-"))
                    {
                        "check".to_string()
                    } else {
                        cpu_role_key(role).to_string()
                    };
                    let raise = wefton_contracts::printed_commands::PrintedCommand::limits_set(
                        &format!("cpu.{key}=<cores>"),
                    )
                    .bare();
                    let raise_zh = wefton_contracts::printed_commands::PrintedCommand::limits_set(
                        &format!("cpu.{key}=<核心數>"),
                    )
                    .bare();
                    line.push_str(&format!(
                        " slowed by its CPU limit; raise with `{raise}` / 受 CPU 限額拖慢；請以 `{raise_zh}` 調高"
                    ));
                } else if space.live.cpu_slowed_pool {
                    // Throttled by the slice: all agents together use the N
                    // cores that wefton may take; the pool key lifts it.
                    let pool = wefton_contracts::printed_commands::PrintedCommand::limits_set(
                        "cpu.total=<cores>",
                    )
                    .bare();
                    let pool_zh = wefton_contracts::printed_commands::PrintedCommand::limits_set(
                        "cpu.total=<核心數>",
                    )
                    .bare();
                    line.push_str(&format!(
                        " slowed: all agents together use the {:.1} cores that wefton may take; raise with `{pool}` / 拖慢：所有代理共用 wefton 可用的 {:.1} 核心；請以 `{pool_zh}` 調高",
                        space.budget.cpu_pool_cores,
                        space.budget.cpu_pool_cores,
                    ));
                }
            }
            "stale" if space.state == "idle" => {
                let used = applied
                    .final_cpu_used_usec
                    .map(ms_to_human)
                    .unwrap_or_else(|| "not recorded".into());
                line.push_str(&format!("ended used {used}"));
            }
            "stale" => line.push_str("live stale, values withheld"),
            other => line.push_str(&format!("live {other}")),
        }
        line.push_str(&format!(" | {age}\n"));
        out.push_str(&line);
        // Processes.
        let cfg = &space.budget.processes;
        let mut line = format!(
            "{id} {role} processes {} {} {}",
            cfg.value, cfg.unit, cfg.source
        );
        if let Some(clamped) = cfg.clamped_from.as_deref() {
            line.push_str(&format!(" clampedFrom {clamped}"));
        }
        line.push_str(" | ");
        match (&applied.status.as_str(), &applied.processes) {
            (s, Some(pids)) if *s == "applied" || *s == "closed" || *s == "unknown" => {
                line.push_str(&format!(
                    "applied {} {} {} | ",
                    pids.value, pids.unit, pids.enforcement,
                ));
            }
            _ => line.push_str("never started / 尚未啟動 | "),
        }
        match space.live.status.as_str() {
            "recorded" => {
                let current = space
                    .live
                    .pids_current
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "unknown".into());
                let peak = space
                    .live
                    .pids_peak
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "unknown".into());
                line.push_str(&format!("live {current} peak {peak}"));
                if space.live.at_cap_processes {
                    line.push_str(" atCap");
                }
            }
            "stale" if space.state == "idle" => {
                let peak = applied
                    .final_pids_peak
                    .map(|peak| peak.to_string())
                    .unwrap_or_else(|| "not recorded".into());
                line.push_str(&format!("ended peak {peak}"));
            }
            "stale" => line.push_str("live stale, values withheld"),
            other => line.push_str(&format!("live {other}")),
        }
        line.push_str(&format!(" | {age}\n"));
        out.push_str(&line);
        // Disk.
        let cfg = &space.budget.disk;
        let entries = &space.budget.entries;
        let mut line = format!(
            "{id} {role} disk {} {} entries {} {} | ",
            cfg.value, cfg.source, entries.value, entries.source
        );
        match (&applied.status.as_str(), &applied.disk) {
            (s, Some(disk)) if *s == "applied" || *s == "closed" || *s == "unknown" => {
                line.push_str(&format!("applied {} {} | ", disk.value, disk.enforcement,));
            }
            _ => line.push_str("never started / 尚未啟動 | "),
        }
        match (&space.live.disk, space.live.disk_status.as_str()) {
            (Some(disk), _) => {
                let mut kinds: Vec<String> = disk
                    .by_kind
                    .iter()
                    .filter(|(kind, _)| {
                        kind.as_str() != wefton_process::space_disk::KIND_KEPT_BUILDS
                    })
                    .map(|(kind, usage)| {
                        // Nothing read of a part is not the same as empty.
                        match usage.partial {
                            true if usage.allocated == 0 => format!("{kind} not counted"),
                            true => format!("{kind} {} partial", format_bytes(usage.allocated)),
                            false => format!("{kind} {}", format_bytes(usage.allocated)),
                        }
                    })
                    .collect();
                kinds.sort();
                let held = if disk.held_open_bytes > 0 {
                    format!(
                        "; of it {} held open / 其中 {} 為已開啟未命名",
                        format_bytes(disk.held_open_bytes),
                        format_bytes(disk.held_open_bytes),
                    )
                } else {
                    String::new()
                };
                // Nothing read of the whole space is not the same as empty.
                let total = if disk.status == "partial" && disk.total_allocated == 0 {
                    "not counted".to_owned()
                } else {
                    format_bytes(disk.total_allocated)
                };
                // A root that could not be opened counts no entry, so an
                // unread whole shows no entry count at all.
                let entries = if disk.entries > 0 {
                    format!("; {} entries", disk.entries)
                } else {
                    String::new()
                };
                line.push_str(&format!(
                    "live {total} ({kinds}{entries}{held})",
                    kinds = kinds.join(", "),
                ));
                if let Some(pct) = space.live.disk_pct {
                    line.push_str(&format!(" {pct}% of budget"));
                }
                // A partial or unfinished total is a lower bound, never a
                // clean number; an unfinished pass keeps counting.
                if disk.status == "partial" {
                    line.push_str(" partial");
                }
                if disk.status == "unconfirmed" {
                    line.push_str(" counting, totals are a lower bound");
                }
                if let Some(kept) = disk
                    .by_kind
                    .get(wefton_process::space_disk::KIND_KEPT_BUILDS)
                {
                    let state = if kept.partial { ", partial" } else { "" };
                    line.push_str(&format!(
                        " | kept_builds {} ({}/{} cache entries{state})",
                        format_bytes(disk.kept_cache_bytes),
                        disk.kept_entries,
                        disk.kept_entries_cap,
                    ));
                    if disk.kept_entries_cap > 0 && disk.kept_entries > disk.kept_entries_cap {
                        line.push_str(" over kept entries cap / 超出保留建置項目數上限");
                    }
                }
                if space.live.disk_near_budget {
                    line.push_str(
                        " warning disk over 80% of budget / 警告：磁碟用量超過預算的 80%",
                    );
                }
                if disk.unreadable_entries > 0 {
                    line.push_str(&format!(" unreadable {}", disk.unreadable_entries));
                }
                if disk.links_skipped > 0 {
                    line.push_str(&format!(" linksSkipped {}", disk.links_skipped));
                }
            }
            (None, status) => line.push_str(&format!("live {status}")),
        }
        line.push('\n');
        out.push_str(&line);
        // Cargo home: configured only; the scratch size a turn or check gets.
        let cfg = &space.budget.cargo_home;
        let mut line = format!("{id} {role} cargoHome {} {}", cfg.value, cfg.source);
        if let Some(clamped) = cfg.clamped_from.as_deref() {
            line.push_str(&format!(" clampedFrom {clamped}"));
        }
        line.push('\n');
        out.push_str(&line);
        if space.pending_next_launch {
            out.push_str(&format!(
                "{id} {role} note pendingNextLaunch configured differs from applied\n"
            ));
        }
        // Last turn: its limits, what it used at most, and its breaches.
        if space.state == "idle"
            && let Some(last) = &space.last_turn
        {
            out.push_str(&format!(
                "{id} last turn had limits memory {} processes {} cpu {}bp disk {} / 上一回合的限額：記憶體{}、處理程序{}、CPU{}bp、磁碟{}\n",
                last.memory_value,
                last.processes_value,
                last.cpu_quota_bp,
                last.disk_value,
                last.memory_value,
                last.processes_value,
                last.cpu_quota_bp,
                last.disk_value,
            ));
            let memory_peak = last
                .memory_peak
                .map(format_bytes)
                .unwrap_or_else(|| "not recorded".into());
            let memory_peak_zh = last
                .memory_peak
                .map(format_bytes)
                .unwrap_or_else(|| "未記錄".into());
            let pids_peak = last
                .pids_peak
                .map(|peak| peak.to_string())
                .unwrap_or_else(|| "not recorded".into());
            let pids_peak_zh = last
                .pids_peak
                .map(|peak| peak.to_string())
                .unwrap_or_else(|| "未記錄".into());
            out.push_str(&format!(
                "{id} last turn used at most memory {memory_peak} processes {pids_peak} / 上一回合最多使用：記憶體{memory_peak_zh}、處理程序{pids_peak_zh}\n"
            ));
            if last.closed && last.breaches_known == Some(true) && last.breaches == 0 {
                out.push_str(&format!("{id} last turn: no breach / 上一回合：無違規\n"));
            } else if last.closed
                && (last.breaches_known == Some(true)
                    || last.latest_breach_action.as_deref() == Some("stopped"))
            {
                let count = if last.breaches == 1 {
                    "1 breach".to_string()
                } else {
                    format!("{} breaches", last.breaches)
                };
                let day = last
                    .latest_breach_at_ms
                    .filter(|ms| *ms > 0)
                    .map(format_day);
                match day {
                    Some(day) => out.push_str(&format!(
                        "{id} last turn: {count}, latest on {day} / 上一回合：{}次違規，最近一次在{day}\n",
                        last.breaches,
                    )),
                    None => out.push_str(&format!(
                        "{id} last turn: {count} / 上一回合：{}次違規\n",
                        last.breaches,
                    )),
                }
                // A stopped turn ends with the reason and the command.
                if last.latest_breach_action.as_deref() == Some("stopped")
                    && let Some(resource) = last.latest_breach_resource.as_deref()
                {
                    let zh = match resource {
                        "disk" => "磁碟",
                        "disk_entries" => "項目數",
                        "disk_floor" | "disk_floor_unseen" => "磁碟可用空間",
                        "kept_builds" => "保留的建置資料夾快取",
                        "kept_build_entries" => "保留的建置資料夾項目數",
                        "kept_build_depth" => "建置資料夾深度",
                        "kept_build_unreadable" => "無法讀取的建置資料夾",
                        "memory" => "記憶體",
                        "processes" => "處理程序",
                        other => other,
                    };
                    let inspect = inspect_command(id);
                    out.push_str(&format!(
                        "{id} last turn ended: {resource} over budget; inspect with `{inspect}` / 上一回合因{zh}超出預算而結束；執行 `{inspect}` 查看詳情\n"
                    ));
                }
            } else if last.closed {
                out.push_str(&format!(
                    "{id} last turn: breaches not known, the final read failed / 上一回合：最終讀取失敗，是否有違規未知\n"
                ));
            } else {
                out.push_str(&format!(
                    "{id} last turn did not close; breaches not known / 上一回合未正常結束，是否有違規未知\n"
                ));
            }
        }
        for breach in &space.breaches {
            out.push_str(&format!(
                "{id} breach {} {} observed {} action {} detectedBy {} atMs {} inspect {}\n",
                breach.resource,
                breach.limit_value,
                breach.observed_value,
                breach.action,
                breach.detected_by,
                breach.at_ms,
                inspect_command(id),
            ));
        }
        if space.breaches_truncated {
            out.push_str(&format!(
                "{id} breaches truncated, showing {MAX_BREACHES_SHOWN}\n"
            ));
        }
    }
    out
}

fn opt_num(value: Option<u64>) -> JsonValue {
    match value {
        Some(n) => num(n),
        None => JsonValue::Null,
    }
}

fn opt_text(value: Option<&str>) -> JsonValue {
    match value {
        Some(text) => JsonValue::String(text.to_string()),
        None => JsonValue::Null,
    }
}

fn applied_json(resource: &AppliedResource) -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        ("value".into(), text(&resource.value)),
        ("amount".into(), num(resource.amount)),
        ("unit".into(), text(&resource.unit)),
        ("enforcement".into(), text(&resource.enforcement)),
        ("reason".into(), text(&resource.reason)),
    ]))
}

/// The JSON form of the inventory, with values and tokens identical to text.
pub fn render_json(project_id: &str, spaces: &[InventorySpace]) -> JsonValue {
    let spaces: Vec<JsonValue> = spaces
        .iter()
        .map(|space| {
            let applied = &space.applied;
            let live = &space.live;
            let configured = JsonValue::Object(BTreeMap::from([
                (
                    "memory".into(),
                    JsonValue::Object(BTreeMap::from([
                        ("value".into(), text(&space.budget.memory.value)),
                        ("bytes".into(), num(space.budget.memory.amount)),
                        ("source".into(), text(space.budget.memory.source)),
                    ])),
                ),
                (
                    "cpu".into(),
                    JsonValue::Object(BTreeMap::from([
                        (
                            "cores".into(),
                            JsonValue::Number(JsonNumber::Float(space.budget.cpu_cores)),
                        ),
                        ("quotaBp".into(), opt_num(space.budget.cpu_scope_cap_bp)),
                        (
                            "poolQuotaBp".into(),
                            opt_num(space.budget.cpu_shared.then_some(space.budget.cpu_quota_bp)),
                        ),
                        (
                            "weight".into(),
                            opt_num(
                                space
                                    .budget
                                    .cpu_shared
                                    .then_some(u64::from(space.budget.cpu_weight)),
                            ),
                        ),
                        ("machineBp".into(), num(space.budget.cpu_machine_bp)),
                        ("source".into(), text(space.budget.cpu_source)),
                        (
                            "poolCores".into(),
                            JsonValue::Number(JsonNumber::Float(space.budget.cpu_pool_cores)),
                        ),
                        (
                            "clampedFromBp".into(),
                            opt_num(space.budget.cpu_clamped_from),
                        ),
                        ("scopeCapBp".into(), opt_num(space.budget.cpu_scope_cap_bp)),
                        (
                            "scopeCapWithPoolBp".into(),
                            opt_num(space.budget.cpu_scope_cap_bp.map(|cap| {
                                if space.budget.cpu_shared {
                                    cap.min(space.budget.cpu_quota_bp)
                                } else {
                                    cap
                                }
                            })),
                        ),
                    ])),
                ),
                (
                    "processes".into(),
                    JsonValue::Object(BTreeMap::from([
                        ("value".into(), num(space.budget.processes.amount)),
                        ("unit".into(), text(space.budget.processes.unit)),
                        ("source".into(), text(space.budget.processes.source)),
                        (
                            "clampedFrom".into(),
                            opt_text(space.budget.processes.clamped_from.as_deref()),
                        ),
                    ])),
                ),
                (
                    "disk".into(),
                    JsonValue::Object(BTreeMap::from([
                        ("value".into(), text(&space.budget.disk.value)),
                        ("bytes".into(), num(space.budget.disk.amount)),
                        ("source".into(), text(space.budget.disk.source)),
                    ])),
                ),
                (
                    "entries".into(),
                    JsonValue::Object(BTreeMap::from([
                        ("value".into(), text(&space.budget.entries.value)),
                        ("count".into(), num(space.budget.entries.amount)),
                        ("source".into(), text(space.budget.entries.source)),
                    ])),
                ),
                (
                    "cargoHome".into(),
                    JsonValue::Object(BTreeMap::from([
                        ("value".into(), text(&space.budget.cargo_home.value)),
                        ("bytes".into(), num(space.budget.cargo_home.amount)),
                        ("source".into(), text(space.budget.cargo_home.source)),
                        (
                            "clampedFrom".into(),
                            opt_text(space.budget.cargo_home.clamped_from.as_deref()),
                        ),
                    ])),
                ),
                (
                    "launchTimeoutMs".into(),
                    num(space.budget.launch_timeout_ms),
                ),
                ("turnDeadlineMs".into(), num(space.budget.turn_deadline_ms)),
            ]));
            let applied_json = JsonValue::Object(BTreeMap::from([
                ("status".into(), text(&applied.status)),
                ("treeId".into(), opt_text(applied.tree_id.as_deref())),
                (
                    "epoch".into(),
                    applied.epoch.map(num).unwrap_or(JsonValue::Null),
                ),
                ("mechanism".into(), opt_text(applied.mechanism.as_deref())),
                (
                    "containerRef".into(),
                    opt_text(applied.container_ref.as_deref()),
                ),
                ("coverage".into(), opt_text(applied.coverage.as_deref())),
                ("fallback".into(), text(&applied.fallback)),
                (
                    "memory".into(),
                    applied
                        .memory
                        .as_ref()
                        .map(applied_json)
                        .unwrap_or(JsonValue::Null),
                ),
                (
                    "cpuQuotaBp".into(),
                    applied.cpu_quota_bp.map(num).unwrap_or(JsonValue::Null),
                ),
                (
                    "cpuEnforcement".into(),
                    opt_text(applied.cpu_enforcement.as_deref()),
                ),
                ("cpuReason".into(), opt_text(applied.cpu_reason.as_deref())),
                (
                    "processes".into(),
                    applied
                        .processes
                        .as_ref()
                        .map(applied_json)
                        .unwrap_or(JsonValue::Null),
                ),
                (
                    "disk".into(),
                    applied
                        .disk
                        .as_ref()
                        .map(applied_json)
                        .unwrap_or(JsonValue::Null),
                ),
                (
                    "entries".into(),
                    applied
                        .entries
                        .as_ref()
                        .map(applied_json)
                        .unwrap_or(JsonValue::Null),
                ),
                (
                    "launchTimeoutMs".into(),
                    applied
                        .launch_timeout_ms
                        .map(num)
                        .unwrap_or(JsonValue::Null),
                ),
                (
                    "turnDeadlineMs".into(),
                    applied.turn_deadline_ms.map(num).unwrap_or(JsonValue::Null),
                ),
                (
                    "breachesKnown".into(),
                    applied
                        .breaches_known
                        .map(JsonValue::Bool)
                        .unwrap_or(JsonValue::Null),
                ),
                ("finalMemoryPeak".into(), opt_num(applied.final_memory_peak)),
                ("finalPidsPeak".into(), opt_num(applied.final_pids_peak)),
                (
                    "finalCpuUsedUsec".into(),
                    opt_num(applied.final_cpu_used_usec),
                ),
            ]));
            let live_json = JsonValue::Object(BTreeMap::from([
                ("status".into(), text(&live.status)),
                ("sampledAtMs".into(), opt_num(live.sampled_at_ms)),
                ("ageMs".into(), opt_num(live.age_ms)),
                ("memoryCurrent".into(), opt_num(live.memory_current)),
                ("memoryPeak".into(), opt_num(live.memory_peak)),
                ("cpuUsedUsec".into(), opt_num(live.cpu_used_usec)),
                ("cpuThrottledUsec".into(), opt_num(live.cpu_throttled_usec)),
                ("cpuSlowed".into(), JsonValue::Bool(live.cpu_slowed)),
                (
                    "cpuSlowedPool".into(),
                    JsonValue::Bool(live.cpu_slowed_pool),
                ),
                ("pidsCurrent".into(), opt_num(live.pids_current)),
                ("pidsPeak".into(), opt_num(live.pids_peak)),
                ("atCapMemory".into(), JsonValue::Bool(live.at_cap_memory)),
                (
                    "atCapProcesses".into(),
                    JsonValue::Bool(live.at_cap_processes),
                ),
                (
                    "disk".into(),
                    live.disk
                        .as_ref()
                        .map(|disk| {
                            JsonValue::Object(BTreeMap::from([
                                (
                                    "totalAllocated".into(),
                                    if disk.status == "partial" && disk.total_allocated == 0 {
                                        JsonValue::Null
                                    } else {
                                        num(disk.total_allocated)
                                    },
                                ),
                                ("heldOpenBytes".into(), num(disk.held_open_bytes)),
                                ("totalLogical".into(), num(disk.total_logical)),
                                ("entries".into(), num(disk.entries)),
                                ("keptBuildEntries".into(), num(disk.kept_entries)),
                                ("keptBuildCacheBytes".into(), num(disk.kept_cache_bytes)),
                                ("keptBuildEntriesCap".into(), num(disk.kept_entries_cap)),
                                (
                                    "byKind".into(),
                                    JsonValue::Object(
                                        disk.by_kind
                                            .iter()
                                            .map(|(kind, usage)| {
                                                (
                                                    kind.clone(),
                                                    JsonValue::Object(BTreeMap::from([
                                                        (
                                                            "allocated".into(),
                                                            if usage.partial && usage.allocated == 0
                                                            {
                                                                JsonValue::Null
                                                            } else {
                                                                num(usage.allocated)
                                                            },
                                                        ),
                                                        (
                                                            "partial".into(),
                                                            JsonValue::Bool(usage.partial),
                                                        ),
                                                    ])),
                                                )
                                            })
                                            .collect(),
                                    ),
                                ),
                                ("unreadableEntries".into(), num(disk.unreadable_entries)),
                                ("linksSkipped".into(), num(disk.links_skipped)),
                                ("status".into(), text(&disk.status)),
                            ]))
                        })
                        .unwrap_or(JsonValue::Null),
                ),
                ("diskStatus".into(), text(&live.disk_status)),
                ("diskPct".into(), opt_num(live.disk_pct)),
                (
                    "diskNearBudget".into(),
                    JsonValue::Bool(live.disk_near_budget),
                ),
            ]));
            let inspect = inspect_command(&space.space_id);
            let breaches: Vec<JsonValue> = space
                .breaches
                .iter()
                .map(|breach| {
                    JsonValue::Object(BTreeMap::from([
                        ("id".into(), text(&breach.id)),
                        ("resource".into(), text(&breach.resource)),
                        ("limitValue".into(), text(&breach.limit_value)),
                        ("unit".into(), text(&breach.unit)),
                        ("observedValue".into(), text(&breach.observed_value)),
                        ("enforcement".into(), text(&breach.enforcement)),
                        ("action".into(), text(&breach.action)),
                        ("detectedBy".into(), text(&breach.detected_by)),
                        ("atMs".into(), num(breach.at_ms)),
                        ("inspectCommand".into(), text(&inspect)),
                    ]))
                })
                .collect();
            JsonValue::Object(BTreeMap::from([
                ("spaceId".into(), text(&space.space_id)),
                ("role".into(), text(&space.role)),
                ("worktree".into(), opt_text(space.worktree.as_deref())),
                ("state".into(), text(&space.state)),
                ("configured".into(), configured),
                ("applied".into(), applied_json),
                ("live".into(), live_json),
                (
                    "lastTurn".into(),
                    space
                        .last_turn
                        .as_ref()
                        .map(|last| {
                            JsonValue::Object(BTreeMap::from([
                                ("treeId".into(), text(&last.tree_id)),
                                ("epoch".into(), num(last.epoch)),
                                ("closed".into(), JsonValue::Bool(last.closed)),
                                ("memoryValue".into(), text(&last.memory_value)),
                                ("processesValue".into(), num(last.processes_value)),
                                ("processesUnit".into(), text(&last.processes_unit)),
                                ("cpuQuotaBp".into(), num(last.cpu_quota_bp)),
                                ("diskValue".into(), text(&last.disk_value)),
                                ("memoryPeak".into(), opt_num(last.memory_peak)),
                                ("pidsPeak".into(), opt_num(last.pids_peak)),
                                ("breaches".into(), num(last.breaches)),
                                (
                                    "breachesKnown".into(),
                                    last.breaches_known
                                        .map(JsonValue::Bool)
                                        .unwrap_or(JsonValue::Null),
                                ),
                                ("latestBreachAtMs".into(), opt_num(last.latest_breach_at_ms)),
                                (
                                    "latestBreachResource".into(),
                                    opt_text(last.latest_breach_resource.as_deref()),
                                ),
                                (
                                    "latestBreachAction".into(),
                                    opt_text(last.latest_breach_action.as_deref()),
                                ),
                            ]))
                        })
                        .unwrap_or(JsonValue::Null),
                ),
                ("breaches".into(), JsonValue::Array(breaches)),
                (
                    "breachesTruncated".into(),
                    JsonValue::Bool(space.breaches_truncated),
                ),
                (
                    "pendingNextLaunch".into(),
                    JsonValue::Bool(space.pending_next_launch),
                ),
            ]))
        })
        .collect();
    JsonValue::Object(BTreeMap::from([
        ("projectId".into(), text(project_id)),
        ("spaces".into(), JsonValue::Array(spaces)),
    ]))
}

#[cfg(all(test, target_os = "linux"))]
#[path = "space_inventory_tests.rs"]
pub(crate) mod tests;
