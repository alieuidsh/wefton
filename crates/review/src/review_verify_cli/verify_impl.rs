use std::path::PathBuf;

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_review_rules::review_directives::Verdict;

use super::{
    ExactTipDisplay, ReviewCli, ReviewFreshness, ReviewVerification, VerifyRequest, VerifyResult,
    VerifyStatus,
};
use crate::review_history::{
    ContentRule, artifact_fingerprint, fingerprint_matches, reviewed_content,
};
use crate::review_record::support::{as_object, record_json, refuse, str_of};

fn recorded_comparable(recorded: &JsonValue) -> bool {
    as_object(recorded)
        .is_some_and(|map| str_of(map, "scope") != "paths" && !str_of(map, "head").is_empty())
}

fn verdict_of(text: &str) -> Option<Verdict> {
    match text {
        "PASS" => Some(Verdict::Pass),
        "FAIL" => Some(Verdict::Fail),
        _ => None,
    }
}

fn single_review_task(task: &JsonValue, review: &JsonValue) -> JsonValue {
    let mut copy = task.clone();
    if let JsonValue::Object(map) = &mut copy {
        map.insert(
            "reviews".to_string(),
            JsonValue::Array(vec![review.clone()]),
        );
    }
    copy
}

pub(super) fn verify(
    cli: &ReviewCli,
    request: &VerifyRequest,
) -> Result<VerifyResult, WeftonError> {
    let task = cli
        ._state
        .store()
        .get("tasks", &request.task_id)?
        .ok_or_else(|| refuse(ErrorCode::NotFound, "task not found", "task_not_found"))?;
    if let Some(project) = &request.project_id
        && str_of(&task.fields, "projectId") != *project
    {
        return Err(refuse(
            ErrorCode::InvalidInput,
            "the task belongs to a different project",
            "project_mismatch",
        ));
    }
    let reviews: Vec<JsonValue> = match task.fields.get("reviews") {
        Some(JsonValue::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    if reviews.is_empty() {
        return Ok(VerifyResult {
            task_id: request.task_id.clone(),
            status: VerifyStatus::NoReview,
            reason: Some("no_review".to_string()),
            reviews: Vec::new(),
        });
    }
    let assignee = str_of(&task.fields, "assignee");
    let worktree = cli
        ._agents
        .get_agent(&assignee)
        .ok()
        .as_ref()
        .and_then(as_object)
        .map(|map| {
            let primary = str_of(map, "worktree");
            if primary.is_empty() {
                str_of(map, "worktreePath")
            } else {
                primary
            }
        })
        .filter(|value| !value.is_empty());
    let current = worktree.as_ref().and_then(|path| {
        let dir = PathBuf::from(path);
        let whose = seat_repo_for_verify(
            cli._state.as_ref(),
            &str_of(&task.fields, "projectId"),
            &dir,
        );
        artifact_fingerprint(&cli._history, &dir, None, &whose).ok()
    });
    let task_json = record_json(&task);
    let mut rows = Vec::new();
    for review in &reviews {
        let map = as_object(review);
        let recorded = map
            .and_then(|m| m.get("artifact"))
            .filter(|a| !matches!(a, JsonValue::Null))
            .cloned();
        let verdict = map.and_then(|m| verdict_of(&str_of(m, "verdict")));
        let (status, reason, changed) = match (&recorded, &current) {
            (_, None) => (
                ReviewFreshness::Unavailable,
                Some("fingerprint_unavailable".to_string()),
                Vec::new(),
            ),
            (None, _) => (
                ReviewFreshness::Unavailable,
                Some("review_artifact_missing".to_string()),
                Vec::new(),
            ),
            (Some(rec), Some(_)) if !recorded_comparable(rec) => (
                ReviewFreshness::Unavailable,
                Some("review_artifact_not_comparable".to_string()),
                Vec::new(),
            ),
            (Some(rec), Some(cur)) if fingerprint_matches(rec, cur) => {
                (ReviewFreshness::Fresh, None, Vec::new())
            }
            (Some(_), Some(_)) => {
                let restored = verdict == Some(Verdict::Pass)
                    && worktree.as_ref().is_some_and(|path| {
                        let own = single_review_task(&task_json, review);
                        let dir = PathBuf::from(path);
                        let whose = seat_repo_for_verify(
                            cli._state.as_ref(),
                            &str_of(&task.fields, "projectId"),
                            &dir,
                        );
                        reviewed_content(&cli._history, &own, &dir, &whose)
                            .ok()
                            .flatten()
                            .is_some_and(|content| content.rule == ContentRule::SnapshotContent)
                    });
                if restored {
                    (
                        ReviewFreshness::Fresh,
                        Some("snapshot_content".to_string()),
                        Vec::new(),
                    )
                } else {
                    (
                        ReviewFreshness::Stale,
                        Some("artifact_changed".to_string()),
                        Vec::new(),
                    )
                }
            }
        };
        rows.push(ReviewVerification {
            review_id: map.map(|m| str_of(m, "id")).unwrap_or_default(),
            reviewer_agent_id: map
                .map(|m| str_of(m, "reviewerAgentId"))
                .filter(|value| !value.is_empty()),
            verdict,
            recorded_fingerprint: recorded,
            current_fingerprint: current.clone(),
            changed_paths: changed,
            status,
            reason,
        });
    }
    let (status, reason) = if rows.iter().any(|row| row.status == ReviewFreshness::Stale) {
        (VerifyStatus::Stale, Some("artifact_changed".to_string()))
    } else if rows
        .iter()
        .any(|row| row.status == ReviewFreshness::Unavailable)
    {
        (
            VerifyStatus::Unverifiable,
            Some("fingerprint_unavailable".to_string()),
        )
    } else {
        (VerifyStatus::Fresh, None)
    };
    Ok(VerifyResult {
        task_id: request.task_id.clone(),
        status,
        reason,
        reviews: rows,
    })
}

fn recorded_fail(fields: &std::collections::BTreeMap<String, JsonValue>) -> Option<String> {
    use crate::review_assign::lifecycle::{fields as object, string, unsigned};
    let revision = unsigned(fields, "reportRevision")?;
    let JsonValue::Array(reviews) = fields.get("reviews")? else {
        return None;
    };
    let review = reviews
        .iter()
        .rev()
        .filter_map(object)
        .find(|row| unsigned(row, "reportRevision") == Some(revision))?;
    if string(review, "verdict") != Some("FAIL") || string(review, "id").is_none_or(str::is_empty) {
        return None;
    }
    let tip = string(review, "reviewedOid")?;
    (tip.len() == 40 && tip.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| tip.to_ascii_lowercase())
}

// gitrepo-reviewed: seat_repo_for_verify
fn seat_repo_for_verify(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
    seat: &std::path::Path,
) -> wefton_foundation::git_repo::GitRepo {
    let Ok(Some(row)) = state.store().get("projects", project) else {
        return wefton_foundation::git_repo::GitRepo::wefton_made();
    };
    let Some(JsonValue::String(repo)) = row.fields.get("repo") else {
        return wefton_foundation::git_repo::GitRepo::wefton_made();
    };
    let repo = std::path::Path::new(repo);
    if !repo.is_absolute() {
        return wefton_foundation::git_repo::GitRepo::wefton_made();
    }
    let verified = wefton_foundation::git_repo::VerifiedGitFolder::from_row(&row.fields);
    let whose = wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(seat, verified, repo);
    wefton_messages::task_lifecycle::with_project_repair(whose, state.store(), &row, repo)
}

pub(super) fn verify_exact_tip(
    state: &dyn wefton_state_ports::store::StatePorts,
    _git: &dyn wefton_execution_ports::process::GitRunPort,
    request: &VerifyRequest,
) -> Result<ExactTipDisplay, WeftonError> {
    use crate::review_assign::lifecycle::{owning_project, project_lock, task};
    use wefton_feature_ports::{required_checks, review_freshness::Freshness};

    let (project, _) = owning_project(state, &request.task_id)?;
    if request.project_id.as_ref().is_some_and(|id| id != &project) {
        return Err(refuse(
            ErrorCode::InvalidInput,
            "Task belongs to a different project / 工作項目屬於其他專案",
            "project_mismatch",
        ));
    }
    let store = state.project_store(&project)?;
    let _lock = match project_lock(store, &project) {
        Ok(lock) => lock,
        Err(error)
            if matches!(error.details.get("reason"), Some(JsonValue::String(reason))
            if reason == "lock_timeout") =>
        {
            return Ok(ExactTipDisplay {
                freshness: Freshness {
                    reviewed: None,
                    tip: None,
                    invalidated_by: None,
                },
                failed_tip: None,
                promotion_hold: None,
            });
        }
        Err(error) => return Err(error),
    };
    let current = task(store, &project, &request.task_id)?;
    let policy = state
        .store()
        .get("projects", &project)?
        .and_then(|mut row| row.fields.remove("policy"))
        .unwrap_or(JsonValue::Null);
    wefton_messages::task_lifecycle::require_report_checks(store, &policy, &current, &project)?;
    let promotion_hold = required_checks::not_run_here_promotion_hold(&policy, &current.fields);
    let failed_tip = recorded_fail(&current.fields);
    #[cfg(windows)]
    let freshness = verify_windows_candidate(state, store, &project, current, &request.actor)?;
    #[cfg(not(windows))]
    let freshness = if let Some(tip) =
        wefton_messages::task_lifecycle::fixed_review_tip(store, &current)?
    {
        wefton_feature_ports::review_freshness::compare(&current.fields, Some(tip))
    } else {
        use crate::review_assign::lifecycle::{string, worker_worktree};
        let mut current = current;
        let agent = match string(&current.fields, "assignee") {
            Some(id) => store.get("agents", id)?,
            None => None,
        };
        let tip = wefton_feature_ports::review_freshness::repair_tip(&current.fields)
            .map(str::to_owned)
            .or_else(|| {
                agent
                    .filter(|agent| string(&agent.fields, "projectId") == Some(project.as_str()))
                    .and_then(|agent| {
                        worker_worktree(&agent.fields).and_then(|dir| {
                            let whose = seat_repo_for_verify(state, &project, dir);
                            _git.head_commit(dir, &whose).ok()
                        })
                    })
            });
        wefton_feature_ports::review_freshness::reconcile(
            store,
            &mut current,
            &request.actor,
            tip.as_deref(),
        )?
    };
    Ok(ExactTipDisplay {
        freshness,
        failed_tip,
        promotion_hold,
    })
}

#[cfg(windows)]
fn verify_windows_candidate(
    state: &dyn wefton_state_ports::store::StatePorts,
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    mut task: wefton_state_ports::store::StoredRecord,
    actor: &str,
) -> Result<wefton_feature_ports::review_freshness::Freshness, WeftonError> {
    use crate::review::ledger::REVIEW_RECORDS_COLLECTION;
    use crate::review_assign::lifecycle::{fields, replace, string, unsigned};
    use crate::review_copy::archive_copy::{WindowsReviewCandidate, open_windows_candidate_repo};
    use wefton_feature_ports::review_freshness::{compare, observe, selected_pass};
    use wefton_policy_rules::rbac::{Principal, parse_principal};

    let authorized = match parse_principal(actor) {
        Principal::Human(_) => true,
        Principal::Agent(id) => store.get("agents", &id)?.is_some_and(|row| {
            string(&row.fields, "projectId") == Some(project)
                && string(&row.fields, "role") == Some("leader")
                && string(&row.fields, "status").is_some_and(|status| status != "RETIRED")
        }),
        Principal::Invalid => false,
    };
    if !authorized {
        return Err(refuse(
            ErrorCode::Forbidden,
            "Only an owner or project leader may verify a Windows review",
            "windows_review_verify_actor",
        ));
    }
    let candidate = WindowsReviewCandidate::from_report(project, &task)?;
    let mismatch = || {
        refuse(
            ErrorCode::Conflict,
            "Stored PASS does not match the assigned Windows review",
            "windows_review_pass_mismatch",
        )
    };
    let repo = open_windows_candidate_repo(state, &candidate)?;
    let tip = repo.resolve_ref()?;
    if tip.len() != 40
        || !tip
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(mismatch());
    }
    let Some(pass) = selected_pass(&task.fields) else {
        return Ok(compare(&task.fields, Some(&tip)));
    };
    let id = string(pass, "id").ok_or_else(mismatch)?;
    let reviewer = string(&task.fields, "reviewerAgentId").ok_or_else(mismatch)?;
    let request = string(&task.fields, "reviewRequestMessageId").ok_or_else(mismatch)?;
    let message = store.get("messages", request)?.ok_or_else(mismatch)?;
    let body = message
        .fields
        .get("body")
        .and_then(fields)
        .ok_or_else(mismatch)?;
    let ledger = store
        .get(REVIEW_RECORDS_COLLECTION, id)?
        .ok_or_else(mismatch)?;
    if crate::review::loop_sync::stable_review_id(request) != id
        || reviewer == candidate.agent
        || string(&message.fields, "project_id") != Some(project)
        || string(&message.fields, "task_id") != Some(task.id.as_str())
        || string(&message.fields, "to") != Some(reviewer)
        || string(body, "kind") != Some("review_request")
        || string(body, "taskId") != Some(task.id.as_str())
        || unsigned(body, "reportRevision") != Some(candidate.revision)
        || string(pass, "reviewerAgentId") != Some(reviewer)
        || string(pass, "reviewedOid") != Some(candidate.tip)
        || string(&ledger.fields, "verdict") != Some("PASS")
        || string(&ledger.fields, "reviewer_agent_id") != Some(reviewer)
        || string(&ledger.fields, "reviewedOid") != Some(candidate.tip)
        || unsigned(&ledger.fields, "report_revision") != Some(candidate.revision)
    {
        return Err(mismatch());
    }
    if tip != candidate.tip {
        let report_tip = task.fields.get("tip").cloned().ok_or_else(mismatch)?;
        let audits = observe(&mut task, actor, &tip)?;
        task.fields.insert("tip".into(), report_tip);
        if !audits.is_empty() {
            store.commit_audited_at_head(&[replace(task.clone())], &audits)?;
        }
    }
    Ok(compare(&task.fields, Some(&tip)))
}
