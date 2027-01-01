use super::scan::{agent_name, is_terminal_row, parse_iso_ms, text_of};
use std::collections::BTreeMap;
use wefton_contracts::outside_text::{Outside, Screen};
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{StorePort, StoredRecord};

#[derive(Default)]
struct RunAttempt<'a> {
    started_ms: Option<u64>,
    ended_ms: Option<u64>,
    agent: &'a str,
    completed: bool,
    failed: bool,
    exit: Option<i64>,
}

impl<'a> RunAttempt<'a> {
    fn observe(&mut self, row: &'a StoredRecord) {
        let field = |key| row.fields.get(key).and_then(text_of);
        if self.agent.is_empty() {
            self.agent = field("agentId").unwrap_or_default();
        }
        match (field("kind"), field("result")) {
            (Some("native-rpc"), Some("completed")) => {
                self.completed = true;
                self.exit = match row.fields.get("exitCode") {
                    Some(JsonValue::Number(JsonNumber::Signed(code))) => Some(*code),
                    Some(JsonValue::Number(JsonNumber::Unsigned(code))) => {
                        i64::try_from(*code).ok()
                    }
                    _ => None,
                };
            }
            (Some("native-rpc"), Some("failed" | "error" | "timed_out" | "cancelled"))
            | (Some("cleanup"), Some("cleanup_unconfirmed"))
            | (Some("isolation"), Some("refused")) => self.failed = true,
            _ => {}
        }
        if let Some(at) = field("at").and_then(parse_iso_ms) {
            self.started_ms = Some(self.started_ms.map_or(at, |start| start.min(at)));
            if is_terminal_row(row) {
                self.ended_ms = Some(self.ended_ms.map_or(at, |end| end.min(at)));
            }
        }
    }
}

struct RunEnd {
    run_id: String,
    agent: String,
    ended_ms: u64,
    done: bool,
    exit: Option<i64>,
}

pub(super) struct RunEnds {
    pub(super) head_ms: u64,
    latest: Vec<RunEnd>,
}

/// Ended-ms of one run when its `run_done` names the review already:
/// selected exactly like `run_ends`, and only when the run ended done
/// with a recorded verdict attached. A failed run carries no verdict, so
/// its `task.review` audit still speaks (T11).
pub(super) fn run_ended_ms(
    store: &dyn StorePort,
    run_id: &str,
    now_ms: u64,
) -> Result<Option<u64>, WeftonError> {
    let ended = run_ends(store, now_ms)?
        .latest
        .into_iter()
        .find(|run| run.run_id == run_id && run.done)
        .map(|run| run.ended_ms);
    if ended.is_some() && review_verdict(store, run_id)?.is_some() {
        Ok(ended)
    } else {
        Ok(None)
    }
}

pub(super) fn run_ends(store: &dyn StorePort, now_ms: u64) -> Result<RunEnds, WeftonError> {
    let rows = super::scan::bounded_rows(store, "host-run-records", &|_| true)?;
    let mut runs: BTreeMap<&str, BTreeMap<Option<&str>, RunAttempt<'_>>> = BTreeMap::new();
    for row in &rows {
        let Some(run_id) = row.fields.get("runId").and_then(text_of) else {
            continue;
        };
        // Older rows without attempt ids belong to one legacy attempt.
        let attempt_id = row.fields.get("attemptId").and_then(text_of);
        runs.entry(run_id)
            .or_default()
            .entry(attempt_id)
            .or_default()
            .observe(row);
    }
    let head_ms = runs
        .values()
        .flat_map(|attempts| attempts.values())
        .filter_map(|attempt| attempt.ended_ms)
        .filter(|at| *at < now_ms)
        .max()
        .unwrap_or(0);
    let mut ended = Vec::new();
    for (run_id, attempts) in runs {
        // Select by the start of each attempt so late cleanup from an earlier
        // attempt cannot take precedence over a retry.
        let Some(latest) = attempts
            .into_values()
            .max_by_key(|attempt| attempt.started_ms)
        else {
            continue;
        };
        let Some(ended_ms) = latest.ended_ms.filter(|at| *at < now_ms) else {
            continue;
        };
        ended.push(RunEnd {
            run_id: run_id.to_owned(),
            agent: latest.agent.to_owned(),
            ended_ms,
            done: latest.completed && !latest.failed,
            exit: latest.exit,
        });
    }
    Ok(RunEnds {
        head_ms,
        latest: ended,
    })
}

fn request_of_run(
    store: &dyn StorePort,
    run_id: &str,
) -> Result<Option<StoredRecord>, WeftonError> {
    use wefton_state_ports::store::Bounded;
    let rows = match store.list_bounded(
        "runs",
        &|row| row.fields.get("runId").and_then(text_of) == Some(run_id),
        512,
        100_000,
    )? {
        Bounded::Complete(rows) => rows,
        Bounded::Exceeded { .. } => {
            return Err(super::scan::refusal(
                wefton_foundation::core_error::ErrorCode::Unsupported,
                "wait_run_scan_limit",
                "Too many runs to check / 執行紀錄過多，無法檢查",
            ));
        }
    };
    let Some(id) = rows.into_iter().next().and_then(|row| {
        row.fields
            .get("requestMessageId")
            .and_then(text_of)
            .map(str::to_string)
    }) else {
        return Ok(None);
    };
    store.get("messages", &id)
}

/// A recorded verdict for a review turn, when present.
pub(super) fn review_verdict(
    store: &dyn StorePort,
    run_id: &str,
) -> Result<Option<(String, String, String, String)>, WeftonError> {
    let Some(msg) = request_of_run(store, run_id)? else {
        return Ok(None);
    };
    verdict_of_request(store, &msg)
}

fn verdict_of_request(
    store: &dyn StorePort,
    msg: &StoredRecord,
) -> Result<Option<(String, String, String, String)>, WeftonError> {
    let Some(task) = msg
        .fields
        .get("task_id")
        .and_then(text_of)
        .map(str::to_string)
    else {
        return Ok(None);
    };
    let Some(review) = wefton_feature_ports::task_wait::review_by_request(store, &msg.id)? else {
        return Ok(None);
    };
    Ok(review
        .fields
        .get("verdict")
        .and_then(text_of)
        .map(|verdict| (task, verdict.to_string(), review.id.clone(), msg.id.clone())))
}

pub(crate) fn scan_runs(
    store: &dyn StorePort,
    agent: Option<&str>,
    after_ms: u64,
    now_ms: u64,
    project_id: &str,
    actor_ref: &str,
    main: &dyn Fn() -> Option<String>,
) -> Result<Vec<crate::wait_events::WaitEvent>, WeftonError> {
    let mut ended = run_ends(store, now_ms)?.latest;
    ended.retain(|run| run.ended_ms > after_ms && agent.is_none_or(|want| run.agent == want));
    ended.sort_by_key(|run| run.ended_ms);
    let mut events = Vec::new();
    for run in ended {
        let RunEnd {
            run_id,
            agent,
            ended_ms,
            done,
            exit,
        } = run;
        let request = request_of_run(store, &run_id)?;
        if let Some(row) = &request
            && !wefton_feature_ports::task_wait::delivery_message(store, row)?
        {
            continue;
        }
        let state = if done { "done" } else { "failed" };
        let exit = exit
            .map(|code| code.to_string())
            .unwrap_or_else(|| "-".to_string());
        let shown_run = Screen::label(Outside::read(&run_id));
        let mut text = format!("run {shown_run} {state} exit {exit}");
        let mut record = BTreeMap::new();
        if done
            && let Some(message) = &request
            && let Some((task, verdict, review, request_id)) = verdict_of_request(store, message)?
        {
            record.insert(
                "data".into(),
                JsonValue::Object(
                    [
                        ("taskId".into(), JsonValue::String(task.clone())),
                        ("reviewId".into(), JsonValue::String(review)),
                    ]
                    .into(),
                ),
            );
            // The event names the run's verdict, but the task may already
            // have another review, need repair confirmation or be closed.
            // Read the task as it stands now: delivery may have closed it
            // between the run ending and the leader reading this event.
            use wefton_feature_ports::task_wait::{ReviewWait, repair_wait, review_statement};
            let stored = store.get("tasks", &task)?;
            let situation = match stored.as_ref() {
                Some(row) => match repair_wait(row) {
                    Some(wait) => wait,
                    None => wefton_feature_ports::task_wait::review_situation(store, row)?,
                },
                None => ReviewWait::Verdict {
                    reviewer: agent.clone(),
                    verdict: verdict.clone(),
                    worker: String::new(),
                },
            };
            let (status, next) = review_statement(
                &situation,
                &task,
                stored.as_ref(),
                project_id,
                Some(actor_ref),
                main,
            );
            let current_state = stored
                .as_ref()
                .and_then(|row| row.fields.get("state"))
                .and_then(text_of);
            let moved = stored.as_ref().is_some_and(|row| {
                row.fields.get("reviewRequestMessageId").and_then(text_of)
                    != Some(request_id.as_str())
            });
            if let Some(state) = current_state.filter(|state| *state != "REPORTED")
                && next.is_some()
            {
                let show = wefton_feature_ports::task_wait::show_command(
                    &task,
                    project_id,
                    Some(actor_ref),
                );
                text = format!(
                    "{text}: earlier review {verdict} for task {task}; task is now {state}. Next: `{show}`"
                );
            } else if moved {
                text = format!("{text}: earlier review {verdict} for task {task}. {status}");
            } else if let Some(next) = next
                && matches!(situation, ReviewWait::Verdict { .. })
            {
                let task = Screen::label(Outside::read(task));
                let verdict = Screen::label(Outside::read(verdict));
                text = format!(
                    "{text}: review {verdict} task {task}. Next: `{next}` / 審查 {verdict}（任務 {task}）。下一步：`{next}`"
                );
            } else {
                text.push_str(". ");
                text.push_str(&status);
            }
        } else if !done
            && let Some(message) = &request
            && let Some(request) = wefton_feature_ports::request::load(store, &message.id)?
                .or_else(|| wefton_feature_ports::request::legacy(message))
        {
            // This is the end of an attempt. The open queue supplies the
            // current observed request and its next command exactly once.
            let id = Screen::label(Outside::read(request.id));
            text.push_str(&format!(" (message {id})"));
        } else if !done {
            let command = super::status_command("runner", project_id, actor_ref);
            text = format!("{text}. See `{command}` / 請看 `{command}`");
        }
        if done
            && let Some(request) = request
            && request
                .fields
                .get("delivery_state")
                .and_then(text_of)
                .is_some_and(|state| state.eq_ignore_ascii_case("ACKNOWLEDGED"))
            && let Some(line) = crate::task_message::leftover_words_notice(&request.fields)
        {
            text.push('\n');
            text.push_str(&Screen::line(line));
        }
        events.push(crate::wait_events::WaitEvent {
            seq: format!("r{ended_ms}"),
            kind: if done {
                crate::wait_events::WaitEventKind::RunDone
            } else {
                crate::wait_events::WaitEventKind::RunFailed
            },
            agent: agent_name(store, &agent)?,
            text,
            at: Some(std::time::UNIX_EPOCH + std::time::Duration::from_millis(ended_ms)),
            record: JsonValue::Object(record),
        });
    }
    Ok(events)
}
