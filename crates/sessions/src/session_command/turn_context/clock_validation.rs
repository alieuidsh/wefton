use wefton_contracts::platform_policy_records::OperationClock;
use wefton_contracts::platform_records::ClockEvidence;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub(crate) fn validate_clock(clock: &OperationClock, project: &str) -> Result<(), WeftonError> {
    if clock.interface_revision.is_empty()
        || clock.schema_version == 0
        || clock.request_id.is_empty()
        || clock.operation_id.is_empty()
        || clock.boot_identity.is_empty()
        || clock.phase.is_empty()
        || clock.scope.os.is_empty()
        || clock.scope.user_identity.is_empty()
        || clock.scope.data_dir_identity.is_empty()
        || clock.scope.project_id.as_deref() != Some(project)
        || !matches!(&clock.clock_evidence, ClockEvidence::VerifiedWithBaseline { boot_identity, source, sampled_utc, awake_ms, suspend_inclusive_ms }
            if boot_identity == &clock.boot_identity && !boot_identity.is_empty()
                && matches!(source.as_str(), "LinuxBoottimeMonotonic" | "WindowsInterruptTimes" | "MacContinuousAbsolute")
                && *sampled_utc == clock.started_utc && suspend_inclusive_ms >= awake_ms)
    {
        return Err(WeftonError {
            code: ErrorCode::IntegrityFailure,
            message: "Turn context is unavailable".into(),
            details: [(
                "reason".into(),
                JsonValue::String("turn_context_operation_clock_unavailable".into()),
            )]
            .into_iter()
            .collect(),
        });
    }
    Ok(())
}
