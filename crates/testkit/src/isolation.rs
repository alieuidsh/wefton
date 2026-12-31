use std::collections::BTreeMap;
use std::sync::Mutex;
use wefton_contracts::platform_records::{BackendProbeRequest, BackendProbeResult};
use wefton_execution_ports::isolation_backend::{
    BoundedExecResult, CheckExecutionRequest, CheckExecutionResult, CheckOutputCallback,
    IsolationBackend, NetworkApplyResult,
};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

fn unsupported(what: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!("fake port does not support {what}"),
        details: BTreeMap::new(),
    }
}

pub type EngineCommandResult = Result<(i32, Vec<u8>, Vec<u8>), WeftonError>;

pub type EngineCommandSlot = std::sync::Mutex<Option<EngineCommandResult>>;

pub struct FakeBackend {
    seen: Mutex<Vec<String>>,
    injected: Mutex<Option<WeftonError>>,
    engine_command: EngineCommandSlot,
    probe_result: Mutex<Option<Result<BackendProbeResult, WeftonError>>>,
    probe_requests: Mutex<Vec<BackendProbeRequest>>,
    spawn_result: Mutex<Option<wefton_contracts::platform_records::BackendLaunchResult>>,
    network_apply: Mutex<Option<Result<NetworkApplyResult, WeftonError>>>,
    exec_bounded: Mutex<Option<Result<BoundedExecResult, WeftonError>>>,
}

impl FakeBackend {
    pub fn new() -> Self {
        FakeBackend {
            seen: Mutex::new(Vec::new()),
            injected: Mutex::new(None),
            engine_command: Mutex::new(None),
            probe_result: Mutex::new(None),
            probe_requests: Mutex::new(Vec::new()),
            spawn_result: Mutex::new(None),
            network_apply: Mutex::new(None),
            exec_bounded: Mutex::new(None),
        }
    }

    pub fn set_engine_command(&self, result: EngineCommandResult) {
        *self.engine_command.lock().expect("fake backend") = Some(result);
    }

    pub fn set_probe(&self, result: Result<BackendProbeResult, WeftonError>) {
        *self.probe_result.lock().expect("fake backend") = Some(result);
    }

    pub fn probe_requests(&self) -> Vec<BackendProbeRequest> {
        self.probe_requests.lock().expect("fake backend").clone()
    }

    pub fn set_spawn(&self, result: wefton_contracts::platform_records::BackendLaunchResult) {
        *self.spawn_result.lock().expect("fake backend") = Some(result);
    }

    pub fn set_network_apply(&self, result: Result<NetworkApplyResult, WeftonError>) {
        *self.network_apply.lock().expect("fake backend") = Some(result);
    }

    pub fn set_exec_bounded(&self, result: Result<BoundedExecResult, WeftonError>) {
        *self.exec_bounded.lock().expect("fake backend") = Some(result);
    }

    pub fn inject_error(&self, error: WeftonError) {
        *self.injected.lock().expect("fake backend") = Some(error);
    }

    pub fn clear_injected(&self) {
        *self.injected.lock().expect("fake backend") = None;
    }

    pub fn take_seen(&self) -> Vec<String> {
        std::mem::take(&mut self.seen.lock().expect("fake backend"))
    }

    fn note(&self, line: &str) {
        self.seen
            .lock()
            .expect("fake backend")
            .push(line.to_string());
    }

    fn injected_error(&self) -> Option<WeftonError> {
        self.injected.lock().expect("fake backend").clone()
    }

    pub fn refused(
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        wefton_contracts::platform_records::BackendLaunchResult::Refused(Box::new(
            wefton_contracts::platform_records::PlatformError {
                interface_revision: request.interface_revision.clone(),
                schema_version: request.schema_version,
                request_id: request.request_id.clone(),
                scope: request.scope.clone(),
                class: wefton_contracts::platform_records::PlatformErrorClass::Unsupported,
                reason_code: "unsupported".to_string(),
                retryable: false,
                phase: "spawn".to_string(),
                deadline_exceeded: false,
                owned_identity: None,
                message_key: "unsupported".to_string(),
                message_args: BTreeMap::new(),
                remedy_key: "unsupported".to_string(),
            },
        ))
    }
}

impl Default for FakeBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl IsolationBackend for FakeBackend {
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        self.note("IsolationBackend::engine_command");
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self.engine_command.lock().expect("fake backend").clone() {
            Some(result) => result,
            None => Err(unsupported("engine command")),
        }
    }

    fn probe(
        &self,
        request: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> Result<wefton_contracts::platform_records::BackendProbeResult, WeftonError> {
        self.note("IsolationBackend::probe");
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        self.probe_requests
            .lock()
            .expect("fake backend")
            .push(request.clone());
        match self.probe_result.lock().expect("fake backend").clone() {
            Some(result) => result,
            None => Err(unsupported("probe")),
        }
    }

    fn spawn(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        self.note("IsolationBackend::spawn");
        self.spawn_result
            .lock()
            .expect("fake backend")
            .clone()
            .unwrap_or_else(|| Self::refused(request))
    }

    fn network_apply(
        &self,
        _request: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<NetworkApplyResult, WeftonError> {
        self.note("IsolationBackend::network_apply");
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self.network_apply.lock().expect("fake backend").clone() {
            Some(result) => result,
            None => Err(unsupported("network apply")),
        }
    }

    fn exec_bounded(
        &self,
        _request: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<BoundedExecResult, WeftonError> {
        self.note("IsolationBackend::exec_bounded");
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        match self.exec_bounded.lock().expect("fake backend").clone() {
            Some(result) => result,
            None => Err(unsupported("exec bounded")),
        }
    }

    fn run_check(
        &self,
        _request: &CheckExecutionRequest,
        _clock: &dyn wefton_execution_ports::clock::ClockPort,
        _cancel: &dyn Fn() -> Result<bool, WeftonError>,
        _on_output: &mut CheckOutputCallback<'_>,
    ) -> Result<CheckExecutionResult, WeftonError> {
        self.note("IsolationBackend::run_check");
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Err(unsupported("run check"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope() -> wefton_contracts::platform_records::PlatformScope {
        wefton_contracts::platform_records::PlatformScope {
            os: "test".to_string(),
            user_identity: "test".to_string(),
            data_dir_identity: "test".to_string(),
            project_id: None,
        }
    }

    fn deadline() -> wefton_contracts::platform_records::PlatformDeadline {
        wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "o".to_string(),
            phase: "p".to_string(),
            remaining_ms: 1,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        }
    }

    fn request() -> wefton_contracts::platform_records::BackendSpawnRequest {
        use wefton_contracts::{platform_policy_records as ppr, platform_tree_records as ptr};
        wefton_contracts::platform_records::BackendSpawnRequest {
            interface_revision: "1".to_string(),
            schema_version: 1,
            request_id: "r".to_string(),
            scope: scope(),
            reason_code: "test".to_string(),
            work: ptr::WorkIdentity {
                interface_revision: "1".to_string(),
                schema_version: 1,
                request_id: "r".to_string(),
                scope: scope(),
                reason_code: "test".to_string(),
                project_id: "p".to_string(),
                agent_id: "a".to_string(),
                run_id: "run".to_string(),
                session_id: "s".to_string(),
                turn_id: None,
                attempt_id: "att".to_string(),
                request_message_ids: Vec::new(),
                task_ids: Vec::new(),
                runtime_id: "rt".to_string(),
                mode: "m".to_string(),
                context_identity_ref: "c".to_string(),
                owner_epoch: 1,
                checkpoint_ref: None,
                stop_intent_revision: 0,
                predecessor_attempt_id: None,
            },
            parent_tree: None,
            version: ppr::LaunchVersionIdentity {
                interface_revision: "1".to_string(),
                schema_version: 1,
                request_id: "r".to_string(),
                scope: scope(),
                reason_code: "test".to_string(),
                runtime_id: "rt".to_string(),
                mode: "m".to_string(),
                install_id: "i".to_string(),
                selected_version: "v".to_string(),
                artifact_identity: "a".to_string(),
                canonical_executable_identity: "e".to_string(),
                asset_identities: Vec::new(),
                verification_record_ref: "v".to_string(),
                capability_record_ref: "c".to_string(),
                active_generation: 1,
                known_good_ref: None,
                provenance_ref: "p".to_string(),
                integrity_evidence: ppr::IntegrityEvidence::NotPublished,
            },
            lease: ppr::InstallationLease {
                interface_revision: "1".to_string(),
                schema_version: 1,
                request_id: "r".to_string(),
                scope: scope(),
                reason_code: "test".to_string(),
                lease_id: "l".to_string(),
                runtime_id: "rt".to_string(),
                install_id: "i".to_string(),
                version_identity_ref: "v".to_string(),
                purpose: ppr::LeasePurpose::RunUse,
                owner_identity: "o".to_string(),
                owner_epoch: 1,
                fencing_revision: 1,
                expires_at_utc: std::time::SystemTime::UNIX_EPOCH,
                operation_id: "o".to_string(),
            },
            policy: ppr::EffectivePolicy {
                interface_revision: "1".to_string(),
                schema_version: 1,
                request_id: "r".to_string(),
                scope: scope(),
                reason_code: "test".to_string(),
                actor_ref: "a".to_string(),
                authorization_revision: 1,
                policy_revision: 1,
                role: "worker".to_string(),
                work_access: "read-write".to_string(),
                approved_root_identities: Vec::new(),
                reference_roots: Vec::new(),
                review_roots: Vec::new(),
                data_mounts: Vec::new(),
                git_metadata_roots: Vec::new(),
                git_metadata_authority: None,
                state_identity: "s".to_string(),
                version_evidence: None,
                sign_in_store_access_ref: "s".to_string(),
                install_identity: "i".to_string(),
                env_name_allowlist: Vec::new(),
                secret_ref_names: Vec::new(),
                network: ppr::NetworkPolicy {
                    mode: ppr::NetworkMode::None,
                    domain_policy_ref: None,
                    native_cidr_policy_ref: None,
                },
                effective_limits: BTreeMap::new(),
                stop_intent_revision: 0,
            },
            profile_ref: "p".to_string(),
            runtime_id: "rt".to_string(),
            mode: "m".to_string(),
            argv_template_ref: "a".to_string(),
            transient_input_ref: "t".to_string(),
            deadline: deadline(),
            cancel_ref: "c".to_string(),
            account_login_ref: None,
            model: None,
            effort: None,
            session_id: None,
            compact: false,
        }
    }

    #[test]
    fn spawn_refuses_by_default_and_records() {
        let backend = FakeBackend::new();
        let request = request();
        match backend.spawn(&request) {
            wefton_contracts::platform_records::BackendLaunchResult::Refused(error) => {
                assert_eq!(error.request_id, "r");
                assert_eq!(error.reason_code, "unsupported");
            }
            _ => panic!("expected refusal"),
        }
        backend.set_engine_command(Ok((0, vec![1], vec![])));
        assert_eq!(
            backend
                .engine_command(&["x".to_string()], std::time::Duration::from_secs(1))
                .unwrap(),
            (0, vec![1], vec![])
        );
        assert_eq!(
            backend.take_seen(),
            vec![
                "IsolationBackend::spawn",
                "IsolationBackend::engine_command"
            ]
        );
    }
}
