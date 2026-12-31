use wefton_foundation::core_error::{ErrorCode, WeftonError};
fn fake_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "unused input".into(),
        details: Default::default(),
    }
}
pub struct InputFake;
impl wefton_state_ports::store::StatePorts for InputFake {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self
    }
    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, wefton_foundation::core_error::WeftonError>
    {
        Err(fake_error())
    }
}
impl wefton_state_ports::store::StorePort for InputFake {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(
        &self,
        _collection: &str,
        _id: &str,
    ) -> Result<
        Option<wefton_state_ports::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn list(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
    ) -> Result<
        Vec<wefton_state_ports::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn insert(
        &self,
        _collection: &str,
        _record: &wefton_state_ports::store::InsertRecord,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(
            &mut wefton_state_ports::store::StoredRecord,
        ) -> Result<
            Option<wefton_state_ports::store::StoredRecord>,
            wefton_foundation::core_error::WeftonError,
        >,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<Vec<wefton_state_ports::store::StoredRecord>>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<bool>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(
            &wefton_state_ports::store::StoredRecord,
        ) -> Result<
            wefton_state_ports::store::InsertRecord,
            wefton_foundation::core_error::WeftonError,
        >,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<Vec<String>>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<
        Box<dyn wefton_state_ports::store::AdvisoryLock>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
}
impl wefton_state_ports::audit::AuditPort for InputFake {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        Vec<wefton_state_ports::audit::AuditRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        Vec<wefton_state_ports::audit::AuditRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn append(
        &self,
        _event: &wefton_state_ports::audit::SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditRecord, wefton_foundation::core_error::WeftonError>
    {
        Err(fake_error())
    }
    fn verify(
        &self,
        _options: &wefton_state_ports::audit::AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        wefton_state_ports::audit::AuditVerification,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn archive(
        &self,
        _request: &wefton_state_ports::audit::AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        wefton_state_ports::audit::AuditArchiveResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
}
impl wefton_state_ports::filesystem::FilesystemPort for InputFake {
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::DisposableCopy,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "allocate_disposable_copy is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn entry_stat(
        &self,
        _path: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, wefton_foundation::core_error::WeftonError>
    {
        Err(fake_error())
    }
    fn real_path(
        &self,
        _path: &std::path::Path,
    ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
    fn readable_dir(
        &self,
        _path: &std::path::Path,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn acquire(
        &self,
        _request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
}
impl wefton_state_ports::filesystem::LocalFolderGuard for InputFake {
    fn assert_local_folder(
        &self,
        _folder: &std::path::Path,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
}
impl wefton_state_ports::credentials::CredentialPort for InputFake {
    fn save(
        &self,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
        _value: &[u8],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<
            wefton_state_ports::credentials::CredentialReference,
        >,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn acquire(
        &self,
        _reference: &wefton_state_ports::credentials::CredentialReference,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<
        Box<dyn wefton_state_ports::credentials::CredentialLease>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
}
impl wefton_state_ports::credentials::AgentTokenIssuer for InputFake {
    fn issue_agent_token(
        &self,
        _agent_id: &str,
        _project_id: &str,
        _ttl_seconds: u64,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
}
impl wefton_state_ports::credentials::AgentTokenVerifier for InputFake {
    fn verify_agent_token(
        &self,
        _token: &str,
    ) -> Result<
        wefton_state_ports::credentials::AgentTokenClaims,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
}
impl wefton_execution_ports::process::ProcessPort for InputFake {
    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<
        Option<wefton_execution_ports::process::ChildExit>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn spawn_detached(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn spawn(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<
        wefton_execution_ports::process::ChildHandle,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeLivenessResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<
        wefton_contracts::activity_event::ProcessActivitySample,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeCloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
}
impl wefton_execution_ports::process::LocalProbePort for InputFake {
    fn probe_local_executable(
        &self,
        _request: &wefton_execution_ports::process::LocalProbeRequest,
    ) -> Result<
        wefton_execution_ports::process::LocalProbeResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn is_pid_alive(&self, _pid: u32) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
}
impl wefton_execution_ports::isolation_backend::IsolationBackend for InputFake {
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
    fn probe(
        &self,
        _request: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> Result<
        wefton_contracts::platform_records::BackendProbeResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn spawn(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        wefton_contracts::platform_records::BackendLaunchResult::Refused(Box::new(
            wefton_contracts::platform_records::PlatformError {
                interface_revision: request.interface_revision.clone(),
                schema_version: request.schema_version,
                request_id: request.request_id.clone(),
                scope: request.scope.clone(),
                class: wefton_contracts::platform_records::PlatformErrorClass::Unsupported,
                reason_code: "fixture".into(),
                retryable: false,
                phase: "fixture".into(),
                deadline_exceeded: false,
                owned_identity: None,
                message_key: "fixture".into(),
                message_args: std::collections::BTreeMap::new(),
                remedy_key: "fixture".into(),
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
        Err(fake_error())
    }
    fn exec_bounded(
        &self,
        _request: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<
        wefton_execution_ports::isolation_backend::BoundedExecResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
}
impl wefton_execution_ports::platform::RegistrationPort for InputFake {
    fn plan(
        &self,
        _request: &wefton_execution_ports::platform::RegistrationPlanRequest,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn apply(
        &self,
        _request: &wefton_execution_ports::platform::RegistrationApplyRequest,
        _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn disable(
        &self,
        _request: &wefton_execution_ports::platform::RegistrationDisableRequest,
        _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn remove(
        &self,
        _request: &wefton_execution_ports::platform::RegistrationRemoveRequest,
        _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
}
impl wefton_execution_ports::http::HttpPort for InputFake {
    fn transfer_from_hosts(
        &self,
        _request: &wefton_execution_ports::http::HttpTransferRequest,
        _hosts: &[String],
        _cancellation: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
    ) -> Result<
        wefton_execution_ports::http::HttpTransferResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn transfer(
        &self,
        _request: &wefton_execution_ports::http::HttpTransferRequest,
    ) -> Result<
        wefton_execution_ports::http::HttpTransferResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
}
impl wefton_execution_ports::clock::ClockPort for InputFake {
    fn now(&self) -> std::time::SystemTime {
        std::time::UNIX_EPOCH
    }
    fn sleep(&self, _ms: u64) {}
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::ClockReconcileResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
}
impl wefton_execution_ports::os_events::OsEventSource for InputFake {
    fn observe_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::OperationClock,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn run(
        &self,
        _scope: &wefton_contracts::platform_records::PlatformScope,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
        _on_event: &mut dyn FnMut(wefton_contracts::platform_recovery_records::LifecycleEvent),
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
}
