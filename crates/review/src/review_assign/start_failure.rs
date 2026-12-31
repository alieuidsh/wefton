//! A review that cannot be started is kept, told and tried again; and the room a review
//! copy gets.
//! 開不起來的審查會保留、通知並重試；以及審查副本可用的空間。

use super::*;
use wefton_contracts::review_wait::START_FAILED;

/// The first pause, in seconds, between two tries of a review that cannot be
/// started, when the project sets no `review.start_retry_s`.
const RETRY_BASE_S: u64 = 60;

/// The longest pause between two tries of a review that cannot be started.
const RETRY_MAX_MS: u64 = 60 * 60 * 1000;

/// Pause before the next try of a review that cannot be started:
/// min(`RETRY_MAX_MS`, `base_s` seconds doubled `tries` times), saturating.
/// `base_s` reads 1–3600 by construction (the shared reader or the default).
/// The loop stops on the value (the cap, or saturation), never on a cap of
/// the try count, so any first pause still doubles up to one hour.
fn start_retry_pause_ms(tries: u64, base_s: u64) -> u64 {
    let mut ms = base_s.saturating_mul(1000);
    for _ in 0..tries {
        if ms >= RETRY_MAX_MS {
            return RETRY_MAX_MS;
        }
        ms = ms.saturating_mul(2);
        if ms == 0 {
            return 0;
        }
    }
    ms.min(RETRY_MAX_MS)
}

/// The project's stored limits (`policy.limits`), or null when the project
/// holds none.
fn project_limits(state: &dyn StatePorts, project: &str) -> Result<JsonValue, WeftonError> {
    Ok(state
        .store()
        .get("projects", project)?
        .and_then(|row| {
            row.fields
                .get("policy")
                .and_then(fields)
                .and_then(|policy| policy.get("limits"))
                .cloned()
        })
        .unwrap_or(JsonValue::Null))
}

/// The first pause, in seconds, before a review that could not start is tried
/// again: the project's `review.start_retry_s` when set, else the product
/// default. Read through the shared reader, so whatever validates is honored.
fn start_retry_base_s(state: &dyn StatePorts, project: &str) -> Result<u64, WeftonError> {
    let limits = project_limits(state, project)?;
    Ok(start_retry_seconds(&limits))
}

/// The first retry delay that the review loop uses for a project's limits.
pub fn start_retry_seconds(limits: &JsonValue) -> u64 {
    fields(limits)
        .and_then(|limits| limits.get("review"))
        .and_then(fields)
        .and_then(|review| review.get("start_retry_s"))
        .and_then(wefton_policy_rules::policy_limits::start_retry_value)
        .unwrap_or(RETRY_BASE_S)
}

/// A roster name: the actor prefix (`human:`, `agent:`) stripped, surrounding
/// space gone. `None` for an empty name, which can neither send nor receive.
/// Messages match the roster by bare agent id: a prefixed sender never
/// matches, and the kept failure would be rolled back instead of told.
fn bare_agent_id(name: &str) -> Option<String> {
    let name = name
        .strip_prefix("human:")
        .or_else(|| name.strip_prefix("agent:"))
        .unwrap_or(name);
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// Who hears of a review that could not start, and from whom: the leader when
/// there is one, else the assignee, else the reviewer. The sender is the
/// first of the assignee, the reviewer and the actor who is not the
/// recipient, so that a kept failure is told whenever two names differ.
/// Both are bare roster names.
fn notice_pair(
    leader: Option<String>,
    assignee: Option<&str>,
    reviewer: Option<&str>,
    actor: &str,
) -> (Option<String>, Option<String>) {
    let to = leader
        .as_deref()
        .and_then(bare_agent_id)
        .or_else(|| assignee.and_then(bare_agent_id))
        .or_else(|| reviewer.and_then(bare_agent_id));
    let from = [assignee, reviewer, Some(actor)]
        .into_iter()
        .flatten()
        .filter_map(bare_agent_id)
        .find(|name| Some(name.as_str()) != to.as_deref());
    (to, from)
}

/// Mark an error of making the review's material: the review cannot be started.
pub(crate) fn start_failed(mut error: WeftonError) -> WeftonError {
    error
        .details
        .insert(START_FAILED.into(), JsonValue::Bool(true));
    error
}

/// The wish field that keeps why the notice of a kept failure could not be
/// sent. The failure stands whether or not anybody heard it.
pub(crate) const NOTICE_ERROR: &str = "noticeError";

/// A review that could not be started is not forgotten: the task keeps the reason and
/// the time of the next try (longer each time), and the leader hears it once.
/// 審查開不起來時，任務記下原因與下次重試時間（逐次拉長），並通知組長一次。
/// The failure is committed first, alone; the notice is sent after it, in its
/// own transaction. When the notice cannot be sent the record keeps why, the
/// status shows it, and one log line says why: the notice never takes the
/// failure with it.
pub(crate) fn keep_failed_start(
    coordinator: &ReviewCoordinator,
    task_id: &str,
    actor: &str,
    reviewer: Option<&str>,
    why: &str,
) -> Result<(), WeftonError> {
    keep_failed_start_for(coordinator, task_id, actor, reviewer, why, None)
}

pub(crate) fn keep_failed_start_for(
    coordinator: &ReviewCoordinator,
    task_id: &str,
    actor: &str,
    reviewer: Option<&str>,
    why: &str,
    dispatch: Option<(&str, u64)>,
) -> Result<(), WeftonError> {
    let (project, _) = scope(coordinator, task_id)?;
    let store = coordinator.state.project_store(&project)?;
    let held = wefton_foundation::redact::held_value_registry();
    let why = wefton_foundation::redact::scrub_secrets(why, &held);
    let revision = crate::review_assign::review_command(store, &project, task_id, true, || {
        let task = task(store, &project, task_id)?;
        // With a request out the review has started; what failed came after it.
        if string(&task.fields, "state") != Some("REPORTED")
            || started(&task, dispatch.is_some())
            || !same_dispatch_wait(&task, actor, dispatch)
        {
            return Ok(None);
        }
        let revision = unsigned(&task.fields, "reportRevision").unwrap_or(1);
        let now = now_ms(coordinator);
        let (mut since, mut tries) = (now, 0);
        if let Some(JsonValue::Object(wish)) = task.fields.get(SEAT_WAIT)
            && unsigned(wish, "revision") == Some(revision)
            && start_failure(&task.fields).is_some()
        {
            since = unsigned(wish, "since").unwrap_or(now);
            tries = unsigned(wish, "tries").unwrap_or(0);
        }
        let base_s = start_retry_base_s(coordinator.state.as_ref(), &project)?;
        let pause = start_retry_pause_ms(tries, base_s);
        let mut wish = std::collections::BTreeMap::from([
            ("failed".to_string(), JsonValue::Bool(true)),
            ("reason".to_string(), text(&why)),
            ("since".to_string(), number(since)),
            ("tries".to_string(), number(tries.saturating_add(1))),
            ("nextAt".to_string(), number(now.saturating_add(pause))),
            ("revision".to_string(), number(revision)),
            ("actor".to_string(), text(actor)),
        ]);
        if let Some(JsonValue::Object(prior)) = task.fields.get(SEAT_WAIT)
            && unsigned(prior, "revision") == Some(revision)
            && let Some(dispatch) = prior.get(wefton_contracts::review_wait::DISPATCH_WAIT)
        {
            wish.insert(
                wefton_contracts::review_wait::DISPATCH_WAIT.into(),
                dispatch.clone(),
            );
        }
        store.update("tasks", &task.id, None, &mut |row| {
            row.fields
                .insert(SEAT_WAIT.into(), JsonValue::Object(wish.clone()));
            Ok(Some(row.clone()))
        })?;
        Ok(Some(revision))
    })?;
    let Some(revision) = revision else {
        return Ok(());
    };
    tell_failed_start(coordinator, task_id, actor, reviewer, revision, dispatch)
}

fn same_dispatch_wait(task: &StoredRecord, actor: &str, dispatch: Option<(&str, u64)>) -> bool {
    dispatch.is_none_or(|(plan, revision)| {
        unsigned(&task.fields, "reportRevision").unwrap_or(1) == revision
            && wefton_contracts::review_wait::dispatch_wait(&task.fields)
                .is_some_and(|(id, by, _)| id == plan && by == actor)
    })
}

fn started(task: &StoredRecord, dispatch: bool) -> bool {
    string(&task.fields, "reviewRequestMessageId").is_some()
        && (!dispatch || string(&task.fields, "reviewerAgentId").is_some())
}

pub(crate) fn tell_failed_start(
    coordinator: &ReviewCoordinator,
    task_id: &str,
    actor: &str,
    reviewer: Option<&str>,
    revision: u64,
    dispatch: Option<(&str, u64)>,
) -> Result<(), WeftonError> {
    let (project, _) = scope(coordinator, task_id)?;
    let store = coordinator.state.project_store(&project)?;
    let pending = |task: &StoredRecord| -> Result<Option<(String, String)>, WeftonError> {
        // A newer report or a started review leaves this notice behind.
        let Some((why, _)) = start_failure(&task.fields) else {
            return Ok(None);
        };
        if string(&task.fields, "state") != Some("REPORTED")
            || started(task, dispatch.is_some())
            || !same_dispatch_wait(task, actor, dispatch)
            || !matches!(task.fields.get(SEAT_WAIT), Some(JsonValue::Object(wish)) if unsigned(wish, "revision") == Some(revision))
        {
            return Ok(None);
        }
        let mut key = format!("review-start-failed:{}:{revision}", task.id);
        if dispatch.is_some() {
            key.push(':');
            key.push_str(&wefton_foundation::sha256_hex(why.as_bytes()));
        }
        Ok(store
            .get("messages", &key)?
            .is_none()
            .then(|| (key, why.to_owned())))
    };
    if pending(&task(store, &project, task_id)?)?.is_none() {
        return Ok(());
    }
    crate::review_assign::review_command(store, &project, task_id, true, || {
        let task = task(store, &project, task_id)?;
        let Some((key, why)) = pending(&task)? else {
            return Ok(());
        };
        let held = wefton_foundation::redact::held_value_registry();
        let leader = match coordinator.agents.current_leader(&project)? {
            Some(leader) => Some(leader),
            None => store
                .list("agents", &|row| {
                    string(&row.fields, "projectId") == Some(project.as_str())
                        && string(&row.fields, "role") == Some("leader")
                        && string(&row.fields, "status") != Some("RETIRED")
                })?
                .into_iter()
                .map(|row| row.id)
                .next(),
        };
        let (to, from) = notice_pair(leader, string(&task.fields, "assignee"), reviewer, actor);
        let show =
            wefton_foundation::next_command::PrintedCommand::wefton(&["task", "show"]).arg(task_id);
        let said = format!(
            "review of {task_id} could not start: {why}. wefton tries again by itself, with longer pauses; `{show}` shows the reason / {task_id} 的審查無法開始；wefton 會自動重試（間隔逐次拉長），原因見 `{show}`"
        );
        let failed = match (to, from) {
            (Some(to), Some(from)) => {
                tell_once(coordinator, store, &task, (&from, &to), key, None, &said)
                    .err()
                    .map(|error| wefton_foundation::redact::scrub_secrets(&error.message, &held))
            }
            _ => Some("the notice has no sender and recipient pair on the roster".to_string()),
        };
        if let Some(failed) = failed {
            wefton_foundation::eprintln_clean!(
                "review-start notice for {task_id} not sent: {failed}"
            );
            let mut wrote = false;
            store.update("tasks", &task.id, None, &mut |row| {
                if matches!(row.fields.get(SEAT_WAIT), Some(JsonValue::Object(wish)) if unsigned(wish, "revision") == Some(revision))
                    && let Some(JsonValue::Object(wish)) = row.fields.get_mut(SEAT_WAIT)
                {
                    wish.insert(NOTICE_ERROR.into(), text(&failed));
                    wrote = true;
                }
                Ok(wrote.then(|| row.clone()))
            })?;
        }
        Ok(())
    })
}

/// The most one review copy may hold: what the project set for review copies, else the
/// disk budget of a reviewer's space.
pub(crate) fn copy_budget(
    state: &dyn StatePorts,
    task: &StoredRecord,
    review: &Fields,
) -> Result<u64, WeftonError> {
    let project = string(&task.fields, "projectId").unwrap_or_default();
    let limits = project_limits(state, project)?;
    Ok(unsigned(review, "copy_max_bytes").unwrap_or_else(|| review_copy_budget(&limits)))
}

/// The copy budget for a reviewer with no task-level override.
pub fn review_copy_budget(limits: &JsonValue) -> u64 {
    let configured = fields(limits)
        .and_then(|limits| limits.get("review"))
        .and_then(fields)
        .and_then(|review| unsigned(review, "copy_max_bytes"));
    configured.unwrap_or_else(|| {
        let host = wefton_isolation_rules::space_budget::HostCaps::linux();
        wefton_isolation_rules::space_budget::resolve(limits, None, "reviewer", &host)
            .map_or_else(|_| review_copy_max_bytes(), |budget| budget.disk.amount)
    })
}

#[cfg(test)]
mod notice_pair_tests {
    use super::{bare_agent_id, notice_pair};

    #[test]
    fn the_leader_hears_from_the_assignee() {
        assert_eq!(
            notice_pair(Some("lead".into()), Some("worker"), Some("rev"), "op"),
            (Some("lead".to_string()), Some("worker".to_string()))
        );
    }

    #[test]
    fn an_assignee_leader_hears_from_the_reviewer_or_the_actor() {
        assert_eq!(
            notice_pair(Some("lead".into()), Some("lead"), Some("rev"), "op"),
            (Some("lead".to_string()), Some("rev".to_string()))
        );
        assert_eq!(
            notice_pair(Some("lead".into()), Some("lead"), None, "op"),
            (Some("lead".to_string()), Some("op".to_string()))
        );
    }

    #[test]
    fn without_a_leader_seat_the_assignee_hears() {
        assert_eq!(
            notice_pair(None, Some("worker"), None, "op"),
            (Some("worker".to_string()), Some("op".to_string()))
        );
        assert_eq!(
            notice_pair(None, None, Some("rev"), "op"),
            (Some("rev".to_string()), Some("op".to_string()))
        );
    }

    #[test]
    fn one_name_only_is_silent() {
        assert_eq!(
            notice_pair(Some("solo".into()), Some("solo"), Some("solo"), "solo"),
            (Some("solo".to_string()), None)
        );
        assert_eq!(
            notice_pair(None, None, None, "op"),
            (None, Some("op".to_string()))
        );
    }

    #[test]
    fn the_actor_prefix_is_stripped_before_the_roster_match() {
        // The sender the roster sees: bare, so the kept failure is told.
        assert_eq!(
            notice_pair(None, Some("worker"), None, "human:operator"),
            (Some("worker".to_string()), Some("operator".to_string()))
        );
        assert_eq!(
            notice_pair(Some("agent:lead".into()), Some("worker"), None, "op"),
            (Some("lead".to_string()), Some("worker".to_string()))
        );
        // The self-match compares bare names too: the actor is the worker.
        assert_eq!(
            notice_pair(None, Some("worker"), None, "agent:worker"),
            (Some("worker".to_string()), None)
        );
        assert_eq!(
            bare_agent_id("human:operator"),
            Some("operator".to_string())
        );
        assert_eq!(bare_agent_id("  "), None);
        assert_eq!(bare_agent_id(""), None);
        // An empty recipient is skipped for the next name.
        assert_eq!(
            notice_pair(Some("  ".into()), Some("worker"), None, "op"),
            (Some("worker".to_string()), Some("op".to_string()))
        );
    }
}

#[cfg(test)]
mod start_retry_pause_tests {
    use super::start_retry_pause_ms;

    #[test]
    fn product_pause_doubles_from_a_minute_to_an_hour() {
        // The real product values, held here: base 60s, doubling each try,
        // capped at one hour.
        let pauses: Vec<u64> = (0..8)
            .map(|tries| start_retry_pause_ms(tries, 60))
            .collect();
        assert_eq!(
            pauses,
            vec![
                60_000, 120_000, 240_000, 480_000, 960_000, 1_920_000, 3_600_000, 3_600_000,
            ]
        );
    }

    #[test]
    fn a_set_first_pause_is_honored_and_still_doubles_to_an_hour() {
        // The pin for the project's `review.start_retry_s`: the first
        // pause reads it, later tries double from it, capped at one hour.
        assert_eq!(start_retry_pause_ms(0, 1), 1_000);
        assert_eq!(start_retry_pause_ms(1, 1), 2_000);
        assert_eq!(start_retry_pause_ms(11, 1), 2_048_000);
        assert_eq!(start_retry_pause_ms(12, 1), 3_600_000);
        assert_eq!(start_retry_pause_ms(0, 3600), 3_600_000);
        assert_eq!(start_retry_pause_ms(6, 3600), 3_600_000);
    }

    #[test]
    fn every_first_pause_doubles_up_to_one_hour() {
        // min(3600s, first pause * 2^tries), saturating, with no cap on
        // the try count hidden in it: 1, 57, 60 and 3600 all reach the
        // hour, and later tries stay there.
        for base_s in [1, 57, 60, 3600] {
            assert_eq!(
                start_retry_pause_ms(0, base_s),
                base_s * 1000,
                "first pause reads the setting"
            );
            let mut tries = 0;
            while start_retry_pause_ms(tries, base_s) < 3_600_000 {
                assert_eq!(
                    start_retry_pause_ms(tries + 1, base_s),
                    start_retry_pause_ms(tries, base_s)
                        .saturating_mul(2)
                        .min(3_600_000),
                    "base {base_s} doubles at try {tries}"
                );
                tries += 1;
                assert!(tries < 64, "base {base_s} never reaches one hour");
            }
            for stuck in [tries, tries + 1, 100, u64::MAX] {
                assert_eq!(
                    start_retry_pause_ms(stuck, base_s),
                    3_600_000,
                    "base {base_s} stays at one hour from try {tries}"
                );
            }
        }
        assert_eq!(start_retry_pause_ms(5, 57), 1_824_000);
        assert_eq!(start_retry_pause_ms(6, 57), 3_600_000);
    }
}
