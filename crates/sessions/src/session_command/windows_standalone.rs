use super::turn_context_error;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

pub(super) const TURN_MS: u64 = 30 * 60 * 1_000;
const TRANSCRIPT_BYTES: usize = 8 * 1024 * 1024;

fn refuse(reason: &str) -> WeftonError {
    turn_context_error(ErrorCode::Unsupported, reason)
}

#[cfg(all(windows, target_arch = "x86_64"))]
mod native {
    use super::*;
    use crate::session_command::{
        SessionCoordinator, fresh_worktree::wants_reset, host_admission, host_context,
        host_launch_runtime, host_resolution, host_run_record, review_turn, transport_map,
    };
    use wefton_contracts::{platform_tree_records::WorkIdentity, turn_contract::TurnRequest};
    use wefton_feature_ports::{
        agents::AgentService,
        sessions::{RunRecord, RunStatus, SessionHostRequest},
    };
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_state_ports::store::{StatePorts, StoredRecord};

    pub(in crate::session_command) fn bound_request(
        request: &SessionHostRequest,
    ) -> Result<SessionHostRequest, WeftonError> {
        if !request.once
            || request.poll_ms.is_some()
            || request.max_hops.is_some()
            || request.idle_exit_ms.is_some()
        {
            return Err(refuse("windows_session_once_required"));
        }
        if wants_reset(request.fresh, request.context.as_ref()) {
            return Err(refuse("windows_session_fresh_worktree_unsupported"));
        }
        let mut request = request.clone();
        request.operation_budget_ms =
            Some(request.operation_budget_ms.unwrap_or(TURN_MS).min(TURN_MS));
        Ok(request)
    }

    pub(in crate::session_command) fn prepare(
        coordinator: &SessionCoordinator,
        request: &SessionHostRequest,
        identity: &host_resolution::HostIdentity,
    ) -> Result<(), WeftonError> {
        let JsonValue::Object(agent) = coordinator._services.get_agent(&identity.agent_id)? else {
            return Err(refuse("windows_session_role_unconfirmed"));
        };
        let Some(JsonValue::String(role)) = agent.get("role") else {
            return Err(refuse("windows_session_role_unconfirmed"));
        };
        if !supports(role, &identity.runtime_plugin_id, request.write) {
            return Err(refuse("windows_session_role_runtime_unsupported"));
        }
        let elapsed = coordinator._clock.elapsed_origin();
        if let Some(reason) = recover(coordinator, identity)? {
            wefton_foundation::eprintln_clean!("{reason}");
        }
        wefton_foundation::eprintln_clean!("windows_session_recovery_ms={}", elapsed().as_millis());
        Ok(())
    }

    fn recover(
        _coordinator: &SessionCoordinator,
        _identity: &host_resolution::HostIdentity,
    ) -> Result<Option<&'static str>, WeftonError> {
        Err(refuse("windows_session_recovery_owner_unavailable"))
    }

    fn text<'a>(row: &'a StoredRecord, key: &str) -> Option<&'a str> {
        match row.fields.get(key) {
            Some(JsonValue::String(value)) if !value.is_empty() => Some(value),
            _ => None,
        }
    }

    fn revision(row: &StoredRecord) -> Result<u64, WeftonError> {
        match row.fields.get("reportRevision") {
            None => Ok(0),
            Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Ok(*n),
            Some(JsonValue::Number(JsonNumber::Signed(n))) if *n >= 0 => Ok(*n as u64),
            _ => Err(refuse("windows_session_report_revision_invalid")),
        }
    }

    pub(in crate::session_command) struct Window {
        task: String,
        report_revision: u64,
        pub(in crate::session_command) close_attempted: bool,
    }

    pub(in crate::session_command) struct Routed {
        pub(in crate::session_command) review: Option<review_turn::LaunchAssignment>,
        pub(in crate::session_command) message: String,
        pub(in crate::session_command) task: String,
        pub(in crate::session_command) explicit_context:
            Option<wefton_contracts::proto_vocab::ContextPolicy>,
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::session_command) fn route(
        coordinator: &SessionCoordinator,
        identity: &host_resolution::HostIdentity,
        request: &SessionHostRequest,
        principal: &str,
        wanted: Option<&str>,
        run: &wefton_feature_ports::messages::RouteRun<'_>,
        reviewer: bool,
        choice: &crate::session_command::model_retirement::TurnChoice,
    ) -> Result<Routed, WeftonError> {
        use crate::session_command::host_message;

        let store = coordinator._store.project_store(&identity.project_id)?;
        let earlier = store.list(host_run_record::COLLECTION, &|row| {
            text(row, "kind") == Some(host_run_record::WINDOWS_TERMINAL)
                && text(row, "runId") == Some(run.run_id)
        })?;
        if !earlier.is_empty() {
            return Err(refuse("windows_session_run_already_settled"));
        }
        let mut review = None;
        let mut task = None;
        let mut explicit_context = None;
        let message = host_message::select_and_route_checked(
            store,
            coordinator._services.as_ref(),
            &identity.agent_id,
            principal,
            wanted,
            Some(run),
            |message| {
                choice.check_message(store, &identity.agent_id, message)?;
                let row = host_context::read_message(
                    store,
                    &identity.project_id,
                    &identity.agent_id,
                    message,
                )?;
                explicit_context = host_admission::explicit_context(
                    coordinator,
                    request,
                    identity,
                    row.as_ref(),
                    reviewer,
                )?;
                if wants_reset(request.fresh, explicit_context.as_ref()) {
                    let prior_task = host_context::conversation_task(
                        store,
                        &identity.project_id,
                        &identity.agent_id,
                    )?;
                    let decision = host_context::decide(
                        reviewer,
                        explicit_context.clone(),
                        row.as_ref()
                            .and_then(host_context::task_id)
                            .map(str::to_owned),
                        prior_task,
                        None,
                    );
                    if decision.reason
                        == wefton_session_rules::context::ContextDecisionReason::Explicit
                    {
                        return Err(refuse("windows_session_fresh_worktree_unsupported"));
                    }
                }
                let current_review =
                    if reviewer && host_admission::review_request_message(store, message)? {
                        Some(review_turn::launch_assignment(
                            store,
                            &identity.project_id,
                            &identity.agent_id,
                            message,
                        )?)
                    } else {
                        None
                    };
                let window = checked_task(
                    coordinator,
                    &identity.project_id,
                    &identity.agent_id,
                    message,
                    current_review.as_ref(),
                )?;
                task = Some(window.task);
                review = current_review;
                Ok(())
            },
        )?;
        Ok(Routed {
            review,
            message,
            task: task.ok_or_else(|| refuse("windows_session_task_unbound"))?,
            explicit_context,
        })
    }

    pub(in crate::session_command) fn snapshot(
        coordinator: &SessionCoordinator,
        ready: &host_admission::Ready,
    ) -> Result<Window, WeftonError> {
        let work = &ready.admitted.work;
        let ([message], [task]) = (
            work.request_message_ids.as_slice(),
            work.task_ids.as_slice(),
        ) else {
            return Err(refuse("windows_session_task_unbound"));
        };
        let window = checked_task(
            coordinator,
            &work.project_id,
            &work.agent_id,
            message,
            ready.review.as_ref(),
        )?;
        if &window.task != task {
            return Err(refuse("windows_session_task_unbound"));
        }
        Ok(window)
    }

    fn checked_task(
        coordinator: &SessionCoordinator,
        project_id: &str,
        agent_id: &str,
        message: &str,
        review: Option<&review_turn::LaunchAssignment>,
    ) -> Result<Window, WeftonError> {
        let store = coordinator._store.project_store(project_id)?;
        let task_unbound = || refuse("windows_session_task_unbound");
        let request = store.get("messages", message)?.ok_or_else(task_unbound)?;
        let task_id = text(&request, "task_id").ok_or_else(task_unbound)?;
        let task = store.get("tasks", task_id)?.ok_or_else(task_unbound)?;
        let project = coordinator
            ._store
            .store()
            .get("projects", project_id)?
            .ok_or_else(task_unbound)?;
        refuse_shell_checks(&project, &task)?;
        if text(&request, "project_id") != Some(project_id)
            || text(&request, "to") != Some(agent_id)
            || text(&task, "projectId") != Some(project_id)
            || match review {
                Some(review) => review.task != task_id || review.revision != revision(&task)?,
                None => {
                    text(&task, "assignee") != Some(agent_id)
                        || !matches!(
                            text(&task, "state"),
                            Some("PENDING" | "ASSIGNED" | "IN_PROGRESS")
                        )
                }
            }
        {
            return Err(task_unbound());
        }
        let report_revision = revision(&task)?;
        Ok(Window {
            task: task.id,
            report_revision,
            close_attempted: false,
        })
    }

    pub(in crate::session_command) fn cancel_opened(
        coordinator: &SessionCoordinator,
        work: &WorkIdentity,
        runtime_session: &str,
    ) -> Result<(), WeftonError> {
        use wefton_contracts::{
            platform_tree_records::TreeCloseMode,
            turn_contract::{CleanupStatus, CloseRequest, TurnDeadline},
        };

        let cleanup_budget = std::time::Duration::from_secs(5);
        let expires_at = coordinator
            ._clock
            .deadline_after(cleanup_budget)
            .ok_or_else(|| refuse("windows_session_cleanup_unconfirmed"))?;
        let transport = transport_map::select(&coordinator._transports, &work.runtime_id)?;
        let closed = transport.drain(&CloseRequest {
            runtime_session_id: runtime_session.into(),
            mode: TreeCloseMode::Cancel,
            deadline: TurnDeadline {
                expires_at,
                cleanup_budget,
            },
        });
        if closed.runtime_session_id != runtime_session {
            return Err(refuse("windows_session_cleanup_unconfirmed"));
        }
        let store = coordinator._store.project_store(&work.project_id)?;
        let at = host_launch_runtime::updated_at(coordinator._clock.now())?;
        host_run_record::record_close(
            store,
            &host_run_record::RunIds::from_work(work),
            &at,
            host_run_record::ClosePhase::AbandonedLaunch,
            Some(TreeCloseMode::Cancel),
            Some(&closed),
        )
        .map_err(|failure| match failure {
            host_run_record::RecordFailure::WriteRefused(error) => *error,
            host_run_record::RecordFailure::Rows(_) => {
                refuse("windows_session_close_record_failed")
            }
        })?;
        if closed.cleanup != CleanupStatus::VerifiedStopped {
            return Err(refuse("windows_session_cleanup_unconfirmed"));
        }
        Ok(())
    }

    /// A one-shot run whose turn failed after its runtime opened ends with this process. Close
    /// the runtime now, so its isolated space is torn down and its profile and grants removed
    /// instead of outliving the process. A session the transport already closed is left alone.
    /// Returns why cleanup could not be confirmed, for the caller to add to the turn error.
    pub(in crate::session_command) fn close_after_failed_once(
        coordinator: &SessionCoordinator,
        work: &WorkIdentity,
        runtime_session: &str,
    ) -> Option<String> {
        use wefton_contracts::{
            platform_tree_records::TreeCloseMode,
            turn_contract::{CleanupStatus, CloseRequest, TurnDeadline},
        };

        let cleanup_budget = std::time::Duration::from_secs(5);
        let Some(expires_at) = coordinator._clock.deadline_after(cleanup_budget) else {
            return Some("cleanup_unconfirmed".into());
        };
        let Ok(transport) = transport_map::select(&coordinator._transports, &work.runtime_id)
        else {
            return Some("cleanup_unconfirmed".into());
        };
        let closed = transport.drain(&CloseRequest {
            runtime_session_id: runtime_session.into(),
            mode: TreeCloseMode::Cancel,
            deadline: TurnDeadline {
                expires_at,
                cleanup_budget,
            },
        });
        if closed.reason.as_deref() == Some("unknown_session") {
            return None;
        }
        if let (Ok(store), Ok(at)) = (
            coordinator._store.project_store(&work.project_id),
            host_launch_runtime::updated_at(coordinator._clock.now()),
        ) {
            host_run_record::report_failure(host_run_record::record_close(
                store,
                &host_run_record::RunIds::from_work(work),
                &at,
                host_run_record::ClosePhase::AbandonedLaunch,
                Some(TreeCloseMode::Cancel),
                Some(&closed),
            ));
        }
        (closed.cleanup != CleanupStatus::VerifiedStopped).then(|| {
            closed
                .reason
                .unwrap_or_else(|| "cleanup_unconfirmed".into())
        })
    }

    fn refuse_shell_checks(project: &StoredRecord, task: &StoredRecord) -> Result<(), WeftonError> {
        let object = |value: &JsonValue| matches!(value, JsonValue::Object(_));
        let policy = project.fields.get("policy").filter(|v| object(v));
        let meta = task.fields.get("meta").filter(|v| object(v));
        let configured = |fields: Option<&JsonValue>, keys: &[&str]| {
            let Some(JsonValue::Object(fields)) = fields else {
                return false;
            };
            keys.iter().any(|key| match fields.get(*key) {
                None | Some(JsonValue::Null) => false,
                Some(JsonValue::Array(names)) => !names.is_empty(),
                Some(_) => true,
            })
        };
        if configured(policy, &["requiredChecks", "required_checks"])
            || configured(meta, &["checks"])
        {
            return Err(refuse("runner_checks_unavailable"));
        }
        Ok(())
    }

    pub(in crate::session_command) fn verify_capture(
        _work: &WorkIdentity,
        _state: &dyn StatePorts,
    ) -> Result<(), WeftonError> {
        Err(refuse("windows_session_capture_evidence_unavailable"))
    }

    fn verified_worker_tip(
        _work: &WorkIdentity,
        _state: &dyn StatePorts,
        _task: &StoredRecord,
    ) -> Result<(String, Option<u64>), WeftonError> {
        Err(refuse("windows_session_candidate_owner_unavailable"))
    }

    fn verify_review(
        _work: &WorkIdentity,
        _state: &dyn StatePorts,
        _task: &StoredRecord,
        _window: &Window,
        _turn: &TurnRequest,
    ) -> Result<(), WeftonError> {
        Err(refuse("windows_session_review_evidence_unavailable"))
    }

    pub(in crate::session_command) fn finish(
        coordinator: &SessionCoordinator,
        ready: &host_admission::Ready,
        window: &Window,
        turn: &TurnRequest,
        reply: &str,
    ) -> Result<(), WeftonError> {
        let work = &ready.admitted.work;
        let store = coordinator._store.project_store(&work.project_id)?;
        let reply_id = format!(
            "reply:{}:{}{}",
            turn.runtime_session_id.len(),
            turn.runtime_session_id,
            turn.turn_id
        );
        let missing = || refuse("windows_session_transcript_unconfirmed");
        let settled = store
            .get("settled-replies", &reply_id)?
            .ok_or_else(missing)?;
        if text(&settled, "project_id") != Some(work.project_id.as_str())
            || text(&settled, "agent_id") != Some(work.agent_id.as_str())
            || text(&settled, "turn_id") != Some(turn.turn_id.as_str())
            || text(&settled, "session_id") != Some(turn.runtime_session_id.as_str())
            || text(&settled, "message_id") != Some(turn.message_id.as_str())
            || text(&settled, "reply") != Some(reply)
            || !matches!(settled.fields.get("addressed_message_ids"), Some(JsonValue::Array(ids))
                if ids.iter().any(|id| matches!(id, JsonValue::String(value) if value == &turn.message_id)))
        {
            return Err(missing());
        }
        let task = store
            .get("tasks", &window.task)?
            .ok_or_else(|| refuse("windows_session_task_unbound"))?;
        if text(&task, "projectId") != Some(work.project_id.as_str()) {
            return Err(refuse("windows_session_task_unbound"));
        }
        let state =
            text(&task, "state").ok_or_else(|| refuse("windows_session_task_state_unconfirmed"))?;
        let report_revision = revision(&task)?;
        let mut fields = std::collections::BTreeMap::from([
            ("taskId".into(), JsonValue::String(task.id.clone())),
            (
                "requestMessageId".into(),
                JsonValue::String(turn.message_id.clone()),
            ),
            ("turnId".into(), JsonValue::String(turn.turn_id.clone())),
            ("taskState".into(), JsonValue::String(state.into())),
            ("captureStatus".into(), JsonValue::String("complete".into())),
            (
                "cleanupStatus".into(),
                JsonValue::String("verified_stopped".into()),
            ),
            (
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(report_revision)),
            ),
        ]);
        if ready.review.is_some() {
            verify_review(work, coordinator._store.as_ref(), &task, window, turn)?;
        } else {
            let (tip, stored_revision) =
                verified_worker_tip(work, coordinator._store.as_ref(), &task)?;
            let disposition = classify_report(
                window.report_revision,
                report_revision,
                text(&task, "assignee") == Some(work.agent_id.as_str()),
                state,
                &tip,
                text(&task, "tip"),
                stored_revision,
            )?;
            fields.insert("reportedTip".into(), JsonValue::String(tip));
            fields.insert(
                "reportDisposition".into(),
                JsonValue::String(disposition.into()),
            );
        }
        let at = host_launch_runtime::updated_at(coordinator._clock.now())?;
        host_run_record::record_windows_terminal(
            store,
            &host_run_record::RunIds::from_work(work),
            &at,
            fields,
        )
    }

    pub fn windows_terminal(
        state: &dyn StatePorts,
        record: &RunRecord,
        run_id: &str,
    ) -> Result<serde_json::Value, WeftonError> {
        let unconfirmed = || refuse("windows_session_terminal_unconfirmed");
        if record.run_id != run_id || record.status != RunStatus::Done {
            return Err(unconfirmed());
        }
        let project = record.project_id.as_deref().ok_or_else(unconfirmed)?;
        let store = state.project_store(project)?;
        let JsonValue::Object(run_details) = &record.details else {
            return Err(unconfirmed());
        };
        let (Some(JsonValue::String(session)), Some(JsonValue::String(attempt))) =
            (run_details.get("sessionId"), run_details.get("attemptId"))
        else {
            return Err(unconfirmed());
        };
        let row = host_run_record::read_windows_terminal(store, session, attempt)?
            .ok_or_else(unconfirmed)?;
        if text(&row, "sessionId") != Some(session.as_str())
            || text(&row, "attemptId") != Some(attempt.as_str())
            || text(&row, "requestMessageId") != record.request_message_id.as_deref()
            || text(&row, "runId") != Some(run_id)
            || text(&row, "projectId") != Some(project)
            || text(&row, "agentId") != Some(record.agent_id.as_str())
        {
            return Err(unconfirmed());
        }
        if text(&row, "captureStatus") != Some("complete")
            || text(&row, "cleanupStatus") != Some("verified_stopped")
        {
            return Err(unconfirmed());
        }
        let task_id = text(&row, "taskId").ok_or_else(unconfirmed)?;
        let task = store.get("tasks", task_id)?.ok_or_else(unconfirmed)?;
        if text(&row, "taskState") != text(&task, "state") || revision(&row)? != revision(&task)? {
            return Err(unconfirmed());
        }
        let mut terminal = serde_json::json!({
            "command": "session",
            "subcommand": "run",
            "ok": true,
            "exit_code": 0,
            "reportRevision": revision(&row)?,
        });
        for key in [
            "projectId",
            "agentId",
            "runId",
            "attemptId",
            "taskId",
            "requestMessageId",
            "turnId",
            "taskState",
            "captureStatus",
            "cleanupStatus",
        ] {
            terminal[key] = serde_json::json!(text(&row, key).ok_or_else(unconfirmed)?);
        }
        match (text(&row, "reportDisposition"), text(&row, "reportedTip")) {
            (Some(disposition @ ("recorded" | "handoff")), Some(tip)) => {
                if text(&task, "assignee") != Some(record.agent_id.as_str())
                    || (disposition == "recorded" && text(&task, "tip") != Some(tip))
                {
                    return Err(unconfirmed());
                }
                terminal["reportDisposition"] = serde_json::json!(disposition);
                terminal["reportedTip"] = serde_json::json!(tip);
            }
            (None, None) => {}
            _ => return Err(unconfirmed()),
        }
        Ok(terminal)
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub use native::windows_terminal;
#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) use native::{
    Window, bound_request, cancel_opened, close_after_failed_once, finish, prepare, route,
    snapshot, verify_capture,
};

pub(super) fn supports(role: &str, runtime: &str, write: bool) -> bool {
    match (runtime, write) {
        ("openai.codex", true) => {
            role.eq_ignore_ascii_case("worker") || role.eq_ignore_ascii_case("engineer")
        }
        ("meta.muse", false) => role.eq_ignore_ascii_case("reviewer"),
        _ => false,
    }
}

pub(super) fn check_reply_size(reply: &str) -> Result<(), WeftonError> {
    if reply.len() > TRANSCRIPT_BYTES {
        return Err(refuse("windows_session_output_limit"));
    }
    Ok(())
}

fn classify_report(
    before: u64,
    after: u64,
    assigned_to_worker: bool,
    task_state: &str,
    verified_tip: &str,
    stored_tip: Option<&str>,
    verified_stored_revision: Option<u64>,
) -> Result<&'static str, WeftonError> {
    if !assigned_to_worker
        || !matches!(verified_tip.len(), 40 | 64)
        || !verified_tip
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(refuse("windows_session_report_unconfirmed"));
    }
    if before.checked_add(1) == Some(after)
        && task_state == "REPORTED"
        && stored_tip == Some(verified_tip)
        && verified_stored_revision == Some(after)
    {
        return Ok("recorded");
    }
    if before == after
        && matches!(task_state, "ASSIGNED" | "IN_PROGRESS")
        && verified_stored_revision.is_none()
    {
        return Ok("handoff");
    }
    Err(refuse("windows_session_report_unconfirmed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_session_role_matrix() {
        assert!(supports("worker", "openai.codex", true));
        assert!(supports("reviewer", "meta.muse", false));
        for (role, runtime, write) in [
            ("worker", "openai.codex", false),
            ("reviewer", "meta.muse", true),
            ("worker", "meta.muse", true),
            ("reviewer", "openai.codex", false),
            ("leader", "openai.codex", true),
        ] {
            assert!(!supports(role, runtime, write));
        }
    }

    #[test]
    fn windows_session_terminal_disposition_is_fail_closed() {
        let tip = "a".repeat(40);
        let other = "b".repeat(40);
        assert_eq!(
            classify_report(0, 1, true, "REPORTED", &tip, Some(&tip), Some(1)).unwrap(),
            "recorded"
        );
        assert_eq!(
            classify_report(2, 2, true, "IN_PROGRESS", &tip, None, None).unwrap(),
            "handoff"
        );
        for (before, after, assigned, state, stored_tip, witness) in [
            (0, 1, true, "REPORTED", Some(tip.as_str()), None),
            (0, 1, true, "REPORTED", Some(other.as_str()), Some(1)),
            (0, 2, true, "REPORTED", Some(tip.as_str()), Some(2)),
            (1, 2, true, "ASSIGNED", None, None),
            (0, 0, false, "ASSIGNED", None, None),
            (0, 0, true, "CLOSED", None, None),
        ] {
            assert!(
                classify_report(before, after, assigned, state, &tip, stored_tip, witness).is_err()
            );
        }
    }

    #[test]
    fn windows_session_reply_budget() {
        assert_eq!(TURN_MS, 1_800_000);
        assert!(check_reply_size(&"x".repeat(8 * 1024 * 1024)).is_ok());
        assert!(check_reply_size(&"x".repeat(10 * 1024 * 1024 + 1)).is_err());
    }
}
