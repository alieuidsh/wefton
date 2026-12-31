pub trait LifecycleClocks: Send + Sync {
    fn start_clock(
        &self,
        operation_id: &str,
        scope: &wefton_contracts::platform_records::PlatformScope,
        owner_epoch: u64,
        phase: &str,
        budget_ms: u64,
    ) -> Result<
        wefton_contracts::platform_policy_records::OperationClock,
        wefton_foundation::core_error::WeftonError,
    >;
    fn clock(
        &self,
        _operation_id: &str,
    ) -> Result<
        wefton_contracts::platform_policy_records::OperationClock,
        wefton_foundation::core_error::WeftonError,
    >;
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::ClockReconcileResult,
        wefton_foundation::core_error::WeftonError,
    >;
}

pub trait LifecycleEvents: Send + Sync {
    fn dispatch_event(
        &self,
        _event: &wefton_contracts::platform_recovery_records::LifecycleEvent,
    ) -> Result<
        wefton_contracts::platform_recovery_records::LifecycleEventResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn admit_relaunch(
        &self,
        _record: &wefton_contracts::platform_recovery_records::RelaunchAttemptRecord,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RelaunchAdmissionResult,
        wefton_foundation::core_error::WeftonError,
    >;
}
