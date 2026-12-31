#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CollectionTrigger {
    AfterTurn,
    RunnerTimer,
    MaintenancePass,
}

#[derive(Clone)]
pub struct CollectionSchedule {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    _reports: std::sync::Arc<crate::report_service::ReportService>,
}

pub fn collection_schedule(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    _reports: std::sync::Arc<crate::report_service::ReportService>,
) -> crate::collection_schedule::CollectionSchedule {
    CollectionSchedule {
        _state,
        _process,
        _agents,
        _reports,
    }
}

pub fn collection_enabled(check_minutes: u64) -> bool {
    check_minutes != 0
}

pub fn check_is_stale(
    checked_at: Option<std::time::SystemTime>,
    check_minutes: u64,
    now: std::time::SystemTime,
) -> bool {
    let Some(checked_at) = checked_at else {
        return true;
    };
    let Ok(elapsed) = now.duration_since(checked_at) else {
        return false;
    };
    let threshold = std::time::Duration::from_secs(check_minutes.saturating_mul(60));
    elapsed >= threshold
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AfterTurnStart {
    Started,
    Off,
    NoSandbox,
    NoLogin,
    Fresh,
    Error,
}

pub fn start_after_turn(
    _schedule: &crate::collection_schedule::CollectionSchedule,
    _project_id: &str,
    _actor: &str,
) -> crate::collection_schedule::AfterTurnStart {
    todo!("S16a:spec-usage-readings.md:231")
}

pub fn runner_tick(
    _schedule: &crate::collection_schedule::CollectionSchedule,
    _project_id: &str,
    _force: bool,
) -> bool {
    todo!("S16a:spec-usage-readings.md:231")
}

pub fn maintenance_check(
    _schedule: &crate::collection_schedule::CollectionSchedule,
    _project_id: &str,
    _actor: &str,
) -> Result<
    Option<wefton_contracts::usage_check_records::UsageCheckResult>,
    wefton_foundation::core_error::WeftonError,
> {
    todo!("S16a:spec-usage-readings.md:231")
}

pub fn run_single_flight(
    schedule: &crate::collection_schedule::CollectionSchedule,
    project_id: &str,
    _trigger: crate::collection_schedule::CollectionTrigger,
    _if_stale: bool,
    _actor: &str,
) -> Result<
    wefton_contracts::usage_check_records::UsageCheckResult,
    wefton_foundation::core_error::WeftonError,
> {
    use wefton_contracts::usage_check_records::{CheckSkip, UsageCheckResult};
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    if project_id.is_empty() {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "Project is required".into(),
            details: Default::default(),
        });
    }
    let options = wefton_state_ports::store::LockOptions {
        timeout: std::time::Duration::ZERO,
        stale_after: std::time::Duration::from_secs(5),
    };
    let store = schedule._state.store();
    let mut guard = None;
    for _ in 0..2 {
        match store.acquire_file_lock(std::path::Path::new("usage.lock"), &options) {
            Ok(lock) => {
                guard = Some(lock);
                break;
            }
            Err(err) if matches!(err.details.get("reason"), Some(JsonValue::String(reason)) if reason == "lock_timeout") =>
                {}
            Err(err) => return Err(err),
        }
    }
    let Some(lock) = guard else {
        return Ok(UsageCheckResult {
            skipped: Some(CheckSkip::UsageCheckRunning),
            rows: vec![],
            alerts: vec![],
            pending: vec![],
            resets: vec![],
            failures: vec![],
            lines: vec![],
            runtimes: vec![],
        });
    };
    lock.release()?;
    Err(WeftonError {
        code: ErrorCode::Unsupported,
        message: "Usage single-flight check is unavailable".into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            JsonValue::String("usage_check_clock_unavailable".into()),
        )]),
    })
}
