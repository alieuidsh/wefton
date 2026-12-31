use serde::Serialize;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::platform_records::{
    ClockEvidence, PlatformDeadline, interface_revision, schema_version,
};
use wefton_contracts::platform_recovery_records::{RelaunchAdmissionStatus, RelaunchAttemptRecord};
use wefton_contracts::platform_tree_records::{LifecycleClaim, LifecycleClaimStatus};
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::compose::ExecutionInputs;
use wefton_feature_ports::compose::ServiceHandles;
use wefton_feature_ports::lifecycle::{
    LifecycleClaimAcquireRequest, LifecycleClaimReleaseRequest, LifecycleService,
};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_lifecycle::relaunch_ledger::RelaunchPolicy;
use wefton_lifecycle::supervisor::{self, Supervisor};
use wefton_state_ports::compose::StateInputs;

use super::protocol::ensure_secure_socket_dir;
use super::server::verify_project_exists;
use super::{build_supervisor, refusal};

#[derive(Debug, Clone, Serialize)]
pub struct SuperviseSummary {
    pub project_id: String,
    pub launches: u32,
    pub relaunches_admitted: u32,
    pub final_outcome: String,
}

pub struct SuperviseOptions<'a> {
    pub exe: &'a Path,
    pub project_id: &'a str,
    pub policy: &'a RelaunchPolicy,
    pub idle_ms: Option<u64>,
    pub ready_file: Option<&'a Path>,
}

fn live_clock_evidence(clock: &dyn ClockPort) -> ClockEvidence {
    clock
        .paired_sample()
        .map(|sample| sample.evidence)
        .unwrap_or(ClockEvidence::Unconfirmed)
}

struct SupervisorClaimGuard {
    supervisor: Supervisor,
    clock: Arc<dyn ClockPort>,
    claim: LifecycleClaim,
    released: AtomicBool,
}

impl SupervisorClaimGuard {
    fn release(&self) -> Result<(), WeftonError> {
        if self.released.load(Ordering::SeqCst) {
            return Ok(());
        }
        let req = LifecycleClaimReleaseRequest {
            interface_revision: self.claim.interface_revision.clone(),
            schema_version: self.claim.schema_version,
            request_id: format!("sup-rel:{}", self.claim.claim_ref),
            scope: self.claim.scope.clone(),
            reason_code: "host_service_supervise_exit".into(),
            operation_id: format!("sup-rel:{}", self.claim.claim_ref),
            requester_identity: self.claim.owner_identity.clone(),
            deadline: PlatformDeadline {
                operation_id: format!("sup-rel:{}", self.claim.claim_ref),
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
        let res = self.supervisor.release_claim(&req)?;
        if res.status != LifecycleClaimStatus::Released {
            return Err(refusal(
                ErrorCode::Conflict,
                "supervisor lifecycle claim release unconfirmed",
                "監管程序生命週期宣告釋放未確認",
                "lifecycle_claim_release_unconfirmed",
            ));
        }
        self.released.store(true, Ordering::SeqCst);
        Ok(())
    }
}

impl Drop for SupervisorClaimGuard {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

struct SupervisedChildGuard {
    child: Option<Child>,
    _stdin_keepalive: Option<ChildStdin>,
    temp_ready: Option<PathBuf>,
}

impl SupervisedChildGuard {
    fn child_mut(&mut self) -> &mut Child {
        self.child.as_mut().expect("supervised child present")
    }
    fn disarm(&mut self) {
        self.child = None;
        self._stdin_keepalive = None;
        if let Some(path) = self.temp_ready.take() {
            let _ = fs::remove_file(path);
        }
    }
}

impl Drop for SupervisedChildGuard {
    fn drop(&mut self) {
        self._stdin_keepalive = None;
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(path) = self.temp_ready.take() {
            let _ = fs::remove_file(path);
        }
    }
}

fn marker_id(path: &Path) -> Option<(u64, u64)> {
    let meta = fs::symlink_metadata(path).ok()?;
    meta.is_file().then(|| (meta.dev(), meta.ino()))
}

fn child_signalled_ready(ready_path: &Path, child_pid: u32, previous: Option<(u64, u64)>) -> bool {
    let current = marker_id(ready_path);
    if current.is_none() || current == previous {
        return false;
    }
    fs::read_to_string(ready_path)
        .ok()
        .and_then(|text| text.trim().parse::<u32>().ok())
        == Some(child_pid)
}

pub fn supervise_child(
    state: &StateInputs,
    execution: &ExecutionInputs,
    handles: &Arc<ServiceHandles>,
    options: SuperviseOptions<'_>,
) -> Result<SuperviseSummary, WeftonError> {
    let SuperviseOptions {
        exe,
        project_id,
        policy,
        idle_ms,
        ready_file,
    } = options;
    verify_project_exists(state, project_id)?;
    let (sup, _) = build_supervisor(state, execution, handles);
    let mut scope = execution.platform_scope.clone();
    scope.project_id = Some(project_id.to_owned());
    let mut expected_stop = sup.stop_intent_revision(&scope)?;
    let boot = execution.clock.boot_identity()?;
    let pid = execution.runner_host.self_pid()?;
    let parent_start_identity = execution
        .runner_host
        .owner_start_identity(pid)?
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            refusal(
                ErrorCode::IntegrityFailure,
                "supervisor kernel process start identity unavailable",
                "無法取得監管程序核心處理程序啟動識別",
                "host_service_start_identity_missing",
            )
        })?;

    // Acquire a real held lifecycle claim for this supervisor loop before launching any child.
    let resource = format!("host-service-supervisor:{project_id}");
    let expected_rev = sup.current_claim_epoch(&scope, &resource)?;
    let owner_epoch = expected_rev.saturating_add(1);
    let op_id = format!("host-service-supervise:{project_id}:{pid}");
    let claim_res = sup.acquire_host_claim(
        &LifecycleClaimAcquireRequest {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: op_id.clone(),
            scope: scope.clone(),
            reason_code: "host_service_supervise".into(),
            operation_id: op_id.clone(),
            requester_identity: format!("host-service-supervisor:{pid}"),
            deadline: PlatformDeadline {
                operation_id: op_id,
                phase: "acquire".into(),
                remaining_ms: 5_000,
                absolute_not_after_utc: None,
                clock_evidence: live_clock_evidence(execution.clock.as_ref()),
            },
            data_dir_identity: scope.data_dir_identity.clone(),
            owner_identity: format!("host-service-supervisor:{pid}"),
            owner_epoch,
            expected_fencing_revision: expected_rev,
            resource_identity: resource,
        },
        pid,
        &parent_start_identity,
    )?;
    let claim = match (claim_res.status, claim_res.claim) {
        (LifecycleClaimStatus::Acquired, Some(claim)) => claim,
        (LifecycleClaimStatus::Busy, _) => {
            return Err(refusal(
                ErrorCode::Conflict,
                "host-service supervisor claim is already held for this project",
                "此專案的主機服務監管程序宣告已被持有",
                "host_service_supervisor_already_running",
            ));
        }
        _ => {
            return Err(refusal(
                ErrorCode::Conflict,
                "host-service supervisor claim could not be acquired",
                "無法取得主機服務監管程序宣告",
                "lifecycle_claim_unconfirmed",
            ));
        }
    };
    let guard = SupervisorClaimGuard {
        supervisor: sup.clone(),
        clock: execution.clock.clone(),
        claim,
        released: AtomicBool::new(false),
    };

    let sock_dir = ensure_secure_socket_dir(&state.data_dir)?;
    let mut launches = 0u32;
    let mut relaunches_admitted = 0u32;
    let summary = loop {
        launches += 1;
        let (effective_ready, temp_ready) = match ready_file {
            Some(user_ready) => (user_ready.to_path_buf(), None),
            None => {
                let path = sock_dir.join(format!(".sup-ready-{pid}-{owner_epoch}-{launches}.pid"));
                if path.try_exists().unwrap_or(true) {
                    return Err(refusal(
                        ErrorCode::Conflict,
                        "ready marker already exists",
                        "就緒標記已存在",
                        "host_service_ready_file_failed",
                    ));
                }
                (path.clone(), Some(path))
            }
        };

        let previous = marker_id(&effective_ready);
        let mut cmd = Command::new(exe);
        cmd.args([
            "host-service",
            "serve",
            "--project",
            project_id,
            "--data-dir",
        ]);
        cmd.arg(&state.data_dir);
        cmd.args([
            "--expected-stop-revision",
            &expected_stop.to_string(),
            "--parent-pid",
            &pid.to_string(),
            "--parent-start-identity",
            &parent_start_identity,
            "--parent-eof-stdin",
        ]);
        if launches == 1 {
            cmd.arg("--resume-stop-intent");
        }
        if let Some(ms) = idle_ms {
            cmd.args(["--idle-ms", &ms.to_string()]);
        }
        cmd.arg("--ready-file").arg(&effective_ready);
        cmd.stdin(Stdio::piped());

        let mut spawned = cmd.spawn().map_err(|e| {
            refusal(
                ErrorCode::IoError,
                &format!("failed to spawn host-service child: {e}"),
                &format!("無法啟動主機服務子程序：{e}"),
                "host_service_spawn_failed",
            )
        })?;
        let child_pid = spawned.id();
        let stdin_keepalive = spawned.stdin.take();
        let mut child_guard = SupervisedChildGuard {
            child: Some(spawned),
            _stdin_keepalive: stdin_keepalive,
            temp_ready,
        };

        let mut became_ready = false;
        let status = loop {
            if !became_ready && child_signalled_ready(&effective_ready, child_pid, previous) {
                became_ready = true;
            }
            match child_guard.child_mut().try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => std::thread::sleep(Duration::from_millis(15)),
                Err(e) => {
                    return Err(refusal(
                        ErrorCode::IoError,
                        &format!("failed while waiting for host-service child: {e}"),
                        &format!("等待主機服務子程序時失敗：{e}"),
                        "host_service_wait_failed",
                    ));
                }
            }
        };
        if !became_ready && child_signalled_ready(&effective_ready, child_pid, previous) {
            became_ready = true;
        }
        child_guard.disarm();

        if status.success() {
            break SuperviseSummary {
                project_id: project_id.to_owned(),
                launches,
                relaunches_admitted,
                final_outcome: "clean_exit".into(),
            };
        }

        // Refuse to spend restart budget or mutate project stop-intent when child startup failed
        // before reaching readiness (e.g. conflicting standalone serve already holds the claim).
        if !became_ready {
            guard.release()?;
            return Err(refusal(
                ErrorCode::Conflict,
                "host-service child failed before reaching readiness",
                "主機服務子程序在就緒前啟動失敗",
                "host_service_startup_refused",
            ));
        }

        if policy.spacing_ms > 0 {
            std::thread::sleep(Duration::from_millis(policy.spacing_ms));
        }
        let attempt_id = format!(
            "relaunch:{project_id}:{}:{launches}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis())
        );
        let record = RelaunchAttemptRecord {
            interface_revision: interface_revision(),
            schema_version: schema_version(),
            request_id: attempt_id.clone(),
            scope: scope.clone(),
            reason_code: "child_crash".into(),
            attempt_id,
            started_at_utc: execution.clock.now(),
            boot_identity: boot.clone(),
            owner_epoch: guard.claim.owner_epoch,
            admission_status: RelaunchAdmissionStatus::Unconfirmed,
            ledger_revision: 0,
        };
        expected_stop = sup.stop_intent_revision(&scope)?;
        let decision = supervisor::admit_relaunch_with_policy(&sup, policy, &record, &guard.claim)?;
        match decision.status {
            RelaunchAdmissionStatus::Admitted => {
                relaunches_admitted += 1;
            }
            other => {
                break SuperviseSummary {
                    project_id: project_id.to_owned(),
                    launches,
                    relaunches_admitted,
                    final_outcome: format!("relaunch_stopped:{other:?}"),
                };
            }
        }
    };
    guard.release()?;
    Ok(summary)
}
