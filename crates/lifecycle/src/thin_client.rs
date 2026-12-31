//! Project-scoped host-service thin-client protocol evaluator.
//!
//! `Health`, `Status`, `Trees`, and `Relaunch` are strictly read-only queries;
//! `Stop` is a mutating project-scoped control command that persists stop intent
//! and runs lifecycle quiesce.

use wefton_contracts::platform_records::{
    ClockEvidence, PlatformScope, interface_revision, schema_version,
};
use wefton_contracts::platform_recovery_records::{LifecycleEvent, LifecycleEventKind};
use wefton_feature_ports::lifecycle::LifecycleService;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

use crate::relaunch_ledger::{self, RelaunchLedger, RelaunchSummary};
use crate::supervisor::{
    self, CoordinatorAdmission, CoordinatorReason, StopIntentReason, Supervisor,
};

pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_FRAME_BYTES: usize = 64 * 1024;
pub const DEFAULT_CLIENT_TIMEOUT_MS: u64 = 5_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostServiceQuery {
    Health,
    Status { project_id: String },
    Trees { project_id: String },
    Relaunch { project_id: String },
    Stop { project_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredTreeView {
    pub tree_id: String,
    pub work_identity_ref: String,
    pub owner_epoch: u64,
    pub root_pid: u32,
    pub lifecycle_claim_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelaunchAttemptView {
    pub attempt_id: String,
    pub owner_epoch: u64,
    pub ledger_revision: u64,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostServiceResponse {
    Health {
        protocol_version: u32,
        server_pid: u32,
        boot_identity: String,
    },
    Status {
        protocol_version: u32,
        project_id: String,
        server_pid: u32,
        stop_intent_revision: u64,
        coordinator_admission: CoordinatorAdmission,
        registered_trees: Vec<RegisteredTreeView>,
        relaunch_summary: RelaunchSummary,
    },
    Trees {
        project_id: String,
        trees: Vec<RegisteredTreeView>,
    },
    Relaunch {
        project_id: String,
        summary: RelaunchSummary,
        attempts: Vec<RelaunchAttemptView>,
    },
    Stopped {
        project_id: String,
        stop_intent_revision: u64,
        closed_trees: usize,
    },
}

fn refusal(code: ErrorCode, en: &str, zh: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("{en} / {zh}"),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

/// What a failed stop-intent save appends to the drain-timeout error: a
/// busy store is told in plain words, never as `waited 0 seconds`.
fn stop_intent_failure_suffix(failure: &WeftonError) -> String {
    if wefton_state_ports::store::reservation::timed_out(failure) {
        "the stop record could not be saved because the store was busy / 因存放區忙碌而無法儲存停止記錄"
            .to_string()
    } else {
        failure.message.clone()
    }
}

fn scoped_project(base: &PlatformScope, project_id: &str) -> Result<PlatformScope, WeftonError> {
    if project_id.is_empty()
        || project_id.contains('/')
        || project_id.contains('\\')
        || project_id.contains("..")
    {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "host-service query requires a valid project_id",
            "主機服務查詢需要有效的 project_id",
            "host_service_project_invalid",
        ));
    }
    Ok(PlatformScope {
        project_id: Some(project_id.to_owned()),
        ..base.clone()
    })
}

fn tree_views(
    supervisor: &Supervisor,
    scope: &PlatformScope,
) -> Result<Vec<RegisteredTreeView>, WeftonError> {
    let trees = supervisor.list_registered_trees(scope)?;
    Ok(trees
        .into_iter()
        .map(|t| RegisteredTreeView {
            tree_id: t.tree_id,
            work_identity_ref: t.work_identity_ref,
            owner_epoch: t.owner_epoch,
            root_pid: t.root_pid,
            lifecycle_claim_ref: t.lifecycle_claim_ref,
        })
        .collect())
}

pub fn evaluate_query(
    supervisor: &Supervisor,
    ledger: &RelaunchLedger,
    base_scope: &PlatformScope,
    server_pid: u32,
    boot_identity: &str,
    query: &HostServiceQuery,
) -> Result<HostServiceResponse, WeftonError> {
    evaluate_query_for_server(
        supervisor,
        ledger,
        base_scope,
        server_pid,
        boot_identity,
        query,
        None,
        &mut None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn evaluate_query_for_server(
    supervisor: &Supervisor,
    ledger: &RelaunchLedger,
    base_scope: &PlatformScope,
    server_pid: u32,
    boot_identity: &str,
    query: &HostServiceQuery,
    exclude_tree_id: Option<&str>,
    stop_drain: &mut Option<Box<dyn wefton_state_ports::host_work::WorkDrain>>,
) -> Result<HostServiceResponse, WeftonError> {
    match query {
        HostServiceQuery::Health => Ok(HostServiceResponse::Health {
            protocol_version: PROTOCOL_VERSION,
            server_pid,
            boot_identity: boot_identity.to_owned(),
        }),
        HostServiceQuery::Status { project_id } => {
            let scope = scoped_project(base_scope, project_id)?;
            let registered_trees = tree_views(supervisor, &scope)?;
            let stop_intent_revision = supervisor.stop_intent_revision(&scope)?;
            let relaunch_summary = relaunch_ledger::summary(ledger, &scope)?;
            let coordinator_admission = supervisor::request_coordinator(
                supervisor,
                &scope,
                CoordinatorReason::WorkArrival,
            )?;
            Ok(HostServiceResponse::Status {
                protocol_version: PROTOCOL_VERSION,
                project_id: project_id.clone(),
                server_pid,
                stop_intent_revision,
                coordinator_admission,
                registered_trees,
                relaunch_summary,
            })
        }
        HostServiceQuery::Trees { project_id } => {
            let scope = scoped_project(base_scope, project_id)?;
            let trees = tree_views(supervisor, &scope)?;
            Ok(HostServiceResponse::Trees {
                project_id: project_id.clone(),
                trees,
            })
        }
        HostServiceQuery::Relaunch { project_id } => {
            let scope = scoped_project(base_scope, project_id)?;
            let rows = relaunch_ledger::attempts(ledger, &scope)?;
            let summary = relaunch_ledger::summarize(&rows);
            let attempts = rows
                .into_iter()
                .map(|a| RelaunchAttemptView {
                    attempt_id: a.attempt_id,
                    owner_epoch: a.owner_epoch,
                    ledger_revision: a.ledger_revision,
                    status: format!("{:?}", a.admission_status),
                })
                .collect();
            Ok(HostServiceResponse::Relaunch {
                project_id: project_id.clone(),
                summary,
                attempts,
            })
        }
        HostServiceQuery::Stop { project_id } => {
            let scope = scoped_project(base_scope, project_id)?;
            let clock = relaunch_ledger::ledger_clock(ledger);
            let live_boot = clock.boot_identity().ok().filter(|b| !b.is_empty());
            let clock_evidence = match live_boot.as_deref() {
                Some(b) if !boot_identity.is_empty() && b == boot_identity => {
                    ClockEvidence::Verified
                }
                _ => ClockEvidence::Unconfirmed,
            };
            if clock_evidence == ClockEvidence::Unconfirmed {
                return Err(refusal(
                    ErrorCode::Conflict,
                    "stop refused because clock evidence is unconfirmed",
                    "因時鐘證據未確認而拒絕停止",
                    "lifecycle_quiesce_clock_unconfirmed",
                ));
            }
            let elapsed = clock.elapsed_origin();
            let budget = std::time::Duration::from_millis(supervisor::WORK_DRAIN_TIMEOUT_MS);
            *stop_drain = supervisor.close_work_admission(&scope, false)?;
            let remaining = || budget.saturating_sub(elapsed());
            let drain = || match supervisor::quiesce::wait_for_work(
                stop_drain.as_deref(),
                clock.as_ref(),
                remaining,
            ) {
                Ok(()) => Ok(None),
                Err(error)
                    if matches!(error.details.get("reason"), Some(JsonValue::String(reason))
                    if reason == supervisor::OPEN_WORK_PENDING) =>
                {
                    Ok(Some(error))
                }
                Err(error) => Err(error),
            };
            let pending = drain()?;
            // Use the original bounded flush and tree close even when the work
            // register times out. A late writer cannot extend stop-intent lock
            // waits beyond the work drain's deadline.
            let persist =
                || supervisor::persist_stop_intent(supervisor, &scope, StopIntentReason::AppExit);
            let revision = if pending.is_some() {
                wefton_state_ports::store::without_lock_wait(persist)
            } else {
                persist()
            };
            let stopped = revision.and_then(|rev| {
                let event_id = format!("host-service-stop:{project_id}:{rev}");
                let event = LifecycleEvent {
                    interface_revision: interface_revision(),
                    schema_version: schema_version(),
                    request_id: event_id.clone(),
                    scope: scope.clone(),
                    reason_code: "host_service_stop".into(),
                    event_id,
                    event_sequence: rev,
                    boot_identity: boot_identity.to_owned(),
                    login_session_identity: base_scope.user_identity.clone(),
                    event: LifecycleEventKind::IntentionalStop,
                    observed_at: clock.now(),
                    notice_deadline: None,
                    clock_evidence,
                    stop_intent_revision: rev,
                    relaunch_attempt_ledger_ref: None,
                };
                let quiesced = supervisor::quiesce::execute_with_admission(
                    supervisor,
                    &event,
                    exclude_tree_id,
                    false,
                    true,
                )?
                .expect("direct quiesce has no previous flush checkpoint");
                Ok(HostServiceResponse::Stopped {
                    project_id: project_id.clone(),
                    stop_intent_revision: rev,
                    closed_trees: quiesced.close.len(),
                })
            });
            let pending = if pending.is_none() && stopped.is_ok() {
                // Completion writes can acquire their own slots while recovery
                // flushes and closes trees. Include those in the same drain.
                drain()?
            } else {
                pending
            };
            if let Some(mut error) = pending {
                match stopped {
                    Ok(_) => {
                        error
                            .details
                            .insert("stop_completed".into(), JsonValue::Bool(true));
                    }
                    Err(failure) => {
                        error.message.push_str(". ");
                        error
                            .message
                            .push_str(&stop_intent_failure_suffix(&failure));
                    }
                }
                return Err(error);
            }
            stopped
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(message: &str, reason: &str) -> WeftonError {
        WeftonError {
            code: ErrorCode::IoError,
            message: message.into(),
            details: [("reason".into(), JsonValue::String(reason.into()))].into(),
        }
    }

    #[test]
    fn busyzero_r2_stop_busy_suffix_is_plain_words() {
        // After the work drain already timed out, a busy
        // stop-intent save must not mislead about the wait with the raw
        // `waited 0 seconds` text.
        let suffix = stop_intent_failure_suffix(&failure(
            "database is busy (waited 0 seconds)",
            "lock_timeout",
        ));
        assert!(
            !suffix.contains("waited 0 seconds"),
            "raw wait must not leak: {suffix}"
        );
        assert!(
            suffix.contains("could not be saved because the store was busy"),
            "plain words: {suffix}"
        );
        let other = failure("disk is full", "disk_full");
        assert_eq!(stop_intent_failure_suffix(&other), "disk is full");
    }
}
