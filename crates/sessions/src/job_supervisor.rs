mod start;
use std::collections::BTreeMap;
use wefton_contracts::platform_tree_records::{
    TreeCloseRequest, TreeLivenessRequest, TreeLivenessStatus,
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_session_rules::turn_supervisor::ProgressEvent;
use wefton_state_ports::store::StorePort;
const JOBS_COLLECTION: &str = "background-jobs";
const FIELD_TREE_ID: &str = "tree_id";
const FIELD_STATUS: &str = "status";
const FIELD_STARTED_MS: &str = "started_at_ms";
const FIELD_LAST_ACTIVITY_MS: &str = "last_activity_at_ms";
const FIELD_TIMEOUT_REASON: &str = "timeout_reason";
const STATUS_TERMINAL: &str = "terminal";
const REASON_IDLE: &str = "timeout_job_idle";
const REASON_CAP: &str = "timeout_job_cap";
const DEFAULT_INACTIVITY_MS: u64 = 600_000;
const DEFAULT_ABSOLUTE_CAP_MS: u64 = 21_600_000;
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobLimits {
    pub inactivity_ms: u64,
    pub absolute_cap_ms: u64,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRecord {
    pub container_id: String,
    pub job_id: String,
    pub tree: wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    pub started_at: std::time::SystemTime,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobTimeoutReason {
    TimeoutJobIdle,
    TimeoutJobCap,
}
struct JobRuntimeState {
    version: u64,
    started_at_ms: u64,
    last_activity_at_ms: u64,
    terminal: bool,
    stored_reason: Option<String>,
}
pub fn default_job_limits() -> crate::job_supervisor::JobLimits {
    JobLimits {
        inactivity_ms: DEFAULT_INACTIVITY_MS,
        absolute_cap_ms: DEFAULT_ABSOLUTE_CAP_MS,
    }
}
pub fn start_job(
    cmd: &[String],
    execution: &wefton_contracts::platform_records::BackendSpawnRequest,
    limits: &crate::job_supervisor::JobLimits,
    backend: &dyn wefton_execution_ports::isolation_backend::IsolationBackend,
    store: &dyn wefton_state_ports::store::StorePort,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
) -> Result<crate::job_supervisor::JobRecord, wefton_foundation::core_error::WeftonError> {
    start::run(cmd, execution, limits, backend, store, clock)
}
pub fn list_jobs(
    tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    store: &dyn wefton_state_ports::store::StorePort,
) -> Result<Vec<crate::job_supervisor::JobRecord>, wefton_foundation::core_error::WeftonError> {
    let tree_id = tree.tree_id.clone();
    let records = store.list(JOBS_COLLECTION, &|record| {
        field_str(&record.fields, FIELD_TREE_ID).as_deref() == Some(tree_id.as_str())
    })?;
    let mut jobs: Vec<_> = records
        .iter()
        .map(|record| start::read_job(record, tree))
        .collect::<Result<_, _>>()?;
    jobs.sort_by(|left, right| left.job_id.cmp(&right.job_id));
    Ok(jobs)
}
pub fn job_liveness(
    job_id: &str,
    request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    lifecycle: &dyn wefton_feature_ports::lifecycle::LifecycleService,
) -> Result<
    wefton_contracts::platform_tree_records::TreeLivenessResult,
    wefton_foundation::core_error::WeftonError,
> {
    if job_id.is_empty() {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "job id must not be empty".to_string(),
            details: BTreeMap::new(),
        });
    }
    lifecycle.liveness(request)
}
#[allow(clippy::too_many_arguments)]
pub fn supervise_job(
    job: &crate::job_supervisor::JobRecord,
    limits: &crate::job_supervisor::JobLimits,
    clock: &wefton_contracts::platform_policy_records::OperationClock,
    time: &dyn wefton_execution_ports::clock::ClockPort,
    progress: &wefton_session_rules::turn_supervisor::ProgressEvent,
    on_terminal: &mut dyn FnMut(crate::job_supervisor::JobTimeoutReason),
    store: &dyn wefton_state_ports::store::StorePort,
    lifecycle: &dyn wefton_feature_ports::lifecycle::LifecycleService,
) -> Result<
    Option<crate::job_supervisor::JobTimeoutReason>,
    wefton_foundation::core_error::WeftonError,
> {
    if job.job_id.is_empty() || job.container_id.is_empty() {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "job record must name container and job ids".to_string(),
            details: BTreeMap::new(),
        });
    }
    let _ = lifecycle;
    let reconciled = time.reconcile_clock(clock)?;
    if !matches!(
        reconciled.clock_evidence,
        wefton_contracts::platform_records::ClockEvidence::Verified
            | wefton_contracts::platform_records::ClockEvidence::VerifiedWithBaseline { .. }
    ) || reconciled.status
        == wefton_contracts::platform_policy_records::ClockReconcileStatus::ClockUnconfirmed
    {
        return Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "job clock is unconfirmed".to_string(),
            details: BTreeMap::new(),
        });
    }
    let now_ms: u64 = time
        .now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| WeftonError {
            code: ErrorCode::InvalidInput,
            message: "job clock precedes epoch".to_string(),
            details: BTreeMap::new(),
        })?
        .as_millis()
        .try_into()
        .map_err(|_| WeftonError {
            code: ErrorCode::InvalidInput,
            message: "job clock exceeds supported range".to_string(),
            details: BTreeMap::new(),
        })?;
    for _ in 0..8 {
        let state = load_job_runtime(store, job, &clock.scope)?;
        if state.terminal {
            return Ok(stored_reason_to_enum(state.stored_reason.as_deref()));
        }
        let elapsed_total = now_ms.saturating_sub(state.started_at_ms);
        let idle_for = now_ms.saturating_sub(state.last_activity_at_ms);
        let reason = if elapsed_total >= limits.absolute_cap_ms {
            Some(JobTimeoutReason::TimeoutJobCap)
        } else if progress_indicates_activity(progress) {
            match persist_activity(store, &job.job_id, state.version, now_ms) {
                Ok(()) => return Ok(None),
                Err(error) if error.code == ErrorCode::Conflict => continue,
                Err(error) => return Err(error),
            }
        } else if idle_for >= limits.inactivity_ms {
            Some(JobTimeoutReason::TimeoutJobIdle)
        } else {
            None
        };
        if let Some(reason) = reason {
            match write_terminal_record(store, &job.job_id, state.version, reason.clone()) {
                Ok(()) => {
                    on_terminal(reason.clone());
                    return Ok(Some(reason));
                }
                Err(error) if error.code == ErrorCode::Conflict => continue,
                Err(error) => return Err(error),
            }
        }
        return Ok(None);
    }
    Err(WeftonError {
        code: ErrorCode::Conflict,
        message: "job update conflicted repeatedly".to_string(),
        details: BTreeMap::new(),
    })
}
pub fn stop_job(
    job_id: &str,
    request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    lifecycle: &dyn wefton_feature_ports::lifecycle::LifecycleService,
) -> Result<
    wefton_contracts::platform_tree_records::TreeCloseResult,
    wefton_foundation::core_error::WeftonError,
> {
    if job_id.is_empty() {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "job id must not be empty".to_string(),
            details: BTreeMap::new(),
        });
    }
    if request.tree.tree_id != job_id && request.tree.work_identity_ref != job_id {
        return Err(WeftonError {
            code: ErrorCode::Forbidden,
            message: "refusing stop for mismatched job identity".to_string(),
            details: BTreeMap::new(),
        });
    }
    let liveness_request = TreeLivenessRequest {
        fresh: true,
        ..liveness_request_from_close(request)
    };
    let liveness = lifecycle.liveness(&liveness_request)?;
    if liveness.status != TreeLivenessStatus::AliveMatch {
        return Err(WeftonError {
            code: ErrorCode::Forbidden,
            message: "refusing stop for mismatched job identity".to_string(),
            details: BTreeMap::new(),
        });
    }
    lifecycle.close(request)
}
pub fn stop_jobs_of(
    tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    lifecycle: &dyn wefton_feature_ports::lifecycle::LifecycleService,
    store: &dyn wefton_state_ports::store::StorePort,
) -> Result<
    Vec<wefton_contracts::platform_tree_records::TreeCloseResult>,
    wefton_foundation::core_error::WeftonError,
> {
    let _jobs = list_jobs(tree, store)?;
    let _ = (request, lifecycle);
    Err(WeftonError {
        code: ErrorCode::Unsupported,
        message: "job identities for owner are unavailable".to_string(),
        details: BTreeMap::new(),
    })
}
fn field_str(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    }
}
fn field_u64(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<u64> {
    match fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Some(*value),
        Some(JsonValue::Number(JsonNumber::Signed(value))) if *value >= 0 => Some(*value as u64),
        _ => None,
    }
}
fn json_string(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}
fn json_u64(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}
fn progress_indicates_activity(progress: &ProgressEvent) -> bool {
    match progress {
        ProgressEvent::Output { bytes } => *bytes > 0,
        ProgressEvent::CpuDelta { delta_ms } => *delta_ms > 0,
        ProgressEvent::FileChange => true,
        _ => false,
    }
}
fn stored_reason_to_enum(reason: Option<&str>) -> Option<JobTimeoutReason> {
    match reason {
        Some(REASON_IDLE) => Some(JobTimeoutReason::TimeoutJobIdle),
        Some(REASON_CAP) => Some(JobTimeoutReason::TimeoutJobCap),
        _ => None,
    }
}
fn reason_to_stored(reason: JobTimeoutReason) -> &'static str {
    match reason {
        JobTimeoutReason::TimeoutJobIdle => REASON_IDLE,
        JobTimeoutReason::TimeoutJobCap => REASON_CAP,
    }
}
fn load_job_runtime(
    store: &dyn StorePort,
    job: &JobRecord,
    operation_scope: &wefton_contracts::platform_records::PlatformScope,
) -> Result<JobRuntimeState, WeftonError> {
    let stored = store
        .get(JOBS_COLLECTION, &job.job_id)?
        .ok_or_else(|| WeftonError {
            code: ErrorCode::NotFound,
            message: "job record not found".to_string(),
            details: BTreeMap::new(),
        })?;
    start::validate_supervised_job(&stored, job, operation_scope)?;
    let status = field_str(&stored.fields, FIELD_STATUS).ok_or_else(|| WeftonError {
        code: ErrorCode::InvalidInput,
        message: "job status missing or invalid".to_string(),
        details: BTreeMap::new(),
    })?;
    if status == "stopped" || status == STATUS_TERMINAL {
        return Ok(JobRuntimeState {
            version: stored.version,
            started_at_ms: 0,
            last_activity_at_ms: 0,
            terminal: true,
            stored_reason: field_str(&stored.fields, FIELD_TIMEOUT_REASON),
        });
    }
    if status != "running" {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "job status is not running".to_string(),
            details: BTreeMap::new(),
        });
    }
    let started_at_ms = field_u64(&stored.fields, FIELD_STARTED_MS).ok_or_else(|| WeftonError {
        code: ErrorCode::InvalidInput,
        message: "job start time missing or invalid".to_string(),
        details: BTreeMap::new(),
    })?;
    let last_activity_at_ms =
        field_u64(&stored.fields, FIELD_LAST_ACTIVITY_MS).unwrap_or(started_at_ms);
    let terminal = false;
    let stored_reason = field_str(&stored.fields, FIELD_TIMEOUT_REASON);
    Ok(JobRuntimeState {
        version: stored.version,
        started_at_ms,
        last_activity_at_ms,
        terminal,
        stored_reason,
    })
}
fn persist_activity(
    store: &dyn StorePort,
    job_id: &str,
    version: u64,
    now_ms: u64,
) -> Result<(), WeftonError> {
    store.update(JOBS_COLLECTION, job_id, Some(version), &mut |record| {
        record
            .fields
            .insert(FIELD_LAST_ACTIVITY_MS.to_string(), json_u64(now_ms));
        Ok(Some(record.clone()))
    })?;
    Ok(())
}
fn write_terminal_record(
    store: &dyn StorePort,
    job_id: &str,
    version: u64,
    reason: JobTimeoutReason,
) -> Result<(), WeftonError> {
    let reason_text = reason_to_stored(reason);
    store.update(JOBS_COLLECTION, job_id, Some(version), &mut |record| {
        record
            .fields
            .insert(FIELD_STATUS.to_string(), json_string(STATUS_TERMINAL));
        record
            .fields
            .insert(FIELD_TIMEOUT_REASON.to_string(), json_string(reason_text));
        Ok(Some(record.clone()))
    })?;
    Ok(())
}
fn liveness_request_from_close(request: &TreeCloseRequest) -> TreeLivenessRequest {
    TreeLivenessRequest {
        interface_revision: request.interface_revision.clone(),
        schema_version: request.schema_version,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        reason_code: request.reason_code.clone(),
        tree: request.tree.clone(),
        fresh: false,
        deadline: request.deadline.clone(),
    }
}
