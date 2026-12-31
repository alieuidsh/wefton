use sha2::{Digest, Sha256};
use wefton_feature_ports::agents::{AgentService, SpawnRequest};
use wefton_feature_ports::sessions::{AskHandle, AskRequest, AskStatus, RunStatus};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::audit::sanitize_audit_event;

use super::{AdhocRequest, AdhocReviewOutcome, ReviewCli, adhoc_review_ceiling_ms};
use crate::review_record::support::{as_object, refuse, text};

fn field<'a>(agent: &'a JsonValue, key: &str) -> Option<&'a str> {
    match as_object(agent)?.get(key)? {
        JsonValue::String(value) if !value.trim().is_empty() => Some(value),
        _ => None,
    }
}

fn eligible(agent: &JsonValue, project: &str) -> bool {
    field(agent, "role") == Some("worker")
        && field(agent, "projectId") == Some(project)
        && matches!(field(agent, "status"), Some("IDLE" | "BUSY"))
        && field(agent, "id").is_some()
        && field(agent, "worktree").is_some()
}

fn unsuitable_worker() -> WeftonError {
    refuse(
        ErrorCode::InvalidInput,
        "review requires a live worker with a worktree in the project",
        "worker_worktree_required",
    )
}

fn choose_worker(agents: &dyn AgentService, req: &AdhocRequest) -> Result<JsonValue, WeftonError> {
    if let Some(worker) = &req.worker {
        let id = agents
            .resolve_agent_id(worker, Some(&req.project_id))
            .map_err(|err| match err.code {
                ErrorCode::NotFound | ErrorCode::InvalidInput => unsuitable_worker(),
                _ => err,
            })?;
        let agent = agents.get_agent(&id)?;
        return eligible(&agent, &req.project_id)
            .then_some(agent)
            .ok_or_else(unsuitable_worker);
    }
    let mut candidates: Vec<_> = agents
        .list_agent_rows(&req.project_id, None, Some("worker"), true)?
        .into_iter()
        .filter(|agent| eligible(agent, &req.project_id))
        .collect();
    if candidates.len() == 1 {
        return Ok(candidates.remove(0));
    }
    let ids: Vec<_> = candidates.iter().filter_map(|a| field(a, "id")).collect();
    let names = candidates
        .iter()
        .zip(&ids)
        .map(|(agent, id)| format!("{} ({id})", field(agent, "name").unwrap_or(id)))
        .collect::<Vec<_>>()
        .join(", ");
    let mut err = refuse(
        ErrorCode::InvalidInput,
        &format!(
            "choose one worker with --worker. Candidates: {}",
            if names.is_empty() { "(none)" } else { &names }
        ),
        "worker_ambiguous",
    );
    err.details.insert(
        "candidates".into(),
        JsonValue::Array(ids.into_iter().map(text).collect()),
    );
    Err(err)
}

fn agent_id(agent: &JsonValue) -> Result<&str, WeftonError> {
    field(agent, "id").ok_or_else(|| {
        refuse(
            ErrorCode::IntegrityFailure,
            "review agent record is missing its id",
            "review_agent_identity_missing",
        )
    })
}

fn reviewer(
    agents: &dyn AgentService,
    req: &AdhocRequest,
    worker: &JsonValue,
    parent: &str,
) -> Result<String, WeftonError> {
    let roster = agents.list_agent_rows(&req.project_id, None, None, true)?;
    let worktree = field(worker, "worktree");
    if let Some(agent) = roster.iter().find(|agent| {
        field(agent, "projectId") == Some(req.project_id.as_str())
            && field(agent, "role") == Some("reviewer")
            && field(agent, "status") == Some("IDLE")
            && field(agent, "worktree") == worktree
    }) {
        return agent_id(agent).map(str::to_owned);
    }
    // Automatic reviewer creation has no installed-runtime resolver.
    // Require the ordinary agent creation path for ACP assignments.
    let runtime = field(worker, "runtimePluginId").or_else(|| field(worker, "runtime"));
    let Some(runtime) =
        runtime.filter(|id| !wefton_contracts::acp_manifest_facts::uses_generic_acp(id))
    else {
        return Err(refuse(
            ErrorCode::InvalidInput,
            "Create a reviewer with a confirmed runtime before requesting this review / 請先使用已確認的執行環境建立審查者，再請求審查",
            "review_runtime_unconfirmed",
        ));
    };
    let suffix = roster
        .iter()
        .filter_map(|agent| {
            field(agent, "name")?
                .strip_prefix("auto-review-")?
                .parse::<u64>()
                .ok()
        })
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| {
            refuse(
                ErrorCode::Conflict,
                "reviewer names exhausted",
                "review_name_exhausted",
            )
        })?;
    let spawned = agents.spawn_agent(&SpawnRequest {
        project_id: req.project_id.clone(),
        role: "reviewer".into(),
        actor: req.actor.clone(),
        runtime: Some(runtime.to_owned()),
        parent: Some(parent.to_owned()),
        model: None,
        effort: None,
        worktree: None,
        worktree_of: Some(agent_id(worker)?.to_owned()),
        refs: Vec::new(),
        options: Vec::new(),
        no_create_worktree: false,
        purpose: Some("one-shot review".into()),
        name: Some(format!("auto-review-{suffix}")),
        task_class: None,
    })?;
    agent_id(&spawned).map(str::to_owned)
}

fn classify(handle: AskHandle, reviewer_id: String) -> Result<AdhocReviewOutcome, WeftonError> {
    let reply = || {
        handle.reply.clone().ok_or_else(|| {
            let failed = handle.run_status == RunStatus::Failed;
            refuse(
                ErrorCode::IoError,
                "review run did not return a reply",
                if failed { "run_failed" } else { "no_reply" },
            )
        })
    };
    if handle.status == AskStatus::OlderReply || handle.older_reply {
        return Ok(AdhocReviewOutcome::OlderReply(reply()?));
    }
    if handle.status == AskStatus::Running {
        return Ok(AdhocReviewOutcome::StillRunning {
            reviewer_id,
            run_id: handle.run_id,
        });
    }
    if handle.reply_type.as_deref() == Some("BLOCKER") {
        return Ok(AdhocReviewOutcome::Blocker(reply()?));
    }
    Ok(AdhocReviewOutcome::Reply(reply()?))
}

fn adhoc_actor_ok(actor: &str) -> bool {
    actor
        .strip_prefix("human:")
        .is_some_and(|name| !name.is_empty() && !name.chars().any(char::is_whitespace))
}

pub(super) fn run(cli: &ReviewCli, req: &AdhocRequest) -> Result<AdhocReviewOutcome, WeftonError> {
    if req.what.trim().is_empty() || req.project_id.trim().is_empty() || !adhoc_actor_ok(&req.actor)
    {
        return Err(refuse(
            ErrorCode::InvalidInput,
            "review requires a subject, project and human actor",
            "invalid_review_request",
        ));
    }
    let agents = cli._agents.as_ref();
    let worker = choose_worker(agents, req)?;
    let sender = agents.current_leader(&req.project_id)?.ok_or_else(|| {
        refuse(
            ErrorCode::InvalidInput,
            "review requires a project leader to send the request",
            "ask_sender_unresolved",
        )
    })?;
    let reviewer_id = reviewer(agents, req, &worker, &sender)?;
    let subject_sha256: String = Sha256::digest(req.what.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let audit = sanitize_audit_event(
        &req.actor,
        "review.adhoc",
        &text(&format!("project:{}", req.project_id)),
        &JsonValue::Null,
        &JsonValue::Object(
            [
                ("subject_sha256".into(), text(&subject_sha256)),
                ("worker_id".into(), text(agent_id(&worker)?)),
                ("reviewer_id".into(), text(&reviewer_id)),
            ]
            .into(),
        ),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    cli._state.audit().append(&audit, &mut |_| {})?;
    let result = cli._sessions.ask_agent(&AskRequest {
        routing: None,
        agent: reviewer_id.clone(),
        text: format!("Review {}", req.what),
        actor: req.actor.clone(),
        project_id: Some(req.project_id.clone()),
        from: Some(sender),
        request_id: None,
        task: None,
        task_assign: false,
        task_tier: None,
        write: false,
        model: None,
        effort: None,
        named_choice: Default::default(),
        timeout_min: Some(adhoc_review_ceiling_ms() / 60_000),
        context: Some(wefton_contracts::proto_vocab::ContextPolicy::Fresh),
        ignore_quota: false,
        kind: None,
        files: Vec::new(),
    })?;
    classify(result, reviewer_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adhoc_review_refuses_a_model_claim() {
        assert!(adhoc_actor_ok("human:op"));
        assert!(!adhoc_actor_ok("agent:w1"));
        assert!(!adhoc_actor_ok("model:"));
        assert!(
            !adhoc_actor_ok("model:atlas"),
            "a bare model claim requests no ad-hoc review"
        );
    }

    fn handle(status: AskStatus, reply: Option<&str>, reply_type: Option<&str>) -> AskHandle {
        AskHandle {
            run_id: "run-1".into(),
            request_message_id: "request-1".into(),
            status,
            run_status: RunStatus::Running,
            reason_code: None,
            next_step: None,
            reply_message_id: None,
            reply: reply.map(str::to_owned),
            reply_type: reply_type.map(str::to_owned),
            old_request_message_id: None,
            task_status: None,
            older_reply: false,
            files_changed: None,
            older_queued_count: None,
            details: None,
        }
    }

    #[test]
    fn uses_reply_metadata_after_older_and_running_outcomes() {
        let reviewer = String::from("reviewer-1");
        let previous = handle(AskStatus::OlderReply, Some("older"), Some("BLOCKER"));
        assert_eq!(
            classify(previous, reviewer.clone()).unwrap(),
            AdhocReviewOutcome::OlderReply("older".into())
        );
        let running = handle(AskStatus::Running, None, None);
        assert_eq!(
            classify(running, reviewer.clone()).unwrap(),
            AdhocReviewOutcome::StillRunning {
                reviewer_id: reviewer.clone(),
                run_id: "run-1".into()
            }
        );
        let blocker = handle(AskStatus::Done, Some("upstream missing"), Some("BLOCKER"));
        assert_eq!(
            classify(blocker, reviewer.clone()).unwrap(),
            AdhocReviewOutcome::Blocker("upstream missing".into())
        );
        let answer = handle(
            AskStatus::Done,
            Some("BLOCKER: quoted text"),
            Some("ANSWER"),
        );
        assert_eq!(
            classify(answer, reviewer).unwrap(),
            AdhocReviewOutcome::Reply("BLOCKER: quoted text".into())
        );
    }
}
