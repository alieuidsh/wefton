use std::sync::Arc;

use super::{
    LocalFolderGuard, ServiceOptions, StatePorts, WeftonError, WeftonService, invalid_input,
};

pub(super) fn new_service(
    state: Arc<dyn StatePorts>,
    folders: Arc<dyn LocalFolderGuard>,
    options: ServiceOptions,
) -> Result<WeftonService, WeftonError> {
    wefton_service::orch_service::new_service(
        state,
        folders,
        options,
        Arc::new(FakeProcess),
        Arc::new(FakeClock),
    )
}

struct FakeProcess;

impl wefton_execution_ports::process::ProcessPort for FakeProcess {
    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        Err(invalid_input("process unavailable"))
    }
    fn spawn_detached(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        Err(invalid_input("process unavailable"))
    }
    fn spawn(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        Err(invalid_input("process unavailable"))
    }
    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        Err(invalid_input("process unavailable"))
    }
    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(invalid_input("process unavailable"))
    }
    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        Err(invalid_input("process unavailable"))
    }
}

struct FakeClock;

impl wefton_execution_ports::clock::ClockPort for FakeClock {
    fn now(&self) -> std::time::SystemTime {
        std::time::UNIX_EPOCH
    }
    fn sleep(&self, _ms: u64) {}
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(invalid_input("clock reconciliation unavailable"))
    }
}
