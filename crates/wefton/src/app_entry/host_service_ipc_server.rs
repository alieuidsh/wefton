use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use wefton_contracts::platform_records::{
    ClockEvidence, PlatformDeadline, PlatformScope, interface_revision, schema_version,
};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, LifecycleClaim, LifecycleClaimStatus, ProcessTreeIdentity,
    SupervisionMechanism, TreeRegistrationStatus,
};
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::compose::ExecutionInputs;
use wefton_execution_ports::owner_process::OwnerProcessStatus;
use wefton_feature_ports::compose::ServiceHandles;
use wefton_feature_ports::lifecycle::{
    LifecycleClaimAcquireRequest, LifecycleClaimReleaseRequest, LifecycleService,
};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_lifecycle::relaunch_ledger::RelaunchLedger;
use wefton_lifecycle::supervisor::{self, Supervisor};
use wefton_lifecycle::thin_client::{
    self, DEFAULT_CLIENT_TIMEOUT_MS, HostServiceResponse, PROTOCOL_VERSION,
};
use wefton_state_ports::compose::StateInputs;

use super::protocol::{
    FrameBudget, WireRequest, encode_response, ensure_secure_socket_dir, error_to_wire,
    response_to_wire, verify_peer_same_uid, wire_to_query,
};
use super::{SOCKET_FILE_NAME, build_supervisor, refusal};

#[derive(Debug, Clone)]
pub struct ParentBinding {
    pub pid: u32,
    pub start_identity: String,
    pub exit_on_stdin_eof: bool,
}

pub struct ServeOptions {
    pub project_id: String,
    pub idle_timeout: Option<Duration>,
    pub ready_file: Option<PathBuf>,
    pub shutdown: Arc<AtomicBool>,
    pub parent_binding: Option<ParentBinding>,
    pub resume_stop_intent: bool,
}

/// Default idle window before the host service exits with no connections.
pub(crate) const DEFAULT_IDLE_TIMEOUT_MS: u64 = 600_000;

/// Resolve the serve idle timeout: no flag means the default window, and an
/// explicit zero stays resident instead of exiting immediately.
pub(crate) fn idle_timeout_of(idle_ms: Option<u64>) -> Option<Duration> {
    match idle_ms {
        None => Some(Duration::from_millis(DEFAULT_IDLE_TIMEOUT_MS)),
        Some(0) => None,
        Some(ms) => Some(Duration::from_millis(ms)),
    }
}

fn live_clock_evidence(clock: &dyn ClockPort) -> ClockEvidence {
    clock
        .paired_sample()
        .map(|sample| sample.evidence)
        .unwrap_or(ClockEvidence::Unconfirmed)
}

fn parent_alive(binding: &ParentBinding, execution: &ExecutionInputs) -> bool {
    let ppid = rustix::process::getppid().map(|p| p.as_raw_nonzero().get() as u32);
    if ppid != Some(binding.pid) {
        return false;
    }
    let probe_deadline = PlatformDeadline {
        operation_id: format!("host-svc-parent:{}", binding.pid),
        phase: "parent_check".into(),
        remaining_ms: 1_000,
        absolute_not_after_utc: None,
        clock_evidence: live_clock_evidence(execution.clock.as_ref()),
    };
    matches!(
        execution.process.probe_owner_process(
            binding.pid,
            &binding.start_identity,
            &probe_deadline
        ),
        Ok(OwnerProcessStatus::AliveMatch)
    )
}

fn spawn_stdin_eof_watcher(shutdown: Arc<AtomicBool>, parent_dead: Arc<AtomicBool>) {
    let _ = std::thread::Builder::new()
        .name("wefton-host-svc-parent-eof".into())
        .spawn(move || {
            let mut stdin = io::stdin();
            let mut buf = [0u8; 64];
            loop {
                match stdin.read(&mut buf) {
                    Ok(0) | Err(_) => {
                        parent_dead.store(true, Ordering::SeqCst);
                        shutdown.store(true, Ordering::SeqCst);
                        return;
                    }
                    Ok(_) => {}
                }
            }
        });
}

struct ServerOwnership {
    state: Arc<dyn wefton_state_ports::store::StatePorts>,
    project_id: String,
    supervisor: Supervisor,
    clock: Arc<dyn ClockPort>,
    claim: LifecycleClaim,
    tree: ProcessTreeIdentity,
    socket: PathBuf,
    socket_dev: u64,
    socket_ino: u64,
    socket_unlinked: AtomicBool,
    tree_registered: AtomicBool,
    claim_released: AtomicBool,
}

impl ServerOwnership {
    fn recovery_status(&self) -> serde_json::Value {
        use wefton_sessions::sessions::recovery_provider::recovery_line;
        let snapshot =
            crate::commands::session::recovery::list(self.state.as_ref(), &self.project_id);
        let last = self
            .state
            .project_store(&self.project_id)
            .and_then(|store| store.get("recovery-passes", "last"));
        let mut status = serde_json::json!({
            "claim_epoch":self.claim.fencing_revision,
            "supervisor_tree_id":self.tree.tree_id,
            "boot_identity":self.tree.boot_identity,
        });
        if let Ok(snapshot) = &snapshot {
            status["holder"] = snapshot["holder"].clone();
        }
        // Recovery is supplementary to the service status. Unknown counts
        // must never be presented as zero holds or successful recovery.
        let (Ok(snapshot), Ok(last)) = (snapshot, last) else {
            let reason = "recovery_status_unavailable";
            status["reason"] = reason.into();
            status["message"] = recovery_line(reason).into();
            return status;
        };
        let field = |key: &str| {
            last.as_ref().and_then(|r| match r.fields.get(key) {
                Some(wefton_foundation::core_error::JsonValue::String(s)) => Some(s.as_str()),
                _ => None,
            })
        };
        status["last_recovery_id"] = serde_json::json!(field("recoveryId"));
        status["session_id"] = serde_json::json!(field("sessionId"));
        status["tree_id"] = serde_json::json!(field("treeId"));
        status["counts"] = snapshot["counts"].clone();
        status["decision_counts"] = snapshot["decisionCounts"].clone();
        status["hold_count"] = snapshot["counts"]["holds"].clone();
        status
    }

    fn is_self_tree_still_registered(&self) -> Result<bool, WeftonError> {
        let trees = self.supervisor.list_registered_trees(&self.tree.scope)?;
        Ok(trees.iter().any(|t| {
            t.tree_id == self.tree.tree_id
                && t.lifecycle_claim_ref == self.tree.lifecycle_claim_ref
                && t.owner_epoch == self.tree.owner_epoch
                && t.root_pid == self.tree.root_pid
                && t.root_start_identity == self.tree.root_start_identity
                && t.work_identity_ref == self.tree.work_identity_ref
        }))
    }

    /// Attempt to deregister the server's own tree.
    ///
    /// On error, reconciles against the durable store and returns `Err((err, ownership_intact))`:
    /// `ownership_intact == true` only when our exact tree is confirmed STILL registered (so the
    /// server may stay up for retry); `ownership_intact == false` when the row is already gone
    /// (e.g. lock-release error after delete commit) or ownership cannot be confirmed, signaling
    /// the server to fail closed and shut down.
    fn deregister_self_checked(&self) -> Result<(), (WeftonError, bool)> {
        if !self.tree_registered.load(Ordering::SeqCst) {
            return Ok(());
        }
        match self.supervisor.deregister_tree(&self.tree) {
            Ok(_) => {
                self.tree_registered.store(false, Ordering::SeqCst);
                Ok(())
            }
            Err(err) => match self.is_self_tree_still_registered() {
                Ok(true) => Err((err, true)),
                Ok(false) => {
                    self.tree_registered.store(false, Ordering::SeqCst);
                    Err((err, false))
                }
                Err(_) => Err((err, false)),
            },
        }
    }

    /// One-time, inode-verified socket removal so exiting servers can never unlink a successor's
    /// live socket and I/O errors (e.g. read-only socket directory) are surfaced rather than masked.
    fn unlink_owned_socket(&self) -> Result<(), WeftonError> {
        if self.socket_unlinked.load(Ordering::SeqCst) {
            return Ok(());
        }
        let _lock = socket_lock(self.socket.parent().expect("socket directory"))?;
        let meta = match fs::symlink_metadata(&self.socket) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                self.socket_unlinked.store(true, Ordering::SeqCst);
                return Ok(());
            }
            Err(e) => {
                return Err(refusal(
                    ErrorCode::IoError,
                    &format!("failed to inspect host-service socket during cleanup: {e}"),
                    &format!("清理期間無法檢查主機服務通訊端：{e}"),
                    "host_service_socket_cleanup_failed",
                ));
            }
        };
        if !meta.file_type().is_socket()
            || meta.dev() != self.socket_dev
            || meta.ino() != self.socket_ino
        {
            // A successor server replaced the path; disarm without touching the new socket.
            self.socket_unlinked.store(true, Ordering::SeqCst);
            return Ok(());
        }
        match fs::remove_file(&self.socket) {
            Ok(()) => {
                self.socket_unlinked.store(true, Ordering::SeqCst);
                Ok(())
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                self.socket_unlinked.store(true, Ordering::SeqCst);
                Ok(())
            }
            Err(e) => Err(refusal(
                ErrorCode::IoError,
                &format!("failed to unlink host-service socket: {e}"),
                &format!("無法移除主機服務通訊端：{e}"),
                "host_service_socket_cleanup_failed",
            )),
        }
    }

    fn release_self_claim(&self) -> Result<(), WeftonError> {
        if self.claim_released.load(Ordering::SeqCst) {
            return Ok(());
        }
        let release = LifecycleClaimReleaseRequest {
            interface_revision: self.claim.interface_revision.clone(),
            schema_version: self.claim.schema_version,
            request_id: format!("host-svc-rel:{}", self.claim.claim_ref),
            scope: self.claim.scope.clone(),
            reason_code: "host_service_exit".into(),
            operation_id: format!("host-svc-rel:{}", self.claim.claim_ref),
            requester_identity: self.claim.owner_identity.clone(),
            deadline: PlatformDeadline {
                operation_id: format!("host-svc-rel:{}", self.claim.claim_ref),
                phase: "release".into(),
                remaining_ms: 5_000,
                absolute_not_after_utc: None,
                clock_evidence: live_clock_evidence(self.clock.as_ref()),
            },
            data_dir_identity: self.claim.data_dir_identity.clone(),
            owner_identity: self.claim.owner_identity.clone(),
            owner_epoch: self.claim.owner_epoch,
            fencing_revision: self.claim.fencing_revision,
            resource_identity: self.claim.resource_identity.clone(),
            claim_ref: self.claim.claim_ref.clone(),
        };
        let res = self.supervisor.release_claim(&release)?;
        if res.status != LifecycleClaimStatus::Released {
            return Err(refusal(
                ErrorCode::Conflict,
                "host-service lifecycle claim release unconfirmed",
                "主機服務生命週期宣告釋放未確認",
                "lifecycle_claim_release_unconfirmed",
            ));
        }
        self.claim_released.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn cleanup(&self) -> Result<(), WeftonError> {
        let sock_res = self.unlink_owned_socket();
        let dereg_res = self.deregister_self_checked().map_err(|(err, _)| err);
        let claim_res = if !self.tree_registered.load(Ordering::SeqCst) {
            self.release_self_claim()
        } else {
            Ok(())
        };
        dereg_res?;
        claim_res?;
        sock_res
    }
}

impl Drop for ServerOwnership {
    fn drop(&mut self) {
        let _ = self.cleanup();
    }
}

// Projects share a socket name even though their lifecycle claims are independent.
fn socket_lock(dir: &Path) -> Result<fs::File, WeftonError> {
    let file = fs::File::open(dir).map_err(|_| {
        refusal(
            ErrorCode::IoError,
            "cannot open socket directory",
            "無法開啟通訊端目錄",
            "host_service_socket_dir_failed",
        )
    })?;
    file.try_lock().map_err(|_| {
        refusal(
            ErrorCode::Conflict,
            "host-service socket is busy",
            "主機服務通訊端忙碌中",
            "host_service_already_running",
        )
    })?;
    Ok(file)
}

struct ReadyMarker<'a> {
    destination: &'a Path,
    file: tempfile::NamedTempFile,
}

impl<'a> ReadyMarker<'a> {
    fn prepare(destination: &'a Path, pid: u32) -> io::Result<Self> {
        Self::check_destination(destination)?;
        let parent = destination
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut file = tempfile::Builder::new()
            .prefix(".host-ready-")
            .tempfile_in(parent)?;
        writeln!(file, "{pid}")?;
        Ok(Self { destination, file })
    }

    fn check_destination(path: &Path) -> io::Result<()> {
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            _ => Err(io::ErrorKind::InvalidInput.into()),
        }
    }

    fn publish(self) -> io::Result<()> {
        Self::check_destination(self.destination)?;
        self.file
            .persist(self.destination)
            .map(|_| ())
            .map_err(|error| error.error)
    }
}

fn ready_marker_error(error: io::Error) -> WeftonError {
    refusal(
        ErrorCode::IoError,
        &format!("failed to write host-service ready file: {error}"),
        &format!("無法寫入主機服務就緒檔案：{error}"),
        "host_service_ready_file_failed",
    )
}

/// A refused `bind`, with the `/proc` note inside each language half when the
/// address went through the open folder, so the `en / zh` shape keeps exactly
/// one separator.
fn bind_failure(via_proc: bool, error: &io::Error) -> WeftonError {
    let (en, zh) = if via_proc {
        (
            format!(
                "failed to bind host-service socket: {error}; {}",
                super::PROC_ADDRESS_NOTE.0
            ),
            format!(
                "無法繫結主機服務通訊端：{error}；{}",
                super::PROC_ADDRESS_NOTE.1
            ),
        )
    } else {
        (
            format!("failed to bind host-service socket: {error}"),
            format!("無法繫結主機服務通訊端：{error}"),
        )
    };
    refusal(ErrorCode::IoError, &en, &zh, "host_service_bind_failed")
}

fn bind_socket(data_dir: &Path) -> Result<(UnixListener, PathBuf, u64, u64), WeftonError> {
    let dir = ensure_secure_socket_dir(data_dir)?;
    let _lock = socket_lock(&dir)?;
    let path = dir.join(SOCKET_FILE_NAME);
    if let Ok(meta) = fs::symlink_metadata(&path) {
        if meta.file_type().is_symlink() || !meta.file_type().is_socket() {
            return Err(refusal(
                ErrorCode::Forbidden,
                "existing host-service socket path is not a regular socket",
                "既有的主機服務通訊端路徑不是一般通訊端",
                "host_service_symlink_refused",
            ));
        }
        if !matches!(super::protocol::connect(&path), Err(e) if e.kind() == io::ErrorKind::ConnectionRefused)
        {
            return Err(refusal(
                ErrorCode::Conflict,
                "host-service is already running for this data directory",
                "此資料目錄的主機服務已在執行中",
                "host_service_already_running",
            ));
        }
        #[cfg(test)]
        if let Some(hook) = tests::BEFORE_REMOVE.take() {
            hook();
        }
        fs::remove_file(&path).map_err(|e| {
            refusal(
                ErrorCode::IoError,
                &format!("failed to remove stale host-service socket: {e}"),
                &format!("無法移除過期的主機服務通訊端：{e}"),
                "host_service_stale_socket_remove_failed",
            )
        })?;
    }
    let (folder, address) = super::socket_address(&path).map_err(|e| {
        refusal(
            ErrorCode::IoError,
            &format!("failed to bind host-service socket: {e}"),
            &format!("無法繫結主機服務通訊端：{e}"),
            "host_service_bind_failed",
        )
    })?;
    let via_proc = folder.is_some();
    let listener = UnixListener::bind(&address).map_err(|e| bind_failure(via_proc, &e))?;
    let _keep_folder = folder;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).map_err(|e| {
        let _ = fs::remove_file(&path);
        refusal(
            ErrorCode::IoError,
            &format!("failed to set host-service socket permissions: {e}"),
            &format!("無法設定主機服務通訊端權限：{e}"),
            "host_service_socket_perms_failed",
        )
    })?;
    listener.set_nonblocking(true).map_err(|e| {
        let _ = fs::remove_file(&path);
        refusal(
            ErrorCode::IoError,
            &format!("failed to configure nonblocking listener: {e}"),
            &format!("無法設定非阻塞監聽器：{e}"),
            "host_service_bind_failed",
        )
    })?;
    let bound_meta = fs::symlink_metadata(&path).map_err(|e| {
        let _ = fs::remove_file(&path);
        refusal(
            ErrorCode::IoError,
            &format!("failed to inspect bound host-service socket: {e}"),
            &format!("無法檢查已繫結的主機服務通訊端：{e}"),
            "host_service_bind_failed",
        )
    })?;
    Ok((listener, path, bound_meta.dev(), bound_meta.ino()))
}

pub(super) fn verify_project_exists(
    state: &StateInputs,
    project_id: &str,
) -> Result<(), WeftonError> {
    if project_id.is_empty() {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "host-service requires a non-empty --project",
            "host-service 需要非空的 --project",
            "host_service_project_invalid",
        ));
    }
    if state.state.store().get("projects", project_id)?.is_none() {
        return Err(refusal(
            ErrorCode::NotFound,
            &format!("project not found in data directory: {project_id}"),
            &format!("在資料目錄中找不到專案：{project_id}"),
            "host_service_project_not_found",
        ));
    }
    Ok(())
}

pub fn serve(
    state: &StateInputs,
    execution: &ExecutionInputs,
    handles: &Arc<ServiceHandles>,
    options: ServeOptions,
) -> Result<(), WeftonError> {
    serve_at_revision(state, execution, handles, options, None, || {})
}

pub(crate) fn serve_at_revision(
    state: &StateInputs,
    execution: &ExecutionInputs,
    handles: &Arc<ServiceHandles>,
    options: ServeOptions,
    expected_stop: Option<u64>,
    after_recovery: impl FnOnce(),
) -> Result<(), WeftonError> {
    verify_project_exists(state, &options.project_id)?;
    let parent_dead = Arc::new(AtomicBool::new(false));
    if let Some(binding) = &options.parent_binding {
        if !parent_alive(binding, execution) {
            return Err(refusal(
                ErrorCode::Conflict,
                "host-service supervisor parent exited before startup",
                "主機服務監管父程序已於啟動前結束",
                "host_service_parent_exited",
            ));
        }
        if binding.exit_on_stdin_eof {
            spawn_stdin_eof_watcher(options.shutdown.clone(), parent_dead.clone());
        }
    }

    let (sup, ledger) = build_supervisor(state, execution, handles);
    let base_scope = execution.platform_scope.clone();
    let project_scope = PlatformScope {
        project_id: Some(options.project_id.clone()),
        ..base_scope.clone()
    };
    let expected_stop = match expected_stop {
        Some(revision) => revision,
        None => sup.stop_intent_revision(&project_scope)?,
    };
    let boot = execution.clock.boot_identity()?;
    let pid = execution.runner_host.self_pid()?;
    let root_start_identity = execution
        .runner_host
        .owner_start_identity(pid)?
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            refusal(
                ErrorCode::IntegrityFailure,
                "host-service kernel process start identity unavailable",
                "無法取得主機服務核心處理程序啟動識別",
                "host_service_start_identity_missing",
            )
        })?;

    let resource = format!("host-service:{}", options.project_id);
    let expected_rev = sup.current_claim_epoch(&project_scope, &resource)?;
    let owner_epoch = expected_rev.saturating_add(1);
    let op_id = format!("host-service-serve:{}:{pid}", options.project_id);
    let claim_res = sup.acquire_host_claim(
        &LifecycleClaimAcquireRequest {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: op_id.clone(),
            scope: project_scope.clone(),
            reason_code: "host_service_serve".into(),
            operation_id: op_id.clone(),
            requester_identity: format!("host-service:{pid}"),
            deadline: PlatformDeadline {
                operation_id: op_id,
                phase: "acquire".into(),
                remaining_ms: 5_000,
                absolute_not_after_utc: None,
                clock_evidence: live_clock_evidence(execution.clock.as_ref()),
            },
            data_dir_identity: project_scope.data_dir_identity.clone(),
            owner_identity: format!("host-service:{pid}"),
            owner_epoch,
            expected_fencing_revision: expected_rev,
            resource_identity: resource,
        },
        pid,
        &root_start_identity,
    )?;
    let claim = match (claim_res.status, claim_res.claim) {
        (LifecycleClaimStatus::Acquired, Some(claim)) => claim,
        (LifecycleClaimStatus::Busy, _) => {
            return Err(refusal(
                ErrorCode::Conflict,
                "host-service lifecycle claim is already held",
                "主機服務生命週期宣告已被持有",
                "host_service_already_running",
            ));
        }
        _ => {
            return Err(refusal(
                ErrorCode::Conflict,
                "host-service lifecycle claim could not be acquired",
                "無法取得主機服務生命週期宣告",
                "lifecycle_claim_unconfirmed",
            ));
        }
    };

    let supervision_ref = format!("host-service:{}:{boot}:{pid}", options.project_id);
    let now = execution.clock.now();
    let tree = ProcessTreeIdentity {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: format!("host-svc-tree:{}:{pid}", options.project_id),
        scope: project_scope.clone(),
        reason_code: "host_service_serve".into(),
        tree_id: format!("host-service:{}", options.project_id),
        work_identity_ref: format!("host-service:{}:{pid}", options.project_id),
        owner_epoch: claim.owner_epoch,
        boot_identity: boot.clone(),
        root_pid: pid,
        root_start_identity,
        supervision_ref: supervision_ref.clone(),
        supervision_mechanism: SupervisionMechanism::ProcessGroup,
        assignment_status: AssignmentStatus::NotApplicable,
        mechanism_evidence_ref: supervision_ref,
        lifecycle_claim_ref: claim.claim_ref.clone(),
        backend_invocation_id: format!("host-service:{pid}"),
        launch_version_ref: format!("protocol-v{PROTOCOL_VERSION}"),
        created_at: now,
        last_verified_at: now,
    };
    let (listener, sock_path, socket_dev, socket_ino) = bind_socket(&state.data_dir)?;
    let ownership = ServerOwnership {
        state: state.state.clone(),
        project_id: options.project_id.clone(),
        supervisor: sup.clone(),
        clock: execution.clock.clone(),
        claim,
        tree: tree.clone(),
        socket: sock_path,
        socket_dev,
        socket_ino,
        socket_unlinked: AtomicBool::new(false),
        tree_registered: AtomicBool::new(false),
        claim_released: AtomicBool::new(false),
    };
    let reg = sup.register_tree(&tree)?;
    if reg.status != TreeRegistrationStatus::Registered {
        drop(listener);
        let _ = ownership.cleanup();
        return Err(refusal(
            ErrorCode::Conflict,
            "host-service tree registration unconfirmed",
            "主機服務處理程序樹註冊未確認",
            "lifecycle_tree_registration_unconfirmed",
        ));
    }
    ownership.tree_registered.store(true, Ordering::SeqCst);

    if let Some(binding) = &options.parent_binding
        && (parent_dead.load(Ordering::SeqCst) || !parent_alive(binding, execution))
    {
        drop(listener);
        let _ = ownership.cleanup();
        return Err(refusal(
            ErrorCode::Conflict,
            "host-service supervisor parent exited before readiness",
            "主機服務監管父程序已於就緒前結束",
            "host_service_parent_exited",
        ));
    }

    let stopped = supervisor::is_stop_intent_active(&sup, &project_scope)?;
    let recover = || {
        let _cleanup = state
            .state
            .project_store(&options.project_id)?
            .begin_host_work(
                wefton_state_ports::host_work::WorkKind::Cleanup,
                "host-service-startup-recovery",
            )?;
        let result = crate::commands::session::restart::recover(
            state,
            execution,
            handles,
            &sup,
            &project_scope,
            None,
            crate::commands::session::restart::Mode::Startup,
        );
        after_recovery();
        result.map(|_| ())
    };
    // Prepare the complete marker before clearing a stop intent. Its final
    // destination becomes visible only after startup recovery.
    let mut marker = None;
    let mut prepare_marker = || {
        marker = options
            .ready_file
            .as_deref()
            .map(|path| ReadyMarker::prepare(path, pid))
            .transpose()
            .map_err(ready_marker_error)?;
        Ok(())
    };
    let expected_stop = if stopped {
        supervisor::publish_service_ready(
            &sup,
            &project_scope,
            expected_stop,
            options.resume_stop_intent,
            prepare_marker,
        )?
    } else {
        prepare_marker()?;
        expected_stop
    };
    let ready = recover().and_then(|()| {
        supervisor::publish_service_ready(&sup, &project_scope, expected_stop, false, || {
            if let Some(marker) = marker {
                marker.publish().map_err(ready_marker_error)?;
            }
            Ok(())
        })
    });
    if let Err(mut error) = ready {
        if stopped
            && let Err(restore) =
                supervisor::restore_stop_after_start_failure(&sup, &project_scope, expected_stop)
        {
            error.details.insert(
                "stop_intent_error".into(),
                wefton_foundation::core_error::JsonValue::String(restore.message),
            );
        }
        return Err(error);
    }

    let mut last_activity = Instant::now();
    let mut exit_drain = None;
    while !options.shutdown.load(Ordering::SeqCst) {
        if let Some(binding) = &options.parent_binding
            && (parent_dead.load(Ordering::SeqCst) || !parent_alive(binding, execution))
        {
            options.shutdown.store(true, Ordering::SeqCst);
            break;
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                last_activity = Instant::now();
                let conn_deadline =
                    Instant::now() + Duration::from_millis(DEFAULT_CLIENT_TIMEOUT_MS);
                let stop_requested = handle_connection(
                    &mut stream,
                    &sup,
                    &ledger,
                    &base_scope,
                    pid,
                    &boot,
                    &ownership,
                    &mut exit_drain,
                    FrameBudget {
                        deadline: conn_deadline,
                        shutdown: Some(&options.shutdown),
                    },
                );
                if stop_requested {
                    options.shutdown.store(true, Ordering::SeqCst);
                    break;
                }
                exit_drain = None;
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                if let Some(idle) = options.idle_timeout
                    && last_activity.elapsed() >= idle
                    && let Ok(Some(drain)) = sup.close_work_admission(&project_scope, true)
                {
                    exit_drain = Some(drain);
                    break;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(_) => {
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }
    drop(listener);
    let result = ownership.cleanup();
    drop(exit_drain);
    result
}

#[allow(clippy::too_many_arguments)]
fn handle_connection(
    stream: &mut UnixStream,
    supervisor: &Supervisor,
    ledger: &RelaunchLedger,
    base_scope: &PlatformScope,
    server_pid: u32,
    boot_identity: &str,
    ownership: &ServerOwnership,
    stop_drain: &mut Option<Box<dyn wefton_state_ports::host_work::WorkDrain>>,
    budget: FrameBudget<'_>,
) -> bool {
    let _ = stream.set_nonblocking(false);
    if let Err(err) = verify_peer_same_uid(stream) {
        let wire = error_to_wire(&err);
        let _ = budget.write(stream, &encode_response(&wire));
        return false;
    }
    let raw = match budget.read(stream) {
        Ok(raw) => raw,
        Err(err) => {
            let wire = error_to_wire(&err);
            let _ = budget.write(stream, &encode_response(&wire));
            return false;
        }
    };
    let request: WireRequest = match serde_json::from_slice(&raw) {
        Ok(req) => req,
        Err(_) => {
            let wire = error_to_wire(&refusal(
                ErrorCode::InvalidInput,
                "malformed host-service JSON request",
                "格式錯誤的主機服務 JSON 請求",
                "host_service_request_invalid",
            ));
            let _ = budget.write(stream, &encode_response(&wire));
            return false;
        }
    };
    if let Some(req_project) = request.project_id()
        && req_project != ownership.project_id
    {
        let wire = error_to_wire(&refusal(
            ErrorCode::Forbidden,
            "request project does not match running host-service project",
            "請求的專案與執行中的主機服務專案不相符",
            "host_service_project_mismatch",
        ));
        let _ = budget.write(stream, &encode_response(&wire));
        return false;
    }

    let is_stop = matches!(request, WireRequest::Stop { .. });
    let query = wire_to_query(request);
    if budget.remaining().is_err() {
        return false;
    }
    let eval = thin_client::evaluate_query_for_server(
        supervisor,
        ledger,
        base_scope,
        server_pid,
        boot_identity,
        &query,
        is_stop.then_some(ownership.tree.tree_id.as_str()),
        stop_drain,
    );
    let (mut wire_response, should_stop) = match eval {
        Ok(resp @ HostServiceResponse::Stopped { .. }) => {
            match ownership.deregister_self_checked() {
                Ok(()) => (response_to_wire(resp), true),
                Err((err, true)) => (error_to_wire(&err), false),
                Err((err, false)) => (error_to_wire(&err), true),
            }
        }
        Ok(resp) => (response_to_wire(resp), false),
        Err(err) => {
            let stop_completed = err.details.get("stop_completed")
                == Some(&wefton_foundation::core_error::JsonValue::Bool(true));
            (error_to_wire(&err), is_stop && stop_completed)
        }
    };
    if let super::protocol::WireResponse::Status { recovery, .. } = &mut wire_response {
        *recovery = ownership.recovery_status();
    }
    let response_budget = if is_stop {
        FrameBudget {
            deadline: Instant::now() + Duration::from_millis(DEFAULT_CLIENT_TIMEOUT_MS),
            shutdown: budget.shutdown,
        }
    } else {
        budget
    };
    let _ = response_budget.write(stream, &encode_response(&wire_response));
    should_stop
}

#[cfg(test)]
#[path = "host_service_ipc_tests.rs"]
mod tests;
