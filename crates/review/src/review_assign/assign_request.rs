#[path = "outbox.rs"]
mod outbox;
use super::*;
#[path = "generation.rs"]
mod generation;
pub(crate) fn assign(
    coordinator: &ReviewCoordinator,
    request: &AssignRequest,
) -> Result<AssignOutcome, WeftonError> {
    assign_inner(coordinator, request, None)
}

/// Why the review-vendor decision passed over the requested seat, in the
/// decision's own terms, English and Traditional Chinese: the seat that
/// did the work never reviews it, a signed-out seat cannot start, the
/// author's vendor reviews nothing while another vendor can, and a busy
/// or held seat waits. Falls back to the bare choice for order losses.
fn substitution_why(
    coordinator: &ReviewCoordinator,
    project: &str,
    policy: &PolicyReview,
    requested: &StoredRecord,
    authors: &[StoredRecord],
    gone: &dyn Fn(&StoredRecord) -> bool,
) -> (&'static str, &'static str) {
    use wefton_contracts::runtime_list::vendor::Vendor;
    if authors.iter().any(|row| row.id == requested.id) {
        return (
            "the requested seat did the task's work",
            "請求的席位執行了該任務",
        );
    }
    if gone(requested) {
        return ("the requested seat is signed out", "請求的席位已登出");
    }
    let vendor = policy.vendor(requested);
    let mut known_author = false;
    let mut same_vendor = false;
    for row in authors {
        let author = policy.vendor(row);
        if author.is_unknown() {
            continue;
        }
        known_author = true;
        if !Vendor::differs(&author, &vendor) {
            same_vendor = true;
        }
    }
    if known_author && same_vendor && !vendor.is_unknown() {
        return ("same vendor as the author", "與作者同廠商");
    }
    if crate::review_assign::lifecycle::held_seats(coordinator, project)
        .is_ok_and(|held| held(requested))
    {
        return ("the requested seat is held", "請求的席位暫停中");
    }
    if string(&requested.fields, "status") != Some("IDLE") {
        return ("the requested seat is busy", "請求的席位忙碌中");
    }
    ("review choice", "審查選擇")
}

fn refusal_state_key(
    fields: &std::collections::BTreeMap<String, JsonValue>,
    loop_status: &str,
    reason: &str,
) -> String {
    let state = string(fields, "state").unwrap_or("");
    let report_rev = unsigned(fields, "reportRevision").unwrap_or(0);
    let rework_round = unsigned(fields, "reworkRound").unwrap_or(0);
    let tip = string(fields, "tip").unwrap_or("");
    format!("{state}|{report_rev}|{rework_round}|{tip}|{loop_status}|{reason}")
}

pub(crate) fn assign_refused_for_current_state(
    store: &dyn wefton_state_ports::store::StorePort,
    task: &StoredRecord,
) -> bool {
    let Some(recorded) = string(&task.fields, "reviewAssignRefusedState") else {
        return false;
    };
    if super::super::scoped_restack_verdict(&task.fields) || super::super::join_scoped(&task.fields)
    {
        return false;
    }
    let (loop_status, reason) = match crate::review::loop_sync::loop_state(store, &task.id) {
        Ok(Some(state))
            if state.status == crate::review::fix_loop::LoopStatus::NeedsOwner
                && !wefton_feature_ports::required_checks::at_return_limit(&task.fields) =>
        {
            ("needs_owner", "review_loop_needs_owner")
        }
        Err(error) if crate::review::loop_sync::is_unknown_loop_status(&error) => {
            ("unknown", "review_loop_status_unknown")
        }
        _ => return false,
    };
    recorded == refusal_state_key(&task.fields, loop_status, reason)
}

// A reused request does not commit a new assignment. Clear any prior
// refusal on that path too, without rewriting a clean task on every retry.
fn clear_reused_refusal(store: &dyn StorePort, task: &mut StoredRecord) -> Result<(), WeftonError> {
    if task.fields.contains_key("reviewAssignRefusedState")
        || task.fields.contains_key("reviewAssignRefusedAt")
    {
        *task = store
            .update("tasks", &task.id, Some(task.version), &mut |row| {
                row.fields.remove("reviewAssignRefusedState");
                row.fields.remove("reviewAssignRefusedAt");
                Ok(Some(row.clone()))
            })?
            .value;
    }
    Ok(())
}

pub(super) fn assign_inner(
    coordinator: &ReviewCoordinator,
    request: &AssignRequest,
    part: Option<&AssignmentPart<'_>>,
) -> Result<AssignOutcome, WeftonError> {
    // The scope fixes the project first: without it the caller is judged
    // bare, so a missing or foreign task answers the same refusal.
    let (project, _) = scope(coordinator, &request.task_id).map_err(|error| {
        if !request.override_diversity || crate::review_assign::lifecycle::is_person(&request.actor)
        {
            error
        } else {
            crate::review_assign::lifecycle::override_refused()
        }
    })?;
    if request.override_diversity {
        crate::review_assign::lifecycle::require_override_authority(
            coordinator,
            &project,
            &request.actor,
        )?;
    }
    if request.focus.as_deref().is_some_and(|focus| {
        super::super::js_string_units(focus) > super::super::FOCUS_JS_UNITS_MAX
    }) {
        return Err(err_with_reason(
            ErrorCode::InvalidInput,
            "focus is longer than 8000 characters",
            "focus_too_long",
        ));
    }
    let store = coordinator.state.project_store(&project)?;
    let _review = review_lock(store, &project)?;
    let project_guard = project_lock(store, &project)?;
    let mut current = task(store, &project, &request.task_id)?;
    if part.is_some_and(|part| unsigned(&current.fields, "reportRevision") != Some(part.revision)) {
        return Err(err_with_reason(
            ErrorCode::Conflict,
            "review report revision changed",
            "review_parts_revision_changed",
        ));
    }
    // An owner-held loop may be waiting in IN_PROGRESS. Keep the actionable
    // owner diagnostic ahead of the generic lifecycle refusal for that case.
    if string(&current.fields, "state") != Some("IN_PROGRESS") {
        if wefton_feature_ports::review_freshness::repair_confirmation_pending(&current.fields) {
            return Err(super::super::repair_confirm::pending_error());
        }
        require_report(&current)?;
    }
    if current.fields.contains_key("integratedBatch") {
        return Err(err_with_reason(
            ErrorCode::Conflict,
            "Approval was published",
            "review_already_published",
        ));
    }
    let generation::Selection {
        scope_part,
        scoped_request,
        mut rotation,
    } = generation::select(store, &current, part, request)?;
    let request = &scoped_request;
    let sender = sender(coordinator, &project, store, &request.actor, &current)?;
    let worker = worker(store, &project, &current)?;
    let settings = policy(coordinator.state.as_ref(), &project)?;
    let policy = PolicyReview::new(coordinator.models.as_ref(), &settings)?.with_work(
        store,
        &worker,
        &request.task_id,
    )?;
    let scoped = super::super::scoped_restack_verdict(&current.fields);
    // A join row keeps no scope; its review scope is derived from the
    // three ids. The same guards apply as for a stored scope.
    let join = super::super::join_scoped(&current.fields);
    if !scoped
        && current
            .fields
            .get("restackScope")
            .is_some_and(|s| s != &JsonValue::Null)
    {
        return Err(err_with_reason(
            ErrorCode::Conflict,
            "Invalid restack scope",
            "review_scope_incomplete",
        ));
    }
    let rework_round = unsigned(&current.fields, "reworkRound")
        .and_then(|round| u32::try_from(round).ok())
        .unwrap_or(0);
    let owner_command = owner_close_command(&current.id, string(&current.fields, "state"));
    let loop_snapshot = crate::review::loop_sync::loop_state(store, &current.id);
    let needs_owner = match &loop_snapshot {
        Ok(Some(state))
            if state.status == crate::review::fix_loop::LoopStatus::NeedsOwner
                && !wefton_feature_ports::required_checks::at_return_limit(&current.fields) =>
        {
            Some(state.clone())
        }
        _ => None,
    };
    let unknown_status = match &loop_snapshot {
        Err(error) => crate::review::loop_sync::is_unknown_loop_status(error),
        _ => false,
    };

    if let Err(error) = loop_snapshot
        && !unknown_status
    {
        return Err(error);
    }
    let mut takeover_requested: Option<String> = None;
    let takeover = (!unknown_status)
        .then(|| crate::review::loop_sync::stored_takeover(store, &current.id))
        .transpose()?
        .flatten();
    let cycle_base = crate::review::loop_sync::cycle_base_round(store, &current.id)?;
    let requested = match takeover {
        Some(stored)
            if stored.status == crate::review::fix_loop::LoopStatus::Open
                && !scoped
                && !join
                && crate::review::rework_round::ReworkRound::at_stored(
                    rework_round,
                    cycle_base,
                    stored.limit,
                )
                .takeover_window() =>
        {
            match reviewer(store, &project, &current, &stored.reviewer) {
                Ok(takeover) => {
                    takeover_requested = Some(request.reviewer_agent_id.clone());
                    takeover
                }
                Err(error) if string(&error.details, "reason") == Some("reviewer_invalid") => {
                    crate::runtime_evidence::check_unavailable(store, &worker, &stored.reviewer)?;
                    project_guard.release()?;
                    crate::review::loop_sync::escalate_takeover_unavailable(
                        store,
                        coordinator.messages.as_ref(),
                        &project,
                        &current.id,
                        &request.reviewer_agent_id,
                        rework_round,
                    )?;
                    return Err(err_with_reason(
                        ErrorCode::Forbidden,
                        &format!(
                            "the stored takeover reviewer {} is no longer eligible for round {rework_round}; owner escalation sent / 儲存的接管審查者 {} 已不再符合資格（第 {rework_round} 輪）；已發送需要負責人介入通知",
                            stored.reviewer, stored.reviewer
                        ),
                        "review_takeover_unavailable",
                    ));
                }
                Err(error) => return Err(error),
            }
        }
        _ => reviewer(store, &project, &current, &request.reviewer_agent_id)?,
    };
    let mut notices = Vec::new();
    if let Some(requested_agent) = &takeover_requested {
        notices.push(format!(
            "review.takeover_routed: requested {requested_agent} assigned {} (round {rework_round}) / 已改派審查：請求 {requested_agent}，改派 {}（第 {rework_round} 輪）",
            requested.id, requested.id
        ));
    }
    // Who reviews is the one review-vendor decision. Only a person's
    // or leader's explicit override, and `off`, keep the requested
    // seat without asking; anything else asks it with facts read
    // fresh. An exact reviewer (the launch road's planned seat) still
    // asks: when the choice names another seat the substitution is
    // refused below, never silent. A named part asks too and waits on
    // a tell or a wait; only an assignment keeps its requested
    // reviewer, since its run is reserved for that seat. A signed-out
    // seat cannot start, so it never counts as kept.
    let authors = authors(store, &worker, &current)?;
    let gone = |seat: &StoredRecord| {
        string(&seat.fields, "runtimePluginId")
            .is_some_and(|runtime| signed_out(coordinator, runtime))
    };
    let original = repair_reviewer(coordinator, store, &current)?;
    let sampled = current.fields.contains_key("sampleReview");
    if sampled
        && (gone(&requested)
            || !request.exact_reviewer
            || string(&current.fields, "reviewRequestMessageId").is_some()
            || string(&requested.fields, "status") != Some("IDLE")
            || held_seats(coordinator, &project)?(&requested))
    {
        return Err(err_with_reason(
            ErrorCode::Conflict,
            "Independent review unavailable / 無法進行獨立審查",
            "reviewer_invalid",
        ));
    }
    let keep = sampled || request.override_diversity
        // `off` keeps main's Keep: the requested seat sticks, whatever
        // its vendor; the table is not asked. (Without a requested
        // seat the table still decides: line 5 over any seat.)
        || (policy.mode == DiversityMode::Keep && !gone(&requested))
        // A community seat never gates: while the question is
        // unanswered it assigns advisory, without waiting for an
        // answer about independence it never claims. Under `require`
        // the choice still refuses it below.
        || (policy.answer == StoredAnswer::Unanswered
            && string(&requested.fields, "runtimePluginId")
                .is_some_and(|runtime| runtime.starts_with("unverified.")));
    let keep_part = part.is_some() || scope_part.is_some();
    let requested_id = requested.id.clone();
    let mut waiting_notice = None;
    let mut additional_seat = None;
    // `off` with a signed-out requested seat: the first idle seat that
    // can start, any vendor, like main's fallback; with none the
    // requested seat sticks and its start names the sign-in.
    let off_fallback = if policy.mode == DiversityMode::Keep && gone(&requested) {
        let wefton_state_ports::store::Bounded::Complete(idle) = store.list_bounded(
            "agents",
            &|row| {
                string(&row.fields, "projectId") == Some(project.as_str())
                    && string(&row.fields, "role") == Some("reviewer")
                    && string(&row.fields, "status") == Some("IDLE")
            },
            100_000,
            100_001,
        )?
        else {
            return Err(err_with_reason(
                ErrorCode::InvalidInput,
                "Too many agents",
                "review_agents_over_limit",
            ));
        };
        idle.into_iter()
            .filter(|row| authors.iter().all(|author| author.id != row.id) && !gone(row))
            .min_by(|left, right| left.id.cmp(&right.id))
    } else {
        None
    };
    let reviewer = if keep {
        requested
    } else if let Some(fallback) = off_fallback {
        notices.push(format!(
            "review.reviewer_substituted: requested {requested_id} replaced by {} (signed out)",
            fallback.id
        ));
        fallback
    } else {
        // The choice names a seat; when it died between the facts and
        // the take, ask once more with fresh facts, then take the
        // requested seat when it still validates, else fail loud.
        let mut chosen = None;
        for _ in 0..2 {
            let decision =
                choose_reviewer_for(coordinator, &request.task_id, &requested_id, &request.actor)?;
            let (seat, waiting) = match &decision.choice {
                // A named part keeps its requested reviewer on an
                // assignment; its run is reserved for that seat.
                ReviewChoice::Assign { seat, .. } if !keep_part => (seat.clone(), None),
                ReviewChoice::Assign { .. } => (requested_id.clone(), None),
                ReviewChoice::Wait { seat } => {
                    let allow = allow_command(&current.id, &requested_id);
                    let mut said = reviewer_wait_text(coordinator, &project, seat)?;
                    said.push_str(&format!(
                        ". To allow the same vendor run `{allow}` / 若允許同廠商，執行 `{allow}`"
                    ));
                    (seat.clone(), Some(said))
                }
                ReviewChoice::Tell { kind, vendor } => {
                    // Under `require` a community seat can never gate,
                    // so when the choice names no seat at all the
                    // requested community seat is refused outright
                    // instead of waited for.
                    if policy.mode == DiversityMode::Require {
                        crate::runtime_evidence::Evidence::read(store, &worker, &requested)?
                            .require_independent()?;
                    }
                    project_guard.release()?;
                    let mut error = wait_for_choice(
                        coordinator,
                        store,
                        &project,
                        &current,
                        &policy,
                        &authors,
                        &request.actor,
                        &requested_id,
                        *kind,
                        vendor,
                    )?;
                    // An unknown vendor under Held also names its
                    // repair, in the launch road's own words: while the
                    // worker is unknown no reviewer helps, so only the
                    // worker is named then, else the requested reviewer.
                    if *kind == TellKind::Held {
                        let unknown = if policy.vendor(&worker).is_unknown() {
                            Some((&worker, true))
                        } else if policy.vendor(&requested).is_unknown() {
                            Some((&requested, false))
                        } else {
                            None
                        };
                        if let Some((row, author)) = unknown {
                            let model = policy.model(row).unwrap_or_else(|| "unset".into());
                            let runtime = string(&row.fields, "runtimePluginId").unwrap_or("unset");
                            let by_run = wefton_feature_ports::launch_judge::judged_by_run(
                                policy.judged(row),
                            );
                            let (en, zh) = wefton_feature_ports::launch_judge::advice(
                                &wefton_feature_ports::launch_judge::Unknown {
                                    author,
                                    agent: &row.id,
                                    runtime,
                                    model: &model,
                                    set_model: !(author && by_run),
                                },
                                Some(&current.id),
                                &project,
                            );
                            error.message = format!("{}; {en} / {zh}", error.message);
                        }
                    }
                    return Err(error);
                }
            };
            match reviewer(store, &project, &current, &seat) {
                Ok(record) => {
                    chosen = Some((record, waiting, decision.also_tell_seat));
                    break;
                }
                Err(error)
                    if matches!(
                        error.details.get("reason"),
                        Some(JsonValue::String(reason)) if reason == "reviewer_invalid"
                    ) =>
                {
                    continue;
                }
                Err(error) => return Err(error),
            }
        }
        let (candidate, waiting, seat_notice) = match chosen {
            Some(found) => found,
            None => match reviewer(store, &project, &current, &requested_id) {
                Ok(record) => (record, None, None),
                Err(error) => {
                    project_guard.release()?;
                    return Err(error);
                }
            },
        };
        if candidate.id != requested_id {
            let assigned = &candidate.id;
            let (why_en, why_zh) =
                substitution_why(coordinator, &project, &policy, &requested, &authors, &gone);
            notices.push(format!(
                "review.reviewer_substituted: requested {requested_id} replaced by {assigned} ({why_en}) / 已改派審查者：請求 {requested_id}，改派 {assigned}（{why_zh}）"
            ));
        }
        if let Some(said) = waiting {
            notices.push(said.clone());
            waiting_notice = Some(said);
        }
        additional_seat = seat_notice;
        candidate
    };
    if original.as_ref().is_some_and(|seat| seat.id != reviewer.id) {
        return Err(err_with_reason(
            ErrorCode::Conflict,
            "The original reviewer must review the correction / 修正事項必須由原審查者審查",
            "repair_correction_reviewer_required",
        ));
    }
    let evidence = crate::runtime_evidence::Evidence::read(store, &worker, &reviewer)?;
    if !scoped && !join && (needs_owner.is_some() || unknown_status) {
        let (reason, loop_status, message) = match &needs_owner {
            Some(state) if state.charged >= state.limit => {
                // A spent round budget: the same way on `task show` and
                // the owner notice name. The leader re-runs this very
                // assignment (or returns the task) to open one more round.
                let leader = coordinator
                    .agents
                    .current_leader(&project)
                    .ok()
                    .flatten()
                    .map(|id| format!("agent:{id}"))
                    .unwrap_or_else(|| "human:<name>".to_string());
                let step = crate::review::loop_sync::leader_round_step(
                    store,
                    &current.id,
                    &project,
                    &leader,
                    Some(&request.reviewer_agent_id),
                    state.charged,
                    state.limit,
                )?;
                (
                    "review_loop_needs_owner",
                    "needs_owner",
                    format!(
                        "review assignment refused: fix loop {} needs owner intervention (round {rework_round}, {charged}/{limit}) / 審查指派已拒絕：修復循環 {} 需要負責人介入（第 {rework_round} 輪，{charged}/{limit}）。{step}",
                        current.id,
                        current.id,
                        charged = state.charged,
                        limit = state.limit,
                    ),
                )
            }
            Some(state) => (
                "review_loop_needs_owner",
                "needs_owner",
                format!(
                    "review assignment refused: fix loop {} needs owner intervention (round {rework_round}, {charged}/{limit}); the owner must close the task: {owner_command} / 審查指派已拒絕：修復循環 {} 需要負責人介入（第 {rework_round} 輪，{charged}/{limit}）；負責人請關閉任務：{owner_command}",
                    current.id,
                    current.id,
                    charged = state.charged,
                    limit = state.limit,
                ),
            ),
            None => (
                "review_loop_status_unknown",
                "unknown",
                format!(
                    "review assignment refused: fix loop {} has a missing or unrecognized status (round {rework_round}); the owner must close the task: {owner_command} / 審查指派已拒絕：修復循環 {} 需要負責人介入，狀態缺失或無法辨識（第 {rework_round} 輪）；負責人請關閉任務：{owner_command}",
                    current.id, current.id,
                ),
            ),
        };
        project_guard.release()?;
        let state_key = refusal_state_key(&current.fields, loop_status, reason);
        if string(&current.fields, "reviewAssignRefusedState") == Some(state_key.as_str()) {
            return Err(err_with_reason(ErrorCode::Forbidden, &message, reason));
        }
        let audit = obligation(
            &request.actor,
            "review.assign_refused",
            &project,
            &current.id,
            &id("refuse")?,
            [
                ("round".into(), number(u64::from(rework_round))),
                ("requested".into(), text(&request.reviewer_agent_id)),
                ("loopStatus".into(), text(loop_status)),
                ("reason".into(), text(reason)),
            ]
            .into(),
        )?;
        let refused_at = task_timestamp(coordinator.clock.now())?;
        let mut refused = task(store, &project, &request.task_id)?;
        refused
            .fields
            .insert("updatedAt".into(), refused_at.clone());
        refused
            .fields
            .insert("reviewAssignRefusedAt".into(), refused_at);
        refused
            .fields
            .insert("reviewAssignRefusedState".into(), text(&state_key));
        store.commit_audited_at_head(&[replace(refused)], &[audit])?;
        return Err(err_with_reason(ErrorCode::Forbidden, &message, reason));
    }
    require_report(&current)?;
    if policy.mode == DiversityMode::Require {
        evidence.require_independent()?;
    }
    let substituted = reviewer.id != requested_id;
    if request.exact_reviewer && reviewer.id != request.reviewer_agent_id {
        return Err(err_with_reason(
            ErrorCode::InvalidInput,
            &format!(
                "review assignment would name {} instead of {}; nothing was sent / 審查指派會改成 {}，不是 {}；未送出任何訊息",
                reviewer.id, request.reviewer_agent_id, reviewer.id, request.reviewer_agent_id
            ),
            "review_reviewer_substituted",
        ));
    }
    let against = policy.closest_author(&authors, &reviewer).clone();
    let (independence, overridden) = policy.independence_with_override(
        &against,
        &reviewer,
        request.override_diversity,
        Some(RefusalContext {
            task_id: &request.task_id,
            project: &project,
        }),
    )?;
    if request.override_diversity && !overridden {
        notices.push("review.diversity_override_unused".into());
    }
    // Never a silent same-vendor review: the choice above already
    // waited or told when no seat could take it, so reaching here with
    // a non-cross reviewer is always announced below.
    // A same-vendor assignment without an override says why no other
    // vendor could serve: the answer, the record and the notice.
    let fallback = !sampled && independence != Independence::Cross && !overridden;
    let fallback_breakdown = fallback
        .then(|| vendor_fallback_breakdown(store, &project, &against, &policy, &reviewer))
        .transpose()?;
    if let Some(breakdown) = &fallback_breakdown {
        notices.push(format!("review.same_vendor_fallback: {breakdown}"));
    }
    let fresh_conversation =
        sampled || policy.fresh_conversation(&against, &reviewer, independence);
    let context = fresh_conversation.then_some("fresh");
    let warnings: Vec<_> = policy.warning(&worker, &reviewer).into_iter().collect();
    let same = string(&current.fields, "reviewerAgentId") == Some(reviewer.id.as_str())
        && string(&current.fields, "reviewFocus") == request.focus.as_deref()
        && string(&current.fields, "reviewAuditOf") == request.audit_of.as_deref()
        && string(&current.fields, "independence") == Some(independence.as_str())
        && string(&current.fields, "reviewContextPolicy") == context;
    let cwd = worker_worktree(&worker.fields).ok_or_else(|| {
        err_with_reason(
            ErrorCode::NotFound,
            &format!(
                "Assignee {} has no worktree for task {}; seat the worker with a worktree, then assign again: {assign} / 受派人 {} 在任務 {} 上沒有工作區；請安置工作者後重新指派：{assign}",
                worker.id,
                request.task_id,
                worker.id,
                request.task_id,
                assign = wefton_foundation::next_command::PrintedCommand::wefton(&[
                    "review",
                    "assign",
                ])
                .arg(&request.task_id)
                .flag("project", &project)
                .flag("actor", &request.actor)
                .flag("reviewer", &reviewer.id),
            ),
            "worktree_missing",
        )
    })?;
    let whose = super::super::seat_repo_for(coordinator, &project, cwd);
    let pinned = if sampled {
        string(&current.fields, "tip")
    } else {
        wefton_feature_ports::review_freshness::repair_tip(&current.fields)
    };
    let tip = match pinned {
        Some(tip) => tip.to_owned(),
        None => coordinator
            .copies
            ._git
            .as_deref()
            .unwrap_or(coordinator.git.as_ref())
            .head_commit(cwd, &whose)?,
    };
    let revision = unsigned(&current.fields, "reportRevision").unwrap_or(1);
    if (part.is_some()
        || unsigned(&current.fields, "reviewPartsRevision") == Some(revision)
        || scoped
        || join
        || current.fields.contains_key("resolutionBatch"))
        && (string(&current.fields, "tip").is_some_and(|p| p != tip)
            || (unsigned(&current.fields, "reviewPartsRevision") == Some(revision)
                && string(&current.fields, "reviewPartsOid").is_some_and(|p| p != tip)))
    {
        return Err(crate::review_assign::drift(revision));
    }
    if unsigned(&current.fields, "reviewPartsSuperseded") == Some(revision) {
        return Err(err_with_reason(
            ErrorCode::Conflict,
            "Review scope changed",
            "review_parts_superseded",
        ));
    }
    let prior_part = scope_part
        .as_ref()
        .and_then(|name| {
            current
                .fields
                .get(crate::review::parts::PARTS_FIELD)
                .and_then(fields)?
                .get(name)
        })
        .and_then(fields);
    let old_request = if scope_part.is_some() {
        prior_part
            .and_then(|entry| string(entry, "request"))
            .filter(|id| !id.is_empty())
            .or_else(|| {
                // A manual reservation stores the request on the task until it is finalized.
                prior_part.filter(|entry| string(entry, "state") == Some("reserved"))?;
                string(&current.fields, "reviewRequestMessageId")
            })
    } else {
        string(&current.fields, "reviewRequestMessageId")
    };
    // A replacement reservation still owns the previous part copy.
    // The task-level copy may be a different reviewer's active part.
    let previous_copy = if let Some(entry) = prior_part
        && (string(entry, "state") != Some("reserved") || entry.contains_key("copy"))
    {
        entry.get("copy")
    } else {
        current.fields.get("reviewCopy")
    };
    let bound = match (old_request, previous_copy) {
        (Some(id), Some(copy)) => crate::review_copy::binding::reviewed_oid_for_copy(
            store,
            &current,
            copy,
            &reviewer.id,
            revision,
            id,
        )?,
        _ => None,
    };
    let same = if part.is_some()
        && let Some(entry) = prior_part
        && string(entry, "state") != Some("reserved")
    {
        string(entry, "reviewer") == Some(&reviewer.id)
    } else {
        same
    };
    // A queued message and its copy can outlive the policy that made them.
    let data_dir = coordinator.state.filesystem().bound_data_root()?;
    let guard_engine = instruction_files::policy_for(&data_dir).map_err(super::start_failed)?;
    let fingerprint = guard_engine.policy_fingerprint();
    let current_policy = string(&current.fields, instruction_files::POLICY) == Some(fingerprint)
        && previous_copy.is_some_and(|value| {
            crate::review_copy::binding::matches_policy(store, &project, value, fingerprint)
        });
    let pending = if let Some(id) = old_request
        && same
        && rotation.is_none()
        && instruction_files::protected(&current)
        && bound.as_deref() == Some(tip.as_str())
        && generation::reusable(store, &current, revision, scope_part.as_deref(), id)?
    {
        Some(id)
    } else {
        None
    };
    let fallback_leader =
        (string(&sender.fields, "role") == Some("leader")).then(|| sender.id.clone());
    let tell_seat = |task: &StoredRecord| -> Result<(), WeftonError> {
        if let Some(vendor) = &additional_seat {
            let leader = coordinator.agents.current_leader(&project)?;
            if let Some(to) = leader.as_deref().or(fallback_leader.as_deref()) {
                tell_additional_seat(coordinator, store, task, ("system:wefton", to), vendor)?;
            }
        }
        Ok(())
    };
    // The extra seat is advice. A notice failure must not stop the request
    // or report failure after delivery. A queued retry uses the same key.
    let advise = |task: &StoredRecord, notices: &mut Vec<String>| {
        if tell_seat(task).is_err() {
            notices.push("The review is queued, but the additional reviewer seat notice could not be sent. / 審查已排入佇列，但未能送出增設審查席位的通知。".into());
        }
    };
    let queued = pending
        .map(|id| store.get("messages", id))
        .transpose()?
        .flatten()
        .is_some();
    let assignment_data = |id: &str| {
        [
            ("reviewerAgentId".into(), text(&reviewer.id)),
            ("independence".into(), text(independence.as_str())),
            ("contextPolicy".into(), nullable(context)),
            ("requestMessageId".into(), text(id)),
            ("reportRevision".into(), number(revision)),
            (
                "reviewer".into(),
                JsonValue::Object(
                    [
                        ("id".into(), text(&reviewer.id)),
                        (
                            "vendor".into(),
                            nullable(
                                policy
                                    .vendor(&reviewer)
                                    .label()
                                    .map(|label| label.into_string())
                                    .as_deref(),
                            ),
                        ),
                        (
                            "runtime".into(),
                            nullable(string(&reviewer.fields, "runtimePluginId")),
                        ),
                        (
                            "model".into(),
                            nullable(selection(&reviewer, "model").as_deref()),
                        ),
                    ]
                    .into(),
                ),
            ),
        ]
    };
    // A policy change can leave a valid queued copy whose reviewer now
    // needs an explicit override to record. Keep the request and the
    // reviewer's work, and commit the decision with its audit once.
    let grant_override = pending.filter(|_| {
        scope_part.is_none()
            && overridden
            && current.fields.get("reviewDiversityOverride") != Some(&JsonValue::Bool(true))
    });
    if let Some(id) = grant_override.filter(|_| current_policy) {
        let mut updated = current.clone();
        updated.fields.remove(SEAT_WAIT);
        updated
            .fields
            .insert("reviewDiversityOverride".into(), JsonValue::Bool(true));
        updated
            .fields
            .insert("reviewSameVendorFallback".into(), JsonValue::Bool(false));
        updated
            .fields
            .insert("updatedAt".into(), task_timestamp(coordinator.clock.now())?);
        let audit = obligation(
            &request.actor,
            "review.diversity_override",
            &project,
            &current.id,
            id,
            assignment_data(id).into(),
        )?;
        store.commit_audited_at_head(&[replace(updated)], &[audit])?;
    }
    if queued && current_policy {
        if grant_override.is_some() {
            current = task(store, &project, &request.task_id)?;
        }
        clear_reused_refusal(store, &mut current)?;
        wefton_feature_ports::review_freshness::reconcile(
            store,
            &mut current,
            &request.actor,
            Some(&tip),
        )?;
        evidence.stamp(&mut current.fields);
        project_guard.release()?;
        advise(&current, &mut notices);
        return Ok(AssignOutcome {
            task: assigned_view(&current, &data_dir)?,
            review_request: None,
            warnings,
            notices,
        });
    }
    let request_id = pending.map_or_else(|| id("msg"), |id| Ok(id.to_owned()))?;
    let mut copies = review_copies(
        coordinator.state.clone(),
        project.clone(),
        coordinator.clock.clone(),
    );
    copies._git = coordinator.copies._git.clone();
    #[cfg(windows)]
    {
        copies.candidate_opener = coordinator.copies.candidate_opener;
    }
    let updated_at = task_timestamp(coordinator.clock.now())?;
    if instruction_files::base_missing(&current, &worker) {
        return Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Conflict,
            message: "the task has no commit it started from (task_base_missing), so what to review is unknown; assign the task again / 任務沒有起點提交（task_base_missing），無法得知要審查什麼；請重新指派任務".into(),
            details: Default::default(),
        });
    }
    let mut instructions = instruction_files::prepare(
        coordinator,
        &project,
        &current,
        &worker,
        cwd,
        &tip,
        &guard_engine,
    )
    .map_err(super::start_failed)?;
    let (prepared, round) = finish_projection(
        &copies,
        coordinator.git.as_ref(),
        &current,
        &worker,
        &tip,
        &guard_engine,
        &mut instructions,
    )?;
    let (copy, created, replaced) = ensure_copy(
        coordinator,
        &copies,
        &current,
        &worker,
        &reviewer.id,
        &settings,
        CopySnapshot {
            tip: &tip,
            request_id: &request_id,
            prior_request: old_request.filter(|_| current_policy),
            prior_copy: previous_copy,
            instructions: &instructions,
        },
    )
    .map_err(super::start_failed)?;
    let mut updated = task(store, &project, &request.task_id)?;
    if pending.is_some() && !created {
        clear_reused_refusal(store, &mut updated)?;
    }
    evidence.stamp(&mut updated.fields);
    updated.fields.remove(SEAT_WAIT);

    let changed_files = prepared.changed_files.clone();
    if pending.is_none() || created {
        updated.fields.remove("reviewAssignRefusedState");
        updated.fields.remove("reviewAssignRefusedAt");
        instructions.update_task(&mut updated);
        prepared.update_task(&mut updated, &instructions.projection, &copy, fingerprint);
        updated.fields.extend([
            ("updatedAt".into(), updated_at.clone()),
            ("reviewAssignedAt".into(), updated_at),
            ("reviewerAgentId".into(), text(&reviewer.id)),
            ("reviewFocus".into(), nullable(request.focus.as_deref())),
            (
                "reviewDiversityOverride".into(),
                JsonValue::Bool(overridden),
            ),
            ("reviewSameVendorFallback".into(), JsonValue::Bool(fallback)),
            ("independence".into(), text(independence.as_str())),
            ("reviewContextPolicy".into(), nullable(context)),
            (
                "reviewAuditOf".into(),
                nullable(request.audit_of.as_deref()),
            ),
            ("reviewRequestMessageId".into(), text(&request_id)),
            ("reviewRequestSenderId".into(), text(&sender.id)),
            ("reviewCopy".into(), copy_value(&copy)),
            ("reviewCopyUnavailable".into(), JsonValue::Null),
        ]);
        generation::bind(
            &mut updated.fields,
            revision,
            scope_part.as_deref(),
            &mut rotation,
            &request_id,
        );
        let data = assignment_data(&request_id);
        let mut audits =
            wefton_feature_ports::review_freshness::observe(&mut updated, &request.actor, &tip)?;
        if pending.is_none() {
            audits.push(obligation(
                &request.actor,
                "review.assigned",
                &project,
                &current.id,
                &request_id,
                data.clone().into(),
            )?);
        }
        if created {
            audits.push(copy_obligation(&project, &current.id, &copy)?);
        }
        if (pending.is_none() && overridden) || grant_override.is_some() {
            audits.push(obligation(
                &request.actor,
                "review.diversity_override",
                &project,
                &current.id,
                &request_id,
                data.clone().into(),
            )?);
        }
        if pending.is_none() && substituted {
            audits.push(obligation(
                &request.actor,
                "review.reviewer_substituted",
                &project,
                &current.id,
                &request_id,
                [
                    ("requestedReviewerAgentId".into(), text(&requested_id)),
                    ("reviewerAgentId".into(), text(&reviewer.id)),
                    ("requestMessageId".into(), text(&request_id)),
                ]
                .into(),
            )?);
        }
        if pending.is_none()
            && fallback
            && let Some(breakdown) = &fallback_breakdown
        {
            audits.push(obligation(
                &request.actor,
                "review.same_vendor_fallback",
                &project,
                &current.id,
                &request_id,
                [
                    ("reviewerAgentId".into(), text(&reviewer.id)),
                    ("independence".into(), text(independence.as_str())),
                    ("reason".into(), text(breakdown)),
                    ("requestMessageId".into(), text(&request_id)),
                ]
                .into(),
            )?);
        }
        if pending.is_none()
            && let Some(requested_agent) = &takeover_requested
        {
            audits.push(obligation(
                &request.actor,
                "review.takeover_routed",
                &project,
                &current.id,
                &request_id,
                [
                    ("round".into(), number(u64::from(rework_round))),
                    ("requested".into(), text(requested_agent)),
                    ("assigned".into(), text(&reviewer.id)),
                ]
                .into(),
            )?);
        }
        if pending.is_none()
            && let Some(warning) = warnings.first()
        {
            let mut data: Fields = data.into();
            data.insert("warning".into(), text(warning_name(warning)));
            audits.push(obligation(
                &request.actor,
                "review.effort_warning",
                &project,
                &current.id,
                &request_id,
                data,
            )?);
        }
        if part.is_some() || unsigned(&current.fields, "reviewPartsRevision") == Some(revision) {
            updated.fields.insert("reviewPartsOid".into(), text(&tip));
        }
        if let Some(part) = part {
            crate::review::parts::insert_part_scoped(
                &mut updated.fields,
                revision,
                part.part,
                part.area,
                &reviewer.id,
                &request_id,
                Some(&copy_value(&copy)),
                part.files,
                part.lines,
            )?;
        }
        if let Some(name) = &scope_part
            && let Some(JsonValue::Object(parts)) = updated.fields.get_mut("reviewParts")
            && let Some(JsonValue::Object(entry)) = parts.get_mut(name)
        {
            let run = crate::review::parts::part_run_row_id(&current.id, name, revision);
            if part.is_some()
                && crate::review::parts::has_verdict(&current.fields, name)
                && old_request != Some(request_id.as_str())
            {
                return Err(err_with_reason(
                    ErrorCode::Conflict,
                    "Part already settled",
                    "review_parts_conflict",
                ));
            }
            if rotation.is_some()
                || prior_part
                    .is_some_and(|prior| prior.get("replacement") == Some(&JsonValue::Bool(true)))
                || (part.is_some() && old_request.is_some_and(|id| id != request_id))
                || (part.is_none() && string(entry, "state") != Some("reserved"))
            {
                if string(entry, "request") != Some(&request_id)
                    && matches!(current.fields.get("reviewPartVerdicts"),Some(JsonValue::Object(v)) if v.contains_key(name))
                {
                    return Err(err_with_reason(
                        ErrorCode::Conflict,
                        "Part already settled",
                        "review_parts_conflict",
                    ));
                }
                entry.insert("reviewer".into(), text(&reviewer.id));
                entry.insert("request".into(), text(&request_id));
                entry.insert("copy".into(), copy_value(&copy));
                entry.insert("copyDir".into(), text(&copy.dir.to_string_lossy()));
                entry.insert("replacement".into(), JsonValue::Bool(true));
                entry.insert("runId".into(), text(&format!("{run}-{request_id}")));
            } else if part.is_some() {
                entry.insert("runId".into(), text(&run));
            }
        }
        commit_copy(store, &copies, &copy, created, updated, &audits, rotation)?;
        if let Some(old) = replaced.as_ref().filter(|old| old.dir != copy.dir) {
            // The assignment is committed; a copy that cannot be removed now
            // is left to the stale-copy sweep.
            let _ = remove_review_copy(&copies, old, CopyRemovalReason::Reassigned);
        }
        updated = task(store, &project, &current.id)?;
    } else {
        wefton_feature_ports::review_freshness::reconcile(
            store,
            &mut updated,
            &request.actor,
            Some(&tip),
        )?;
        if part.is_some() {
            // The part already owns this copy and request. Render its retry
            // from that binding without writing another assignment audit.
            instructions.update_task(&mut updated);
            prepared.update_task(&mut updated, &instructions.projection, &copy, fingerprint);
            updated.fields.extend([
                ("reviewerAgentId".into(), text(&reviewer.id)),
                ("reviewRequestMessageId".into(), text(&request_id)),
                ("reviewRequestSenderId".into(), text(&sender.id)),
                ("reviewFocus".into(), nullable(request.focus.as_deref())),
                ("reviewCopy".into(), copy_value(&copy)),
            ]);
        }
    }
    project_guard.release()?;
    if queued {
        advise(&current, &mut notices);
        // A changed list replaces the projection, never the queued turn.
        return Ok(AssignOutcome {
            task: assigned_view(&updated, &data_dir)?,
            review_request: None,
            warnings,
            notices,
        });
    }
    let mut assigner = sender;
    if let Some(original) = string(&updated.fields, "reviewRequestSenderId") {
        assigner.id = original.into();
    }
    let artifact = JsonValue::Object(
        [
            ("id".into(), text(&request_id)),
            ("copyDir".into(), text(&copy.dir.to_string_lossy())),
            ("reportRevision".into(), number(copy.report_revision)),
            (
                "reportedArtifacts".into(),
                updated
                    .fields
                    .get("reportedArtifacts")
                    .cloned()
                    .unwrap_or(JsonValue::Null),
            ),
        ]
        .into(),
    );
    let reporter = string(&updated.fields, "reportedBy")
        .and_then(|id| authors.iter().find(|author| author.id == id))
        .unwrap_or(&worker);
    let author_alias = crate::review::run_ledger::seal_attribution(
        store,
        &current.id,
        &request_id,
        &reporter.id,
        &reviewer.id,
        coordinator.clock.now(),
    )?;
    let mut envelope = review_request_args(&ReviewRequestArgsInput {
        project_id: project.clone(),
        task: wire(&updated),
        assigner: wire(&assigner),
        reviewer: wire(&reviewer),
        assignee: Some(wire(policy.judged(reporter))),
        author_alias: Some(author_alias.clone()),
        reviewer_mounts: Vec::new(),
        key: format!("review-request:{request_id}"),
        changed_files,
        artifact: Some(artifact),
    });
    if updated.fields.get("answerNoChange") == Some(&JsonValue::Bool(true))
        && let Some(JsonValue::String(message)) = envelope.body.get_mut("text")
    {
        let question = string(&updated.fields, "description").unwrap_or("(no description)");
        let answer_path = updated
            .fields
            .get("reportedArtifacts")
            .and_then(|v| match v {
                JsonValue::Array(items) => items.iter().find_map(|item| match item {
                    JsonValue::Object(map) => match map.get("path") {
                        Some(JsonValue::String(p)) => Some(p.as_str()),
                        _ => None,
                    },
                    _ => None,
                }),
                _ => None,
            })
            .unwrap_or("(no saved report path)");
        let summary = string(&updated.fields, "summary").unwrap_or("");
        let bounded: String = summary.chars().take(4096).collect();
        message.push_str(&format!(
            "\nAnswer-only delivery (no code change, no commit diff to review).\nQuestion: {question}\nReport file: {answer_path}\nAnswer:\n{bounded}"
        ));
    }
    if scoped {
        let data = current.fields.get("restackScope").expect("validated scope");
        let scope = wefton_contracts::restack_scope::RestackScope::from_json(data)
            .expect("validated scope");
        if let Some(JsonValue::String(message)) = envelope.body.get_mut("text") {
            message.push_str(&format!("\nReview the restack from {}..{} to {}..{}. Changed patches {:?}. Dropped patches {:?}. Scope digest {}.",scope.old_base,scope.old_tip,scope.new_base,scope.new_tip,scope.changed_patches,scope.dropped_patches,scope.scope_digest));
        }
        envelope.body.insert("restackScope".into(), data.clone());
    }
    // The brief-scope line travels with the review request, so the reviewer
    // judges every file outside the brief. Stored at report time; older
    // reports without it send no line.
    if let Some(JsonValue::Object(scope)) = updated.fields.get("briefScope")
        && let Some(JsonValue::String(note)) = scope.get("reviewNote")
        && !note.is_empty()
        && let Some(JsonValue::String(message)) = envelope.body.get_mut("text")
    {
        message.push('\n');
        message.push_str(note);
    }
    // The leader's added words ride with the task's text, so the
    // reviewer judges whether the work answers them. Read at review
    // time from the task's stamped words; nothing is added when there
    // are none, so every other request is byte for byte what it was.
    // A word names who spoke to whom, and the worker it was said to is
    // the author under review: blind the words like the report, so the
    // reviewer reads the sealed alias, never the author's id, name,
    // worktree or branch.
    if let Some(words) =
        wefton_messages::task_message::words_for_review(store, &project, &request.task_id)?
        && let Some(JsonValue::String(message)) = envelope.body.get_mut("text")
    {
        let blinded = wefton_review_rules::review_directives::blind_author_text(
            &words,
            &JsonValue::Object(reporter.fields.clone()),
            &reporter.id,
            &author_alias,
        );
        message.push('\n');
        message.push_str(&blinded);
    }
    if let Some(name) = scope_part.clone()
        && let Some(JsonValue::Object(parts)) = updated.fields.get("reviewParts")
        && let Some(JsonValue::Object(entry)) = parts.get(&name)
    {
        envelope.body.insert("reviewPart".into(), text(&name));
        envelope.body.insert("reviewOid".into(), text(&tip));
        for (key, label) in [
            ("area", "reviewArea"),
            ("overall", "reviewOverall"),
            ("files", "reviewFiles"),
            ("runId", "reviewRunId"),
        ] {
            if let Some(v) = entry.get(key) {
                envelope.body.insert(label.into(), v.clone());
            }
        }
    }
    for (key, file, present) in [
        (
            "roundDiffFile",
            crate::review_copy::instructions::ROUND_DIFF_FILE,
            instructions.projection.round_diff.is_some(),
        ),
        (
            "priorVerdictsFile",
            crate::review_copy::instructions::PRIOR_VERDICTS_FILE,
            instructions.projection.prior_verdicts.is_some(),
        ),
        (
            "changedFilesFile",
            crate::review_copy::instructions::CHANGED_FILES_FILE,
            instructions.projection.changed_files.is_some(),
        ),
    ] {
        if present {
            let path = crate::review_copy::instructions::scratch_packet_path(&copy.tmp_dir, file);
            envelope.body.insert(key.into(), text(&path));
        }
    }
    if let Some(round) = round {
        let lines = round.text(
            string(&envelope.body, "roundDiffFile"),
            string(&envelope.body, "priorVerdictsFile"),
        );
        if let Some(JsonValue::String(message)) = envelope.body.get_mut("text") {
            message.push_str(&lines);
        }
        envelope.body.insert("converge".into(), round.body);
    }
    instructions.update_packet(&mut envelope, &copy.tmp_dir, &copy.left_out);
    // The reviewer hears the same sentence the record and the leader
    // carry, one per file the list kept back.
    if let Some(JsonValue::String(message)) = envelope.body.get_mut("text") {
        if let Some(line) = updated
            .fields
            .get(wefton_contracts::review_wait::OMITTED_FILES_FIELD)
            .and_then(wefton_contracts::review_wait::HiddenFact::from_json)
            .map(|fact| wefton_contracts::review_wait::hidden_notice_for_reviewer(&fact))
        {
            message.push('\n');
            message.push_str(&line);
        }
        for sentence in wefton_contracts::review_wait::unreviewed_sentences(&updated.fields) {
            message.push('\n');
            message.push_str(&sentence);
        }
    }
    let repo = coordinator
        .state
        .store()
        .get("projects", &project)?
        .and_then(|row| string(&row.fields, "repo").map(std::path::PathBuf::from));
    let strangers = (|| {
        let worktree = worker_worktree(&worker.fields)?;
        let data = coordinator.state.filesystem().bound_data_root().ok()?;
        let scoped = crate::review_repo::ScopedReviewRepo::create_with_git(
            coordinator.git.as_ref(),
            coordinator.state.filesystem(),
            &data,
            worktree,
        )
        .ok()?;
        super::super::changed_files::other_authors(
            coordinator.git.as_ref(),
            &coordinator.host_env,
            repo.as_deref(),
            scoped.repo(),
            &worker,
            &updated,
            &whose,
        )
    })();
    if let Some(said) = &strangers {
        if let Some(JsonValue::String(message)) = envelope.body.get_mut("text") {
            message.push('\n');
            message.push_str(said);
        }
        notices.push(said.clone());
    }
    envelope.message_id = Some(request_id.clone());
    envelope.response_required = Some(true);
    if fresh_conversation {
        envelope.context_policy = Some(wefton_contracts::proto_vocab::ContextPolicy::Fresh);
    }
    #[cfg(feature = "test-runtime")]
    if part.is_some() && coordinator.auto_part_fault.as_deref() == Some("before_send") {
        return Err(err_with_reason(
            ErrorCode::IoError,
            "injected auto review dispatch failure",
            "test_auto_review_fault",
        ));
    }
    let message = outbox::deliver(
        coordinator,
        store,
        &project,
        &current.id,
        revision,
        &reviewer.id,
        &request_id,
        &request.actor,
        &tip,
        scope_part.as_deref(),
        &envelope,
    )?;
    advise(&current, &mut notices);
    // The leader hears of a wait once. The assignment stands whether
    // or not the notice could be sent.
    if !sampled && (waiting_notice.is_some() || strangers.is_some()) {
        let leader = coordinator.agents.current_leader(&project)?;
        let to = leader.as_deref().unwrap_or(&assigner.id);
        let from = if worker.id == to {
            &reviewer.id
        } else {
            &worker.id
        };
        if let Some(said) = &waiting_notice {
            let vendor = policy
                .vendor(&reviewer)
                .label()
                .map(|label| label.into_string())
                .unwrap_or_default();
            let _ = tell_once(
                coordinator,
                store,
                &current,
                (from, to),
                tell_key(&current.id, revision, TellKind::Waiting, &vendor),
                // The automatic review has its own notice of the same wait.
                Some(format!("auto-review:{}:{revision}:waiting", current.id)),
                said,
            );
        }
        if let Some(said) = &strangers {
            let _ = tell_once(
                coordinator,
                store,
                &current,
                (from, to),
                format!("review-authors:{}:{revision}", current.id),
                None,
                said,
            );
        }
    }
    Ok(AssignOutcome {
        task: assigned_view(&updated, &data_dir)?,
        review_request: Some(ReviewRequestSent {
            to: reviewer.id.clone(),
            name: string(&reviewer.fields, "name")
                .unwrap_or(&reviewer.id)
                .into(),
            message_id: message.message_id,
        }),
        warnings,
        notices,
    })
}

/// A turn and its assignment use identical names, merge scope and round data.
pub(crate) fn finish_projection(
    copies: &crate::review_copy::ReviewCopies,
    runner: &dyn wefton_execution_ports::process::GitRunPort,
    current: &StoredRecord,
    worker: &StoredRecord,
    tip: &str,
    guard_engine: &wefton_code_index::exclusions::ExclusionEngine,
    instructions: &mut instruction_files::AssignmentInstructions,
) -> Result<
    (
        super::super::changed_files::PreparedChanges,
        Option<super::super::converge::RoundRequest>,
    ),
    WeftonError,
> {
    let project = &copies._project_id;
    let store = copies._state.project_store(project)?;
    let cwd =
        worker_worktree(&worker.fields).ok_or_else(crate::review_copy::instructions::refused)?;
    let whose = copies.seat_repo(cwd);
    let scoped = super::super::scoped_restack_verdict(&current.fields);
    let join = super::super::join_scoped(&current.fields);
    let fs = copies._state.filesystem();
    let trust = fs.bound_data_root().ok().and_then(|data| {
        crate::review_repo::ScopedReviewRepo::create_with_git(runner, fs, &data, cwd).ok()
    });
    let prejudged = instructions
        .projection
        .diff
        .as_ref()
        .map(|_| instructions.projection.unreviewed.clone());
    let prepared = super::super::changed_files::prepare_for_assignment(
        runner,
        trust.as_ref().map(|trust| trust.repo()),
        worker,
        current,
        &whose,
        fs.bound_data_root().ok().as_deref(),
        Some(guard_engine),
        prejudged,
    );
    instructions.projection.changed_files = prepared.changed_files_text.clone();
    let round = if !scoped && !join {
        let policy = copies
            ._state
            .store()
            .get("projects", project)?
            .and_then(|row| row.fields.get("policy").cloned())
            .unwrap_or(JsonValue::Null);
        // Assignment and launch must both see first-round instructions.
        let empty = Fields::new();
        let history = super::super::converge::earlier(
            |id| store.get(crate::review::ledger::REVIEW_RECORDS_COLLECTION, id),
            if current.fields.contains_key("second_look_of") {
                &empty
            } else {
                &current.fields
            },
        )
        .map_err(super::start_failed)?;
        let prior_tip = history.prior_tip().map(str::to_owned);
        let mut round = instruction_files::copy_git(
            copies,
            copies._git.as_deref().unwrap_or(runner),
            current,
            cwd,
            prior_tip.as_deref(),
            |git| {
                super::super::converge::request_part(
                    history,
                    git,
                    &policy,
                    &current.fields,
                    instructions.base.as_deref(),
                    tip,
                    Some((guard_engine, cwd)),
                )
            },
        )
        .map_err(super::start_failed)?;
        instructions.projection.round_diff = round.diff.take();
        instructions.projection.prior_verdicts = round.verdicts.take();
        Some(round)
    } else {
        None
    };
    Ok((prepared, round))
}

fn assigned_view(row: &StoredRecord, data: &Path) -> Result<JsonValue, WeftonError> {
    instruction_files::require_policy(data, string(&row.fields, instruction_files::POLICY))?;
    let mut view = wire(row);
    if let (JsonValue::Object(fields), Some(diff)) = (&mut view, row.fields.get("diffText")) {
        fields.insert("diffText".into(), diff.clone());
    }
    Ok(view)
}
