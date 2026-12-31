#![allow(dead_code)]

#[cfg(target_os = "linux")]
use super::Prod;
#[cfg(target_os = "linux")]
use wefton_foundation::core_error::WeftonError;

#[cfg(target_os = "linux")]
impl Prod {
    fn maintenance_coordinator(
        &self,
    ) -> wefton_maintenance::ops_maintenance::MaintenanceCoordinator {
        let state = self.state_inputs();
        let execution = self.execution_inputs();
        let handles = self.handles();
        wefton_maintenance::ops_maintenance::maintenance_coordinator(
            state.state.clone(),
            execution.process.clone(),
            handles.clone(),
            (
                handles.clone(),
                handles.clone(),
                execution.probe.clone(),
                handles.clone(),
            ),
            handles.clone(),
            handles.clone(),
            handles.clone(),
            execution.clock.clone(),
        )
    }

    pub fn run_maintenance(
        &self,
        request: &wefton_maintenance::ops_maintenance_steps::MaintenanceRunRequest,
        steps: &[Box<dyn wefton_maintenance::ops_maintenance_steps::MaintenanceStep>],
    ) -> Result<wefton_maintenance::ops_maintenance_steps::MaintenanceRunResult, WeftonError> {
        let coordinator = self.maintenance_coordinator();
        let engine = self.execution_inputs().backend.clone();
        wefton_maintenance::ops_maintenance_steps::run_maintenance(
            &coordinator,
            Some(engine.as_ref()),
            request,
            steps,
        )
    }

    pub fn run_maintenance_pass(
        &self,
        request: &wefton_maintenance::ops_maintenance::MaintenancePassRequest,
    ) -> Result<wefton_maintenance::ops_maintenance::MaintenancePassResult, WeftonError> {
        let coordinator = self.maintenance_coordinator();
        wefton_maintenance::ops_maintenance::run_maintenance_pass(&coordinator, request)
    }
}

pub fn default_steps() -> Vec<Box<dyn wefton_maintenance::ops_maintenance_steps::MaintenanceStep>> {
    wefton_maintenance::ops_maintenance_steps::default_steps()
}
