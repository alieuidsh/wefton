#[path = "lifecycle_guard.rs"]
pub(super) mod lifecycle_guard;

use super::*;
use crate::retained_plan::RetainedLaunchNeed;
pub(crate) use lifecycle_guard::LifecycleSessionGuard;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use wefton_contracts::platform_records::{BackendLaunchResult, PlatformDeadline};
use wefton_contracts::platform_tree_records::{ProcessTreeIdentity, WorkClaimStatus, WorkIdentity};
use wefton_contracts::project_autorun;
use wefton_execution_ports::transport::{
    PreparedMuseEvidence, PreparedWindowsMuse, RetainedRuntimeBinding, RuntimeOpenRequest,
};
use wefton_state_ports::audit::{AuditRelayBudget, sanitize_audit_event};
use wefton_state_ports::store::AuditObligation;

#[allow(dead_code)]
pub(super) enum Attached {
    Retained {
        tree: SandboxTree,
        lifecycle: Option<Arc<LifecycleSessionGuard>>,
    },
    Prepared {
        prepared: PreparedWindowsMuse,
        lifecycle: Option<Arc<LifecycleSessionGuard>>,
    },
}

/// The sandbox of one launch. Whoever drops it without keeping it ends the
/// whole tree, so no refused or failed path between the start of the sandbox
/// and a finished turn can leave it running.
pub(super) struct SandboxTree(Option<RetainedRuntimeBinding>);

impl SandboxTree {
    /// The turn ran: the tree now belongs to the runtime session.
    pub(super) fn keep(mut self) {
        self.0 = None;
    }

    /// Stops and closes the tree. `None` when there was nothing left to end.
    pub(super) fn end(&mut self) -> Option<&'static str> {
        let binding = self.0.take()?;
        let backend = binding.backend();
        let request = binding.request();
        let tree = &binding.started().tree;
        let stopped = backend.stop(request, tree);
        Some(match backend.close(request, tree) {
            Err(error)
                if error.code == ErrorCode::Conflict
                    && matches!(
                        error.details.get("reason"),
                        Some(JsonValue::String(reason)) if reason == "bubblewrap_tree_mismatch"
                    ) =>
            {
                "already_closed"
            }
            Err(_) => "close_failed",
            Ok(()) if stopped.is_err() => "stop_failed",
            Ok(()) => "closed",
        })
    }
}

impl Drop for SandboxTree {
    fn drop(&mut self) {
        let _ = self.end();
    }
}

impl Attached {
    pub(super) fn take_tree(&mut self) -> Option<SandboxTree> {
        match self {
            Attached::Retained { tree, .. } => Some(SandboxTree(tree.0.take())),
            Attached::Prepared { .. } => None,
        }
    }

    pub(super) fn take_lifecycle(&mut self) -> Option<Arc<LifecycleSessionGuard>> {
        match self {
            Attached::Retained { lifecycle, .. } => lifecycle.take(),
            Attached::Prepared { lifecycle, .. } => lifecycle.take(),
        }
    }
}

impl Drop for Attached {
    fn drop(&mut self) {
        if let Attached::Prepared {
            prepared,
            lifecycle,
        } = self
        {
            prepared.abandon();
            if let Some(guard) = lifecycle.take() {
                let _ = guard.finish();
            }
        }
    }
}

fn retained_resources(mut error: WeftonError) -> WeftonError {
    error.message.push_str(" Job exit unconfirmed. The run lease and any workspace reservation were retained. / 無法確認工作已結束，已保留執行租約及工作區預留。");
    with_detail(error, "cleanup", "job_unconfirmed")
}

fn refuse(code: ErrorCode, reason: &str) -> WeftonError {
    turn_context_error(code, reason)
}

/// Attach failed backend cleanup to a launch error instead of dropping it.
/// Returns whether any cleanup failed, so the caller can keep the claim
/// busy for retry and stop rather than release over uncertainty.
fn report_cleanup_errors(
    mut error: WeftonError,
    stop: Result<(), WeftonError>,
    close: Result<(), WeftonError>,
) -> (WeftonError, bool) {
    let mut failed = false;
    for (key, outcome) in [
        ("retained_stop_error", stop),
        ("retained_close_error", close),
    ] {
        if let Err(cleanup) = outcome {
            failed = true;
            error
                .details
                .insert(key.into(), JsonValue::String(cleanup.message));
        }
    }
    (error, failed)
}

/// Backend refusal details forwarded to the user-visible session error. A
/// failed sandbox setup keeps the launcher's own stderr so the cause is
/// visible in the CLI output and the logs instead of only a bare reason.
/// When the launcher left no stderr (for example an out-of-memory stop),
/// the scope stop result names the cause instead.
fn refusal_detail_keys(machine_code: &str) -> &'static [&'static str] {
    match machine_code {
        "linux_login_lock_busy" => &["holder", "since"],
        "linux_launch_binding_changed" => &["field", "expected", "actual"],
        "outer_bubblewrap_unverified"
        | "outer_bubblewrap_check_timeout"
        | "bubblewrap_setup_failed" => {
            &["elapsed_ms", "bwrap_stderr", "scope_result", "scope_unit"]
        }
        "sandbox_user_scope_unavailable" => &["cause_message"],
        "relay_start_failed" => &["stage"],
        "deadline" | "launch_deadline" => &["stage", "phase_ms"],
        "windows_disk_sample_unconfirmed" => &["unconfirmed_step", "refused_path", "phase_ms"],
        "runtime_identity_changed" => &["field", "path"],
        "review_scratch_busy"
        | "review_scratch_unavailable"
        | "windows_space_scratch_busy"
        | "windows_space_scratch_unavailable" => &["path", "cause_message"],
        code if project_autorun::FINAL_REFUSALS.contains(&code) => &["path"],
        "linux_executable_companion_identity_unconfirmed"
        | "linux_executable_companion_digest_unconfirmed" => &["field"],
        "linux_authorization_unconfirmed" => &["unconfirmed_step"],
        "profile_create_failed" => &["cause", "cause_message"],
        "scope_denied" => &["grant", "refused_path", "cause_message"],
        "image_stage_failed"
        | "image_digest_mismatch"
        | "image_cache_unverified"
        | "image_node_launcher_outside" => &["image", "cause_message"],
        "session_station_unsafe" => &["field", "principal", "pid"],
        _ => &[],
    }
}

pub(super) fn scoped_cancellation<T>(
    fence: &host_agent_lock::LockFence,
    bind: impl FnOnce(std::sync::Arc<AtomicBool>) -> Option<T>,
) -> Result<T, WeftonError> {
    let cancelled = std::sync::Arc::new(AtomicBool::new(false));
    let process = bind(cancelled.clone()).ok_or_else(|| {
        refuse(
            ErrorCode::PluginNotReady,
            "retained_cancellation_unavailable",
        )
    })?;
    fence.on_lost(move || cancelled.store(true, Ordering::Release));
    Ok(process)
}

fn with_detail(mut error: WeftonError, key: &str, value: &str) -> WeftonError {
    error
        .details
        .insert(key.into(), JsonValue::String(value.into()));
    error
}

/// The CLI only renders single, short tokens. Some Linux providers append
/// context to the reason (including paths or prose). Never forward that tail
/// as a code. Only the lock holder and timestamp have a known safe shape.
fn spawn_code(raw: &str) -> &str {
    let code = raw
        .split_ascii_whitespace()
        .next()
        .unwrap_or_default()
        .trim_end_matches(':');
    if (1..=64).contains(&code.len())
        && code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:/-".contains(&b))
    {
        code
    } else {
        "backend_reason_unavailable"
    }
}

fn with_spawn_code(error: WeftonError, raw: &str) -> WeftonError {
    with_detail(error, "machine_code", spawn_code(raw))
}

/// A refused launch has no started tree to drive the usual end audit.
/// Keep the same safe fields as the CLI. Audit failure must never replace
/// the original refusal or prevent the not-sent refund.
pub(super) fn audit_refusal(
    coordinator: &SessionCoordinator,
    request: &wefton_feature_ports::sessions::SessionHostRequest,
    work: &WorkIdentity,
    mut error: WeftonError,
) -> WeftonError {
    let reason = match error.details.get("reason") {
        Some(JsonValue::String(value)) => spawn_code(value),
        _ => "retained_launch_unavailable",
    };
    let code = match error.details.get("machine_code") {
        Some(JsonValue::String(value)) => spawn_code(value),
        _ => reason,
    };
    let mut data = BTreeMap::from([
        ("reason".into(), JsonValue::String(reason.into())),
        ("machine_code".into(), JsonValue::String(code.into())),
        ("agentId".into(), JsonValue::String(work.agent_id.clone())),
        (
            "attemptId".into(),
            JsonValue::String(work.attempt_id.clone()),
        ),
    ]);
    for &key in refusal_detail_keys(code) {
        if let Some(JsonValue::String(value)) = error.details.get(key) {
            let short = value.chars().take(512).collect();
            data.insert(key.into(), JsonValue::String(short));
        }
    }
    let result = sanitize_audit_event(
        request.actor.as_deref().unwrap_or_default(),
        "session.start_refused",
        &JsonValue::String(work.project_id.clone()),
        &JsonValue::String(work.run_id.clone()),
        &JsonValue::Object(data),
        &coordinator._held,
    )
    .and_then(|event| coordinator._store.audit().append(&event, &mut |_| {}));
    if result.is_err() {
        error
            .details
            .insert("auditUnrecorded".into(), JsonValue::Bool(true));
    }
    error
}

fn deadline_for(
    coordinator: &SessionCoordinator,
    ready: &host_admission::Ready,
    open: &RuntimeOpenRequest,
) -> Result<PlatformDeadline, WeftonError> {
    let unavailable = || {
        refuse(
            ErrorCode::Unsupported,
            "runtime_launch_deadline_unavailable",
        )
    };
    let now = coordinator
        ._clock
        .deadline_after(Duration::ZERO)
        .ok_or_else(unavailable)?;
    let remaining = open
        .deadline
        .expires_at
        .checked_duration_since(now)
        .ok_or_else(unavailable)?;
    let mut remaining_ms = u64::try_from(remaining.as_millis()).map_err(|_| unavailable())?;
    let mut absolute_not_after_utc = ready.clock.absolute_not_after_utc;
    if ready.clock.scope.os == "windows" {
        let original_budget_ms = ready
            .clock
            .elapsed_awake_ms
            .checked_add(ready.clock.elapsed_suspend_ms)
            .and_then(|elapsed| elapsed.checked_add(ready.clock.remaining_ms))
            .ok_or_else(unavailable)?;
        let original_end = ready
            .clock
            .started_utc
            .checked_add(Duration::from_millis(original_budget_ms))
            .ok_or_else(unavailable)?;
        let end = absolute_not_after_utc.map_or(original_end, |bound| bound.min(original_end));
        let wall_remaining_ms = end
            .duration_since(coordinator._clock.now())
            .ok()
            .and_then(|remaining| u64::try_from(remaining.as_millis()).ok())
            .ok_or_else(unavailable)?;
        remaining_ms = remaining_ms.min(wall_remaining_ms);
        absolute_not_after_utc = Some(end);
    }
    if remaining_ms == 0 || remaining_ms == u64::MAX {
        return Err(unavailable());
    }
    Ok(PlatformDeadline {
        operation_id: ready.clock.operation_id.clone(),
        phase: ready.clock.phase.clone(),
        remaining_ms,
        absolute_not_after_utc,
        clock_evidence: ready.clock.clock_evidence.clone(),
    })
}

/// Called with the agent's lifecycle claim held, so an earlier attempt still active on the run
/// (an ask re-run after a failed turn or a killed runner keeps its run id) has ended.
pub(super) fn claim_work(
    coordinator: &SessionCoordinator,
    work: &WorkIdentity,
) -> Result<(), WeftonError> {
    use crate::sessions::recovery_identity as identity;
    let store = coordinator._store.project_store(&work.project_id)?;
    let mut result = identity::claim_work(work, store)?;
    if result.status == WorkClaimStatus::Conflict
        && !identity::verify_claimed_work(work, store)?
        && identity::take_over_ended_attempt(work, store)?
    {
        result = identity::claim_work(work, store)?;
    }
    match result.status {
        WorkClaimStatus::Claimed | WorkClaimStatus::Existing => Ok(()),
        WorkClaimStatus::Conflict if identity::verify_claimed_work(work, store)? => Ok(()),
        WorkClaimStatus::Conflict if result.owner_epoch > work.owner_epoch => {
            Err(crate::sessions::recovery_provider::refusal("claim_lost"))
        }
        _ => Err(refuse(ErrorCode::Conflict, "retained_claim_refused")),
    }
}

/// Holds the work claim of an attempt until a process exists for it: a launch that fails
/// before any process hands it back (best effort, only this attempt).
struct ClaimRelease<'a> {
    coordinator: &'a SessionCoordinator,
    work: &'a WorkIdentity,
    armed: bool,
}

impl ClaimRelease<'_> {
    fn keep(&mut self) {
        self.armed = false;
    }
}

impl Drop for ClaimRelease<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        // A reserved successor already owns the queued work. If its launch
        // fails, recovery must still be able to hold and retire that claim.
        if self.work.predecessor_attempt_id.is_none()
            && let Ok(_lock) = wefton_state_ports::store::project_lock::ProjectLock::acquire(
                self.coordinator._store.store(),
                &self.work.project_id,
            )
            && let Ok(store) = self.coordinator._store.project_store(&self.work.project_id)
        {
            let _ = crate::sessions::recovery_identity::release_claim(self.work, store);
        }
    }
}

/// The audit outbox key for a launch grant. The first grant of a turn keeps
/// the long-standing key; a retry re-grant mints its own key so its commit
/// cannot collide with the superseded attempt's already-claimed key. The
/// key is hex-opaque and the event name is unchanged, so readers that match
/// the `session.lease` prefix keep working. Pure so the format is
/// unit-testable.
fn lease_obligation_key(project_id: &str, session_id: &str, turn_id: &str, attempt: u32) -> String {
    let opaque = if attempt == 0 {
        format!("session.lease/{project_id}/{session_id}/{turn_id}")
    } else {
        format!("session.lease/{project_id}/{session_id}/{turn_id}/regrant-{attempt}")
    };
    let encoded: String = opaque.bytes().map(|b| format!("{b:02x}")).collect();
    format!("audit.obligation/{encoded}")
}

fn lease_obligation(
    coordinator: &SessionCoordinator,
    request: &wefton_feature_ports::sessions::SessionHostRequest,
    ready: &host_admission::Ready,
    work: &WorkIdentity,
    attempt: u32,
) -> Result<AuditObligation, WeftonError> {
    let actor = request
        .actor
        .as_deref()
        .filter(|actor| !actor.is_empty())
        .ok_or_else(|| refuse(ErrorCode::Forbidden, "turn_actor_unavailable"))?;
    let key = lease_obligation_key(
        &work.project_id,
        &work.session_id,
        work.turn_id.as_deref().unwrap_or_default(),
        attempt,
    );
    let event = sanitize_audit_event(
        actor,
        "session.lease",
        &JsonValue::String(work.project_id.clone()),
        &JsonValue::String(work.run_id.clone()),
        &JsonValue::Object(BTreeMap::from([(
            "outboxKey".into(),
            JsonValue::String(key.clone()),
        )])),
        &coordinator._held,
    )?;
    Ok(AuditObligation {
        key,
        after_seq: ready.obligations.first().map_or(0, |row| row.after_seq),
        event,
    })
}

/// Decide whether a refused retained launch is worth one more attempt with a
/// fresh run-lease grant. Only a launch whose current run lease was already
/// gone when the backend read it retries: the lease vanished between the
/// grant and the read, so the same owner can never succeed and the next
/// attempt re-grants. Every other refusal fails at once. Pure so the policy
/// is unit-testable; the attach loop below just obeys it.
fn missing_lease_retry_backoff(
    refusal: &wefton_contracts::platform_records::PlatformError,
    attempt: u32,
    remaining_ms: u64,
    elapsed_ms: u64,
) -> Option<std::time::Duration> {
    const MAX_RETRIES: u32 = 2;
    // First retry is fast (a lone strike heals at once); the second waits
    // out a burst: observed bursts span tens of seconds, so re-presenting
    // after a short wait just races the same churn again.
    const BACKOFF_SECS: [u64; MAX_RETRIES as usize] = [1, 20];
    if attempt >= MAX_RETRIES || refusal.reason_code != "linux_authorization_unconfirmed" {
        return None;
    }
    let missing = refusal.message_args.get("unconfirmed_step")
        == Some(&JsonValue::String("retained_run_lease_missing".into()));
    if !missing {
        return None;
    }
    let backoff = std::time::Duration::from_secs(BACKOFF_SECS[attempt as usize]);
    let need_ms = backoff.as_millis().saturating_add(10_000);
    if u128::from(remaining_ms).saturating_sub(u128::from(elapsed_ms)) > need_ms {
        Some(backoff)
    } else {
        None
    }
}

pub(super) fn attach(
    coordinator: &SessionCoordinator,
    request: &wefton_feature_ports::sessions::SessionHostRequest,
    ready: &host_admission::Ready,
    fence: &host_agent_lock::LockFence,
    open: &mut RuntimeOpenRequest,
    resource: Option<&wefton_execution_ports::resource_grant::BrokerSession>,
    claim: Option<&wefton_contracts::stall_zero::DispatchClaimV1>,
) -> Result<Option<Attached>, WeftonError> {
    let resource_unavailable = || refuse(ErrorCode::Unsupported, super::resource_turn::UNAVAILABLE);
    // The stand-in for end-to-end tests runs its scripted binary itself,
    // like a harness fixture transport: no retained lease, sandbox, or
    // server bind. Test builds only.
    #[cfg(feature = "test-runtime")]
    if ready.admitted.work.runtime_id == wefton_contracts::runtime_roles::TEST_STUB_RUNTIME_ID {
        return Ok(None);
    }
    let (Some(factory), Some(planner)) = (
        coordinator._retained_backend.as_ref(),
        coordinator._retained_planner.as_ref(),
    ) else {
        if claim.is_some_and(|claim| {
            claim.dispatch.origin == wefton_contracts::stall_zero::DispatchOrigin::Continuation
        }) {
            return Err(refuse(
                ErrorCode::Unsupported,
                "continuation_checkpoint_changed",
            ));
        }
        if resource.is_some() {
            return Err(resource_unavailable());
        }
        if ready.review.is_some() {
            return Err(refuse(
                ErrorCode::Unsupported,
                "retained_review_backend_required",
            ));
        }
        return Ok(None);
    };
    // Failover: refuse an unknown selected-account
    // login before any retained lease or spawn, so the turn never runs on
    // the ambient login when an account was selected.
    wefton_execution_ports::account_login::resolve_account_login_dir(&open.account_login_ref)?;
    let work = &ready.admitted.work;
    let deadline = deadline_for(coordinator, ready, open)?;
    fence.check()?;
    let need = RetainedLaunchNeed {
        work,
        open: &*open,
        deadline,
    };
    let prepared_muse = work.scope.os == "windows" && open.runtime_id == "meta.muse";
    let mut lease_request = if prepared_muse {
        planner.prepared_lease_request(&need)?
    } else {
        planner.lease_request(&need)?
    };
    let obligation = lease_obligation(coordinator, request, ready, work, 0)?;
    fence.check()?;
    let lifecycle_guard =
        LifecycleSessionGuard::acquire(coordinator._lifecycle.clone(), work, &need.deadline)?;
    claim_work(coordinator, work)?;
    let mut claimed = ClaimRelease {
        coordinator,
        work,
        armed: true,
    };
    let scope_id = format!("{}/{}/{}", work.project_id, work.agent_id, work.run_id);
    let barrier = coordinator
        ._data_dir
        .join("locks")
        .join("audit-obligations.lock");
    let elapsed = coordinator._clock.elapsed_origin();
    let mut budget = AuditRelayBudget {
        max_clear_attempts: 3,
        max_rows: 64,
        max_steps: 512,
        max_elapsed: Duration::from_secs(10),
        rows_used: 0,
        steps_used: 0,
        cleared: 0,
        last_elapsed: Duration::ZERO,
    };
    fence.check()?;
    let updates = planner.updates(&work.scope);
    let inputs = launch_commit::LaunchCommitInputs {
        state: coordinator._store.as_ref(),
        scope_id: &scope_id,
        obligations: std::slice::from_ref(&obligation),
        barrier: &barrier,
        project_id: &work.project_id,
        held: &coordinator._held,
        budget: &mut budget,
        elapsed: elapsed.as_ref(),
    };
    if prepared_muse {
        let lease = launch_commit::request_prepared_launch_lease(
            updates.as_ref(),
            &lease_request,
            work.clone(),
            inputs,
        )?;
        let lease = crate::retained_launch::SessionLeaseGuard::from_committed(
            lease.into_owned(coordinator._store.clone())?,
        );
        let explicit = std::sync::Arc::new(AtomicBool::new(false));
        let process = scoped_cancellation(fence, |cancelled| {
            coordinator
                ._process
                .with_launch_cancellation(&need.open.cancellation_ref, cancelled)
        })?;
        fence.check()?;
        let (spawn, binder) = planner.prepare_muse(&need, lease.owner(), process.clone())?;
        let lifecycle_guard = Arc::new(lifecycle_guard);
        let prepared = prepare_windows_muse(
            open,
            spawn,
            lease,
            Some(binder),
            Some(process),
            coordinator._clock.as_ref(),
            fence,
            explicit,
            Some(lifecycle_guard.clone()),
        )?;
        claimed.keep();
        return Ok(Some(Attached::Prepared {
            prepared,
            lifecycle: Some(lifecycle_guard),
        }));
    }
    // A refused launch whose run lease vanished between the grant and the
    // backend read cannot heal with the same owner, so the loop presents the
    // launch again with a fresh grant instead of failing the turn. Bounded:
    // at most two retries, each with a fresh plan and grant, and only with
    // deadline room for the wait plus another attempt.
    let mut launch_attempt: u32 = 0;
    let loop_started = elapsed();
    let (started, spawn_request, backend, process) = loop {
        // The grant consumes its inputs, so each attempt builds a fresh set
        // with its own audit outbox key: the superseded attempt's commit
        // already claimed the turn's key.
        let attempt_obligation =
            lease_obligation(coordinator, request, ready, work, launch_attempt)?;
        let inputs = launch_commit::LaunchCommitInputs {
            state: coordinator._store.as_ref(),
            scope_id: &scope_id,
            obligations: std::slice::from_ref(&attempt_obligation),
            barrier: &barrier,
            project_id: &work.project_id,
            held: &coordinator._held,
            budget: &mut budget,
            elapsed: elapsed.as_ref(),
        };
        // The grant compares the install generation, which a neighbour's run
        // lease never moves, and takes the next lease number itself in its own
        // transaction: no refusal here needs a fresh plan.
        let lease = launch_commit::request_retained_launch_lease(
            updates.as_ref(),
            &lease_request,
            work.clone(),
            inputs,
        )?;
        // Until spawn, every early return (including a failed bind or fence) is childless.
        let guard = crate::retained_launch::SessionLeaseGuard::from_committed(
            lease.into_owned(coordinator._store.clone())?,
        );
        // The granted row stays while this launch runs it: hold the
        // install's shared lock from the grant to the spawn, so the
        // daemon's round tidy cannot reap the row between the slow steps
        // (probes, bind) and the read. Held to the end of the attempt;
        // the spawn-time guard takes over at spawn.
        let _launch_hold = coordinator._runner_host.hold_install_shared(
            &coordinator._data_dir,
            &guard.lease().runtime_id,
            &guard.lease().install_id,
        );
        let owner = guard.owner();
        let mut spawn_request = planner.spawn_request(&need, owner.as_ref())?;
        // Failover: the retained container is bound for the
        // selected account's own login. Pin the open's login reference onto the
        // spawn request here (the planner copies it too) so the binding the
        // backend sees always names the login the turn was admitted for.
        spawn_request.account_login_ref = open.account_login_ref.clone();
        let continuation = claim.is_some_and(|claim| {
            claim.dispatch.origin == wefton_contracts::stall_zero::DispatchOrigin::Continuation
        });
        let replay_armed = !continuation
            && !request.fresh
            && !matches!(
                request.context,
                Some(wefton_contracts::proto_vocab::ContextPolicy::Fresh)
            )
            && prelaunch_replay::arm(coordinator, claim, &spawn_request, open)?;
        fence.check()?;
        let process = scoped_cancellation(fence, |cancelled| {
            coordinator
                ._process
                .with_launch_cancellation(&spawn_request.cancel_ref, cancelled)
        })?;
        let backend = factory
            .bind_with_resource(
                Some(open),
                &spawn_request,
                owner,
                process.clone(),
                resource.map(|session| session.launch_binding()),
            )
            .map_err(|error| {
                if resource.is_some() {
                    resource_unavailable()
                } else {
                    turn_owner_error(error, "retained_bind_failed")
                }
            })?;
        fence.check()?;
        if continuation {
            prelaunch_replay::arm(coordinator, claim, &spawn_request, open)?;
        }
        prelaunch_replay::before_spawn(coordinator, claim, replay_armed)?;
        // The suspension pre-check runs under the start lock; the spawn
        // itself runs outside it. Spawning a sandbox (fork/exec, mounts,
        // sign-in copies) is the slowest step of a start, touches no
        // store row, and needs no mutual exclusion with other spawns, so
        // holding the lock across it serializes concurrent starts until
        // waiters time out. A suspension that lands between the check and
        // the spawn, or during it, is caught by the re-check right after
        // the loop below, before the child is registered, bound, or sent
        // anything; the send claim re-checks once more before vendor work.
        wefton_state_ports::effects::with_turn_start(coordinator._store.store(), || fence.check())?;
        let result = backend.spawn(&spawn_request);
        let windows = spawn_request.scope.os == "windows";
        if windows && let BackendLaunchResult::Refused(ref refusal) = result {
            if refusal.message_args.contains_key("cleanup") {
                claimed.keep();
                guard.transfer_to_started();
                return Err(retained_resources(with_detail(
                    refuse(ErrorCode::PluginNotReady, "retained_spawn_refused"),
                    "machine_code",
                    "retained_close_unconfirmed",
                )));
            }
            // Also covers backends which refused before taking ownership of the lease.
            guard.release_now()?;
        } else {
            guard.transfer_to_started();
        }
        match result {
            BackendLaunchResult::Started(started) => {
                claimed.keep();
                break (*started, spawn_request, backend, process);
            }
            BackendLaunchResult::Attached(started) if resource.is_none() => {
                claimed.keep();
                break (*started, spawn_request, backend, process);
            }
            BackendLaunchResult::Attached(_) => {
                claimed.keep();
                return Err(resource_unavailable());
            }
            BackendLaunchResult::Refused(refusal) => {
                if refusal.reason_code == "community_login_mount_invalid"
                    && let Some(JsonValue::String(dir)) = refusal.message_args.get("directory")
                {
                    let agent = &spawn_request.work.agent_id;
                    let mut error = refuse(ErrorCode::PluginNotReady, &refusal.reason_code);
                    error.message = format!(
                        "Agent {agent} cannot use agent-state/{agent}/community/{dir}. Move aside any link or file in this path and retry / 代理程式 {agent} 無法使用此登入目錄，請移開路徑中的連結或檔案後重試"
                    );
                    return Err(with_spawn_code(error, &refusal.reason_code));
                }
                if resource.is_some() {
                    return Err(with_spawn_code(
                        resource_unavailable(),
                        &refusal.reason_code,
                    ));
                }
                let elapsed_ms = u64::try_from(elapsed().saturating_sub(loop_started).as_millis())
                    .unwrap_or(u64::MAX);
                if let Some(wait) = missing_lease_retry_backoff(
                    &refusal,
                    launch_attempt,
                    need.deadline.remaining_ms,
                    elapsed_ms,
                ) {
                    // The same owner can never succeed: its lease is already
                    // gone. Plan and grant again after waiting out the churn.
                    launch_attempt += 1;
                    lease_request = planner.lease_request(&need)?;
                    std::thread::sleep(wait);
                    continue;
                }
                let raw_code = match (
                    spawn_request.scope.os.as_str(),
                    refusal.message_args.get("reason"),
                ) {
                    ("windows", Some(JsonValue::String(reason)))
                        if (1..=64).contains(&reason.len())
                            && reason
                                .bytes()
                                .all(|byte| byte.is_ascii_lowercase() || byte == b'_') =>
                    {
                        reason.as_str()
                    }
                    _ => refusal.reason_code.as_str(),
                };
                let machine_code = spawn_code(raw_code);
                let mut error = with_spawn_code(
                    refuse(ErrorCode::PluginNotReady, "retained_spawn_refused"),
                    raw_code,
                );
                let said = |key: &str| match refusal.message_args.get(key) {
                    Some(JsonValue::String(value)) => Some(value.as_str()),
                    _ => None,
                };
                // No after-start-look fallback here: its two codes come from
                // the look into the sandbox after its start that the
                // shown-only view removed, so they cannot occur.
                if let Some(advice) =
                    project_autorun::refusal_text(machine_code, said("path"), said("folder"))
                        .or_else(|| {
                            project_autorun::login_refusal_sentence(
                                machine_code,
                                &spawn_request.runtime_id,
                            )
                        })
                {
                    error.message = advice;
                }
                let fields: &[&str] = refusal_detail_keys(machine_code);
                for &key in fields {
                    if let Some(JsonValue::String(value)) = refusal.message_args.get(key) {
                        let safe =
                            wefton_foundation::redact::scrub_secrets(value, &coordinator._held);
                        let short: String = safe.chars().take(512).collect();
                        error = with_detail(error, key, &short);
                    }
                }
                return Err(error);
            }
            BackendLaunchResult::Pending(_) => {
                claimed.keep();
                let _ = backend.reconcile(&spawn_request);
                if windows {
                    return Err(retained_resources(with_detail(
                        refuse(ErrorCode::PluginNotReady, "retained_spawn_pending"),
                        "send_state",
                        "not_sent",
                    )));
                }
                if resource.is_some() {
                    return Err(resource_unavailable());
                }
                return Err(with_detail(
                    refuse(ErrorCode::PluginNotReady, "retained_spawn_pending"),
                    "send_state",
                    "not_sent",
                ));
            }
        }
    };
    // A suspension committed between the pre-check and the spawn, or
    // during the spawn, must still stop this start. Re-check under the
    // same lock now, before the child is registered, bound, or sent
    // anything: on a hit, end exactly this child through its own spawn
    // handle and hand back the broker grant and the lifecycle claim.
    // The returned refusal carries the suspended-start message, so the
    // outer flow refunds the reservation like a pre-check refusal. The
    // checks are milliseconds; the spawn stays outside the lock.
    if let Err(suspended) =
        wefton_state_ports::effects::with_turn_start(coordinator._store.store(), || fence.check())
    {
        if let Some(session) = resource {
            session.revoke();
        }
        let stop = backend.stop(&spawn_request, &started.tree);
        let close = backend.close(&spawn_request, &started.tree);
        let (mut error, cleanup_failed) = report_cleanup_errors(suspended, stop, close);
        if cleanup_failed {
            // The runtime may still be alive: keep the row for
            // `session stop` instead of finishing over uncertainty.
            lifecycle_guard.keep();
            return Err(error);
        }
        if let Err(finish_error) = lifecycle_guard.finish() {
            error.details.insert(
                "retained_finish_error".into(),
                JsonValue::String(finish_error.message),
            );
        }
        return Err(error);
    }
    if let Some(session) = resource
        && (!backend.outer_bubblewrap_verified(&started)
            || session.bind_tree(&started.tree).is_err())
    {
        session.revoke();
        let stop = backend.stop(&spawn_request, &started.tree);
        let close = backend.close(&spawn_request, &started.tree);
        let close_failed = close.is_err();
        let (error, _) = report_cleanup_errors(resource_unavailable(), stop, close);
        if close_failed && spawn_request.scope.os == "windows" {
            return Err(retained_resources(error));
        }
        return Err(error);
    }
    // The stamped copy returned here is deliberately dropped. Carrying it
    // into the binding breaks the retained transport's open check, which
    // requires the started tree's owner epoch to equal the request work's
    // owner epoch (crates/transports/src/retained_process.rs); the stamp
    // overwrites the epoch with the claim fencing revision and retained
    // turns stop opening. Copying the claim ref into the run record needs
    // a channel that bypasses the binding (e.g. an evidence-only override
    // into record_open).
    if let Err(error) = lifecycle_guard.register_tree(&started.tree) {
        if let Some(session) = resource {
            session.revoke();
        }
        let stop = backend.stop(&spawn_request, &started.tree);
        let close = backend.close(&spawn_request, &started.tree);
        let close_failed = close.is_err();
        let (mut error, cleanup_failed) = report_cleanup_errors(error, stop, close);
        if close_failed && spawn_request.scope.os == "windows" {
            lifecycle_guard.keep();
            return Err(retained_resources(error));
        }
        if cleanup_failed {
            // The runtime may still be alive: keep the claim busy for
            // retry and stop instead of releasing it over uncertainty.
            lifecycle_guard.keep();
            return Err(error);
        }
        if let Err(finish_error) = lifecycle_guard.finish() {
            error.details.insert(
                "retained_finish_error".into(),
                JsonValue::String(finish_error.message),
            );
        }
        return Err(error);
    }
    let binding = RetainedRuntimeBinding::new_scoped(backend, spawn_request, started, process);
    open.retained_backend = Some(binding.clone());
    Ok(Some(Attached::Retained {
        tree: SandboxTree(Some(binding)),
        lifecycle: Some(Arc::new(lifecycle_guard)),
    }))
}

#[doc = "```compile_fail,E0451"]
#[doc = "use wefton_sessions::session_command::SessionFenceGuard;"]
#[doc = "fn forge(guard: SessionFenceGuard) -> SessionFenceGuard { let SessionFenceGuard { fence } = guard; SessionFenceGuard { fence } }"]
#[doc = "```"]
#[derive(Clone)]
pub struct SessionFenceGuard {
    fence: host_agent_lock::LockFence,
}

impl std::fmt::Debug for SessionFenceGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionFenceGuard(<redacted>)")
    }
}

impl SessionFenceGuard {
    #[allow(private_interfaces)]
    pub(crate) fn from_lock_fence(fence: host_agent_lock::LockFence) -> Self {
        Self { fence }
    }

    pub fn check(&self) -> Result<(), WeftonError> {
        self.fence.check()
    }

    pub fn is_lost(&self) -> bool {
        self.fence.is_lost()
    }
}

#[doc = "```compile_fail,E0451"]
#[doc = "use wefton_sessions::session_command::SessionCancelToken;"]
#[doc = "fn forge(token: SessionCancelToken) -> SessionCancelToken { let SessionCancelToken { fence, explicit, cancel_ref, process } = token; SessionCancelToken { fence, explicit, cancel_ref, process } }"]
#[doc = "```"]
#[derive(Clone)]
pub struct SessionCancelToken {
    fence: host_agent_lock::LockFence,
    explicit: std::sync::Arc<AtomicBool>,
    cancel_ref: String,
    process: Option<std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>>,
}

impl std::fmt::Debug for SessionCancelToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionCancelToken(<redacted>)")
    }
}

impl SessionCancelToken {
    #[allow(private_interfaces)]
    pub(crate) fn new(
        fence: host_agent_lock::LockFence,
        explicit: std::sync::Arc<AtomicBool>,
        cancel_ref: String,
        process: Option<std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>>,
    ) -> Self {
        Self {
            fence,
            explicit,
            cancel_ref,
            process,
        }
    }

    pub fn is_cancelled(&self) -> bool {
        if self.fence.is_lost() || self.explicit.load(Ordering::SeqCst) {
            return true;
        }
        match &self.process {
            Some(process) => process
                .cancellation_requested(&self.cancel_ref)
                .unwrap_or(true),
            None => false,
        }
    }

    pub fn cancel_ref(&self) -> &str {
        &self.cancel_ref
    }
}

#[allow(dead_code)]
pub(crate) struct SessionCancelHandle {
    explicit: std::sync::Arc<AtomicBool>,
}

#[allow(dead_code)]
impl SessionCancelHandle {
    pub(crate) fn new(explicit: std::sync::Arc<AtomicBool>) -> Self {
        Self { explicit }
    }

    pub(crate) fn cancel(&self) {
        self.explicit.store(true, Ordering::SeqCst);
    }
}

#[derive(Clone)]
pub struct SessionStartGuards {
    pub fence: SessionFenceGuard,
    pub cancel: SessionCancelToken,
}

#[doc = "```compile_fail,E0451"]
#[doc = "use wefton_sessions::session_command::SessionPreparedMuse;"]
#[doc = "fn forge(prepared: SessionPreparedMuse) -> SessionPreparedMuse { let SessionPreparedMuse { spawn_request, evidence, fence, cancel, lease, binder, deadline } = prepared; SessionPreparedMuse { spawn_request, evidence, fence, cancel, lease, binder, deadline } }"]
#[doc = "```"]
pub struct SessionPreparedMuse {
    spawn_request: wefton_contracts::platform_records::BackendSpawnRequest,
    evidence: PreparedMuseEvidence,
    fence: SessionFenceGuard,
    cancel: SessionCancelToken,
    lease: crate::retained_launch::SessionLeaseGuard,
    binder: Option<wefton_execution_ports::isolation_backend::OpaquePreparedBinder>,
    deadline: std::time::Instant,
    lifecycle: Option<Arc<LifecycleSessionGuard>>,
}

impl std::fmt::Debug for SessionPreparedMuse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionPreparedMuse(<redacted>)")
    }
}

impl SessionPreparedMuse {
    #[allow(private_interfaces, clippy::too_many_arguments)]
    pub(crate) fn new(
        spawn_request: wefton_contracts::platform_records::BackendSpawnRequest,
        evidence: PreparedMuseEvidence,
        fence: SessionFenceGuard,
        cancel: SessionCancelToken,
        lease: crate::retained_launch::SessionLeaseGuard,
        binder: Option<wefton_execution_ports::isolation_backend::OpaquePreparedBinder>,
        deadline: std::time::Instant,
        lifecycle: Option<Arc<LifecycleSessionGuard>>,
    ) -> Self {
        Self {
            spawn_request,
            evidence,
            fence,
            cancel,
            lease,
            binder,
            deadline,
            lifecycle,
        }
    }

    pub fn register_started_tree(
        &self,
        tree: &ProcessTreeIdentity,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        match &self.lifecycle {
            Some(guard) => guard.register_tree(tree),
            None => Err(refuse(
                ErrorCode::IntegrityFailure,
                "lifecycle_guard_missing",
            )),
        }
    }

    pub fn evidence(&self) -> &PreparedMuseEvidence {
        &self.evidence
    }

    pub fn spawn_request(&self) -> &wefton_contracts::platform_records::BackendSpawnRequest {
        &self.spawn_request
    }

    pub fn fence(&self) -> &SessionFenceGuard {
        &self.fence
    }

    pub fn cancel(&self) -> &SessionCancelToken {
        &self.cancel
    }

    pub fn lease(&self) -> &crate::retained_launch::SessionLeaseGuard {
        &self.lease
    }

    pub fn start_guards(&self) -> SessionStartGuards {
        SessionStartGuards {
            fence: self.fence.clone(),
            cancel: self.cancel.clone(),
        }
    }

    pub fn take_binder<T>(&mut self) -> Result<T, WeftonError>
    where
        T: std::any::Any + Send + Sync,
    {
        let Some(binder) = self.binder.take() else {
            return Err(turn_context_error(
                ErrorCode::InvalidInput,
                "prepared_binding_unverified",
            ));
        };
        binder
            .take_as::<T>()
            .map_err(|_| turn_context_error(ErrorCode::InvalidInput, "prepared_binding_unverified"))
    }

    pub fn check_start(
        &self,
        open: &RuntimeOpenRequest,
        now: std::time::Instant,
        now_system: std::time::SystemTime,
    ) -> Result<(), WeftonError> {
        self.fence.check()?;
        if self.cancel.is_cancelled() || now >= self.deadline {
            return Err(turn_context_error(
                ErrorCode::InvalidInput,
                "prepared_binding_cancelled",
            ));
        }
        self.lease
            .verify(
                &self.spawn_request.scope,
                &open.scope,
                &self.spawn_request.lease,
                now_system,
            )
            .map_err(|error| turn_context_error(error.code, "prepared_binding_lease_invalid"))
    }

    pub fn transfer_lease_to_started(self) {
        self.lease.transfer_to_started();
    }

    pub fn begin_dispatch(
        &self,
        open: &RuntimeOpenRequest,
        now: std::time::Instant,
        now_system: std::time::SystemTime,
        request_deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<PreparedDispatchPermit, WeftonError> {
        self.check_start(open, now, now_system)?;
        check_request_deadline(request_deadline, now_system)?;
        Ok(PreparedDispatchPermit {
            deadline: self.deadline,
        })
    }
}

fn check_request_deadline(
    deadline: &wefton_contracts::platform_records::PlatformDeadline,
    now_system: std::time::SystemTime,
) -> Result<(), WeftonError> {
    if deadline.remaining_ms == 0 || deadline.remaining_ms == u64::MAX {
        return Err(turn_context_error(
            ErrorCode::InvalidInput,
            "prepared_binding_cancelled",
        ));
    }
    if let Some(end) = deadline.absolute_not_after_utc
        && end <= now_system
    {
        return Err(turn_context_error(
            ErrorCode::InvalidInput,
            "prepared_binding_cancelled",
        ));
    }
    Ok(())
}

pub struct PreparedDispatchPermit {
    deadline: std::time::Instant,
}

impl std::fmt::Debug for PreparedDispatchPermit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PreparedDispatchPermit(<redacted>)")
    }
}

#[cfg(feature = "test-runtime")]
struct FixtureHandle {
    lost: std::sync::Arc<AtomicBool>,
}

#[cfg(feature = "test-runtime")]
impl wefton_feature_ports::agents::AgentLockHandle for FixtureHandle {
    fn path(&self) -> std::path::PathBuf {
        "/fixture/lock".into()
    }

    fn token(&self) -> String {
        "t".into()
    }

    fn lost(&self) -> bool {
        self.lost.load(Ordering::SeqCst)
    }

    fn is_held(&self) -> bool {
        true
    }

    fn heartbeat(&self) -> Result<(), WeftonError> {
        Ok(())
    }

    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

#[cfg(feature = "test-runtime")]
impl SessionPreparedMuse {
    #[allow(clippy::too_many_arguments)]
    pub fn test_fixture(
        spawn_request: wefton_contracts::platform_records::BackendSpawnRequest,
        evidence: PreparedMuseEvidence,
        state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
        work: wefton_contracts::platform_tree_records::WorkIdentity,
        lease: wefton_contracts::platform_policy_records::InstallationLease,
        lost: std::sync::Arc<AtomicBool>,
        explicit: std::sync::Arc<AtomicBool>,
        deadline: std::time::Instant,
    ) -> Result<Self, WeftonError> {
        let fence = host_agent_lock::fence_for_test_runtime(Box::new(FixtureHandle { lost }));
        let guard = lifecycle_guard::fixture_guard(&spawn_request.work, &spawn_request.deadline)?;
        let owner = crate::retained_launch::RetainedLaunchLease::new(
            state.clone().as_ref(),
            work,
            "work:fixture".into(),
            lease,
        )
        .into_owned(state)?;
        Ok(Self::new(
            spawn_request.clone(),
            evidence,
            SessionFenceGuard::from_lock_fence(fence.clone()),
            SessionCancelToken::new(fence, explicit, spawn_request.cancel_ref.clone(), None),
            crate::retained_launch::SessionLeaseGuard::from_committed(owner),
            None,
            deadline,
            Some(guard),
        ))
    }
}

impl PreparedDispatchPermit {
    pub fn confirm(
        &self,
        session: &SessionPreparedMuse,
        open: &RuntimeOpenRequest,
        now: std::time::Instant,
        now_system: std::time::SystemTime,
        request_deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<(), WeftonError> {
        if session.deadline != self.deadline || now >= self.deadline {
            return Err(turn_context_error(
                ErrorCode::InvalidInput,
                "prepared_binding_cancelled",
            ));
        }
        session.check_start(open, now, now_system)?;
        check_request_deadline(request_deadline, now_system)
    }
}

#[allow(dead_code)]
#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_windows_muse(
    open: &mut RuntimeOpenRequest,
    spawn_request: wefton_contracts::platform_records::BackendSpawnRequest,
    lease_guard: crate::retained_launch::SessionLeaseGuard,
    binder: Option<wefton_execution_ports::isolation_backend::OpaquePreparedBinder>,
    process: Option<std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>>,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
    fence: &host_agent_lock::LockFence,
    explicit: std::sync::Arc<AtomicBool>,
    lifecycle: Option<Arc<LifecycleSessionGuard>>,
) -> Result<PreparedWindowsMuse, WeftonError> {
    fence.check()?;
    let now = clock
        .deadline_after(std::time::Duration::ZERO)
        .ok_or_else(|| {
            turn_context_error(
                ErrorCode::Unsupported,
                "runtime_launch_deadline_unavailable",
            )
        })?;
    let evidence =
        PreparedMuseEvidence::new(spawn_request.clone(), open, now).map_err(|error| {
            turn_context_error(
                error.code,
                error
                    .details
                    .get("reason")
                    .and_then(|value| match value {
                        JsonValue::String(reason) => Some(reason.as_str()),
                        _ => None,
                    })
                    .unwrap_or("prepared_binding_mismatch"),
            )
        })?;
    let session = SessionPreparedMuse::new(
        spawn_request,
        evidence.clone(),
        SessionFenceGuard::from_lock_fence(fence.clone()),
        SessionCancelToken::new(
            fence.clone(),
            explicit,
            open.cancellation_ref.clone(),
            process,
        ),
        lease_guard,
        binder,
        open.deadline.expires_at,
        lifecycle,
    );
    fence.check()?;
    let prepared = PreparedWindowsMuse::seal(evidence, session);
    open.prepared_windows_muse = Some(prepared.clone());
    debug_assert!(open.retained_backend.is_none());
    Ok(prepared)
}

pub(super) fn abandon(attached: &mut Attached) -> &'static str {
    let (tree, lifecycle) = match attached {
        Attached::Retained { tree, lifecycle } => (tree, lifecycle),
        Attached::Prepared {
            prepared,
            lifecycle,
        } => {
            let outcome = if prepared.abandon() {
                "released"
            } else {
                "already_consumed"
            };
            if let Some(guard) = lifecycle.take() {
                let _ = guard.finish();
            }
            return outcome;
        }
    };
    let result = tree.end().unwrap_or("already_closed");
    if let Some(guard) = lifecycle.take() {
        if matches!(result, "stop_failed" | "close_failed") {
            // Cleanup is unconfirmed: keep the row for stop instead of
            // releasing the claim over a possibly live runtime.
            guard.keep();
        } else {
            let _ = guard.finish();
        }
    }
    result
}

#[cfg(test)]
mod prepared_guard_tests {
    use super::*;

    struct FakeHandle {
        lost: std::sync::Arc<AtomicBool>,
    }

    impl wefton_feature_ports::agents::AgentLockHandle for FakeHandle {
        fn path(&self) -> std::path::PathBuf {
            "/fixture/lock".into()
        }

        fn token(&self) -> String {
            "t".into()
        }

        fn lost(&self) -> bool {
            self.lost.load(Ordering::SeqCst)
        }

        fn is_held(&self) -> bool {
            true
        }

        fn heartbeat(&self) -> Result<(), WeftonError> {
            Ok(())
        }

        fn release(self: Box<Self>) -> Result<(), WeftonError> {
            Ok(())
        }
    }

    #[test]
    fn fence_loss_and_explicit_cancel_close_the_token() {
        let lost = std::sync::Arc::new(AtomicBool::new(false));
        let fence = host_agent_lock::fence_for_test(Box::new(FakeHandle { lost: lost.clone() }));
        let guard = SessionFenceGuard::from_lock_fence(fence.clone());
        let explicit = std::sync::Arc::new(AtomicBool::new(false));
        let token =
            SessionCancelToken::new(fence.clone(), explicit.clone(), "cancel-1".into(), None);
        assert!(guard.check().is_ok());
        assert!(!token.is_cancelled());
        SessionCancelHandle::new(explicit).cancel();
        assert!(token.is_cancelled());
        let token = SessionCancelToken::new(
            fence,
            std::sync::Arc::new(AtomicBool::new(false)),
            "cancel-1".into(),
            None,
        );
        lost.store(true, Ordering::SeqCst);
        assert!(guard.check().is_err());
        assert!(guard.is_lost());
        assert!(token.is_cancelled());
    }

    #[test]
    fn fourstart_discards_backend_prose() {
        for (raw, code) in [
            (
                "linux_login_lock_busy holder=agent_1 since=123",
                "linux_login_lock_busy",
            ),
            (
                "linux_login_bad_permissions: /private/location",
                "linux_login_bad_permissions",
            ),
            ("", "backend_reason_unavailable"),
            ("bad=value", "backend_reason_unavailable"),
        ] {
            let err = with_spawn_code(
                refuse(ErrorCode::PluginNotReady, "retained_spawn_refused"),
                raw,
            );
            assert_eq!(err.details["machine_code"], JsonValue::String(code.into()));
            assert!(!format!("{err:?}").contains("/private"));
        }
    }

    #[test]
    fn launch_refusals_keep_the_phase_and_changed_runtime_details() {
        assert_eq!(
            refusal_detail_keys("launch_deadline"),
            &["stage", "phase_ms"]
        );
        assert_eq!(refusal_detail_keys("relay_start_failed"), &["stage"]);
        assert_eq!(
            refusal_detail_keys("windows_disk_sample_unconfirmed"),
            &["unconfirmed_step", "refused_path", "phase_ms"]
        );
        assert_eq!(
            refusal_detail_keys("runtime_identity_changed"),
            &["field", "path"]
        );
    }

    #[test]
    fn setup_failure_forwards_launcher_stderr() {
        for reason in ["bubblewrap_setup_failed", "outer_bubblewrap_unverified"] {
            let keys = refusal_detail_keys(reason);
            assert!(keys.contains(&"elapsed_ms"), "{reason}");
            assert!(keys.contains(&"bwrap_stderr"), "{reason}");
            assert!(keys.contains(&"scope_result"), "{reason}");
            assert!(keys.contains(&"scope_unit"), "{reason}");
        }
        assert!(!refusal_detail_keys("relay_start_failed").contains(&"bwrap_stderr"));
        assert!(refusal_detail_keys("something_else").is_empty());
        for code in project_autorun::FINAL_REFUSALS {
            assert_eq!(refusal_detail_keys(code), &["path"]);
        }
    }

    #[test]
    fn sandbox_user_scope_unavailable_forwards_a_rendered_cause() {
        // The cause is prose, so it travels as `cause_message`: the leader
        // line renders that key quoted, while `cause` only fits a code.
        assert_eq!(
            refusal_detail_keys("sandbox_user_scope_unavailable"),
            &["cause_message"]
        );
    }
}

#[cfg(test)]
mod missing_lease_retry_tests {
    use super::*;
    use std::time::Duration;
    use wefton_contracts::platform_records::{PlatformError, PlatformErrorClass, PlatformScope};

    fn missing_lease() -> PlatformError {
        PlatformError {
            interface_revision: "test".into(),
            schema_version: 1,
            request_id: "req-1".into(),
            scope: PlatformScope {
                os: "linux".into(),
                user_identity: "test".into(),
                data_dir_identity: "test".into(),
                project_id: None,
            },
            class: PlatformErrorClass::Unconfirmed,
            reason_code: "linux_authorization_unconfirmed".into(),
            retryable: false,
            phase: "linux_spawn".into(),
            deadline_exceeded: false,
            owned_identity: None,
            message_key: "test".into(),
            message_args: BTreeMap::from([(
                "unconfirmed_step".into(),
                JsonValue::String("retained_run_lease_missing".into()),
            )]),
            remedy_key: "test".into(),
        }
    }

    #[test]
    fn retries_a_vanished_run_lease_with_backoff() {
        // A launch whose run lease vanished between the grant and the read
        // gets one more attempt after a short wait; a second miss waits
        // out the burst before the last attempt.
        assert_eq!(
            missing_lease_retry_backoff(&missing_lease(), 0, 60_000, 500),
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            missing_lease_retry_backoff(&missing_lease(), 1, 60_000, 2_000),
            Some(Duration::from_secs(20))
        );
        // Still bounded: no third retry, and a tight deadline fails clearly
        // instead of sleeping past it (both for the short and the long wait).
        assert_eq!(
            missing_lease_retry_backoff(&missing_lease(), 2, 600_000, 2_000),
            None
        );
        assert_eq!(
            missing_lease_retry_backoff(&missing_lease(), 0, 5_000, 1_000),
            None
        );
        assert_eq!(
            missing_lease_retry_backoff(&missing_lease(), 1, 25_000, 1_000),
            None
        );
    }

    #[test]
    fn regrant_attempts_mint_their_own_outbox_key() {
        let first = lease_obligation_key("proj", "sess", "turn-1", 0);
        // The first grant of a turn keeps the long-standing key format.
        assert!(first.starts_with("audit.obligation/"));
        assert_ne!(first, lease_obligation_key("proj", "sess", "turn-1", 1));
        assert_ne!(
            lease_obligation_key("proj", "sess", "turn-1", 1),
            lease_obligation_key("proj", "sess", "turn-1", 2)
        );
        // Different turns still differ.
        assert_ne!(first, lease_obligation_key("proj", "sess", "turn-2", 0));
    }

    #[test]
    fn other_authorization_failures_fail_at_once() {
        let mut other = missing_lease();
        other.reason_code = "linux_authorization_deadline".into();
        assert_eq!(missing_lease_retry_backoff(&other, 0, 60_000, 500), None);
        let mut other = missing_lease();
        other.message_args.insert(
            "unconfirmed_step".into(),
            JsonValue::String("acquire_decision".into()),
        );
        assert_eq!(missing_lease_retry_backoff(&other, 0, 60_000, 500), None);
        let mut other = missing_lease();
        other.message_args.remove("unconfirmed_step");
        assert_eq!(missing_lease_retry_backoff(&other, 0, 60_000, 500), None);
    }

    fn cleanup_error(message: &str) -> WeftonError {
        WeftonError {
            code: ErrorCode::IoError,
            message: message.into(),
            details: BTreeMap::new(),
        }
    }

    #[test]
    fn failed_registration_reports_cleanup_errors() {
        // Both the primary refusal and the cleanup uncertainty travel on
        // the error, and any failed cleanup keeps the claim busy.
        let primary = refuse(ErrorCode::Conflict, "linux_launch_binding_changed");
        let (error, failed) = report_cleanup_errors(
            primary,
            Err(cleanup_error("stop refused")),
            Err(cleanup_error("close refused")),
        );
        assert!(failed);
        assert_eq!(
            error.details.get("retained_stop_error"),
            Some(&JsonValue::String("stop refused".into()))
        );
        assert_eq!(
            error.details.get("retained_close_error"),
            Some(&JsonValue::String("close refused".into()))
        );
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("linux_launch_binding_changed".into())),
            "the primary refusal stays"
        );
        let (error, failed) =
            report_cleanup_errors(refuse(ErrorCode::Conflict, "busy"), Ok(()), Ok(()));
        assert!(!failed);
        assert!(!error.details.contains_key("retained_stop_error"));
        assert!(!error.details.contains_key("retained_close_error"));
    }
}
