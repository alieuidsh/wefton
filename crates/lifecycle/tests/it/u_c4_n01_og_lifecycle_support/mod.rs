#[path = "../../../../feature-ports/tests/it/u_n01_graph_owner_support/mod.rs"]
pub mod graph_fixtures;

use std::sync::atomic::{AtomicUsize, Ordering};
use wefton_contracts::{
    activity_event, platform_records as records, platform_tree_records as tree,
};
use wefton_execution_ports::{clock::ClockPort, isolation_backend as backend, process};
use wefton_foundation::core_error::WeftonError;
type R<T> = Result<T, WeftonError>;

#[derive(Default)]
pub(crate) struct RecordingClock(pub(crate) AtomicUsize);
#[derive(Default)]
pub(crate) struct RecordingExecution(pub(crate) AtomicUsize);

impl ClockPort for RecordingClock {
    fn now(&self) -> std::time::SystemTime {
        self.0.fetch_add(1, Ordering::SeqCst);
        std::time::SystemTime::UNIX_EPOCH
    }
    fn sleep(&self, _: u64) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected reconcile")
    }
    fn elapsed_origin(&self) -> Box<dyn Fn() -> std::time::Duration + Send + Sync> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::new(|| std::time::Duration::ZERO)
    }
}

macro_rules! recording_port {
    ($trait:path { $(fn $name:ident ($($arg:ident: $ty:ty),*) $(-> $ret:ty)?;)* $(default fn $default_name:ident ($($default_arg:ident: $default_ty:ty),*) -> $default_ret:ty $body:block)* }) => {
        impl $trait for RecordingExecution {
            $(fn $name(&self, $($arg: $ty),*) $(-> $ret)? {
                self.0.fetch_add(1, Ordering::SeqCst);
                panic!("unexpected execution port call")
            })*
            $(fn $default_name(&self, $($default_arg: $default_ty),*) -> $default_ret {
                self.0.fetch_add(1, Ordering::SeqCst);
                $body
            })*
        }
    };
}

recording_port!(process::ProcessPort {
    fn wait_exit(_tree: &tree::ProcessTreeIdentity, _deadline: &records::PlatformDeadline) -> R<Option<process::ChildExit>>;
    fn spawn_detached(_request: &process::ProcessSpawnRequest) -> R<tree::ProcessTreeIdentity>;
    fn spawn(_request: &process::ProcessSpawnRequest) -> R<process::ChildHandle>;
    fn check_fresh_identity(_request: &tree::TreeLivenessRequest) -> R<tree::TreeLivenessResult>;
    fn sample_activity(_tree: &tree::ProcessTreeIdentity) -> R<activity_event::ProcessActivitySample>;
    fn close_tree(_request: &tree::TreeCloseRequest) -> R<tree::TreeCloseResult>;
    default fn cancellation_requested(_cancel_ref: &str) -> R<bool> {
        Err(unsupported("cancellation observation unavailable", "cancellation_observation_unavailable"))
    }
});

recording_port!(backend::IsolationBackend {
    fn engine_command(_argv: &[String], _timeout: std::time::Duration) -> R<(i32, Vec<u8>, Vec<u8>)>;
    fn probe(_request: &records::BackendProbeRequest) -> R<records::BackendProbeResult>;
    fn spawn(_request: &records::BackendSpawnRequest) -> records::BackendLaunchResult;
    fn network_apply(_request: &records::NetworkApplyRequest) -> R<backend::NetworkApplyResult>;
    fn exec_bounded(_request: &records::BoundedExecRequest) -> R<backend::BoundedExecResult>;
    fn run_check(_request: &backend::CheckExecutionRequest, _clock: &dyn ClockPort, _cancel: &dyn Fn() -> R<bool>, _on_output: &mut backend::CheckOutputCallback<'_>) -> R<backend::CheckExecutionResult>;
    default fn engine_command_tail(_argv: &[String], _timeout: std::time::Duration, _max_bytes: usize) -> R<(i32, Vec<u8>, bool)> {
        Err(unsupported("engine command tail unavailable", "engine_command_tail_unavailable"))
    }
});

pub(crate) fn unsupported(message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: message.to_string(),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(reason.to_string()),
        )]),
    }
}

impl wefton_state_ports::filesystem::FilesystemPort for RecordingExecution {
    fn disk_space(&self, _path: &std::path::Path) -> R<(u64, u64)> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unsupported(
            "Disk space is unsupported",
            "filesystem_disk_space_unavailable",
        ))
    }
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::DisposableCopy,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected input call")
    }
    fn entry_stat(
        &self,
        _path: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, wefton_foundation::core_error::WeftonError>
    {
        {
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("unexpected input call")
        }
    }
    fn real_path(
        &self,
        _path: &std::path::Path,
    ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
        {
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("unexpected input call")
        }
    }
    fn readable_dir(
        &self,
        _path: &std::path::Path,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        {
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("unexpected input call")
        }
    }
    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        {
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("unexpected input call")
        }
    }
    fn acquire(
        &self,
        _request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
        wefton_foundation::core_error::WeftonError,
    > {
        {
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("unexpected input call")
        }
    }
}

impl wefton_state_ports::filesystem::LocalFolderGuard for RecordingExecution {
    fn assert_local_folder(
        &self,
        _folder: &std::path::Path,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        {
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("unexpected input call")
        }
    }
}

impl wefton_state_ports::credentials::AgentTokenIssuer for RecordingExecution {
    fn issue_agent_token(
        &self,
        _agent_id: &str,
        _project_id: &str,
        _ttl_seconds: u64,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        {
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("unexpected input call")
        }
    }
}

impl wefton_state_ports::credentials::AgentTokenVerifier for RecordingExecution {
    fn verify_agent_token(
        &self,
        _token: &str,
    ) -> Result<
        wefton_state_ports::credentials::AgentTokenClaims,
        wefton_foundation::core_error::WeftonError,
    > {
        {
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("unexpected input call")
        }
    }
}

impl wefton_execution_ports::process::LocalProbePort for RecordingExecution {
    fn probe_local_executable(
        &self,
        _request: &wefton_execution_ports::process::LocalProbeRequest,
    ) -> Result<
        wefton_execution_ports::process::LocalProbeResult,
        wefton_foundation::core_error::WeftonError,
    > {
        {
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("unexpected input call")
        }
    }
    fn is_pid_alive(&self, _pid: u32) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        {
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("unexpected input call")
        }
    }
}

impl wefton_execution_ports::platform::RegistrationPort for RecordingExecution {
    fn plan(
        &self,
        _request: &wefton_execution_ports::platform::RegistrationPlanRequest,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        {
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("unexpected input call")
        }
    }
    fn apply(
        &self,
        _request: &wefton_execution_ports::platform::RegistrationApplyRequest,
        _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        {
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("unexpected input call")
        }
    }
    fn disable(
        &self,
        _request: &wefton_execution_ports::platform::RegistrationDisableRequest,
        _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        {
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("unexpected input call")
        }
    }
    fn remove(
        &self,
        _request: &wefton_execution_ports::platform::RegistrationRemoveRequest,
        _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        {
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("unexpected input call")
        }
    }
}

impl wefton_execution_ports::http::HttpPort for RecordingExecution {
    fn transfer_from_hosts(
        &self,
        _request: &wefton_execution_ports::http::HttpTransferRequest,
        _hosts: &[String],
        _cancellation: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
    ) -> Result<
        wefton_execution_ports::http::HttpTransferResult,
        wefton_foundation::core_error::WeftonError,
    > {
        {
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("unexpected input call")
        }
    }
    fn transfer(
        &self,
        _request: &wefton_execution_ports::http::HttpTransferRequest,
    ) -> Result<
        wefton_execution_ports::http::HttpTransferResult,
        wefton_foundation::core_error::WeftonError,
    > {
        {
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("unexpected input call")
        }
    }
}

impl wefton_execution_ports::os_events::OsEventSource for RecordingExecution {
    fn observe_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::OperationClock,
        wefton_foundation::core_error::WeftonError,
    > {
        {
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("unexpected input call")
        }
    }
    fn run(
        &self,
        _scope: &wefton_contracts::platform_records::PlatformScope,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
        _on_event: &mut dyn FnMut(wefton_contracts::platform_recovery_records::LifecycleEvent),
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        {
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("unexpected input call")
        }
    }
}

recording_port!(process::StatusExclusionPort {
    fn exclude_from_status(_repo: &std::path::Path, _entry: &str,
_git: &wefton_foundation::git_repo::GitRepo) -> process::StatusExcludeOutcome;
});

recording_port!(wefton_execution_ports::runner_host::RunnerHostPort {
    fn daemon_spawn_request(_project_id: &str) -> R<process::ProcessSpawnRequest>;
    fn self_pid() -> R<u32>;
    fn process_start_identity(_pid: u32, _timeout: std::time::Duration) -> R<Option<std::time::SystemTime>>;
    fn terminate_tree(_pid: u32, _expected_start: Option<std::time::SystemTime>, _policy: wefton_execution_ports::runner_host::RunnerTerminationPolicy, _timeout: std::time::Duration) -> R<wefton_execution_ports::runner_host::RunnerTerminationOutcome>;
});

recording_port!(wefton_execution_ports::transport::RuntimeProbeInputPort {
    fn context(_runtime_id: &str) -> R<wefton_contracts::usage_records::RuntimeProbeContextInput>;
});

recording_port!(wefton_feature_ports::lifecycle::LifecycleService {
    fn register_tree(_tree: &tree::ProcessTreeIdentity) -> R<tree::TreeRegistrationResult>;
    fn acquire_claim(_request: &wefton_feature_ports::lifecycle::LifecycleClaimAcquireRequest) -> R<tree::LifecycleClaimResult>;
    fn release_claim(_request: &wefton_feature_ports::lifecycle::LifecycleClaimReleaseRequest) -> R<tree::LifecycleClaimResult>;
    fn liveness(_request: &tree::TreeLivenessRequest) -> R<tree::TreeLivenessResult>;
    fn close(_request: &tree::TreeCloseRequest) -> R<tree::TreeCloseResult>;
});

impl wefton_feature_ports::sessions::SessionService for RecordingExecution {
    fn run_host(
        &self,
        _request: &wefton_feature_ports::sessions::SessionHostRequest,
    ) -> Result<
        wefton_feature_ports::sessions::SessionHostOutcome,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected sibling call")
    }
    fn session_command(
        &self,
        _command: &wefton_feature_ports::sessions::SessionCommand,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected sibling call")
    }
    fn start_turn(
        &self,
        _request: &wefton_contracts::turn_contract::TurnRequest,
        _on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<
        wefton_contracts::turn_contract::TurnResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected sibling call")
    }
    fn cancel_turn(
        &self,
        _request: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> Result<
        wefton_contracts::turn_contract::CloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected sibling call")
    }
    fn close_session(
        &self,
        _request: &wefton_contracts::turn_contract::CloseRequest,
    ) -> Result<
        wefton_contracts::turn_contract::CloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected sibling call")
    }
    fn assemble_prompt(
        &self,
        _session_id: &str,
    ) -> Result<
        wefton_feature_ports::sessions::PromptAssembly,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected sibling call")
    }
    fn claim_work(
        &self,
        _identity: &wefton_contracts::platform_tree_records::WorkIdentity,
    ) -> Result<
        wefton_contracts::platform_tree_records::WorkClaimResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected sibling call")
    }
    fn latest_event(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_contracts::usage_outcome_records::UsageLifecycleEvent,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected sibling call")
    }
    fn run_durations(
        &self,
        _project_id: &str,
        _run_ids: &[String],
    ) -> Result<
        Vec<wefton_feature_ports::sessions::RunDuration>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected sibling call")
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, wefton_foundation::core_error::WeftonError>
    {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected sibling call")
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, wefton_foundation::core_error::WeftonError>
    {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected sibling call")
    }
    fn run_status(
        &self,
        _run_id: &str,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, wefton_foundation::core_error::WeftonError>
    {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected sibling call")
    }
    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: std::time::Duration,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, wefton_foundation::core_error::WeftonError>
    {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected sibling call")
    }
    fn agent_runs(
        &self,
        _agent: Option<&str>,
        _project_id: Option<&str>,
        _finalize: Option<&str>,
        _actor: Option<&str>,
        _force: bool,
        _reason: Option<&str>,
    ) -> Result<
        Vec<wefton_feature_ports::sessions::RunListRow>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected sibling call")
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected sibling call")
    }
    fn stop_session(
        &self,
        _agent: &str,
        _actor: &str,
        _project: Option<&str>,
        _grace: Option<std::time::Duration>,
        _force_unconfirmed: bool,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected sibling call")
    }
    fn runner_status(
        &self,
        _project_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected sibling call")
    }
    fn reconcile_runs(
        &self,
        _request: &wefton_contracts::platform_recovery_records::RecoveryReconcileRequest,
    ) -> Result<
        Vec<wefton_contracts::platform_recovery_records::RecoveryItem>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected sibling call")
    }
}

impl wefton_feature_ports::recovery::RecoveryService for RecordingExecution {
    fn flush(
        &self,
        _request: &wefton_contracts::platform_recovery_records::RecoveryFlushRequest,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RecoveryFlushResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected sibling call")
    }
    fn reconcile(
        &self,
        _request: &wefton_contracts::platform_recovery_records::RecoveryReconcileRequest,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RecoveryReconcileResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected sibling call")
    }
}

impl wefton_feature_ports::isolation::LaunchAuthorization for RecordingExecution {
    fn authorize(
        &self,
        _policy: &wefton_contracts::platform_policy_records::EffectivePolicy,
    ) -> Result<
        wefton_contracts::platform_policy_records::PolicyDecisionResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected sibling call")
    }
    fn authorize_recovery(
        &self,
        _request: &wefton_contracts::platform_policy_records::RecoveryPolicyRequest,
    ) -> Result<
        wefton_contracts::platform_policy_records::PolicyDecisionResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected sibling call")
    }
}

impl wefton_feature_ports::messages::MessageRecovery for RecordingExecution {
    fn flush_journal(
        &self,
        _request: &wefton_contracts::platform_recovery_records::RecoveryFlushRequest,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RecoveryFlushResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected sibling call")
    }
    fn settle_message(
        &self,
        _task_id: &str,
    ) -> Result<
        wefton_feature_ports::messages::SettlementResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected sibling call")
    }
    fn reconcile_work(
        &self,
        _request: &wefton_contracts::platform_recovery_records::RecoveryReconcileRequest,
    ) -> Result<
        Vec<wefton_contracts::platform_recovery_records::RecoveryItem>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected sibling call")
    }
}

impl wefton_state_ports::credentials::CredentialPort for RecordingExecution {
    fn save(
        &self,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
        _: &[u8],
    ) -> R<
        wefton_state_ports::store::DurableCommit<
            wefton_state_ports::credentials::CredentialReference,
        >,
    > {
        panic!("unexpected credentials access")
    }
    fn acquire(
        &self,
        _: &wefton_state_ports::credentials::CredentialReference,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> R<Box<dyn wefton_state_ports::credentials::CredentialLease>> {
        panic!("unexpected credentials access")
    }
}
