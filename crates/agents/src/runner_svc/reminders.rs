use super::{RunnerRequest, RunnerService, daemon};
use std::{collections::BTreeMap, time::Duration};
use wefton_foundation::{
    core_error::{ErrorCode, JsonValue, WeftonError},
    deadline,
    next_command::command,
};
use wefton_state_ports::{
    leader_inbox::Notice,
    reminders::{
        Candidate, HANDOVER_PENDING, Kind, PROMISES, Query, due_notice_prefix, number,
        pending_handover, text,
    },
    store::{AuditedChange, RecordReader, StoredRecord},
};

const PAGE: usize = 16;

pub(super) fn waiting(store: RecordReader<'_>, project: &str) -> Result<bool, WeftonError> {
    Ok(!store
        .reminders(Query {
            project,
            due_before: i64::MAX,
            handover_before: "9999-12-31T23:59:59.999Z",
            limit: 1,
        })?
        .is_empty())
}

pub(super) fn round(runner: &RunnerService, request: &RunnerRequest) -> Result<(), WeftonError> {
    let project = &request.project_id;
    let now = runner._clock.now();
    let Some(now_ms) = deadline::unix_ms(now) else {
        return Ok(());
    };
    let cutoff = now.checked_sub(Duration::from_millis(daemon::interval_ms(request).max(1)));
    let cutoff = cutoff.and_then(wefton_messages::msg_send::message_time::format_time);
    let store = runner._state.store();
    let candidates = store.reminders(Query {
        project,
        due_before: now_ms,
        handover_before: cutoff.as_deref().unwrap_or(""),
        limit: PAGE,
    })?;
    for Candidate { kind, mut row } in candidates {
        let notice = match kind {
            Kind::TaskDue | Kind::PromiseDue => due_notice(project, &mut row, kind, now_ms),
            Kind::Handover => handover_notice(project, &mut row, now_ms),
        };
        let Some(notice) = notice else { continue };
        let collection = if matches!(kind, Kind::PromiseDue) {
            PROMISES
        } else {
            "tasks"
        };
        let reason = notice.kind.clone();
        let result = daemon::queue_notice_with_change(
            runner,
            project,
            "runner.reminder",
            "system:runner",
            &reason,
            BTreeMap::new(),
            notice,
            Some(AuditedChange::Replace {
                collection: collection.into(),
                record: row,
            }),
        );
        // A task may finish, start in the new seat, or receive a new deadline
        // after the indexed read. The batch checks its version and publishes
        // nothing in that case. The next round sees the new state.
        if let Err(error) = result
            && error.code != ErrorCode::Conflict
        {
            return Err(error);
        }
    }
    Ok(())
}

fn next(project: &str, group: &str, action: &str, id: &str) -> String {
    command(&[group, action, id, "--project", project].map(str::to_owned))
}

fn due_notice(project: &str, row: &mut StoredRecord, kind: Kind, now: i64) -> Option<Notice> {
    let due = number(&row.fields, "dueAt")?;
    let overdue = now >= due;
    let at = deadline::display(due);
    let id = &row.id;
    let (collection, subject, zh_subject, next) = if matches!(kind, Kind::PromiseDue) {
        let words = text(&row.fields, "text")?;
        (
            PROMISES,
            format!("Promise {id} ({words})"),
            format!("承諾 {id}（{words}）"),
            next(project, "promise", "done", id),
        )
    } else {
        (
            "tasks",
            format!("Task {id}"),
            format!("任務 {id}"),
            next(project, "task", "show", id),
        )
    };
    let (stage, kind, status, zh_status) = if overdue {
        (
            "overdue",
            "deadline_overdue",
            "was due",
            "已逾期，原定到期時間",
        )
    } else {
        (
            "warned",
            "deadline_soon",
            "is due soon at",
            "即將到期，預定到期時間",
        )
    };
    row.fields
        .insert("dueStage".into(), JsonValue::String(stage.into()));
    Some(Notice {
        id: format!(
            "{}{}:{stage}",
            due_notice_prefix(collection, id),
            row.version
        ),
        kind: kind.into(),
        agent: text(&row.fields, "assignee")
            .unwrap_or("system:runner")
            .into(),
        text: format!("{subject} {status} {at}. {next}\n{zh_subject}{zh_status}為 {at}。{next}"),
        at_ms: u64::try_from(now).unwrap_or(0),
    })
}

fn handover_notice(project: &str, row: &mut StoredRecord, now: i64) -> Option<Notice> {
    let moved = pending_handover(&row.fields)?;
    let (from, to, epoch) = (moved.from, moved.to, moved.epoch);
    let moved_at = moved.at_ms()?;
    let at = deadline::display(moved_at);
    let id = &row.id;
    let next = next(project, "task", "show", id);
    let notice = Notice {
        id: format!("handover:{id}:{epoch}:{moved_at}:{}", row.version),
        kind: "handover_unstarted".into(),
        agent: to.into(),
        text: format!(
            "Task {id} moved from {from} to {to} at {at}. The new seat has not started it. {next}\n任務 {id} 已於 {at} 從 {from} 移交給 {to}，新席位尚未開始。{next}"
        ),
        at_ms: u64::try_from(now).unwrap_or(0),
    };
    // False means it has been queued once. Keep the marker until this seat
    // accepts the assignment so an already queued notice can retire too.
    row.fields
        .insert(HANDOVER_PENDING.into(), JsonValue::Bool(false));
    Some(notice)
}
