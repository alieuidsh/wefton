use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_contracts::platform_tree_records::{
    OwnedScopeEvidence, TreeCloseMode, TreeCloseRequest, TreeCloseResult, TreeCloseStatus,
    TreeLivenessRequest, TreeLivenessResult, TreeLivenessStatus,
};
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::owner_process::OwnerProcessStatus;
use wefton_execution_ports::process::ProcessPort;

pub(super) fn expired(clock: &dyn ClockPort, deadline: &PlatformDeadline) -> bool {
    deadline.remaining_ms == 0
        || (matches!(
            deadline.clock_evidence,
            ClockEvidence::Verified | ClockEvidence::VerifiedWithBaseline { .. }
        ) && deadline
            .absolute_not_after_utc
            .is_some_and(|end| clock.now() >= end))
}

/// The record carries nothing a look could start from.
const NO_PROCESS_CAUSE: &str = "the record names no process";
/// The clock ran out before the look answered.
const DEADLINE_PASSED_CAUSE: &str = "the deadline passed before the look was done";
/// The answer's envelope or evidence names a different request.
const FOREIGN_ANSWER_CAUSE: &str = "the answer belongs to another request";
/// A fresh look answered Unconfirmed without saying why.
const UNKNOWN_LOOK_CAUSE: &str = "the look could not confirm the recorded process";

fn unconfirmed_liveness(request: &TreeLivenessRequest, cause: String) -> TreeLivenessResult {
    TreeLivenessResult {
        interface_revision: request.interface_revision.clone(),
        schema_version: request.schema_version,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        reason_code: request.reason_code.clone(),
        status: TreeLivenessStatus::Unconfirmed,
        evidence: vec![],
        cause: Some(cause),
    }
}

/// A failed look's (or failed owner probe's) code and message, scrubbed the
/// way error texts are.
fn failure_cause(error: &wefton_foundation::core_error::WeftonError) -> String {
    let held = wefton_foundation::redact::held_value_registry();
    let message = wefton_foundation::redact::scrub_secrets(&error.message, &held);
    let text = format!("{:?}: {message}", error.code);
    wefton_foundation::redact::scrub_secrets(&text, &held)
}

enum LocalLivenessOutcome {
    Final(TreeLivenessResult),
    FallbackEligible {
        result: TreeLivenessResult,
        remaining_ms: u64,
    },
}

fn evaluate_local_liveness(
    process: &dyn ProcessPort,
    clock: &dyn ClockPort,
    request: &TreeLivenessRequest,
) -> LocalLivenessOutcome {
    if request.scope != request.tree.scope
        || request.tree.tree_id.is_empty()
        || request.tree.supervision_ref.is_empty()
        || request.tree.mechanism_evidence_ref.is_empty()
        || request.tree.root_pid == 0
        || request.tree.root_start_identity.is_empty()
    {
        return LocalLivenessOutcome::Final(unconfirmed_liveness(
            request,
            NO_PROCESS_CAUSE.to_owned(),
        ));
    }
    if expired(clock, &request.deadline) {
        return LocalLivenessOutcome::Final(unconfirmed_liveness(
            request,
            DEADLINE_PASSED_CAUSE.to_owned(),
        ));
    }
    let mut fresh = request.clone();
    fresh.fresh = true;
    fresh.deadline.remaining_ms = fresh.deadline.remaining_ms.min(20_000);
    let elapsed = clock.elapsed_origin();
    let result = match process.check_fresh_identity(&fresh) {
        Ok(result) => result,
        Err(error) => {
            return LocalLivenessOutcome::Final(unconfirmed_liveness(
                request,
                failure_cause(&error),
            ));
        }
    };
    let used_ms = u64::try_from(elapsed().as_millis()).unwrap_or(u64::MAX);
    if expired(clock, &fresh.deadline) || used_ms >= fresh.deadline.remaining_ms {
        return LocalLivenessOutcome::Final(unconfirmed_liveness(
            request,
            DEADLINE_PASSED_CAUSE.to_owned(),
        ));
    }
    if result.interface_revision != request.interface_revision
        || result.schema_version != request.schema_version
        || result.request_id != request.request_id
        || result.scope != request.scope
        || result.reason_code != request.reason_code
    {
        return LocalLivenessOutcome::Final(unconfirmed_liveness(
            request,
            FOREIGN_ANSWER_CAUSE.to_owned(),
        ));
    }
    if matches!(
        result.status,
        TreeLivenessStatus::AliveMatch | TreeLivenessStatus::Dead
    ) {
        if !result.evidence.iter().any(|e| {
            e.owned_scope == request.tree.supervision_ref
                && e.evidence_ref == request.tree.mechanism_evidence_ref
        }) {
            return LocalLivenessOutcome::Final(unconfirmed_liveness(
                request,
                FOREIGN_ANSWER_CAUSE.to_owned(),
            ));
        }
        return LocalLivenessOutcome::Final(result);
    }
    if result.status == TreeLivenessStatus::Unconfirmed {
        let remaining_ms = fresh.deadline.remaining_ms.saturating_sub(used_ms);
        if remaining_ms > 0 {
            let mut result = result;
            if result.cause.is_none() {
                result.cause = Some(UNKNOWN_LOOK_CAUSE.to_owned());
            }
            return LocalLivenessOutcome::FallbackEligible {
                result,
                remaining_ms,
            };
        }
    }
    LocalLivenessOutcome::Final(result)
}

pub(super) fn tree_liveness(
    process: &dyn ProcessPort,
    clock: &dyn ClockPort,
    request: &TreeLivenessRequest,
) -> TreeLivenessResult {
    match evaluate_local_liveness(process, clock, request) {
        LocalLivenessOutcome::Final(result)
        | LocalLivenessOutcome::FallbackEligible { result, .. } => result,
    }
}

/// Fresh tree liveness check with validated owner-process fallback.
///
/// Only runs the owner-process fallback when request/scope/evidence validation succeeded and
/// `check_fresh_identity` reported `Unconfirmed` (unavailable local tracking). For full
/// process-group handles (`process-group:...`), `NativeTreeSupervisor::check_fresh_identity`
/// performs group-wide verification itself so a root-only probe cannot mask live descendants.
pub(super) fn probe_tree_liveness(
    process: &dyn ProcessPort,
    clock: &dyn ClockPort,
    request: &TreeLivenessRequest,
) -> TreeLivenessResult {
    let (mut live, remaining_ms) = match evaluate_local_liveness(process, clock, request) {
        LocalLivenessOutcome::Final(result) => return result,
        LocalLivenessOutcome::FallbackEligible {
            result,
            remaining_ms,
        } => (result, remaining_ms),
    };
    if request.tree.supervision_ref.starts_with("process-group:") {
        return live;
    }
    let mut probe_deadline = request.deadline.clone();
    probe_deadline.remaining_ms = remaining_ms;
    if expired(clock, &probe_deadline) {
        return unconfirmed_liveness(request, DEADLINE_PASSED_CAUSE.to_owned());
    }
    let elapsed = clock.elapsed_origin();
    let owner_status = match process.probe_owner_process(
        request.tree.root_pid,
        &request.tree.root_start_identity,
        &probe_deadline,
    ) {
        Ok(owner_status) => owner_status,
        Err(error) => {
            live.cause = Some(failure_cause(&error));
            return live;
        }
    };
    let used_ms = u64::try_from(elapsed().as_millis()).unwrap_or(u64::MAX);
    if expired(clock, &probe_deadline) || used_ms >= probe_deadline.remaining_ms {
        return unconfirmed_liveness(request, DEADLINE_PASSED_CAUSE.to_owned());
    }
    match owner_status {
        OwnerProcessStatus::AliveMatch => {
            live.status = TreeLivenessStatus::AliveMatch;
            live.evidence = vec![OwnedScopeEvidence {
                owned_scope: request.tree.supervision_ref.clone(),
                evidence_ref: request.tree.mechanism_evidence_ref.clone(),
                observed_at: clock.now(),
            }];
            live.cause = None;
        }
        OwnerProcessStatus::Dead => {
            live.status = TreeLivenessStatus::Dead;
            live.evidence = vec![OwnedScopeEvidence {
                owned_scope: request.tree.supervision_ref.clone(),
                evidence_ref: request.tree.mechanism_evidence_ref.clone(),
                observed_at: clock.now(),
            }];
            live.cause = None;
        }
        OwnerProcessStatus::IdentityMismatch => {
            live.status = TreeLivenessStatus::IdentityMismatch;
            live.evidence.clear();
            live.cause = None;
        }
        OwnerProcessStatus::Unconfirmed => {
            live.status = TreeLivenessStatus::Unconfirmed;
            live.evidence.clear();
            if live.cause.is_none() {
                live.cause = Some(UNKNOWN_LOOK_CAUSE.to_owned());
            }
        }
    }
    live
}

pub(super) fn tree_close(
    process: &dyn ProcessPort,
    clock: &dyn ClockPort,
    request: &TreeCloseRequest,
) -> TreeCloseResult {
    let unconfirmed = || TreeCloseResult {
        interface_revision: request.interface_revision.clone(),
        schema_version: request.schema_version,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        reason_code: request.reason_code.clone(),
        status: TreeCloseStatus::CleanupUnconfirmed,
        tree_id: request.tree.tree_id.clone(),
        verified_scopes: vec![],
        unconfirmed_scopes: vec![request.tree.supervision_ref.clone()],
        exit_code: None,
        signal: None,
        pending_operation_id: None,
    };
    let mut deadline = request.deadline.clone();
    if matches!(request.mode, TreeCloseMode::Cancel) {
        deadline.remaining_ms = deadline.remaining_ms.min(5_000);
    }
    let elapsed = clock.elapsed_origin();
    let probe = TreeLivenessRequest {
        interface_revision: request.interface_revision.clone(),
        schema_version: request.schema_version,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        reason_code: request.reason_code.clone(),
        tree: request.tree.clone(),
        fresh: true,
        deadline: deadline.clone(),
    };
    let tree = &request.tree;
    // A leadership registration represents its process alone. Never
    // extrapolate root death to a native group or job.
    let leader = tree.scope.project_id.as_ref().is_some_and(|project| {
        tree.tree_id == format!("leader:{project}")
            && tree.reason_code == "leader_acquire"
            && tree.launch_version_ref == "leader"
            && tree.supervision_mechanism
                == wefton_contracts::platform_tree_records::SupervisionMechanism::ProcessGroup
            && tree.supervision_ref
                == format!("leader:{project}:{}:{}", tree.boot_identity, tree.root_pid)
            && tree.mechanism_evidence_ref == tree.supervision_ref
    });
    let live = if leader {
        probe_tree_liveness(process, clock, &probe)
    } else {
        tree_liveness(process, clock, &probe)
    };
    if leader && live.status == TreeLivenessStatus::Dead {
        let mut result = unconfirmed();
        result.status = TreeCloseStatus::AlreadyGone;
        result.verified_scopes.push(tree.supervision_ref.clone());
        result.unconfirmed_scopes.clear();
        return result;
    }
    if leader && live.status == TreeLivenessStatus::AliveMatch {
        return unconfirmed();
    }
    if live.status == TreeLivenessStatus::IdentityMismatch {
        let mut result = unconfirmed();
        result.status = TreeCloseStatus::Refused;
        return result;
    }
    if !matches!(
        live.status,
        TreeLivenessStatus::AliveMatch | TreeLivenessStatus::Dead
    ) {
        return unconfirmed();
    }
    let elapsed_ms = u64::try_from(elapsed().as_millis()).unwrap_or(u64::MAX);
    deadline.remaining_ms = deadline.remaining_ms.saturating_sub(elapsed_ms);
    if expired(clock, &deadline) {
        return unconfirmed();
    }
    let mut bounded = request.clone();
    bounded.deadline = deadline;
    let Ok(result) = process.close_tree(&bounded) else {
        return unconfirmed();
    };
    if result.interface_revision != request.interface_revision
        || result.schema_version != request.schema_version
        || result.request_id != request.request_id
        || result.scope != request.scope
        || result.reason_code != request.reason_code
        || result.tree_id != request.tree.tree_id
    {
        return unconfirmed();
    }
    if matches!(
        result.status,
        TreeCloseStatus::VerifiedDead | TreeCloseStatus::AlreadyGone
    ) && (expired(clock, &bounded.deadline)
        || elapsed().as_millis()
            >= u128::from(bounded.deadline.remaining_ms.saturating_add(elapsed_ms))
        || !result.unconfirmed_scopes.is_empty()
        || result.pending_operation_id.is_some()
        || !result
            .verified_scopes
            .iter()
            .any(|scope| scope == &request.tree.supervision_ref))
    {
        let mut held = unconfirmed();
        held.pending_operation_id = result.pending_operation_id;
        return held;
    }
    result
}
