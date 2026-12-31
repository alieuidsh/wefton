#![cfg_attr(not(target_os = "windows"), allow(dead_code))]

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};
use wefton_contracts::platform_policy_records::{
    EffectivePolicy, InstallationLease, LaunchVersionIdentity,
};
use wefton_contracts::platform_records::{
    BackendLaunchResult, BackendSpawnRequest, ClockEvidence, PlatformDeadline, PlatformErrorClass,
};
use wefton_contracts::platform_tree_records::{ProcessTreeIdentity, WorkIdentity};
use wefton_execution_ports::isolation_backend::{IsolationBackend, RetainedBackendFactory};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

#[cfg(windows)]
#[path = "win_mxc_plan_space.rs"]
mod native_space;

/// For doctor: every recorded runtime image of `data_dir` that no longer matches its record,
/// as `(path, reason)`. Reads and hashes only.
#[cfg(windows)]
pub fn image_record_drift(data_dir: &std::path::Path) -> Vec<(String, &'static str)> {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(120);
    data_dir
        .to_str()
        .map(|dir| native_space::image_record_drift(dir, end))
        .unwrap_or_default()
}
#[cfg(windows)]
use native_space::NativeSpace;
#[cfg(windows)]
pub(crate) use native_space::{PinnedImage, stage_helper_image};
#[cfg(windows)]
#[path = "win_mxc_retained_planned.rs"]
mod planned;

pub(crate) struct RetainedStartConfig {
    cpu_rate_basis_points: u32,
    #[cfg(windows)]
    prepared_muse: bool,
    #[cfg(windows)]
    login: Option<crate::win_mxc_plan::StagedWindowsLogin>,
    #[cfg(windows)]
    recheck: Option<Arc<PolicyRecheck>>,
    #[cfg(windows)]
    workspace: Option<Arc<WorkspaceBegin>>,
    effective_launch_time: Option<std::time::SystemTime>,
    extra_owners: Vec<Arc<dyn std::any::Any + Send + Sync>>,
    #[cfg(windows)]
    space: Option<(crate::win_mxc_os::SpaceSpec, bool)>,
    #[cfg(windows)]
    worker_channel: Option<Arc<WorkerChannelOpen>>,
    /// Who the launch's commits are by, asked of the host at each launch.
    #[cfg(windows)]
    identity: Option<Arc<IdentityOf>>,
}

impl Default for RetainedStartConfig {
    fn default() -> Self {
        Self {
            cpu_rate_basis_points: wefton_process::win_process::JobLimits::retained_defaults()
                .cpu_rate_basis_points,
            effective_launch_time: None,
            extra_owners: Vec::new(),
            #[cfg(windows)]
            space: None,
            #[cfg(windows)]
            prepared_muse: false,
            #[cfg(windows)]
            login: None,
            #[cfg(windows)]
            recheck: None,
            #[cfg(windows)]
            workspace: None,
            #[cfg(windows)]
            worker_channel: None,
            #[cfg(windows)]
            identity: None,
        }
    }
}

#[cfg(windows)]
type IdentityOf =
    dyn Fn(&BackendSpawnRequest) -> wefton_execution_ports::git_identity::GitIdentity + Send + Sync;

impl RetainedStartConfig {
    /// The host's identity for this launch, else the wefton identity that
    /// names the agent.
    #[cfg(windows)]
    fn identity_for(
        &self,
        request: &BackendSpawnRequest,
    ) -> wefton_execution_ports::git_identity::GitIdentity {
        self.identity.as_ref().map_or_else(
            || wefton_execution_ports::git_identity::wefton_identity(&request.work.agent_id),
            |identity| identity(request),
        )
    }

    pub(crate) fn default_config() -> Self {
        Self::default()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn with_cpu_rate_basis_points(mut self, basis_points: u32) -> Self {
        self.cpu_rate_basis_points = basis_points;
        self
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn attach_owner(mut self, owner: Arc<dyn std::any::Any + Send + Sync>) -> Self {
        self.extra_owners.push(owner);
        self
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn with_effective_launch_time(mut self, at: std::time::SystemTime) -> Self {
        self.effective_launch_time = Some(at);
        self
    }

    #[cfg(windows)]
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn with_owned_space(
        mut self,
        space: crate::win_mxc_os::SpaceSpec,
        metadata_ancestors: bool,
    ) -> Self {
        self.space = Some((space, metadata_ancestors));
        self
    }

    fn job_limits(&self) -> wefton_process::win_process::JobLimits {
        wefton_process::win_process::JobLimits {
            cpu_rate_basis_points: self.cpu_rate_basis_points,
            ..wefton_process::win_process::JobLimits::retained_defaults()
        }
    }
}

pub(crate) fn retained_evidence_ref(limits: &wefton_process::win_process::JobLimits) -> String {
    format!(
        "jobobject-nested-assign+kill-on-close+maxproc:{}+jobmem:{}+cpu_bps:{}",
        limits.max_active_processes, limits.job_memory_bytes, limits.cpu_rate_basis_points
    )
}

pub(crate) fn retained_stdio_ref(tree_id: &str, index: usize, nonce: u64) -> String {
    format!("winmxc-stdio:{tree_id}:{index}:{nonce:016x}")
}

#[derive(Debug, Clone)]
struct BoundRequest {
    work: WorkIdentity,
    lease: InstallationLease,
    version: LaunchVersionIdentity,
    policy: EffectivePolicy,
    original: BackendSpawnRequest,
}

impl BoundRequest {
    fn capture(request: &BackendSpawnRequest) -> Self {
        Self {
            work: request.work.clone(),
            lease: request.lease.clone(),
            version: request.version.clone(),
            policy: request.policy.clone(),
            original: request.clone(),
        }
    }
}

fn spawn_binding_reason(
    bound: &BoundRequest,
    request: &BackendSpawnRequest,
) -> Option<&'static str> {
    if bound.work != request.work {
        return Some("retained_spawn_work_mismatch");
    }
    if bound.lease != request.lease {
        return Some("retained_spawn_lease_mismatch");
    }
    if bound.version != request.version {
        return Some("retained_spawn_version_mismatch");
    }
    if bound.policy != request.policy {
        return Some("retained_spawn_policy_mismatch");
    }
    (bound.original != *request).then_some("retained_spawn_binding_changed")
}

fn lifecycle_binding_ok(
    request: &BackendSpawnRequest,
    request_id: &str,
    tree: &ProcessTreeIdentity,
    bound: &BoundRequest,
) -> bool {
    request.request_id == request_id
        && request.scope == tree.scope
        && request.work.attempt_id == tree.work_identity_ref
        && request.lease.lease_id == tree.lifecycle_claim_ref
        && request.work.owner_epoch == tree.owner_epoch
        && bound.work == request.work
        && bound.lease == request.lease
        && bound.version == request.version
        && bound.policy == request.policy
}

struct GateRefusal {
    class: PlatformErrorClass,
    reason: &'static str,
}

fn spawn_gate(
    cancel: Result<bool, ()>,
    deadline: &PlatformDeadline,
    elapsed: Duration,
    now: SystemTime,
) -> Option<GateRefusal> {
    match cancel {
        Err(()) => {
            return Some(GateRefusal {
                class: PlatformErrorClass::InvalidInput,
                reason: "retained_cancel_unchecked",
            });
        }
        Ok(true) => {
            return Some(GateRefusal {
                class: PlatformErrorClass::InvalidInput,
                reason: "retained_spawn_cancelled",
            });
        }
        Ok(false) => {}
    }
    if wefton_process::win_process::spawn_deadline_expired(deadline, elapsed, now) {
        return Some(GateRefusal {
            class: PlatformErrorClass::Deadline,
            reason: crate::win_mxc_plan::LAUNCH_DEADLINE,
        });
    }
    None
}

fn gate_slot(
    slot: &RetainedSlot,
    request: &BackendSpawnRequest,
    start: Instant,
) -> Option<GateRefusal> {
    let cancel = match slot.process.cancellation_requested(&request.cancel_ref) {
        Ok(cancelled) => Ok(cancelled),
        Err(_) => Err(()),
    };
    spawn_gate(
        cancel,
        &request.deadline,
        start.elapsed(),
        SystemTime::now(),
    )
}

// Pinning images, provisioning grants and binding the suspended child to
// its recovery ledger are launch work, before cleanup verification begins.
fn launch_end(start: Instant, deadline: &PlatformDeadline, now: SystemTime) -> Instant {
    let budget = Duration::from_millis(
        deadline
            .remaining_ms
            .min(crate::win_mxc_plan::LAUNCH_CONTROL_BOUND_MS),
    );
    let remaining = deadline.absolute_not_after_utc.map_or(budget, |end| {
        budget.min(end.duration_since(now).unwrap_or_default())
    });
    start + remaining
}

const VERIFICATION_BUDGET_CAP_MS: u64 = 5_000;

fn bounded_end(deadline: &PlatformDeadline) -> Instant {
    let mut budget_ms = deadline.remaining_ms.min(VERIFICATION_BUDGET_CAP_MS);
    let verified = matches!(
        deadline.clock_evidence,
        ClockEvidence::Verified | ClockEvidence::VerifiedWithBaseline { .. }
    );
    if verified && let Some(absolute) = deadline.absolute_not_after_utc {
        let left = absolute
            .duration_since(SystemTime::now())
            .unwrap_or_default()
            .as_millis()
            .min(u128::from(u64::MAX)) as u64;
        budget_ms = budget_ms.min(left);
    }
    Instant::now() + Duration::from_millis(budget_ms)
}

fn lock_slot_before(
    slot: &Mutex<RetainedSlot>,
    end: Instant,
) -> Result<MutexGuard<'_, RetainedSlot>, WeftonError> {
    loop {
        match slot.try_lock() {
            Ok(guard) => return Ok(guard),
            Err(std::sync::TryLockError::Poisoned(_)) => {
                return Err(unconfirmed("retained_owner_unavailable"));
            }
            Err(_) if Instant::now() >= end => {
                return Err(unconfirmed("retained_owner_unavailable"));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(1)),
        }
    }
}

fn finish_close_profile(
    slot: &mut RetainedSlot,
    delete: impl FnOnce(&str) -> bool,
) -> Result<(), WeftonError> {
    let mut start = slot
        .start
        .take()
        .ok_or_else(|| conflict("retained_tree_mismatch"))?;
    let _ = start.os.take();
    if !start.profile_tag.is_empty() && !delete(&start.profile_tag) {
        slot.start = Some(start);
        return Err(unconfirmed("retained_profile_cleanup_unconfirmed"));
    }
    slot.closed_tree = Some(start.tree.clone());
    drop(start);
    Ok(())
}

#[cfg(windows)]
type LeaseRelease = dyn Fn(
        &wefton_contracts::platform_policy_records::InstallationLease,
        &ProcessTreeIdentity,
        &wefton_contracts::platform_tree_records::TreeCloseResult,
    ) -> Result<bool, WeftonError>
    + Send
    + Sync;

#[derive(Clone, Default)]
pub struct WinMxcRetainedFactory {
    #[cfg(windows)]
    lease_release: Option<Arc<LeaseRelease>>,
}

#[cfg(windows)]
impl WinMxcRetainedFactory {
    pub fn with_lease_release(lease_release: Arc<LeaseRelease>) -> Self {
        Self {
            lease_release: Some(lease_release),
        }
    }
}

impl WinMxcRetainedFactory {
    pub(crate) fn bind_sealed(
        &self,
        request: &BackendSpawnRequest,
        owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner>,
        process: Arc<dyn wefton_execution_ports::process::ProcessPort>,
        config: RetainedStartConfig,
    ) -> Result<Arc<dyn wefton_execution_ports::isolation_backend::RetainedBackend>, WeftonError>
    {
        Ok(self.bind_sealed_concrete(request, owner, process, config)?)
    }

    pub fn bind_concrete(
        &self,
        request: &BackendSpawnRequest,
        owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner>,
        process: Arc<dyn wefton_execution_ports::process::ProcessPort>,
    ) -> Result<Arc<WinMxcRetained>, WeftonError> {
        self.bind_sealed_concrete(
            request,
            owner,
            process,
            RetainedStartConfig::default_config(),
        )
    }

    pub(crate) fn bind_sealed_concrete(
        &self,
        request: &BackendSpawnRequest,
        owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner>,
        process: Arc<dyn wefton_execution_ports::process::ProcessPort>,
        config: RetainedStartConfig,
    ) -> Result<Arc<WinMxcRetained>, WeftonError> {
        bind_retained(
            request,
            owner,
            process,
            config,
            #[cfg(windows)]
            self.lease_release.clone(),
        )
    }
}

#[cfg(windows)]
type PolicyRecheck = dyn Fn(
        &BackendSpawnRequest,
        &wefton_contracts::launch_scope::LaunchScope,
        &dyn wefton_contracts::retained_launch::RetainedLaunchOwner,
    ) -> Result<(), WeftonError>
    + Send
    + Sync;

/// A per-turn channel a launch hands to its agent: the environment entries the agent gets, and
/// the owner that keeps the channel until the launch closes (dropping it ends the turn's
/// token).
#[cfg(windows)]
pub struct WorkerChannelLease {
    pub env: Vec<(String, String)>,
    /// Folders appended to the agent's `PATH` (where it finds wefton).
    pub path_dirs: Vec<String>,
    pub guard: Box<dyn std::any::Any + Send + Sync>,
}

/// Opens the worker channel for a launch, its agent SID and the launch's job (whose processes
/// alone may use the channel); `None` for roles without one.
#[cfg(windows)]
pub(crate) type WorkerChannelOpen = dyn Fn(
        &BackendSpawnRequest,
        &str,
        &wefton_process::win_process::JobObject,
    ) -> Result<Option<WorkerChannelLease>, WeftonError>
    + Send
    + Sync;

#[cfg(windows)]
pub trait WindowsWorkspaceLease: Send + Sync {
    /// Restore the pre-launch reservation only after proving no child can use it.
    fn verified_aborted(&self, end: Instant) -> Result<(), WeftonError>;
    fn verified_closed(&self, tree: &ProcessTreeIdentity, end: Instant) -> Result<(), WeftonError>;
}

#[cfg(windows)]
type WorkspaceBegin = dyn Fn(&BackendSpawnRequest, Instant) -> Result<Arc<dyn WindowsWorkspaceLease>, WeftonError>
    + Send
    + Sync;

#[cfg(windows)]
pub struct PolicyBoundWindowsFactory {
    native: WinMxcRetainedFactory,
    recheck: Arc<PolicyRecheck>,
    workspace: Option<Arc<WorkspaceBegin>>,
    worker_channel: Option<Arc<WorkerChannelOpen>>,
    identity: Option<Arc<IdentityOf>>,
}

#[cfg(windows)]
impl PolicyBoundWindowsFactory {
    pub fn start_prepared_muse(
        &self,
        request: &BackendSpawnRequest,
        owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner>,
        process: Arc<dyn wefton_execution_ports::process::ProcessPort>,
        invocation: wefton_transports::AuthorizedMuseInvocation,
        key: wefton_transports::windows_login::ProtectedSecret,
        end: Instant,
    ) -> Result<wefton_execution_ports::transport::RetainedRuntimeBinding, WeftonError> {
        let config = RetainedStartConfig {
            prepared_muse: true,
            recheck: Some(self.recheck.clone()),
            workspace: self.workspace.clone(),
            worker_channel: self.worker_channel.clone(),
            identity: self.identity.clone(),
            ..RetainedStartConfig::default_config()
        };
        let backend = self
            .native
            .bind_sealed_concrete(request, owner, process.clone(), config)?;
        let launch = planned::PreparedNativeMuse {
            invocation,
            key,
            end,
        };
        match backend.spawn_planned(request, Instant::now(), Some(launch)) {
            BackendLaunchResult::Started(started) => Ok(
                wefton_execution_ports::transport::RetainedRuntimeBinding::new_scoped(
                    backend,
                    request.clone(),
                    *started,
                    process,
                ),
            ),
            BackendLaunchResult::Refused(error) => {
                let reason = match error.message_args.get("reason") {
                    Some(JsonValue::String(reason)) => reason.as_str(),
                    _ => "prepared_binding_unverified",
                };
                let mut fault = refusal(reason);
                for field in ["stage", "win32", "cleanup"] {
                    if let Some(value) = error.message_args.get(field) {
                        fault.details.insert(field.into(), value.clone());
                    }
                }
                Err(fault)
            }
            _ => {
                let mut error = refusal("retained_spawn_pending");
                error.details.insert(
                    "cleanup".into(),
                    JsonValue::String("job_unconfirmed".into()),
                );
                Err(error)
            }
        }
    }

    pub fn new(
        verify: impl Fn(
            &BackendSpawnRequest,
            &wefton_contracts::launch_scope::LaunchScope,
            &dyn wefton_contracts::retained_launch::RetainedLaunchOwner,
        ) -> Result<(), WeftonError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            native: WinMxcRetainedFactory::default(),
            recheck: Arc::new(verify),
            workspace: None,
            worker_channel: None,
            identity: None,
        }
    }

    /// Who the commits of each launch are by. The answer comes from the host,
    /// never from the folder the agent writes.
    pub fn with_git_identity(
        mut self,
        identity: impl Fn(&BackendSpawnRequest) -> wefton_execution_ports::git_identity::GitIdentity
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.identity = Some(Arc::new(identity));
        self
    }

    /// Worker and engineer launches get a per-turn worker channel from `open`.
    pub fn with_worker_channel(
        mut self,
        open: impl Fn(
            &BackendSpawnRequest,
            &str,
            &wefton_process::win_process::JobObject,
        ) -> Result<Option<WorkerChannelLease>, WeftonError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.worker_channel = Some(Arc::new(open));
        self
    }

    pub fn with_lease_release(mut self, lease_release: Arc<LeaseRelease>) -> Self {
        self.native = WinMxcRetainedFactory::with_lease_release(lease_release);
        self
    }

    pub fn with_workspace_receipt(
        mut self,
        begin: impl Fn(
            &BackendSpawnRequest,
            Instant,
        ) -> Result<Arc<dyn WindowsWorkspaceLease>, WeftonError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.workspace = Some(Arc::new(begin));
        self
    }
}

#[cfg(windows)]
impl RetainedBackendFactory for PolicyBoundWindowsFactory {
    fn bind(
        &self,
        request: &BackendSpawnRequest,
        owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner>,
        process: Arc<dyn wefton_execution_ports::process::ProcessPort>,
    ) -> Result<Arc<dyn wefton_execution_ports::isolation_backend::RetainedBackend>, WeftonError>
    {
        let config = RetainedStartConfig {
            recheck: Some(self.recheck.clone()),
            workspace: self.workspace.clone(),
            worker_channel: self.worker_channel.clone(),
            identity: self.identity.clone(),
            ..RetainedStartConfig::default_config()
        };
        self.native.bind_sealed(request, owner, process, config)
    }
}

fn bind_retained(
    request: &BackendSpawnRequest,
    owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner>,
    process: Arc<dyn wefton_execution_ports::process::ProcessPort>,
    config: RetainedStartConfig,
    #[cfg(windows)] lease_release: Option<Arc<LeaseRelease>>,
) -> Result<Arc<WinMxcRetained>, WeftonError> {
    #[cfg(windows)]
    if let Some((space, _)) = &config.space
        && (space.run_id != request.work.run_id
            || space.attempt_id != request.work.attempt_id
            || Some(space.owner) != crate::win_mxc_os::current_owner_identity())
    {
        return Err(refusal("retained_bind_space_mismatch"));
    }
    if request.profile_ref.is_empty() || request.argv_template_ref.is_empty() {
        return Err(refusal("retained_bind_missing_refs"));
    }
    #[cfg(windows)]
    if matches!(
        request.version.integrity_evidence,
        wefton_contracts::platform_policy_records::IntegrityEvidence::LocalWindowsVerified { .. }
    ) && config.recheck.is_none()
    {
        return Err(refusal("windows_policy_recheck_unavailable"));
    }

    #[cfg(windows)]
    let prepared = config.prepared_muse;
    #[cfg(not(windows))]
    let prepared = false;
    if !(1..=1250).contains(&config.cpu_rate_basis_points) {
        return Err(refusal("windows_job_caps_unverified"));
    }
    if prepared {
        #[cfg(windows)]
        crate::win_mxc_plan::verify_prepared_muse(request)?;
    } else {
        if request.runtime_id == crate::win_mxc_plan::MUSE_RUNTIME_ID {
            return Err(refusal("muse_prepared_required"));
        }
        if request.profile_ref != "native-catalog:openai.codex:app-server"
            || request.argv_template_ref != "native-catalog:openai.codex:app-server:argv"
        {
            return Err(refusal("retained_bind_mismatch"));
        }
        crate::win_mxc_plan::resolve_catalog_launch(request)?;
    }
    if owner.work() != &request.work || owner.lease_id() != request.lease.lease_id {
        return Err(refusal("retained_bind_mismatch"));
    }
    match process.cancellation_requested(&request.cancel_ref) {
        Ok(false) => {}
        Ok(true) => return Err(refusal("retained_bind_cancelled")),
        Err(mut error) => {
            error.message = format!("windows mxc bind cancellation: {}", error.message);
            return Err(error);
        }
    }
    if owner.work_ref().is_none_or(str::is_empty) {
        return Err(refusal("retained_bind_missing_work_ref"));
    }
    // Failover: refuse an unknown selected-account login
    // before any Windows staging or spawn, so the turn never runs on the
    // ambient login when an account was selected.
    wefton_transports::account_login::resolve_account_login_dir(&request.account_login_ref)?;
    #[cfg(windows)]
    let config = {
        let mut config = config;
        if crate::win_mxc_plan::staged_key_from_access_ref(&request.policy.sign_in_store_access_ref)
            == Some(request.lease.lease_id.as_str())
        {
            config.login = Some(crate::win_mxc_plan::select_codex_login(
                std::path::Path::new(&request.scope.data_dir_identity),
                crate::win_mxc_plan::host_now_utc_secs(),
                crate::win_mxc_plan::host_now_ms(),
            )?);
        }
        config
    };
    Ok(Arc::new(WinMxcRetained {
        runtime_id: request.runtime_id.clone(),
        mode: request.mode.clone(),
        #[cfg(windows)]
        lease_release,
        slot: Arc::new(Mutex::new(RetainedSlot {
            process,
            config,
            start: None,
            closed_tree: None,
            owner: Some(owner),
            bound: BoundRequest::capture(request),
        })),
    }))
}

impl RetainedBackendFactory for WinMxcRetainedFactory {
    fn bind(
        &self,
        request: &BackendSpawnRequest,
        owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner>,
        process: Arc<dyn wefton_execution_ports::process::ProcessPort>,
    ) -> Result<Arc<dyn wefton_execution_ports::isolation_backend::RetainedBackend>, WeftonError>
    {
        self.bind_sealed(
            request,
            owner,
            process,
            RetainedStartConfig::default_config(),
        )
    }
}

#[cfg(windows)]
enum RetainedJob {
    Owned(Box<crate::win_mxc_os::OwnedSpaceProfile>),
    Planned(Box<NativeSpace>),
}

#[cfg(windows)]
impl RetainedJob {
    fn job(&self) -> &wefton_process::win_process::JobObject {
        match self {
            Self::Owned(profile) => profile.job(),
            Self::Planned(space) => &space.job,
        }
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
struct OsLaunch {
    #[cfg(target_os = "windows")]
    job: RetainedJob,
    #[cfg(target_os = "windows")]
    stdin: Option<std::fs::File>,
    #[cfg(target_os = "windows")]
    stdout: Option<std::fs::File>,
    #[cfg(target_os = "windows")]
    stderr: Option<std::fs::File>,
    #[cfg(target_os = "windows")]
    #[allow(dead_code)]
    track: wefton_process::tree_supervision::ExternalTreeTrack,
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
struct RetainedStart {
    request_id: String,
    tree: ProcessTreeIdentity,
    stdio_refs: [String; 3],
    taken: bool,
    os: Option<OsLaunch>,
    #[cfg(windows)]
    workspace: Option<Arc<dyn WindowsWorkspaceLease>>,
    #[allow(dead_code)]
    owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner>,
    #[allow(dead_code)]
    extra_owners: Vec<Arc<dyn std::any::Any + Send + Sync>>,
    #[allow(dead_code)]
    bound: BoundRequest,
    profile_tag: String,
    #[cfg(windows)]
    owned_cleanup_unconfirmed: bool,
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
struct RetainedSlot {
    process: Arc<dyn wefton_execution_ports::process::ProcessPort>,
    config: RetainedStartConfig,
    start: Option<RetainedStart>,
    closed_tree: Option<ProcessTreeIdentity>,
    owner: Option<Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner>>,
    bound: BoundRequest,
}

#[derive(Clone)]
pub struct WinMxcRetained {
    runtime_id: String,
    mode: String,
    slot: Arc<Mutex<RetainedSlot>>,
    #[cfg(windows)]
    lease_release: Option<Arc<LeaseRelease>>,
}

impl std::fmt::Debug for WinMxcRetained {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WinMxcRetained")
            .field("runtime_id", &self.runtime_id)
            .field("mode", &self.mode)
            .field(
                "started",
                &self.slot.lock().map(|slot| slot.start.is_some()),
            )
            .finish()
    }
}

impl WinMxcRetained {
    pub fn runtime_id(&self) -> &str {
        &self.runtime_id
    }

    pub fn mode(&self) -> &str {
        &self.mode
    }

    pub fn job_snapshot(
        &self,
        request: &BackendSpawnRequest,
        tree: &ProcessTreeIdentity,
    ) -> Result<wefton_process::win_process::JobSnapshot, WeftonError> {
        #[cfg(target_os = "windows")]
        {
            self.inspect_job(request, tree, wefton_process::win_process::job_snapshot)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (self, request, tree);
            Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "windows mxc job snapshot needs the retained tree".to_string(),
                details: std::collections::BTreeMap::from([(
                    "reason".to_string(),
                    JsonValue::String("windows_only".to_string()),
                )]),
            })
        }
    }

    #[cfg(target_os = "windows")]
    pub fn job_members(
        &self,
        request: &BackendSpawnRequest,
        tree: &ProcessTreeIdentity,
    ) -> Result<Vec<u32>, WeftonError> {
        self.inspect_job(
            request,
            tree,
            wefton_process::win_process::JobObject::member_pids,
        )
    }

    #[cfg(target_os = "windows")]
    fn inspect_job<T>(
        &self,
        request: &BackendSpawnRequest,
        tree: &ProcessTreeIdentity,
        inspect: impl FnOnce(&wefton_process::win_process::JobObject) -> Result<T, WeftonError>,
    ) -> Result<T, WeftonError> {
        let end = bounded_end(&request.deadline);
        let slot =
            lock_slot_before(&self.slot, end).map_err(|_| conflict("retained_tree_mismatch"))?;
        let start = slot
            .start
            .as_ref()
            .ok_or_else(|| conflict("retained_tree_mismatch"))?;
        validate_start(request, tree, start)?;
        let os = start
            .os
            .as_ref()
            .ok_or_else(|| unconfirmed("retained_pipes_unavailable"))?;
        inspect(os.job.job())
    }
}

fn spawn_refused(
    request: &BackendSpawnRequest,
    class: PlatformErrorClass,
    reason: &str,
) -> BackendLaunchResult {
    let mut error = crate::win_launch::refusal_for(request, class, reason);
    if matches!(
        reason,
        "retained_profile_cleanup_unconfirmed"
            | "retained_close_unconfirmed"
            | "retained_already_started"
    ) {
        error.message_args.insert(
            "cleanup".into(),
            JsonValue::String("job_unconfirmed".into()),
        );
    }
    BackendLaunchResult::Refused(Box::new(error))
}

/// A refusal that keeps the step's own reason code and also names the inner cause, so a failed
/// space setup says which check refused (for example a grant that did not verify) instead of a
/// bare step name.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn spawn_refused_with_cause(
    request: &BackendSpawnRequest,
    class: PlatformErrorClass,
    reason: &str,
    cause: &WeftonError,
) -> BackendLaunchResult {
    let mut error = crate::win_launch::refusal_for(request, class, reason);
    let inner = match cause.details.get("reason") {
        Some(JsonValue::String(inner)) => inner.clone(),
        _ => format!("{:?}", cause.code),
    };
    error
        .message_args
        .insert("cause".to_string(), JsonValue::String(inner));
    error.message_args.insert(
        "cause_message".to_string(),
        JsonValue::String(cause.message.clone()),
    );
    BackendLaunchResult::Refused(Box::new(error))
}

impl IsolationBackend for WinMxcRetained {
    fn engine_command(
        &self,
        argv: &[String],
        timeout: std::time::Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        crate::win_launch::WindowsMxcBackend.engine_command(argv, timeout)
    }

    fn probe(
        &self,
        request: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> Result<wefton_contracts::platform_records::BackendProbeResult, WeftonError> {
        crate::win_launch::WindowsMxcBackend.probe(request)
    }

    fn preflight_retained(
        &self,
        request: &wefton_contracts::platform_records::BackendProbeRequest,
        isolated_network: bool,
    ) -> Result<(), WeftonError> {
        crate::win_launch::WindowsMxcBackend.preflight_retained(request, isolated_network)
    }

    fn spawn(&self, request: &BackendSpawnRequest) -> BackendLaunchResult {
        #[cfg(target_os = "windows")]
        {
            self.spawn_retained(request)
        }
        #[cfg(not(target_os = "windows"))]
        {
            if let Ok(slot) = lock_slot_before(&self.slot, bounded_end(&request.deadline)) {
                if let Some(reason) = spawn_binding_reason(&slot.bound, request) {
                    return spawn_refused(request, PlatformErrorClass::InvalidInput, reason);
                }
                if let Some(gate) = gate_slot(&slot, request, Instant::now()) {
                    return spawn_refused(request, gate.class, gate.reason);
                }
            }
            crate::win_launch::WindowsMxcBackend.spawn(request)
        }
    }

    fn network_apply(
        &self,
        request: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::NetworkApplyResult, WeftonError> {
        crate::win_launch::WindowsMxcBackend.network_apply(request)
    }

    fn exec_bounded(
        &self,
        request: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::BoundedExecResult, WeftonError> {
        crate::win_launch::WindowsMxcBackend.exec_bounded(request)
    }
}

impl wefton_execution_ports::isolation_backend::RetainedBackend for WinMxcRetained {
    #[cfg(windows)]
    fn outer_mxc_verified(
        &self,
        started: &wefton_contracts::platform_records::StartedTree,
    ) -> bool {
        self.slot.try_lock().ok().is_some_and(|slot| {
            slot.start.as_ref().is_some_and(|live| {
                started.tree == live.tree
                    && started.scope == live.tree.scope
                    && started.request_id == live.request_id
                    && started.work == live.bound.work
                    && started.selected_version == live.bound.version
                    && started.effective_policy_revision == live.bound.policy.policy_revision
                    && started.stdio_refs.as_slice() == live.stdio_refs
                    && matches!(
                        live.os,
                        Some(OsLaunch {
                            job: RetainedJob::Planned(_),
                            ..
                        })
                    )
            })
        })
    }

    #[cfg(windows)]
    fn verified_mxc_launch(
        &self,
        request: &BackendSpawnRequest,
        started: &wefton_contracts::platform_records::StartedTree,
    ) -> Result<wefton_execution_ports::isolation_backend::VerifiedMxcLaunch, WeftonError> {
        use wefton_contracts::platform_records::SpawnControlAvailability;
        use wefton_contracts::platform_tree_records::AssignmentStatus;
        use wefton_execution_ports::isolation_backend::VerifiedMxcLaunch;
        let unavailable = || WeftonError {
            code: ErrorCode::InvalidInput,
            message:
                "The retained Windows launch proof does not match / 保留的 Windows 啟動證明不符"
                    .into(),
            details: [(
                "reason".into(),
                JsonValue::String("mxc_launch_proof_unavailable".into()),
            )]
            .into(),
        };
        let slot = lock_slot_before(&self.slot, bounded_end(&request.deadline))?;
        let live = slot.start.as_ref().ok_or_else(unavailable)?;
        validate_start(request, &started.tree, live).map_err(|_| unavailable())?;
        if spawn_binding_reason(&live.bound, request).is_some()
            || started.interface_revision != request.interface_revision
            || started.schema_version != request.schema_version
            || started.request_id != live.request_id
            || started.scope != live.tree.scope
            || started.reason_code != request.reason_code
            || started.work != live.bound.work
            || started.selected_version != live.bound.version
            || started.effective_policy_revision != live.bound.policy.policy_revision
            || started.stdio_refs.as_slice() != live.stdio_refs
            || started.tree.assignment_status != AssignmentStatus::Verified
            || started.spawn_control_ref.is_some()
            || started.spawn_control_availability != SpawnControlAvailability::Available
            || live.os.is_none()
        {
            return Err(unavailable());
        }
        let [root] = live.bound.policy.approved_root_identities.as_slice() else {
            return Err(unavailable());
        };
        let cwd = std::path::PathBuf::from(crate::win_mxc_plan::strip_verbatim_prefix(root));
        if !cwd.is_absolute() {
            return Err(unavailable());
        }
        let version_evidence = live
            .bound
            .policy
            .version_evidence
            .clone()
            .ok_or_else(unavailable)?;
        Ok(VerifiedMxcLaunch {
            cwd,
            version_evidence,
        })
    }

    fn stop(
        &self,
        request: &BackendSpawnRequest,
        tree: &ProcessTreeIdentity,
    ) -> Result<(), WeftonError> {
        #[cfg(target_os = "windows")]
        {
            self.stop_owned(request, tree)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = tree;
            if let Ok(slot) = lock_slot_before(&self.slot, bounded_end(&request.deadline))
                && spawn_binding_reason(&slot.bound, request).is_some()
            {
                return Err(conflict("retained_tree_mismatch"));
            }
            Ok(())
        }
    }

    fn take_stdio(
        &self,
        request: &BackendSpawnRequest,
        tree: &ProcessTreeIdentity,
        refs: &[String],
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        #[cfg(target_os = "windows")]
        {
            self.take_owned_stdio(request, tree, refs)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (tree, refs);
            if let Ok(slot) = lock_slot_before(&self.slot, bounded_end(&request.deadline))
                && spawn_binding_reason(&slot.bound, request).is_some()
            {
                return Err(conflict("retained_tree_mismatch"));
            }
            Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "windows mxc live streams need the S15b1 tree companion".to_string(),
                details: std::collections::BTreeMap::from([(
                    "reason".to_string(),
                    JsonValue::String("exec_needs_retained_tree".to_string()),
                )]),
            })
        }
    }

    fn close(
        &self,
        request: &BackendSpawnRequest,
        tree: &ProcessTreeIdentity,
    ) -> Result<(), WeftonError> {
        #[cfg(target_os = "windows")]
        {
            if self.close_owned(request, tree)?
                && let Some(release) = &self.lease_release
            {
                use wefton_contracts::platform_tree_records::{TreeCloseResult, TreeCloseStatus};
                release(
                    &request.lease,
                    tree,
                    &TreeCloseResult {
                        interface_revision: request.interface_revision.clone(),
                        schema_version: request.schema_version,
                        request_id: request.request_id.clone(),
                        scope: request.scope.clone(),
                        reason_code: request.reason_code.clone(),
                        status: TreeCloseStatus::VerifiedDead,
                        tree_id: tree.tree_id.clone(),
                        verified_scopes: vec!["tree".into()],
                        unconfirmed_scopes: vec![],
                        exit_code: None,
                        signal: None,
                        pending_operation_id: None,
                    },
                )?;
            }
            Ok(())
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = tree;
            if let Ok(slot) = lock_slot_before(&self.slot, bounded_end(&request.deadline))
                && spawn_binding_reason(&slot.bound, request).is_some()
            {
                return Err(conflict("retained_tree_mismatch"));
            }
            Ok(())
        }
    }
}

fn conflict(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: format!(
            "windows mxc retained tree conflict ({reason}) / Windows MXC 保留樹發生衝突 ({reason})"
        ),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String(reason.to_string()),
        )]),
    }
}

fn unconfirmed(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: format!(
            "windows mxc retained tree unconfirmed ({reason}) / Windows MXC 保留樹狀態未確認 ({reason})"
        ),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String(reason.to_string()),
        )]),
    }
}

#[cfg(target_os = "windows")]
fn validate_start(
    request: &BackendSpawnRequest,
    tree: &ProcessTreeIdentity,
    start: &RetainedStart,
) -> Result<(), WeftonError> {
    if tree != &start.tree
        || !lifecycle_binding_ok(request, &start.request_id, &start.tree, &start.bound)
    {
        return Err(conflict("retained_tree_mismatch"));
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn terminate_and_verify(
    job: &wefton_process::win_process::JobObject,
    context: &str,
    end: Instant,
) -> Result<(), WeftonError> {
    match wefton_process::win_process::with_retained_close(|| {
        wefton_process::win_process::terminate_job(job, end)
    }) {
        Ok(wefton_process::win_process::JobVerification::ActiveProcesses(0)) => Ok(()),
        Ok(_) | Err(_) => Err(unconfirmed(context)),
    }
}

#[cfg(target_os = "windows")]
fn cleanup_failed_launch(job: RetainedJob) -> Result<(), WeftonError> {
    // A failed launch still needs time to stop its Job and revoke its grants.
    let end = Instant::now() + Duration::from_secs(5);
    match job {
        RetainedJob::Owned(profile) => profile.close(end),
        RetainedJob::Planned(mut space) => space.close(end),
    }
}

#[cfg(target_os = "windows")]
fn stdio_nonce() -> Result<u64, WeftonError> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|_| unconfirmed("retained_stdio_nonce_failed"))?;
    Ok(u64::from_le_bytes(bytes))
}

#[cfg(windows)]
#[path = "win_mxc_retained_owned.rs"]
mod owned;

#[cfg(target_os = "windows")]
impl Drop for WinMxcRetained {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.slot.try_lock()
            && let Some(start) = slot.start.take()
        {
            if let Some(OsLaunch { job, track, .. }) = start.os {
                drop(track);
                let _ = cleanup_failed_launch(job);
            } else if !start.profile_tag.is_empty() {
                crate::win_mxc_os::delete_profile(&start.profile_tag);
            }
        }
    }
}

fn refusal(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!(
            "windows mxc retained bind refused ({reason}) / Windows MXC 保留綁定已拒絕 ({reason})"
        ),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String(reason.to_string()),
        )]),
    }
}

#[cfg(test)]
#[path = "win_mxc_retained_tests.rs"]
mod tests;
