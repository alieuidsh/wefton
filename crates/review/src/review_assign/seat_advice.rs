//! Choose once over all reports that actually need a seat. No recommendation
//! survives the display or the runner pass that requested it.
use super::*;
use wefton_feature_ports::review::ReviewSteps;
use wefton_feature_ports::task_wait::{ReviewStateTables, ReviewWait, review_situation_indexed};
use wefton_review_rules::review_choice::{is_other_working_vendor, review_choice};
use wefton_state_ports::store::Bounded;

pub(crate) fn review_steps(
    coordinator: &ReviewCoordinator,
    project: &str,
) -> Result<ReviewSteps, WeftonError> {
    let store = coordinator.state.project_store(project)?;
    let mut steps = ReviewSteps::new();
    let Bounded::Complete(rows) = store.list_bounded(
        "tasks",
        &|task| {
            wefton_feature_ports::task_wait::delivery_task(task)
                && string(&task.fields, "projectId") == Some(project)
                && string(&task.fields, "state") == Some("REPORTED")
                && string(&task.fields, "reviewerAgentId").is_none_or(str::is_empty)
                && wefton_feature_ports::messages::review_waiver_for_current(&task.fields).is_none()
        },
        4096,
        100_001,
    )?
    else {
        return Ok(steps);
    };
    if rows.is_empty() {
        return Ok(steps);
    }
    let tables = ReviewStateTables::collect(store, &rows.iter().collect::<Vec<_>>());
    let mut inventory = choice_inventory(coordinator, project, true)?;
    let mut pending = Vec::new();
    for row in rows {
        if !matches!(
            review_situation_indexed(store, &row, &tables),
            Ok(ReviewWait::NoReviewer | ReviewWait::JoinReviewPending)
        ) {
            continue;
        }
        let Ok(facts) = task_facts(coordinator, project, &row, None, &inventory) else {
            continue;
        };
        let step = match review_choice(&facts).choice {
            ReviewChoice::Assign { seat, .. }
                if facts
                    .seats
                    .iter()
                    .any(|s| s.id == seat && s.state == ChoiceSeatState::Free) =>
            {
                ReviewStep::Assign
            }
            ReviewChoice::Tell {
                kind: TellKind::Seat,
                ..
            } => {
                pending.push((row.id, facts.author_vendors));
                continue;
            }
            _ => ReviewStep::Wait,
        };
        steps.insert(row.id, step);
    }
    // Maximise independent coverage, then break ties by runtime id, never
    // by report order. If no single maker covers all, stay eligible per task.
    inventory.launches.sort_by_cached_key(|(maker, id, _)| {
        let coverage = pending
            .iter()
            .filter(|(_, authors)| is_other_working_vendor(authors, maker))
            .count();
        (std::cmp::Reverse(coverage), id.clone())
    });
    for (id, authors) in pending {
        let cross = inventory
            .launches
            .iter()
            .find(|(maker, _, _)| is_other_working_vendor(&authors, maker));
        let launch = cross.or_else(|| match inventory.answer {
            StoredAnswer::Yes | StoredAnswer::Off => inventory.launches.first(),
            _ => None,
        });
        let step = match launch {
            Some((maker, runtime, model)) => ReviewStep::Open {
                vendor: maker.label().unwrap().into_string(),
                runtime: runtime.clone(),
                model: model.clone(),
            },
            None => ReviewStep::Wait,
        };
        steps.insert(id, step);
    }
    Ok(steps)
}
