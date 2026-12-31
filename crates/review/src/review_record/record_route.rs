use super::*;
pub(super) fn resume_fail(
    recorder: &ReviewRecorder,
    task: &StoredRecord,
    record: &StoredReview,
    max: u32,
) -> Res<()> {
    let pending = record.verdict == Verdict::Fail
        && str_of(&task.fields, "state") == "REPORTED"
        && !matches!(
            task.fields.get("reworkLimitReached"),
            Some(JsonValue::Bool(true))
        );
    if !pending {
        return Ok(());
    }
    let project_id = str_of(&task.fields, "projectId");
    match route_locked(recorder, &project_id, &task.id, record, max) {
        Err(error) if error.code != ErrorCode::LimitExceeded => Err(error),
        _ => Ok(()),
    }
}

pub(in crate::review_record) fn route(
    recorder: &ReviewRecorder,
    task_id: &str,
    review: &StoredReview,
    max: u32,
) -> Res<()> {
    let task = load_task(recorder, task_id)?;
    let project_id = str_of(&task.fields, "projectId");
    let _lock = project_lock(recorder, &project_id)?;
    route_locked(recorder, &project_id, task_id, review, max)
}

fn display_name(recorder: &ReviewRecorder, agent_id: &str) -> String {
    recorder
        ._agents
        .get_agent(agent_id)
        .ok()
        .as_ref()
        .and_then(as_object)
        .map(|map| str_of(map, "name"))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| agent_id.to_string())
}

pub(super) fn route_locked(
    recorder: &ReviewRecorder,
    project_id: &str,
    task_id: &str,
    review: &StoredReview,
    max: u32,
) -> Res<()> {
    let store = recorder._state.store();
    let task = load_task(recorder, task_id)?;
    if str_of(&task.fields, "state") != "REPORTED" {
        return Err(refuse(
            ErrorCode::InvalidTransition,
            "a FAIL routes only a REPORTED task",
            "task_not_reported",
        ));
    }
    let at = now(recorder)?;
    let stamp = iso_time(at).ok_or_else(|| {
        refuse(
            ErrorCode::InvalidInput,
            "clock time is out of range",
            "clock_out_of_range",
        )
    })?;
    let findings_full = review.summary.clone().unwrap_or_default();
    let findings = findings_full.clone();
    // One way to count the rounds: the round now being decided, from the
    // stored task and loop, like settle.
    let round = crate::review::rework_round::ReworkRound::for_fail(
        store,
        task_id,
        crate::review::rework_round::Failure::Review {
            review_id: &review.id,
        },
        max,
    )?;
    let next = round.global();
    let limited = round.is_limited();
    let assignee = str_of(&task.fields, "assignee");
    let reviewer_name = display_name(recorder, &review.reviewer_agent_id);
    let leader = recorder._agents.current_leader(project_id).ok().flatten();
    let sender = leader
        .clone()
        .or_else(|| Some(str_of(&task.fields, "creator")).filter(|value| !value.is_empty()))
        .unwrap_or_else(|| review.reviewer_agent_id.clone());
    let reviewer_object = JsonValue::Object(BTreeMap::from([
        ("agentId".to_string(), text(&review.reviewer_agent_id)),
        ("name".to_string(), text(&reviewer_name)),
    ]));

    if limited {
        let worker = recorder
            ._agents
            .get_agent(&assignee)
            .unwrap_or_else(|_| JsonValue::Object(BTreeMap::new()));
        let notice = crate::review::fix_loop::rework_limit_notice(
            &record_json(&task),
            &worker,
            max,
            &findings,
        );
        // The spent budget names the way on, the same step `task show`
        // and the assign refusal name.
        let step_leader = recorder
            ._agents
            .current_leader(project_id)
            .ok()
            .flatten()
            .map(|id| format!("agent:{id}"))
            .unwrap_or_else(|| "human:<name>".to_string());
        let step = crate::review::loop_sync::limit_notice_step(
            store,
            task_id,
            project_id,
            &step_leader,
            Some(review.reviewer_agent_id.as_str()),
            max,
        )?;
        let mut body = BTreeMap::from([
            (
                "text".to_string(),
                text(&format!("{}\n{step}", notice.text)),
            ),
            ("kind".to_string(), text("rework_limit")),
            ("taskId".to_string(), text(task_id)),
            ("hops".to_string(), unsigned(0)),
        ]);
        if let Some(name) = &notice.assignee_name {
            body.insert("assigneeName".to_string(), text(name));
        }
        if let Some(description) = &notice.description {
            body.insert("description".to_string(), text(description));
        }
        let key = round.route_limit_key(task_id);
        queue_message(
            store,
            Queued {
                project_id,
                from: &review.reviewer_agent_id,
                to: &sender,
                kind: "BLOCKER",
                body,
                key: &key,
                task_id,
                now: at,
            },
        )?;
        store.update(TASKS, task_id, Some(task.version), &mut |current| {
            current
                .fields
                .insert("reworkLimitReached".to_string(), JsonValue::Bool(true));
            current
                .fields
                .insert("lastReworkFindings".to_string(), text(&findings));
            current
                .fields
                .insert("lastReworkReviewer".to_string(), reviewer_object.clone());
            current.fields.insert("updatedAt".to_string(), text(&stamp));
            Ok(Some(current.clone()))
        })?;
        return Err(refuse(
            ErrorCode::LimitExceeded,
            &notice.text,
            "review_rework_limit",
        ));
    }

    // Shown and stored per body: the number in this cycle, never the global
    // next to the per-cycle limit. The task still climbs globally below.
    // A replay reproduces the decided text, never a leader note of later.
    let rework = crate::review::fix_loop::rework_request(
        task_id,
        round.cycle(),
        max,
        &reviewer_name,
        &findings_full,
        None,
    );
    let mut rework_text = rework.text.clone();
    crate::review_record::lifecycle::append_limits(&mut rework_text, &task);
    let body = BTreeMap::from([
        ("text".to_string(), text(&rework_text)),
        ("kind".to_string(), text("task_rework")),
        ("taskId".to_string(), text(task_id)),
        ("round".to_string(), unsigned(u64::from(rework.round))),
        (
            "maxRounds".to_string(),
            unsigned(u64::from(rework.max_rounds)),
        ),
        ("reviewer".to_string(), text(&rework.reviewer)),
        ("reviewType".to_string(), text("internal")),
        ("findings".to_string(), text(&rework.findings)),
        ("hops".to_string(), unsigned(u64::from(rework.hops))),
    ]);
    let key = round.request_key(task_id);
    queue_message(
        store,
        Queued {
            project_id,
            from: &sender,
            to: &assignee,
            kind: "QUESTION",
            body,
            key: &key,
            task_id,
            now: at,
        },
    )?;
    store.update(TASKS, task_id, Some(task.version), &mut |current| {
        wefton_contracts::review_wait::end_review_wait(&mut current.fields);
        current
            .fields
            .insert("state".to_string(), text("IN_PROGRESS"));
        current
            .fields
            .insert("reworkRound".to_string(), unsigned(u64::from(next)));
        current
            .fields
            .insert("reworkLimitReached".to_string(), JsonValue::Bool(false));
        current
            .fields
            .insert("lastReworkFindings".to_string(), text(&findings));
        current
            .fields
            .insert("lastReworkReviewer".to_string(), reviewer_object.clone());
        current.fields.insert("updatedAt".to_string(), text(&stamp));
        Ok(Some(current.clone()))
    })?;
    Ok(())
}
