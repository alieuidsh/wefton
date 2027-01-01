use std::path::Path;
#[path = "seat_advice.rs"]
mod seat_advice;
pub(super) use seat_advice::review_steps;
use wefton_feature_ports::review::ReviewStep;

use wefton_contracts::review_choice::{
    ChoiceSeat, ChoiceSeatState, ReviewChoice, ReviewDecision, ReviewFacts, StoredAnswer, TellKind,
    reviewer_seat_command_for_model, tell_key,
};
use wefton_contracts::runtime_list::vendor::Vendor;
use wefton_feature_ports::launch_judge::{Unknown, advice, judged_by_run};
use wefton_feature_ports::models::{ModelService, SpawnCatalogEntry};
use wefton_feature_ports::notice_policy::send_addressed_user_notice;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_review_rules::review_directives::{ReviewRequestArgsInput, review_request_args};
use wefton_review_rules::review_policy::{EffortChoice, EffortWarning};
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, StatePorts, StorePort, StoredRecord,
    default_lock_options,
};

use super::instruction_files::{self, AssignmentInstructions};
use super::{AssignOutcome, AssignRequest, ReviewCoordinator, ReviewRequestSent, err_with_reason};
use crate::review_copy::binding::task_timestamp;
use crate::review_copy::{
    CopyRemovalReason, CreateCopyRequest, ReviewCopies, ReviewCopy, create_copy_at,
    remove_review_copy, review_copies, review_copy_max_bytes, review_copy_project_id,
};

pub(crate) type Fields = std::collections::BTreeMap<String, JsonValue>;

pub(crate) fn string<'a>(fields: &'a Fields, key: &str) -> Option<&'a str> {
    match fields.get(key)? {
        JsonValue::String(value) => Some(value),
        _ => None,
    }
}
pub(crate) fn fields(value: &JsonValue) -> Option<&Fields> {
    match value {
        JsonValue::Object(fields) => Some(fields),
        _ => None,
    }
}
pub(crate) fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}
pub(crate) fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}
pub(crate) fn unsigned(fields: &Fields, key: &str) -> Option<u64> {
    match fields.get(key)? {
        JsonValue::Number(number) => number.as_u64(),
        _ => None,
    }
}
pub(crate) fn nullable(value: Option<&str>) -> JsonValue {
    value.map_or(JsonValue::Null, text)
}
pub(crate) fn wire(record: &StoredRecord) -> JsonValue {
    let mut fields = record.fields.clone();
    // Generic verdicts, messages and receipts never forward a cached patch.
    crate::review_copy::omit_cached_patches(&mut fields);
    fields.insert("id".into(), text(&record.id));
    fields.insert("version".into(), number(record.version));
    JsonValue::Object(fields)
}
pub(crate) fn id(prefix: &str) -> Result<String, WeftonError> {
    let value = wefton_foundation::core_ids::new_id(prefix)?;
    Ok(wefton_foundation::core_ids::opaque_id_text(&value).into())
}
pub(crate) fn task(
    store: &dyn StorePort,
    project: &str,
    id: &str,
) -> Result<StoredRecord, WeftonError> {
    store
        .get("tasks", id)?
        .filter(|record| string(&record.fields, "projectId") == Some(project))
        .ok_or_else(|| {
            err_with_reason(
                ErrorCode::NotFound,
                "review task was not found in the project",
                "review_task_scope",
            )
        })
}
pub(super) fn scope(
    coordinator: &ReviewCoordinator,
    id: &str,
) -> Result<(String, StoredRecord), WeftonError> {
    if !coordinator.route_tasks {
        let project = review_copy_project_id(&coordinator.copies);
        return Ok((
            project.into(),
            task(coordinator.state.project_store(project)?, project, id)?,
        ));
    }
    owning_project(coordinator.state.as_ref(), id)
}

pub(crate) fn owning_project(
    state: &dyn StatePorts,
    id: &str,
) -> Result<(String, StoredRecord), WeftonError> {
    let mut found = None;
    for project in state.store().list("projects", &|_| true)? {
        if let Some(record) = state.project_store(&project.id)?.get("tasks", id)? {
            if found.is_some() || string(&record.fields, "projectId") != Some(project.id.as_str()) {
                return Err(err_with_reason(
                    ErrorCode::IntegrityFailure,
                    "review task has ambiguous project scope",
                    "review_task_scope",
                ));
            }
            found = Some((project.id, record));
        }
    }
    found.ok_or_else(|| {
        err_with_reason(
            ErrorCode::NotFound,
            "review task was not found",
            "review_task_scope",
        )
    })
}
pub(crate) fn project_lock(
    store: &dyn StorePort,
    project: &str,
) -> Result<wefton_state_ports::store::project_lock::ProjectLock, WeftonError> {
    wefton_state_ports::store::project_lock::ProjectLock::acquire(store, project)
}
pub(crate) fn review_lock(
    store: &dyn StorePort,
    project: &str,
) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
    store.acquire_file_lock(
        Path::new(&format!("locks/review-{project}.lock")),
        &default_lock_options(),
    )
}
pub(crate) fn require_report(task: &StoredRecord) -> Result<(), WeftonError> {
    if string(&task.fields, "state") == Some("REPORTED") {
        Ok(())
    } else {
        Err(err_with_reason(
            ErrorCode::InvalidTransition,
            "a review requires a REPORTED task",
            "review_task_not_reported",
        ))
    }
}
pub(crate) fn policy(state: &dyn StatePorts, project: &str) -> Result<Fields, WeftonError> {
    let project = state.store().get("projects", project)?.ok_or_else(|| {
        err_with_reason(
            ErrorCode::NotFound,
            "review project was not found",
            "review_task_scope",
        )
    })?;
    let stored = project.fields.get("policy");
    let mut review = stored
        .and_then(fields)
        .and_then(|p| p.get("review"))
        .and_then(fields)
        .cloned()
        .unwrap_or_default();
    if let Some(mode) = wefton_feature_ports::launch_judge::diversity(stored) {
        review.insert("diversity".into(), JsonValue::String(mode.to_owned()));
    }
    Ok(review)
}
pub(crate) fn reviewer(
    store: &dyn StorePort,
    project: &str,
    task: &StoredRecord,
    id: &str,
) -> Result<StoredRecord, WeftonError> {
    store
        .get("agents", id)?
        .filter(|record| {
            string(&record.fields, "projectId") == Some(project)
                && string(&record.fields, "role") == Some("reviewer")
                && string(&record.fields, "status").is_some_and(|status| status != "RETIRED")
                && string(&task.fields, "assignee") != Some(id)
                && super::eligibility::independent(task, id)
        })
        .ok_or_else(|| {
            err_with_reason(
                ErrorCode::Forbidden,
                "review requires an independent live reviewer in the project",
                "reviewer_invalid",
            )
        })
}

/// Keep a correction with its original reviewer while that seat can review.
pub(super) fn repair_reviewer(
    coordinator: &ReviewCoordinator,
    store: &dyn StorePort,
    task: &StoredRecord,
) -> Result<Option<StoredRecord>, WeftonError> {
    use wefton_feature_ports::review_freshness::{REPAIR_CORRECTION_REVIEWER, repair_followup};
    if !repair_followup(&task.fields) {
        return Ok(None);
    }
    let Some(id) = string(&task.fields, REPAIR_CORRECTION_REVIEWER) else {
        return Ok(None);
    };
    Ok(store.get("agents", id)?.filter(|seat| {
        string(&seat.fields, "projectId") == string(&task.fields, "projectId")
            && string(&seat.fields, "role") == Some("reviewer")
            && string(&seat.fields, "status")
                .is_some_and(|status| !matches!(status, "RETIRED" | "FAILED"))
            && seat.fields.get("paused") != Some(&JsonValue::Bool(true))
            && seat.fields.get("revoked") != Some(&JsonValue::Bool(true))
            && !string(&seat.fields, "runtimePluginId")
                .is_some_and(|id| signed_out(coordinator, id))
            && super::eligibility::independent(task, id)
    }))
}
pub(crate) fn worker(
    store: &dyn StorePort,
    project: &str,
    task: &StoredRecord,
) -> Result<StoredRecord, WeftonError> {
    let worker = string(&task.fields, "assignee").ok_or_else(|| {
        err_with_reason(
            ErrorCode::InvalidInput,
            "review requires a task assignee",
            "review_assignee_missing",
        )
    })?;
    store
        .get("agents", worker)?
        .filter(|record| string(&record.fields, "projectId") == Some(project))
        .map(|mut record| {
            if task.fields.contains_key("resolutionBatch")
                && let Some(path) = task.fields.get("resolutionWorktree")
            {
                record.fields.insert("worktree".into(), path.clone());
            }
            record
        })
        .ok_or_else(|| {
            err_with_reason(
                ErrorCode::NotFound,
                "review assignee was not found in the project",
                "review_assignee_missing",
            )
        })
}
/// Everyone who wrote the task's work: its assignee first, then each
/// earlier one.
pub(crate) fn authors(
    store: &dyn StorePort,
    worker: &StoredRecord,
    task: &StoredRecord,
) -> Result<Vec<StoredRecord>, WeftonError> {
    let earlier = super::eligibility::author_ids(task)?;
    let mut authors = vec![worker.clone()];
    for id in earlier {
        if authors.iter().all(|row| row.id != id) {
            let row = store.get("agents", &id)?.unwrap_or_else(|| StoredRecord {
                id,
                version: 0,
                fields: Fields::new(),
            });
            authors.push(row);
        }
    }
    Ok(authors)
}

/// Whether a seat's runtime is on a quota or rate hold now, so that no
/// turn of it can be started. An unreadable hold store is an error.
type SeatHold = Option<Option<std::time::SystemTime>>;

/// A review may have to wait for both a measured plan window and a
/// recorded refusal. For failover, the first usable account sets the wait.
fn seat_waits<'a>(
    coordinator: &'a ReviewCoordinator,
    project: &str,
) -> Result<impl Fn(&StoredRecord) -> SeatHold + use<'a>, WeftonError> {
    let now = coordinator.clock.now();
    let now_ms = now
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |at| u64::try_from(at.as_millis()).unwrap_or(u64::MAX));
    let root = coordinator.state.root_store();
    let store = coordinator.state.project_store(project)?;
    let holds = wefton_usage::runtime_holds::peek_all(root, now_ms)?;
    let catalog = wefton_feature_ports::launch_judge::pool_catalog(
        wefton_state_ports::store::RecordReader::Store(root),
    );
    let bindings = coordinator.agents.bindings(project)?;
    let project_row = root.get("projects", project)?;
    let usage = project_row
        .as_ref()
        .and_then(|row| row.fields.get("policy"))
        .and_then(|policy| object_field(policy, "limits"))
        .and_then(|limits| object_field(limits, "usage"));
    let readings = wefton_usage::quota_summary::review_windows(
        coordinator.state.clone(),
        &bindings,
        usage,
        now,
    )?;
    Ok(move |row: &StoredRecord| {
        let Ok(pools) = wefton_feature_ports::launch_judge::seat_pools(root, store, row) else {
            return Some(None);
        };
        let held = |pool: &wefton_contracts::model_ids::SeatPool| -> SeatHold {
            holds
                .iter()
                .filter(|hold| pool.covers_hold(&catalog, hold.pool(), hold.quota_group()))
                .map(|hold| {
                    wefton_usage::runtime_holds::deadline(hold).and_then(|ms| {
                        std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_millis(ms))
                    })
                })
                .max_by_key(|at| (at.is_none(), *at))
        };
        let primary = &pools[0];
        let measured = readings
            .iter()
            .filter(|window| {
                window.reading.quota.runtime_or_route_id == primary.runtime()
                    && primary
                        .matches_quota_scope(&catalog, window.reading.quota.model_scope.as_deref())
            })
            .filter_map(|window| window.hold.as_ref())
            .map(|hold| hold.until)
            .max_by_key(|at| (at.is_none(), *at));
        let account = (!pools[1..].is_empty())
            .then(|| {
                pools[1..]
                    .iter()
                    .map(held)
                    .collect::<Option<Vec<_>>>()
                    .and_then(|parts| parts.into_iter().min_by_key(|at| (at.is_none(), *at)))
            })
            .flatten();
        held(primary)
            .into_iter()
            .chain(measured)
            .chain(account)
            .max_by_key(|at| (at.is_none(), *at))
    })
}

/// Whether a seat row is held, as one named predicate type.
pub(super) type HeldSeats<'a> = Box<dyn Fn(&StoredRecord) -> bool + 'a>;

pub(super) fn held_seats<'a>(
    coordinator: &'a ReviewCoordinator,
    project: &str,
) -> Result<HeldSeats<'a>, WeftonError> {
    // A usage view that cannot answer names no held seat: assignment
    // proceeds as before, and turn admission still enforces any hold.
    let wait = match seat_waits(coordinator, project) {
        Ok(wait) => wait,
        Err(error) if error.code == wefton_foundation::core_error::ErrorCode::Unsupported => {
            return Ok(Box::new(|_: &StoredRecord| false));
        }
        Err(error) => return Err(error),
    };
    Ok(Box::new(move |row: &StoredRecord| wait(row).is_some()))
}

fn object_field<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(fields) => fields.get(key),
        _ => None,
    }
}

pub(super) fn reviewer_wait_text(
    coordinator: &ReviewCoordinator,
    project: &str,
    seat: &str,
) -> Result<String, WeftonError> {
    let store = coordinator.state.project_store(project)?;
    let until = if let Some(row) = store.get("agents", seat)? {
        seat_waits(coordinator, project)?(&row).flatten()
    } else {
        None
    };
    Ok(match until {
        Some(at) => {
            let label = wefton_usage::quota_summary::reset_label_at(at);
            format!(
                "review.waits_for_reviewer: {seat} is held until {label}; the review then starts by itself / {seat} 暫停至 {label}，之後審查會自動開始"
            )
        }
        None => format!(
            "review.waits_for_reviewer: {seat} is busy or held; the review starts by itself when that ends / {seat} 忙碌或暫停中；結束後審查會自動開始"
        ),
    })
}

/// A runtime of a vendor that wrote nothing of this task.
pub(crate) enum OtherVendor {
    /// None is set up (admitted and ready).
    None,
    /// One can work: signed in, or its sign-in cannot be told.
    Works,
    /// Set up, and every one is signed out.
    SignedOut(String),
    /// Set up, but every set-up vendor already wrote on this task (it
    /// changed seats across vendors): no vendor left can review it
    /// independently. The names are the set-up vendors.
    Covered(Vec<String>),
}

/// The vendors set up for this user (ready, verified runtimes; a runtime whose
/// vendor cannot be told counts as none), and those with one not signed out.
pub(crate) fn vendors(
    coordinator: &ReviewCoordinator,
) -> Result<(Vec<String>, Vec<String>), WeftonError> {
    let spawn_policy = coordinator.models.spawn_model_policy()?;
    let mut admitted: Vec<(Vendor, String)> = Vec::new();
    let mut working: Vec<String> = Vec::new();
    for entry in coordinator
        ._plugins
        .manifest_inventory()?
        .into_iter()
        .filter(|entry| entry.state == wefton_contracts::proto_vocab::PluginState::Ready)
        .filter(|entry| !entry.id.starts_with("unverified."))
    {
        let vendor = wefton_feature_ports::launch_judge::plan(
            Some(&spawn_policy),
            &entry.id,
            "worker",
            None,
            None,
            None,
        )
        .vendor();
        if vendor.is_unknown() {
            continue;
        }
        let name = match admitted
            .iter()
            .find(|(known, _)| !Vendor::differs(known, &vendor))
        {
            Some((_, name)) => name.clone(),
            None => {
                let name = entry.id.clone();
                let name = name.split('.').next().unwrap_or(&name).to_owned();
                admitted.push((vendor, name.clone()));
                name
            }
        };
        if !working.contains(&name) && !signed_out(coordinator, &entry.id) {
            working.push(name);
        }
    }
    let mut admitted: Vec<String> = admitted.into_iter().map(|(_, name)| name).collect();
    admitted.sort();
    working.sort();
    Ok((admitted, working))
}

fn other_vendor(
    coordinator: &ReviewCoordinator,
    policy: &PolicyReview,
    authors: &[StoredRecord],
) -> Result<OtherVendor, WeftonError> {
    let spawn_policy = coordinator.models.spawn_model_policy()?;
    let written_by: Vec<Vendor> = authors.iter().map(|row| policy.vendor(row)).collect();
    let ready: Vec<(String, Vendor)> = coordinator
        ._plugins
        .manifest_inventory()?
        .into_iter()
        .filter(|entry| entry.state == wefton_contracts::proto_vocab::PluginState::Ready)
        .filter(|entry| !entry.id.starts_with("unverified."))
        .map(|entry| {
            let launch =
                wefton_feature_ports::launch_judge::reviewer_plan(&spawn_policy, &entry.id)
                    .vendor();
            (entry.id, launch)
        })
        .filter(|(_, vendor)| !vendor.is_unknown())
        .collect();
    // Only vendors that really wrote on the task count: an author whose
    // vendor is unknown vetoes nobody.
    let known_written: Vec<&Vendor> = written_by.iter().filter(|own| !own.is_unknown()).collect();
    let unknown_wrote = known_written.len() != written_by.len();
    let mut runtimes: Vec<String> = ready
        .iter()
        .filter(|(_, vendor)| known_written.iter().all(|own| Vendor::differs(own, vendor)))
        .map(|(id, _)| id.clone())
        .collect();
    runtimes.sort();
    Ok(
        match runtimes.iter().find(|id| !signed_out(coordinator, id)) {
            Some(_) => OtherVendor::Works,
            None => match runtimes.into_iter().next() {
                Some(id) => OtherVendor::SignedOut(id),
                None if ready.is_empty() => OtherVendor::None,
                // Vendors are set up, but none differs from every author.
                // With a single set-up vendor that wrote the task, "no
                // other vendor's runtime is set up" is still true; with
                // several, saying so would be wrong.
                None => {
                    let mut distinct: Vec<&Vendor> = Vec::new();
                    for (_, vendor) in &ready {
                        if distinct.iter().all(|known| Vendor::differs(known, vendor)) {
                            distinct.push(vendor);
                        }
                    }
                    if distinct.len() < 2 {
                        return Ok(OtherVendor::None);
                    }
                    // Every set-up vendor reached this branch only by
                    // matching a vendor that really wrote; an author
                    // whose vendor is unknown is named as unknown.
                    let mut names: Vec<String> = ready
                        .iter()
                        .map(|(id, _)| id.split('.').next().unwrap_or(id.as_str()).to_owned())
                        .collect();
                    if unknown_wrote {
                        names.push("unknown".to_string());
                    }
                    names.sort();
                    names.dedup();
                    OtherVendor::Covered(names)
                }
            },
        },
    )
}

pub(crate) fn signed_out(coordinator: &ReviewCoordinator, runtime: &str) -> bool {
    coordinator.sign_in.signed_out(runtime)
}

/// The task field that keeps a review nobody can take yet.
pub(crate) use wefton_contracts::review_wait::{SEAT_WAIT, start_failure};

fn now_ms(coordinator: &ReviewCoordinator) -> u64 {
    wefton_state_ports::stall_zero_results::epoch_ms(coordinator.clock.now())
}

/// Keep the wish on the task: why, since when, who asked and for which part.
/// A wish of the same report keeps its time, and its part unless one is named.
fn keep_wish(
    coordinator: &ReviewCoordinator,
    store: &dyn StorePort,
    task: &StoredRecord,
    actor: &str,
    part: Option<(&str, &str)>,
) -> Result<(), WeftonError> {
    let revision = unsigned(&task.fields, "reportRevision").unwrap_or(1);
    let kept = match task.fields.get(SEAT_WAIT) {
        Some(JsonValue::Object(wish))
            if unsigned(wish, "revision") == Some(revision)
                && (start_failure(&task.fields).is_none()
                    || (part.is_none()
                        && wefton_contracts::review_wait::dispatch_wait(&task.fields)
                            .is_some())) =>
        {
            Some(wish.clone())
        }
        _ => None,
    };
    if kept.is_some() && part.is_none() {
        return Ok(());
    }
    let since = kept
        .as_ref()
        .and_then(|wish| unsigned(wish, "since"))
        .unwrap_or_else(|| now_ms(coordinator));
    let mut wish: std::collections::BTreeMap<String, JsonValue> = [
        (
            "reason".to_string(),
            text(wefton_contracts::review_wait::NO_OTHER_VENDOR_SEAT_REASON),
        ),
        ("since".to_string(), number(since)),
        ("revision".to_string(), number(revision)),
        ("actor".to_string(), text(actor)),
    ]
    .into();
    if let Some((part, area)) = part {
        wish.insert("part".to_string(), text(part));
        wish.insert("area".to_string(), text(area));
    }
    if let Some(JsonValue::Object(prior)) = task.fields.get(SEAT_WAIT)
        && unsigned(prior, "revision") == Some(revision)
        && let Some(dispatch) = prior.get(wefton_contracts::review_wait::DISPATCH_WAIT)
    {
        wish.insert(
            wefton_contracts::review_wait::DISPATCH_WAIT.into(),
            dispatch.clone(),
        );
    }
    let wish = JsonValue::Object(wish);
    store.update("tasks", &task.id, None, &mut |row| {
        row.fields.insert(SEAT_WAIT.into(), wish.clone());
        Ok(Some(row.clone()))
    })?;
    Ok(())
}

/// Tell each choice once per task, report revision, kind and vendor.
/// When requested, keep the wish in the same command so the runner can retry.
pub(super) fn tell_choice(
    coordinator: &ReviewCoordinator,
    task_id: &str,
    actor: &str,
    part: Option<(&str, &str)>,
    reviewer: Option<&str>,
    retry_when_ready: bool,
) -> Result<Option<String>, WeftonError> {
    let (project, _) = scope(coordinator, task_id)?;
    let store = coordinator.state.project_store(&project)?;
    super::review_command(store, &project, task_id, true, || {
        let task = task(store, &project, task_id)?;
        if retry_when_ready && string(&task.fields, "state") != Some("REPORTED") {
            return Ok(None);
        }
        let Some(assignee) = string(&task.fields, "assignee") else {
            return Ok(None);
        };
        let Some(worker) = store.get("agents", assignee)? else {
            return Ok(None);
        };
        if retry_when_ready {
            keep_wish(coordinator, store, &task, actor, part)?;
        }
        let facts = choice_facts(coordinator, &project, &task, None)?;
        let mut decision = wefton_review_rules::review_choice::review_choice(&facts);
        let step = if matches!(
            decision.choice,
            ReviewChoice::Tell {
                kind: TellKind::Seat,
                ..
            }
        ) {
            review_steps(coordinator, &project)?.remove(task_id)
        } else {
            None
        };
        if let Some(ReviewStep::Open { vendor, .. }) = &step {
            decision = ReviewDecision::of(ReviewChoice::Tell {
                kind: TellKind::Seat,
                vendor: vendor.clone(),
            });
        }
        let settings = self::policy(coordinator.state.as_ref(), &project)?;
        let policy = PolicyReview::new(coordinator.models.as_ref(), &settings)?
            .with_work(store, &worker, task_id)?;
        let authors = authors(store, &worker, &task)?;
        let other = other_vendor(coordinator, &policy, &authors)?;
        let leader = coordinator.agents.current_leader(&project)?;
        let to = match leader.clone() {
            Some(leader) => Some(leader),
            None => store
                .list("agents", &|row| {
                    string(&row.fields, "projectId") == Some(project.as_str())
                        && string(&row.fields, "role") == Some("leader")
                })?
                .into_iter()
                .map(|row| row.id)
                .next(),
        };
        let answerer = leader
            .as_deref()
            .map(|id| format!("agent:{id}"))
            .unwrap_or_else(|| actor.to_owned());
        let tell = TellCtx {
            coordinator,
            store,
            project: &project,
            task: &task,
            policy: &policy,
            authors: &authors,
            other: &other,
            answer: facts.answer,
            answerer: &answerer,
            reviewer,
        };
        // What is returned is what the leader hears for the choice
        // itself; line 3's extra seat tell goes to the inbox too.
        let mut said = if step.is_some() {
            let actor = leader.as_ref().map(|id| format!("agent:{id}"));
            wefton_feature_ports::task_wait::unassigned_statement(
                task_id,
                &project,
                actor.as_deref(),
                step.as_ref(),
                Some(&task),
            )
            .0
        } else {
            tell.said(&decision.choice)?
        };
        if matches!(
            decision.choice,
            ReviewChoice::Tell {
                kind: TellKind::Question | TellKind::Held,
                ..
            }
        ) && wefton_contracts::review_wait::dispatch_wait(&task.fields).is_some()
        {
            said.push_str(". ");
            said.push_str(wefton_contracts::review_wait::DISPATCH_WAIT_NOTICE);
        }
        if policy.mode == DiversityMode::Require && step.is_none() {
            if !said.contains("review of ") {
                said = format!("review of {task_id} waits: {said}");
            }
            let names = authors
                .iter()
                .take(32)
                .map(|row| {
                    let vendor = policy
                        .vendor(row)
                        .label()
                        .map_or_else(|| "unknown".to_owned(), |label| label.to_string());
                    format!("{} ({vendor})", row.id)
                })
                .collect::<Vec<_>>()
                .join(", ");
            let omitted = authors.len().saturating_sub(32);
            let remaining = if omitted == 0 {
                String::new()
            } else {
                format!(" and {omitted} more")
            };
            let prefer = wefton_foundation::next_command::PrintedCommand::wefton(&[
                "settings",
                "set",
                "review.diversity",
                "prefer",
            ])
            .flag("project", &project)
            .flag_raw("actor", "human:<name>");
            let spawn =
                wefton_foundation::next_command::PrintedCommand::wefton(&["agent", "spawn"])
                    .flag("project", &project)
                    .flag_raw("actor", "human:<name>")
                    .flag("name", "reviewer")
                    .flag("role", "reviewer")
                    .flag_raw("runtime", "<runtime>")
                    .flag_raw("model", "<model>")
                    .flag_raw("effort", "<effort>")
                    .arg("--seat");
            said.push_str(&format!(" Authors excluded from reviewing their own work: {names}{remaining}; every former holder and the reporter may have worked on the task, and their vendors are excluded by review.diversity=require. A person can change review.diversity to prefer with `{prefer}`. For a new vendor, use `wefton models list --runtime <runtime>` to choose a fitting model and effort, then `{spawn}`."));
        }
        // When the instruction-file look failed, the task waits but counts
        // as changed: the leader hears why, the same note a delivery would
        // carry.
        if let Some(note) = wefton_contracts::review_wait::instruction_note(&task.fields) {
            said.push_str(&format!(" ({note})"));
        }
        if let Some(to) = to {
            tell.tell("system:wefton", &to, &decision, &facts, &said)?;
        }
        Ok(Some(said))
    })
}

/// The text of a wait for a seat: it starts by itself when the seat is
/// free, or the same vendor may be allowed now by hand.
/// Renders and tells one choice: what is returned is what the
/// leader hears for the choice itself, keyed by (task, report
/// revision, kind, vendor); line 3's extra seat tell goes along.
struct TellCtx<'a> {
    coordinator: &'a ReviewCoordinator,
    store: &'a dyn StorePort,
    project: &'a str,
    task: &'a StoredRecord,
    policy: &'a PolicyReview,
    authors: &'a [StoredRecord],
    other: &'a OtherVendor,
    answer: StoredAnswer,
    answerer: &'a str,
    reviewer: Option<&'a str>,
}

impl TellCtx<'_> {
    /// What the choice says: an assignment starts by itself, a wait
    /// names its seat, a tell names its commands.
    fn said(&self, choice: &ReviewChoice) -> Result<String, WeftonError> {
        match choice {
            ReviewChoice::Assign { seat, .. } => Ok(format!(
                "review of {} starts on {seat} by itself / {} 的審查將由 {seat} 自動開始",
                self.task.id, self.task.id
            )),
            ReviewChoice::Wait { seat } => self.waiting_text(seat, self.reviewer),
            ReviewChoice::Tell { kind, vendor } => self.tell_text(*kind, vendor, self.reviewer),
        }
    }

    /// The text of a wait for a seat: it starts by itself when the
    /// seat is free, or the same vendor may be allowed now by hand.
    fn waiting_text(&self, seat: &str, reviewer: Option<&str>) -> Result<String, WeftonError> {
        let mut said = reviewer_wait_text(self.coordinator, self.project, seat)?;
        if let Some(reviewer) = reviewer {
            let allow = allow_command(&self.task.id, reviewer);
            said.push_str(&format!(
                ". To allow the same vendor now run `{allow}` / 若現在就允許同廠商，執行 `{allow}`"
            ));
        }
        Ok(said)
    }

    /// The vendor slot of a question/held key: what is missing (the
    /// signed-out runtime, `covered`, or empty when nothing is set up).
    fn missing_subject(&self) -> String {
        match self.other {
            OtherVendor::SignedOut(runtime) => runtime.clone(),
            OtherVendor::Covered(_) => "covered".to_string(),
            OtherVendor::None | OtherVendor::Works => String::new(),
        }
    }

    /// The text of a tell: the question with its two commands, the
    /// seat command for a vendor, or the hold with its reason. Every
    /// tell carries commands that together lead to a started review.
    fn tell_text(
        &self,
        kind: TellKind,
        vendor: &str,
        reviewer: Option<&str>,
    ) -> Result<String, WeftonError> {
        let leader = self.coordinator.agents.current_leader(self.project)?;
        match kind {
            TellKind::Question => {
                let (missing_en, missing_zh, login) = unanswered_missing(self.other);
                Ok(wefton_feature_ports::launch_judge::same_vendor_question(
                    &missing_en,
                    &missing_zh,
                    self.project,
                    self.answerer,
                    &login,
                ))
            }
            TellKind::Held => {
                let (missing_en, missing_zh, _) = unanswered_missing(self.other);
                let mut said = wefton_feature_ports::launch_judge::same_vendor_held(
                    &missing_en,
                    &missing_zh,
                    self.project,
                    self.answerer,
                );
                self.append_unknown_author_advice(&mut said);
                Ok(said)
            }
            TellKind::Seat => {
                let named = Vendor::from_label(vendor);
                let reporter = string(&self.task.fields, "reportedBy");
                let author = self
                    .authors
                    .iter()
                    .filter(|author| {
                        let maker = self.policy.vendor(author);
                        !named.is_unknown()
                            && !maker.is_unknown()
                            && !Vendor::differs(&named, &maker)
                    })
                    .min_by_key(|author| Some(author.id.as_str()) != reporter);
                let runtime = match author
                    .and_then(|author| {
                        string(&self.policy.judged(author).fields, "runtimePluginId")
                    })
                    .filter(|runtime| !signed_out(self.coordinator, runtime))
                {
                    Some(runtime) => Some(runtime.to_owned()),
                    None => tell_runtime_for(self.coordinator, &named)?,
                };
                let Some(runtime) = runtime else {
                    return Ok(format!(
                        "review of {} waits: no reviewer seat of {vendor}; it starts by itself when one exists / {} 的審查等待中：沒有 {vendor} 的審查席位；有席位後會自動開始",
                        self.task.id, self.task.id
                    ));
                };
                let command =
                    seat_command(self.coordinator, self.project, leader.as_deref(), &runtime);
                let mut said = if author.is_some() {
                    format!(
                        "review of {} waits: no reviewer seat of {vendor} (the author's vendor); it starts by itself when one exists. Make one: `{command}` / {} 的審查等待中：沒有 {vendor}（作者廠商）的審查席位；有席位後會自動開始。建立席位：`{command}`",
                        self.task.id, self.task.id
                    )
                } else {
                    format!(
                        "review of {} waits: {vendor} can review but has no reviewer seat; it starts by itself when one exists. Make one: `{command}` / {} 的審查等待中：{vendor} 可審查但沒有審查席位；有席位後會自動開始。建立席位：`{command}`",
                        self.task.id, self.task.id
                    )
                };
                if self.answer == StoredAnswer::No {
                    said.push_str(" (review.diversity=require: it stays waiting until such a seat exists / 必須跨廠商，會一直等到有席位)");
                    self.append_unknown_author_advice(&mut said);
                }
                if self.answer == StoredAnswer::Unanswered {
                    if let Some(reviewer) = reviewer {
                        let allow = allow_command(&self.task.id, reviewer);
                        said.push_str(&format!(
                            ". To allow the same vendor now run `{allow}` / 若現在就允許同廠商，執行 `{allow}`"
                        ));
                    }
                    let hint = wefton_feature_ports::launch_judge::same_vendor_answer_hint(
                        self.project,
                        self.answerer,
                    );
                    said.push_str(&format!(". {hint}"));
                }
                Ok(said)
            }
            TellKind::Waiting | TellKind::Assigned => {
                unreachable!("waiting and assigned notices are not tells")
            }
        }
    }

    /// Under `require` an author of unknown vendor can be fixed by
    /// naming its model: say how, beside the hold.
    fn append_unknown_author_advice(&self, said: &mut String) {
        if let Some(author) = self
            .authors
            .iter()
            .find(|row| self.policy.vendor(row).is_unknown())
        {
            let model = self.policy.model(author).unwrap_or_else(|| "unset".into());
            let runtime = string(&author.fields, "runtimePluginId").unwrap_or("unset");
            said.push_str(&format!(
                " The vendor of author {} is unknown (runtime {runtime}, model {model}); ask the leader to resolve the author identity or change the review diversity setting. / 作者 {} 的廠商未知；請領導者確認作者身分或變更審查多樣性設定。",
                author.id, author.id
            ));
        }
    }

    /// Tell the leader what the choice says: the choice's own notice
    /// under its key, plus line 3's seat tell, if it carries one.
    fn tell(
        &self,
        from: &str,
        to: &str,
        decision: &ReviewDecision,
        facts: &ReviewFacts,
        said: &str,
    ) -> Result<(), WeftonError> {
        let revision = unsigned(&self.task.fields, "reportRevision").unwrap_or(1);
        match &decision.choice {
            ReviewChoice::Assign { .. } => {}
            ReviewChoice::Wait { seat } => {
                let vendor = facts
                    .seats
                    .iter()
                    .find(|candidate| candidate.id == *seat)
                    .and_then(|candidate| candidate.vendor.label())
                    .map(|label| label.into_string())
                    .unwrap_or_default();
                tell_once(
                    self.coordinator,
                    self.store,
                    self.task,
                    (from, to),
                    tell_key(&self.task.id, revision, TellKind::Waiting, &vendor),
                    Some(format!("auto-review:{}:{revision}:waiting", self.task.id)),
                    said,
                )?;
            }
            ReviewChoice::Tell { kind, vendor } => {
                let subject = match kind {
                    TellKind::Question | TellKind::Held => self.missing_subject(),
                    TellKind::Seat => vendor.clone(),
                    TellKind::Waiting | TellKind::Assigned => {
                        unreachable!("waiting and assigned notices are not tells")
                    }
                };
                tell_once(
                    self.coordinator,
                    self.store,
                    self.task,
                    (from, to),
                    tell_key(&self.task.id, revision, *kind, &subject),
                    None,
                    said,
                )?;
            }
        }
        if let Some(vendor) = &decision.also_tell_seat {
            tell_additional_seat(self.coordinator, self.store, self.task, (from, to), vendor)?;
        }
        Ok(())
    }
}

/// A hand or automatic assignment was refused to wait: keep it.
pub(crate) fn keep_seat_wait(
    coordinator: &ReviewCoordinator,
    task_id: &str,
    actor: &str,
    reviewer: &str,
    part: Option<(&str, &str)>,
) -> Result<(), WeftonError> {
    tell_choice(coordinator, task_id, actor, part, Some(reviewer), true).map(drop)
}

/// Whether a refusal is the one that waits for a seat.
pub fn waits_for_seat(error: &WeftonError) -> bool {
    matches!(
        error.details.get("reason"),
        Some(JsonValue::String(reason)) if reason == "review_waits_for_other_vendor"
    )
}

/// The exact command that makes a seat of `runtime`: the one builder.
fn seat_command(
    coordinator: &ReviewCoordinator,
    project: &str,
    leader: Option<&str>,
    runtime: &str,
) -> String {
    let actor = leader.map_or_else(|| "human:<you>".to_string(), |id| format!("agent:{id}"));
    let model = coordinator
        .models
        .spawn_model_policy()
        .ok()
        .and_then(|spawn| {
            let plan = wefton_feature_ports::launch_judge::reviewer_plan(&spawn, runtime);
            let maker = plan.vendor();
            (!maker.is_unknown()).then(|| pinned_seat_model(runtime, &plan, &maker))?
        });
    reviewer_seat_command_for_model(project, &actor, runtime, model.as_deref())
}

/// Tell the leader how to seat the other vendor when the answer lets the
/// current review proceed. The wait and the assignment share the seat key.
fn tell_additional_seat(
    coordinator: &ReviewCoordinator,
    store: &dyn StorePort,
    task: &StoredRecord,
    between: (&str, &str),
    vendor: &str,
) -> Result<(), WeftonError> {
    let Some(runtime) = tell_runtime_for(coordinator, &Vendor::from_label(vendor))? else {
        return Ok(());
    };
    let project = string(&task.fields, "projectId").unwrap_or_default();
    let leader = coordinator.agents.current_leader(project)?;
    let command = seat_command(coordinator, project, leader.as_deref(), &runtime);
    let revision = unsigned(&task.fields, "reportRevision").unwrap_or(1);
    tell_once(
        coordinator,
        store,
        task,
        between,
        tell_key(&task.id, revision, TellKind::Seat, vendor),
        None,
        &format!(
            "To review across vendors, make a {vendor} reviewer seat: `{command}` / 若要跨廠商審查，請建立 {vendor} 的審查席位：`{command}`"
        ),
    )
}

/// Say what a waiting review needs.
pub(crate) fn note_seat_wait(
    coordinator: &ReviewCoordinator,
    task_id: &str,
    retry_when_ready: bool,
) -> Result<Option<String>, WeftonError> {
    let (_, task) = scope(coordinator, task_id)?;
    let actor = string(&task.fields, "dispatchedBy")
        .map(|id| format!("agent:{id}"))
        .unwrap_or_else(|| "human:operator".to_string());
    tell_choice(coordinator, task_id, &actor, None, None, retry_when_ready)
}

/// Tell the leader once: `key` names what is said, and a notice of the same
/// wait under `instead` counts as said.
fn tell_once(
    coordinator: &ReviewCoordinator,
    store: &dyn StorePort,
    task: &StoredRecord,
    // The sender and the recipient.
    (from, to): (&str, &str),
    key: String,
    instead: Option<String>,
    said: &str,
) -> Result<(), WeftonError> {
    let told = store.get("messages", &key)?.is_some()
        || match instead {
            Some(other) => store.get("messages", &other)?.is_some(),
            None => false,
        };
    // A retry may use a different sender after the original turn ended.
    if !told {
        let input = wefton_contracts::proto_envelope::EnvelopeInput {
            project_id: string(&task.fields, "projectId").unwrap_or_default().into(),
            from: from.into(),
            to: to.into(),
            message_type: wefton_contracts::proto_vocab::MessageType::Info,
            body: std::collections::BTreeMap::from([("text".into(), text(said))]),
            idempotency_key: key.clone(),
            task_id: Some(task.id.clone()),
            thread_id: None,
            correlation_id: None,
            priority: None,
            response_required: None,
            message_id: Some(key),
            context_policy: None,
        };
        send_addressed_user_notice(coordinator.messages.as_ref(), &input)?;
    }
    Ok(())
}

/// Tell the leader when a FAIL lists only follow-ups.
pub(super) fn tell_followups(
    coordinator: &ReviewCoordinator,
    store: &dyn StorePort,
    task: &StoredRecord,
    between: (&str, &str),
    key: String,
    said: &str,
) -> Result<(), WeftonError> {
    tell_once(coordinator, store, task, between, key, None, said)
}

/// What is missing when no other vendor can review and the vendor
/// question is unanswered: English and Traditional Chinese fragments
/// for the wait message, plus the sign-in command (the exact one when
/// a signed-out runtime is known, else the generic form).
pub(crate) fn unanswered_missing(other: &OtherVendor) -> (String, String, String) {
    match other {
        OtherVendor::None => (
            "no other vendor's runtime is set up".to_owned(),
            "沒有設定其他廠商的執行環境".to_owned(),
            "wefton login <name>".to_owned(),
        ),
        OtherVendor::Covered(vendors) => {
            let list = vendors.join(", ");
            (
                format!(
                    "every vendor set up here ({list}) already wrote on this task, so no other vendor can review it independently"
                ),
                format!("在此設定的每家廠商（{list}）都已參與此任務，因此沒有其他廠商能獨立審查"),
                "wefton login <name>".to_owned(),
            )
        }
        OtherVendor::SignedOut(runtime) => {
            let login = wefton_contracts::runtime_list::aliases::login_command(runtime)
                .map_or_else(|| "wefton login <name>".to_owned(), str::to_string);
            (
                format!("{runtime} is signed out"),
                format!("{runtime} 已登出"),
                login,
            )
        }
        OtherVendor::Works => (
            "no seat of another vendor exists yet".to_owned(),
            "尚無另一家廠商的席位".to_owned(),
            "wefton login <name>".to_owned(),
        ),
    }
}

/// The command that would let the author's vendor review after all.
fn allow_command(task: &str, reviewer: &str) -> String {
    wefton_foundation::next_command::PrintedCommand::wefton(&["review", "assign"])
        .arg(task)
        .flag("reviewer", reviewer)
        .arg("--override-diversity")
        .to_string()
}

/// A tell of the one choice, as the wait refusal the assignment
/// returns: the question, the seat command, or the hold, with the
/// commands that together lead to a started review. Same wait reason
/// throughout, so the wish stays, the leader is told once, and the
/// runner retries.
#[allow(clippy::too_many_arguments)]
fn wait_for_choice(
    coordinator: &ReviewCoordinator,
    store: &dyn StorePort,
    project: &str,
    task: &StoredRecord,
    policy: &PolicyReview,
    authors: &[StoredRecord],
    actor: &str,
    reviewer: &str,
    kind: TellKind,
    vendor: &str,
) -> Result<WeftonError, WeftonError> {
    let other = other_vendor(coordinator, policy, authors)?;
    match kind {
        TellKind::Question => wait_for_answer(task, actor, &other),
        TellKind::Held => wait_held(task, actor, &other),
        TellKind::Seat => {
            let leader = coordinator.agents.current_leader(project)?;
            let answerer = leader
                .as_deref()
                .map(|id| format!("agent:{id}"))
                .unwrap_or_else(|| actor.to_owned());
            let stored = coordinator
                .state
                .store()
                .get("projects", project)?
                .and_then(|row| row.fields.get("policy").cloned());
            let tell = TellCtx {
                coordinator,
                store,
                project,
                task,
                policy,
                authors,
                other: &other,
                answer: StoredAnswer::of_diversity(wefton_feature_ports::launch_judge::diversity(
                    stored.as_ref(),
                )),
                answerer: &answerer,
                reviewer: Some(reviewer),
            };
            let said = if let Some(step) = review_steps(coordinator, project)?.get(&task.id) {
                let mut text = wefton_feature_ports::task_wait::unassigned_statement(
                    &task.id,
                    project,
                    Some(&answerer),
                    Some(step),
                    Some(task),
                )
                .0;
                if tell.answer == StoredAnswer::Unanswered
                    && store
                        .get("agents", reviewer)?
                        .is_some_and(|seat| string(&seat.fields, "status") == Some("IDLE"))
                {
                    let allow = allow_command(&task.id, reviewer);
                    text.push_str(&format!(". To allow the same vendor now run `{allow}` / 若現在就允許同廠商，執行 `{allow}`"));
                }
                text
            } else {
                tell.tell_text(TellKind::Seat, vendor, Some(reviewer))?
            };
            let mut wait =
                err_with_reason(ErrorCode::Conflict, &said, "review_waits_for_other_vendor");
            wait.details
                .insert("waitingForSeat".into(), JsonValue::Bool(true));
            Ok(wait)
        }
        TellKind::Waiting | TellKind::Assigned => {
            unreachable!("waiting and assigned notices are not tells")
        }
    }
}

/// No other vendor can review and the vendor question is unanswered:
/// nothing is assigned; the review waits for the answer (or another
/// vendor). Same wait reason as a missing seat, so `keep_seat_wait`
/// keeps the wish, the leader is told once, and the runner retries.
pub(crate) fn wait_for_answer(
    task: &StoredRecord,
    actor: &str,
    other: &OtherVendor,
) -> Result<WeftonError, WeftonError> {
    let project = string(&task.fields, "projectId").unwrap_or_default();
    let (missing_en, missing_zh, login) = unanswered_missing(other);
    let said = wefton_feature_ports::launch_judge::same_vendor_question(
        &missing_en,
        &missing_zh,
        project,
        actor,
        &login,
    );
    Ok(err_with_reason(
        ErrorCode::Conflict,
        &format!("{said}; nothing was sent / 未送出任何審查"),
        "review_waits_for_other_vendor",
    ))
}

/// The vendor question was answered no: the review is held with its
/// reason. Same wait reason as a missing seat, so the wish stays, the
/// leader is told once, and the runner starts the review by itself
/// when another vendor can review.
fn wait_held(
    task: &StoredRecord,
    actor: &str,
    other: &OtherVendor,
) -> Result<WeftonError, WeftonError> {
    let project = string(&task.fields, "projectId").unwrap_or_default();
    let (missing_en, missing_zh, _) = unanswered_missing(other);
    let said = wefton_feature_ports::launch_judge::same_vendor_held(
        &missing_en,
        &missing_zh,
        project,
        actor,
    );
    Ok(err_with_reason(
        ErrorCode::Conflict,
        &format!("{said}; nothing was sent / 未送出任何審查"),
        "review_waits_for_other_vendor",
    ))
}

/// The facts of a reviewer choice for this task, read fresh at every
/// try: the vendors that can work now, the candidate reviewer seats,
/// the authors, the stored answer. Retired, signed-out and conflicted
/// seats never reach the function; a community seat reaches it with an
/// unknown vendor, and an author's own seat reaches it and is excluded
/// there. No clock: `since` on the wish only paces failed starts,
/// never this decision.
pub(crate) fn choice_facts(
    coordinator: &ReviewCoordinator,
    project: &str,
    task: &StoredRecord,
    wished: Option<String>,
) -> Result<ReviewFacts, WeftonError> {
    let inventory = choice_inventory(coordinator, project, false)?;
    task_facts(coordinator, project, task, wished, &inventory)
}

struct ChoiceInventory {
    working: Vec<Vendor>,
    launches: Vec<(Vendor, String, Option<String>)>,
    reviewers: Vec<(StoredRecord, bool)>,
    answer: StoredAnswer,
}

// Read the project once per screen. Holds exclude a prospective launch
// from advice but remain visible to the assignment rules for seated agents.
fn choice_inventory(
    coordinator: &ReviewCoordinator,
    project: &str,
    suggest: bool,
) -> Result<ChoiceInventory, WeftonError> {
    use wefton_state_ports::store::Bounded;
    let store = coordinator.state.project_store(project)?;
    let held = held_seats(coordinator, project)?;
    let mut launches = Vec::new();
    let spawn = coordinator.models.spawn_model_policy()?;
    let mut working: Vec<Vendor> = Vec::new();
    for entry in coordinator
        ._plugins
        .manifest_inventory()?
        .into_iter()
        .filter(|entry| entry.state == wefton_contracts::proto_vocab::PluginState::Ready)
        .filter(|entry| !entry.id.starts_with("unverified."))
    {
        let plan = wefton_feature_ports::launch_judge::reviewer_plan(&spawn, &entry.id);
        let vendor = plan.vendor();
        if vendor.is_unknown() || signed_out(coordinator, &entry.id) {
            continue;
        }
        if suggest && plan.offered(&spawn) {
            let mut fields = Fields::from([("runtimePluginId".into(), text(&entry.id))]);
            if let Some(model) = &plan.model {
                fields.insert("modelId".into(), text(model));
            }
            if !held(&StoredRecord {
                id: String::new(),
                version: 0,
                fields,
            }) {
                let model = pinned_seat_model(&entry.id, &plan, &vendor);
                launches.push((vendor.clone(), entry.id.clone(), model));
            }
        }
        if working.iter().all(|seen| Vendor::differs(seen, &vendor)) {
            working.push(vendor);
        }
    }

    let Bounded::Complete(rows) = store.list_bounded(
        "agents",
        &|row| {
            string(&row.fields, "projectId") == Some(project)
                && string(&row.fields, "role") == Some("reviewer")
                && string(&row.fields, "status") != Some("RETIRED")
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
    let reviewers = rows
        .into_iter()
        .filter(|row| {
            !signed_out(
                coordinator,
                string(&row.fields, "runtimePluginId").unwrap_or(""),
            )
        })
        .map(|row| {
            let on_hold = held(&row);
            (row, on_hold)
        })
        .collect();
    let stored = coordinator
        .state
        .store()
        .get("projects", project)?
        .and_then(|row| row.fields.get("policy").cloned());
    Ok(ChoiceInventory {
        working,
        launches,
        reviewers,
        answer: StoredAnswer::of_diversity(wefton_feature_ports::launch_judge::diversity(
            stored.as_ref(),
        )),
    })
}

fn task_facts(
    coordinator: &ReviewCoordinator,
    project: &str,
    task: &StoredRecord,
    wished: Option<String>,
    inventory: &ChoiceInventory,
) -> Result<ReviewFacts, WeftonError> {
    let store = coordinator.state.project_store(project)?;
    let worker = worker(store, project, task)?;
    let authors = authors(store, &worker, task)?;
    let settings = policy(coordinator.state.as_ref(), project)?;
    let review = PolicyReview::new(coordinator.models.as_ref(), &settings)?
        .with_work(store, &worker, &task.id)?;
    let original = repair_reviewer(coordinator, store, task)?;
    let correction = wefton_feature_ports::review_freshness::repair_followup(&task.fields);
    let mut seats = Vec::new();
    for (row, held) in &inventory.reviewers {
        if !super::eligibility::independent(task, &row.id)
            || original.as_ref().is_some_and(|seat| seat.id != row.id)
            || (correction
                && (string(&row.fields, "status") == Some("FAILED")
                    || row.fields.get("paused") == Some(&JsonValue::Bool(true))
                    || row.fields.get("revoked") == Some(&JsonValue::Bool(true))))
        {
            continue;
        }
        let idle = string(&row.fields, "status") == Some("IDLE");
        let held = *held;
        seats.push(ChoiceSeat {
            id: row.id.clone(),
            vendor: review.vendor(row),
            model: review.model(row).unwrap_or_default(),
            state: if idle && !held {
                ChoiceSeatState::Free
            } else if held {
                ChoiceSeatState::Held
            } else {
                ChoiceSeatState::Busy
            },
        });
    }
    Ok(ReviewFacts {
        working_vendors: inventory.working.clone(),
        seats,
        author_vendors: authors.iter().map(|row| review.vendor(row)).collect(),
        author_seats: authors.iter().map(|row| row.id.clone()).collect(),
        author_models: authors.iter().filter_map(|row| review.model(row)).collect(),
        answer: inventory.answer,
        wished,
    })
}

/// Ask the one review-vendor decision for this task: facts fresh, one call.
pub(crate) fn choose_reviewer(
    coordinator: &ReviewCoordinator,
    task_id: &str,
) -> Result<ReviewDecision, WeftonError> {
    let (project, task) = scope(coordinator, task_id)?;
    Ok(wefton_review_rules::review_choice::review_choice(
        &choice_facts(coordinator, &project, &task, None)?,
    ))
}

/// Ask it for an explicit exact reviewer: a person or leader's wish
/// goes first on line 1 when it qualifies.
pub(crate) fn choose_reviewer_for(
    coordinator: &ReviewCoordinator,
    task_id: &str,
    reviewer: &str,
    actor: &str,
) -> Result<ReviewDecision, WeftonError> {
    let (project, task) = scope(coordinator, task_id)?;
    let wished = may_allow_same_vendor(coordinator, &project, actor)?.then(|| reviewer.to_owned());
    Ok(wefton_review_rules::review_choice::review_choice(
        &choice_facts(coordinator, &project, &task, wished)?,
    ))
}

pub(super) fn choose_dispatch_reviewer(
    coordinator: &ReviewCoordinator,
    task_id: &str,
    actor: &str,
    claimed: Option<&str>,
    override_diversity: bool,
) -> Result<ReviewDecision, WeftonError> {
    let (project, task) = scope(coordinator, task_id)?;
    let mut facts = choice_facts(coordinator, &project, &task, None)?;
    if override_diversity {
        require_override_authority(coordinator, &project, actor)?;
        facts.answer = StoredAnswer::Off;
    }
    // A claim identifies an earlier attempt, but cannot excuse a seat that
    // has since become unavailable or ineligible.
    let decision = wefton_review_rules::review_choice::review_choice(&facts);
    if let Some(claimed) = claimed
        && let ReviewChoice::Assign { seat, .. } = &decision.choice
        && seat != claimed
    {
        facts.seats.retain(|seat| seat.id == claimed);
        let retry = wefton_review_rules::review_choice::review_choice(&facts);
        if matches!(retry.choice, ReviewChoice::Assign { .. }) {
            return Ok(retry);
        }
    }
    Ok(decision)
}

/// Pin the model only where the runtime alone cannot name its maker.
/// Single-vendor seats accept a caller's model.
fn pinned_seat_model(
    runtime: &str,
    plan: &wefton_feature_ports::launch_judge::LaunchPlan,
    vendor: &Vendor,
) -> Option<String> {
    let runtime_vendor =
        wefton_contracts::runtime_list::vendor::vendor_of_runtime_model(runtime, "");
    plan.model
        .clone()
        .filter(|_| runtime_vendor.is_unknown() || Vendor::differs(&runtime_vendor, vendor))
}

/// A runtime of a working vendor for the seat command: the first by id
/// among the ready, signed-in runtimes of that vendor.
fn tell_runtime_for(
    coordinator: &ReviewCoordinator,
    vendor: &Vendor,
) -> Result<Option<String>, WeftonError> {
    let spawn = coordinator.models.spawn_model_policy()?;
    let mut runtimes: Vec<String> = coordinator
        ._plugins
        .manifest_inventory()?
        .into_iter()
        .filter(|entry| entry.state == wefton_contracts::proto_vocab::PluginState::Ready)
        .filter(|entry| !entry.id.starts_with("unverified."))
        .filter(|entry| !signed_out(coordinator, &entry.id))
        .filter(|entry| {
            let maker =
                wefton_feature_ports::launch_judge::reviewer_plan(&spawn, &entry.id).vendor();
            !maker.is_unknown() && !Vendor::differs(vendor, &maker)
        })
        .map(|entry| entry.id)
        .collect();
    runtimes.sort();
    Ok(runtimes.into_iter().next())
}

fn human(actor: &str) -> bool {
    actor
        .strip_prefix("human:")
        .is_some_and(|name| !name.trim().is_empty())
}

/// Whether the actor passes without knowing any scope: only a person does.
pub(crate) fn is_person(actor: &str) -> bool {
    wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
        actor,
        leader_id: None,
    })
}

/// Who may allow a reviewer of the author's vendor: a person or the
/// project's current leader (the live lease holder).
fn may_allow_same_vendor(
    coordinator: &ReviewCoordinator,
    project: &str,
    actor: &str,
) -> Result<bool, WeftonError> {
    check_leader(actor, || coordinator.agents.current_leader(project))
}

fn check_leader(
    actor: &str,
    read: impl FnOnce() -> Result<Option<String>, WeftonError>,
) -> Result<bool, WeftonError> {
    if human(actor) {
        return Ok(true);
    }
    let Some(id) = actor.strip_prefix("agent:") else {
        return Ok(false);
    };
    Ok(read()?.as_deref() == Some(id))
}

pub(crate) fn override_refused() -> WeftonError {
    err_with_reason(
        ErrorCode::Forbidden,
        "only a person or the project leader may override review diversity / 只有使用者或專案 leader 可以覆寫審查多樣性",
        "leader_required",
    )
}

/// Who may override review diversity: the top authority of the task's
/// project (the live lease holder, or a person). A former holder whose
/// lease ran out renews it (`leader_lease_expired`); a released or taken
/// seat is refused as a stranger.
pub(crate) fn require_override_authority(
    coordinator: &ReviewCoordinator,
    project: &str,
    actor: &str,
) -> Result<(), WeftonError> {
    if may_allow_same_vendor(coordinator, project, actor)? {
        return Ok(());
    }
    let row = coordinator
        .state
        .project_store(project)?
        .get("leases", project)?;
    if let Some(id) = wefton_policy_rules::rbac::agent_id_of(actor)
        && let Some(row) = row
    {
        let now_text = wefton_agents::lease_store::lease_time_text(coordinator.clock.now());
        let field = |key: &str| match row.fields.get(key) {
            Some(JsonValue::String(value)) => Some(value.as_str()),
            _ => None,
        };
        if field("leaderId") == Some(id.as_str())
            && field("expiresAt").is_some_and(|expires| expires <= now_text.as_str())
        {
            return Err(err_with_reason(
                ErrorCode::Forbidden,
                &format!(
                    "only the project leader with a live lease may override review diversity; the lease for {actor} has expired: renew it with `{renew}` (the holder itself may renew), or act as the person who runs the program",
                    renew = wefton_foundation::next_command::PrintedCommand::wefton(&[
                        "leader", "renew",
                    ])
                    .flag("agent", actor),
                ),
                "leader_lease_expired",
            ));
        }
    }
    Err(override_refused())
}
fn dispatcher_authorized(task: &StoredRecord, row: &StoredRecord, project: &str, id: &str) -> bool {
    row.id == id
        && string(&task.fields, "dispatchedBy") == Some(id)
        && string(&row.fields, "projectId") == Some(project)
        && string(&row.fields, "role") == Some("dispatcher")
        && string(&row.fields, "status").is_some_and(|status| status != "RETIRED")
}
fn sender(
    coordinator: &ReviewCoordinator,
    project: &str,
    store: &dyn StorePort,
    actor: &str,
    task: &StoredRecord,
) -> Result<StoredRecord, WeftonError> {
    if let Some(id) = actor.strip_prefix("agent:")
        && let Some(row) = store.get("agents", id)?
        && dispatcher_authorized(task, &row, project, id)
    {
        return Ok(row);
    }
    let live = coordinator.agents.current_leader(project)?;
    if !human(actor) && (live.is_none() || actor.strip_prefix("agent:") != live.as_deref()) {
        // At a spent round budget the refusal names the same way on
        // `task show` and the owner notice name: the worker learns what
        // to ask the leader for instead of circling.
        let mut message =
            String::from("only a human or the current project leader may assign a review");
        if let Ok(Some((used, limit))) =
            crate::review::loop_sync::spent_round_budget(store, &task.id)
        {
            let leader = live
                .as_deref()
                .map(|id| format!("agent:{id}"))
                .unwrap_or_else(|| "human:<name>".to_string());
            message.push_str(&format!(
                ". {}",
                crate::review::loop_sync::leader_round_step(
                    store,
                    &task.id,
                    project,
                    &leader,
                    string(&task.fields, "reviewerAgentId"),
                    used,
                    limit,
                )?
            ));
        }
        return Err(err_with_reason(
            ErrorCode::Forbidden,
            &message,
            "not_project_leader",
        ));
    }
    if let Some(id) = live
        && let Some(row) = store.get("agents", &id)?
        && leader(&row, project)
    {
        return Ok(row);
    }

    if human(actor) {
        let mut registered = store.list("agents", &|row| leader(row, project))?;
        if registered.len() == 1 {
            return Ok(registered.remove(0));
        }
    }
    Err(err_with_reason(
        ErrorCode::NotFound,
        "review request requires an unambiguous leader sender",
        "request_sender_unavailable",
    ))
}
fn leader(row: &StoredRecord, project: &str) -> bool {
    string(&row.fields, "projectId") == Some(project)
        && string(&row.fields, "role") == Some("leader")
        && string(&row.fields, "status").is_some_and(|status| status != "RETIRED")
}

pub(crate) fn selection(row: &StoredRecord, key: &str) -> Option<String> {
    let field = if key == "model" { "modelId" } else { key };
    string(&row.fields, field).map(str::to_owned)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Independence {
    Cross,
    Same,
    Unknown,
}

impl Independence {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Cross => "cross_vendor",
            Self::Same => "same_vendor",
            Self::Unknown => "unknown_vendor",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiversityMode {
    Require,
    Prefer,
    Keep,
}

impl DiversityMode {
    fn of(policy: &Fields) -> Self {
        // Another vendor is the default: an unset or automatic policy
        // prefers a cross-vendor reviewer, like an explicit prefer.
        match string(policy, "diversity") {
            Some("require") => Self::Require,
            Some("prefer") | None | Some("auto") => Self::Prefer,
            _ => Self::Keep,
        }
    }
}

/// Task context for the diversity refusal message: the commands
/// that fix the refusal name the task and the project.
pub(crate) struct RefusalContext<'a> {
    pub task_id: &'a str,
    pub project: &'a str,
}

/// The diversity refusal message. When an unknown vendor blocks the
/// review, the message names the agent, says that its vendor is not
/// known, and gives the command that sets a model or picks another
/// reviewer.
fn refusal_message(
    policy: &PolicyReview,
    author: &StoredRecord,
    reviewer: &StoredRecord,
    independence: Independence,
    context: Option<RefusalContext<'_>>,
) -> String {
    const BASE: &str = "review diversity requirement is unmet";
    // Waiting for another vendor's seat helps unless the worker is the
    // one whose vendor is not known.
    const WAITS: &str = "review diversity requirement is unmet; assign without --reviewer: wefton then waits for a seat of another vendor and starts the review by itself / 不指定 --reviewer 再指派一次：wefton 會等另一家廠商的席位並自動開始審查";
    if independence != Independence::Unknown {
        return WAITS.into();
    }
    // While the worker is unknown no reviewer helps, so only the worker
    // is named then.
    let (row, author) = if policy.vendor(author).is_unknown() {
        (author, true)
    } else if policy.vendor(reviewer).is_unknown() {
        (reviewer, false)
    } else {
        return BASE.into();
    };
    let model = policy.model(row).unwrap_or_else(|| "unset".into());
    let (en, zh) = advice(
        &Unknown {
            author,
            agent: &row.id,
            runtime: string(&row.fields, "runtimePluginId").unwrap_or("unset"),
            model: &model,
            set_model: !(author && judged_by_run(policy.judged(row))),
        },
        context.as_ref().map(|c| c.task_id),
        context.as_ref().map_or("<project>", |c| c.project),
    );
    format!("{BASE}: {en} / 審查多樣性要求未滿足：{zh}")
}

pub(crate) struct PolicyReview {
    catalog: Vec<SpawnCatalogEntry>,
    mode: DiversityMode,
    /// The stored vendor answer (yes/no/unanswered/off).
    pub(crate) answer: StoredAnswer,
    /// The authors' records with the models their work was done with.
    worked: Vec<StoredRecord>,
}
impl PolicyReview {
    pub(crate) fn new(models: &dyn ModelService, policy: &Fields) -> Result<Self, WeftonError> {
        let catalog = models.spawn_model_policy()?.catalog;
        Ok(Self {
            catalog,
            mode: DiversityMode::of(policy),
            answer: StoredAnswer::of_diversity(string(policy, "diversity")),
            worked: Vec::new(),
        })
    }

    /// Judges everyone who wrote the task's work by the model that work
    /// was done with.
    pub(crate) fn with_work(
        mut self,
        store: &dyn StorePort,
        author: &StoredRecord,
        task_id: &str,
    ) -> Result<Self, WeftonError> {
        let rows = match store.get("tasks", task_id)? {
            Some(task) => authors(store, author, &task)?,
            None => vec![author.clone()],
        };
        self.worked = rows
            .into_iter()
            .map(|row| wefton_feature_ports::launch_judge::as_worked(store, row, Some(task_id)))
            .collect::<Result<_, _>>()?;
        Ok(self)
    }

    pub(crate) fn judged<'a>(&'a self, row: &'a StoredRecord) -> &'a StoredRecord {
        self.worked
            .iter()
            .find(|worked| worked.id == row.id)
            .unwrap_or(row)
    }

    pub(crate) fn model(&self, row: &StoredRecord) -> Option<String> {
        let row = self.judged(row);
        wefton_feature_ports::launch_judge::reviewed_model(&self.catalog, row)
    }

    pub(crate) fn vendor(&self, row: &StoredRecord) -> Vendor {
        wefton_feature_ports::launch_judge::reviewed_vendor(&self.catalog, self.judged(row))
    }

    /// The author the reviewer is closest to: one of its own vendor, else
    /// one not proven to be of another, else the assignee.
    pub(crate) fn closest_author<'a>(
        &self,
        authors: &'a [StoredRecord],
        reviewer: &StoredRecord,
    ) -> &'a StoredRecord {
        authors
            .iter()
            .find(|author| self.classify(author, reviewer) == Independence::Same)
            .or_else(|| {
                authors
                    .iter()
                    .find(|author| self.classify(author, reviewer) != Independence::Cross)
            })
            .unwrap_or(&authors[0])
    }

    /// Another vendor than every author's.
    fn cross_of_all(&self, authors: &[StoredRecord], reviewer: &StoredRecord) -> bool {
        authors
            .iter()
            .all(|author| self.classify(author, reviewer) == Independence::Cross)
    }

    fn classify(&self, author: &StoredRecord, reviewer: &StoredRecord) -> Independence {
        let author = self.vendor(author);
        let reviewer = self.vendor(reviewer);
        if Vendor::differs(&author, &reviewer) {
            Independence::Cross
        } else if author.is_unknown() || reviewer.is_unknown() {
            Independence::Unknown
        } else {
            Independence::Same
        }
    }

    #[cfg(test)]
    fn independence(
        &self,
        author: &StoredRecord,
        reviewer: &StoredRecord,
    ) -> Result<Independence, WeftonError> {
        self.independence_with_override(author, reviewer, false, None)
            .map(|(independence, _)| independence)
    }

    pub(crate) fn independence_with_override(
        &self,
        author: &StoredRecord,
        reviewer: &StoredRecord,
        human_override: bool,
        context: Option<RefusalContext<'_>>,
    ) -> Result<(Independence, bool), WeftonError> {
        let independence = self.classify(author, reviewer);
        let refused = self.mode == DiversityMode::Require && independence != Independence::Cross;
        if refused && !human_override {
            return Err(err_with_reason(
                ErrorCode::Forbidden,
                &refusal_message(self, author, reviewer, independence, context),
                "review_diversity_unmet",
            ));
        }
        // The flag is recorded whenever it kept a same-vendor reviewer:
        // bypassing require, or suppressing substitution.
        Ok((
            independence,
            human_override && independence != Independence::Cross,
        ))
    }

    /// The seat to use instead of `requested` when that one shares a
    /// vendor with an author or cannot be started: a free seat of another
    /// vendor, else one that is busy or held, where the review waits and
    /// starts by itself.
    /// Reviewer seats of another vendor than the worker's: (set up,
    /// idle). Community seats have no trusted vendor and never count.
    pub(crate) fn cross_vendor_seats(
        &self,
        seats: impl IntoIterator<Item = StoredRecord>,
        worker: &StoredRecord,
    ) -> (usize, usize) {
        let maker = self.vendor(worker);
        let mut set_up = 0;
        let mut idle = 0;
        for seat in seats {
            let community = string(&seat.fields, "runtimePluginId")
                .is_some_and(|r| r.starts_with("unverified."));
            if !community && Vendor::differs(&maker, &self.vendor(&seat)) {
                set_up += 1;
                if string(&seat.fields, "status") == Some("IDLE") {
                    idle += 1;
                }
            }
        }
        (set_up, idle)
    }

    fn fresh_conversation(
        &self,
        author: &StoredRecord,
        reviewer: &StoredRecord,
        independence: Independence,
    ) -> bool {
        independence != Independence::Cross
            && match (self.model(author), self.model(reviewer)) {
                (Some(author), Some(reviewer)) => author == reviewer,
                _ => true,
            }
    }
    pub(crate) fn warning(
        &self,
        author: &StoredRecord,
        reviewer: &StoredRecord,
    ) -> Option<EffortWarning> {
        let choice = |row: &StoredRecord| {
            let catalog =
                wefton_feature_ports::launch_judge::reviewed_catalog_entry(&self.catalog, row);
            EffortChoice {
                effort: selection(row, "effort"),
                levels: catalog.map(|entry| entry.efforts.clone()),
                supported: catalog.map(|entry| !entry.efforts.is_empty()),
            }
        };
        let runtime = string(&reviewer.fields, "runtimePluginId")
            .map(wefton_contracts::runtime_list::aliases::canonical_runtime_id);
        let effort_in_model = runtime.as_deref().is_some_and(|runtime| {
            wefton_contracts::runtime_start::record(runtime)
                .is_some_and(|record| record["model_setting_suffixes"].is_array())
        });
        let reviewer = choice(reviewer);
        // An unresolved comparison does not imply a missing separate effort
        // when the reviewer is configured or the model itself selects it.
        wefton_review_rules::review_policy::effort_warning(Some(&choice(author)), Some(&reviewer))
            .filter(|warning| {
                *warning != EffortWarning::Unresolved
                    || (reviewer.effort.is_none() && !effort_in_model)
            })
    }
}
/// Why a same-vendor assignment could not use another vendor: no
/// seat set up, none idle, or the policy keeps the requested
/// reviewer although a cross-vendor seat is idle.
fn vendor_fallback_breakdown(
    store: &dyn StorePort,
    project: &str,
    worker: &StoredRecord,
    policy: &PolicyReview,
    reviewer: &StoredRecord,
) -> Result<String, WeftonError> {
    let seats = store.list("agents", &|row| {
        row.id != worker.id
            && string(&row.fields, "projectId") == Some(project)
            && string(&row.fields, "role") == Some("reviewer")
            && string(&row.fields, "status").is_some_and(|status| status != "RETIRED")
    })?;
    let (set_up, idle) = policy.cross_vendor_seats(seats, worker);
    if idle > 0 {
        return Ok(format!(
            "a reviewer of another vendor is idle, but the review diversity policy keeps the requested reviewer; assigned same-vendor {} / 有閒置的其他廠商審查員，但審查多樣性政策保留指定的審查員；已指派同廠商審查員 {}",
            reviewer.id, reviewer.id
        ));
    }
    if set_up == 0 {
        return Ok(format!(
            "no reviewer seat of another vendor is set up; assigned same-vendor {} / 未設定其他廠商的審查席位；已指派同廠商審查員 {}",
            reviewer.id, reviewer.id
        ));
    }
    Ok(format!(
        "no reviewer seat of another vendor is idle ({set_up} set up); assigned same-vendor {} / 其他廠商的審查席位皆非閒置（已設定 {set_up} 個）；已指派同廠商審查員 {}",
        reviewer.id, reviewer.id
    ))
}

pub(crate) fn warning_name(warning: &EffortWarning) -> &'static str {
    match warning {
        EffortWarning::Equal => "equal_effort",
        EffortWarning::Lower => "lower_effort",
        EffortWarning::Unresolved => "unresolved_effort",
    }
}
pub(crate) fn obligation(
    actor: &str,
    action: &str,
    project: &str,
    task: &str,
    reference: &str,
    mut data: Fields,
) -> Result<AuditObligation, WeftonError> {
    let identity = format!("{action}:{reference}");
    let key = format!(
        "audit.obligation/{}",
        identity
            .bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    data.insert("outboxKey".into(), text(&key));
    data.insert("projectId".into(), text(project));
    data.insert("taskId".into(), text(task));
    let scope = JsonValue::Object(
        [
            ("projectId".into(), text(project)),
            ("taskId".into(), text(task)),
        ]
        .into(),
    );
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        action,
        &scope,
        &JsonValue::Null,
        &JsonValue::Object(data),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    Ok(AuditObligation {
        key,
        after_seq: 0,
        event,
    })
}
pub(crate) fn replace(task: StoredRecord) -> AuditedChange {
    AuditedChange::Replace {
        collection: "tasks".into(),
        record: task,
    }
}

pub(crate) fn copy_value(copy: &ReviewCopy) -> JsonValue {
    let path = |value: &Path| text(&value.to_string_lossy());
    let identity = |value: &wefton_state_ports::filesystem::EntryIdentity| {
        text(&format!("{}:{}", value.device, value.inode))
    };
    let directories = copy
        .isolation
        .directories
        .iter()
        .map(|dir| {
            JsonValue::Object(
                [
                    ("path".into(), path(&dir.path)),
                    ("identity".into(), identity(&dir.identity)),
                ]
                .into(),
            )
        })
        .collect();
    let mount = copy
        .isolation
        .mount
        .as_ref()
        .map_or(JsonValue::Null, |mount| {
            JsonValue::Object(
                [
                    ("device".into(), text(&mount.device)),
                    ("path".into(), text(&mount.path)),
                ]
                .into(),
            )
        });
    let isolation = JsonValue::Object(
        [
            ("directories".into(), JsonValue::Array(directories)),
            ("source".into(), path(&copy.isolation.source)),
            (
                "sourceIdentity".into(),
                identity(&copy.isolation.source_identity),
            ),
            ("mount".into(), mount),
        ]
        .into(),
    );
    JsonValue::Object(
        [
            ("dir".into(), path(&copy.dir)),
            ("tmpDir".into(), path(&copy.tmp_dir)),
            ("rootDir".into(), path(&copy.root_dir)),
            ("isolation".into(), isolation),
            ("copiedBytes".into(), number(copy.copied_bytes)),
            ("reportRevision".into(), number(copy.report_revision)),
            ("reviewerAgentId".into(), text(&copy.reviewer_agent_id)),
            (
                "leftOutLinks".into(),
                JsonValue::Array(copy.left_out.iter().map(|item| text(item)).collect()),
            ),
            (
                "skippedSymlinks".into(),
                JsonValue::Array(
                    copy.skipped_symlinks
                        .iter()
                        .map(|item| text(item))
                        .collect(),
                ),
            ),
        ]
        .into(),
    )
}

pub(crate) fn worker_worktree(fields: &Fields) -> Option<&Path> {
    ["worktree", "worktreePath"].into_iter().find_map(|key| {
        let dir = Path::new(string(fields, key)?);
        dir.is_absolute().then_some(dir)
    })
}

struct CopySnapshot<'a> {
    tip: &'a str,
    request_id: &'a str,
    prior_request: Option<&'a str>,
    prior_copy: Option<&'a JsonValue>,
    instructions: &'a AssignmentInstructions,
}

fn ensure_copy(
    coordinator: &ReviewCoordinator,
    copies: &ReviewCopies,
    current: &StoredRecord,
    worker: &StoredRecord,
    reviewer: &str,
    policy: &Fields,
    snapshot: CopySnapshot<'_>,
) -> Result<(ReviewCopy, bool, Option<ReviewCopy>), WeftonError> {
    let mut replaced = None;
    let revision = unsigned(&current.fields, "reportRevision").unwrap_or(1);
    if let Some(value) = snapshot.prior_copy.filter(|v| **v != JsonValue::Null) {
        let copy = crate::review_copy::binding::parse_stored_copy(value)?;
        if copy.reviewer_agent_id == reviewer
            && copy.report_revision == revision
            && instruction_files::protected(current)
            && snapshot.prior_request == Some(snapshot.request_id)
        {
            return Ok((copy, false, None));
        }
        let parallel_parts = matches!(
            current.fields.get(crate::review::parts::PARTS_FIELD),
            Some(JsonValue::Object(parts)) if !parts.is_empty()
        );
        // Point B: the old copy is removed only after the new assignment is
        // committed (see the caller); parts that still share it keep it.
        if !parallel_parts {
            replaced = Some(copy);
        }
    }
    let worktree = worker_worktree(&worker.fields).ok_or_else(|| {
        err_with_reason(
            ErrorCode::NotFound,
            "the assignee has no registered worktree",
            "worktree_missing",
        )
    })?;
    let copy = create_copy_at(
        copies,
        &CreateCopyRequest {
            data_dir: coordinator.state.filesystem().bound_data_root()?,
            worktree: worktree.into(),
            task_id: current.id.clone(),
            reviewer_agent_id: reviewer.into(),
            report_revision: revision,
            max_bytes: copy_budget(coordinator.state.as_ref(), current, policy)?,
        },
        Some(snapshot.tip),
        Some(snapshot.request_id),
        &snapshot.instructions.projection,
        snapshot.instructions.base.as_deref(),
    )?;
    Ok((copy, true, replaced))
}

fn copy_obligation(
    project: &str,
    task: &str,
    copy: &ReviewCopy,
) -> Result<AuditObligation, WeftonError> {
    obligation(
        "system:wefton",
        "review.copy_created",
        project,
        task,
        &copy.root_dir.to_string_lossy(),
        [
            ("reviewerAgentId".into(), text(&copy.reviewer_agent_id)),
            ("reportRevision".into(), number(copy.report_revision)),
            ("copyDir".into(), text(&copy.dir.to_string_lossy())),
        ]
        .into(),
    )
}

fn commit_copy(
    store: &dyn StorePort,
    copies: &ReviewCopies,
    copy: &ReviewCopy,
    created: bool,
    task: StoredRecord,
    audit: &[AuditObligation],
    rotation: Option<StoredRecord>,
) -> Result<(), WeftonError> {
    let mut changes = vec![replace(task)];
    if let Some(record) = rotation {
        changes.push(AuditedChange::Replace {
            collection: "review-rotation-pending".into(),
            record,
        });
    }
    if let Err(error) = store.commit_audited_at_head(&changes, audit) {
        if created {
            remove_review_copy(copies, copy, CopyRemovalReason::Failure)?;
        }
        return Err(error);
    }
    Ok(())
}

fn owner_close_command(task_id: &str, state: Option<&str>) -> String {
    let base =
        wefton_foundation::next_command::PrintedCommand::wefton(&["task", "close"]).arg(task_id);
    match state {
        Some("ASSIGNED" | "IN_PROGRESS") => base
            .arg("--force")
            .flag_raw("actor", "human:<name>")
            .to_string(),
        // A REPORTED close-as-done needs a fresh PASS or an explicit waiver,
        // so the owner command carries --waive-review.
        Some("REPORTED") => base
            .flag_raw("actor", "human:<name>")
            .flag_raw("waive-review", "<reason>")
            .to_string(),
        _ => base.flag_raw("actor", "human:<name>").to_string(),
    }
}

struct AssignmentPart<'a> {
    part: &'a str,
    area: &'a str,
    files: &'a [String],
    lines: u64,
    revision: u64,
}

#[path = "assign_request.rs"]
mod assign_request;
use assign_request::assign_inner;
pub(crate) use assign_request::finish_projection;
pub(super) use assign_request::{assign, assign_refused_for_current_state};
#[path = "assign_partition.rs"]
mod assign_partition;
#[cfg(test)]
use assign_partition::partition_output;
pub(super) use assign_partition::{assign_partitioned, partition_scope};
#[path = "assignment_output.rs"]
mod results;
pub(super) use results::*;
#[cfg(test)]
#[path = "assignment_tests.rs"]
mod assignment_tests;

#[path = "start_failure.rs"]
mod start_failure_impl;
pub(crate) use start_failure_impl::copy_budget;
pub(crate) use start_failure_impl::{
    keep_failed_start, keep_failed_start_for, start_failed, tell_failed_start,
};
pub use start_failure_impl::{review_copy_budget, start_retry_seconds};

#[cfg(test)]
mod read_fault_tests {
    use super::*;

    #[test]
    fn read_fault_leader_lookup_is_not_a_denial() {
        let error = WeftonError {
            code: ErrorCode::IoError,
            message: "injected leader read failure".into(),
            details: Default::default(),
        };
        assert!(
            matches!(check_leader("agent:a", || Err(error)), Err(e) if e.code == ErrorCode::IoError)
        );
        assert!(check_leader("human:a", || panic!("human requires no leader read")).unwrap());
        assert!(!check_leader("agent:a", || Ok(None)).unwrap());
    }
}
