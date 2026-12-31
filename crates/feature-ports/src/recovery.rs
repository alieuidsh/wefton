pub trait RecoveryService: Send + Sync {
    fn flush(
        &self,
        _request: &wefton_contracts::platform_recovery_records::RecoveryFlushRequest,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RecoveryFlushResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn reconcile(
        &self,
        _request: &wefton_contracts::platform_recovery_records::RecoveryReconcileRequest,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RecoveryReconcileResult,
        wefton_foundation::core_error::WeftonError,
    >;
}
