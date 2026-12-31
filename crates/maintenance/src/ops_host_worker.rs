use super::*;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{StatePorts, StoredRecord};

/// In-process bounded host-retention worker: re-reads the claim under the
/// object-lease lock before any delete (owner token, pid and start identity),
/// prunes ended-turn files for every project of the host, records the finish time
/// and releases its own claim. A rerun with the same token after a finish is
/// idempotent (no second pass). A token mismatch never deletes and never
/// releases a replacement owner. The worker never spawns or kills processes;
/// it runs in the caller's bounded thread and holds no resident state.
/// The stable outcome code for a skipped host Data step, if it skipped:
/// transient lock contention defers the run, while an unavailable boundary
/// or project store skips permanently for this window. The claim path
/// classifies these codes into `Deferred` or `Skipped`; they are internal
/// signals and never surface as failure codes.
fn host_data_skip_code(
    result: &crate::ops_retention_host::HostRetentionResult,
) -> Option<&'static str> {
    use crate::ops_retention_host::HostStepOutcome;
    let HostStepOutcome::Data(data) = result.counts.get("data")? else {
        return None;
    };
    match data.skipped {
        Some(crate::ops_retention_data::RetentionSkip::MaintenanceRunning) => {
            Some(super::DATA_DEFERRED_REASON)
        }
        Some(crate::ops_retention_data::RetentionSkip::FilesystemBoundaryUnavailable) => {
            Some(super::DATA_SKIPPED_REASONS[0])
        }
        Some(crate::ops_retention_data::RetentionSkip::ProjectStoreUnavailable) => {
            Some(super::DATA_SKIPPED_REASONS[1])
        }
        None => None,
    }
}

/// This pass's own `maintenance.host_pass` audit event, when the pass
/// appended it: its time and audit sequence. Delivery evidence only:
/// status clears by the claim's pass tick against the failure's tick,
/// however old the delivery is and whether the event landed or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PassEvidence {
    pub at: std::time::SystemTime,
    pub seq: u64,
}

#[allow(clippy::too_many_arguments)]
pub fn run_host_retention_worker(
    state: &dyn wefton_state_ports::store::StatePorts,
    process: &dyn wefton_execution_ports::process::ProcessPort,
    engine: &dyn wefton_execution_ports::isolation_backend::IsolationBackend,
    agents: &dyn wefton_feature_ports::agents::AgentService,
    lease: &dyn wefton_state_ports::store::object_lease::ObjectLeasePort,
    probe: &dyn wefton_state_ports::store::object_lease::OwnerIdentityProbe,
    request: &crate::ops_schedule::RetentionStartRequest,
    token: &str,
    warn: &mut (dyn FnMut(&str) + Send),
) -> Result<Option<PassEvidence>, wefton_foundation::core_error::WeftonError> {
    if token.is_empty() {
        return Err(host_claim_error(
            wefton_foundation::core_error::ErrorCode::Forbidden,
            "host_retention_claim_superseded",
        ));
    }
    let claim_id = host_claim_id(&request.host_root)?;
    let lease_id = host_lease_object_id(&request.host_root)?;
    let store = state.store();
    let guard = match lease.take(&lease_id) {
        Ok(guard) => guard,
        Err(_) => {
            return Err(host_claim_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                "host_retention_lease_unavailable",
            ));
        }
    };
    let record = match store.get(HOST_RETENTION_CLAIM_COLLECTION, &claim_id) {
        Ok(record) => record,
        Err(_) => {
            let _ = guard.release();
            return Err(host_claim_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                "host_retention_claim_unreadable",
            ));
        }
    };
    let Some(record) = record else {
        let _ = guard.release();
        return Err(host_claim_error(
            wefton_foundation::core_error::ErrorCode::Forbidden,
            "host_retention_claim_superseded",
        ));
    };
    let Some(claim) = parse_host_claim(&record) else {
        let _ = guard.release();
        return Err(host_claim_error(
            wefton_foundation::core_error::ErrorCode::IntegrityFailure,
            "host_retention_claim_corrupt",
        ));
    };
    let (current_pid, current_started) = probe.current();
    if claim.token != token || claim.pid != current_pid || claim.started_at != current_started {
        let _ = guard.release();
        return Err(host_claim_error(
            wefton_foundation::core_error::ErrorCode::Forbidden,
            "host_retention_claim_superseded",
        ));
    }
    // Retain the object lease from authorization through the last
    // destructive action and the finish CAS. A token alone is replayable.
    let result = (|| {
        let listed = state.store().list_bounded(
            "projects",
            &|_| true,
            HOST_RETENTION_MAX_PROJECTS,
            HOST_RETENTION_MAX_PROJECTS,
        );
        let rows = match listed {
            Ok(wefton_state_ports::store::Bounded::Complete(rows)) => rows,
            Ok(wefton_state_ports::store::Bounded::Exceeded { .. }) => {
                return Err(host_claim_error(
                    wefton_foundation::core_error::ErrorCode::LimitExceeded,
                    "host_retention_projects_capped",
                ));
            }
            Err(_) => {
                return Err(host_claim_error(
                    wefton_foundation::core_error::ErrorCode::IoError,
                    "host_retention_claim_unreadable",
                ));
            }
        };
        let targets: Vec<wefton_feature_ports::projects::ProjectRecord> = if rows.is_empty() {
            vec![request.project.clone()]
        } else {
            rows.iter()
                .map(|row| {
                    let name = match row.fields.get("name") {
                        Some(JsonValue::String(name)) if !name.is_empty() => name.clone(),
                        _ => row.id.clone(),
                    };
                    let repo = match row.fields.get("repo") {
                        Some(JsonValue::String(repo)) if !repo.is_empty() => Some(repo.clone()),
                        _ => None,
                    };
                    let policy = row.fields.get("policy").cloned().unwrap_or(JsonValue::Null);
                    wefton_feature_ports::projects::ProjectRecord {
                        id: row.id.clone(),
                        name,
                        repo,
                        policy,
                        created_at: std::time::SystemTime::UNIX_EPOCH,
                    }
                })
                .collect()
        };
        for project in &targets {
            let host_request = crate::ops_retention_host::HostRetentionRequest {
                data_dir: request.data_dir.clone(),
                project: project.clone(),
                actor: "system:maintenance".to_string(),
                dry_run: false,
                include: vec![crate::ops_retention_host::PruneTarget::Data],
                host_root: Some(request.host_root.clone()),
                lock_held: false,
                now: request.now,
            };
            guard.heartbeat()?;
            let result = crate::ops_retention_host::prune_host_resources(
                state,
                process,
                engine,
                agents,
                &host_request,
            )?;
            // A skipped Data step (unavailable boundary, held lock,
            // unavailable project store) records no pass: the next due tick
            // retries instead of suppressing a full interval. The skip
            // code is classified by the claim path into `Deferred` (held
            // lock) or `Skipped` (anything else), never a failure.
            if let Some(code) = host_data_skip_code(&result) {
                return Err(host_claim_error(ErrorCode::IoError, code));
            }
        }
        guard.heartbeat()?;
        let finished = HostClaim {
            token: String::new(),
            pid: 0,
            started_at: None,
            claimed_at: None,
            last_pass: Some(request.now),
        };
        let mut pending = host_claim_fields(&finished);
        pending.insert(
            PENDING.into(),
            JsonValue::Number(JsonNumber::Unsigned(targets.len() as u64)),
        );
        let finished = store
            .update(
                HOST_RETENTION_CLAIM_COLLECTION,
                &claim_id,
                Some(record.version),
                &mut |draft| {
                    draft.fields.append(&mut pending);
                    Ok(None)
                },
            )
            .map_err(|error| {
                if is_store_conflict(&error) {
                    host_claim_error(ErrorCode::Forbidden, "host_retention_claim_superseded")
                } else {
                    claim_unreadable()
                }
            })?;
        // The finish is durable. Completion runs status-first inside
        // delivery: a status error fails the pass (the pending marker stays
        // for recovery), while missing evidence returns None without
        // failing and recovery delivers the event later.
        let (_, evidence) = deliver_completion(state, request, finished.value, false, warn)?;
        Ok(evidence)
    })();
    let released = guard.release();
    if result.is_err() {
        let _ = release_host_retention_claim(state, lease, &request.host_root, token);
    }
    match result {
        Ok(evidence) => released.map(|()| evidence),
        Err(error) => Err(error),
    }
}

pub(super) const PENDING: &str = "pending_host_pass_projects";
const PASS_EVIDENCE_PENDING: &str =
    "host retention audit event not yet recorded; will retry / 主機保留稽核事件尚未記錄；將重試";

pub(super) fn claim_unreadable() -> WeftonError {
    host_claim_error(ErrorCode::IoError, "host_retention_claim_unreadable")
}

/// Complete one finished pass in status-first order: (a) the atomic
/// status finish keyed by this pass's original start tick, (b) the audit
/// evidence carrying the tick, (c) the pending marker. A crash or error
/// at any step leaves the marker, so the next tick resumes from the step
/// that did not finish: the finish is idempotent (same fields twice) and
/// recovery dedupes already-delivered evidence by pass id. A status error
/// propagates so the caller returns it; missing evidence never fails the
/// pass and never becomes a host failure — live delivery and recovery warn
/// that the evidence is pending, and both retry next tick.
/// A stuck marker removal stays silent too: visible state is already
/// correct and the next tick resumes.
pub(super) fn deliver_completion(
    state: &dyn StatePorts,
    request: &RetentionStartRequest,
    record: StoredRecord,
    recovering: bool,
    warn: &mut (dyn FnMut(&str) + Send),
) -> Result<(StoredRecord, Option<PassEvidence>), WeftonError> {
    let Some(projects) = record.fields.get(PENDING) else {
        return Ok((record, None));
    };
    if !matches!(projects, JsonValue::Number(JsonNumber::Unsigned(n)) if *n <= HOST_RETENTION_MAX_PROJECTS as u64)
        || parse_host_claim(&record).is_none_or(|claim| !claim.token.is_empty())
    {
        return Err(claim_unreadable());
    }
    // (a) Status first. The pending marker stays on error, so recovery
    // retries the same finish next tick.
    let start_tick = claim_pass_tick(&record);
    finish_host_pass(state, request, start_tick, warn).map_err(|()| claim_unreadable())?;
    let pass = JsonValue::String(format!("{}-{}", record.id, record.version));
    let scope = JsonValue::String(request.host_root.to_string_lossy().into_owned());
    let pass_tick = JsonValue::Number(JsonNumber::Unsigned(start_tick));
    // (b) Evidence after status. Recovery skips the append when this pass
    // already delivered (crash between append and marker removal); any
    // read or append error keeps the marker for the next tick instead of
    // failing anything.
    let seen = if recovering {
        match state
            .audit()
            .read_actions(&["maintenance.host_pass"], &mut |_| {})
        {
            Ok(events) => events
                .iter()
                .find(|event| {
                    event.actor == "system:maintenance"
                        && event.scope == scope
                        && matches!(&event.data, JsonValue::Object(data) if data.get("passId") == Some(&pass))
                })
                .map(|event| (event.ts, event.seq)),
            Err(_) => {
                warn(HOST_AUDIT_EVIDENCE_LOST);
                return Ok((record, None));
            }
        }
    } else {
        None
    };
    let evidence = if let Some((at, seq)) = seen {
        Some(PassEvidence { at, seq })
    } else {
        let event = match wefton_state_ports::audit::sanitize_audit_event(
            "system:maintenance",
            "maintenance.host_pass",
            &scope,
            &JsonValue::Null,
            &JsonValue::Object(
                [
                    ("projects".into(), projects.clone()),
                    ("passId".into(), pass),
                    ("pass_tick".into(), pass_tick),
                ]
                .into(),
            ),
            &wefton_foundation::redact::held_value_registry(),
        ) {
            Ok(event) => event,
            Err(_) => {
                warn(PASS_EVIDENCE_PENDING);
                return Ok((record, None));
            }
        };
        match state.audit().append(&event, &mut |_| {}) {
            Ok(delivered) => Some(PassEvidence {
                at: delivered.ts,
                seq: delivered.seq,
            }),
            Err(_) => {
                warn(PASS_EVIDENCE_PENDING);
                return Ok((record, None));
            }
        }
    };
    // (c) Marker last: only a delivered pass clears pending.
    match state.store().update(
        HOST_RETENTION_CLAIM_COLLECTION,
        &record.id,
        Some(record.version),
        &mut |draft| {
            draft.fields.remove(PENDING);
            Ok(None)
        },
    ) {
        Ok(commit) => Ok((commit.value, evidence)),
        Err(_) => Ok((record, evidence)),
    }
}
