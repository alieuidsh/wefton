//! The request record shared by delivery, recovery and read-only surfaces.
use super::required_checks::string;
use wefton_contracts::outside_text::{Outside, Screen};
use wefton_contracts::request::{COLLECTION, Row, State, words};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{Bounded, InsertRecord, StorePort, StoredRecord};

fn invalid() -> WeftonError {
    WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "Invalid request record / 請求紀錄無效".into(),
        details: Default::default(),
    }
}

fn field(value: serde_json::Value) -> Result<JsonValue, WeftonError> {
    Ok(match value {
        serde_json::Value::Null => JsonValue::Null,
        serde_json::Value::Bool(v) => JsonValue::Bool(v),
        serde_json::Value::String(v) => JsonValue::String(v),
        serde_json::Value::Number(v) => {
            JsonValue::Number(JsonNumber::Unsigned(v.as_u64().ok_or_else(invalid)?))
        }
        serde_json::Value::Array(values) => {
            JsonValue::Array(values.into_iter().map(field).collect::<Result<_, _>>()?)
        }
        serde_json::Value::Object(fields) => JsonValue::Object(
            fields
                .into_iter()
                .map(|(k, v)| Ok((k, field(v)?)))
                .collect::<Result<_, WeftonError>>()?,
        ),
    })
}

pub fn encode(row: &Row) -> Result<InsertRecord, WeftonError> {
    let JsonValue::Object(fields) = field(serde_json::to_value(row).map_err(|_| invalid())?)?
    else {
        return Err(invalid());
    };
    Ok(InsertRecord {
        id: row.id.clone(),
        fields,
    })
}

pub fn decode(record: &StoredRecord) -> Result<Row, WeftonError> {
    let (bytes, _) = wefton_foundation::core_error::canonical_body_digest(&JsonValue::Object(
        record.fields.clone(),
    ))?;
    let mut row: Row = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if row.starts.len() > 12
        || row.tries > 4
        || (row.state == State::Waits && (row.next_ms.is_none() || row.tries == 0))
        || (row.state == State::Held) != row.hold.is_some()
        || (row.state == State::Stopped) != row.stop.is_some()
    {
        return Err(invalid());
    }
    row.id.clone_from(&record.id);
    Ok(row)
}

pub fn load(store: &dyn StorePort, id: &str) -> Result<Option<Row>, WeftonError> {
    store.get(COLLECTION, id)?.as_ref().map(decode).transpose()
}

pub fn open(
    store: &dyn StorePort,
    project: &str,
    task: Option<&str>,
) -> Result<Vec<Row>, WeftonError> {
    let Bounded::Complete(rows) = store.list_bounded(
        COLLECTION,
        &|r| {
            string(&r.fields, "project_id") == Some(project)
                && task.is_none_or(|id| string(&r.fields, "task_id") == Some(id))
                && !matches!(string(&r.fields, "state"), Some("done" | "unwanted"))
        },
        4096,
        100_000,
    )?
    else {
        return Err(WeftonError {
            code: ErrorCode::LimitExceeded,
            message: "Too many requests to inspect / 待查請求過多".into(),
            details: Default::default(),
        });
    };
    rows.iter().map(decode).collect()
}

pub fn retired(seat: &StoredRecord) -> bool {
    !matches!(seat.fields.get("retiredAt"), None | Some(JsonValue::Null))
        || seat.fields.get("revoked") == Some(&JsonValue::Bool(true))
        || string(&seat.fields, "status") == Some("RETIRED")
}

/// An unanswered question prevents the next attempt. Use the same check
/// when choosing a launch and explaining why it has not happened.
pub fn waiting_for_answer(store: &dyn StorePort, row: &Row) -> Result<bool, WeftonError> {
    use super::required_checks::number;
    let Some(id) = &row.task_id else {
        return Ok(false);
    };
    // The leader's answer itself may need a second launch. Blocking it
    // on the earlier question would prevent the task from ever unblocking.
    if row.kind != wefton_contracts::request::Kind::Question
        && store
            .get("tasks", id)?
            .is_some_and(|task| task.fields.get("blocked") == Some(&JsonValue::Bool(true)))
    {
        return Ok(true);
    }
    let Some(message) = store.get("messages", &row.id)? else {
        return Ok(false);
    };
    let seq = number(&message.fields, "seq");
    let Bounded::Complete(questions) = store.list_bounded(
        "messages",
        &|m| {
            string(&m.fields, "project_id") == Some(&row.project_id)
                && string(&m.fields, "task_id") == Some(id)
                && string(&m.fields, "from") == Some(&row.agent_id)
                && string(&m.fields, "type") == Some("QUESTION")
                && number(&m.fields, "seq") > seq
                && matches!(
                    string(&m.fields, "delivery_state"),
                    Some("QUEUED" | "ROUTED" | "INJECTED")
                )
        },
        64,
        100_000,
    )?
    else {
        return Err(WeftonError {
            code: ErrorCode::LimitExceeded,
            message: "Open question scan limit / 已達未答問題掃描上限".into(),
            details: Default::default(),
        });
    };
    Ok(!questions.is_empty())
}

pub fn describe(
    store: &dyn StorePort,
    row: &Row,
    runner: Option<&str>,
) -> Result<String, WeftonError> {
    let agent = store.get("agents", &row.agent_id)?;
    let reason = if agent.as_ref().is_some_and(retired) {
        Some("the seat retired / 席位已退役")
    } else if agent
        .as_ref()
        .is_some_and(|r| r.fields.get("paused") == Some(&JsonValue::Bool(true)))
    {
        Some("the seat is paused / 席位已暫停")
    } else if row.state == State::Waits && waiting_for_answer(store, row)? {
        Some("the task is blocked or a question is open / 任務受阻或有問題待答")
    } else {
        None
    };
    let stopped = store
        .get("runner-control", &row.project_id)?
        .is_some_and(|control| string(&control.fields, "wanted") == Some("stopped"));
    let runner = runner.or_else(|| stopped.then_some("the runner is stopped / 執行器已停止"));
    // The stored cause is data, never the command following it. Keep the
    // actual row unmodified for state transitions and receipt matching.
    let mut display = row.clone();
    display.cause = Screen::inline(Outside::read(&row.cause), 1024);
    if let Some(hold) = display.hold.as_mut() {
        hold.cause = Screen::inline(Outside::read(&hold.cause), 1024);
    }
    Ok(words(&display, reason, None, runner))
}

/// Use only after a successful lookup established that the row is absent.
/// Uncertain sends and launch failures have separate recovery instructions.
pub fn legacy(message: &StoredRecord) -> Option<Row> {
    if string(&message.fields, "delivery_state") != Some("FAILED")
        || matches!(
            string(&message.fields, "outcome"),
            Some("uncertain_send" | "start_failed_repeatedly")
        )
    {
        return None;
    }
    let mut row = Row::legacy(&message.id);
    row.project_id = string(&message.fields, "project_id")?.to_owned();
    row.agent_id = string(&message.fields, "to").unwrap_or_default().to_owned();
    row.task_id = string(&message.fields, "task_id").map(str::to_owned);
    Some(row)
}

/// Queue readers already visit every envelope to pick the oldest page.
/// A single-task reader can instead select just its failed deliveries.
pub enum Selection<'a> {
    Queue(Vec<Row>),
    Task(&'a str),
}

/// Include the failed delivery of a pre-request store, without inventing
/// either a due time or a new turn. Never replace a storage error by legacy.
pub fn visible(
    store: &dyn StorePort,
    project: &str,
    selection: Selection<'_>,
) -> Result<Vec<Row>, WeftonError> {
    let (task, failed) = match selection {
        Selection::Queue(rows) => (None, rows),
        Selection::Task(id) => {
            let Bounded::Complete(messages) = store.list_bounded(
                "messages",
                &|m| {
                    string(&m.fields, "project_id") == Some(project)
                        && string(&m.fields, "task_id") == Some(id)
                        && string(&m.fields, "delivery_state") == Some("FAILED")
                },
                4096,
                100_000,
            )?
            else {
                return Err(WeftonError {
                    code: ErrorCode::LimitExceeded,
                    message: "Failed request scan limit / 已達失敗請求掃描上限".into(),
                    details: Default::default(),
                });
            };
            (Some(id), messages.iter().filter_map(legacy).collect())
        }
    };
    let mut rows = open(store, project, task)?;
    for row in failed {
        if store.get(COLLECTION, &row.id)?.is_some() {
            continue;
        }
        if let Some(id) = &row.task_id
            && store.get("tasks", id)?.is_none_or(|t| {
                matches!(
                    string(&t.fields, "state"),
                    Some("CANCELLED" | "CLOSED" | "FAILED" | "DONE")
                )
            })
        {
            continue;
        }
        rows.push(row);
    }
    Ok(rows)
}

/// The caller provides the observation of the project runner and its turn.
/// A stored queued/running row alone cannot take a request off the screen.
pub fn lines<'a>(
    store: &dyn StorePort,
    project: &str,
    selection: Selection<'_>,
    mut observe: impl FnMut(&Row) -> Result<Option<&'a str>, WeftonError>,
) -> Result<Vec<(Row, String)>, WeftonError> {
    let mut items = Vec::new();
    for row in visible(store, project, selection)? {
        if let Some(id) = &row.task_id
            && store
                .get("tasks", id)?
                .is_some_and(|task| !crate::task_wait::delivery_task(&task))
        {
            continue;
        }
        let runner = observe(&row)?;
        if row.broken_ms.is_none()
            && runner.is_none()
            && matches!(row.state, State::Queued | State::Runs)
        {
            continue;
        }
        let sentence = describe(store, &row, runner)?;
        let subject = row
            .task_id
            .as_deref()
            .map(|id| format!("task {} ", Screen::label(Outside::read(id))))
            .unwrap_or_default();
        let failed = if row.stop == Some(wefton_contracts::request::Stop::Legacy) {
            " FAILED"
        } else {
            ""
        };
        let line = format!(
            "{subject}{} message {}{failed}: {sentence}",
            Screen::label(Outside::read(&row.agent_id)),
            Screen::label(Outside::read(&row.id))
        );
        items.push((row, line));
    }
    Ok(items)
}
