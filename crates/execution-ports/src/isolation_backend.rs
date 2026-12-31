/// Extracts the `--target` triple from a `cargo` command before `--`.
pub fn cargo_target_arg(argv: &[String]) -> Option<&str> {
    if argv.first().map(String::as_str) != Some("cargo") {
        return None;
    }
    let mut iter = argv.iter().skip(1);
    while let Some(arg) = iter.next() {
        if arg == "--" {
            break;
        }
        if arg == "--target" {
            return iter.next().map(String::as_str);
        }
        if let Some(value) = arg.strip_prefix("--target=") {
            return Some(value);
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyPosture {
    None,
    LoopbackProxy,
}

#[derive(Debug, Clone, PartialEq)]
pub enum NetworkApplyResult {
    Applied {
        interface_revision: String,
        schema_version: u32,
        request_id: String,
        scope: wefton_contracts::platform_records::PlatformScope,
        reason_code: String,
        tree: wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        effective_policy_revision: u64,
        operation_id: String,
        applied_network_mode: wefton_contracts::platform_policy_records::NetworkMode,
        applied_at: std::time::SystemTime,
        proxy_posture: crate::isolation_backend::ProxyPosture,
        native_cidr_policy_ref: Option<String>,
    },
    Refused {
        interface_revision: String,
        schema_version: u32,
        request_id: String,
        scope: wefton_contracts::platform_records::PlatformScope,
        reason_code: String,
        tree: wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        effective_policy_revision: u64,
        operation_id: String,
        error: wefton_contracts::platform_records::PlatformError,
    },
    Pending {
        interface_revision: String,
        schema_version: u32,
        request_id: String,
        scope: wefton_contracts::platform_records::PlatformScope,
        reason_code: String,
        tree: wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        effective_policy_revision: u64,
        operation_id: String,
        poll_route: String,
    },
    Unconfirmed {
        interface_revision: String,
        schema_version: u32,
        request_id: String,
        scope: wefton_contracts::platform_records::PlatformScope,
        reason_code: String,
        tree: wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        operation_id: String,
        error: wefton_contracts::platform_records::PlatformError,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum BoundedExecResult {
    Completed {
        interface_revision: String,
        schema_version: u32,
        request_id: String,
        scope: wefton_contracts::platform_records::PlatformScope,
        reason_code: String,
        operation_id: String,
        tree: wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        exit_code: i32,
        signal: Option<String>,
        stdio_refs: Vec<String>,
        started_at: std::time::SystemTime,
        ended_at: std::time::SystemTime,
        elapsed_ms: u64,
        deadline_hit: bool,
    },
    Refused {
        interface_revision: String,
        schema_version: u32,
        request_id: String,
        scope: wefton_contracts::platform_records::PlatformScope,
        reason_code: String,
        operation_id: String,
        tree: wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        error: wefton_contracts::platform_records::PlatformError,
    },
    Unconfirmed {
        interface_revision: String,
        schema_version: u32,
        request_id: String,
        scope: wefton_contracts::platform_records::PlatformScope,
        reason_code: String,
        operation_id: String,
        tree: wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        error: wefton_contracts::platform_records::PlatformError,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckSandboxKind {
    Native,
    Container,
}

/// Which setting raises one enforced check limit: the check's own
/// definition, or the project's budget. The key names the setting to
/// raise: a check key (`wall_s`, `cpu_s`, `memory`, `processes`, `write`)
/// or a budget key (`memory`, `cargo_home`, `turn`, `pidsLimit`,
/// `cpu.check`, `cpu.total`). Raising
/// the named setting is the only change that raises the enforced value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckLimitRaise {
    /// True when the check's own definition set the enforced value.
    pub own: bool,
    pub key: &'static str,
}

impl CheckLimitRaise {
    /// The raise for a run without an enforced budget (a host run): the
    /// definition stands alone, so its own key raises it.
    pub fn for_ask(kind: CheckLimitKind) -> Self {
        Self {
            own: true,
            key: kind.check_key(),
        }
    }
}

/// The raise for every limit of one enforced budget, in run order: wall,
/// processor, memory, processes, write, cores.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckLimitRaises {
    pub wall: CheckLimitRaise,
    pub cpu: CheckLimitRaise,
    pub memory: CheckLimitRaise,
    pub processes: CheckLimitRaise,
    pub write: CheckLimitRaise,
    /// The cores the check runs on: the hard cap of its scope, or the pool
    /// that all agents share when that is the lower one. Cores slow a run
    /// and never end it, so no [`CheckLimitKind`] belongs to them.
    pub cores: CheckLimitRaise,
}

impl CheckLimitRaises {
    pub fn for_kind(&self, kind: CheckLimitKind) -> CheckLimitRaise {
        match kind {
            CheckLimitKind::Wall => self.wall.clone(),
            CheckLimitKind::Cpu => self.cpu.clone(),
            CheckLimitKind::Memory => self.memory.clone(),
            CheckLimitKind::Processes => self.processes.clone(),
            CheckLimitKind::Write => self.write.clone(),
        }
    }
}

/// Which limit ended a check that could not finish: wall clock time,
/// processor time, memory, processes, or room to write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckLimitKind {
    Wall,
    Cpu,
    Memory,
    Processes,
    Write,
}

impl CheckLimitKind {
    pub fn name(self) -> &'static str {
        match self {
            CheckLimitKind::Wall => "wall",
            CheckLimitKind::Cpu => "cpu",
            CheckLimitKind::Memory => "memory",
            CheckLimitKind::Processes => "processes",
            CheckLimitKind::Write => "write",
        }
    }

    pub fn unit(self) -> &'static str {
        match self {
            CheckLimitKind::Wall => "ms",
            CheckLimitKind::Cpu => "s",
            CheckLimitKind::Memory => "bytes",
            CheckLimitKind::Processes => "tasks",
            CheckLimitKind::Write => "bytes",
        }
    }

    /// The limit's words in both languages, for messages.
    pub fn words(self) -> (&'static str, &'static str) {
        match self {
            CheckLimitKind::Wall => ("wall clock", "時間"),
            CheckLimitKind::Cpu => ("processor time", "處理器時間"),
            CheckLimitKind::Memory => ("memory", "記憶體"),
            CheckLimitKind::Processes => ("processes", "處理程序"),
            CheckLimitKind::Write => ("room to write", "可寫入空間"),
        }
    }

    /// The check-definition key that sets this limit.
    pub fn check_key(self) -> &'static str {
        match self {
            Self::Wall => "wall_s",
            Self::Cpu => "cpu_s",
            Self::Memory => "memory",
            Self::Processes => "processes",
            Self::Write => "write",
        }
    }
}

/// The limits one check run gets, resolved for its project and space by
/// whoever starts it, from the same settings as a turn. The executor holds
/// none of its own. Every value here is the enforced one: the check's own
/// definition where the person set it, the project budget otherwise, and
/// never above the project budget.
#[derive(Debug, Clone, PartialEq)]
pub struct CheckScopeBudget {
    /// Memory cap as a size text such as `6g`.
    pub memory: String,
    pub processes: u64,
    pub cpu_cores: f64,
    pub cpu_shared: bool,
    pub cpu_pool_required: bool,
    pub launch_timeout_ms: u64,
    /// The wefton data folder: the check joins the run slice named from it.
    pub data_dir: String,
    /// The pool the slice carries, in basis points of one core.
    pub cpu_pool_bp: u64,
    /// The hard per-scope cap, exactly when a person set the check value.
    pub cpu_scope_cap_bp: Option<u64>,
    /// The role weight the scope carries.
    pub cpu_weight: u32,
    /// Per-process processor time in seconds (`RLIMIT_CPU`).
    pub cpu_seconds: u64,
    /// Writable scratch (`CARGO_HOME`, `TMPDIR`) in bytes.
    pub scratch_bytes: u64,
    /// Wall clock in milliseconds; mirrors the clamped deadline.
    pub wall_ms: u64,
    /// Which setting raises each enforced value.
    pub raise: CheckLimitRaises,
    /// The role the budget resolved for (`worker` for batch runs).
    pub role: String,
}

/// What the person asked for one check, before the project budget is
/// applied. `None` takes the budget; a value above the budget is clamped
/// down to it, never refused and never silently kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckLimitsRequest {
    pub wall_s: u64,
    pub cpu_s: u64,
    /// Size texts such as `2g`, or `None` for the budget value.
    pub memory: Option<String>,
    pub processes: Option<u64>,
    /// Size text such as `2g`, or `None` for the budget value.
    pub write: Option<String>,
}

/// What the kernel says about one check's scope: the limits in force and
/// the counters at its end. A field is `None` when it could not be read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckScopeFacts {
    pub cgroup: Option<std::path::PathBuf>,
    pub memory_max: Option<u64>,
    pub memory_current: Option<u64>,
    pub memory_peak: Option<u64>,
    pub cpu_quota: Option<u64>,
    pub cpu_period: Option<u64>,
    pub cpu_weight: Option<u64>,
    pub cpu_used_usec: Option<u64>,
    pub pids_max: Option<u64>,
    pub pids_current: Option<u64>,
    pub pids_peak: Option<u64>,
    pub oom_kill: Option<u64>,
    pub pids_max_events: Option<u64>,
    /// Bytes the check wrote to its scratch dir, walked by the backend
    /// after the check ended. The scratch is fresh per run, so this is
    /// what this run wrote. `None` when it could not be read.
    pub scratch_used_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CheckExecutionRequest {
    /// Identity of the launch, the same a turn carries: the project and
    /// space the check is billed to, the task that asked for it and the
    /// run that identifies this one check launch. Every caller fills all
    /// four; none is optional.
    pub project_id: String,
    pub space_id: String,
    pub task_id: String,
    pub run_id: String,
    /// The limits of this run. A backend that enforces limits refuses a
    /// request without them; it never falls back to limits of its own.
    pub limits: Option<CheckScopeBudget>,
    /// The check's own ask, before the budget. Whoever resolves `limits`
    /// clamps this down to the budget; a backend that enforces limits
    /// refuses a request without it, like without `limits`.
    pub check_limits: Option<CheckLimitsRequest>,
    pub kind: crate::isolation_backend::CheckSandboxKind,
    pub sandbox: wefton_foundation::core_error::JsonValue,
    pub copy_path: std::path::PathBuf,
    pub cwd: std::path::PathBuf,
    pub argv: Vec<String>,
    pub work_read_write: bool,
    pub deadline: wefton_contracts::platform_records::PlatformDeadline,
    pub cancel_ref: Option<String>,
    pub output_cap_bytes: usize,
    pub cancel_slice_ms: u64,
    pub cleanup_timeout: std::time::Duration,
}

pub struct CheckExecutionResult {
    pub kind: crate::isolation_backend::CheckSandboxKind,
    pub started_at: Option<std::time::SystemTime>,
    pub tree: Option<wefton_contracts::platform_tree_records::ProcessTreeIdentity>,
    pub closure: Option<wefton_contracts::platform_tree_records::TreeCloseResult>,
    pub exit: Option<crate::process::ChildExit>,
    pub timed_out: bool,
    pub cancelled: bool,
    pub error: Option<wefton_foundation::core_error::WeftonError>,
    /// Kernel facts of the check's scope, read after the check ended.
    /// `None`, or no breach counter in it, means breaches are not known,
    /// never that there were none.
    pub facts: Option<CheckScopeFacts>,
    /// The limits this run was held to, echoed by whoever resolved them.
    /// `None` when the backend predates the echo.
    pub applied: Option<CheckScopeBudget>,
}

impl CheckExecutionResult {
    pub fn new(kind: crate::isolation_backend::CheckSandboxKind) -> Self {
        Self {
            kind,
            started_at: None,
            tree: None,
            closure: None,
            exit: None,
            timed_out: false,
            cancelled: false,
            error: None,
            facts: None,
            applied: None,
        }
    }
}

pub type CheckOutputCallback<'a> =
    dyn FnMut(bool, &[u8]) -> Result<(), wefton_foundation::core_error::WeftonError> + 'a;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageQueryLaunchRequest {
    pub project_id: String,
    pub runtime_id: String,
    pub launch_context_ref: String,
    pub effective_os_identity: String,
    pub executable: String,
    pub args: Vec<String>,
    pub stdin: Vec<String>,
    pub credential_reference: Option<String>,
    pub access_requirements: Vec<String>,
    pub timeout_ms: u64,
    pub until: Option<String>,
    pub executable_digest: Option<String>,
    pub turn: Option<wefton_contracts::usage_records::UsageTurn>,
}

pub trait IsolationBackend: Send + Sync {
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), wefton_foundation::core_error::WeftonError>;
    fn engine_command_tail(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
        _max_bytes: usize,
    ) -> Result<(i32, Vec<u8>, bool), wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "engine command tail unavailable".to_string(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String(
                    "engine_command_tail_unavailable".to_string(),
                ),
            )]),
        })
    }
    fn probe(
        &self,
        _request: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> Result<
        wefton_contracts::platform_records::BackendProbeResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn preflight_retained(
        &self,
        request: &wefton_contracts::platform_records::BackendProbeRequest,
        _isolated_network: bool,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        use wefton_contracts::platform_records::BackendProbeStatus;
        use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

        let probe = self.probe(request)?;
        if probe.status == BackendProbeStatus::Supported {
            return Ok(());
        }
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: format!(
                "retained backend {} probe {:?}: {}",
                probe.backend_id,
                probe.status,
                probe.fix_keys.join(", ")
            ),
            details: [(
                "reason".into(),
                JsonValue::String("retained_backend_probe_unconfirmed".into()),
            )]
            .into(),
        })
    }
    fn spawn(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult;
    fn network_apply(
        &self,
        _request: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<
        crate::isolation_backend::NetworkApplyResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn exec_bounded(
        &self,
        _request: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<
        crate::isolation_backend::BoundedExecResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn run_check(
        &self,
        _request: &crate::isolation_backend::CheckExecutionRequest,
        _clock: &dyn crate::clock::ClockPort,
        _cancel: &dyn Fn() -> Result<bool, wefton_foundation::core_error::WeftonError>,
        _on_output: &mut crate::isolation_backend::CheckOutputCallback<'_>,
    ) -> Result<
        crate::isolation_backend::CheckExecutionResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "sandboxed verification requires a disposable copy".to_string(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String("sandbox_unavailable".to_string()),
            )]),
        })
    }
    fn run_usage_query(
        &self,
        _request: &crate::isolation_backend::UsageQueryLaunchRequest,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Scoped usage launcher is unavailable / 範圍限定的用量啟動器不可用"
                .to_string(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String(
                    "usage_scoped_launcher_unavailable".to_string(),
                ),
            )]),
        })
    }
}

pub trait RetainedBackendFactory: Send + Sync {
    fn bind(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
        owner: std::sync::Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner>,
        process: std::sync::Arc<dyn crate::process::ProcessPort>,
    ) -> Result<std::sync::Arc<dyn RetainedBackend>, wefton_foundation::core_error::WeftonError>;
    fn bind_with_resource(
        &self,
        _open: Option<&crate::transport::RuntimeOpenRequest>,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
        owner: std::sync::Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner>,
        process: std::sync::Arc<dyn crate::process::ProcessPort>,
        binding: Option<&crate::resource_grant::ResourceLaunchBinding>,
    ) -> Result<std::sync::Arc<dyn RetainedBackend>, wefton_foundation::core_error::WeftonError>
    {
        if binding.is_some() {
            return Err(crate::resource_grant::resource_unavailable());
        }
        self.bind(request, owner, process)
    }
}

pub struct OpaquePreparedBinder {
    payload: Option<Box<dyn std::any::Any + Send + Sync>>,
}

impl OpaquePreparedBinder {
    pub fn new<T>(payload: T) -> Self
    where
        T: std::any::Any + Send + Sync,
    {
        Self {
            payload: Some(Box::new(payload)),
        }
    }

    pub fn take_as<T>(mut self) -> Result<T, wefton_foundation::core_error::WeftonError>
    where
        T: std::any::Any + Send + Sync,
    {
        use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
        let unverified = || WeftonError {
            code: ErrorCode::InvalidInput,
            message: "prepared muse binding unverified".into(),
            details: [(
                "reason".into(),
                JsonValue::String("prepared_binding_unverified".into()),
            )]
            .into(),
        };
        let Some(payload) = self.payload.take() else {
            return Err(unverified());
        };
        payload
            .downcast::<T>()
            .map(|payload| *payload)
            .map_err(|payload| {
                drop(payload);
                unverified()
            })
    }
}

impl std::fmt::Debug for OpaquePreparedBinder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OpaquePreparedBinder(<redacted>)")
    }
}

pub trait PreparedMuseBinderFactory: Send + Sync {
    fn bind_prepared(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
        open: &crate::transport::RuntimeOpenRequest,
        owner: std::sync::Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner>,
        process: std::sync::Arc<dyn crate::process::ProcessPort>,
    ) -> Result<OpaquePreparedBinder, wefton_foundation::core_error::WeftonError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedMxcLaunch {
    pub cwd: std::path::PathBuf,
    pub version_evidence: wefton_contracts::platform_policy_records::LaunchVersionEvidence,
}

pub trait RetainedBackend: IsolationBackend {
    fn outer_bubblewrap_verified(
        &self,
        _started: &wefton_contracts::platform_records::StartedTree,
    ) -> bool {
        false
    }
    fn outer_mxc_verified(
        &self,
        _started: &wefton_contracts::platform_records::StartedTree,
    ) -> bool {
        false
    }
    fn verified_mxc_launch(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
        _started: &wefton_contracts::platform_records::StartedTree,
    ) -> Result<VerifiedMxcLaunch, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::PluginNotReady,
            message: "Runtime opening requires verified Windows isolation".into(),
            details: [(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "mxc_launch_proof_unavailable".into(),
                ),
            )]
            .into(),
        })
    }
    fn reconcile(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        Ok(None)
    }
    fn stop(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn take_stdio(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        refs: &[String],
    ) -> Result<crate::process::ChildHandle, wefton_foundation::core_error::WeftonError>;
    fn close(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
}
