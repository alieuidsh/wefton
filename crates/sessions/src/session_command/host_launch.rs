use super::host_run_record::{self, RunIds};
use std::collections::BTreeMap;
use wefton_contracts::platform_tree_records::{TreeCloseMode, WorkIdentity};
use wefton_execution_ports::transport::{RuntimeOpenRequest, RuntimeWriteAccess, TransportPort};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, is_schema_write_refusal};
use wefton_state_ports::store::{
    AuditObligation, AuditedChange, Bounded, InsertRecord, StorePort, StoredRecord,
};

pub(super) struct ContinuityInputs {
    pub(super) transport: String,
    pub(super) plugin_version: Option<String>,
    pub(super) plugin_digest: Option<String>,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) write_access: RuntimeWriteAccess,
    pub(super) cwd: std::path::PathBuf,
    pub(super) instructions_digest: String,
    pub(super) updated_at: String,
}

type RecordContext<'a> =
    dyn Fn(&str) -> Result<super::host_context::TurnContextAudit, WeftonError> + 'a;

type PrepareBinding<'a> = dyn Fn(&str) -> Result<Option<AuditedChange>, WeftonError> + 'a;

pub(super) struct LaunchInputs<'a> {
    pub(super) runtime_labels: &'a BTreeMap<String, JsonValue>,
    pub(super) transport: &'a dyn TransportPort,
    pub(super) plugins: &'a dyn wefton_feature_ports::plugins::PluginService,
    pub(super) request: &'a RuntimeOpenRequest,
    pub(super) work: &'a WorkIdentity,
    pub(super) admitted: &'a crate::turn_admission::AdmittedTurn,
    pub(super) runtime_session_id: Option<&'a str>,
    pub(super) review_resume: bool,
    pub(super) expected_continuity: Option<&'a StoredRecord>,
    pub(super) record_context: Option<&'a RecordContext<'a>>,
    pub(super) skill_ids: Option<&'a [String]>,
    pub(super) context_message: Option<&'a str>,
    pub(super) continuity: &'a ContinuityInputs,
    pub(super) lock_store: &'a dyn StorePort,
    pub(super) project_store: &'a dyn StorePort,
    pub(super) obligations: &'a [AuditObligation],
    pub(super) binding: &'a PrepareBinding<'a>,
    pub(super) forget_resume: &'a dyn Fn(u64) -> Result<(), WeftonError>,
    pub(super) gate: &'a dyn Fn() -> Result<(), WeftonError>,
}

fn audit_pending() -> WeftonError {
    let mut error = failure(ErrorCode::IoError, "runtime_continuity_audit_pending");
    error.message = "runtime session launch failed; committed turn audit is pending: rerun the same session run to relay it (the committed turn will not be sent again) / 已提交回合的稽核待轉送：重新執行同一 session run 以補送稽核（已提交回合不會重複送出）".into();
    error
        .details
        .insert("committed".into(), JsonValue::Bool(true));
    error.details.insert(
        "recovery".into(),
        JsonValue::String("rerun_session_run".into()),
    );
    error
}

fn relay_error(error: WeftonError) -> WeftonError {
    if is_schema_write_refusal(&error) {
        error
    } else {
        audit_pending()
    }
}

fn failure(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: "runtime session launch failed".into(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

fn validate(input: &LaunchInputs<'_>) -> Result<(), WeftonError> {
    let reservation = input.admitted.reservation();
    let work = input.work;
    let pins = input.continuity;
    if work.project_id.is_empty()
        || work.scope.project_id.as_deref() != Some(&work.project_id)
        || work.agent_id.is_empty()
        || work.turn_id.as_deref().is_none_or(str::is_empty)
        || work.runtime_id != input.request.runtime_id
        || reservation.project_id != work.project_id
        || reservation.agent_id != work.agent_id
        || reservation.runtime_plugin_id != work.runtime_id
        || !work.request_message_ids.contains(&reservation.message_id)
        || input.admitted.reservation_id().is_empty()
        || input.runtime_session_id.is_some_and(str::is_empty)
        || input.runtime_session_id.is_some_and(|id| {
            !matches!(input.expected_continuity.and_then(|row| row.fields.get("runtimeSessionId")),
                Some(JsonValue::String(saved)) if saved == id)
        })
        || pins.transport.is_empty()
        || pins.plugin_version.as_deref().is_some_and(str::is_empty)
        || pins.plugin_version.as_deref() != Some(input.request.plugin_version.as_str())
        || pins.model.as_deref() != input.request.model.as_deref()
        || pins.effort != input.request.effort
        || pins.write_access != input.request.write_access
        || pins.cwd != input.request.cwd
        || pins.cwd.as_os_str().is_empty()
        || pins.instructions_digest.is_empty()
        || crate::continuity::parse_updated_at_ms(&pins.updated_at).is_none()
        || input.obligations.is_empty()
    {
        return Err(failure(
            ErrorCode::IntegrityFailure,
            "launch_identity_invalid",
        ));
    }
    Ok(())
}

pub(super) fn plugin_identity(
    plugins: &dyn wefton_feature_ports::plugins::PluginService,
    runtime_id: &str,
) -> Result<(String, String), WeftonError> {
    let entries = plugins.manifest_inventory()?;
    let mut matching = entries.into_iter().filter(|entry| entry.id == runtime_id);
    let entry = matching
        .next()
        .ok_or_else(|| failure(ErrorCode::NotFound, "runtime_manifest_missing"))?;
    if matching.next().is_some()
        || entry.plugin_version.is_empty()
        || matches!(
            entry.state,
            wefton_contracts::proto_vocab::PluginState::Removed
        )
    {
        return Err(failure(
            ErrorCode::IntegrityFailure,
            "runtime_manifest_version_invalid",
        ));
    }
    Ok((entry.plugin_version, entry.digest))
}

pub(super) fn prepare_identity(
    plugins: &dyn wefton_feature_ports::plugins::PluginService,
    work: &WorkIdentity,
    admitted: &crate::turn_admission::AdmittedTurn,
    refund: &mut dyn FnMut(&crate::turn_admission::AdmittedTurn) -> Result<bool, WeftonError>,
) -> Result<(String, String), WeftonError> {
    plugin_identity(plugins, &work.runtime_id)
        .map_err(|error| settle_not_sent(work, admitted, refund, error))
}

fn verify_plugin_identity(input: &LaunchInputs<'_>) -> Result<(), WeftonError> {
    let (version, digest) = plugin_identity(input.plugins, &input.work.runtime_id)?;
    if version != input.request.plugin_version {
        return Err(failure(
            ErrorCode::IntegrityFailure,
            "runtime_manifest_version_mismatch",
        ));
    }
    if input
        .continuity
        .plugin_digest
        .as_ref()
        .is_some_and(|pinned| pinned != &digest)
        || (input.runtime_session_id.is_some()
            && input
                .expected_continuity
                .is_some_and(|row| !crate::continuity::matches_plugin_digest(&row.fields, &digest)))
    {
        return Err(failure(
            ErrorCode::Conflict,
            "runtime_manifest_digest_mismatch",
        ));
    }
    Ok(())
}

pub(super) fn settle_not_sent(
    work: &WorkIdentity,
    admitted: &crate::turn_admission::AdmittedTurn,
    refund: &mut dyn FnMut(&crate::turn_admission::AdmittedTurn) -> Result<bool, WeftonError>,
    mut error: WeftonError,
) -> WeftonError {
    error
        .details
        .insert("send_state".into(), JsonValue::String("not_sent".into()));
    if let Some(turn) = &work.turn_id {
        error
            .details
            .insert("attempt".into(), JsonValue::String(turn.clone()));
    }
    match refund(admitted) {
        Ok(applied) => {
            error
                .details
                .insert("refund_applied".into(), JsonValue::Bool(applied));
        }
        Err(refund_error) => {
            error.details.insert(
                "settlement_error".into(),
                JsonValue::String(format!("{:?}", refund_error.code)),
            );
        }
    }
    error
}

pub(super) fn unavailable(
    work: &WorkIdentity,
    admitted: &crate::turn_admission::AdmittedTurn,
    refund: &mut dyn FnMut(&crate::turn_admission::AdmittedTurn) -> Result<bool, WeftonError>,
) -> WeftonError {
    settle_not_sent(
        work,
        admitted,
        refund,
        failure(ErrorCode::Unsupported, "runtime_launch_owner_unavailable"),
    )
}

fn verify_snapshot(input: &LaunchInputs<'_>) -> Result<(), WeftonError> {
    let lock =
        crate::continuity::acquire_project_lock(input.lock_store, Some(&input.work.project_id))?;
    let result = input.project_store.get(
        &crate::continuity::runtime_sessions_collection(),
        &input.work.agent_id,
    );
    let released = lock.release();
    let current = result?;
    released?;
    if current.as_ref() != input.expected_continuity {
        return Err(failure(ErrorCode::Conflict, "runtime_continuity_changed"));
    }
    Ok(())
}

fn record_open(
    input: &LaunchInputs<'_>,
    opened: Result<&str, &WeftonError>,
) -> Result<(), WeftonError> {
    let binding = input.request.retained_backend.as_ref().map(|bound| {
        (
            bound.request(),
            bound.started(),
            bound.backend().outer_bubblewrap_verified(bound.started()),
        )
    });
    let action = if input.runtime_session_id.is_some() {
        host_run_record::OpenAction::Resume
    } else {
        host_run_record::OpenAction::Open
    };
    let mut ids = RunIds::from_work(input.work);
    ids.runtime_labels = input.runtime_labels.clone();
    ids.model = input
        .request
        .model
        .as_ref()
        .map(|id| id.as_str().to_owned());
    ids.effort = input.request.effort.clone();
    match host_run_record::record_open(
        input.project_store,
        &ids,
        &input.continuity.updated_at,
        action,
        binding,
        opened,
    ) {
        Err(host_run_record::RecordFailure::WriteRefused(error)) => Err(*error),
        result => {
            host_run_record::report_failure(result);
            Ok(())
        }
    }
}

fn abandon_opened(
    input: &LaunchInputs<'_>,
    runtime_id: &str,
    refund: &mut dyn FnMut(&crate::turn_admission::AdmittedTurn) -> Result<bool, WeftonError>,
    mut error: WeftonError,
) -> WeftonError {
    let closed = input
        .transport
        .drain(&wefton_contracts::turn_contract::CloseRequest {
            runtime_session_id: runtime_id.into(),
            mode: TreeCloseMode::Cancel,
            deadline: input.request.deadline.clone(),
        });
    if !is_schema_write_refusal(&error) {
        host_run_record::report_failure(host_run_record::record_close(
            input.project_store,
            &RunIds {
                account_label: None,
                runtime_labels: input.runtime_labels.clone(),
                ..RunIds::from_work(input.work)
            },
            &input.continuity.updated_at,
            host_run_record::ClosePhase::AbandonedLaunch,
            Some(TreeCloseMode::Cancel),
            Some(&closed),
        ));
    }
    error.details.insert(
        "runtime_cleanup".into(),
        JsonValue::String(format!("{:?}", closed.cleanup)),
    );
    settle_not_sent(input.work, input.admitted, refund, error)
}

fn resume_missing(error: &WeftonError) -> bool {
    let field = |key| match error.details.get(key) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    };
    error.code == ErrorCode::NotFound
        || matches!(
            field("reason"),
            Some("unknown_session" | "acp_unknown_session" | "session_not_found")
        )
        || matches!(field("method"), Some("thread/resume" | "session/load"))
            && field("message").is_some_and(|message| {
                message.starts_with("no rollout found for thread")
                    || message.starts_with("thread not found")
                    || message.starts_with("session not found")
            })
}

pub(super) fn launch(
    input: &LaunchInputs<'_>,
    refund: &mut dyn FnMut(&crate::turn_admission::AdmittedTurn) -> Result<bool, WeftonError>,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<String, WeftonError> {
    if let Err(error) = validate(input).and_then(|()| verify_plugin_identity(input)) {
        return Err(settle_not_sent(input.work, input.admitted, refund, error));
    }
    if let Err(error) = verify_snapshot(input) {
        return Err(settle_not_sent(input.work, input.admitted, refund, error));
    }
    if let Err(error) = (input.gate)() {
        return Err(settle_not_sent(input.work, input.admitted, refund, error));
    }
    // Flush any audit relay left pending by a previous launch of this
    // committed turn before opening/resuming a runtime, so the next
    // session run completes the relay instead of wedging the message.
    // Audits are persisted by commit_audited, so relaying is idempotent
    // and a failure here has sent nothing yet.
    if let Err(error) = relay() {
        return Err(relay_error(error));
    }
    // Authorize this specific open, then let the handshake wait without
    // holding up setup or recovery. The retained process launch and the
    // later prompt claim each take the start lock at their own boundary.
    let opening = wefton_state_ports::effects::with_turn_start(input.lock_store, || {
        input.project_store.verify_write_format()?;
        Ok(input.runtime_session_id)
    })
    .map_err(|error| settle_not_sent(input.work, input.admitted, refund, error))?;
    let result = match opening {
        Some(id) => input.transport.resume_runtime(id, input.request),
        None => input.transport.open_runtime(input.request),
    };
    let runtime_id = match result {
        Ok(id) if input.review_resume && input.runtime_session_id != Some(id.as_str()) => {
            let error = failure(ErrorCode::IntegrityFailure, "review_resume_thread_mismatch");
            if let Err(refused) = record_open(input, Err(&error)) {
                return Err(abandon_opened(input, &id, refund, refused));
            }
            return Err(abandon_opened(input, &id, refund, error));
        }
        Ok(id) if !id.is_empty() => {
            if let Err(error) = record_open(input, Ok(&id)) {
                return Err(abandon_opened(input, &id, refund, error));
            }
            id
        }
        Ok(_) => {
            let error = failure(ErrorCode::IntegrityFailure, "runtime_session_id_invalid");
            let error = record_open(input, Err(&error)).err().unwrap_or(error);
            return Err(settle_not_sent(input.work, input.admitted, refund, error));
        }
        Err(mut error) => {
            if let Err(refused) = record_open(input, Err(&error)) {
                return Err(settle_not_sent(input.work, input.admitted, refund, refused));
            }
            if !input.review_resume
                && input.runtime_session_id.is_some()
                && resume_missing(&error)
                && let Some(snapshot) = input.expected_continuity
                && let Err(cleanup) =
                    (input.gate)().and_then(|()| (input.forget_resume)(snapshot.version))
            {
                error.details.insert(
                    "continuity_clear_error".into(),
                    JsonValue::String(cleanup.message),
                );
            }
            return Err(settle_not_sent(input.work, input.admitted, refund, error));
        }
    };

    if let Err(error) = (input.gate)() {
        return Err(abandon_opened(input, &runtime_id, refund, error));
    }
    let context = input
        .record_context
        .map(|record| record(&runtime_id))
        .transpose()
        .map_err(|error| abandon_opened(input, &runtime_id, refund, error))?;
    let pins = input.continuity;
    let record = crate::continuity::RuntimeSessionRecord {
        transport: pins.transport.clone(),
        runtime_session_id: runtime_id.clone(),
        plugin_version: pins.plugin_version.clone(),
        model: pins.model.clone(),
        effort: pins.effort.clone(),
        write_access: pins.write_access.clone(),
        cwd: pins.cwd.clone(),
        instructions_digest: pins.instructions_digest.clone(),
        role_prompt_sent: input.runtime_session_id.is_some()
            && !matches!(
                input
                    .expected_continuity
                    .and_then(|row| row.fields.get("rolePromptSent")),
                Some(JsonValue::Bool(false))
            ),
        updated_at: pins.updated_at.clone(),
    };
    let lock =
        crate::continuity::acquire_project_lock(input.lock_store, Some(&input.work.project_id))
            .map_err(|error| abandon_opened(input, &runtime_id, refund, error))?;
    let result = (|| {
        let collection = crate::continuity::runtime_sessions_collection();
        let current = input.project_store.get(&collection, &input.work.agent_id)?;
        if current.as_ref() != input.expected_continuity {
            return Err(failure(ErrorCode::Conflict, "runtime_continuity_changed"));
        }
        if let Some(id) = input.runtime_session_id {
            let stored = crate::continuity::get(input.project_store, &input.work.agent_id)?
                .ok_or_else(|| {
                    failure(ErrorCode::IntegrityFailure, "runtime_continuity_invalid")
                })?;
            if stored.0.runtime_session_id != id {
                return Err(failure(
                    ErrorCode::IntegrityFailure,
                    "runtime_continuity_invalid",
                ));
            }
        }
        let duplicates = input.project_store.list_bounded(&collection, &|row| {
            row.id != input.work.agent_id && matches!(row.fields.get("runtimeSessionId"), Some(JsonValue::String(id)) if id == &runtime_id)
        }, 1, 100_000)?;
        if !matches!(duplicates, Bounded::Complete(rows) if rows.is_empty()) {
            return Err(failure(
                ErrorCode::IntegrityFailure,
                "runtime_session_owner_ambiguous",
            ));
        }
        let mut fields = crate::continuity::record_to_fields(&record);
        if let Some(context) = &context {
            fields.insert(
                crate::continuity::CONTEXT_DECISION.into(),
                context.decision.clone(),
            );
        }
        if let Some(ids) = context
            .as_ref()
            .and_then(|context| context.shortened_skill_ids.as_deref())
            .or(input.skill_ids)
        {
            fields.insert(
                crate::continuity::CONVERSATION_SKILLS.into(),
                JsonValue::Array(ids.iter().cloned().map(JsonValue::String).collect()),
            );
        }
        if let Some(digest) = &pins.plugin_digest {
            fields.insert(
                crate::continuity::PLUGIN_DIGEST.into(),
                JsonValue::String(digest.clone()),
            );
        }
        if input.context_message.is_some()
            || input.runtime_session_id.is_none()
            || current
                .as_ref()
                .is_some_and(|row| row.fields.contains_key(crate::continuity::CONTEXT_MESSAGE))
        {
            fields.insert(
                crate::continuity::CONTEXT_MESSAGE.into(),
                input
                    .context_message
                    .map_or(JsonValue::Null, |id| JsonValue::String(id.to_owned())),
            );
        }
        let Bounded::Complete(rows) = input.project_store.list_bounded("runs", &|row| {
            matches!(row.fields.get("runId"), Some(JsonValue::String(id)) if id == &input.work.run_id)
        }, 1, 100_000)? else {
            return Err(failure(ErrorCode::Conflict, "turn_run_ambiguous"));
        };
        let mut changes: Vec<_> = (input.binding)(&runtime_id)?.into_iter().collect();
        if let Some(mut row) = rows.into_iter().next() {
            if row.fields.get("projectId")
                != Some(&JsonValue::String(input.work.project_id.clone()))
                || row.fields.get("agentId")
                    != Some(&JsonValue::String(input.work.agent_id.clone()))
            {
                return Err(failure(ErrorCode::Conflict, "turn_run_scope_mismatch"));
            }
            row.fields.insert(
                "model".into(),
                pins.model
                    .clone()
                    .map(JsonValue::String)
                    .unwrap_or(JsonValue::Null),
            );
            row.fields.insert(
                "effort".into(),
                pins.effort
                    .clone()
                    .map(JsonValue::String)
                    .unwrap_or(JsonValue::Null),
            );
            changes.push(AuditedChange::Replace {
                collection: "runs".into(),
                record: row,
            });
        }
        if context.is_none()
            && current.as_ref().is_some_and(|row| row.fields == fields)
            && changes.is_empty()
        {
            return Ok(false);
        }
        (input.gate)()?;
        let change = match current {
            None => AuditedChange::Insert {
                collection,
                record: InsertRecord {
                    id: input.work.agent_id.clone(),
                    fields,
                },
            },
            Some(row) => AuditedChange::Replace {
                collection,
                record: StoredRecord {
                    id: row.id,
                    version: row.version,
                    fields,
                },
            },
        };
        changes.push(change);
        let mut obligations = input.obligations.to_vec();
        if let Some(context) = &context {
            obligations.push(context.obligation.clone());
        }
        input.project_store.commit_audited(&changes, &obligations)?;
        Ok(true)
    })();
    let released = lock.release();
    let committed = result.map_err(|error| abandon_opened(input, &runtime_id, refund, error))?;
    if committed {
        released
            .and_then(|()| relay())
            .map_err(|error| abandon_opened(input, &runtime_id, refund, relay_error(error)))?;
    } else {
        released.map_err(|error| abandon_opened(input, &runtime_id, refund, error))?;
    }
    Ok(runtime_id)
}

#[cfg(test)]
#[path = "../../tests/it/support/host_launch_tests.rs"]
mod tests;
