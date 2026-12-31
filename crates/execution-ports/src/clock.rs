pub trait WorkingDirectoryPort: Send + Sync {
    fn working_directory(
        &self,
    ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairedSample {
    pub source: String,
    pub boot_identity: String,
    pub awake_ms: u64,
    pub total_ms_incl_suspend: u64,
    pub wall_utc: std::time::SystemTime,
    pub evidence: wefton_contracts::platform_records::ClockEvidence,
}

pub trait ClockPort: Send + Sync {
    fn boot_identity(&self) -> Result<String, wefton_foundation::core_error::WeftonError> {
        Err(clock_unavailable())
    }
    fn paired_sample(&self) -> Result<PairedSample, wefton_foundation::core_error::WeftonError> {
        Err(clock_unavailable())
    }
    /// The boot, and how long the machine has been awake in it (ms): the measure
    /// of an age that no clock step moves. `None` where the clock cannot say.
    fn awake_beat(&self) -> Option<(String, u64)> {
        None
    }
    fn now(&self) -> std::time::SystemTime;
    /// Seconds east of UTC where the person is, at `at`; UTC where the host
    /// cannot say.
    fn local_offset_secs(&self, _at: std::time::SystemTime) -> i64 {
        0
    }
    fn sleep(&self, _ms: u64);
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::ClockReconcileResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn elapsed_origin(&self) -> Box<dyn Fn() -> std::time::Duration + Send + Sync> {
        let origin = std::time::Instant::now();
        Box::new(move || origin.elapsed())
    }
    fn deadline_after(&self, _remaining: std::time::Duration) -> Option<std::time::Instant> {
        None
    }
    fn boot_clock_evidence(
        &self,
        _operation_id: &str,
    ) -> Result<
        (
            String,
            std::time::SystemTime,
            u64,
            u64,
            wefton_contracts::platform_records::ClockEvidence,
        ),
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Clock boot identity is unavailable".into(),
            details: std::collections::BTreeMap::from([(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "clock_boot_identity_unavailable".into(),
                ),
            )]),
        })
    }
}

const LOCAL_RECONCILE_BOUND_MS: u64 = 2_000;

pub fn clock_reconcile_bound_ms() -> u64 {
    LOCAL_RECONCILE_BOUND_MS
}

fn clock_unavailable() -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "clock_unconfirmed".into(),
        details: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::ClockPort;
    use wefton_contracts::platform_policy_records::{ClockReconcileResult, OperationClock};
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

    struct ExistingClock;
    impl ClockPort for ExistingClock {
        fn now(&self) -> std::time::SystemTime {
            panic!("unexpected clock read")
        }
        fn sleep(&self, _: u64) {
            panic!("unexpected sleep")
        }
        fn reconcile_clock(&self, _: &OperationClock) -> Result<ClockReconcileResult, WeftonError> {
            panic!("unexpected reconciliation")
        }
        fn elapsed_origin(&self) -> Box<dyn Fn() -> std::time::Duration + Send + Sync> {
            panic!("unexpected elapsed origin")
        }
    }

    #[test]
    fn default_boot_evidence_refuses_without_clock_effects() {
        let clock: &dyn ClockPort = &ExistingClock;
        let error = clock.boot_clock_evidence("operation").unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(error.message, "Clock boot identity is unavailable");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("clock_boot_identity_unavailable".into()))
        );
    }
}
