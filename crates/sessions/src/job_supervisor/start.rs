use super::{JobLimits, JobRecord};
use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
pub(super) fn run(
    cmd: &[String],
    execution: &wefton_contracts::platform_records::BackendSpawnRequest,
    limits: &JobLimits,
    backend: &dyn wefton_execution_ports::isolation_backend::IsolationBackend,
    store: &dyn wefton_state_ports::store::StorePort,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
) -> Result<JobRecord, WeftonError> {
    if cmd.is_empty() {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "job command must not be empty".to_string(),
            details: BTreeMap::new(),
        });
    }
    if limits.inactivity_ms == 0 || limits.absolute_cap_ms == 0 {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "job limits must be positive".to_string(),
            details: BTreeMap::new(),
        });
    }
    if execution.scope.project_id.as_deref() != Some(execution.work.project_id.as_str())
        || execution.work.scope != execution.scope
        || execution.policy.scope != execution.scope
        || execution.version.scope != execution.scope
        || execution.lease.scope != execution.scope
    {
        return Err(WeftonError {
            code: ErrorCode::Forbidden,
            message: "job project scope mismatch".to_string(),
            details: BTreeMap::new(),
        });
    }
    if let Some(parent) = &execution.parent_tree
        && parent.scope != execution.scope
    {
        return Err(WeftonError {
            code: ErrorCode::Forbidden,
            message: "job parent scope mismatch".to_string(),
            details: BTreeMap::new(),
        });
    }
    if execution.request_id.is_empty()
        || execution.profile_ref.is_empty()
        || execution.argv_template_ref.is_empty()
        || execution.transient_input_ref.is_empty()
        || execution.deadline.remaining_ms == 0
        || execution.deadline.remaining_ms > limits.absolute_cap_ms
    {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "job spawn request is incomplete".to_string(),
            details: BTreeMap::new(),
        });
    }

    let _ = (backend, store, clock);
    Err(WeftonError {
        code: ErrorCode::Unsupported,
        message: "job execution request cannot carry command and limits".to_string(),
        details: BTreeMap::new(),
    })
}

fn string(
    fields: &BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    key: &str,
) -> Option<String> {
    match fields.get(key)? {
        wefton_foundation::core_error::JsonValue::String(v) => Some(v.clone()),
        _ => None,
    }
}
fn number(
    fields: &BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    key: &str,
) -> Option<u64> {
    match fields.get(key)? {
        wefton_foundation::core_error::JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Unsigned(v),
        ) => Some(*v),
        _ => None,
    }
}
fn object<'a>(
    fields: &'a BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    key: &str,
) -> Option<&'a BTreeMap<String, wefton_foundation::core_error::JsonValue>> {
    match fields.get(key)? {
        wefton_foundation::core_error::JsonValue::Object(v) => Some(v),
        _ => None,
    }
}
fn instant(
    fields: &BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    prefix: &str,
) -> Option<std::time::SystemTime> {
    let seconds = number(fields, &format!("{prefix}_secs"))?;
    let nanos = u32::try_from(number(fields, &format!("{prefix}_nanos"))?).ok()?;
    if nanos >= 1_000_000_000 {
        return None;
    }
    std::time::UNIX_EPOCH.checked_add(std::time::Duration::new(seconds, nanos))
}
fn read_tree(
    fields: &BTreeMap<String, wefton_foundation::core_error::JsonValue>,
) -> Option<wefton_contracts::platform_tree_records::ProcessTreeIdentity> {
    use wefton_contracts::platform_tree_records::{
        AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism,
    };
    let mechanism = match string(fields, "supervision_mechanism")?.as_str() {
        "Job" => SupervisionMechanism::Job,
        "Watchdog" => SupervisionMechanism::Watchdog,
        "JobAndWatchdog" => SupervisionMechanism::JobAndWatchdog,
        "ProcessGroup" => SupervisionMechanism::ProcessGroup,
        "PlatformNative" => SupervisionMechanism::PlatformNative,
        _ => return None,
    };
    let assignment = match string(fields, "assignment_status")?.as_str() {
        "Verified" => AssignmentStatus::Verified,
        "NotApplicable" => AssignmentStatus::NotApplicable,
        "Unverified" => AssignmentStatus::Unverified,
        "Failed" => AssignmentStatus::Failed,
        "ProcessGroup" => AssignmentStatus::ProcessGroup,
        _ => return None,
    };
    let project_id = match fields.get("project_id")? {
        wefton_foundation::core_error::JsonValue::Null => None,
        wefton_foundation::core_error::JsonValue::String(v) => Some(v.clone()),
        _ => return None,
    };
    Some(ProcessTreeIdentity {
        interface_revision: string(fields, "interface_revision")?,
        schema_version: u32::try_from(number(fields, "schema_version")?).ok()?,
        request_id: string(fields, "request_id")?,
        scope: wefton_contracts::platform_records::PlatformScope {
            os: string(fields, "os")?,
            user_identity: string(fields, "user_identity")?,
            data_dir_identity: string(fields, "data_dir_identity")?,
            project_id,
        },
        reason_code: string(fields, "reason_code")?,
        tree_id: string(fields, "tree_id")?,
        work_identity_ref: string(fields, "work_identity_ref")?,
        owner_epoch: number(fields, "owner_epoch")?,
        boot_identity: string(fields, "boot_identity")?,
        root_pid: u32::try_from(number(fields, "root_pid")?).ok()?,
        root_start_identity: string(fields, "root_start_identity")?,
        supervision_ref: string(fields, "supervision_ref")?,
        supervision_mechanism: mechanism,
        assignment_status: assignment,
        mechanism_evidence_ref: string(fields, "mechanism_evidence_ref")?,
        lifecycle_claim_ref: string(fields, "lifecycle_claim_ref")?,
        backend_invocation_id: string(fields, "backend_invocation_id")?,
        launch_version_ref: string(fields, "launch_version_ref")?,
        created_at: instant(fields, "created_at")?,
        last_verified_at: instant(fields, "last_verified_at")?,
    })
}
fn complete(tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity) -> bool {
    !tree.tree_id.is_empty()
        && !tree.work_identity_ref.is_empty()
        && !tree.scope.os.is_empty()
        && !tree.scope.user_identity.is_empty()
        && !tree.scope.data_dir_identity.is_empty()
        && tree
            .scope
            .project_id
            .as_deref()
            .is_some_and(|id| !id.is_empty())
        && tree.owner_epoch > 0
        && !tree.boot_identity.is_empty()
        && tree.root_pid > 0
        && !tree.root_start_identity.is_empty()
        && !tree.supervision_ref.is_empty()
        && !tree.backend_invocation_id.is_empty()
}
pub(super) fn read_job(
    record: &wefton_state_ports::store::StoredRecord,
    owner: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
) -> Result<JobRecord, WeftonError> {
    let fields = &record.fields;
    let parsed = (|| {
        let stored_owner = read_tree(object(fields, "owner")?)?;
        let tree = read_tree(object(fields, "job_tree")?)?;
        let job_id = string(fields, "job_id")?;
        let container_id = string(fields, "container_id")?;
        let started_at = instant(fields, "started_at")?;
        if !complete(&stored_owner)
            || !complete(&tree)
            || stored_owner != *owner
            || tree.scope != owner.scope
            || job_id.is_empty()
            || container_id.is_empty()
            || record.id != job_id
            || tree.backend_invocation_id != container_id
        {
            return None;
        }
        Some(JobRecord {
            job_id,
            container_id,
            tree,
            started_at,
        })
    })();
    parsed.ok_or_else(|| WeftonError {
        code: ErrorCode::Unsupported,
        message: "stored owner identity is unavailable".to_string(),
        details: BTreeMap::new(),
    })
}

pub(super) fn validate_supervised_job(
    record: &wefton_state_ports::store::StoredRecord,
    job: &JobRecord,
    operation_scope: &wefton_contracts::platform_records::PlatformScope,
) -> Result<(), WeftonError> {
    let owner = object(&record.fields, "owner")
        .and_then(read_tree)
        .ok_or_else(|| WeftonError {
            code: ErrorCode::Unsupported,
            message: "stored owner identity is unavailable".to_string(),
            details: BTreeMap::new(),
        })?;
    let stored = read_job(record, &owner)?;
    if string(&record.fields, "tree_id").as_deref() == Some(owner.tree_id.as_str())
        && owner.scope == *operation_scope
        && job.tree.scope == *operation_scope
        && stored == *job
    {
        return Ok(());
    }
    Err(WeftonError {
        code: ErrorCode::Unsupported,
        message: "stored owner identity is unavailable".to_string(),
        details: BTreeMap::new(),
    })
}
