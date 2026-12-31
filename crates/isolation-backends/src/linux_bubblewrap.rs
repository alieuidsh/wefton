use crate::backend_registry::IsolationBackendKind;
use crate::linux_probe;
use wefton_contracts::platform_records::{
    BackendLaunchResult, BackendProbeResult, BackendProbeStatus, EnforcementCapabilityEvidence,
    EnforcementCapabilityLevel, InteractiveSessionStatus, OwnedIdentity, PendingPlatformOperation,
    PlatformDeadline, PlatformError, PlatformErrorClass, PlatformScope,
};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, WorkIdentity,
};
use wefton_execution_ports::isolation_backend::{BoundedExecResult, NetworkApplyResult};
use wefton_execution_ports::runtime_secret_env::SecretEnvSpec;

const INTERFACE_REVISION: &str = "S15-IF-2";
const SCHEMA_VERSION: u32 = 1;
const BACKEND_ID: &str = "linux-bubblewrap";
const FIX_REQUIRES_LINUX: &str = "linux_bubblewrap.requires_linux";
const FIX_RETAINED_UNPROVEN: &str = "linux_bubblewrap.retained_control_unproven";

pub use crate::linux_exec::{HostMask, HostMaskPlanner, RunUseLeaseRelease};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckLimits {
    pub wall_ms: u64,
    pub memory_bytes: u64,
    pub pids: u64,
    pub cpu_seconds: u64,
    pub write_bytes: u64,
}

impl Default for CheckLimits {
    fn default() -> Self {
        Self {
            wall_ms: 300_000,
            memory_bytes: 2 * 1024 * 1024 * 1024,
            pids: 256,
            write_bytes: 2 * 1024 * 1024 * 1024,
            cpu_seconds: 300,
        }
    }
}

pub trait CheckImagePort: Send + Sync {
    #[cfg(target_os = "linux")]
    fn red_list_data_dir(&self) -> Option<&std::path::Path> {
        None
    }

    fn resolve(
        &self,
    ) -> Result<(String, std::path::PathBuf), wefton_foundation::core_error::WeftonError>;
}

#[derive(Clone)]
pub struct CheckOwnership {
    pub work: WorkIdentity,
    pub tree: ProcessTreeIdentity,
    pub pending: wefton_contracts::platform_tree_records::TreeCloseResult,
}

pub trait CheckOwnershipPort: Send + Sync {
    fn gates_on_stdin(&self) -> bool {
        false
    }

    fn acquire(
        &self,
        request: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
    ) -> Result<CheckOwnership, wefton_foundation::core_error::WeftonError>;

    fn refuse_reservation(
        &self,
        _reservation: CheckOwnership,
        error: wefton_foundation::core_error::WeftonError,
    ) -> wefton_foundation::core_error::WeftonError {
        error
    }

    fn launch_owned(
        &self,
        _request: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
        _launch: PreparedCheckLaunch,
        _reservation: CheckOwnership,
    ) -> OwnedCheckLaunch {
        OwnedCheckLaunch::Refused(check_unavailable())
    }
}

pub struct PreparedCheckLaunch {
    pub command: std::process::Command,
    pub wall_timeout: std::time::Duration,
    #[cfg(target_os = "linux")]
    pub cargo_target: Option<wefton_host_state::cargo_targets::TargetMountExpectation>,
    /// The syscall filter named by `--seccomp <fd>` in `command`, kept open
    /// until the spawn (and any retry) so the fd stays valid.
    #[cfg(target_os = "linux")]
    pub seccomp: Option<wefton_process::sealed_filter::SealedFilter>,
    /// The sandbox status watch named by `--json-status-fd <fd>` in
    /// `command`: its `exit-code` document proves the command ran. Kept
    /// open until the spawn (and any retry) so the fd stays valid.
    #[cfg(target_os = "linux")]
    pub status: Option<crate::bwrap_launch::SandboxStatusWatch>,
}

#[cfg(target_os = "linux")]
impl PreparedCheckLaunch {
    /// The fresh unit requested by the host's systemd-run wrapper.
    pub fn scope_unit(&self) -> Option<&str> {
        if self.command.get_program() != "/usr/bin/systemd-run" {
            return None;
        }
        self.command
            .get_args()
            .take_while(|arg| *arg != "--")
            .find_map(|arg| arg.to_str()?.strip_prefix("--unit="))
    }
}

pub enum OwnedCheckEvent {
    Data { stderr: bool, bytes: Vec<u8> },
    Eof(bool),
    Exit(wefton_execution_ports::process::ChildExit),
    Idle,
}

pub trait OwnedCheckHandle: Send {
    fn root_pid(&self) -> u32;
    fn poll_output(
        &mut self,
        slice: std::time::Duration,
    ) -> Result<OwnedCheckEvent, wefton_foundation::core_error::WeftonError>;
    fn poll_close(
        &mut self,
        mode: wefton_contracts::platform_tree_records::TreeCloseMode,
        request: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
        slice: std::time::Duration,
    ) -> Option<wefton_contracts::platform_tree_records::TreeCloseResult>;
    fn pending_close(&mut self) -> wefton_contracts::platform_tree_records::TreeCloseResult;
}

pub struct UncertainOwnedCheck {
    pub tree: Option<ProcessTreeIdentity>,
    pub closure: Option<wefton_contracts::platform_tree_records::TreeCloseResult>,
    pub error: wefton_foundation::core_error::WeftonError,
}

pub enum OwnedCheckLaunch {
    Started {
        ownership: Box<CheckOwnership>,
        handle: Box<dyn OwnedCheckHandle>,
    },
    Uncertain(Box<UncertainOwnedCheck>),
    Refused(wefton_foundation::core_error::WeftonError),
}

#[derive(Clone)]
pub struct BubblewrapBackend {
    pub(crate) process_owner:
        Option<std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>>,
    cleanup: Option<crate::check_cleanup_linux::SharedCheckCleanup>,
    preflight_executable: Option<std::path::PathBuf>,
    /// Where a usage probe may take the runtime's own sign-in from.
    usage_home: Option<std::path::PathBuf>,
    /// The person's XDG config and data folders for the probe's login lookup.
    #[cfg(target_os = "linux")]
    usage_vars: crate::bwrap_launch::login::PersonVars,
    /// The data folder whose lock file guards a usage source start.
    usage_data_dir: Option<std::path::PathBuf>,
    pub(crate) launch_owned:
        Option<std::sync::Arc<std::sync::Mutex<Vec<crate::linux_exec::OwnedLaunch>>>>,
    pub(crate) lease_links: Option<std::sync::Arc<crate::linux_exec::TreeLeaseLinks>>,
    lease_evidence: Option<wefton_contracts::platform_policy_records::LeaseResult>,
    pub(crate) launch_inputs:
        Option<std::sync::Arc<wefton_execution_ports::linux_launch_inputs::LinuxLaunchInputs>>,
    work_ref: Option<std::sync::Arc<str>>,
    secret_env: Option<SecretEnvBinding>,
    host_masks: Option<std::sync::Arc<crate::linux_exec::HostMaskPlanner>>,
    verify_outer: bool,
    role_tool_pruning: bool,
    #[cfg(target_os = "linux")]
    scope_limits: Option<crate::bwrap_launch::ScopeLimits>,
    resource_mount:
        Option<std::sync::Arc<wefton_execution_ports::linux_launch_inputs::LinuxResourceMount>>,
    worker_cli: Option<std::sync::Arc<crate::worker_cli_mount::WorkerCliMount>>,
    #[cfg(target_os = "linux")]
    code_index_mount: Option<std::sync::Arc<crate::code_index_mount::CodeIndexMount>>,
    #[cfg(target_os = "linux")]
    review_scratch: Option<std::sync::Arc<std::sync::Mutex<Option<std::fs::File>>>>,
    image: Option<std::sync::Arc<dyn CheckImagePort>>,
    ownership: Option<std::sync::Arc<dyn CheckOwnershipPort>>,
    limits: CheckLimits,
}

#[allow(non_upper_case_globals)]
pub const BubblewrapBackend: BubblewrapBackend = BubblewrapBackend {
    process_owner: None,
    cleanup: None,
    preflight_executable: None,
    usage_home: None,
    #[cfg(target_os = "linux")]
    usage_vars: crate::bwrap_launch::login::PersonVars::none(),
    usage_data_dir: None,
    launch_owned: None,
    lease_links: None,
    lease_evidence: None,
    launch_inputs: None,
    work_ref: None,
    secret_env: None,
    host_masks: None,
    verify_outer: false,
    role_tool_pruning: false,
    #[cfg(target_os = "linux")]
    scope_limits: None,
    resource_mount: None,
    worker_cli: None,
    #[cfg(target_os = "linux")]
    code_index_mount: None,
    #[cfg(target_os = "linux")]
    review_scratch: None,
    image: None,
    ownership: None,
    limits: CheckLimits {
        wall_ms: 300_000,
        memory_bytes: 2 * 1024 * 1024 * 1024,
        pids: 256,
        cpu_seconds: 300,
        write_bytes: 2 * 1024 * 1024 * 1024,
    },
};

impl BubblewrapBackend {
    #[allow(dead_code)]
    pub(crate) fn reserve_owned_check(
        &self,
        pending_operation_id: &str,
        owned_tree: &ProcessTreeIdentity,
    ) -> bool {
        self.cleanup
            .as_ref()
            .is_some_and(|owner| owner.reserve(pending_operation_id, owned_tree))
    }

    #[allow(dead_code)]
    pub(crate) fn reconcile_owned_check(
        &self,
        pending_operation_id: &str,
        owned_tree: &ProcessTreeIdentity,
        deadline: &PlatformDeadline,
    ) -> Option<wefton_contracts::platform_tree_records::TreeCloseResult> {
        self.cleanup.as_ref()?.reconcile_owned_check(
            self.process_owner.as_deref()?,
            pending_operation_id,
            owned_tree,
            deadline,
        )
    }

    pub fn new(process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>) -> Self {
        Self {
            process_owner: Some(process),
            cleanup: Some(Default::default()),
            preflight_executable: None,
            usage_home: None,
            #[cfg(target_os = "linux")]
            usage_vars: crate::bwrap_launch::login::PersonVars::none(),
            usage_data_dir: None,
            launch_owned: None,
            lease_links: None,
            lease_evidence: None,
            launch_inputs: None,
            work_ref: None,
            secret_env: None,
            host_masks: None,
            verify_outer: false,
            role_tool_pruning: false,
            #[cfg(target_os = "linux")]
            scope_limits: None,
            resource_mount: None,
            worker_cli: None,
            #[cfg(target_os = "linux")]
            code_index_mount: None,
            #[cfg(target_os = "linux")]
            review_scratch: None,
            image: None,
            ownership: None,
            limits: CheckLimits::default(),
        }
    }

    /// Name the home whose sign-ins a usage probe may be given.
    pub fn with_usage_home(mut self, home: Option<std::path::PathBuf>) -> Self {
        self.usage_home = home;
        self
    }

    /// Name the person's folder variables for the probe's login lookup,
    /// so the probe finds the same sign-in a turn would.
    #[cfg(target_os = "linux")]
    pub fn with_usage_vars(mut self, vars: crate::bwrap_launch::login::PersonVars) -> Self {
        self.usage_vars = vars;
        self
    }

    /// Name the data folder whose lock file guards a usage source start.
    pub fn with_usage_data_dir(mut self, data_dir: std::path::PathBuf) -> Self {
        self.usage_data_dir = Some(data_dir);
        self
    }

    pub fn with_preflight_executable(mut self, executable: std::path::PathBuf) -> Self {
        self.preflight_executable = Some(executable);
        self
    }

    pub fn with_work_ref(mut self, work_ref: &str) -> Self {
        self.work_ref = Some(work_ref.into());
        self
    }

    pub fn with_secret_env(mut self, binding: SecretEnvBinding) -> Self {
        self.secret_env = Some(binding);
        self
    }

    pub fn with_host_masks(mut self, planner: std::sync::Arc<HostMaskPlanner>) -> Self {
        self.host_masks = Some(planner);
        self
    }

    pub fn with_verified_outer_boundary(mut self) -> Self {
        self.verify_outer = true;
        self
    }

    #[cfg(target_os = "linux")]
    pub fn with_scope_limits(mut self, limits: crate::bwrap_launch::ScopeLimits) -> Self {
        self.scope_limits = Some(limits);
        self
    }

    pub fn with_role_tool_pruning(mut self, enabled: bool) -> Self {
        self.role_tool_pruning = enabled;
        self
    }

    pub fn with_resource_mount(
        mut self,
        mount: wefton_execution_ports::linux_launch_inputs::LinuxResourceMount,
    ) -> Self {
        self.resource_mount = Some(std::sync::Arc::new(mount));
        self
    }

    #[cfg(target_os = "linux")]
    pub fn with_worker_cli(mut self, mount: crate::worker_cli_mount::WorkerCliMount) -> Self {
        self.worker_cli = Some(std::sync::Arc::new(mount));
        self
    }

    #[cfg(target_os = "linux")]
    pub fn with_code_index_mount(mut self, mount: crate::code_index_mount::CodeIndexMount) -> Self {
        self.code_index_mount = Some(std::sync::Arc::new(mount));
        self
    }

    #[cfg(target_os = "linux")]
    pub fn with_review_scratch(mut self, lock: std::fs::File) -> Self {
        self.review_scratch = Some(std::sync::Arc::new(std::sync::Mutex::new(Some(lock))));
        self
    }

    pub fn with_run_use_lease_release(
        mut self,
        release: std::sync::Arc<RunUseLeaseRelease>,
    ) -> Self {
        let links = self.lease_links.get_or_insert_with(Default::default);
        links.bind(release);
        self
    }

    pub fn new_with_image(
        image: std::sync::Arc<dyn CheckImagePort>,
        limits: CheckLimits,
    ) -> Result<Self, wefton_foundation::core_error::WeftonError> {
        let max = CheckLimits::default();
        if limits.wall_ms == 0
            || limits.memory_bytes == 0
            || limits.pids == 0
            || limits.cpu_seconds == 0
            || limits.write_bytes == 0
            || limits.wall_ms > max.wall_ms
            || limits.memory_bytes > max.memory_bytes
            || limits.pids > max.pids
            || limits.cpu_seconds > max.cpu_seconds
            || limits.write_bytes > max.write_bytes
        {
            return Err(check_unavailable());
        }
        Ok(Self {
            process_owner: None,
            cleanup: None,
            preflight_executable: None,
            usage_home: None,
            #[cfg(target_os = "linux")]
            usage_vars: crate::bwrap_launch::login::PersonVars::none(),
            usage_data_dir: None,
            launch_owned: None,
            lease_links: None,
            lease_evidence: None,
            launch_inputs: None,
            work_ref: None,
            secret_env: None,
            host_masks: None,
            verify_outer: false,
            role_tool_pruning: false,
            #[cfg(target_os = "linux")]
            scope_limits: None,
            resource_mount: None,
            worker_cli: None,
            #[cfg(target_os = "linux")]
            code_index_mount: None,
            #[cfg(target_os = "linux")]
            review_scratch: None,
            image: Some(image),
            ownership: None,
            limits,
        })
    }

    pub fn with_check_launch(
        mut self,
        executable: std::path::PathBuf,
        image: std::sync::Arc<dyn CheckImagePort>,
        limits: CheckLimits,
        ownership: std::sync::Arc<dyn CheckOwnershipPort>,
    ) -> Result<Self, wefton_foundation::core_error::WeftonError> {
        if !executable.is_absolute()
            || !crate::check_launch_linux::is_bubblewrap(&executable)
            || executable
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir))
            || self
                .preflight_executable
                .as_ref()
                .is_some_and(|expected| expected != &executable)
        {
            return Err(check_unavailable());
        }
        let configured = Self::with_ownership(image, limits, ownership)?;
        self.preflight_executable = Some(executable);
        self.image = configured.image;
        self.ownership = configured.ownership;
        self.limits = configured.limits;
        Ok(self)
    }

    pub fn with_ownership(
        image: std::sync::Arc<dyn CheckImagePort>,
        limits: CheckLimits,
        ownership: std::sync::Arc<dyn CheckOwnershipPort>,
    ) -> Result<Self, wefton_foundation::core_error::WeftonError> {
        let mut backend = Self::new_with_image(image, limits)?;
        backend.ownership = Some(ownership);
        Ok(backend)
    }
}

pub fn with_launch_inputs(
    process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    inputs: wefton_execution_ports::linux_launch_inputs::LinuxLaunchInputs,
    lease_evidence: Option<wefton_contracts::platform_policy_records::LeaseResult>,
) -> BubblewrapBackend {
    BubblewrapBackend {
        process_owner: Some(process),
        cleanup: Some(Default::default()),
        preflight_executable: None,
        usage_home: None,
        #[cfg(target_os = "linux")]
        usage_vars: crate::bwrap_launch::login::PersonVars::none(),
        usage_data_dir: None,
        launch_owned: Some(Default::default()),
        lease_links: Some(Default::default()),
        lease_evidence,
        launch_inputs: Some(std::sync::Arc::new(inputs)),
        work_ref: None,
        secret_env: None,
        host_masks: None,
        verify_outer: false,
        role_tool_pruning: false,
        #[cfg(target_os = "linux")]
        scope_limits: None,
        resource_mount: None,
        worker_cli: None,
        #[cfg(target_os = "linux")]
        code_index_mount: None,
        #[cfg(target_os = "linux")]
        review_scratch: None,
        image: None,
        ownership: None,
        limits: CheckLimits::default(),
    }
}

#[derive(Clone)]
pub struct SecretEnvBinding {
    pub spec: SecretEnvSpec,
    pub credentials: std::sync::Arc<dyn wefton_state_ports::credentials::CredentialPort>,
    pub context: wefton_contracts::usage_records::UsageLaunchContext,
}

impl std::fmt::Debug for BubblewrapBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BubblewrapBackend")
            .field("bound", &self.process_owner.is_some())
            .finish()
    }
}
impl PartialEq for BubblewrapBackend {
    fn eq(&self, other: &Self) -> bool {
        match (&self.process_owner, &other.process_owner) {
            (None, None) => true,
            (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}
impl Eq for BubblewrapBackend {}

fn check_unavailable() -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "sandboxed verification requires a disposable copy".to_string(),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String("sandbox_unavailable".to_string()),
        )]),
    }
}

impl wefton_execution_ports::isolation_backend::IsolationBackend for BubblewrapBackend {
    #[rustfmt::skip]
    fn run_check(
        &self,
        request: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
        clock: &dyn wefton_execution_ports::clock::ClockPort,
        cancel: &dyn Fn() -> Result<bool, wefton_foundation::core_error::WeftonError>,
        on_output: &mut wefton_execution_ports::isolation_backend::CheckOutputCallback<'_>,
    ) -> Result<
        wefton_execution_ports::isolation_backend::CheckExecutionResult,
        wefton_foundation::core_error::WeftonError,
    > {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            use wefton_contracts::platform_tree_records::TreeCloseStatus;
            use wefton_execution_ports::isolation_backend::CheckSandboxKind;
            let image = self.image.as_ref().ok_or_else(check_unavailable)?;
            let ownership = self.ownership.as_ref().ok_or_else(check_unavailable)?;
            if !matches!(request.kind, CheckSandboxKind::Native) {
                return Err(check_unavailable());
            }
            // The limits come with the request, resolved for its project
            // and space. This backend keeps none of its own for checks:
            // the plan's caps and the scope both come from this budget,
            // so the enforced numbers are the resolved ones. The check
            // joins the run slice under the resolved pool, with a hard
            // per-scope cap exactly when a person set one.
            let refuse = |message: String, reason: &str| wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Unsupported,
                message,
                details: std::collections::BTreeMap::from([(
                    "reason".to_string(),
                    wefton_foundation::core_error::JsonValue::String(reason.to_string()),
                )]),
            };
            let no_budget = || {
                refuse(
                    "verification check has no usable limits / 驗證檢查沒有可用的限額".into(),
                    "check_limits_unavailable",
                )
            };
            let budget = request.limits.as_ref().ok_or_else(no_budget)?;
            let scope_limits = crate::bwrap_launch::ScopeLimits::from_policy(
                &budget.memory,
                budget.processes,
                budget.cpu_cores,
            )
            .ok()
            .map(|limits| {
                limits
                    .with_resolved_cpu(
            budget.cpu_scope_cap_bp,
            budget.cpu_shared.then_some(budget.cpu_weight),
        )
                    .with_run_slice(
                        std::path::PathBuf::from(&budget.data_dir),
                        budget.cpu_pool_bp,
                        true,
                    )
                    .require_pool_quota(budget.cpu_pool_required)
        .with_detect_budget_ms(budget.launch_timeout_ms)
            })
            .ok_or_else(no_budget)?;
            let plan_limits = CheckLimits {
                wall_ms: budget.wall_ms,
                memory_bytes: scope_limits.memory_bytes(),
                pids: budget.processes,
                cpu_seconds: budget.cpu_seconds,
                write_bytes: budget.scratch_bytes,
            };
            // Removed when this check returns, after its tree is closed.
            // Every check gets its room to write, Rust or not: what the
            // check writes is measured here, and `TMPDIR` names it.
            let scratch = {
                let data = image.red_list_data_dir().ok_or_else(|| {
                    refuse(
                        "check needs the wefton data directory from the disposable image; rebuild the check image / 檢查需要可拋棄映像中的 wefton 資料目錄，請重建檢查映像".into(),
                        "check_data_dir_unavailable",
                    )
                })?;
                wefton_host_state::scratch::create(data, &request.project_id, &request.space_id)
                    .map_err(|_| {
                        refuse(
                            "check could not create its write room under the data directory / 檢查無法在資料目錄下建立寫入空間".into(),
                            "check_scratch_unavailable",
                        )
                    })?
            };
            let mut plan = crate::check_launch_linux::build(
                request, image.resolve()?, plan_limits, image.red_list_data_dir(),
                Some(wefton_host_state::scratch::Scratch::path(&scratch)),
            )
            .map_err(crate::check_launch_linux::CheckBuildRefusal::into_wefton_error)?;
            if let Some(executable) = &self.preflight_executable {
                plan.argv[0] = executable.as_os_str().to_owned();
            }
            if ownership.gates_on_stdin() {
                let separator = plan.argv.iter().position(|arg| arg == "--").ok_or_else(check_unavailable)?;
                // The gate only blocks stdin. PATH is composed once, in the
                // launch plan — every --setenv name stands at most once.
                plan.argv.splice(
                    separator..separator,
                    ["--block-fd", "0"].iter().map(std::ffi::OsString::from),
                );
            }
            // A check is a launch like a turn: it runs in its own systemd
            // scope with the project's turn limits, built by the same
            // builder. A host without usable scopes refuses the check,
            // exactly as it refuses a turn launch. Detect before the
            // ownership reservation so a refusal leaves nothing behind.
            wefton_process::scope_unit::sweep_dead_units();
            let scope = crate::bwrap_launch::Scope::detect(
                scope_limits,
                std::time::Duration::from_millis(request.deadline.remaining_ms),
            )
            .map_err(|error| refuse(error.to_string(), "sandbox_user_scope_unavailable"))?;
            let owned = ownership.acquire(request)?;
            if owned.work.scope != owned.tree.scope
                || owned.work.owner_epoch != owned.tree.owner_epoch
                || owned.pending.scope != owned.tree.scope
                || owned.pending.tree_id != owned.tree.tree_id
                || !matches!(owned.pending.status, TreeCloseStatus::CleanupUnconfirmed)
                || owned.pending.pending_operation_id.as_deref().is_none_or(str::is_empty)
                || owned.tree.lifecycle_claim_ref.is_empty()
                || owned.tree.supervision_ref.is_empty()
                || owned.tree.work_identity_ref.is_empty()
                || owned.tree.tree_id.is_empty()
            {
                return Err(ownership.refuse_reservation(owned, check_unavailable()));
            }
            crate::check_launch_linux::native::run_owned(plan, ownership.as_ref(), owned, request, clock, cancel, on_output, image.red_list_data_dir(), Some(scope), Some(wefton_host_state::scratch::Scratch::path(&scratch)))
        }
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        {
            if let Some(image) = &self.image {
                let _ = crate::check_launch_linux::build(request, image.resolve()?, self.limits, None, None)
                    .map_err(crate::check_launch_linux::CheckBuildRefusal::into_wefton_error)?;
            }
            let _ = (clock, cancel, on_output);
            Err(check_unavailable())
        }
    }
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), wefton_foundation::core_error::WeftonError> {
        Err(unsupported_engine_command())
    }
    fn probe(
        &self,
        request: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> Result<
        wefton_contracts::platform_records::BackendProbeResult,
        wefton_foundation::core_error::WeftonError,
    > {
        if !cfg!(target_os = "linux") {
            return Ok(BackendProbeResult {
                interface_revision: INTERFACE_REVISION.to_string(),
                schema_version: SCHEMA_VERSION,
                request_id: request.request_id.clone(),
                scope: copy_scope(&request.scope),
                reason_code: request.reason_code.clone(),
                status: BackendProbeStatus::Unsupported,
                backend_id: BACKEND_ID.to_string(),
                observed_integration: None,
                os_version: None,
                interactive_session: InteractiveSessionStatus::Unconfirmed,
                capabilities: Vec::new(),
                observed_at: crate::wall_now(),
                fix_keys: vec![FIX_REQUIRES_LINUX.to_string()],
            });
        }
        #[cfg(target_os = "linux")]
        if request.reason_code == "review.mountinfo"
            && request.required_capabilities == ["host.mountinfo"]
        {
            use std::io::Read;
            let mut mountinfo = String::new();
            let available = request.deadline.remaining_ms > 0
                && std::fs::File::open("/proc/self/mountinfo").is_ok_and(|file| {
                    file.take(1024 * 1024 + 1)
                        .read_to_string(&mut mountinfo)
                        .is_ok()
                })
                && !mountinfo.is_empty()
                && mountinfo.len() <= 1024 * 1024;
            let evidence = available
                .then(|| {
                    review_mount_evidence(
                        &mountinfo,
                        &request.integration_identity.sdk_or_helper_version,
                    )
                })
                .flatten();
            let available = evidence.is_some();
            let capabilities = if available {
                vec![EnforcementCapabilityEvidence {
                    name: "host.mountinfo".into(),
                    level: EnforcementCapabilityLevel::Native,
                    evidence_ref: evidence.expect("available evidence"),
                    preserved_gpu_semantics: vec![],
                }]
            } else {
                Vec::new()
            };
            return Ok(BackendProbeResult {
                interface_revision: INTERFACE_REVISION.into(),
                schema_version: SCHEMA_VERSION,
                request_id: request.request_id.clone(),
                scope: copy_scope(&request.scope),
                reason_code: request.reason_code.clone(),
                status: if available {
                    BackendProbeStatus::Supported
                } else {
                    BackendProbeStatus::Unconfirmed
                },
                backend_id: BACKEND_ID.into(),
                observed_integration: None,
                os_version: None,
                interactive_session: InteractiveSessionStatus::Unconfirmed,
                capabilities,
                observed_at: crate::wall_now(),
                fix_keys: vec![],
            });
        }
        let evidence =
            linux_probe::gather_prerequisites(IsolationBackendKind::Bubblewrap, request)?;
        let mut result =
            linux_probe::map_to_i01(IsolationBackendKind::Bubblewrap, request, &evidence)?;
        let unproven = if matches!(result.status, BackendProbeStatus::Supported) {
            retained_control_status(&result.capabilities)
        } else {
            None
        };
        if let Some(status) = unproven {
            result.status = status;
            if result.fix_keys.is_empty() {
                result.fix_keys.push(FIX_RETAINED_UNPROVEN.to_string());
            }
        }
        Ok(result)
    }

    fn preflight_retained(
        &self,
        request: &wefton_contracts::platform_records::BackendProbeRequest,
        isolated_network: bool,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        crate::linux_probe::verify_bubblewrap(
            self.preflight_executable.as_deref(),
            &request.deadline,
            isolated_network,
        )
    }

    fn spawn(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        if let Some(error) = crate::network_allowlist::refusal_error(request, "linux_authorization")
        {
            return BackendLaunchResult::Refused(Box::new(error));
        }
        if let (Some(process), Some(inputs), Some(owned), Some(links)) = (
            &self.process_owner,
            &self.launch_inputs,
            &self.launch_owned,
            &self.lease_links,
        ) {
            let Some(work_ref) = self.work_ref.as_deref().filter(|r| !r.is_empty()) else {
                return BackendLaunchResult::Refused(Box::new(refusal(
                    &request.request_id,
                    &request.scope,
                    &request.reason_code,
                    PlatformErrorClass::Unsupported,
                    "spawn",
                )));
            };
            let mut secret_payload = match &self.secret_env {
                None => None,
                Some(binding) if binding.spec.is_empty() => None,
                Some(binding) => match crate::secret_env_launch::resolve_secret_env(
                    &binding.spec,
                    binding.credentials.as_ref(),
                    &binding.context,
                ) {
                    Ok(payload) => Some(payload),
                    Err(error) => {
                        return BackendLaunchResult::Refused(Box::new(secret_ref_unresolved(
                            request, &error,
                        )));
                    }
                },
            };
            let secret_channel = secret_payload.as_ref().map(|payload| payload.channel());
            #[cfg(target_os = "linux")]
            let secret_words = secret_payload
                .as_ref()
                .map(|payload| payload.words())
                .unwrap_or(0);
            // A launch without limits is refused, never defaulted: every
            // sandbox start names its limits
            #[cfg(target_os = "linux")]
            let Some(scope_limits) = self.scope_limits.clone() else {
                return BackendLaunchResult::Refused(Box::new(refusal(
                    &request.request_id,
                    &request.scope,
                    "launch_limits_unavailable",
                    PlatformErrorClass::Unsupported,
                    "spawn",
                )));
            };
            #[cfg(target_os = "linux")]
            let review_scratch = if let Some(lock) = &self.review_scratch {
                let Some(lock) = lock.lock().ok().and_then(|mut guard| guard.take()) else {
                    return BackendLaunchResult::Refused(Box::new(refusal(
                        &request.request_id,
                        &request.scope,
                        "review_scratch_unavailable",
                        PlatformErrorClass::Conflict,
                        "spawn",
                    )));
                };
                Some(lock)
            } else {
                None
            };
            let mut result = crate::linux_exec::launch_with_code_index(
                request,
                process.as_ref(),
                inputs,
                owned,
                links,
                self.lease_evidence.as_ref(),
                work_ref,
                self.host_masks
                    .as_deref()
                    .map(crate::linux_exec::HostMasks::Deferred),
                self.verify_outer,
                self.role_tool_pruning,
                secret_channel,
                #[cfg(target_os = "linux")]
                secret_words,
                self.resource_mount.as_deref(),
                self.worker_cli.as_deref(),
                secret_payload
                    .as_mut()
                    .map(|payload| payload.take_scoped())
                    .unwrap_or_default(),
                #[cfg(target_os = "linux")]
                self.code_index_mount.as_deref(),
                #[cfg(target_os = "linux")]
                review_scratch,
                #[cfg(target_os = "linux")]
                scope_limits,
            );

            if let (Some(payload), BackendLaunchResult::Refused(error)) =
                (&secret_payload, &mut result)
            {
                scrub_launch_error(error, payload.held_registry());
            }
            drop(secret_payload);
            return result;
        }
        if request.policy.approved_root_identities.is_empty() {
            return BackendLaunchResult::Refused(Box::new(refusal(
                &request.request_id,
                &request.scope,
                &request.reason_code,
                PlatformErrorClass::PolicyDenied,
                "spawn",
            )));
        }
        BackendLaunchResult::Refused(Box::new(refusal(
            &request.request_id,
            &request.scope,
            &request.reason_code,
            PlatformErrorClass::Unsupported,
            "spawn",
        )))
    }

    fn network_apply(
        &self,
        request: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<
        wefton_execution_ports::isolation_backend::NetworkApplyResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(NetworkApplyResult::Refused {
            interface_revision: INTERFACE_REVISION.to_string(),
            schema_version: SCHEMA_VERSION,
            request_id: request.request_id.clone(),
            scope: copy_scope(&request.scope),
            reason_code: request.reason_code.clone(),
            tree: copy_tree(&request.tree),
            effective_policy_revision: request.policy_revision,
            operation_id: request.deadline.operation_id.clone(),
            error: refusal(
                &request.request_id,
                &request.scope,
                &request.reason_code,
                PlatformErrorClass::Unsupported,
                "network_apply",
            ),
        })
    }

    fn exec_bounded(
        &self,
        request: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<
        wefton_execution_ports::isolation_backend::BoundedExecResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(BoundedExecResult::Refused {
            interface_revision: INTERFACE_REVISION.to_string(),
            schema_version: SCHEMA_VERSION,
            request_id: request.request_id.clone(),
            scope: copy_scope(&request.scope),
            reason_code: request.reason_code.clone(),
            operation_id: request.operation_id.clone(),
            tree: copy_tree(&request.tree),
            error: refusal(
                &request.request_id,
                &request.scope,
                &request.reason_code,
                PlatformErrorClass::InvalidInput,
                "exec_bounded",
            ),
        })
    }

    fn run_usage_query(
        &self,
        request: &wefton_execution_ports::isolation_backend::UsageQueryLaunchRequest,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        #[cfg(target_os = "linux")]
        let out = run_bubblewrap_usage_query(
            &crate::launch_table::Launch::usage_query(),
            self.preflight_executable.as_deref(),
            request,
            self.usage_home.as_deref(),
            &self.usage_vars,
            self.usage_data_dir.as_deref(),
        );
        #[cfg(not(target_os = "linux"))]
        let out = run_bubblewrap_usage_query(
            &crate::launch_table::Launch::usage_query(),
            self.preflight_executable.as_deref(),
            request,
            self.usage_home.as_deref(),
            self.usage_data_dir.as_deref(),
        );
        out
    }
}

fn usage_query_error(
    code: wefton_foundation::core_error::ErrorCode,
    reason: &str,
    message: &str,
) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code,
        message: message.into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(reason.into()),
        )]),
    }
}

/// A fixed code for why a usage command ended with an error. None of the
/// program's own text goes on.
/// Spawn the usage source: the lock from the one door travels into the
/// spawn by borrow, so the source never runs without it (it does not
/// compile without the guard).
#[cfg(target_os = "linux")]
fn spawn_usage_source(
    spec: wefton_process::bounded::BoundedSpec,
    sealed: &mut crate::sealed_command::SealedCommand,
    _guard: &crate::run_lease_sync::StartGuard,
) -> wefton_process::bounded::BoundedOutcome {
    wefton_process::bounded::run_bounded_with_hook(spec, |command| sealed.arm(command))
}

#[cfg(target_os = "linux")]
fn refusal_code(stderr: &[u8]) -> &'static str {
    let said = String::from_utf8_lossy(stderr).to_lowercase();
    [
        ("not signed in", "usage_source_not_signed_in"),
        ("can't report usage yet", "usage_source_service_too_old"),
        (
            "can't show your plan's usage here",
            "usage_source_route_cannot_show",
        ),
    ]
    .iter()
    .find(|(words, _)| said.contains(words))
    .map_or("usage_source_nonzero_exit", |(_, code)| code)
}

/// The bubblewrap arguments of a usage-source query, without the
/// base of every sandbox: a sandbox running the runtime's own
/// usage executable at a fixed guest path. `login_args` are the
/// prepared sign-in words, spliced before the command. The caller
/// validated the request.
#[cfg(target_os = "linux")]
pub fn usage_query_argv(
    request: &wefton_execution_ports::isolation_backend::UsageQueryLaunchRequest,
    login_args: Option<&[String]>,
) -> Vec<String> {
    const GUEST_BIN: &str = "/tmp/wefton-usage-source";
    let target_exe = std::path::Path::new(&request.executable);
    let mut args = wefton_contracts::sandbox_role::sandbox_system();
    // Wefton's own mark, first: the wall believes only it.
    args.splice(0..0, wefton_contracts::sandbox_role::sandbox_mark_argv());
    args.extend([
        "--clearenv".to_string(),
        "--setenv".to_string(),
        "PATH".to_string(),
        "/usr/bin:/bin".to_string(),
        "--setenv".to_string(),
        "HOME".to_string(),
        "/tmp".to_string(),
        "--ro-bind".to_string(),
        target_exe.to_string_lossy().into_owned(),
        GUEST_BIN.to_string(),
        "--chdir".to_string(),
        "/tmp".to_string(),
        "--".to_string(),
        GUEST_BIN.to_string(),
    ]);
    if let Some(login) = login_args {
        let at = args.len() - 2;
        args.splice(at..at, login.iter().cloned());
    }
    args.extend(request.args.iter().cloned());
    args
}

#[cfg(target_os = "linux")]
pub(crate) fn run_bubblewrap_usage_query(
    launch: &crate::launch_table::Launch,
    bwrap: Option<&std::path::Path>,
    request: &wefton_execution_ports::isolation_backend::UsageQueryLaunchRequest,
    home: Option<&std::path::Path>,
    xdg: &crate::bwrap_launch::login::PersonVars,
    data_dir: Option<&std::path::Path>,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::ErrorCode;
    // The usage source starts the installed program, so it holds the
    // install's shared lock like a turn until the source has ended. Without
    // the lock nobody gets the path: a query without a data folder, or
    // without a digest that names the install, is refused, never "no lock".
    let _start_guard = match (
        data_dir,
        request
            .executable_digest
            .as_deref()
            .and_then(wefton_host_state::run_locks::install_for_digest),
    ) {
        (Some(data), Some(install)) => {
            match crate::run_lease_sync::start_installed(&crate::run_lease_sync::InstalledStart {
                data_dir: data.to_path_buf(),
                runtime: request.runtime_id.clone(),
                install,
            }) {
                Ok(guard) => guard,
                Err(wefton_host_state::run_locks::TakeError::Busy) => {
                    return Err(usage_query_error(
                        ErrorCode::IoError,
                        "usage_source_busy",
                        "Usage source is busy; try again / 用量來源忙碌中，請重試",
                    ));
                }
                Err(_) => {
                    return Err(usage_query_error(
                        ErrorCode::InvalidInput,
                        "usage_source_context_invalid",
                        "Usage query data folder is missing / 用量查詢資料目錄遺失",
                    ));
                }
            }
        }
        (Some(_), None) => {
            return Err(usage_query_error(
                ErrorCode::InvalidInput,
                "usage_source_context_invalid",
                "Usage query launch input contains invalid bytes / 用量查詢啟動輸入包含無效位元組",
            ));
        }
        (None, _) => {
            return Err(usage_query_error(
                ErrorCode::InvalidInput,
                "usage_source_context_invalid",
                "Usage query data folder is missing / 用量查詢資料目錄遺失",
            ));
        }
    };
    let has_nul = |value: &str| value.as_bytes().contains(&0);
    if has_nul(&request.launch_context_ref)
        || has_nul(&request.effective_os_identity)
        || has_nul(&request.executable)
        || request.args.iter().any(|arg| has_nul(arg))
        || request.stdin.iter().any(|line| has_nul(line))
        || request.credential_reference.as_deref().is_some_and(has_nul)
    {
        return Err(usage_query_error(
            ErrorCode::InvalidInput,
            "usage_source_context_invalid",
            "Usage query launch input contains invalid bytes / 用量查詢啟動輸入包含無效位元組",
        ));
    }
    if !request
        .launch_context_ref
        .starts_with("wefton-usage-launch:")
        || !request
            .access_requirements
            .iter()
            .any(|req| req == "isolated-usage-query")
    {
        return Err(usage_query_error(
            ErrorCode::Unsupported,
            "usage_scoped_launcher_unavailable",
            "Scoped usage launcher is unavailable / 範圍限定的用量啟動器不可用",
        ));
    }
    let Some(bwrap_exe) = bwrap.filter(|path| path.is_absolute() && path.is_file()) else {
        return Err(usage_query_error(
            ErrorCode::Unsupported,
            "usage_scoped_launcher_unavailable",
            "Scoped usage launcher is unavailable / 範圍限定的用量啟動器不可用",
        ));
    };
    let target_exe = std::path::Path::new(&request.executable);
    if !target_exe.is_absolute() || !target_exe.is_file() {
        return Err(usage_query_error(
            ErrorCode::Unsupported,
            "usage_scoped_launcher_unavailable",
            "Scoped usage launcher is unavailable / 範圍限定的用量啟動器不可用",
        ));
    }
    // The sign-in, where the runtime allows a probe beside its turns or
    // between them. Held whole until the source has ended: dropping it
    // brings a copied sign-in back and removes the probe's seat folder.
    let mut _probe_login = None;
    let mut login_args: Option<Vec<String>> = None;
    let _ = (home, xdg);
    if let Some(data) = data_dir.filter(|_| {
        request
            .access_requirements
            .iter()
            .any(|need| need == "login-beside-turns" || need == "login-between-turns")
    }) {
        let login = crate::usage_probe::prepare(&request.runtime_id, data)?;
        login_args = Some(login.args.clone());
        _probe_login = Some(login);
    }
    let mut args = usage_query_argv(request, login_args.as_deref());
    // A usage source shares the host network (it phones its vendor),
    // so where the kernel scopes abstract sockets the guest runs
    // behind the Landlock helper like a shared-network turn: from
    // inside, only abstract sockets made inside stay reachable. A
    // missing helper refuses the query, never starts it unscoped.
    crate::desktop_launch::scope_shared_network_argv(&mut args).map_err(|_| {
        usage_query_error(
            ErrorCode::Unsupported,
            "usage_scoped_launcher_unavailable",
            "Scoped usage launcher is unavailable / 範圍限定的用量啟動器不可用",
        )
    })?;
    let stdin = if request.stdin.is_empty() {
        wefton_process::bounded::BoundedStdin::Null
    } else {
        let bytes = format!("{}\n", request.stdin.join("\n")).into_bytes();
        // A source that answers over its input ends it early when the input
        // closes first.
        match &request.until {
            Some(until) => wefton_process::bounded::BoundedStdin::Held {
                bytes,
                until: until.clone().into_bytes(),
            },
            None => wefton_process::bounded::BoundedStdin::Bytes(bytes),
        }
    };
    let timeout_ms = request.timeout_ms.clamp(1, 45_000);
    if launch.admit(&args).is_err() {
        return Err(usage_query_error(
            ErrorCode::Unsupported,
            "usage_scoped_launcher_unavailable",
            "Scoped usage launcher is unavailable / 範圍限定的用量啟動器不可用",
        ));
    }
    // The query is a sandbox start like any other: it stands on the
    // base of every sandbox, runs in a scope with the fixed small
    // helper budget, and carries the product syscall filter. No base,
    // no scope or no filter, no query. The bounded run rebuilds the
    // command from the spec, so the sealed filter arms through its
    // spawn hook instead of the wrapped command.
    let mut sealed = crate::sealed_command::SealedCommand::bwrap(bwrap_exe, true);
    sealed.args(&args);
    if !sealed.is_sealed() {
        return Err(usage_query_error(
            ErrorCode::Unsupported,
            "usage_scoped_launcher_unavailable",
            "Scoped usage launcher is unavailable / 範圍限定的用量啟動器不可用",
        ));
    }
    let query_scope = crate::bwrap_launch::Scope::detect(
        crate::bwrap_launch::ScopeLimits::probe(),
        std::time::Duration::from_secs(30),
    )
    .map_err(|_| {
        usage_query_error(
            ErrorCode::Unsupported,
            "usage_scoped_launcher_unavailable",
            "Scoped usage launcher is unavailable / 範圍限定的用量啟動器不可用",
        )
    })?;
    let wrapped = query_scope.wrap_sealed_command(&sealed);
    let spec = wefton_process::bounded::BoundedSpec {
        program: wrapped.get_program().to_string_lossy().into_owned(),
        args: wefton_process::bounded::command_args(&wrapped),
        env: wefton_process::bounded::command_env(&wrapped),
        cwd: std::path::PathBuf::from("/"),
        stdin,
        timeout: std::time::Duration::from_millis(timeout_ms),
        cleanup: std::time::Duration::from_secs(1),
        max_output: (1 << 20) + (256 * 1024),
        stdout_cap: 1 << 20,
        stderr_cap: 256 * 1024,
        appcontainer_sid: None,
    };
    let outcome = spawn_usage_source(spec, &mut sealed, &_start_guard);
    if outcome.timed_out {
        return Err(usage_query_error(
            ErrorCode::IoError,
            "usage_source_timed_out",
            "Usage source query timed out / 用量來源查詢逾時",
        ));
    }
    if outcome.output_overflow {
        return Err(usage_query_error(
            ErrorCode::IoError,
            "usage_source_output_overflow",
            "Usage source output exceeded cap / 用量來源輸出超過上限",
        ));
    }
    if let wefton_process::bounded::BoundedCleanup::Unconfirmed(_) = outcome.cleanup {
        return Err(usage_query_error(
            ErrorCode::IoError,
            "usage_source_cleanup_unconfirmed",
            "Usage source cleanup unconfirmed / 用量來源清理未確認",
        ));
    }
    if outcome.spawn_error.is_some() || outcome.spawn_detail.is_some() {
        return Err(usage_query_error(
            ErrorCode::IoError,
            "usage_source_launch_failed",
            "Usage source launch failed / 用量來源啟動失敗",
        ));
    }
    if outcome.exit_code() != Some(0) {
        return Err(usage_query_error(
            ErrorCode::IoError,
            refusal_code(&outcome.stderr),
            "Usage source exited non-zero / 用量來源以非零狀態結束",
        ));
    }
    let output = String::from_utf8(outcome.stdout).map_err(|_| {
        usage_query_error(
            ErrorCode::IntegrityFailure,
            "usage_source_output_unsafe",
            "Usage source returned non-UTF-8 output / 用量來源回傳非 UTF-8 輸出",
        )
    })?;
    if request
        .credential_reference
        .as_deref()
        .is_some_and(|secret| !secret.is_empty() && output.contains(secret))
    {
        return Err(usage_query_error(
            ErrorCode::IntegrityFailure,
            "usage_source_output_unsafe",
            "Usage source output exposed credential reference / 用量來源輸出洩露憑證參考",
        ));
    }
    Ok(output)
}

#[cfg(not(target_os = "linux"))]
fn run_bubblewrap_usage_query(
    _launch: &crate::launch_table::Launch,
    _bwrap: Option<&std::path::Path>,
    _request: &wefton_execution_ports::isolation_backend::UsageQueryLaunchRequest,
    _home: Option<&std::path::Path>,
    _data_dir: Option<&std::path::Path>,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    Err(usage_query_error(
        wefton_foundation::core_error::ErrorCode::Unsupported,
        "usage_scoped_launcher_unavailable",
        "Scoped usage launcher is unavailable / 範圍限定的用量啟動器不可用",
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetainedControl {
    NetworkPolicy,
    ReviewerAccess,
    SignInIsolation,
    ResourceLimits,
}

pub fn retained_controls() -> Vec<crate::linux_bubblewrap::RetainedControl> {
    vec![
        RetainedControl::NetworkPolicy,
        RetainedControl::ReviewerAccess,
        RetainedControl::SignInIsolation,
        RetainedControl::ResourceLimits,
    ]
}

pub fn reconcile(
    pending: &wefton_contracts::platform_records::PendingPlatformOperation,
) -> Result<
    wefton_contracts::platform_records::BackendLaunchResult,
    wefton_foundation::core_error::WeftonError,
> {
    if pending.last_owned_identity.is_none() {
        return Ok(BackendLaunchResult::Refused(Box::new(refusal(
            &pending.request_id,
            &pending.scope,
            &pending.reason_code,
            PlatformErrorClass::Unconfirmed,
            "reconcile",
        ))));
    }
    Ok(BackendLaunchResult::Pending(Box::new(
        PendingPlatformOperation {
            interface_revision: INTERFACE_REVISION.to_string(),
            schema_version: SCHEMA_VERSION,
            request_id: pending.request_id.clone(),
            scope: copy_scope(&pending.scope),
            reason_code: pending.reason_code.clone(),
            operation_id: pending.operation_id.clone(),
            poll_route: pending.poll_route.clone(),
            reconcile_route: pending.reconcile_route.clone(),
            attempt_id: pending.attempt_id.clone(),
            deadline: copy_deadline(&pending.deadline),
            last_owned_identity: pending.last_owned_identity.as_ref().map(copy_owned),
        },
    )))
}

fn control_name(control: RetainedControl) -> &'static str {
    match control {
        RetainedControl::NetworkPolicy => "NetworkPolicy",
        RetainedControl::ReviewerAccess => "ReviewerAccess",
        RetainedControl::SignInIsolation => "SignInIsolation",
        RetainedControl::ResourceLimits => "ResourceLimits",
    }
}

fn retained_control_status(
    capabilities: &[EnforcementCapabilityEvidence],
) -> Option<BackendProbeStatus> {
    let mut status = None;
    for control in retained_controls() {
        let name = control_name(control);
        let levels: Vec<&EnforcementCapabilityLevel> = capabilities
            .iter()
            .filter(|entry| entry.name == name)
            .map(|entry| &entry.level)
            .collect();
        if levels.iter().any(|l| {
            matches!(
                l,
                EnforcementCapabilityLevel::Absent | EnforcementCapabilityLevel::Partial
            )
        }) {
            return Some(BackendProbeStatus::Unsupported);
        }
        let native = !levels.is_empty()
            && levels
                .iter()
                .all(|l| matches!(l, EnforcementCapabilityLevel::Native));
        if !native {
            status = Some(BackendProbeStatus::Unconfirmed);
        }
    }
    status
}

fn copy_scope(scope: &PlatformScope) -> PlatformScope {
    PlatformScope {
        os: scope.os.clone(),
        user_identity: scope.user_identity.clone(),
        data_dir_identity: scope.data_dir_identity.clone(),
        project_id: scope.project_id.clone(),
    }
}

fn copy_deadline(deadline: &PlatformDeadline) -> PlatformDeadline {
    let clock_evidence = deadline.clock_evidence.clone();
    PlatformDeadline {
        operation_id: deadline.operation_id.clone(),
        phase: deadline.phase.clone(),
        remaining_ms: deadline.remaining_ms,
        absolute_not_after_utc: deadline.absolute_not_after_utc,
        clock_evidence,
    }
}

fn copy_supervision(mechanism: &SupervisionMechanism) -> SupervisionMechanism {
    match mechanism {
        SupervisionMechanism::Job => SupervisionMechanism::Job,
        SupervisionMechanism::Watchdog => SupervisionMechanism::Watchdog,
        SupervisionMechanism::JobAndWatchdog => SupervisionMechanism::JobAndWatchdog,
        SupervisionMechanism::ProcessGroup => SupervisionMechanism::ProcessGroup,
        SupervisionMechanism::PlatformNative => SupervisionMechanism::PlatformNative,
    }
}

fn copy_assignment(status: &AssignmentStatus) -> AssignmentStatus {
    match status {
        AssignmentStatus::Verified => AssignmentStatus::Verified,
        AssignmentStatus::NotApplicable => AssignmentStatus::NotApplicable,
        AssignmentStatus::Unverified => AssignmentStatus::Unverified,
        AssignmentStatus::Failed => AssignmentStatus::Failed,
        AssignmentStatus::ProcessGroup => AssignmentStatus::ProcessGroup,
    }
}

fn copy_tree(tree: &ProcessTreeIdentity) -> ProcessTreeIdentity {
    ProcessTreeIdentity {
        interface_revision: tree.interface_revision.clone(),
        schema_version: tree.schema_version,
        request_id: tree.request_id.clone(),
        scope: copy_scope(&tree.scope),
        reason_code: tree.reason_code.clone(),
        tree_id: tree.tree_id.clone(),
        work_identity_ref: tree.work_identity_ref.clone(),
        owner_epoch: tree.owner_epoch,
        boot_identity: tree.boot_identity.clone(),
        root_pid: tree.root_pid,
        root_start_identity: tree.root_start_identity.clone(),
        supervision_ref: tree.supervision_ref.clone(),
        supervision_mechanism: copy_supervision(&tree.supervision_mechanism),
        assignment_status: copy_assignment(&tree.assignment_status),
        mechanism_evidence_ref: tree.mechanism_evidence_ref.clone(),
        lifecycle_claim_ref: tree.lifecycle_claim_ref.clone(),
        backend_invocation_id: tree.backend_invocation_id.clone(),
        launch_version_ref: tree.launch_version_ref.clone(),
        created_at: tree.created_at,
        last_verified_at: tree.last_verified_at,
    }
}

fn copy_work(work: &WorkIdentity) -> WorkIdentity {
    WorkIdentity {
        interface_revision: work.interface_revision.clone(),
        schema_version: work.schema_version,
        request_id: work.request_id.clone(),
        scope: copy_scope(&work.scope),
        reason_code: work.reason_code.clone(),
        project_id: work.project_id.clone(),
        agent_id: work.agent_id.clone(),
        run_id: work.run_id.clone(),
        session_id: work.session_id.clone(),
        turn_id: work.turn_id.clone(),
        attempt_id: work.attempt_id.clone(),
        request_message_ids: work.request_message_ids.clone(),
        task_ids: work.task_ids.clone(),
        runtime_id: work.runtime_id.clone(),
        mode: work.mode.clone(),
        context_identity_ref: work.context_identity_ref.clone(),
        owner_epoch: work.owner_epoch,
        checkpoint_ref: work.checkpoint_ref.clone(),
        stop_intent_revision: work.stop_intent_revision,
        predecessor_attempt_id: work.predecessor_attempt_id.clone(),
    }
}

fn copy_owned(identity: &OwnedIdentity) -> OwnedIdentity {
    match identity {
        OwnedIdentity::Work(work) => OwnedIdentity::Work(Box::new(copy_work(work))),
        OwnedIdentity::Tree(tree) => OwnedIdentity::Tree(Box::new(copy_tree(tree))),
        OwnedIdentity::Operation(operation) => OwnedIdentity::Operation(operation.clone()),
    }
}

fn unsupported_engine_command() -> wefton_foundation::core_error::WeftonError {
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".to_string(),
        wefton_foundation::core_error::JsonValue::String("unsupported".to_string()),
    );
    wefton_foundation::core_error::wefton_error(
        wefton_foundation::core_error::ErrorCode::Unsupported,
        "engine commands are not supported by this backend",
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}

fn scrub_launch_error(
    error: &mut PlatformError,
    held: &wefton_foundation::redact::HeldValueRegistry,
) {
    use wefton_foundation::core_error::JsonValue;
    use wefton_foundation::redact::scrub_secrets;
    fn scrub_value(value: &mut JsonValue, held: &wefton_foundation::redact::HeldValueRegistry) {
        match value {
            JsonValue::String(text) => *text = scrub_secrets(text, held),
            JsonValue::Array(items) => {
                for item in items {
                    scrub_value(item, held);
                }
            }
            JsonValue::Object(entries) => {
                for value in entries.values_mut() {
                    scrub_value(value, held);
                }
            }
            JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) => {}
        }
    }
    error.message_key = scrub_secrets(&error.message_key, held);
    for value in error.message_args.values_mut() {
        scrub_value(value, held);
    }
}

fn secret_ref_unresolved(
    request: &wefton_contracts::platform_records::BackendSpawnRequest,
    error: &crate::secret_env_launch::SecretResolveError,
) -> PlatformError {
    PlatformError {
        interface_revision: request.interface_revision.clone(),
        schema_version: request.schema_version,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        class: PlatformErrorClass::InvalidInput,
        reason_code: "secret_ref_unresolved".into(),
        retryable: false,
        phase: "linux_secret_env".into(),
        deadline_exceeded: false,
        owned_identity: None,
        message_key: String::new(),
        message_args: [(
            "env_name".to_string(),
            wefton_foundation::core_error::JsonValue::String(error.env_name.clone()),
        )]
        .into(),
        remedy_key: String::new(),
    }
}

fn refusal(
    request_id: &str,
    scope: &PlatformScope,
    reason_code: &str,
    class: PlatformErrorClass,
    phase: &str,
) -> PlatformError {
    PlatformError {
        interface_revision: INTERFACE_REVISION.to_string(),
        schema_version: SCHEMA_VERSION,
        request_id: request_id.to_string(),
        scope: copy_scope(scope),
        class,
        reason_code: reason_code.to_string(),
        retryable: false,
        phase: phase.to_string(),
        deadline_exceeded: false,
        owned_identity: None,
        message_key: String::new(),
        message_args: std::collections::BTreeMap::new(),
        remedy_key: String::new(),
    }
}

#[cfg(target_os = "linux")]
fn review_mount_evidence(table: &str, paths: &str) -> Option<String> {
    use sha2::{Digest, Sha256};
    use std::path::Path;
    let paths: Vec<&Path> = paths.lines().map(Path::new).collect();
    if paths.is_empty()
        || paths.iter().any(|path| {
            !path.is_absolute()
                || path
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
        })
    {
        return None;
    }
    let hash: String = Sha256::digest(table.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let mut evidence = format!("sha256:{hash}\n");
    for line in table.lines() {
        let fields: Vec<_> = line.split_ascii_whitespace().collect();
        let separator = fields.iter().position(|field| *field == "-")?;
        if fields.len() < 10
            || separator < 6
            || separator + 3 >= fields.len()
            || fields[0].parse::<u64>().is_err()
            || fields[1].parse::<u64>().is_err()
            || !fields[2].split_once(':').is_some_and(|(a, b)| {
                !a.is_empty()
                    && !b.is_empty()
                    && a.bytes().all(|c| c.is_ascii_digit())
                    && b.bytes().all(|c| c.is_ascii_digit())
            })
            || !(fields[3].starts_with('/')
                || (fields[separator + 1] == "nsfs"
                    && fields[3].contains(":[")
                    && fields[3].ends_with(']')))
            || !fields[4].starts_with('/')
        {
            return None;
        }
        let mount = fields[4]
            .replace("\\040", " ")
            .replace("\\011", "\t")
            .replace("\\012", "\n")
            .replace("\\134", "\\");
        let mount = Path::new(&mount);
        if paths
            .iter()
            .any(|path| path.starts_with(mount) || mount.starts_with(path))
        {
            evidence.push_str(line);
            evidence.push('\n');
            if evidence.len() > 65536 {
                return None;
            }
        }
    }
    Some(evidence)
}

#[cfg(all(test, target_os = "linux"))]
mod mount_evidence_tests {
    #[test]
    fn evidence_is_bounded_and_contains_digest_without_unrelated_rows() {
        use sha2::{Digest, Sha256};
        let table = format!(
            "1 0 0:1 / / rw - ext4 /dev/root rw\n{}",
            "2 1 0:2 / /unrelated rw - ext4 /dev/secret rw\n".repeat(1000)
        );
        let evidence = super::review_mount_evidence(&table, "/work").unwrap();
        let hash: String = Sha256::digest(table.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert!(evidence.contains(&hash));
        assert!(!evidence.contains("/dev/secret"));
        assert!(evidence.len() < 256);
    }
}
