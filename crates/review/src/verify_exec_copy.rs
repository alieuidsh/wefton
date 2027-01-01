use super::*;
use std::mem::ManuallyDrop;
use wefton_state_ports::filesystem::{
    DisposableCopy, disposable_copy_path, release_disposable_copy,
};

static LIVE_COPIES: std::sync::Mutex<std::collections::BTreeSet<PathBuf>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

fn live_copies() -> std::sync::MutexGuard<'static, std::collections::BTreeSet<PathBuf>> {
    LIVE_COPIES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(super) struct CopyHold {
    ledger: Option<std::sync::Arc<dyn crate::verify_copy_holds::CopyHoldLedger>>,
    cancel_ref: Option<String>,
    held: Vec<(ManuallyDrop<DisposableCopy>, &'static str)>,
}

impl CopyHold {
    pub(super) fn new(
        ledger: Option<std::sync::Arc<dyn crate::verify_copy_holds::CopyHoldLedger>>,
        cancel_ref: Option<String>,
    ) -> Self {
        Self {
            ledger,
            cancel_ref,
            held: Vec::new(),
        }
    }
    fn hold_record(
        &self,
        copy: &DisposableCopy,
        reason: &str,
    ) -> crate::verify_copy_holds::CopyHoldRecord {
        crate::verify_copy_holds::CopyHoldRecord::new(
            disposable_copy_path(copy).to_path_buf(),
            reason,
            self.cancel_ref.clone(),
        )
    }
    fn open(&self, executor: &CheckExecutor, copy: &DisposableCopy) -> Result<(), WeftonError> {
        live_copies().insert(disposable_copy_path(copy).to_path_buf());
        let Some(ledger) = &self.ledger else {
            return Ok(());
        };
        let identity = executor
            .copy_identity(disposable_copy_path(copy))?
            .ok_or_else(|| invalid("disposable copy identity unavailable"))?;
        ledger.record(
            &self
                .hold_record(copy, crate::verify_copy_holds::REASON_ALLOCATED)
                .with_identity(crate::verify_copy_holds::CopyIdentity::from_entry(
                    &identity,
                )),
        )
    }
    fn mark_running(&self, copy: &DisposableCopy) -> Result<(), WeftonError> {
        match &self.ledger {
            Some(ledger) => {
                ledger.record(&self.hold_record(copy, crate::verify_copy_holds::REASON_RUNNING))
            }
            None => Ok(()),
        }
    }
    fn keep(&mut self, copy: DisposableCopy, reason: &'static str) -> Result<(), WeftonError> {
        let recorded = match &self.ledger {
            Some(ledger) => ledger.record(&self.hold_record(&copy, reason)),
            None => Ok(()),
        };
        self.held.push((ManuallyDrop::new(copy), reason));
        recorded
    }
    fn finish(&mut self, mut copy: DisposableCopy, verified: bool) -> Result<(), WeftonError> {
        let path = disposable_copy_path(&copy).to_path_buf();
        live_copies().remove(&path);
        if !verified {
            return self.keep(copy, crate::verify_copy_holds::REASON_UNCONFIRMED);
        }
        if let Err(error) = release_disposable_copy(&mut copy) {
            let _ = self.keep(copy, crate::verify_copy_holds::REASON_RELEASE_FAILED);
            return Err(error);
        }

        if let Some(ledger) = &self.ledger {
            let _ = ledger.clear(&crate::verify_copy_holds::hold_id(&path));
        }
        Ok(())
    }
}

fn admission_refusal(detail: &str) -> WeftonError {
    wefton_err(
        ErrorCode::Unsupported,
        "sandboxed verification requires a disposable copy",
        &BTreeMap::from([
            (
                "reason".into(),
                JsonValue::String("sandbox_unavailable".into()),
            ),
            ("admission".into(), JsonValue::String(detail.into())),
        ]),
    )
}

pub(super) fn sandbox_admission(executor: &CheckExecutor) -> Result<(), WeftonError> {
    use wefton_contracts::platform_records::{BackendProbeStatus, EnforcementCapabilityLevel};
    let Some(probe) = executor._check_probe.as_ref() else {
        return Err(admission_refusal("backend_unbound"));
    };
    let capable = probe.status == BackendProbeStatus::Supported
        && !probe.capabilities.is_empty()
        && !probe
            .capabilities
            .iter()
            .any(|entry| entry.level == EnforcementCapabilityLevel::Absent);
    if capable {
        Ok(())
    } else {
        Err(admission_refusal("backend_not_capable"))
    }
}

fn cargo_setup_refusal(error: &WeftonError) -> bool {
    use wefton_feature_ports::required_checks::{
        CARGO_COMPONENT_UNAVAILABLE, CARGO_TARGET_UNAVAILABLE, CARGO_TOOLCHAIN_UNAVAILABLE, string,
    };
    error.code == ErrorCode::Unsupported
        && matches!(
            string(&error.details, "reason"),
            Some(
                CARGO_TARGET_UNAVAILABLE
                    | CARGO_TOOLCHAIN_UNAVAILABLE
                    | CARGO_COMPONENT_UNAVAILABLE
            )
        )
}

fn refused_without_launch(error: &WeftonError) -> bool {
    (error.code == ErrorCode::Unsupported
        && error.details.get("reason") == Some(&JsonValue::String("sandbox_unavailable".into())))
        || cargo_setup_refusal(error)
        || error.details.get(super::NOT_STARTED) == Some(&JsonValue::Bool(true))
}

/// The run's own terminal error, if it ended with one that is not a limit
/// stop: the processor-time stop and the late-cleanup wall hit stay limit
/// outcomes, decided by the caller.
fn setup_terminal_error(
    result: &wefton_execution_ports::isolation_backend::CheckExecutionResult,
) -> Option<&WeftonError> {
    if backend_cpu_stopped(&result.error) {
        return None;
    }
    let wall_unconfirmed = result.timed_out
        && result.error.as_ref().is_some_and(|error| {
            error.details.get("reason")
                == Some(&JsonValue::String(
                    "verification_cleanup_unconfirmed".into(),
                ))
        });
    if wall_unconfirmed {
        return None;
    }
    result.error.as_ref()
}

fn identity_hash(root: &Path, identity: &wefton_state_ports::filesystem::EntryIdentity) -> String {
    let nanos = identity
        .birth_time
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let mut digest = Sha256::new();
    digest.update(b"wefton-source-identity-v1\0");
    digest.update(root.to_string_lossy().as_bytes());
    digest.update(
        format!(
            "\0{}\0{}\0{nanos}\0{:?}",
            identity.device, identity.inode, identity.kind
        )
        .as_bytes(),
    );
    digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

impl CheckExecutor {
    pub fn reconcile_copy_holds(&self, temp_parent: &Path) -> Result<usize, WeftonError> {
        let Some(ledger) = self._holds.as_ref() else {
            return Ok(0);
        };
        let mut cleared = 0;
        for hold in ledger.pending()? {
            if hold.path.parent() != Some(temp_parent) || live_copies().contains(&hold.path) {
                continue;
            }
            // Nothing is left to remove, whatever the reason the row was kept.
            if matches!(self._filesystem.probe_path(&hold.path), Ok(None)) {
                ledger.clear(&hold.id)?;
                cleared += 1;
                continue;
            }
            if !self.hold_closed(&hold) {
                continue;
            }
            if let Ok(true) = self.remove_held_copy(temp_parent, &hold) {
                ledger.clear(&hold.id)?;
                cleared += 1;
            }
        }
        Ok(cleared)
    }

    fn ensure_hold_capacity(&self) -> Result<(), WeftonError> {
        match self._holds.as_ref() {
            Some(ledger)
                if ledger.pending()?.len() >= crate::verify_copy_holds::MAX_PENDING_HOLDS =>
            {
                Err(crate::verify_copy_holds::ledger_full())
            }
            _ => Ok(()),
        }
    }

    fn hold_closed(&self, hold: &crate::verify_copy_holds::CopyHoldRecord) -> bool {
        use crate::verify_copy_holds::{REASON_ALLOCATED, REASON_RELEASE_FAILED};
        match hold.reason.as_str() {
            REASON_ALLOCATED | REASON_RELEASE_FAILED => true,
            _ => self
                ._closure
                .as_ref()
                .is_some_and(|source| source.closure_confirmed(hold).unwrap_or(false)),
        }
    }

    fn parent_boundary(
        &self,
        parent: &Path,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> {
        use wefton_state_ports::filesystem::AcquisitionRequest;
        let pinned = self._filesystem.checked_path(parent, false)?;
        pinned.check()?;
        let identity = pinned
            .identity()
            .ok_or_else(|| invalid("temp parent identity unavailable"))?;
        self._filesystem.acquire(&AcquisitionRequest {
            registered_source: parent.to_path_buf(),
            authorized_identity: identity,
        })
    }

    fn copy_identity(
        &self,
        path: &Path,
    ) -> Result<Option<wefton_state_ports::filesystem::EntryIdentity>, WeftonError> {
        let parent = path
            .parent()
            .ok_or_else(|| invalid("disposable copy has no parent"))?;
        let name = PathBuf::from(
            path.file_name()
                .ok_or_else(|| invalid("disposable copy has no name"))?,
        );
        self.parent_boundary(parent)?.stat(&name)
    }

    fn remove_held_copy(
        &self,
        parent: &Path,
        hold: &crate::verify_copy_holds::CopyHoldRecord,
    ) -> Result<bool, WeftonError> {
        let Some(recorded) = hold.identity.as_ref() else {
            return Ok(false);
        };
        let name = PathBuf::from(
            hold.path
                .file_name()
                .ok_or_else(|| invalid("held copy has no name"))?,
        );
        let boundary = self.parent_boundary(parent)?;
        let Some(found) = boundary.stat(&name)? else {
            return Ok(true);
        };
        if &crate::verify_copy_holds::CopyIdentity::from_entry(&found) != recorded {
            return Ok(false);
        }
        match boundary.remove_tree_expect(&name, &found) {
            Err(error) if error.code == ErrorCode::Unsupported => return Ok(false),
            other => {
                other?;
            }
        }
        Ok(true)
    }
}

/// The backend stopped the run for processor time: the run could not
/// finish, like a wall clock timeout, however the cleanup went.
fn backend_cpu_stopped(error: &Option<wefton_foundation::core_error::WeftonError>) -> bool {
    use wefton_foundation::core_error::JsonValue;
    error.as_ref().is_some_and(|error| {
        error.details.get("reason") == Some(&JsonValue::String("check_cpu_exceeded".into()))
    })
}

pub(super) fn finish_sandbox_copy(
    hold: &mut CopyHold,
    copy: wefton_state_ports::filesystem::DisposableCopy,
    kind: &wefton_execution_ports::isolation_backend::CheckSandboxKind,
    run_backend: impl FnOnce(
        &Path,
    ) -> Result<
        wefton_execution_ports::isolation_backend::CheckExecutionResult,
        WeftonError,
    >,
) -> Result<wefton_execution_ports::isolation_backend::CheckExecutionResult, WeftonError> {
    let result = run_backend(wefton_state_ports::filesystem::disposable_copy_path(&copy));
    if result.as_ref().is_err_and(refused_without_launch) {
        if hold.finish(copy, true).is_err() {
            return Err(release_failed());
        }
        return result;
    }

    let verified = result
        .as_ref()
        .is_ok_and(|result| match (&result.tree, &result.closure) {
            (Some(tree), Some(close)) => {
                result.kind == *kind
                    && !tree.tree_id.is_empty()
                    && close.tree_id == tree.tree_id
                    && close.scope == tree.scope
                    && close.interface_revision == tree.interface_revision
                    && close.schema_version == tree.schema_version
                    && close.request_id == tree.request_id
                    && close.unconfirmed_scopes.is_empty()
                    && close.pending_operation_id.is_none()
                    && close.verified_scopes.contains(&tree.tree_id)
                    && matches!(
                        close.status,
                        TreeCloseStatus::VerifiedDead | TreeCloseStatus::AlreadyGone
                    )
            }
            _ => false,
        });
    if hold.finish(copy, verified).is_err() {
        return Err(release_failed());
    }
    if !verified {
        // The copy above is already held unconfirmed. A run the limits
        // already ended keeps its result: the wall or processor time was
        // hit, however slow the reaping, and the caller attributes it.
        if let Ok(observed) = result.as_ref()
            && (observed.timed_out || backend_cpu_stopped(&observed.error))
        {
            return result;
        }
        let cause = result
            .as_ref()
            .map_or_else(Some, |observed| observed.error.as_ref());
        let message = cause.map_or_else(
            || "verification cleanup unconfirmed".to_owned(),
            |error| format!("verification cleanup unconfirmed ({})", error.message),
        );
        return Err(wefton_err(
            ErrorCode::IoError,
            &message,
            &BTreeMap::from([(
                "reason".into(),
                JsonValue::String("verification_cleanup_unconfirmed".into()),
            )]),
        ));
    }
    result
}

/// One limit hit: which, how much, and which setting raises it. Without
/// an enforced budget (a host run) the definition stands alone, so its
/// own key raises it.
fn hit(kind: CheckLimitKind, value: u64, applied: Option<&AppliedCheckLimits>) -> CheckLimitHit {
    CheckLimitHit {
        kind,
        value,
        raise: applied.map_or_else(
            || wefton_execution_ports::isolation_backend::CheckLimitRaise::for_ask(kind),
            |applied| applied.raise.for_kind(kind),
        ),
        role: applied
            .map_or("worker", |applied| applied.role.as_str())
            .to_owned(),
    }
}

/// Which limit stopped the run, if one did. A wall clock timeout and the
/// backend's own processor-time stop are definitive; the kernel counters
/// prove the kernel intervened; the room the supervisor measured after the
/// end proves none was left when the command failed; a 152 (or a kill
/// without another cause) with processor time near the limit is the
/// processor limit's backstop. Nothing here reads the check's output.
#[allow(clippy::too_many_arguments)]
fn detect_limit(
    timed_out: bool,
    cpu_stopped: bool,
    cancelled: bool,
    exit_code: Option<i32>,
    signal: Option<&str>,
    facts: Option<&wefton_execution_ports::isolation_backend::CheckScopeFacts>,
    applied: Option<&AppliedCheckLimits>,
    timeout_ms: u64,
) -> Option<CheckLimitHit> {
    if cpu_stopped {
        return Some(hit(
            CheckLimitKind::Cpu,
            applied.map_or(0, |applied| applied.cpu_s),
            applied,
        ));
    }
    if timed_out {
        return Some(hit(
            CheckLimitKind::Wall,
            applied.map_or(timeout_ms, |applied| applied.wall_ms),
            applied,
        ));
    }
    // One scope holds one run, so its counters start at zero: any breach
    // count is this run's. A memory kill is read before the exit code: a
    // check in which the kernel killed anything for memory never passed,
    // even when its root survived and exited zero (the swallowed child,
    // the retry loop, the runner that ignored its dead worker). The other
    // counters stay behind the exit code: they never mean the kernel
    // killed a process.
    if facts
        .and_then(|facts| facts.oom_kill)
        .is_some_and(|oom| oom > 0)
    {
        let value = facts
            .and_then(|facts| facts.memory_max)
            .or_else(|| applied.and_then(|applied| applied.memory_bytes))
            .unwrap_or(0);
        return Some(hit(CheckLimitKind::Memory, value, applied));
    }
    // A check that exited zero finished, however hot the other counters
    // read: the exit status is the supervisor's own measurement.
    if exit_code == Some(0) {
        return None;
    }
    if facts
        .and_then(|facts| facts.pids_max_events)
        .is_some_and(|events| events > 0)
    {
        let value = facts
            .and_then(|facts| facts.pids_max)
            .or_else(|| applied.map(|applied| applied.processes))
            .unwrap_or(0);
        return Some(hit(CheckLimitKind::Processes, value, applied));
    }
    let cpu_s = applied.map(|applied| applied.cpu_s).unwrap_or(0);
    // Without the enforced number the backstop stays quiet: a guess is not
    // a limit. A cancelled run is no limit stop either: the person ended
    // it, however hot the counters read.
    if cpu_s > 0 && !cancelled {
        let cpu_near = facts
            .and_then(|facts| facts.cpu_used_usec)
            .is_some_and(|used| used >= cpu_s.saturating_mul(1_000_000) * 4 / 5);
        if signal == Some("XCPU")
            || (exit_code == Some(152) || kill_without_cause(exit_code, facts)) && cpu_near
        {
            return Some(hit(CheckLimitKind::Cpu, cpu_s, applied));
        }
    }
    // Room to write nearly gone: what the run wrote reached its room.
    // The scratch is fresh per run, so its bytes are this run's. Without
    // the enforced number, or without a measurement, the exit code
    // judges: a guess is not a limit.
    let write_bytes = applied.map(|applied| applied.write_bytes).unwrap_or(0);
    let room_gone = !cancelled
        && write_bytes > 0
        && facts
            .and_then(|facts| facts.scratch_used_bytes)
            .is_some_and(|used| used >= write_bytes - write_bytes / 10);
    if room_gone {
        return Some(hit(CheckLimitKind::Write, write_bytes, applied));
    }
    None
}

/// A kill the kernel cannot explain otherwise: 137, or no exit at all
/// with the wrapper dead and the start marker missing, with no
/// out-of-memory count, no timeout and no cancel. Only a proven zero
/// counts; an unread counter is unknown, never none.
fn kill_without_cause(
    exit_code: Option<i32>,
    facts: Option<&wefton_execution_ports::isolation_backend::CheckScopeFacts>,
) -> bool {
    (exit_code == Some(137) || exit_code.is_none())
        && facts.and_then(|facts| facts.oom_kill) == Some(0)
}

/// The limit that stopped a finished run, if one did: the kernel's word
/// outranks the wrapper's. A memory kill is unfinished however the
/// wrapper died — the start marker only speaks when no limit does.
fn stopping_limit(
    run: &wefton_execution_ports::isolation_backend::CheckExecutionResult,
    timeout_ms: u64,
) -> Option<CheckLimitHit> {
    let exit_code = run.exit.as_ref().and_then(|exit| exit.exit_code);
    let signal = run.exit.as_ref().and_then(|exit| exit.signal.clone());
    detect_limit(
        run.timed_out,
        backend_cpu_stopped(&run.error),
        run.cancelled,
        exit_code,
        signal.as_deref(),
        run.facts.as_ref(),
        applied_of(&run.applied).as_ref(),
        timeout_ms,
    )
}

fn applied_of(
    applied: &Option<wefton_execution_ports::isolation_backend::CheckScopeBudget>,
) -> Option<AppliedCheckLimits> {
    let applied = applied.as_ref()?;
    Some(AppliedCheckLimits {
        wall_ms: applied.wall_ms,
        cpu_s: applied.cpu_seconds,
        cores_bp: applied
            .cpu_scope_cap_bp
            .map_or(applied.cpu_pool_bp, |cap| cap.min(applied.cpu_pool_bp)),
        memory_bytes: wefton_policy_rules::policy_limits::parse_memory_bytes(&applied.memory),
        processes: applied.processes,
        write_bytes: applied.scratch_bytes,
        raise: applied.raise.clone(),
        role: applied.role.clone(),
    })
}

fn release_failed() -> WeftonError {
    wefton_err(
        ErrorCode::IoError,
        "verification copy release failed",
        &BTreeMap::from([(
            "reason".into(),
            JsonValue::String("verification_copy_release_failed".into()),
        )]),
    )
}

pub(super) fn run_sandboxed(
    executor: &CheckExecutor,
    request: &RunChecksRequest,
    cwd: &Path,
) -> Result<Vec<CheckRunEvidence>, WeftonError> {
    use wefton_execution_ports::isolation_backend::{CheckExecutionRequest, CheckSandboxKind};
    use wefton_state_ports::filesystem::AcquisitionRequest;
    for command in &request.commands {
        check_argv(&command.name, &command.argv, &request.allowed_executables)?;
    }
    let pinned = executor._filesystem.checked_path(&request.root, false)?;
    pinned.check()?;
    let identity = pinned
        .identity()
        .ok_or_else(|| invalid("source identity unavailable"))?;
    let source_hash = identity_hash(&request.root, &identity);
    executor.reconcile_copy_holds(&request.temp_parent)?;
    executor.ensure_hold_capacity()?;
    let source = AcquisitionRequest {
        registered_source: request.root.clone(),
        authorized_identity: identity,
    };
    let relative = if cwd.is_absolute() {
        cwd.strip_prefix(&request.root)
            .map_err(|_| forbidden("cwd is outside the verification root"))?
    } else {
        cwd
    };
    let kind = CheckSandboxKind::Native;
    let mut rows = Vec::new();
    let mut hold = CopyHold::new(executor._holds.clone(), request.cancel_ref.clone());
    for command in &request.commands {
        // A run whose sandbox never started (a failing mount, a wrapper
        // that exits before the command) is tried once more on a fresh
        // copy: a transient setup flake heals invisibly, while a lasting
        // one is still recorded once, as could-not-run. Nothing else is
        // retried here: a command that ran owns its outcome.
        let mut attempts = 0;
        let (result, started, run_id, mut capture, stopped) = loop {
            attempts += 1;
            let run_id = new_check_run_id()?;
            let copy = executor._filesystem.allocate_disposable_copy(
                &source,
                relative,
                &request.temp_parent,
            )?;
            if let Err(error) = hold.open(executor, &copy) {
                let _ = hold.finish(copy, true);
                return Err(error);
            }
            let started = executor._clock.now();
            let mut capture = BoundedCapture::new();
            let backend_request = CheckExecutionRequest {
                project_id: request.project_id.clone().unwrap_or_default(),
                space_id: request.space_id.clone(),
                task_id: request.cancel_ref.clone().unwrap_or_default(),
                run_id: run_id.clone(),
                limits: None,
                check_limits: Some(
                    wefton_execution_ports::isolation_backend::CheckLimitsRequest {
                        wall_s: command.limits.wall_s,
                        cpu_s: command.limits.cpu_s,
                        memory: command.limits.memory.clone(),
                        processes: command.limits.processes,
                        write: command.limits.write.clone(),
                    },
                ),
                kind: kind.clone(),
                sandbox: JsonValue::Null,
                copy_path: disposable_copy_path(&copy).to_path_buf(),
                cwd: PathBuf::from("."),
                argv: command.argv.clone(),
                work_read_write: request.sandbox_work_read_write,
                deadline: probe_deadline(request.timeout_ms),
                cancel_ref: request.cancel_ref.clone(),
                output_cap_bytes: check_output_cap_bytes(),
                cancel_slice_ms: check_cancel_slice_ms(),
                cleanup_timeout: std::time::Duration::from_millis(VERIFY_CLEANUP_GRACE_MS),
            };
            if let Err(error) = hold.mark_running(&copy) {
                let _ = hold.finish(copy, true);
                return Err(error);
            }
            let cancelled = || match (&executor._cancel, request.cancel_ref.as_deref()) {
                (Some(source), Some(cancel_ref)) => {
                    source.cancelled(cancel_ref, request.cancel_phase)
                }
                _ => Ok(false),
            };
            let result = finish_sandbox_copy(&mut hold, copy, &kind, |copy_path| {
                debug_assert_eq!(backend_request.copy_path, copy_path);
                let _reads = executor
                    ._cancel
                    .as_ref()
                    .and_then(|source| source.hold_read_connection());
                executor._backend.run_check(
                    &backend_request,
                    executor._clock.as_ref(),
                    &cancelled,
                    &mut |stderr, bytes| {
                        capture.push(stderr, bytes);
                        Ok(())
                    },
                )
            });
            // Limits first: a run a limit stopped is finished, however
            // the wrapper died — no retry, and no could-not-run below.
            let stopped = match &result {
                Ok(run) => stopping_limit(run, request.timeout_ms),
                Err(_) => None,
            };
            // One invisible retry for a sandbox that never started: the
            // launch refusal and the run that came back carrying the
            // wrapper's own exit both end here. Anything else owns its
            // outcome after the first attempt.
            let unstarted = stopped.is_none()
                && match &result {
                    Err(error) => refused_without_launch(error) && !cargo_setup_refusal(error),
                    Ok(run) => setup_terminal_error(run).is_some_and(refused_without_launch),
                };
            if unstarted && attempts == 1 && !cancelled().unwrap_or(true) {
                continue;
            }
            let result = result?;
            break (result, started, run_id, capture, stopped);
        };
        // A limit stop is a finished run, however the wrapper died: the
        // row below carries the limit. Any other backend error is one.
        if stopped.is_none()
            && let Some(error) = result.error
        {
            return Err(error);
        }
        if result.timed_out {
            let trailer = format!(
                "\n[TIMED OUT after {} ms; termination requested]\n",
                request.timeout_ms
            );
            capture.final_bytes.extend_from_slice(trailer.as_bytes());
            capture.digest.update(trailer.as_bytes());
        }
        let (stdout_tail, stderr_tail) = capture.tails();
        let exit_code = result.exit.and_then(|exit| exit.exit_code);
        // The check runs directly: a missing program is the launcher's own
        // exec failure, exit 1 with its `execvp` line. The shell's 126/127
        // shape stays for runs through one.
        let spawn_error = stderr_tail
            .as_deref()
            .and_then(|tail| {
                tail.lines().rev().find(|line| {
                    (!matches!(exit_code, Some(0)) && line.starts_with("bwrap: execvp "))
                        || ((line.ends_with(": not found")
                            || line.ends_with(": Permission denied"))
                            && matches!(exit_code, Some(126 | 127)))
                })
            })
            .map(str::to_owned);
        let applied = applied_of(&result.applied);
        // Decided above, before the terminal error: limits first.
        let limit = stopped;
        let mut row = CheckRunEvidence {
            name: command.name.clone(),
            argv: command.argv.clone(),
            hidden: request.hidden.clone(),
            exit_code,
            timed_out: result.timed_out,
            duration_ms: executor
                ._clock
                .now()
                .duration_since(started)
                .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
                .unwrap_or(0),
            log_path: String::new(),
            log_sha256: String::new(),
            run_id: run_id.clone(),
            infra_error: result.cancelled || result.timed_out || spawn_error.is_some(),
            spawn_error,
            isolation: CheckIsolation::Native,
            stdout_tail,
            stderr_tail,
            output_truncated: capture.truncated,
            source_hash: Some(source_hash.clone()),
            applied,
            limit,
        };
        let relative_log = request
            .log_dir
            .join(format!("{}.{}.log", command.name, run_id));
        match commit_artifact(
            executor._artifact_root.as_ref(),
            &relative_log,
            &capture.final_bytes,
            capture.digest.clone(),
            |digest| {
                Ok(digest
                    .finalize()
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect())
            },
        ) {
            Ok(hash) => {
                row.log_sha256 = hash;
                row.log_path = executor
                    ._artifact_root_path
                    .join(&relative_log)
                    .to_string_lossy()
                    .into_owned();
            }
            Err(()) => row.infra_error = true,
        }
        rows.push(row);
        if result.cancelled {
            break;
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_execution_ports::isolation_backend::CheckScopeFacts;

    fn applied() -> AppliedCheckLimits {
        use wefton_execution_ports::isolation_backend::{CheckLimitRaise, CheckLimitRaises};
        let own = |key| CheckLimitRaise { own: true, key };
        AppliedCheckLimits {
            wall_ms: 1_800_000,
            cpu_s: 1800,
            cores_bp: 60_000,
            memory_bytes: Some(2 * 1024 * 1024 * 1024),
            processes: 256,
            write_bytes: 2 * 1024 * 1024 * 1024,
            raise: CheckLimitRaises {
                wall: own("wall_s"),
                cpu: own("cpu_s"),
                memory: own("memory"),
                processes: own("processes"),
                write: own("write"),
                cores: CheckLimitRaise {
                    own: false,
                    key: "cpu.total",
                },
            },
            role: "worker".into(),
        }
    }

    fn facts() -> CheckScopeFacts {
        CheckScopeFacts {
            cgroup: None,
            memory_current: None,
            memory_peak: None,
            memory_max: Some(2 * 1024 * 1024 * 1024),
            cpu_used_usec: Some(0),
            cpu_quota: None,
            cpu_period: None,
            cpu_weight: None,
            pids_current: None,
            pids_peak: None,
            pids_max: Some(256),
            oom_kill: Some(0),
            pids_max_events: Some(0),
            scratch_used_bytes: None,
        }
    }

    #[test]
    fn limit_priority_wall_memory_processes_cpu_write() {
        let applied = applied();
        // A clean pass detects nothing.
        let clean = facts();
        assert_eq!(
            detect_limit(
                false,
                false,
                false,
                Some(0),
                None,
                Some(&clean),
                Some(&applied),
                1_800_000
            ),
            None
        );
        // A plain failure detects nothing.
        assert_eq!(
            detect_limit(
                false,
                false,
                false,
                Some(7),
                None,
                Some(&clean),
                Some(&applied),
                1_800_000
            ),
            None
        );
        // The backend's own processor stop beats the wall clock.
        assert_eq!(
            detect_limit(
                true,
                true,
                false,
                None,
                None,
                None,
                Some(&applied),
                1_800_000
            ),
            Some(hit(CheckLimitKind::Cpu, 1800, Some(&applied)))
        );
        // The wall clock beats the kernel counters.
        let mut both = facts();
        both.oom_kill = Some(2);
        assert_eq!(
            detect_limit(
                true,
                false,
                false,
                None,
                None,
                Some(&both),
                Some(&applied),
                1_800_000
            ),
            Some(hit(CheckLimitKind::Wall, 1_800_000, Some(&applied)))
        );
        // Memory beats processes.
        let mut both = facts();
        both.oom_kill = Some(1);
        both.pids_max_events = Some(3);
        assert_eq!(
            detect_limit(
                false,
                false,
                false,
                Some(137),
                None,
                Some(&both),
                Some(&applied),
                1_800_000
            ),
            Some(hit(
                CheckLimitKind::Memory,
                2 * 1024 * 1024 * 1024,
                Some(&applied)
            ))
        );
        // Processes beat the processor backstop.
        let mut both = facts();
        both.pids_max_events = Some(1);
        both.cpu_used_usec = Some(1_800_000_000);
        assert_eq!(
            detect_limit(
                false,
                false,
                false,
                Some(152),
                None,
                Some(&both),
                Some(&applied),
                1_800_000
            ),
            Some(hit(CheckLimitKind::Processes, 256, Some(&applied)))
        );
        // The processor backstop beats the measured room.
        let mut cpu = facts();
        cpu.cpu_used_usec = Some(1_800_000_000);
        cpu.scratch_used_bytes = Some(2 * 1024 * 1024 * 1024);
        assert_eq!(
            detect_limit(
                false,
                false,
                false,
                Some(152),
                None,
                Some(&cpu),
                Some(&applied),
                1_800_000
            ),
            Some(hit(CheckLimitKind::Cpu, 1800, Some(&applied)))
        );
        // Measured room alone is the room to write.
        let mut full = facts();
        full.scratch_used_bytes = Some(2 * 1024 * 1024 * 1024);
        assert_eq!(
            detect_limit(
                false,
                false,
                false,
                Some(1),
                None,
                Some(&full),
                Some(&applied),
                1_800_000
            ),
            Some(hit(
                CheckLimitKind::Write,
                2 * 1024 * 1024 * 1024,
                Some(&applied)
            ))
        );
    }

    #[test]
    fn processor_backstop_needs_heat_and_stays_quiet_otherwise() {
        let applied = applied();
        // 152 with cold counters is the command's own exit, not the limit.
        let mut cold = facts();
        cold.cpu_used_usec = Some(1000);
        assert_eq!(
            detect_limit(
                false,
                false,
                false,
                Some(152),
                None,
                Some(&cold),
                Some(&applied),
                1_800_000
            ),
            None
        );
        // 137 with proven zero out-of-memory kills and hot counters is the
        // trapped processor kill.
        let mut hot = facts();
        hot.cpu_used_usec = Some(1_800_000_000);
        assert_eq!(
            detect_limit(
                false,
                false,
                false,
                Some(137),
                None,
                Some(&hot),
                Some(&applied),
                1_800_000
            ),
            Some(hit(CheckLimitKind::Cpu, 1800, Some(&applied)))
        );
        // 137 with an unread counter is unknown, never the processor limit.
        let mut unknown = facts();
        unknown.oom_kill = None;
        unknown.cpu_used_usec = Some(1_800_000_000);
        assert_eq!(
            detect_limit(
                false,
                false,
                false,
                Some(137),
                None,
                Some(&unknown),
                Some(&applied),
                1_800_000
            ),
            None
        );
        // Without the enforced number the backstop stays quiet entirely.
        assert_eq!(
            detect_limit(
                false,
                false,
                false,
                Some(152),
                None,
                Some(&hot),
                None,
                1_800_000
            ),
            None
        );
        // No exit at all with the wrapper dead, hot counters and proven
        // zero out-of-memory kills: the trapped processor kill, however
        // the wrapper died.
        assert_eq!(
            detect_limit(
                false,
                false,
                false,
                None,
                None,
                Some(&hot),
                Some(&applied),
                1_800_000
            ),
            Some(hit(CheckLimitKind::Cpu, 1800, Some(&applied)))
        );
        // A cancelled run is no limit stop, however hot it reads.
        assert_eq!(
            detect_limit(
                false,
                false,
                true,
                None,
                None,
                Some(&hot),
                Some(&applied),
                1_800_000
            ),
            None
        );
    }

    #[test]
    fn exit_zero_is_a_pass_whatever_the_counters_say() {
        let applied = applied();
        // Exit zero with hot counters and the room used up: still a pass.
        // The exit status is the supervisor's own measurement. Only the
        // memory kill count stands outside this: it is read first.
        let mut hot = facts();
        hot.pids_max_events = Some(5);
        hot.cpu_used_usec = Some(1_800_000_000);
        hot.scratch_used_bytes = Some(u64::MAX);
        assert_eq!(
            detect_limit(
                false,
                false,
                false,
                Some(0),
                None,
                Some(&hot),
                Some(&applied),
                1_800_000
            ),
            None
        );
    }

    #[test]
    fn exit_zero_with_a_memory_kill_is_unfinished_on_memory() {
        let applied = applied();
        // The swallowed child: the root survived and exited zero, but the
        // kernel killed something for memory in the run. Never a pass.
        let mut oom = facts();
        oom.oom_kill = Some(3);
        assert_eq!(
            detect_limit(
                false,
                false,
                false,
                Some(0),
                None,
                Some(&oom),
                Some(&applied),
                1_800_000
            ),
            Some(hit(
                CheckLimitKind::Memory,
                2 * 1024 * 1024 * 1024,
                Some(&applied)
            ))
        );
    }

    #[test]
    fn measured_room_decides_write_not_output() {
        let applied = applied();
        // Exit nonzero with the room used up: unfinished.
        let mut full = facts();
        full.scratch_used_bytes = Some(2 * 1024 * 1024 * 1024);
        assert_eq!(
            detect_limit(
                false,
                false,
                false,
                Some(1),
                None,
                Some(&full),
                Some(&applied),
                1_800_000
            ),
            Some(hit(
                CheckLimitKind::Write,
                2 * 1024 * 1024 * 1024,
                Some(&applied)
            ))
        );
        // Room left, or use unknown: the exit code judges, not a limit.
        let mut room = facts();
        room.scratch_used_bytes = Some(1024 * 1024);
        assert_eq!(
            detect_limit(
                false,
                false,
                false,
                Some(1),
                None,
                Some(&room),
                Some(&applied),
                1_800_000
            ),
            None
        );
        let unknown = facts();
        assert_eq!(
            detect_limit(
                false,
                false,
                false,
                Some(1),
                None,
                Some(&unknown),
                Some(&applied),
                1_800_000
            ),
            None
        );
        // A cancelled run used up its room: the person ended it, not the
        // limit.
        assert_eq!(
            detect_limit(
                false,
                false,
                true,
                Some(1),
                None,
                Some(&full),
                Some(&applied),
                1_800_000
            ),
            None
        );
    }
}
