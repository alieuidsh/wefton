use std::collections::BTreeMap;
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_state_ports::store::StorePort;

pub(super) const DEFAULT_LIMIT: usize = 20;
pub(super) const WARNING_REASON: &str = "terminal_replies_unavailable";
const REVIEW_REQUEST_TYPE: &str = "REVIEW_REQUEST";
const REFUSED_SCAN_LIMIT: usize = 200;

pub(super) struct TerminalReply {
    pub(super) seq: u64,
    pub(super) task_id: Option<String>,
    pub(super) from: String,
    pub(super) settled_at: String,
    pub(super) text: String,
}

pub(super) fn read_settled_replies(
    store: &dyn StorePort,
    project: &str,
    since: Option<u64>,
    running: &[wefton_agents::runner_svc::RunningSession],
) -> Result<Vec<TerminalReply>, WeftonError> {
    let rows = super::board_rows(store, "settled-replies", &|row| {
        row.fields.get("project_id") == Some(&JsonValue::String(project.to_string()))
    })?;
    let mut selected: Vec<TerminalReply> = Vec::new();
    for row in &rows {
        if stale_ended_turn_notice(&rows, row, running) {
            continue;
        }
        let Some(reply) = project_reply(row, store)? else {
            continue;
        };
        selected.push(reply);
    }
    for (index, reply) in selected.iter_mut().enumerate() {
        reply.seq = index as u64 + 1;
    }
    let mut page: Vec<TerminalReply> = match since {
        Some(bound) => selected
            .into_iter()
            .filter(|reply| reply.seq < bound)
            .collect(),
        None => selected,
    };
    if page.len() > DEFAULT_LIMIT {
        let skip = page.len() - DEFAULT_LIMIT;
        page.drain(..skip);
    }
    page.reverse();
    Ok(page)
}

/// The settled reason of an ended-turn notice: the host's own text about
/// a turn a time limit ended, not anything the seat wrote.
const ENDED_TURN_NOTICE_REASON: &str = "turn_limit";

fn row_text<'a>(row: &'a wefton_state_ports::store::StoredRecord, key: &str) -> Option<&'a str> {
    match row.fields.get(key) {
        Some(JsonValue::String(text)) => Some(text.as_str()),
        _ => None,
    }
}

/// Whether a stamp has the one settled shape (`YYYY-MM-DDTHH:MM:SS.mmmZ`)
/// whose strings compare in time order.
fn valid_stamp(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 24
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b'T'
        && bytes[13] == b':'
        && bytes[16] == b':'
        && bytes[19] == b'.'
        && bytes[23] == b'Z'
        && bytes.iter().enumerate().all(|(index, byte)| {
            matches!(index, 4 | 7 | 10 | 13 | 16 | 19 | 23) || byte.is_ascii_digit()
        })
}

/// An ended-turn notice of a seat whose later turn has started: the seat
/// has a newer settled row (a later turn ended), or a running turn that
/// started after the notice settled. A lingering running row of the ended
/// turn itself (started before) keeps the notice, as does anything the
/// stamps cannot order. Genuine replies and other failure notices stay.
fn stale_ended_turn_notice(
    rows: &[wefton_state_ports::store::StoredRecord],
    row: &wefton_state_ports::store::StoredRecord,
    running: &[wefton_agents::runner_svc::RunningSession],
) -> bool {
    let Some(agent) = row_text(row, "agent_id").filter(|agent| !agent.is_empty()) else {
        return false;
    };
    let Some(settled) = row_text(row, "settled_at").filter(|at| valid_stamp(at)) else {
        return false;
    };
    let notice = match row.fields.get("reply") {
        Some(JsonValue::String(raw)) => {
            serde_json::from_str::<serde_json::Value>(raw).is_ok_and(|body| {
                body.get("reason").and_then(|reason| reason.as_str())
                    == Some(ENDED_TURN_NOTICE_REASON)
            })
        }
        _ => false,
    };
    if !notice {
        return false;
    }
    if rows.iter().any(|other| {
        row_text(other, "agent_id") == Some(agent)
            && row_text(other, "settled_at").is_some_and(|at| valid_stamp(at) && at > settled)
    }) {
        return true;
    }
    running.iter().any(|turn| {
        turn.agent_id == agent
            && wefton_messages::msg_send::message_time::format_time(turn.started_at)
                .is_some_and(|started| valid_stamp(&started) && started.as_str() > settled)
    })
}

fn project_reply(
    row: &wefton_state_ports::store::StoredRecord,
    store: &dyn StorePort,
) -> Result<Option<TerminalReply>, WeftonError> {
    let message_id = match row.fields.get("message_id") {
        Some(JsonValue::String(id)) => Some(id.clone()),
        _ => None,
    };
    let request = message_id
        .as_deref()
        .map(|id| store.get("messages", id))
        .transpose()?
        .flatten();
    if request.as_ref().is_some_and(is_review_request) {
        return Ok(None);
    }
    let raw = match row.fields.get("reply") {
        Some(JsonValue::String(text)) => text.clone(),
        Some(other) => wefton_storage::st_audit_log::canonical_json(other),
        None => String::new(),
    };
    let (mut text, mut marker) = decode_terminal_text(&raw);
    if let Some(expected) = message_id.as_deref()
        && let Some(actual) = terminal_in_reply_to(&raw)
        && actual != expected
    {
        marker.push_str(" (mismatch)");
    }
    let held = wefton_foundation::redact::held_value_registry();
    text = wefton_foundation::redact::scrub_secrets(&text, &held);
    text.push_str(&marker);
    Ok(Some(TerminalReply {
        seq: 0,
        task_id: request.as_ref().and_then(request_task),
        from: match row.fields.get("agent_id") {
            Some(JsonValue::String(agent)) if !agent.is_empty() => agent.clone(),
            _ => unknown_human(),
        },
        settled_at: match row.fields.get("settled_at") {
            Some(JsonValue::String(at)) if !at.is_empty() => at.clone(),
            _ => unknown_human(),
        },
        text,
    }))
}

/// A review request is its own message type, or a question whose body says so.
fn is_review_request(record: &wefton_state_ports::store::StoredRecord) -> bool {
    let typed =
        record.fields.get("type") == Some(&JsonValue::String(REVIEW_REQUEST_TYPE.to_string()));
    let body_kind = match record.fields.get("body") {
        Some(JsonValue::Object(body)) => body.get("kind"),
        _ => None,
    };
    typed || body_kind == Some(&JsonValue::String("review_request".to_string()))
}

fn decode_terminal_text(raw: &str) -> (String, String) {
    let parsed: Option<serde_json::Value> = serde_json::from_str(raw).ok();
    match parsed {
        Some(serde_json::Value::Object(body)) => match (body.get("inReplyTo"), body.get("text")) {
            (Some(serde_json::Value::String(_)), Some(serde_json::Value::String(text))) => {
                (text.clone(), String::new())
            }
            _ => (raw.to_string(), " (unparsed)".to_string()),
        },
        _ => (raw.to_string(), " (unparsed)".to_string()),
    }
}

fn terminal_in_reply_to(raw: &str) -> Option<String> {
    match serde_json::from_str::<serde_json::Value>(raw).ok()? {
        serde_json::Value::Object(body) => match body.get("inReplyTo") {
            Some(serde_json::Value::String(id)) => Some(id.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn request_task(record: &wefton_state_ports::store::StoredRecord) -> Option<String> {
    match record.fields.get("task_id") {
        Some(JsonValue::String(task)) if !task.trim().is_empty() => return Some(task.clone()),
        _ => {}
    }
    match record.fields.get("body") {
        Some(JsonValue::Object(body)) => {
            ["taskId", "task_id"]
                .iter()
                .find_map(|key| match body.get(*key) {
                    Some(JsonValue::String(task)) if !task.trim().is_empty() => Some(task.clone()),
                    _ => None,
                })
        }
        _ => None,
    }
}

fn unknown_human() -> String {
    wefton_cli::ui_text::pick("unknown", "未知").to_string()
}

pub(super) fn replies_json(replies: &[TerminalReply]) -> serde_json::Value {
    serde_json::Value::Array(
        replies
            .iter()
            .map(|reply| {
                serde_json::json!({
                    "seq": reply.seq,
                    "taskId": reply.task_id.as_ref().map_or(
                        serde_json::Value::Null,
                        |task| serde_json::Value::String(task.clone())
                    ),
                    "from": reply.from,
                    "settledAt": reply.settled_at,
                    "text": reply.text,
                })
            })
            .collect(),
    )
}

pub(super) struct RefusedReport {
    pub(super) seq: u64,
    pub(super) task_id: String,
    pub(super) reason: String,
    pub(super) text: String,
}

fn refused_field(data: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match data.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value.clone()),
        _ => None,
    }
}

/// Every refused report audit record for this project, newest first, each
/// listed once. Reads through the same audit log `wait` scans, so `runner
/// status` names the same reason code and next step as the wait event.
pub(super) fn read_refused_reports(
    audit: &dyn wefton_state_ports::audit::AuditPort,
    project: &str,
) -> Result<Vec<RefusedReport>, WeftonError> {
    let mut selected = Vec::new();
    let mut superseded = std::collections::BTreeSet::new();
    let mut records = audit.read_tail(REFUSED_SCAN_LIMIT, &mut |_| {})?;
    records.sort_unstable_by_key(|record| std::cmp::Reverse(record.seq));
    for record in records {
        // Both accepted report writers put the task and project in scope.
        // A partial report or a later return leaves the task open.
        if matches!(
            record.action.as_str(),
            "task.report" | "task.report_partial"
        ) {
            if let JsonValue::Object(scope) = &record.scope
                && refused_field(scope, "projectId").as_deref() == Some(project)
                && let Some(task) = refused_field(scope, "taskId")
            {
                superseded.insert(task);
            }
            continue;
        }
        if record.action != "research.report_failed"
            && record.action != "worker.report_unregistered"
            && record.action != "worker.report_missing"
        {
            continue;
        }
        if record.scope != JsonValue::String(project.to_string()) {
            continue;
        }
        let held = wefton_foundation::redact::held_value_registry();
        let scrub = |value: &str| wefton_foundation::redact::scrub_secrets(value, &held);
        let task_id = match &record.data {
            JsonValue::Object(data) => refused_field(data, "taskId"),
            _ => None,
        }
        .map(|id| scrub(&id))
        .unwrap_or_else(|| "-".to_string());
        if superseded.contains(&task_id) {
            continue;
        }
        let reason = match &record.data {
            JsonValue::Object(data) => refused_field(data, "reason"),
            _ => None,
        }
        .map(|reason| scrub(&reason))
        .unwrap_or_else(|| "-".to_string());
        selected.push(RefusedReport {
            seq: record.seq,
            task_id: task_id.clone(),
            reason: reason.clone(),
            text: scrub(&wefton_messages::wait_events::refused_report_text(
                &task_id, &reason,
            )),
        });
    }
    Ok(selected)
}

pub(super) fn refused_json(reports: &[RefusedReport]) -> serde_json::Value {
    serde_json::Value::Array(
        reports
            .iter()
            .map(|report| {
                serde_json::json!({
                    "seq": report.seq,
                    "taskId": report.task_id,
                    "reason": report.reason,
                    "text": report.text,
                })
            })
            .collect(),
    )
}

pub(super) fn write_refused_section(
    out: &mut dyn std::io::Write,
    reports: &[RefusedReport],
) -> std::io::Result<()> {
    let pick = wefton_cli::ui_text::pick;
    use wefton_contracts::outside_text::{Outside, Screen};
    writeln!(
        out,
        "{}: {}",
        pick("Refused reports", "被拒報告"),
        reports.len()
    )?;
    for report in reports {
        let shown = Screen::inline(Outside::read(&report.text), usize::MAX);
        writeln!(out, "#a{} {}", report.seq, shown)?;
    }
    Ok(())
}

pub(super) fn write_terminal_section(
    out: &mut dyn std::io::Write,
    replies: &[TerminalReply],
) -> std::io::Result<()> {
    if replies.is_empty() {
        return Ok(());
    }
    let pick = wefton_cli::ui_text::pick;
    use wefton_contracts::outside_text::{Outside, Screen};
    let one_line = |value: &str| Screen::label(Outside::read(value));
    writeln!(out, "{}", pick("Terminal replies", "終端回覆"))?;
    for reply in replies {
        let unknown = unknown_human();
        let task = reply.task_id.as_deref().unwrap_or(&unknown);
        // `wefton runner status` is the whole-reply reader referenced by `wholeReply`,
        // so escape controls and scrub secrets without cutting the stored reply body.
        let body = Screen::words(Outside::read(&reply.text), None, usize::MAX);
        writeln!(
            out,
            "#{} {}: {} | {}: {} | {}: {}",
            reply.seq,
            pick("Sender", "寄件者"),
            one_line(&reply.from),
            pick("Task", "任務"),
            one_line(task),
            pick("Settled at", "結算時間"),
            one_line(&reply.settled_at),
        )?;
        writeln!(out, "{}:", pick("Reply", "回覆"))?;
        writeln!(out, "{body}")?;
    }
    Ok(())
}

pub(super) fn unavailable_warning() -> String {
    format!(
        "{} / {}: {} ({WARNING_REASON}) / {} ({WARNING_REASON})",
        wefton_cli::ui_text::pick("Warning", "警告"),
        wefton_cli::ui_text::pick("Warning", "警告"),
        wefton_cli::ui_text::pick("terminal replies unavailable", "終端回覆無法使用",),
        wefton_cli::ui_text::pick("terminal replies unavailable", "終端回覆無法使用",),
    )
}

#[cfg(test)]
mod stale_notice_tests {
    use super::*;
    use wefton_state_ports::store::StoredRecord;

    const PROJECT: &str = "project_stale";
    const SEAT: &str = "agent_seat";
    const OTHER: &str = "agent_other";

    fn row(id: &str, agent: &str, reply: &str, settled_at: Option<&str>) -> StoredRecord {
        let mut fields = BTreeMap::from([
            ("project_id".to_string(), JsonValue::String(PROJECT.into())),
            ("agent_id".to_string(), JsonValue::String(agent.into())),
            (
                "message_id".to_string(),
                JsonValue::String(format!("msg_{id}")),
            ),
            ("reply".to_string(), JsonValue::String(reply.into())),
        ]);
        if let Some(at) = settled_at {
            fields.insert("settled_at".to_string(), JsonValue::String(at.into()));
        }
        StoredRecord {
            id: id.into(),
            version: 1,
            fields,
        }
    }

    fn notice_text(id: &str, reason: &str, text: &str) -> String {
        serde_json::json!({
            "text": text,
            "inReplyTo": format!("msg_{id}"),
            "reason": reason,
            "attempts": 1,
            "agentId": SEAT,
        })
        .to_string()
    }

    fn running(agent: &str, started_secs: u64) -> wefton_agents::runner_svc::RunningSession {
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(started_secs);
        wefton_agents::runner_svc::RunningSession {
            agent_id: agent.into(),
            pid: 7,
            started_at: at,
            last_activity_at: at,
            idle_ms: 0,
            stalled: false,
            runtime: None,
            container_name: None,
            manual: false,
            sign_age_ms: None,
            tool_age_ms: None,
            tool_label: None,
            shortening_context: false,
            work: None,
        }
    }

    fn stamp(secs: u64) -> String {
        wefton_messages::msg_send::message_time::format_time(
            std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs),
        )
        .expect("stamp formats")
    }

    fn texts(replies: &[TerminalReply]) -> Vec<String> {
        replies.iter().map(|reply| reply.text.clone()).collect()
    }

    #[test]
    fn an_ended_turn_notice_goes_once_the_seat_settled_later() {
        let store = wefton_testkit::store::FakeStore::new();
        store.seed(
            "settled-replies",
            row(
                "reply-1",
                SEAT,
                &notice_text("reply-1", "turn_limit", "OLD-NOTICE-9k"),
                Some(&stamp(1_700_000_000)),
            ),
        );
        store.seed(
            "settled-replies",
            row(
                "reply-2",
                SEAT,
                "the later answer",
                Some(&stamp(1_700_000_100)),
            ),
        );
        let replies = read_settled_replies(&store, PROJECT, None, &[]).expect("reads");
        assert_eq!(texts(&replies), ["the later answer (unparsed)"]);
    }

    #[test]
    fn an_ended_turn_notice_goes_while_the_later_turn_runs() {
        let store = wefton_testkit::store::FakeStore::new();
        store.seed(
            "settled-replies",
            row(
                "reply-1",
                SEAT,
                &notice_text("reply-1", "turn_limit", "OLD-NOTICE-9k"),
                Some(&stamp(1_700_000_000)),
            ),
        );
        let runs = [running(SEAT, 1_700_000_100)];
        let replies = read_settled_replies(&store, PROJECT, None, &runs).expect("reads");
        assert!(
            replies.is_empty(),
            "running later turn drops it: {:?}",
            texts(&replies)
        );
    }

    #[test]
    fn a_lingering_row_of_the_ended_turn_keeps_its_notice() {
        let store = wefton_testkit::store::FakeStore::new();
        store.seed(
            "settled-replies",
            row(
                "reply-1",
                SEAT,
                &notice_text("reply-1", "turn_limit", "FRESH-NOTICE-2q"),
                Some(&stamp(1_700_000_100)),
            ),
        );
        let runs = [running(SEAT, 1_700_000_000)];
        let replies = read_settled_replies(&store, PROJECT, None, &runs).expect("reads");
        assert_eq!(texts(&replies), ["FRESH-NOTICE-2q"]);
    }

    #[test]
    fn another_seat_never_drops_the_notice() {
        let store = wefton_testkit::store::FakeStore::new();
        store.seed(
            "settled-replies",
            row(
                "reply-1",
                SEAT,
                &notice_text("reply-1", "turn_limit", "OLD-NOTICE-9k"),
                Some(&stamp(1_700_000_000)),
            ),
        );
        store.seed(
            "settled-replies",
            row(
                "reply-2",
                OTHER,
                "someone else",
                Some(&stamp(1_700_000_100)),
            ),
        );
        let runs = [running(OTHER, 1_700_000_100)];
        let replies = read_settled_replies(&store, PROJECT, None, &runs).expect("reads");
        assert_eq!(
            texts(&replies),
            ["someone else (unparsed)", "OLD-NOTICE-9k"]
        );
    }

    #[test]
    fn other_failure_notices_and_replies_stay() {
        let store = wefton_testkit::store::FakeStore::new();
        store.seed(
            "settled-replies",
            row(
                "reply-1",
                SEAT,
                &notice_text("reply-1", "rate_limited", "RATE-NOTICE-4w"),
                Some(&stamp(1_700_000_000)),
            ),
        );
        store.seed(
            "settled-replies",
            row(
                "reply-2",
                SEAT,
                "the later answer",
                Some(&stamp(1_700_000_100)),
            ),
        );
        let replies = read_settled_replies(&store, PROJECT, None, &[]).expect("reads");
        assert_eq!(
            texts(&replies),
            ["the later answer (unparsed)", "RATE-NOTICE-4w"]
        );
    }

    #[test]
    fn unreadable_stamps_keep_the_notice() {
        let store = wefton_testkit::store::FakeStore::new();
        store.seed(
            "settled-replies",
            row(
                "reply-1",
                SEAT,
                &notice_text("reply-1", "turn_limit", "OLD-NOTICE-9k"),
                None,
            ),
        );
        store.seed(
            "settled-replies",
            row(
                "reply-2",
                SEAT,
                "the later answer",
                Some(&stamp(1_700_000_100)),
            ),
        );
        store.seed(
            "settled-replies",
            row(
                "reply-3",
                SEAT,
                &notice_text("reply-3", "turn_limit", "ODD-STAMP-5e"),
                Some("12-26 10:00"),
            ),
        );
        let replies = read_settled_replies(&store, PROJECT, None, &[]).expect("reads");
        assert_eq!(
            texts(&replies),
            [
                "ODD-STAMP-5e",
                "the later answer (unparsed)",
                "OLD-NOTICE-9k"
            ]
        );
    }
}

#[cfg(test)]
mod workertext_tests {
    use super::*;

    #[test]
    fn terminal_and_refused_writers_escape_controls_and_scrub_secrets() {
        let secret = concat!("s", "k-", "0123456789abcdefghijklmnopqrstuvwxyz012345");
        let mut out = Vec::new();
        let replies = [TerminalReply {
            seq: 1,
            task_id: Some("t\x1b[2J".into()),
            from: "ag\x1b[31m\nFORGED".into(),
            settled_at: "now\r".into(),
            text: format!("hi\x1b[2J\nsecret={secret}"),
        }];
        write_terminal_section(&mut out, &replies).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(!text.contains('\x1b'), "{text:?}");
        assert!(!text.contains('\r'), "{text:?}");
        assert!(!text.contains("\nFORGED"), "{text:?}");
        assert!(!text.contains(secret), "{text:?}");
        assert!(text.contains("\\x1b[2J"), "{text:?}");

        let mut refused_out = Vec::new();
        write_refused_section(
            &mut refused_out,
            &[RefusedReport {
                seq: 2,
                task_id: "t1".into(),
                reason: "r".into(),
                text: format!("line\nFORGED\x1b[2J {secret}"),
            }],
        )
        .unwrap();
        let refused_text = String::from_utf8(refused_out).unwrap();
        assert!(!refused_text.contains('\x1b'), "{refused_text:?}");
        assert!(!refused_text.contains("\nFORGED"), "{refused_text:?}");
        assert!(!refused_text.contains(secret), "{refused_text:?}");
    }
}
