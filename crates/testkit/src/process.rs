use std::collections::BTreeMap;
use std::sync::Mutex;
use wefton_execution_ports::process::{
    ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest, SpawnReconcileToken,
};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

fn unsupported(what: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!("fake port does not support {what}"),
        details: BTreeMap::new(),
    }
}

pub type SpawnDetachedPreset = dyn Fn(
        &ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError>
    + Send
    + Sync;

pub type SpawnPreset =
    dyn Fn(&ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> + Send + Sync;

pub type WaitExitResult = Result<(Option<i32>, Option<String>), WeftonError>;

pub type WaitExitSlot = std::sync::Mutex<Option<WaitExitResult>>;

pub struct FakeProcess {
    seen: Mutex<Vec<String>>,
    injected: Mutex<Option<WeftonError>>,
    wait_exit: WaitExitSlot,
    on_spawn_detached: crate::Preset<SpawnDetachedPreset>,
    on_spawn: crate::Preset<SpawnPreset>,
}

impl FakeProcess {
    pub fn new() -> Self {
        FakeProcess {
            seen: Mutex::new(Vec::new()),
            injected: Mutex::new(None),
            wait_exit: Mutex::new(None),
            on_spawn_detached: Mutex::new(None),
            on_spawn: Mutex::new(None),
        }
    }

    pub fn set_wait_exit(&self, result: WaitExitResult) {
        *self.wait_exit.lock().expect("fake process") = Some(result);
    }

    pub fn on_spawn_detached(
        &self,
        preset: impl Fn(
            &ProcessSpawnRequest,
        ) -> Result<
            wefton_contracts::platform_tree_records::ProcessTreeIdentity,
            WeftonError,
        > + Send
        + Sync
        + 'static,
    ) {
        *self.on_spawn_detached.lock().expect("fake process") = Some(Box::new(preset));
    }

    pub fn on_spawn(
        &self,
        preset: impl Fn(&ProcessSpawnRequest) -> Result<ChildHandle, WeftonError>
        + Send
        + Sync
        + 'static,
    ) {
        *self.on_spawn.lock().expect("fake process") = Some(Box::new(preset));
    }

    pub fn inject_error(&self, error: WeftonError) {
        *self.injected.lock().expect("fake process") = Some(error);
    }

    pub fn clear_injected(&self) {
        *self.injected.lock().expect("fake process") = None;
    }

    pub fn take_seen(&self) -> Vec<String> {
        std::mem::take(&mut self.seen.lock().expect("fake process"))
    }

    fn note(&self, line: &str) {
        self.seen
            .lock()
            .expect("fake process")
            .push(line.to_string());
    }

    fn injected_error(&self) -> Option<WeftonError> {
        self.injected.lock().expect("fake process").clone()
    }
}

impl Default for FakeProcess {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessPort for FakeProcess {
    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        self.note("ProcessPort::wait_exit");
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self.wait_exit.lock().expect("fake process").clone() {
            Some(Ok((exit_code, signal))) => Ok(Some(ChildExit { exit_code, signal })),
            Some(Err(error)) => Err(error),
            None => Err(unsupported("wait exit")),
        }
    }

    fn spawn_detached(
        &self,
        request: &ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        self.note("ProcessPort::spawn_detached");
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self
            .on_spawn_detached
            .lock()
            .expect("fake process")
            .as_ref()
        {
            Some(preset) => preset(request),
            None => Err(unsupported("spawn detached")),
        }
    }

    fn spawn(&self, request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        self.note("ProcessPort::spawn");
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self.on_spawn.lock().expect("fake process").as_ref() {
            Some(preset) => preset(request),
            None => Err(unsupported("spawn")),
        }
    }

    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        self.note("ProcessPort::check_fresh_identity");
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Err(unsupported("check fresh identity"))
    }

    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        self.note("ProcessPort::sample_activity");
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Err(unsupported("sample activity"))
    }

    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        self.note("ProcessPort::close_tree");
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Err(unsupported("close tree"))
    }

    fn reconcile_uncertain(
        &self,
        _token: &SpawnReconcileToken,
    ) -> Result<wefton_execution_ports::process::Reconciled, WeftonError> {
        self.note("ProcessPort::reconcile_uncertain");
        Ok(wefton_execution_ports::process::Reconciled::StillPending)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_reject_and_record() {
        let process = FakeProcess::new();
        let tree = wefton_contracts::platform_tree_records::ProcessTreeIdentity {
            interface_revision: "1".to_string(),
            schema_version: 1,
            request_id: "r".to_string(),
            scope: wefton_contracts::platform_records::PlatformScope {
                os: "test".to_string(),
                user_identity: "test".to_string(),
                data_dir_identity: "test".to_string(),
                project_id: None,
            },
            reason_code: "test".to_string(),
            tree_id: "t".to_string(),
            work_identity_ref: "w".to_string(),
            owner_epoch: 1,
            boot_identity: "b".to_string(),
            root_pid: 1,
            root_start_identity: "s".to_string(),
            supervision_ref: "s".to_string(),
            supervision_mechanism:
                wefton_contracts::platform_tree_records::SupervisionMechanism::ProcessGroup,
            assignment_status:
                wefton_contracts::platform_tree_records::AssignmentStatus::NotApplicable,
            mechanism_evidence_ref: "m".to_string(),
            lifecycle_claim_ref: "l".to_string(),
            backend_invocation_id: "b".to_string(),
            launch_version_ref: "v".to_string(),
            created_at: std::time::SystemTime::UNIX_EPOCH,
            last_verified_at: std::time::SystemTime::UNIX_EPOCH,
        };
        let deadline = wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "o".to_string(),
            phase: "p".to_string(),
            remaining_ms: 1,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        };
        let rejected = process.wait_exit(&tree, &deadline).err().expect("error");
        assert!(rejected.message.contains("wait exit"));
        process.set_wait_exit(Ok((Some(3), None)));
        let exit = process
            .wait_exit(&tree, &deadline)
            .ok()
            .flatten()
            .expect("exit");
        assert_eq!(exit.exit_code, Some(3));
        assert_eq!(
            process.take_seen(),
            vec!["ProcessPort::wait_exit", "ProcessPort::wait_exit"]
        );
    }
}
