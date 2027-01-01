//! A PASS can leave a short-lived invitation for the runner. Only ids cross
//! the two transactions. The ordinary review command publishes the new task,
//! its copy binding, message, outbox, run and seat reservation together.
use super::lifecycle::{
    Fields, PolicyReview, fields, id, number, policy, string, text, unsigned, worker,
};
use super::{AssignRequest, ReviewCoordinator, eligibility, lifecycle, review_command};
use wefton_feature_ports::review_freshness::selected_pass;
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_review_rules::second_look::{Admission, Seat, admit, selected};
use wefton_state_ports::stall_zero_results::epoch_ms;
use wefton_state_ports::store::{
    AuditedChange, Bounded, InsertRecord, StatePorts, StorePort, StoredRecord,
};

const PENDING: &str = "review-sample-pending";
const ACTIVE: &str = "review-sample-active";
const WINDOW_MS: u64 = 15 * 60 * 1000;
const MAX_SEATS: usize = 256;

fn percent(state: &dyn StatePorts, project: &str) -> Result<u8, WeftonError> {
    let row = state.store().get("projects", project)?;
    let settings = wefton_mods::effective_review(
        row.as_ref()
            .and_then(|r| r.fields.get("policy"))
            .unwrap_or(&JsonValue::Null),
    );
    Ok(if settings.mode == "off" {
        0
    } else {
        settings.second_look_percent
    })
}

pub(crate) fn invite(
    state: &dyn StatePorts,
    project: &str,
    task: &StoredRecord,
    review: &str,
    at: std::time::SystemTime,
) -> Result<Option<AuditedChange>, WeftonError> {
    if task.fields.contains_key("second_look_of")
        || task.fields.contains_key("resolutionBatch")
        || string(&task.fields, "reviewAuditOf").is_some()
        || !selected_pass(&task.fields).is_some_and(|pass| {
            string(pass, "id") == Some(review)
                && string(pass, "reviewedOid").is_some()
                && string(pass, "reviewedOid") == string(&task.fields, "tip")
        })
        || selected(&task.id, percent(state, project)?) != Some(true)
    {
        return Ok(None);
    }
    Ok(Some(AuditedChange::Insert {
        collection: PENDING.into(),
        record: InsertRecord {
            id: review.into(),
            fields: [
                ("task".into(), text(&task.id)),
                ("at".into(), number(epoch_ms(at))),
            ]
            .into(),
        },
    }))
}

fn expired(row: &StoredRecord, now: u64) -> bool {
    unsigned(&row.fields, "at").is_none_or(|at| now < at || now - at >= WINDOW_MS)
}

// The independent task has its own time, request and revision. In particular
// never clone the task and then try to strip history, plans, notices or names.
fn packet(source: &StoredRecord, task: &str, review: &str, now: JsonValue) -> InsertRecord {
    let mut data = Fields::new();
    for key in [
        "projectId",
        "creator",
        "assignee",
        "reportedBy",
        "heldBy",
        "ownerEpoch",
        "tier",
        "unitType",
        "taskClass",
        "mod",
        "base",
        "assignedBase",
        "tip",
        "briefScope",
        "checks",
    ] {
        if let Some(value) = source.fields.get(key) {
            data.insert(key.into(), value.clone());
        }
    }
    for key in ["summary", "description", "brief", "acceptanceCriteria"] {
        if let Some(value) = source.fields.get(key) {
            data.insert(key.into(), swap_id(value, &source.id, task));
        }
    }
    if let Some(evidence) = source.fields.get("runnerEvidence").and_then(fields)
        && unsigned(evidence, "reportRevision") == unsigned(&source.fields, "reportRevision")
    {
        data.insert(
            "runnerEvidence".into(),
            JsonValue::Object([("reportRevision".into(), number(1))].into()),
        );
    }
    data.extend([
        ("second_look_of".into(), text(&source.id)),
        ("sampleReview".into(), text(review)),
        ("state".into(), text("REPORTED")),
        ("createdAt".into(), now.clone()),
        ("updatedAt".into(), now.clone()),
        ("reportedAt".into(), now),
        ("reportRevision".into(), number(1)),
        ("reworkRound".into(), number(0)),
    ]);
    InsertRecord {
        id: task.into(),
        fields: data,
    }
}

// Criteria travel as an array of strings; the other copied fields are
// strings. Anything else keeps its value: only text can name the task.
fn swap_id(value: &JsonValue, source: &str, task: &str) -> JsonValue {
    match value {
        JsonValue::String(s) => text(&s.replace(source, task)),
        JsonValue::Array(items) => JsonValue::Array(
            items
                .iter()
                .map(|item| match item {
                    JsonValue::String(s) => text(&s.replace(source, task)),
                    other => other.clone(),
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

fn participated(source: &StoredRecord, seat: &str) -> bool {
    matches!(source.fields.get("reviews"), Some(JsonValue::Array(rows))
        if rows.iter().filter_map(fields).any(|r| string(r,"reviewerAgentId")==Some(seat)))
        || matches!(source.fields.get("reviewParts"), Some(JsonValue::Object(parts))
        if parts.values().filter_map(fields).any(|r| string(r,"reviewer")==Some(seat)))
}

fn choose(
    owner: &ReviewCoordinator,
    store: &dyn StorePort,
    project: &str,
    source: &StoredRecord,
    first: &Fields,
    percent: u8,
) -> Result<Option<String>, WeftonError> {
    let first_id = string(first, "reviewerAgentId").unwrap_or_default();
    let author = worker(store, project, source)?;
    let review = PolicyReview::new(
        owner.models.as_ref(),
        &policy(owner.state.as_ref(), project)?,
    )?
    .with_work(store, &author, &source.id)?;
    let authors = lifecycle::authors(store, &author, source)?;
    let held = lifecycle::held_seats(owner, project)?;
    let Bounded::Complete(rows) = store.list_bounded(
        "agents",
        &|r| {
            string(&r.fields, "projectId") == Some(project)
                && string(&r.fields, "role") == Some("reviewer")
                && string(&r.fields, "status") != Some("RETIRED")
        },
        MAX_SEATS,
        65536,
    )?
    else {
        return Ok(None);
    };
    let active = store.list_page(ACTIVE, "", MAX_SEATS)?;
    // A seat need not have turned BUSY yet when a normal review or
    // question is queued. Never put a measurement ahead of that work.
    let Bounded::Complete(queued) = store.list_bounded(
        "messages",
        &|m| {
            string(&m.fields, "project_id") == Some(project)
                && string(&m.fields, "delivery_state") == Some("QUEUED")
                && matches!(
                    string(&m.fields, "type"),
                    Some("REVIEW_REQUEST" | "QUESTION")
                )
        },
        1024,
        100_000,
    )?
    else {
        return Ok(None);
    };
    let mut free = Vec::new();
    for r in &rows {
        if string(&r.fields, "status") != Some("IDLE")
            || participated(source, &r.id)
            || active.iter().any(|a| a.id == r.id)
            || queued
                .iter()
                .any(|m| string(&m.fields, "to") == Some(&r.id))
            || !eligibility::independent(source, &r.id)
            || ["paused", "revoked"]
                .iter()
                .any(|k| r.fields.get(*k) == Some(&JsonValue::Bool(true)))
            || held(r)
            || lifecycle::signed_out(
                owner,
                string(&r.fields, "runtimePluginId").unwrap_or_default(),
            )
            || review
                .independence_with_override(review.closest_author(&authors, r), r, false, None)
                .is_err()
        {
            continue;
        }
        free.push((
            &r.id,
            review.model(r),
            review.vendor(r).label().map(|v| v.into_string()),
        ));
    }
    let seats: Vec<_> = free
        .iter()
        .map(|(id, model, vendor)| Seat {
            id,
            model: model.as_deref(),
            vendor: vendor.as_deref(),
            free: true,
            on_hold: false,
        })
        .collect();
    // A reviewer can change models or retire between signing and the
    // runner tick. Compare with the signed choice, not today's seat.
    let Some(review_id) = string(first, "id") else {
        return Ok(None);
    };
    let Some(event) = store.get("quality-events", review_id)? else {
        return Ok(None);
    };
    let previous = crate::review::ledger::decode_ledger_event(&event)?;
    if previous.reviewer.identity != first_id || previous.task_id.as_deref() != Some(&source.id) {
        return Ok(None);
    }
    let record = store.get("review-records", review_id)?;
    let model = record
        .as_ref()
        .and_then(|r| string(&r.fields, "reviewerModel"));
    let facts = Admission {
        task_id: &source.id,
        percent,
        review_enabled: percent > 0,
        first_passed: true,
        open_second_looks: active.len(),
        seated_reviewers: rows.len(),
        first_seat: first_id,
        author_seat: &author.id,
        first_model: model,
        first_vendor: previous.reviewer.vendor.as_deref(),
    };
    Ok(admit(&facts, &seats).map(str::to_owned))
}

impl ReviewCoordinator {
    /// A queued measurement is optional even after assignment. A hold, lost
    /// seat or disabled policy must take effect before the next wake.
    pub fn expire_second_looks(&self, project: &str) -> Result<(), WeftonError> {
        let store = self.state.project_store(project)?;
        let now = self.clock.now();
        let rows = store.list_page(ACTIVE, "", MAX_SEATS)?;
        if rows.is_empty() {
            return Ok(());
        }
        let held = lifecycle::held_seats(self, project)?;
        let off = percent(self.state.as_ref(), project)? == 0;
        for row in rows {
            let Some(task) = string(&row.fields, "task") else {
                continue;
            };
            let seat = store.get("agents", &row.id)?;
            if off
                || expired(&row, epoch_ms(now))
                || seat.as_ref().is_none_or(|r| {
                    held(r)
                        || matches!(string(&r.fields, "status"), Some("RETIRED" | "FAILED"))
                        || ["paused", "revoked"]
                            .iter()
                            .any(|k| r.fields.get(*k) == Some(&JsonValue::Bool(true)))
                        || lifecycle::signed_out(
                            self,
                            string(&r.fields, "runtimePluginId").unwrap_or_default(),
                        )
                })
            {
                review_command(store, project, task, true, || {
                    expire(store, project, &row, task, now)
                })?;
            }
        }
        Ok(())
    }

    /// A skipped invitation is consumed too. Capacity and holds are sampled
    /// once, never turned into an ordinary review wait or a leader escalation.
    pub fn sweep_second_looks(&self, project: &str) -> Result<(), WeftonError> {
        let store = self.state.project_store(project)?;
        let now = epoch_ms(self.clock.now());
        for row in store.list_page(PENDING, "", 32)? {
            let task = id("task")?;
            let result = review_command(store, project, &task, true, || {
                if store.get(PENDING, &row.id)?.is_none() {
                    return Ok(());
                }
                store.delete(PENDING, &row.id, Some(row.version))?;
                if expired(&row, now) {
                    return Ok(());
                }
                let Some(original) = string(&row.fields, "task") else {
                    return Ok(());
                };
                let Some(source) = store.get("tasks", original)? else {
                    return Ok(());
                };
                let Some(first) = selected_pass(&source.fields).filter(|p| {
                    string(p, "id") == Some(&row.id)
                        && string(p, "reviewedOid") == string(&source.fields, "tip")
                }) else {
                    return Ok(());
                };
                let rate = percent(self.state.as_ref(), project)?;
                if rate == 0 {
                    return Ok(());
                }
                let Some(leader) = self.agents.current_leader(project)? else {
                    return Ok(());
                };
                let Some(seat) = choose(self, store, project, &source, first, rate)? else {
                    return Ok(());
                };
                let at = crate::review_copy::binding::task_timestamp(self.clock.now())?;
                store.insert("tasks", &packet(&source, &task, &row.id, at))?;
                store.insert(
                    ACTIVE,
                    &InsertRecord {
                        id: seat.clone(),
                        fields: [("task".into(), text(&task)), ("at".into(), number(now))].into(),
                    },
                )?;
                lifecycle::assign(
                    self,
                    &AssignRequest {
                        actor: format!("agent:{leader}"),
                        task_id: task.clone(),
                        reviewer_agent_id: seat,
                        focus: None,
                        override_diversity: false,
                        exact_reviewer: true,
                        audit_of: None,
                    },
                )?;
                Ok(())
            });
            if let Err(error) = result {
                // A failed transaction left no assignment. Don't retry a
                // refused seat, copy or stale binding on every runner tick.
                if !super::lock_busy(&error)
                    && error.code != wefton_foundation::core_error::ErrorCode::IoError
                {
                    store.delete(PENDING, &row.id, Some(row.version))?;
                }
                wefton_foundation::eprintln_clean!(
                    "Independent review skipped / 略過獨立審查: {}",
                    error.message
                );
            }
        }
        Ok(())
    }
}

pub(crate) fn release(
    store: &dyn StorePort,
    task: &StoredRecord,
    seat: &str,
) -> Result<Option<AuditedChange>, WeftonError> {
    Ok(store
        .get(ACTIVE, seat)?
        .filter(|r| string(&r.fields, "task") == Some(&task.id))
        .map(|r| AuditedChange::Delete {
            collection: ACTIVE.into(),
            id: r.id,
            version: r.version,
        }))
}

fn expire(
    store: &dyn StorePort,
    project: &str,
    active: &StoredRecord,
    id: &str,
    now: std::time::SystemTime,
) -> Result<(), WeftonError> {
    let Some(mut task) = store.get("tasks", id)? else {
        store.delete(ACTIVE, &active.id, Some(active.version))?;
        return Ok(());
    };
    let Some(release) = release(store, &task, &active.id)? else {
        return Ok(());
    };
    let mut changes = vec![release];
    if string(&task.fields, "state") == Some("REPORTED")
        && task.fields.contains_key("second_look_of")
    {
        let at = crate::review_copy::binding::task_timestamp(now)?;
        if let Some(request) = string(&task.fields, "reviewRequestMessageId")
            && let Some(message) = store.get("messages", request)?
        {
            // Withdraw the retry, message and run in the same command as the seat.
            let guard = lifecycle::project_lock(store, project)?;
            wefton_messages::request::commit_request(
                store,
                &guard,
                &message,
                wefton_contracts::request::Event::Unwanted,
                epoch_ms(now),
                &mut changes,
            )?;
            guard.release()?;
        }
        task.fields.insert("updatedAt".into(), at);
        task.fields.insert("state".into(), text("CANCELLED"));
        task.fields.insert("reviewCopy".into(), JsonValue::Null);
        wefton_contracts::review_wait::end_review_wait(&mut task.fields);
        changes.push(lifecycle::replace(task));
    }
    store.commit_batch(&changes)?;
    Ok(())
}

pub(crate) fn original_reviewer(
    store: &dyn StorePort,
    current: &StoredRecord,
    original: &StoredRecord,
) -> Result<Option<String>, WeftonError> {
    let Some(id) = string(&current.fields, "sampleReview") else {
        return Ok(selected_pass(&original.fields)
            .and_then(|p| string(p, "reviewerAgentId"))
            .map(str::to_owned));
    };
    Ok(store
        .get("review-records", id)?
        .filter(|r| {
            string(&r.fields, "verdict") == Some("PASS")
                && string(&r.fields, "reviewedOid") == string(&current.fields, "tip")
        })
        .and_then(|r| string(&r.fields, "reviewer_agent_id").map(str::to_owned)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_swaps_source_id_in_copied_text_fields() {
        let source = StoredRecord {
            id: "task-source-1".into(),
            version: 1,
            fields: [
                ("summary".to_string(), text("check task-source-1 now")),
                ("description".to_string(), text("task-source-1 in detail")),
                ("brief".to_string(), text("brief for task-source-1")),
                (
                    "acceptanceCriteria".to_string(),
                    JsonValue::Array(vec![
                        text("task-source-1 answers"),
                        text("nothing to swap"),
                        number(7),
                    ]),
                ),
                ("reworkRound".to_string(), number(3)),
            ]
            .into(),
        };
        let record = packet(&source, "task-sample-9", "review-1", text("now"));
        assert_eq!(record.id, "task-sample-9");
        for key in ["summary", "description", "brief"] {
            let value = string(&record.fields, key).unwrap();
            assert!(value.contains("task-sample-9"), "{key}: {value}");
            assert!(!value.contains("task-source-1"), "{key}: {value}");
        }
        let Some(JsonValue::Array(criteria)) = record.fields.get("acceptanceCriteria") else {
            panic!(
                "criteria kept: {:?}",
                record.fields.get("acceptanceCriteria")
            );
        };
        assert_eq!(
            criteria,
            &vec![
                text("task-sample-9 answers"),
                text("nothing to swap"),
                number(7),
            ]
        );
        assert_eq!(record.fields.get("reworkRound"), Some(&number(0)));
    }
}
