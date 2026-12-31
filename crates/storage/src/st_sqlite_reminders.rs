//! Index the next notification computed from each task or promise.

use rusqlite::Connection;
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::reminders::{Candidate, Kind, Query};

use super::{decode, sqlite_engine};

const PROJECT: &str = "CASE WHEN json_valid(body) THEN json_extract(body,'$.projectId') END";
const TASK_OPEN: &str = "json_extract(body,'$.state') IN ('PENDING','READY','ASSIGNED','IN_PROGRESS','REPORTED','VERIFIED')";
const DUE_ROWS: &str = "collection IN ('tasks','promises')";
const HANDOVER_ROWS: &str = "collection='tasks'";
const HANDOVER_UNSTARTED: &str = "json_extract(body,'$.state') IN ('PENDING','READY','ASSIGNED')";

fn due_time() -> String {
    format!(
        "CASE WHEN json_valid(body) THEN CASE
          WHEN json_type(body,'$.dueAt')='integer'
           AND json_type(body,'$.dueSince')='integer'
           AND coalesce(json_extract(body,'$.dueStage'),'')!='overdue'
           AND ((collection='tasks' AND {TASK_OPEN})
             OR (collection='promises' AND coalesce(json_extract(body,'$.done'),0)=0))
          THEN json_extract(body,'$.dueAt') -
           CASE WHEN json_extract(body,'$.dueStage')='warned' THEN 0
                ELSE max(0,json_extract(body,'$.dueAt')-json_extract(body,'$.dueSince'))/10
           END END END",
    )
}

fn handover_time() -> String {
    format!(
        "CASE WHEN json_valid(body) THEN CASE
          WHEN {TASK_OPEN} AND json_extract(body,'$.handoverReminderPending')=1
          THEN coalesce(json_extract(body,'$.handoverMove.at'), CASE
           WHEN json_extract(body,'$.handovers[#-1].toSeat')=json_extract(body,'$.assignee')
           AND json_extract(body,'$.handovers[#-1].epochTo')=json_extract(body,'$.ownerEpoch')
           AND json_type(body,'$.handovers[#-1].fromSeat')='text'
           THEN json_extract(body,'$.handovers[#-1].at') END) END END",
    )
}

pub(in crate::st_store) fn install(db: &Connection) -> Result<(), WeftonError> {
    let due = due_time();
    let handover = handover_time();
    db.execute_batch(&format!(
        "CREATE INDEX IF NOT EXISTS reminder_due
            ON records(({PROJECT}),({due}),id)
            WHERE {DUE_ROWS} AND ({due}) IS NOT NULL;
         CREATE INDEX IF NOT EXISTS reminder_handover
            ON records(({PROJECT}),({handover}),id)
            WHERE {HANDOVER_ROWS} AND ({handover}) IS NOT NULL;"
    ))
    .map_err(sqlite_engine::sqlite_error)
}

fn scan_sql() -> String {
    let due = due_time();
    let handover = handover_time();
    let range = |predicate: &str, time: &str, cutoff: &str, label: &str| {
        format!(
            "SELECT id,version,body,{label} AS kind
             FROM records WHERE {predicate} AND ({PROJECT})=?1
                AND ({time}) IS NOT NULL AND ({time})<={cutoff}
             ORDER BY ({time}),id LIMIT ?4"
        )
    };
    // The separate LIMITs give handovers a turn even with a backlog of due dates.
    format!(
        "SELECT * FROM ({}) UNION ALL SELECT * FROM ({})",
        range(DUE_ROWS, &due, "?2", "collection"),
        range(
            &format!("{HANDOVER_ROWS} AND {HANDOVER_UNSTARTED}"),
            &handover,
            "?3",
            "'handover'"
        ),
    )
}

pub(super) fn read(db: &Connection, query: Query<'_>) -> Result<Vec<Candidate>, WeftonError> {
    let sql = scan_sql();
    let mut statement = db.prepare(&sql).map_err(sqlite_engine::sqlite_error)?;
    let mut rows = statement
        .query(rusqlite::params![
            query.project,
            query.due_before,
            query.handover_before,
            i64::try_from(query.limit).unwrap_or(i64::MAX),
        ])
        .map_err(sqlite_engine::sqlite_error)?;
    let mut out = Vec::new();
    while let Some(item) = rows.next().map_err(sqlite_engine::sqlite_error)? {
        let id = item.get(0).map_err(sqlite_engine::sqlite_error)?;
        let version = item.get(1).map_err(sqlite_engine::sqlite_error)?;
        let body: String = item.get(2).map_err(sqlite_engine::sqlite_error)?;
        let kind = match item
            .get_ref(3)
            .map_err(sqlite_engine::sqlite_error)?
            .as_str()
        {
            Ok("handover") => Kind::Handover,
            Ok("tasks") => Kind::TaskDue,
            _ => Kind::PromiseDue,
        };
        let row = decode(id, version, body)?;
        out.push(Candidate { kind, row });
    }
    Ok(out)
}

#[cfg(test)]
#[test]
fn promises_reminder_round_uses_both_range_indexes() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE records (collection TEXT, id TEXT, version INTEGER, body TEXT);",
    )
    .unwrap();
    install(&db).unwrap();
    let sql = format!("EXPLAIN QUERY PLAN {}", scan_sql());
    let mut plan = db.prepare(&sql).unwrap();
    let steps: Vec<String> = plan
        .query_map(rusqlite::params!["p", 7, "", 1], |row| row.get(3))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for index in ["reminder_due", "reminder_handover"] {
        assert!(
            steps
                .iter()
                .any(|step| step.starts_with("SEARCH records USING INDEX") && step.contains(index)),
            "{steps:?}"
        );
    }
    assert!(
        !steps.iter().any(|step| step.starts_with("SCAN records")),
        "{steps:?}"
    );
}
