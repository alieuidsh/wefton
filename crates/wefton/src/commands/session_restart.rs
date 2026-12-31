use std::sync::Arc;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
use wefton_contracts::platform_recovery_records::RecoveryReconcileResult;
use wefton_execution_ports::compose::ExecutionInputs;
use wefton_feature_ports::compose::ServiceHandles;
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_lifecycle::supervisor::{Supervisor, is_stop_intent_active};
use wefton_sessions::{
    session_command::restart::RecoveryPass, sessions::recovery_provider::refusal,
};
use wefton_state_ports::{
    compose::StateInputs,
    store::{InsertRecord, project_lock::ProjectLock},
};

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Mode {
    Startup,
    Manual,
    Preview,
}

pub(crate) fn recover(
    state: &StateInputs,
    execution: &ExecutionInputs,
    services: &Arc<ServiceHandles>,
    supervisor: &Supervisor,
    scope: &PlatformScope,
    session: Option<&str>,
    mode: Mode,
) -> Result<Vec<RecoveryReconcileResult>, WeftonError> {
    let project = scope
        .project_id
        .as_deref()
        .ok_or_else(|| refusal("recovery_project_unknown"))?;
    let pass = RecoveryPass {
        state: state.state.clone(),
        clock: execution.clock.clone(),
        services,
        scope: scope.clone(),
        root: &state.data_dir,
    };
    let store = state.state.project_store(project)?;
    let dry = mode == Mode::Preview;
    // A sandbox that was lost did not give back its marks on hidden files.
    #[cfg(target_os = "linux")]
    if !dry {
        wefton_isolation_backends::seat_marks::take_back_lost(&state.data_dir);
    }
    let mut results = vec![];
    for turn in pass.interrupted(session)? {
        if mode == Mode::Startup
            && store
                .get(
                    wefton_sessions::sessions::recovery_provider::HOLDS,
                    &format!("hold:{}:{}", turn.work.owner_epoch, turn.message_id()),
                )?
                .is_some()
        {
            // The prior decision is durable and awaits an explicit release.
            continue;
        }
        if is_stop_intent_active(supervisor, scope)? {
            return Err(refusal("recovery_owner_stale"));
        }
        let decide =
            |tree: Option<&wefton_contracts::platform_tree_records::ProcessTreeIdentity>,
             live,
             closed| {
                let result = pass.decide(&turn, live, closed, dry)?;
                if dry {
                    return Ok(result);
                }
                let lock = ProjectLock::acquire(state.state.store(), project)?;
                let old = store.get("recovery-passes", "last")?;
                let mut fields = std::collections::BTreeMap::from([
                    (
                        "sessionId".into(),
                        JsonValue::String(turn.work.session_id.clone()),
                    ),
                    (
                        "recoveryId".into(),
                        JsonValue::String(result.request_id.clone()),
                    ),
                ]);
                if let Some(tree) = tree {
                    fields.insert("treeId".into(), JsonValue::String(tree.tree_id.clone()));
                } else if let Some(row) = &old
                    && row.fields.get("sessionId") == fields.get("sessionId")
                    && let Some(saved) = row.fields.get("treeId")
                {
                    fields.insert("treeId".into(), saved.clone());
                }
                if let Some(row) = old {
                    store.update("recovery-passes", "last", Some(row.version), &mut |r| {
                        r.fields = fields.clone();
                        Ok(None)
                    })?;
                } else {
                    store.insert(
                        "recovery-passes",
                        &InsertRecord {
                            id: "last".into(),
                            fields,
                        },
                    )?;
                }
                lock.release()?;
                Ok(result)
            };
        let result = if turn.work.scope == *scope {
            supervisor.with_interrupted_session(&turn.work, dry, decide)?
        } else {
            use wefton_contracts::platform_tree_records::{TreeCloseStatus, TreeLivenessStatus};
            Some(decide(
                None,
                TreeLivenessStatus::Unconfirmed,
                TreeCloseStatus::Refused,
            )?)
        };
        if let Some(mut result) = result {
            if !dry {
                pass.launch(&turn, &mut result)?;
            }
            results.push(result);
        } else if mode == Mode::Manual {
            return Err(refusal("recovery_busy"));
        }
    }
    if mode != Mode::Startup {
        pass.remaining(session, dry, &mut results)?;
    }
    Ok(results)
}

pub(super) fn command(
    context: &wefton_feature_ports::commands::GlobalContext,
    scope: &PlatformScope,
    session: Option<&str>,
    dry: bool,
    queue: &std::sync::Arc<wefton_feature_ports::compose::QueueRecorder>,
) -> Result<Vec<RecoveryReconcileResult>, WeftonError> {
    let factories = if dry {
        crate::app_entry::n01_compose::preview_factories()
    } else {
        crate::n01_service_factories()
    };
    let mut set = wefton_cli::compose::compose(&factories, context, None).map_err(|f| f.cause)?;
    let result = (|| {
        let missing = || refusal("recovery_evidence_missing");
        let state = set.state_inputs().ok_or_else(missing)?;
        let execution = set.execution_inputs().ok_or_else(missing)?;
        let services = set.handles();
        let wake_queue = queue.clone();
        state
            .state
            .set_wake_note(Some(std::sync::Arc::new(move |project: &str| {
                wake_queue.note_queued_work(project);
            })));
        let (supervisor, _) =
            crate::app_entry::host_service_ipc::build_supervisor(state, execution, &services);
        recover(
            state,
            execution,
            &services,
            &supervisor,
            scope,
            session,
            if dry { Mode::Preview } else { Mode::Manual },
        )
    })();
    let _ = wefton_cli::compose::close_service_set(
        &mut set,
        &PlatformDeadline {
            operation_id: "recovery".into(),
            phase: "close".into(),
            remaining_ms: 2000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Verified,
        },
    );
    result
}
