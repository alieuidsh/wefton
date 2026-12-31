use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::platform_policy_records::{
    EffectivePolicy, InstallationLease, LeasePurpose, LeaseRequest, LeaseResult, NetworkMode,
    NetworkPolicy,
};
use wefton_contracts::platform_records::{
    BackendProbeRequest, BackendProbeResult, BackendProbeStatus, BackendSpawnRequest,
    ClockEvidence, PlatformDeadline, PlatformScope,
};
use wefton_contracts::platform_tree_records::{
    TreeLivenessRequest, TreeLivenessResult, TreeLivenessStatus,
};
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_execution_ports::isolation_backend::IsolationBackend;
use wefton_execution_ports::process::ProcessPort;
use wefton_feature_ports::updates::UpdateService;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_isolation::launch::HostLease;
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryIdentity, EntryKind, FilesystemBoundary, FilesystemPort, OwnedEntry,
    PinnedEntry,
};
use wefton_state_ports::store::{StatePorts, StorePort};

pub fn scope() -> PlatformScope {
    PlatformScope {
        os: "linux".to_string(),
        user_identity: "u".to_string(),
        data_dir_identity: "d".to_string(),
        project_id: Some("p".to_string()),
    }
}

pub fn launch_context() -> UsageLaunchContext {
    UsageLaunchContext {
        effective_os_identity: "os".to_string(),
        launch_context_ref: "ctx".to_string(),
        credential_reference: None,
        access_requirements: Vec::new(),
    }
}

pub fn deadline() -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "op".to_string(),
        phase: "test".to_string(),
        remaining_ms: 2_000,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Verified,
    }
}

pub fn policy_with_revision(rev: u64, auth_rev: u64) -> EffectivePolicy {
    EffectivePolicy {
        interface_revision: "i08".to_string(),
        schema_version: 1,
        request_id: "req".to_string(),
        scope: scope(),
        reason_code: "launch".to_string(),
        actor_ref: "actor".to_string(),
        authorization_revision: auth_rev,
        policy_revision: rev,
        role: "worker".to_string(),
        work_access: "read".to_string(),
        approved_root_identities: Vec::new(),
        reference_roots: Vec::new(),
        review_roots: Vec::new(),
        data_mounts: Vec::new(),
        git_metadata_roots: Vec::new(),
        git_metadata_authority: None,
        state_identity: "st".to_string(),
        version_evidence: None,
        sign_in_store_access_ref: "ref".to_string(),
        install_identity: "inst".to_string(),
        env_name_allowlist: Vec::new(),
        secret_ref_names: Vec::new(),
        network: NetworkPolicy {
            mode: NetworkMode::Full,
            domain_policy_ref: None,
            native_cidr_policy_ref: None,
        },
        effective_limits: BTreeMap::new(),
        stop_intent_revision: 0,
    }
}

pub fn install_lease() -> InstallationLease {
    InstallationLease {
        interface_revision: "i07".to_string(),
        schema_version: 1,
        request_id: "rid".to_string(),
        scope: scope(),
        reason_code: "lease".to_string(),
        lease_id: "lease-1".to_string(),
        runtime_id: "rt".to_string(),
        install_id: "inst".to_string(),
        version_identity_ref: "v".to_string(),
        purpose: LeasePurpose::RunUse,
        owner_identity: "owner".to_string(),
        owner_epoch: 1,
        fencing_revision: 7,
        expires_at_utc: UNIX_EPOCH,
        operation_id: "op".to_string(),
    }
}

pub struct FixedClock;

impl wefton_execution_ports::clock::ClockPort for FixedClock {
    fn now(&self) -> std::time::SystemTime {
        std::time::UNIX_EPOCH + std::time::Duration::from_millis(1_735_787_045_006)
    }

    fn sleep(&self, _ms: u64) {
        unreachable!("sleep: not used by this unit")
    }

    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::ClockReconcileResult,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!("reconcile_clock: not used by this unit")
    }
}

pub struct FakeOwned {
    pub path: PathBuf,
    pub store: Arc<Mutex<HashMap<PathBuf, Vec<u8>>>>,
    pub kind: EntryKind,
    pub removed: Arc<Mutex<Vec<PathBuf>>>,
}

impl wefton_state_ports::filesystem::RenameDestination for FakeOwned {}

impl OwnedEntry for FakeOwned {
    fn identity(&self) -> EntryIdentity {
        entry_identity(self.kind.clone())
    }

    fn write(&mut self, bytes: &[u8], _permissions: u32) -> Result<(), WeftonError> {
        self.store
            .lock()
            .unwrap()
            .insert(self.path.clone(), bytes.to_vec());
        Ok(())
    }

    fn rename(
        &mut self,
        _destination: &mut dyn wefton_state_ports::filesystem::RenameDestination,
    ) -> Result<(), WeftonError> {
        Ok(())
    }

    fn remove(self: Box<Self>) -> Result<(), WeftonError> {
        self.store.lock().unwrap().remove(&self.path);
        self.removed.lock().unwrap().push(self.path.clone());
        Ok(())
    }
}

pub fn entry_identity(kind: EntryKind) -> EntryIdentity {
    EntryIdentity {
        device: 1,
        inode: 1,
        birth_time: UNIX_EPOCH,
        kind,
    }
}

pub struct FakeBoundary {
    pub root: PathBuf,
    pub store: Arc<Mutex<HashMap<PathBuf, Vec<u8>>>>,
    pub removed: Arc<Mutex<Vec<PathBuf>>>,
}

impl FilesystemBoundary for FakeBoundary {
    fn new_child_destination(
        &self,
        _relative: &std::path::Path,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::RenameDestination>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "new_child_destination is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn identity(&self) -> EntryIdentity {
        entry_identity(EntryKind::Directory)
    }

    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        Ok(())
    }

    fn lease(
        &self,
        _relative: &Path,
        _options: &wefton_state_ports::filesystem::LeaseOptions,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Ok(Box::new(FakePinned {
            id: Some(entry_identity(EntryKind::Directory)),
        }))
    }

    fn stat(&self, relative: &Path) -> Result<Option<EntryIdentity>, WeftonError> {
        let p = self.root.join(relative);
        Ok(if self.store.lock().unwrap().contains_key(&p) {
            Some(entry_identity(EntryKind::Directory))
        } else {
            None
        })
    }

    fn list(&self, _relative: &Path) -> Result<Vec<PathBuf>, WeftonError> {
        Ok(Vec::new())
    }

    fn read(&self, relative: &Path) -> Result<Vec<u8>, WeftonError> {
        let p = self.root.join(relative);
        self.store
            .lock()
            .unwrap()
            .get(&p)
            .cloned()
            .ok_or(WeftonError {
                code: ErrorCode::NotFound,
                message: "missing".to_string(),
                details: BTreeMap::new(),
            })
    }

    fn create_file(
        &self,
        relative: &Path,
        bytes: &[u8],
        _permissions: u32,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let p = self.root.join(relative);
        self.store.lock().unwrap().insert(p.clone(), bytes.to_vec());
        Ok(Box::new(FakeOwned {
            path: p,
            store: Arc::clone(&self.store),
            kind: EntryKind::File,
            removed: Arc::clone(&self.removed),
        }))
    }

    fn create_private_directory(
        &self,
        relative: &Path,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        self.create_directory(relative)
    }
    fn create_directory(&self, relative: &Path) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let p = self.root.join(relative);
        self.store.lock().unwrap().insert(p.clone(), Vec::new());
        Ok(Box::new(FakeOwned {
            path: p,
            store: Arc::clone(&self.store),
            kind: EntryKind::Directory,
            removed: Arc::clone(&self.removed),
        }))
    }

    fn acquire_owned(
        &self,
        _relative: &Path,
        _expected: &EntryIdentity,
        _ownership_ref: &str,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "n/a".to_string(),
            details: BTreeMap::new(),
        })
    }

    fn read_link(&self, _relative: &Path) -> Result<Option<PathBuf>, WeftonError> {
        unreachable!("read_link: not used by this unit")
    }

    fn create_symlink(
        &self,
        _relative: &Path,
        _target: &Path,
        _directory: bool,
    ) -> Result<(), WeftonError> {
        unreachable!("create_symlink: not used by this unit")
    }

    fn remove_link(&self, _relative: &Path) -> Result<(), WeftonError> {
        unreachable!("remove_link: not used by this unit")
    }

    fn remove_tree(&self, _relative: &Path) -> Result<(), WeftonError> {
        unreachable!("remove_tree: not used by this unit")
    }

    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

pub struct FakePinned {
    pub id: Option<EntryIdentity>,
}

impl PinnedEntry for FakePinned {
    fn identity(&self) -> Option<EntryIdentity> {
        self.id.clone()
    }

    fn check(&self) -> Result<(), WeftonError> {
        Ok(())
    }

    fn check_parents(&self) -> Result<(), WeftonError> {
        Ok(())
    }

    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

pub struct FakeFilesystem {
    pub root: PathBuf,
    pub store: Arc<Mutex<HashMap<PathBuf, Vec<u8>>>>,
    pub removed: Arc<Mutex<Vec<PathBuf>>>,
    pub port_calls: Arc<Mutex<usize>>,
    pub refuse_checked_path: bool,
    pub missing_identity: bool,
}

impl FakeFilesystem {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            store: Arc::new(Mutex::new(HashMap::new())),
            removed: Arc::new(Mutex::new(Vec::new())),
            port_calls: Arc::new(Mutex::new(0)),
            refuse_checked_path: false,
            missing_identity: false,
        }
    }

    pub fn refusing(root: PathBuf) -> Self {
        Self {
            refuse_checked_path: true,
            ..Self::new(root)
        }
    }

    pub fn has(&self, rel: &Path) -> bool {
        self.store
            .lock()
            .unwrap()
            .contains_key(&self.root.join(rel))
    }

    pub fn seed(&self, rel: &Path, bytes: &[u8]) {
        self.store
            .lock()
            .unwrap()
            .insert(self.root.join(rel), bytes.to_vec());
    }
}

impl FilesystemPort for FakeFilesystem {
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
        _path: &Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        Ok(wefton_state_ports::filesystem::EntryStat {
            link_count: 1,
            modified: UNIX_EPOCH,
        })
    }

    fn real_path(&self, path: &Path) -> Result<PathBuf, WeftonError> {
        Ok(path.to_path_buf())
    }

    fn readable_dir(&self, _path: &Path) -> Result<bool, WeftonError> {
        Ok(false)
    }

    fn checked_path(
        &self,
        path: &Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        *self.port_calls.lock().unwrap() += 1;
        if self.refuse_checked_path || path != self.root.as_path() {
            return Err(WeftonError {
                code: ErrorCode::NotFound,
                message: "missing".to_string(),
                details: BTreeMap::new(),
            });
        }
        Ok(Box::new(FakePinned {
            id: if self.missing_identity {
                None
            } else {
                Some(entry_identity(EntryKind::Directory))
            },
        }))
    }

    fn acquire(
        &self,
        _request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        *self.port_calls.lock().unwrap() += 1;
        Ok(Box::new(FakeBoundary {
            root: self.root.clone(),
            store: Arc::clone(&self.store),
            removed: Arc::clone(&self.removed),
        }))
    }
}

pub fn port_err() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "n/a".to_string(),
        details: BTreeMap::new(),
    }
}

pub use wefton_testkit::FakeStore;

pub use wefton_testkit::FakeAudit;

pub struct FakeCredentials {
    pub acquire_calls: Arc<Mutex<usize>>,
    pub save_calls: Arc<Mutex<usize>>,
    pub with_secret_calls: Arc<Mutex<usize>>,
}

impl CredentialPort for FakeCredentials {
    fn save(
        &self,
        _context: &UsageLaunchContext,
        _value: &[u8],
    ) -> Result<wefton_state_ports::store::DurableCommit<CredentialReference>, WeftonError> {
        *self.save_calls.lock().unwrap() += 1;
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "n/a".to_string(),
            details: BTreeMap::new(),
        })
    }

    fn acquire(
        &self,
        _reference: &CredentialReference,
        _context: &UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        *self.acquire_calls.lock().unwrap() += 1;
        Ok(Box::new(FakeCredentialLease {
            context: launch_context(),
            with_secret_calls: Arc::clone(&self.with_secret_calls),
        }))
    }
}

pub struct FakeCredentialLease {
    pub context: UsageLaunchContext,
    pub with_secret_calls: Arc<Mutex<usize>>,
}

impl CredentialLease for FakeCredentialLease {
    fn launch_context(&self) -> &UsageLaunchContext {
        &self.context
    }

    fn with_secret(
        &self,
        _use_secret: &mut dyn FnMut(&[u8]) -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        *self.with_secret_calls.lock().unwrap() += 1;
        Ok(())
    }

    fn persist_refresh_token(
        &mut self,
        _refreshed_token: &[u8],
    ) -> Result<wefton_state_ports::store::DurableCommit<CredentialReference>, WeftonError> {
        Err(port_err())
    }

    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

#[derive(Default)]
pub struct CredentialCallLog {
    pub acquired: Vec<String>,
    pub save_calls: usize,
    pub with_secret_calls: usize,
    pub persist_calls: usize,
}

pub struct TrackingCredentials {
    pub calls: Arc<Mutex<CredentialCallLog>>,
}

impl CredentialPort for TrackingCredentials {
    fn save(
        &self,
        _context: &UsageLaunchContext,
        _value: &[u8],
    ) -> Result<wefton_state_ports::store::DurableCommit<CredentialReference>, WeftonError> {
        self.calls.lock().unwrap().save_calls += 1;
        Err(port_err())
    }

    fn acquire(
        &self,
        reference: &CredentialReference,
        context: &UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        self.calls.lock().unwrap().acquired.push(
            wefton_state_ports::credentials::credential_reference_text(reference).to_string(),
        );
        Ok(Box::new(TrackingCredentialLease {
            context: context.clone(),
            calls: Arc::clone(&self.calls),
        }))
    }
}

pub struct TrackingCredentialLease {
    pub context: UsageLaunchContext,
    pub calls: Arc<Mutex<CredentialCallLog>>,
}

impl CredentialLease for TrackingCredentialLease {
    fn launch_context(&self) -> &UsageLaunchContext {
        &self.context
    }

    fn with_secret(
        &self,
        _use_secret: &mut dyn FnMut(&[u8]) -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        self.calls.lock().unwrap().with_secret_calls += 1;
        Ok(())
    }

    fn persist_refresh_token(
        &mut self,
        _refreshed_token: &[u8],
    ) -> Result<wefton_state_ports::store::DurableCommit<CredentialReference>, WeftonError> {
        self.calls.lock().unwrap().persist_calls += 1;
        Err(port_err())
    }

    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

pub struct FakeState {
    pub fs: Arc<FakeFilesystem>,
    pub credentials: Arc<FakeCredentials>,
    pub store: FakeStore,
    pub audit: FakeAudit,
}

impl StatePorts for FakeState {
    fn store(&self) -> &dyn StorePort {
        &self.store
    }

    fn audit(&self) -> &dyn AuditPort {
        &self.audit
    }

    fn filesystem(&self) -> &dyn FilesystemPort {
        self.fs.as_ref()
    }

    fn credentials(&self) -> &dyn CredentialPort {
        self.credentials.as_ref()
    }

    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        Err(port_err())
    }
}

pub struct FakeProcess {
    pub alive: Arc<Mutex<HashMap<u32, bool>>>,
}

impl ProcessPort for FakeProcess {
    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        Err(port_err())
    }

    fn spawn_detached(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        Err(port_err())
    }

    fn spawn(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "n/a".to_string(),
            details: BTreeMap::new(),
        })
    }

    fn check_fresh_identity(
        &self,
        request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        let alive = self
            .alive
            .lock()
            .unwrap()
            .get(&request.tree.root_pid)
            .copied()
            .unwrap_or(false);
        Ok(TreeLivenessResult {
            interface_revision: String::new(),
            schema_version: 0,
            request_id: String::new(),
            scope: scope(),
            reason_code: String::new(),
            status: if alive {
                TreeLivenessStatus::AliveMatch
            } else {
                TreeLivenessStatus::Dead
            },
            evidence: Vec::new(),
            cause: None,
        })
    }

    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "n/a".to_string(),
            details: BTreeMap::new(),
        })
    }

    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "n/a".to_string(),
            details: BTreeMap::new(),
        })
    }
}

pub struct CallCounter(pub Arc<Mutex<usize>>);

pub struct FakeEngine {
    pub probe_calls: CallCounter,
    pub spawn_calls: CallCounter,
    pub probe_status: Arc<Mutex<BackendProbeStatus>>,
}

impl IsolationBackend for FakeEngine {
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        Err(port_err())
    }

    fn probe(&self, _request: &BackendProbeRequest) -> Result<BackendProbeResult, WeftonError> {
        *self.probe_calls.0.lock().unwrap() += 1;
        Ok(BackendProbeResult {
            interface_revision: String::new(),
            schema_version: 0,
            request_id: String::new(),
            scope: scope(),
            reason_code: String::new(),
            status: self.probe_status.lock().unwrap().clone(),
            backend_id: "test".to_string(),
            observed_integration: None,
            os_version: None,
            interactive_session:
                wefton_contracts::platform_records::InteractiveSessionStatus::Present,
            capabilities: Vec::new(),
            observed_at: UNIX_EPOCH,
            fix_keys: Vec::new(),
        })
    }

    fn spawn(
        &self,
        _request: &BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        *self.spawn_calls.0.lock().unwrap() += 1;
        wefton_contracts::platform_records::BackendLaunchResult::Refused(Box::new(
            wefton_contracts::platform_records::PlatformError {
                interface_revision: String::new(),
                schema_version: 0,
                request_id: String::new(),
                scope: scope(),
                class: wefton_contracts::platform_records::PlatformErrorClass::Unsupported,
                reason_code: String::new(),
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
    ) -> Result<wefton_execution_ports::isolation_backend::NetworkApplyResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "n/a".to_string(),
            details: BTreeMap::new(),
        })
    }

    fn exec_bounded(
        &self,
        _request: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::BoundedExecResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "n/a".to_string(),
            details: BTreeMap::new(),
        })
    }
}

pub struct FakeUpdates {
    pub calls: CallCounter,
    pub answer: Arc<Mutex<Result<LeaseResult, WeftonError>>>,
    pub last_request: Arc<Mutex<Option<LeaseRequest>>>,
}

impl UpdateService for FakeUpdates {
    fn lease_for_launch(
        &self,
        _request: &wefton_contracts::platform_policy_records::LeaseRequest,
        _commit: &mut dyn wefton_feature_ports::updates::NativeLaunchCommit,
    ) -> Result<
        wefton_contracts::platform_policy_records::LeaseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "launch audit fence is unavailable".to_string(),
            details: std::collections::BTreeMap::from([
                (
                    "reason".to_string(),
                    wefton_foundation::core_error::JsonValue::String(
                        "audit_fence_unavailable".to_string(),
                    ),
                ),
                (
                    "committed".to_string(),
                    wefton_foundation::core_error::JsonValue::Bool(false),
                ),
                (
                    "keys".to_string(),
                    wefton_foundation::core_error::JsonValue::Array(vec![]),
                ),
            ]),
        })
    }

    fn select_version(
        &self,
        _runtime_id: &str,
    ) -> Result<wefton_contracts::platform_policy_records::VersionSelectionResult, WeftonError>
    {
        Err(port_err())
    }

    fn stage(
        &self,
        _version: &wefton_contracts::platform_policy_records::LaunchVersionIdentity,
    ) -> Result<wefton_feature_ports::updates::StagedVersion, WeftonError> {
        Err(port_err())
    }

    fn lease(&self, request: &LeaseRequest) -> Result<LeaseResult, WeftonError> {
        *self.calls.0.lock().unwrap() += 1;
        *self.last_request.lock().unwrap() = Some(request.clone());
        let base = self.answer.lock().unwrap();
        match &*base {
            Ok(r) => Ok(r.clone()),
            Err(e) => Err(e.clone()),
        }
    }
}

pub struct FakeSignin {
    pub calls: CallCounter,
}

impl wefton_feature_ports::signin::SigninService for FakeSignin {
    fn plan_login(
        &self,
        _runtime_id: &str,
    ) -> Result<wefton_feature_ports::signin::LoginPlan, WeftonError> {
        Err(port_err())
    }

    fn login_status(
        &self,
        _runtime_id: &str,
    ) -> Result<wefton_feature_ports::signin::LoginStatus, WeftonError> {
        Err(port_err())
    }

    fn credential_reference(
        &self,
        _runtime_id: &str,
    ) -> Result<wefton_feature_ports::signin::CredentialReference, WeftonError> {
        Err(port_err())
    }

    fn earlier_login_store(
        &self,
        _runtime_id: &str,
    ) -> Result<Option<wefton_feature_ports::signin::LoginStoreRecord>, WeftonError> {
        Err(port_err())
    }
}

pub struct FakePolicy {
    pub calls: CallCounter,
}

impl wefton_feature_ports::policy::PolicyService for FakePolicy {
    fn approval(
        &self,
        _action: &str,
    ) -> Result<wefton_feature_ports::policy::ApprovalDecision, WeftonError> {
        Err(port_err())
    }

    fn guard(
        &self,
        _action: &str,
    ) -> Result<wefton_feature_ports::policy::GuardDecision, WeftonError> {
        Err(port_err())
    }

    fn presets(&self) -> Result<Vec<wefton_feature_ports::policy::PolicyPreset>, WeftonError> {
        Err(port_err())
    }

    fn call_policy(
        &self,
        _preset_id: &str,
    ) -> Result<wefton_feature_ports::policy::PolicyPreset, WeftonError> {
        Err(port_err())
    }

    fn request_approval(
        &self,
        _project_id: &str,
        _actor: &str,
        _action: &str,
        _scope: Option<&str>,
        _rationale: &str,
        _expires_in_ms: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
        Err(port_err())
    }

    fn list_approvals(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_foundation::core_error::JsonValue>, WeftonError> {
        Err(port_err())
    }

    fn decide_approval(
        &self,
        _approval_id: &str,
        _principal: &str,
        _decision: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
        Err(port_err())
    }

    fn effective_project_limits(
        &self,
        _project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
        Err(port_err())
    }
}

pub struct FakeProjects {
    pub calls: CallCounter,
}

impl wefton_feature_ports::projects::ProjectService for FakeProjects {
    fn projects(&self) -> Result<Vec<wefton_feature_ports::projects::ProjectRecord>, WeftonError> {
        Err(port_err())
    }

    fn worktrees(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::projects::WorktreeRecord>, WeftonError> {
        Err(port_err())
    }

    fn select_environment(
        &self,
        _project_id: &str,
    ) -> Result<wefton_feature_ports::projects::EnvironmentSelection, WeftonError> {
        Err(port_err())
    }

    fn set_sandbox(
        &self,
        _request: &wefton_feature_ports::projects::SandboxSetRequest,
        _mutate: Option<&mut wefton_feature_ports::projects::SandboxMutation>,
    ) -> Result<wefton_feature_ports::projects::ProjectSandbox, WeftonError> {
        Err(port_err())
    }

    fn active_worktree_count(&self, _project_id: &str) -> Result<usize, WeftonError> {
        Err(port_err())
    }

    fn open_project(
        &self,
        _name: &str,
        _repo: Option<&str>,
        _policy: Option<wefton_foundation::core_error::JsonValue>,
        _actor: &str,
    ) -> Result<wefton_feature_ports::projects::ProjectRecord, WeftonError> {
        Err(port_err())
    }

    fn get_project(
        &self,
        _project_id: &str,
    ) -> Result<wefton_feature_ports::projects::ProjectRecord, WeftonError> {
        Err(port_err())
    }

    fn effective_project_limits(
        &self,
        _project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
        Err(port_err())
    }
}

pub struct FakeLifecycle {
    pub calls: CallCounter,
}

impl wefton_feature_ports::lifecycle::LifecycleService for FakeLifecycle {
    fn register_tree(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::platform_tree_records::TreeRegistrationResult, WeftonError> {
        Err(port_err())
    }

    fn acquire_claim(
        &self,
        _request: &wefton_feature_ports::lifecycle::LifecycleClaimAcquireRequest,
    ) -> Result<wefton_contracts::platform_tree_records::LifecycleClaimResult, WeftonError> {
        Err(port_err())
    }

    fn release_claim(
        &self,
        _request: &wefton_feature_ports::lifecycle::LifecycleClaimReleaseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::LifecycleClaimResult, WeftonError> {
        Err(port_err())
    }

    fn liveness(&self, _request: &TreeLivenessRequest) -> Result<TreeLivenessResult, WeftonError> {
        Err(port_err())
    }

    fn close(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        Err(port_err())
    }
}

pub fn iso(now: SystemTime) -> String {
    let ms = now
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_millis();
    let secs = ms / 1000;
    let rem = ms % 1000;
    format!(
        "1970-01-01T00:{:02}:{:02}.{rem:03}Z",
        (secs / 60) % 60,
        secs % 60
    )
}

pub fn host_json(host_hash: &str, pid: u32, heartbeat: &str) -> String {
    format!(
        "{{\"hostHash\":\"{host_hash}\",\"pid\":{pid},\"startedAt\":\"{heartbeat}\",\"heartbeatAt\":\"{heartbeat}\"}}"
    )
}

pub fn fresh_engine() -> FakeEngine {
    FakeEngine {
        probe_calls: CallCounter(Arc::new(Mutex::new(0))),
        spawn_calls: CallCounter(Arc::new(Mutex::new(0))),
        probe_status: Arc::new(Mutex::new(BackendProbeStatus::Supported)),
    }
}

pub fn fresh_creds() -> Arc<FakeCredentials> {
    Arc::new(FakeCredentials {
        acquire_calls: Arc::new(Mutex::new(0)),
        save_calls: Arc::new(Mutex::new(0)),
        with_secret_calls: Arc::new(Mutex::new(0)),
    })
}

pub fn state_over(fs: Arc<FakeFilesystem>) -> FakeState {
    FakeState {
        fs,
        credentials: fresh_creds(),
        store: FakeStore::new(),
        audit: FakeAudit::new(),
    }
}

pub fn start_lease_at_data_dir(data_dir: PathBuf) -> (Box<dyn HostLease>, Arc<FakeFilesystem>) {
    let fs = Arc::new(FakeFilesystem::new(data_dir.clone()));
    let state = state_over(Arc::clone(&fs));
    let lease = wefton_isolation::launch::start_host_lease(
        &state,
        &data_dir,
        "host-lease",
        4242,
        &FixedClock,
    )
    .unwrap();
    (lease, fs)
}

pub fn sample_spawn_request(policy: EffectivePolicy) -> BackendSpawnRequest {
    BackendSpawnRequest {
        interface_revision: "i18".to_string(),
        schema_version: 1,
        request_id: "spawn".to_string(),
        scope: scope(),
        reason_code: "launch".to_string(),
        work: wefton_contracts::platform_tree_records::WorkIdentity {
            interface_revision: "i03".to_string(),
            schema_version: 1,
            request_id: "w".to_string(),
            scope: scope(),
            reason_code: "work".to_string(),
            project_id: "p".to_string(),
            agent_id: "a".to_string(),
            run_id: "r".to_string(),
            session_id: "s".to_string(),
            turn_id: None,
            attempt_id: "at".to_string(),
            request_message_ids: Vec::new(),
            task_ids: Vec::new(),
            runtime_id: "rt".to_string(),
            mode: "run".to_string(),
            context_identity_ref: "c".to_string(),
            owner_epoch: 1,
            checkpoint_ref: None,
            stop_intent_revision: 0,
            predecessor_attempt_id: None,
        },
        parent_tree: None,
        version: wefton_contracts::platform_policy_records::LaunchVersionIdentity {
            interface_revision: "i06".to_string(),
            schema_version: 1,
            request_id: "v".to_string(),
            scope: scope(),
            reason_code: "version".to_string(),
            runtime_id: "rt".to_string(),
            mode: "run".to_string(),
            install_id: "i".to_string(),
            selected_version: "1".to_string(),
            artifact_identity: "art".to_string(),
            canonical_executable_identity: "exe".to_string(),
            asset_identities: Vec::new(),
            verification_record_ref: "vr".to_string(),
            capability_record_ref: "cr".to_string(),
            active_generation: 1,
            known_good_ref: None,
            provenance_ref: "pr".to_string(),
            integrity_evidence:
                wefton_contracts::platform_policy_records::IntegrityEvidence::NotPublished,
        },
        lease: install_lease(),
        policy,
        profile_ref: "p".to_string(),
        runtime_id: "rt".to_string(),
        mode: "run".to_string(),
        argv_template_ref: "argv".to_string(),
        transient_input_ref: "in".to_string(),
        deadline: deadline(),
        cancel_ref: String::new(),
        account_login_ref: None,
        model: None,
        effort: None,
        session_id: None,
        compact: false,
    }
}
