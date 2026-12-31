use super::*;
use wefton_state_ports::stall_zero::REVIEW_CLARIFICATIONS;

pub(super) fn escalate_unanswered(
    store: &dyn StorePort,
    ledger: &DispatchLedger<'_>,
    project: &str,
    now: u64,
) -> Result<(), WeftonError> {
    for row in store.list(REVIEW_CLARIFICATIONS, &|_| true)? {
        let question: ReviewClarificationV1 = decode(&row)?;
        if question.project != project || question.event_id != row.id {
            return Err(stall_error(
                ErrorCode::IntegrityFailure,
                "invalid clarification binding",
            ));
        }
        if now < question.deadline {
            continue;
        }
        let delete = AuditedChange::Delete {
            collection: REVIEW_CLARIFICATIONS.into(),
            id: row.id.clone(),
            version: row.version,
        };
        let task = store.get("tasks", &question.task_id)?.filter(|task| {
            field_str(task, "projectId").as_deref() == Some(project)
                && field_str(task, "state").as_deref() == Some("REPORTED")
                && field_str(task, "reviewRequestMessageId").as_deref()
                    == Some(question.request_id.as_str())
                && field_u64(task, "reportRevision") == Some(question.revision)
        });
        let digest = wefton_foundation::sha256_hex(question.request_id.as_bytes());
        let recorded = store
            .get("review-records", &format!("review_{}", &digest[..32]))?
            .is_some();
        if let Some(task) = task.filter(|_| !recorded) {
            let mut alert = event(
                project,
                &format!("review-clarification-overdue:{}", question.request_id),
                now,
                ProjectEventKind::OwnerEscalation,
                None,
                None,
            );
            let task_id: String = question
                .task_id
                .chars()
                .take(128)
                .map(|c| {
                    if c.is_ascii_alphanumeric() || "-_:".contains(c) {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            alert.prompt_ref = Some(format!(
                "review_clarification_overdue: Task {} is still awaiting review clarification for revision {}. / 審查澄清仍未完成，請回覆審查澄清。",
                task_id, question.revision
            ));
            // Replacing the unchanged task checks its version in the same
            // transaction as the escalation. A concurrent verdict supersedes it.
            if let Err(error) = ledger.append_event(
                alert,
                &[
                    delete,
                    AuditedChange::Replace {
                        collection: "tasks".into(),
                        record: task,
                    },
                ],
            ) && error.code != ErrorCode::Conflict
            {
                return Err(error);
            }
        } else if let Err(error) = store.commit_batch(&[delete])
            && !matches!(error.code, ErrorCode::Conflict | ErrorCode::NotFound)
        {
            return Err(error);
        }
    }
    Ok(())
}
