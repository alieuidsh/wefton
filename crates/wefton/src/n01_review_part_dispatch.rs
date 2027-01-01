use super::*;

pub(super) fn review_task_scope_error() -> WeftonError {
    failure(
        ErrorCode::NotFound,
        wefton_cli::ui_text::pick(
            "review task was not found in the project",
            "在專案中找不到審查任務",
        ),
        "review_task_scope",
    )
}

/// Step 1: reserve-first insert in ONE store transaction. The
/// duplicate and invalid checks run inside the transaction on the current
/// record, not as a read-only prevalidation.
pub(in super::super) fn reserve_review_part(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
    task_id: &str,
    part: &str,
    area: &str,
    reviewer: &str,
) -> Result<PartReservation, WeftonError> {
    use wefton_foundation::core_error::JsonNumber;
    let store = state.project_store(project)?;
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0);
    let mut outcome: Option<(u64, String, bool)> = None;
    let part_owned = part.to_owned();
    let area_owned = area.to_owned();
    let reviewer_owned = reviewer.to_owned();
    let task_owned = task_id.to_owned();
    let update = store.update("tasks", task_id, None, &mut |record| {
        if record.fields.get("state") != Some(&text("REPORTED"))
            || record.fields.get("projectId") != Some(&text(project))
            || record.fields.contains_key("integratedBatch")
        {
            return Err(failure(
                ErrorCode::InvalidTransition,
                "A review requires a reported task",
                "review_task_not_reported",
            ));
        }
        let revision = match record.fields.get("reportRevision") {
            Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
            Some(JsonValue::Number(JsonNumber::Signed(n))) => u64::try_from(*n).unwrap_or(1),
            _ => 1,
        };
        let run_row_id =
            wefton_review::review::parts::part_run_row_id(&task_owned, &part_owned, revision);
        let newly_created = wefton_review::review::parts::reserve_part(
            &mut record.fields,
            revision,
            &part_owned,
            &area_owned,
            &reviewer_owned,
            &run_row_id,
            now_ms,
        )?;
        // A retry reuses the stored deterministic run id.
        let run_row_id = match record.fields.get(wefton_review::review::parts::PARTS_FIELD) {
            Some(JsonValue::Object(parts)) => match parts.get(&part_owned) {
                Some(JsonValue::Object(entry)) => {
                    match entry.get(wefton_review::review::parts::PART_RUN_ID_FIELD) {
                        Some(JsonValue::String(stored)) if !stored.is_empty() => stored.clone(),
                        _ => run_row_id,
                    }
                }
                _ => run_row_id,
            },
            _ => run_row_id,
        };
        outcome = Some((revision, run_row_id, newly_created));
        Ok(None)
    });
    match update {
        Ok(_) => {}
        Err(error) if error.code == ErrorCode::NotFound => {
            return Err(review_task_scope_error());
        }
        Err(error) => return Err(error),
    }
    let (revision, run_row_id, newly_created) = outcome.ok_or_else(|| {
        failure(
            ErrorCode::IntegrityFailure,
            "review part reservation did not complete",
            "review_parts_invalid",
        )
    })?;
    Ok(PartReservation {
        part: part.to_owned(),
        revision,
        run_row_id,
        newly_created,
    })
}

#[allow(clippy::too_many_arguments)]
pub(in super::super) fn bind_review_run_for_part(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
    task: &str,
    actor: &str,
    assignment: &mut JsonValue,
    part: &str,
    revision: u64,
    run_row_id: &str,
) -> Result<(), WeftonError> {
    let invalid = || {
        failure(
            ErrorCode::IntegrityFailure,
            "review assignment is missing its reviewer or request",
            "review_run_binding_unconfirmed",
        )
    };
    let JsonValue::Object(fields) = assignment else {
        return Err(invalid());
    };
    let string = |key| match fields.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Ok(value.as_str()),
        _ => Err(invalid()),
    };
    let run = wefton_agents::agent_dispatch::queue_review_run_for_part(
        state,
        project,
        task,
        string("reviewerAgentId")?,
        string("reviewRequestMessageId")?,
        actor,
        part,
        revision,
        run_row_id,
    )?;
    let output = match fields.get_mut("review_request") {
        Some(JsonValue::Object(request)) => request,
        _ => fields,
    };
    output.insert("runId".into(), text(&run.run_id));
    Ok(())
}

/// Step 3: the state move `reserved` -> `queued` in one
/// transaction. This replaces the old first-insert `record_review_part`.
pub(in super::super) fn finalize_review_part(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
    task_id: &str,
    part: &str,
    run_row_id: &str,
    assigned: &JsonValue,
) -> Result<(), WeftonError> {
    use wefton_foundation::core_error::JsonNumber;
    let JsonValue::Object(fields) = assigned else {
        return Err(failure(
            ErrorCode::IntegrityFailure,
            "review assignment is missing its reviewer or request",
            "review_run_binding_unconfirmed",
        ));
    };
    let string = |key| match fields.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value.as_str()),
        _ => None,
    };
    let reviewer = string("reviewerAgentId").ok_or_else(|| {
        failure(
            ErrorCode::IntegrityFailure,
            "review assignment is missing its reviewer or request",
            "review_run_binding_unconfirmed",
        )
    })?;
    let request = string("reviewRequestMessageId").ok_or_else(|| {
        failure(
            ErrorCode::IntegrityFailure,
            "review assignment is missing its reviewer or request",
            "review_run_binding_unconfirmed",
        )
    })?;
    let revision = match fields.get("reportRevision") {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
        Some(JsonValue::Number(JsonNumber::Signed(n))) => u64::try_from(*n).unwrap_or(1),
        _ => 1,
    };
    let copy = fields.get("reviewCopy").cloned();
    let store = state.project_store(project)?;
    let update = store.update("tasks", task_id, None, &mut |record| {
        wefton_review::review::parts::finalize_part(
            &mut record.fields,
            revision,
            part,
            reviewer,
            request,
            copy.as_ref(),
            run_row_id,
        )?;
        Ok(None)
    });
    match update {
        Ok(_) => Ok(()),
        Err(error) if error.code == ErrorCode::NotFound => Err(review_task_scope_error()),
        Err(error) => Err(error),
    }
}

/// Reuse the assignment left by a faulted attempt: when the task still
/// points at this reviewer with a live request message, rebuild the assigned
/// JSON from the task row instead of assigning a second time. Returns None
/// when there is nothing to reuse (caller assigns fresh).
pub(in super::super) fn reuse_part_assignment(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
    task_id: &str,
    reviewer: &str,
) -> Result<Option<JsonValue>, WeftonError> {
    let store = state.project_store(project)?;
    let Some(task) = store.get("tasks", task_id)? else {
        return Ok(None);
    };
    let string = |key: &str| match task.fields.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value.clone()),
        _ => None,
    };
    let (Some(current_reviewer), Some(request)) =
        (string("reviewerAgentId"), string("reviewRequestMessageId"))
    else {
        return Ok(None);
    };
    if current_reviewer != reviewer {
        return Ok(None);
    }
    let Some(message) = store.get("messages", &request)? else {
        return Ok(None);
    };
    if message.fields.get("task_id") != Some(&JsonValue::String(task_id.to_owned())) {
        return Ok(None);
    }
    let mut fields = task.fields.clone();
    fields.insert("warnings".into(), JsonValue::Array(Vec::new()));
    fields.insert(
        "review_request".into(),
        JsonValue::Object(
            [
                ("to".into(), JsonValue::String(reviewer.to_owned())),
                ("name".into(), JsonValue::String(reviewer.to_owned())),
                ("message_id".into(), JsonValue::String(request)),
            ]
            .into(),
        ),
    );
    Ok(Some(JsonValue::Object(fields)))
}

/// Test seam (Linux and Windows, test-runtime builds only): when the seam
/// env names this point (`after_assign` or `after_queue`), fail the part
/// assign there, leaving the reservation `reserved` for recovery tests. The
/// env read lives in test_seams so this installed command file never names
/// a test env var.
pub(in super::super) fn check_review_part_fault(point: &str) -> Result<(), WeftonError> {
    if !review_part_fault_armed(point) {
        return Ok(());
    }
    Err(failure(
        ErrorCode::IntegrityFailure,
        wefton_cli::ui_text::pick(
            "injected review part fault after assignment / 測試注入的審查分區故障",
            "injected review part fault after assignment / 測試注入的審查分區故障",
        ),
        "review_part_fault_injected",
    ))
}

#[cfg(feature = "test-runtime")]
fn review_part_fault_armed(point: &str) -> bool {
    crate::test_seams::review_part_fault_point().as_deref() == Some(point)
}

#[cfg(not(feature = "test-runtime"))]
fn review_part_fault_armed(_point: &str) -> bool {
    false
}

/// Step 4: recovery. Every reserved part for this task (except
/// `except_part`, the part the caller is about to drive itself) is
/// re-driven idempotently: assignment and queueing are skipped when already
/// done, then the part moves to `queued`. A part whose reviewer or run can
/// no longer be created remains reserved for the leader.
pub(in super::super) fn recover_reserved_review_parts(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
    task_id: &str,
    actor: &str,
    owner: &wefton_review::review_assign::ReviewCoordinator,
    except_part: Option<&str>,
) -> Result<(), WeftonError> {
    use wefton_feature_ports::review::ReviewService;
    let store = state.project_store(project)?;
    let reserved = match store.get("tasks", task_id)? {
        Some(task) => wefton_review::review::parts::reserved_parts(&task.fields),
        None => return Ok(()),
    };
    for entry in reserved {
        if Some(entry.part.as_str()) == except_part {
            continue;
        }
        let drive = (|| -> Result<(), WeftonError> {
            // A run row already means the first attempt queued; reuse its
            // request so queueing stays a no-op instead of a second run.
            let queued_request = match store.get("runs", &entry.run_row_id)? {
                Some(row) => match row.fields.get("requestMessageId") {
                    Some(JsonValue::String(request)) if !request.is_empty() => {
                        Some(request.clone())
                    }
                    _ => None,
                },
                None => None,
            };
            let mut assigned = if queued_request.is_some() {
                match reuse_part_assignment(state, project, task_id, &entry.reviewer)? {
                    Some(reused) => reused,
                    None => {
                        // The run exists but the task no longer points at
                        // this assignment (a later assign overwrote it). The
                        // manifest entry still exists, so re-assigning would
                        // orphan a second request; finalize from the queued
                        // run's own request instead.
                        let row = store.get("runs", &entry.run_row_id)?.ok_or_else(|| {
                            failure(
                                ErrorCode::IntegrityFailure,
                                "review part run disappeared during recovery",
                                "review_parts_invalid",
                            )
                        })?;
                        let request = match row.fields.get("requestMessageId") {
                            Some(JsonValue::String(request)) => request.clone(),
                            _ => {
                                return Err(failure(
                                    ErrorCode::IntegrityFailure,
                                    "review part run has no request",
                                    "review_parts_invalid",
                                ));
                            }
                        };
                        let revision = match store
                            .get("tasks", task_id)?
                            .as_ref()
                            .and_then(|task| task.fields.get("reportRevision").cloned())
                        {
                            Some(value) => value,
                            None => JsonValue::Number(
                                wefton_foundation::core_error::JsonNumber::Unsigned(1),
                            ),
                        };
                        JsonValue::Object(
                            [
                                (
                                    "reviewerAgentId".into(),
                                    JsonValue::String(entry.reviewer.clone()),
                                ),
                                ("reviewRequestMessageId".into(), JsonValue::String(request)),
                                ("reportRevision".into(), revision),
                            ]
                            .into(),
                        )
                    }
                }
            } else if let Some(reused) =
                reuse_part_assignment(state, project, task_id, &entry.reviewer)?
            {
                reused
            } else {
                owner.assign_review(task_id, actor, &entry.reviewer, None, false, None)?
            };
            // When the run already exists this call is a no-op returning the
            // existing run; otherwise it queues exactly one run.
            let revision = match store.get("tasks", task_id)? {
                Some(task) => match task.fields.get("reportRevision") {
                    Some(JsonValue::Number(
                        wefton_foundation::core_error::JsonNumber::Unsigned(n),
                    )) => *n,
                    Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(
                        n,
                    ))) => u64::try_from(*n).unwrap_or(1),
                    _ => 1,
                },
                None => 1,
            };
            bind_review_run_for_part(
                state,
                project,
                task_id,
                actor,
                &mut assigned,
                &entry.part,
                revision,
                &entry.run_row_id,
            )?;
            finalize_review_part(
                state,
                project,
                task_id,
                &entry.part,
                &entry.run_row_id,
                &assigned,
            )?;
            Ok(())
        })();
        if let Err(mut err) = drive {
            let task = store
                .get("tasks", task_id)?
                .ok_or_else(review_task_scope_error)?;
            store.update("tasks", task_id, Some(task.version), &mut |row| {
                wefton_review::review::parts::hold_reserved_part(&mut row.fields, &entry)?;
                Ok(Some(row.clone()))
            })?;
            err.message.push_str(" (review_part_leader_hold)");
            return Err(err);
        }
    }
    Ok(())
}
