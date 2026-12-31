use super::*;
use std::collections::BTreeMap;
use wefton_contracts::review_wait::{
    DISPATCH_WAIT, DISPATCH_WAIT_NOTICE, SEAT_WAIT, dispatch_wait,
};
use wefton_feature_ports::compose::ServiceHandles;
use wefton_foundation::core_error::JsonNumber;
use wefton_state_ports::store::{StatePorts, StorePort, StoredRecord};

type Fields = BTreeMap<String, JsonValue>;

const PLAN_REVIEW: &str = "dispatchPlanReview";

pub(super) struct Assignment<'a> {
    pub project: &'a str,
    pub plan: &'a str,
    pub task: &'a str,
    pub actor: &'a str,
    pub reviewer: &'a str,
    pub override_diversity: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct ReviewRun {
    pub task_id: String,
    pub reviewer_agent_id: String,
    pub request_message_id: String,
    pub run_id: String,
}

impl ReviewRun {
    pub fn record(&self, store: &dyn StorePort, plan: &str) -> Result<(), WeftonError> {
        let binding = JsonValue::Object(BTreeMap::from([
            ("plan".into(), JsonValue::String(plan.into())),
            (
                "reviewer".into(),
                JsonValue::String(self.reviewer_agent_id.clone()),
            ),
            (
                "request".into(),
                JsonValue::String(self.request_message_id.clone()),
            ),
            ("run".into(), JsonValue::String(self.run_id.clone())),
        ]));
        if store
            .get("tasks", &self.task_id)?
            .is_some_and(|row| row.fields.get(PLAN_REVIEW) == Some(&binding))
        {
            return Ok(());
        }
        store.update("tasks", &self.task_id, None, &mut |row| {
            row.fields.insert(PLAN_REVIEW.into(), binding.clone());
            Ok(None)
        })?;
        Ok(())
    }
}

impl PersistedPlan {
    pub(super) fn set_review_run(&mut self, run: ReviewRun) {
        self.review_runs
            .retain(|prior| prior.task_id != run.task_id);
        self.review_runs.push(run);
        self.review_runs.sort_by(|a, b| a.task_id.cmp(&b.task_id));
    }
}

fn field<'a>(row: &'a Fields, key: &str) -> Option<&'a str> {
    match row.get(key) {
        Some(JsonValue::String(text)) if !text.is_empty() => Some(text),
        _ => None,
    }
}

fn assigned_request(row: &Fields) -> Option<(&str, &str)> {
    Some((
        field(row, "reviewerAgentId")?,
        field(row, "reviewRequestMessageId")?,
    ))
}

fn revision(row: &Fields) -> Option<u64> {
    match row.get("reportRevision") {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Some(*n),
        Some(JsonValue::Number(JsonNumber::Signed(n))) => u64::try_from(*n).ok(),
        _ => None,
    }
}

pub(super) struct TaskReview {
    pub state: String,
    fields: Fields,
}

pub(super) fn task_review(
    set: &wefton_cli::compose::ServiceSet,
    project: &str,
    id: &str,
) -> Result<TaskReview, WeftonError> {
    let store = inputs_of(set)?.0.state.project_store(project)?;
    let task = store.get("tasks", id)?.ok_or_else(|| {
        failure(
            ErrorCode::IntegrityFailure,
            &format!("dispatch task {id} was not found in project {project} / 在專案 {project} 找不到派工任務 {id}"),
            "dispatch_task_not_found",
        )
    })?;
    Ok(TaskReview::from(task))
}

impl From<StoredRecord> for TaskReview {
    fn from(task: StoredRecord) -> Self {
        Self {
            state: field(&task.fields, "state").unwrap_or_default().into(),
            fields: task.fields,
        }
    }
}

impl TaskReview {
    // The report service clears reviews on a new revision but retains the
    // rework request. Use that durable link even when nobody polled FAIL.
    pub(super) fn rework(&self, reviewer: &str) -> Option<&str> {
        let JsonValue::Object(previous) = self.fields.get("lastReworkReviewer")? else {
            return None;
        };
        if field(previous, "agentId") != Some(reviewer) {
            return None;
        }
        field(&self.fields, "lastReworkReviewId")
    }

    pub fn request_for(&self, reviewer: &str) -> Option<&str> {
        let (assigned, request) = assigned_request(&self.fields)?;
        (assigned == reviewer).then_some(request)
    }

    pub fn has_request(&self) -> bool {
        assigned_request(&self.fields).is_some()
    }

    pub fn waits_for_dispatch(&self) -> bool {
        dispatch_wait(&self.fields).is_some()
    }

    pub fn is_dispatch_wait(&self, plan: &str, observed_revision: Option<u64>) -> bool {
        self.state == "REPORTED"
            && revision(&self.fields) == observed_revision
            && dispatch_wait(&self.fields).is_some_and(|(id, _, _)| id == plan)
    }

    pub fn spawn_request(&self, task: &str) -> String {
        spawn_request(task, &self.fields)
    }

    fn current_reviews(&self) -> impl Iterator<Item = &Fields> {
        let reviews = match self.fields.get("reviews") {
            Some(JsonValue::Array(rows)) => rows.as_slice(),
            _ => &[],
        };
        let current = revision(&self.fields);
        reviews.iter().rev().filter_map(move |item| {
            let JsonValue::Object(row) = item else {
                return None;
            };
            let matching = match (current, revision(row)) {
                (None, None | Some(1)) => true,
                (Some(a), Some(b)) => a == b,
                _ => false,
            };
            matching.then_some(row)
        })
    }

    pub fn verdict(&self, reviewer: &str) -> Option<&str> {
        if self.state == "IN_PROGRESS"
            || field(&self.fields, "reviewerAgentId").is_some_and(|current| current != reviewer)
        {
            return None;
        }
        let review = self
            .current_reviews()
            .find(|row| field(row, "reviewerAgentId") == Some(reviewer))?;
        match field(review, "verdict")? {
            "PASS" => {
                if let Some(id) = field(review, "id")
                    && matches!(self.fields.get("reviewInvalidations"),Some(JsonValue::Object(invalid)) if invalid.contains_key(id))
                {
                    return None;
                }
                if let (Some(oid), Some(tip)) =
                    (field(review, "reviewedOid"), field(&self.fields, "tip"))
                    && !oid.eq_ignore_ascii_case(tip)
                {
                    return None;
                }
                Some("PASS")
            }
            "FAIL" => Some("FAIL"),
            _ => None,
        }
    }

    fn run(
        &self,
        store: &dyn StorePort,
        plan: &str,
        task: &str,
        reviewer: &str,
        request: &str,
    ) -> Result<Option<ReviewRun>, WeftonError> {
        let id = if let Some(JsonValue::Object(binding)) = self.fields.get(PLAN_REVIEW)
            && field(binding, "plan") == Some(plan)
            && field(binding, "reviewer") == Some(reviewer)
            && field(binding, "request") == Some(request)
        {
            field(binding, "run").map(str::to_owned)
        } else {
            // The manual and automatic services bind their runs to the same
            // request. Match both IDs, even if a replacement seat exists.
            let mut found = store.find_by_fields(
                "runs",
                &[("requestMessageId", request), ("agentId", reviewer)],
            )?;
            if found.len() == 1 {
                let row = found.pop().expect("one matching run");
                field(&row.fields, "runId").map(str::to_owned)
            } else {
                None
            }
        };
        Ok(id.map(|run_id| ReviewRun {
            task_id: task.into(),
            reviewer_agent_id: reviewer.into(),
            request_message_id: request.into(),
            run_id,
        }))
    }
}

fn spawn_request(task: &str, fields: &Fields) -> String {
    format!("dispatch-review:{task}:{}", revision(fields).unwrap_or(1))
}

pub(super) fn keep_dispatch_wait(
    store: &dyn StorePort,
    task: &str,
    observed: &TaskReview,
    plan: &str,
    actor: &str,
    override_diversity: bool,
) -> Result<bool, WeftonError> {
    let mut kept = false;
    store.update("tasks", task, None, &mut |row| {
        kept = false;
        if field(&row.fields, "state") != Some("REPORTED")
            || revision(&row.fields) != revision(&observed.fields)
            || assigned_request(&row.fields).is_some()
        {
            return Ok(None);
        }
        let revision = JsonValue::Number(JsonNumber::Unsigned(revision(&row.fields).unwrap_or(1)));
        let mut wish = match row.fields.remove(SEAT_WAIT) {
            Some(JsonValue::Object(wish)) if wish.get("revision") == Some(&revision) => wish,
            _ => BTreeMap::from([
                ("revision".into(), revision),
                ("actor".into(), JsonValue::String(actor.into())),
                (
                    "since".into(),
                    JsonValue::Number(JsonNumber::Unsigned(now_ms())),
                ),
                (
                    "reason".into(),
                    JsonValue::String("waiting for a reviewer seat".into()),
                ),
            ]),
        };
        wish.entry(DISPATCH_WAIT.into()).or_insert_with(|| {
            JsonValue::Object(BTreeMap::from([
                ("plan".into(), JsonValue::String(plan.into())),
                ("actor".into(), JsonValue::String(actor.into())),
                (
                    "overrideDiversity".into(),
                    JsonValue::Bool(override_diversity),
                ),
            ]))
        });
        row.fields.insert(SEAT_WAIT.into(), JsonValue::Object(wish));
        kept = true;
        Ok(None)
    })?;
    Ok(kept)
}

pub(super) fn dispatch_waiting(reason: &str) -> WeftonError {
    failure(
        ErrorCode::InvalidInput,
        &format!("{reason}. {DISPATCH_WAIT_NOTICE}"),
        "dispatch_route_unavailable",
    )
}

pub(crate) fn retry_dispatch_review(
    data_dir: &std::path::Path,
    owner: &wefton_review::review_assign::ReviewCoordinator,
    state: &dyn StatePorts,
    handles: &ServiceHandles,
    store: &dyn StorePort,
    project: &str,
    observed: &StoredRecord,
) -> Result<(), WeftonError> {
    use wefton_contracts::review_choice::{ReviewChoice, TellKind};
    use wefton_feature_ports::messages::MessageService as _;

    let Some(wait @ (plan, actor, override_diversity)) = dispatch_wait(&observed.fields) else {
        return Ok(());
    };
    let live_revision = revision(&observed.fields);
    if let Some((_, next)) = wefton_contracts::review_wait::start_failure(&observed.fields) {
        if let Err(error) = owner.retell_dispatch_retry_failure(
            &observed.id,
            actor,
            plan,
            live_revision.unwrap_or(1),
        ) {
            wefton_foundation::eprintln_clean!(
                "dispatch retry notice for {}: {}",
                observed.id,
                error.message
            );
        }
        if next > now_ms() {
            return Ok(());
        }
    }
    let retry: Result<(), WeftonError> = (|| {
        let dispatch = handles.lock_dispatch_replies(project)?;
        let Some(task) = store.get("tasks", &observed.id)? else {
            return Ok(());
        };
        if field(&task.fields, "state") != Some("REPORTED")
            || revision(&task.fields) != live_revision
            || dispatch_wait(&task.fields) != Some(wait)
            || assigned_request(&task.fields).is_some()
        {
            return Ok(());
        }
        let claimed = agents_of(handles)?.claimed_spawn(
            project,
            &spawn_request(&task.id, &task.fields),
            actor,
        )?;
        // Recheck the wish inside the same transaction as the assignment.
        // The nested assignment stages the chain entry, so a lost number
        // runs again here; the claim and the retry launch stay outside.
        let needs_launch = wefton_state_ports::store::project_command_retry_on_conflict(
            store,
            project,
            true,
            wefton_state_ports::store::REVIEW_DECIDES,
            || {
                let Some(live) = store.get("tasks", &task.id)? else {
                    return Ok(false);
                };
                if live.fields.get(SEAT_WAIT) != task.fields.get(SEAT_WAIT)
                    || revision(&live.fields) != live_revision
                    || field(&live.fields, "state") != Some("REPORTED")
                    || assigned_request(&live.fields).is_some()
                {
                    return Ok(false);
                }
                let choice = owner.choose_dispatch_reviewer(
                    &task.id,
                    actor,
                    claimed.as_deref(),
                    override_diversity,
                )?;
                if let ReviewChoice::Assign { seat, .. } = choice.choice {
                    super::launch::assign_dispatch_review(
                        state,
                        handles,
                        Assignment {
                            project,
                            plan,
                            task: &task.id,
                            actor,
                            reviewer: &seat,
                            override_diversity,
                        },
                        None,
                    )?;
                    return Ok(false);
                }
                review_of(handles)?.note_seat_wait(&task.id, true)?;
                Ok(matches!(
                    choice.choice,
                    ReviewChoice::Tell {
                        kind: TellKind::Seat,
                        ..
                    }
                ))
            },
        )?;
        drop(dispatch);
        if needs_launch {
            let mut context = runner_context(data_dir, project);
            context.actor = Some(actor.into());
            super::launch::retry_launch(&context, plan, &task.id, live_revision)?;
        }
        Ok(())
    })();
    // A deliberate wait has its own notice. A failed attempt has a
    // cause and retry deadline, and uses the review start-failure notice.
    if let Err(error) = &retry
        && !matches!(
            field(&error.details, "reason"),
            Some(
                "review_waits_for_other_vendor"
                    | "dispatch_route_unavailable"
                    | "dispatch_reviewer_already_launched"
            )
        )
    {
        owner.note_dispatch_retry_failure(
            &observed.id,
            actor,
            plan,
            live_revision.unwrap_or(1),
            &error.message,
        )?;
    }
    retry
}

fn runner_context(data_dir: &std::path::Path, project: &str) -> GlobalContext {
    GlobalContext {
        data_dir: data_dir.to_owned(),
        data_source: "runner".into(),
        actor: None,
        project: Some(project.into()),
        json_output: false,
        platform: std::env::consts::OS.into(),
    }
}

/// Publish from committed task state even if an assignment cleared the wait,
/// or the last launch journal append never made it to disk.
pub(crate) fn settle_dispatch_reviews(
    data_dir: &std::path::Path,
    store: &dyn StorePort,
    project: &str,
) -> Result<(), WeftonError> {
    let context = runner_context(data_dir, project);
    let Some(_lock) = journal::try_lock(&context)? else {
        return Ok(());
    };
    for plan in read_plans(&context)?
        .into_iter()
        .filter(|plan| plan.project_id == project)
    {
        if let Err(error) = reconcile_plan(&context, store, &plan, true) {
            wefton_foundation::eprintln_clean!(
                "dispatch plan {} review settlement: {}",
                plan.plan_id,
                error.message
            );
        }
    }
    Ok(())
}

pub(super) fn refresh_completion(
    context: &GlobalContext,
    plan: &PersistedPlan,
) -> Result<PersistedPlan, WeftonError> {
    refresh(context, plan, true)
}

pub(super) fn refresh_for_launch(
    context: &GlobalContext,
    plan: &PersistedPlan,
) -> Result<PersistedPlan, WeftonError> {
    // Allow the spawn claimant to replay the launch if it lost its journal
    // publish after commit. The task still fences other assignments.
    refresh(context, plan, false)
}

fn refresh(
    context: &GlobalContext,
    plan: &PersistedPlan,
    adopt_assignment: bool,
) -> Result<PersistedPlan, WeftonError> {
    if !matches!(plan.status.as_str(), "launched" | "reviewing") {
        return Ok(plan.clone());
    }
    with_services(context, Some(&plan.project_id), |set, _| {
        let store = inputs_of(set)?.0.state.project_store(&plan.project_id)?;
        reconcile_plan(context, store, plan, adopt_assignment)
    })
}

fn reconcile_plan(
    context: &GlobalContext,
    store: &dyn StorePort,
    plan: &PersistedPlan,
    adopt_assignment: bool,
) -> Result<PersistedPlan, WeftonError> {
    if !matches!(plan.status.as_str(), "launched" | "reviewing") {
        return Ok(plan.clone());
    }
    let tasks = plan
        .parts
        .iter()
        .filter_map(|part| part.task_id.as_deref())
        .chain(plan.task_id.as_deref())
        .collect::<std::collections::BTreeSet<_>>();
    if tasks.is_empty() {
        return Ok(plan.clone());
    }
    let mut updated = plan.clone();
    let mut complete = true;
    let mut verdict = Some("PASS");
    for id in tasks {
        let Some(task) = store.get("tasks", id)? else {
            complete = false;
            continue;
        };
        let task = TaskReview::from(task);
        if let Some(prior) = plan.reviewer_agent_id.as_deref()
            && let Some(failed) = task.rework(prior)
        {
            let event = serde_json::json!({"task_id":id,"review_id":failed,"reviewer_agent_id":prior,"verdict":"FAIL"});
            if !updated.review_history.contains(&event) {
                updated.review_history.push(event);
            }
            if task.state == "REPORTED" && field(&task.fields, "reviewerAgentId").is_none() {
                updated.status = "launched".into();
            }
        }
        let assigned = field(&task.fields, "reviewerAgentId");
        let recorded = assigned.or_else(|| {
            task.current_reviews()
                .find_map(|row| field(row, "reviewerAgentId"))
        });
        let reviewer = assigned.or(plan.reviewer_agent_id.as_deref()).or(recorded);
        let decision = reviewer.and_then(|reviewer| task.verdict(reviewer));
        let run = match assigned.and_then(|reviewer| {
            task.request_for(reviewer)
                .map(|request| (reviewer, request))
        }) {
            Some((reviewer, request)) if adopt_assignment || decision.is_some() => {
                task.run(store, &plan.plan_id, id, reviewer, request)?
            }
            _ => None,
        };
        if let Some(run) = run {
            updated.set_review_run(run);
            updated.status = "reviewing".into();
        }
        if let Some(reviewer) = reviewer
            && (decision.is_some() || (adopt_assignment && task.request_for(reviewer).is_some()))
            && (plan.task_id.as_deref() == Some(id) || updated.reviewer_agent_id.is_none())
        {
            updated.reviewer_agent_id = Some(reviewer.into());
            if plan.reviewer_agent_id.as_deref() != Some(reviewer)
                && let Some(seat) = store.get("agents", reviewer)?
            {
                updated.reviewer_runtime = field(&seat.fields, "runtimePluginId")
                    .unwrap_or_default()
                    .into();
                updated.reviewer_model = field(&seat.fields, "modelId").unwrap_or_default().into();
                updated.reviewer_effort = field(&seat.fields, "effort").map(str::to_owned);
                updated.reviewer_name = field(&seat.fields, "name").map(str::to_owned);
                updated.reviewer_same_vendor_fallback =
                    match task.fields.get("reviewSameVendorFallback") {
                        Some(JsonValue::Bool(value)) => Some(*value),
                        _ => None,
                    };
            }
        }
        match decision {
            Some("FAIL") => verdict = Some("FAIL"),
            Some("PASS") => {}
            _ if matches!(task.state.as_str(), "DONE" | "FAILED" | "CANCELLED") => {
                if verdict != Some("FAIL") {
                    verdict = None;
                }
            }
            _ => complete = false,
        }
    }
    if complete {
        updated.status = "completed".into();
        updated.verdict = verdict.map(str::to_owned);
    }
    if updated.status != plan.status
        || updated.verdict != plan.verdict
        || updated.reviewer_agent_id != plan.reviewer_agent_id
        || updated.review_runs != plan.review_runs
        || updated.review_history != plan.review_history
    {
        save_plan(context, &updated)?;
    }
    Ok(updated)
}
