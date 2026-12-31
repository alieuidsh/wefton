#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

fn unused(what: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!("fixture: {what} is not used by these tests"),
        details: BTreeMap::new(),
    }
}

#[derive(Clone)]
pub(crate) struct GitPorts(pub(crate) Arc<AtomicUsize>);

impl wefton_execution_ports::process::ProcessPort for GitPorts {
    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<
        Option<wefton_execution_ports::process::ChildExit>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unused("GitPorts"))
    }
    fn spawn_detached(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unused("GitPorts"))
    }
    fn spawn(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<
        wefton_execution_ports::process::ChildHandle,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unused("GitPorts"))
    }
    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeLivenessResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unused("GitPorts"))
    }
    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<
        wefton_contracts::activity_event::ProcessActivitySample,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unused("GitPorts"))
    }
    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeCloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unused("GitPorts"))
    }
    fn cancellation_requested(&self, _cancel_ref: &str) -> Result<bool, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unused("GitPorts"))
    }
}

impl wefton_execution_ports::isolation_backend::IsolationBackend for GitPorts {
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), wefton_foundation::core_error::WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unused("GitPorts"))
    }
    fn probe(
        &self,
        _request: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> Result<
        wefton_contracts::platform_records::BackendProbeResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unused("GitPorts"))
    }
    fn spawn(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        self.0.fetch_add(1, Ordering::SeqCst);
        wefton_contracts::platform_records::BackendLaunchResult::Refused(Box::new(
            wefton_contracts::platform_records::PlatformError {
                interface_revision: _request.interface_revision.clone(),
                schema_version: _request.schema_version,
                request_id: _request.request_id.clone(),
                scope: _request.scope.clone(),
                class: wefton_contracts::platform_records::PlatformErrorClass::Unsupported,
                reason_code: "fixture_unavailable".to_owned(),
                retryable: false,
                phase: String::new(),
                deadline_exceeded: false,
                owned_identity: None,
                message_key: String::new(),
                message_args: BTreeMap::new(),
                remedy_key: String::new(),
            },
        ))
    }
    fn network_apply(
        &self,
        _request: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<
        wefton_execution_ports::isolation_backend::NetworkApplyResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unused("GitPorts"))
    }
    fn exec_bounded(
        &self,
        _request: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<
        wefton_execution_ports::isolation_backend::BoundedExecResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unused("GitPorts"))
    }
    fn engine_command_tail(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
        _max_bytes: usize,
    ) -> Result<(i32, Vec<u8>, bool), WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unused("GitPorts"))
    }
    fn run_check(
        &self,
        _request: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
        _clock: &dyn wefton_execution_ports::clock::ClockPort,
        _cancel: &dyn Fn() -> Result<bool, WeftonError>,
        _on_output: &mut wefton_execution_ports::isolation_backend::CheckOutputCallback<'_>,
    ) -> Result<wefton_execution_ports::isolation_backend::CheckExecutionResult, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unused("GitPorts"))
    }
}

impl wefton_feature_ports::isolation::LaunchAuthorization for GitPorts {
    fn authorize(
        &self,
        _policy: &wefton_contracts::platform_policy_records::EffectivePolicy,
    ) -> Result<
        wefton_contracts::platform_policy_records::PolicyDecisionResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unused("GitPorts"))
    }
    fn authorize_recovery(
        &self,
        _request: &wefton_contracts::platform_policy_records::RecoveryPolicyRequest,
    ) -> Result<
        wefton_contracts::platform_policy_records::PolicyDecisionResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unused("GitPorts"))
    }
}

impl wefton_feature_ports::isolation::IsolationService for GitPorts {
    fn authorize_launch(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> Result<
        wefton_feature_ports::isolation::AuthorizedLaunch,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unused("GitPorts"))
    }
    fn prepare_mount(
        &self,
        _plan: &wefton_feature_ports::isolation::MountPlan,
    ) -> Result<
        wefton_feature_ports::isolation::MountPlan,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unused("GitPorts"))
    }
    fn credential_context(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_contracts::usage_records::UsageLaunchContext,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unused("GitPorts"))
    }
    fn egress_plan(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_feature_ports::isolation::EgressPlan,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unused("GitPorts"))
    }
    fn launch_context(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_contracts::usage_records::UsageLaunchContext,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unused("GitPorts"))
    }
}

impl wefton_feature_ports::intake::EffectAuthorization for GitPorts {
    fn authorize_effect(
        &self,
        _principal: &str,
        _operation: &str,
        _scope: &wefton_feature_ports::intake::EffectScope,
    ) -> Result<
        wefton_feature_ports::intake::EffectEvidence,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unused("GitPorts"))
    }
    fn with_effect(
        &self,
        _evidence: &wefton_feature_ports::intake::EffectEvidence,
        _principal: &str,
        _operation: &str,
        _scope: &wefton_feature_ports::intake::EffectScope,
        _effect: &mut dyn FnMut() -> Result<(), wefton_foundation::core_error::WeftonError>,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unused("GitPorts"))
    }
    fn with_native_writer(
        &self,
        _evidence: &wefton_feature_ports::intake::EffectEvidence,
        _principal: &str,
        _scope: &wefton_feature_ports::intake::EffectScope,
        _read_scopes: &[wefton_feature_ports::intake::EffectScope],
        _spawn: &mut dyn FnMut() -> Result<
            wefton_contracts::platform_tree_records::ProcessTreeIdentity,
            wefton_foundation::core_error::WeftonError,
        >,
    ) -> Result<
        wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unused("GitPorts"))
    }
}

struct FakeGitRun;
impl wefton_execution_ports::process::GitRunPort for FakeGitRun {
    fn run_git(
        &self,
        _cwd: &std::path::Path,
        _args: &[String],
        _env: &wefton_contracts::child_env::ChildEnvironment,
        _input: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<
        wefton_execution_ports::process::GitRunOutput,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "unused Git runner".to_owned(),
            details: Default::default(),
        })
    }
}

pub(crate) struct StubSyncProbe;
impl wefton_projects::worktree_share::HostPathProbe for StubSyncProbe {
    fn real_path(&self, _path: &str) -> Result<Option<String>, WeftonError> {
        Err(unused("probe"))
    }
    fn is_directory(&self, _path: &str) -> bool {
        false
    }
}
pub(crate) fn stub_sync_inputs() -> (
    Arc<dyn wefton_projects::worktree_share::HostPathProbe + Send + Sync>,
    wefton_contracts::child_env::ChildEnvironment,
    String,
    Arc<dyn wefton_execution_ports::process::GitRunPort>,
) {
    (
        Arc::new(StubSyncProbe),
        Default::default(),
        "linux".to_owned(),
        Arc::new(FakeGitRun),
    )
}

impl wefton_execution_ports::process::GitRunPort for GitPorts {
    fn run_git(
        &self,
        _cwd: &std::path::Path,
        _args: &[String],
        _env: &wefton_contracts::child_env::ChildEnvironment,
        _input: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unused("GitPorts::run_git"))
    }
}

pub(crate) fn stub_state(
    state: impl wefton_state_ports::store::StatePorts + 'static,
) -> Arc<dyn wefton_state_ports::store::StatePorts> {
    Arc::new(state)
}

pub(crate) fn stub_agents(
    agents: impl wefton_feature_ports::agents::AgentService + 'static,
) -> Arc<dyn wefton_feature_ports::agents::AgentService> {
    Arc::new(agents)
}
