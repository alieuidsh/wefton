use super::*;

// A runtime reference encodes an attempt, while a staged reply records its
// request. Never widen it to all attempts sharing a run or a similar suffix.
enum Selector<'a> {
    Exact(&'a str),
    Attempt {
        project: &'a str,
        run: String,
        request: String,
        epoch: u64,
    },
    Unresolved {
        project: &'a str,
        run: Option<&'a str>,
    },
}

impl Selector<'_> {
    fn selects(&self, row: &StoredRecord) -> bool {
        match self {
            Self::Exact(id) => dispatch_matches(row, id) || staged_matches(row, id),
            Self::Attempt {
                project, request, ..
            } => {
                is_kind(row, KIND_STAGED)
                    && matches_field(row, "project_id", project)
                    && matches_field(row, "request_id", request)
            }
            Self::Unresolved { project, run } => {
                is_kind(row, KIND_STAGED)
                    && matches_field(row, "project_id", project)
                    && run.is_none_or(|id| matches_field(row, "run_id", id))
            }
        }
    }

    fn check(&self, rows: &[StoredRecord]) -> Result<(), WeftonError> {
        if matches!(self, Self::Exact(_)) {
            return Ok(());
        }
        for row in rows.iter().filter(|row| self.selects(row)) {
            if let Self::Attempt { run, epoch, .. } = self
                && matches_field(row, "run_id", run)
                && required_u64(row, "owner_epoch")? == *epoch
            {
                continue;
            }
            return Err(integrity_err(
                "staged reply attempt is unconfirmed / 暫存回覆的嘗試未確認",
            ));
        }
        Ok(())
    }
}

/// Start of the refusal of an attempt the scope no longer points at. A
/// session stop recognises that refusal by this text.
pub const ATTEMPT_NOT_CURRENT: &str = "runtime attempt is no longer current";

fn resolve<'a>(
    journal: &RecoveryJournal,
    project: Option<&'a str>,
    work: &'a str,
) -> Result<Selector<'a>, WeftonError> {
    let Some(project) = project else {
        return Ok(Selector::Exact(work));
    };
    let (run, attempt) = match work
        .strip_prefix("work:")
        .and_then(|id| id.rsplit_once('/'))
    {
        Some((run, attempt)) => (Some(run), attempt),
        None if work.starts_with("attempt_") => (None, work),
        None => return Ok(Selector::Exact(work)),
    };
    let store = journal._state.project_store(project)?;
    let Some(claim) = store.get("recovery_dispatch_claims", attempt)? else {
        return Ok(Selector::Unresolved { project, run });
    };
    let claimed_run = required_string(&claim, "runId")?;
    let agent = required_string(&claim, "agentId")?;
    let request = required_string(&claim, "requestId")?;
    let epoch = required_u64(&claim, "ownerEpoch")?;
    let key = format!("{project}/{agent}/{claimed_run}");
    if !matches_field(&claim, "projectId", project)
        || !matches_field(&claim, "attemptId", attempt)
        || run.is_some_and(|id| id != claimed_run)
        || request.is_empty()
        || epoch == 0
        || !store.get("recovery_work_scope", &key)?.is_some_and(|row| {
            matches_field(&row, "activeAttemptId", attempt)
                && required_u64(&row, "ownerEpoch").ok() == Some(epoch)
        })
    {
        return Err(integrity_err(&format!(
            "{ATTEMPT_NOT_CURRENT} / 執行嘗試已過期"
        )));
    }
    Ok(Selector::Attempt {
        project,
        run: claimed_run,
        request,
        epoch,
    })
}

pub fn flush_journal(
    journal: &crate::tasks_messages::recovery_journal::RecoveryJournal,
    request: &wefton_contracts::platform_recovery_records::RecoveryFlushRequest,
) -> Result<
    wefton_contracts::platform_recovery_records::RecoveryFlushResult,
    wefton_foundation::core_error::WeftonError,
> {
    if let (Some(bound), Some(scope_project)) = (
        journal.project.as_deref(),
        request.scope.project_id.as_deref(),
    ) && bound != scope_project
    {
        return Err(input_err("flush scope does not match the journal binding"));
    }
    let store = journal._state.store();
    let bound_ms = effective_flush_bound_ms(request);
    if bound_ms == 0 {
        return Ok(flush_result(
            request,
            RecoveryFlushStatus::Pending,
            Vec::new(),
            vec![format!("flush:{}", request.request_id)],
        ));
    }
    let selectors = request
        .work_ids
        .iter()
        .map(|id| resolve(journal, request.scope.project_id.as_deref(), id))
        .collect::<Result<Vec<_>, _>>()?;
    let rows = store.list(COLLECTION, &|rec| selectors.iter().any(|s| s.selects(rec)))?;
    for selector in &selectors {
        selector.check(&rows)?;
    }
    if let Some(project_id) = &request.scope.project_id {
        if project_id.is_empty() {
            return Err(input_err("project id is required"));
        }
        if rows
            .iter()
            .any(|row| !is_kind(row, KIND_STAGED) || !matches_field(row, "project_id", project_id))
        {
            return Err(forbidden_err(
                "journal record project scope cannot be verified",
            ));
        }
    }
    let pending: Vec<String> = request
        .work_ids
        .iter()
        .zip(&selectors)
        .filter(|(_, selector)| !rows.iter().any(|row| selector.selects(row)))
        .map(|(id, _)| id.clone())
        .collect();
    let committed = collect_committed_revisions(&rows);
    let status = if committed.is_empty() {
        RecoveryFlushStatus::Pending
    } else if !pending.is_empty() {
        RecoveryFlushStatus::Partial
    } else {
        RecoveryFlushStatus::Durable
    };
    Ok(flush_result(request, status, committed, pending))
}

pub fn suspend_flush_bound_ms() -> u64 {
    SUSPEND_FLUSH_BOUND_MS
}

pub fn flush_bound_ms() -> u64 {
    FLUSH_BOUND_MS
}

pub fn local_write_bound_ms() -> u64 {
    LOCAL_WRITE_BOUND_MS
}

fn effective_flush_bound_ms(request: &RecoveryFlushRequest) -> u64 {
    let nominal = if is_suspend_flush(request) {
        suspend_flush_bound_ms()
    } else {
        flush_bound_ms()
    };
    let mut bound = nominal.min(request.deadline.remaining_ms);
    if let Some(notice) = &request.notice_deadline {
        bound = bound.min(notice.remaining_ms);
    }
    bound
}

fn is_suspend_flush(request: &RecoveryFlushRequest) -> bool {
    request.notice_deadline.is_some()
}

fn flush_result(
    request: &RecoveryFlushRequest,
    status: RecoveryFlushStatus,
    committed_revisions: Vec<CommittedRevision>,
    pending_operation_ids: Vec<String>,
) -> RecoveryFlushResult {
    RecoveryFlushResult {
        interface_revision: platform_records::interface_revision(),
        schema_version: platform_records::schema_version(),
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        reason_code: request.reason_code.clone(),
        status,
        flush_id: format!("flush:{}", request.event_id),
        committed_revisions,
        pending_operation_ids,
        unconfirmed_tree_ids: Vec::new(),
        completed_at: None,
    }
}

fn collect_committed_revisions(rows: &[StoredRecord]) -> Vec<CommittedRevision> {
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let stored = optional_string(&row.fields, "record_ref");
        let record_ref = stored.unwrap_or_else(|| format!("recovery:{}", row.id));
        out.push(CommittedRevision {
            owner_area: OWNER_AREA.to_string(),
            record_ref,
            revision: row.version,
        });
    }
    out
}
