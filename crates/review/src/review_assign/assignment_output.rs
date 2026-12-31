use super::*;
pub(crate) fn cross_vendor(
    coordinator: &ReviewCoordinator,
    task_id: &str,
    reviewer_id: &str,
) -> Result<bool, WeftonError> {
    let (project, task) = scope(coordinator, task_id)?;
    let store = coordinator.state.project_store(&project)?;
    // Only skip a known conflict of interest. Invalid history must still
    // reach reviewer() and fail the search.
    if crate::review_assign::eligibility::history(&task, reviewer_id) == Some(false) {
        return Ok(false);
    }
    let candidate = reviewer(store, &project, &task, reviewer_id)?;
    let author = worker(store, &project, &task)?;
    let policy = PolicyReview::new(
        coordinator.models.as_ref(),
        &policy(coordinator.state.as_ref(), &project)?,
    )?
    .with_work(store, &author, &task.id)?;
    // Another vendor than every author's, on a runtime that can start now.
    let authors = authors(store, &author, &task)?;
    Ok(
        policy.cross_of_all(&authors, &candidate)
            && !held_seats(coordinator, &project)?(&candidate),
    )
}

pub(crate) fn can_take_review_part(
    coordinator: &ReviewCoordinator,
    task_id: &str,
    reviewer_id: &str,
) -> Result<bool, WeftonError> {
    if !cross_vendor(coordinator, task_id, reviewer_id)? {
        return Ok(false);
    }
    let (project, _) = scope(coordinator, task_id)?;
    let store = coordinator.state.project_store(&project)?;
    use wefton_state_ports::store::Bounded;
    // A seat owes its open review or its routed turn even if the agent
    // record still says IDLE. Read the request, without guessing at process liveness.
    let outstanding = store.list_bounded(
        "messages",
        &|message| {
            string(&message.fields, "to") == Some(reviewer_id)
                && match string(&message.fields, "delivery_state") {
                    Some("ROUTED" | "INJECTED") => true,
                    Some("QUEUED") => {
                        message
                            .fields
                            .get("body")
                            .and_then(fields)
                            .is_some_and(|body| {
                                matches!(
                                    string(body, "kind"),
                                    Some("review_request" | "verdict_correction")
                                )
                            })
                    }
                    _ => false,
                }
        },
        1,
        50_000,
    )?;
    Ok(matches!(outstanding, Bounded::Complete(rows) if rows.is_empty()))
}

pub(crate) fn check_diversity(
    coordinator: &ReviewCoordinator,
    task_id: &str,
    reviewer_id: &str,
    override_diversity: bool,
    actor: &str,
) -> Result<(), WeftonError> {
    // The scope fixes the project first: without it the caller is judged
    // bare, so a missing or foreign task answers the same refusal.
    let (project, task) = scope(coordinator, task_id).map_err(|error| {
        if !override_diversity || crate::review_assign::lifecycle::is_person(actor) {
            error
        } else {
            crate::review_assign::lifecycle::override_refused()
        }
    })?;
    if override_diversity {
        crate::review_assign::lifecycle::require_override_authority(coordinator, &project, actor)?;
    }
    let store = coordinator.state.project_store(&project)?;
    let reviewer = reviewer(store, &project, &task, reviewer_id)?;
    let author = worker(store, &project, &task)?;
    let policy = PolicyReview::new(
        coordinator.models.as_ref(),
        &policy(coordinator.state.as_ref(), &project)?,
    )?
    .with_work(store, &author, &task.id)?;
    let authors = authors(store, &author, &task)?;
    policy
        .independence_with_override(
            policy.closest_author(&authors, &reviewer),
            &reviewer,
            override_diversity,
            Some(RefusalContext {
                task_id,
                project: &project,
            }),
        )
        .map(|_| ())
}

pub(crate) fn effort_warnings(
    coordinator: &ReviewCoordinator,
    task_id: &str,
    reviewer_id: &str,
    _actor: &str,
) -> Result<Vec<EffortWarning>, WeftonError> {
    let (project, task) = scope(coordinator, task_id)?;
    let store = coordinator.state.project_store(&project)?;
    let reviewer = reviewer(store, &project, &task, reviewer_id)?;
    let author = worker(store, &project, &task)?;
    let policy = PolicyReview::new(
        coordinator.models.as_ref(),
        &policy(coordinator.state.as_ref(), &project)?,
    )?
    .with_work(store, &author, &task.id)?;
    Ok(policy.warning(&author, &reviewer).into_iter().collect())
}

fn output(
    value: JsonValue,
    request: Option<ReviewRequestSent>,
    warnings: Vec<EffortWarning>,
    notices: Vec<String>,
) -> JsonValue {
    let JsonValue::Object(mut task) = value else {
        return value;
    };
    task.insert(
        "warnings".into(),
        JsonValue::Array(
            warnings
                .iter()
                .map(|warning| text(warning_name(warning)))
                .chain(notices.into_iter().map(JsonValue::String))
                .collect(),
        ),
    );
    if let Some(request) = request {
        task.insert(
            "review_request".into(),
            JsonValue::Object(
                [
                    ("to".into(), text(&request.to)),
                    ("name".into(), text(&request.name)),
                    ("message_id".into(), text(&request.message_id)),
                ]
                .into(),
            ),
        );
    }
    JsonValue::Object(task)
}

pub(crate) fn assignment_output(outcome: AssignOutcome) -> JsonValue {
    output(
        outcome.task,
        outcome.review_request,
        outcome.warnings,
        outcome.notices,
    )
}

pub(crate) fn record_output(outcome: crate::review_record::RecordOutcome) -> JsonValue {
    let mut value = output(outcome.task, None, outcome.warnings, Vec::new());
    if let (JsonValue::Object(fields), Some((review, event))) = (&mut value, outcome.recorded) {
        fields.insert("recorded_review".into(), review);
        fields.insert("review_event".into(), event);
    }
    value
}
