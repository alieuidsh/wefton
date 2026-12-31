use super::ServiceHandles;

impl crate::maintenance::MaintenanceService for ServiceHandles {
    fn diagnostics(
        &self,
        _project_id: &str,
    ) -> Result<crate::maintenance::DiagnosticReport, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Maintenance)?.diagnostics(_project_id)
    }
    fn cleanup(
        &self,
        _request: &crate::maintenance::CleanupRequest,
    ) -> Result<crate::maintenance::DiagnosticReport, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Maintenance)?.cleanup(_request)
    }
    fn schedule_maintenance(
        &self,
        _project_id: &str,
    ) -> Result<crate::maintenance::ScheduledMaintenance, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Maintenance)?.schedule_maintenance(_project_id)
    }
    fn read_setup_sandbox(
        &self,
        _data_dir: Option<&std::path::Path>,
        _cwd: &std::path::Path,
        _explicit: Option<&str>,
    ) -> Result<
        Option<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Maintenance)?.read_setup_sandbox(_data_dir, _cwd, _explicit)
    }
    fn retention_sweep(
        &self,
        _project_id: &str,
    ) -> Result<crate::maintenance::DiagnosticReport, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Maintenance)?.retention_sweep(_project_id)
    }
}
