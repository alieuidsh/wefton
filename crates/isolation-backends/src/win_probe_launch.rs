use wefton_contracts::platform_records::{
    BackendProbeRequest, BackendProbeResult, BackendProbeStatus, EnforcementCapabilityEvidence,
    EnforcementCapabilityLevel, InteractiveSessionStatus,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

const INTERFACE_REVISION: &str = "S15-IF-2";
const SCHEMA_VERSION: u32 = 1;
pub const BACKEND_ID: &str = "windows-mxc";
/// Default total bound of the launch check (all steps together). A healthy check finishes in a
/// few seconds even on a machine at full load; the bound only ends a step that hangs.
pub const PROBE_BOUND_MS: u64 = 30_000;
/// Environment variable that sets the launch check's total bound in milliseconds.
pub const PROBE_BOUND_ENV: &str = "WEFTON_LAUNCH_CHECK_TIMEOUT_MS";
/// Lowest total bound the environment can set.
pub const PROBE_BOUND_MIN_MS: u64 = 1_000;
/// Highest total bound the environment can set.
pub const PROBE_BOUND_MAX_MS: u64 = 120_000;
pub const REASON_DEADLINE: &str = "deadline";
/// Evidence of a step that never ran because the steps before it used the whole bound.
pub const EVIDENCE_SKIPPED: &str = "shared-deadline-spent";
const REASON_PROBE_UNCONFIRMED: &str = "retained_backend_probe_unconfirmed";
pub const REASON_UNSUPPORTED_OS: &str = "unsupported_os";
const REMEDY_DEADLINE: &str = "win_launch.remedy.deadline";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WinLaunchCapability {
    AppContainer,
    JobObjects,
    Junctions,
}

impl WinLaunchCapability {
    pub fn name(self) -> &'static str {
        match self {
            WinLaunchCapability::AppContainer => "appcontainer",
            WinLaunchCapability::JobObjects => "job_objects",
            WinLaunchCapability::Junctions => "junctions",
        }
    }

    pub fn unavailable_reason(self) -> &'static str {
        match self {
            WinLaunchCapability::AppContainer => "appcontainer_unavailable",
            WinLaunchCapability::JobObjects => "job_objects_unavailable",
            WinLaunchCapability::Junctions => "junctions_unavailable",
        }
    }

    pub fn remedy_key(self) -> &'static str {
        match self {
            WinLaunchCapability::AppContainer => "win_launch.remedy.appcontainer",
            WinLaunchCapability::JobObjects => "win_launch.remedy.job_objects",
            WinLaunchCapability::Junctions => "win_launch.remedy.junctions",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WinLaunchCheck {
    pub capability: WinLaunchCapability,
    pub supported: bool,

    pub reason: String,
    pub evidence_ref: String,
}

impl WinLaunchCheck {
    pub fn supported(capability: WinLaunchCapability, evidence_ref: &str) -> Self {
        WinLaunchCheck {
            capability,
            supported: true,
            reason: String::new(),
            evidence_ref: evidence_ref.to_string(),
        }
    }

    pub fn missing(capability: WinLaunchCapability, reason: &str, evidence_ref: &str) -> Self {
        WinLaunchCheck {
            capability,
            supported: false,
            reason: reason.to_string(),
            evidence_ref: evidence_ref.to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WinLaunchOutcome {
    pub checks: Vec<WinLaunchCheck>,
    pub timed_out: bool,
}

/// Total bound of the launch check: `WEFTON_LAUNCH_CHECK_TIMEOUT_MS` when set, else the default.
pub fn win_launch_probe_bound_ms() -> u64 {
    probe_bound_from(std::env::var(PROBE_BOUND_ENV).ok().as_deref())
}

/// The total bound for one environment value: the default when unset or not a whole number of
/// milliseconds, otherwise the value held between the floor and the ceiling.
pub fn probe_bound_from(value: Option<&str>) -> u64 {
    value
        .and_then(|text| text.trim().parse::<u64>().ok())
        .map_or(PROBE_BOUND_MS, |ms| {
            ms.clamp(PROBE_BOUND_MIN_MS, PROBE_BOUND_MAX_MS)
        })
}

/// The step whose own check ran out of time. A step that never ran because an earlier step used
/// the whole bound is not named; the earlier step is.
pub fn timed_out_step(probe: &BackendProbeResult) -> Option<&str> {
    probe
        .capabilities
        .iter()
        .find(|entry| {
            entry.level == EnforcementCapabilityLevel::Unverified
                && entry.evidence_ref != EVIDENCE_SKIPPED
        })
        .map(|entry| entry.name.as_str())
}

/// The refusal for a launch whose check did not confirm the backend. When a step ran out of time
/// and nothing was found missing, one bilingual line names that step and the time it had;
/// `budget_ms` is the time the whole check had and `bound_ms` the configured bound.
pub fn launch_check_refusal(
    probe: &BackendProbeResult,
    budget_ms: u64,
    bound_ms: u64,
) -> WeftonError {
    let mut details = std::collections::BTreeMap::from([(
        "reason".to_string(),
        JsonValue::String(REASON_PROBE_UNCONFIRMED.to_string()),
    )]);
    let step = timed_out_step(probe).filter(|_| probe.status == BackendProbeStatus::Unconfirmed);
    let message = match step {
        Some(step) => {
            details.insert("step".to_string(), JsonValue::String(step.to_string()));
            details.insert(
                "budget_ms".to_string(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    budget_ms,
                )),
            );
            let (en, zh) = duration_text(budget_ms);
            if budget_ms >= bound_ms {
                format!(
                    "launch check step {step} did not finish within {en}; set \
                     {PROBE_BOUND_ENV} (milliseconds) to allow longer / 啟動檢查步驟 {step} \
                     未在 {zh}內完成；可設定 {PROBE_BOUND_ENV}（毫秒）放寬上限"
                )
            } else {
                format!(
                    "launch check step {step} did not finish within the {en} left before the \
                     launch deadline / 啟動檢查步驟 {step} 未在啟動期限剩餘的 {zh}內完成"
                )
            }
        }
        None => format!(
            "retained backend {} probe {:?}: {}",
            probe.backend_id,
            probe.status,
            probe.fix_keys.join(", ")
        ),
    };
    WeftonError {
        code: ErrorCode::Unsupported,
        message,
        details,
    }
}

fn duration_text(ms: u64) -> (String, String) {
    if ms < 1_000 {
        (format!("{ms} ms"), format!("{ms} 毫秒"))
    } else if ms.is_multiple_of(1_000) {
        (format!("{} s", ms / 1_000), format!("{} 秒", ms / 1_000))
    } else {
        let secs = ms as f64 / 1_000.0;
        (format!("{secs:.1} s"), format!("{secs:.1} 秒"))
    }
}

pub fn map_win_launch_probe(
    request: &BackendProbeRequest,
    outcome: &WinLaunchOutcome,
) -> Result<BackendProbeResult, WeftonError> {
    check_deadline(&request.deadline)?;
    let mut refused = false;
    let mut satisfied = 0u8;
    let mut fix_keys: Vec<String> = Vec::new();
    for capability in [
        WinLaunchCapability::AppContainer,
        WinLaunchCapability::JobObjects,
        WinLaunchCapability::Junctions,
    ] {
        match outcome
            .checks
            .iter()
            .find(|check| check.capability == capability)
        {
            Some(check) if check.supported => satisfied += 1,
            Some(check) => {
                if check.reason != REASON_DEADLINE {
                    refused = true;
                }
                push_unique(&mut fix_keys, capability.remedy_key());
            }
            None => push_unique(&mut fix_keys, capability.remedy_key()),
        }
    }
    if outcome.timed_out {
        push_unique(&mut fix_keys, REMEDY_DEADLINE);
    }
    let status = if refused {
        BackendProbeStatus::Unsupported
    } else if satisfied == 3 && !outcome.timed_out {
        BackendProbeStatus::Supported
    } else {
        BackendProbeStatus::Unconfirmed
    };
    Ok(probe_result(request, outcome, status, fix_keys))
}

/// The restricted launch needs only a nestable, capped job object, no AppContainer or junction.
pub fn map_restricted_launch_probe(
    request: &BackendProbeRequest,
    outcome: &WinLaunchOutcome,
) -> Result<BackendProbeResult, WeftonError> {
    check_deadline(&request.deadline)?;
    let jobs = WinLaunchCapability::JobObjects;
    let mut fix_keys: Vec<String> = Vec::new();
    let status = match outcome.checks.iter().find(|check| check.capability == jobs) {
        Some(check) if check.supported && !outcome.timed_out => BackendProbeStatus::Supported,
        Some(check) if !check.supported && check.reason != REASON_DEADLINE => {
            push_unique(&mut fix_keys, jobs.remedy_key());
            BackendProbeStatus::Unsupported
        }
        _ => {
            push_unique(&mut fix_keys, jobs.remedy_key());
            BackendProbeStatus::Unconfirmed
        }
    };
    if outcome.timed_out {
        push_unique(&mut fix_keys, REMEDY_DEADLINE);
    }
    Ok(probe_result(request, outcome, status, fix_keys))
}

fn probe_result(
    request: &BackendProbeRequest,
    outcome: &WinLaunchOutcome,
    status: BackendProbeStatus,
    fix_keys: Vec<String>,
) -> BackendProbeResult {
    BackendProbeResult {
        interface_revision: INTERFACE_REVISION.to_string(),
        schema_version: SCHEMA_VERSION,
        request_id: request.request_id.clone(),
        scope: copy_scope(&request.scope),
        reason_code: request.reason_code.clone(),
        status,
        backend_id: BACKEND_ID.to_string(),
        observed_integration: None,
        os_version: None,
        interactive_session: InteractiveSessionStatus::Unconfirmed,
        capabilities: outcome.checks.iter().map(evidence_of).collect(),
        observed_at: crate::wall_now(),
        fix_keys,
    }
}

#[cfg(not(target_os = "windows"))]
pub fn collect_win_launch_checks(_request_id: &str, _budget_ms: u64) -> WinLaunchOutcome {
    use WinLaunchCapability::{AppContainer, JobObjects, Junctions};
    WinLaunchOutcome {
        checks: [AppContainer, JobObjects, Junctions]
            .iter()
            .map(|capability| {
                WinLaunchCheck::missing(*capability, REASON_UNSUPPORTED_OS, REASON_UNSUPPORTED_OS)
            })
            .collect(),
        timed_out: false,
    }
}

/// Runs the steps one after another on one shared clock. Each step may use all the time the
/// steps before it left: a healthy step that is slow on a busy machine still finishes inside the
/// total bound, and only a step that is still running when the whole bound is spent is cut off.
pub fn run_win_launch_checks(
    total_ms: u64,
    now_ms: &dyn Fn() -> u64,
    run_check: &mut dyn FnMut(WinLaunchCapability, u64) -> WinLaunchCheck,
) -> WinLaunchOutcome {
    use WinLaunchCapability::{AppContainer, JobObjects, Junctions};
    let start = now_ms();
    let mut checks = Vec::with_capacity(3);
    let mut timed_out = false;
    for capability in [AppContainer, JobObjects, Junctions] {
        let spent = now_ms().saturating_sub(start);
        let left = total_ms.saturating_sub(spent);
        if left == 0 {
            timed_out = true;
            checks.push(WinLaunchCheck::missing(
                capability,
                REASON_DEADLINE,
                EVIDENCE_SKIPPED,
            ));
            continue;
        }
        let check = run_check(capability, left);
        timed_out = timed_out || check.reason == REASON_DEADLINE;
        checks.push(check);
    }
    WinLaunchOutcome { checks, timed_out }
}

#[cfg(target_os = "windows")]
pub fn collect_win_launch_checks(request_id: &str, budget_ms: u64) -> WinLaunchOutcome {
    use WinLaunchCapability::{AppContainer, JobObjects, Junctions};
    let tag = crate::win_probe_os::probe_tag(request_id);
    let start = std::time::Instant::now();
    let now_ms = || start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
    run_win_launch_checks(budget_ms, &now_ms, &mut |capability, per_ms| {
        let per = std::time::Duration::from_millis(per_ms.max(1));
        match capability {
            AppContainer => {
                let tag = tag.clone();
                crate::win_probe_os::run_bounded(per, move || {
                    crate::win_probe_os::probe_appcontainer(&tag)
                })
                .unwrap_or_else(|| {
                    WinLaunchCheck::missing(AppContainer, REASON_DEADLINE, "appcontainer-timeout")
                })
            }
            JobObjects => crate::win_probe_os::run_bounded(per, move || {
                crate::win_probe_os::probe_job_objects(per)
            })
            .unwrap_or_else(|| {
                WinLaunchCheck::missing(JobObjects, REASON_DEADLINE, "job-objects-timeout")
            }),
            Junctions => {
                let tag = tag.clone();
                crate::win_probe_os::run_bounded(per, move || {
                    crate::win_probe_os::probe_junction(&tag)
                })
                .unwrap_or_else(|| {
                    WinLaunchCheck::missing(Junctions, REASON_DEADLINE, "junction-timeout")
                })
            }
        }
    })
}

/// The restricted launch's own precondition (`map_restricted_launch_probe`), within `budget_ms`.
pub fn collect_restricted_launch_checks(budget_ms: u64) -> WinLaunchOutcome {
    use WinLaunchCapability::JobObjects;
    #[cfg(target_os = "windows")]
    let check = {
        let per = std::time::Duration::from_millis(budget_ms.max(1));
        crate::win_probe_os::run_bounded(per, move || crate::win_probe_os::probe_job_objects(per))
            .unwrap_or_else(|| {
                WinLaunchCheck::missing(JobObjects, REASON_DEADLINE, "job-objects-timeout")
            })
    };
    #[cfg(not(target_os = "windows"))]
    let check = {
        let _ = budget_ms;
        WinLaunchCheck::missing(JobObjects, REASON_UNSUPPORTED_OS, REASON_UNSUPPORTED_OS)
    };
    let timed_out = check.reason == REASON_DEADLINE;
    WinLaunchOutcome {
        checks: vec![check],
        timed_out,
    }
}

#[cfg(target_os = "windows")]
pub use crate::win_probe_os::probe_tag;

pub(crate) fn check_deadline(
    deadline: &wefton_contracts::platform_records::PlatformDeadline,
) -> Result<(), WeftonError> {
    if deadline.remaining_ms == 0 {
        return Err(refusal(
            "isolation probe deadline already expired; no probe ran",
        ));
    }
    if deadline
        .absolute_not_after_utc
        .is_some_and(|end| end <= crate::wall_now())
    {
        return Err(refusal(
            "isolation probe deadline already expired; no probe ran",
        ));
    }
    Ok(())
}

fn refusal(message: &str) -> WeftonError {
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String(REASON_DEADLINE.to_string()),
    );
    wefton_foundation::core_error::wefton_error(
        ErrorCode::IoError,
        message,
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}

fn evidence_of(check: &WinLaunchCheck) -> EnforcementCapabilityEvidence {
    let level = if check.supported {
        EnforcementCapabilityLevel::Native
    } else if check.reason == REASON_DEADLINE {
        EnforcementCapabilityLevel::Unverified
    } else {
        EnforcementCapabilityLevel::Absent
    };
    EnforcementCapabilityEvidence {
        name: check.capability.name().to_string(),
        level,
        evidence_ref: check.evidence_ref.clone(),
        preserved_gpu_semantics: Vec::new(),
    }
}

fn copy_scope(
    scope: &wefton_contracts::platform_records::PlatformScope,
) -> wefton_contracts::platform_records::PlatformScope {
    wefton_contracts::platform_records::PlatformScope {
        os: scope.os.clone(),
        user_identity: scope.user_identity.clone(),
        data_dir_identity: scope.data_dir_identity.clone(),
        project_id: scope.project_id.clone(),
    }
}

fn push_unique(keys: &mut Vec<String>, key: &str) {
    if !keys.iter().any(|existing| existing == key) {
        keys.push(key.to_string());
    }
}
