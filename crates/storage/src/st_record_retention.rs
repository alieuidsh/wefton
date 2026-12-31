use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::StoredRecord;

#[derive(Debug, Default, Clone)]
pub struct ProtectSet {
    pub busy_agent_ids: BTreeSet<String>,
}
#[derive(Debug, Default, Clone)]
pub struct CollectionPruneReport {
    pub pruned: Vec<String>,
    pub kept: usize,
    pub kept_by_reason: BTreeMap<String, usize>,
    pub batch_exhausted: bool,
    pub skipped_reason: Option<String>,
    pub error: Option<WeftonError>,
}
#[derive(Debug, Default, Clone)]
pub struct RecordPruneReport {
    pub collections: BTreeMap<String, CollectionPruneReport>,
}
pub fn protected_fields(fields: &BTreeMap<String, JsonValue>) -> bool {
    ["pending_audit", "pendingAudit"]
        .iter()
        .any(|key| fields.get(*key).is_some_and(|v| *v != JsonValue::Null))
        || ["decisionAudit", "decision_audit"].iter().any(|key| {
            fields.get(*key).is_some_and(|v| {
                !matches!(v, JsonValue::Null)
                    && !matches!(v, JsonValue::String(s) if s == "durable")
            })
        })
}
fn string<'a>(fields: &'a BTreeMap<String, JsonValue>, names: &[&str]) -> Option<&'a str> {
    names.iter().find_map(|name| match fields.get(*name) {
        Some(JsonValue::String(s)) => Some(s.as_str()),
        _ => None,
    })
}
pub(crate) fn terminal(record: &StoredRecord, collection: &str) -> bool {
    let names: &[&str] = match collection {
        "approvals" => &["decision", "status"],
        "messages" => &["delivery_state"],
        _ => &["state"],
    };
    let state = string(&record.fields, names);
    match collection {
        "tasks" => matches!(state, Some("DONE" | "FAILED" | "CANCELLED")),
        "messages" => matches!(
            state,
            Some("ACKNOWLEDGED" | "FAILED" | "EXPIRED" | "WITHDRAWN")
        ),
        "approvals" => matches!(state, Some("APPROVED" | "DENIED" | "EXPIRED" | "REVOKED")),
        _ => true,
    }
}
fn nanos(value: &JsonValue) -> Option<i128> {
    match value {
        JsonValue::Number(JsonNumber::Signed(n)) => Some(i128::from(*n) * 1_000_000),
        JsonValue::Number(JsonNumber::Unsigned(n)) => Some(i128::from(*n) * 1_000_000),
        JsonValue::Number(JsonNumber::Float(n)) if n.is_finite() => {
            Some((*n * 1_000_000.0) as i128)
        }
        JsonValue::String(s) => parse_time(s),
        _ => None,
    }
}
fn parse_time(s: &str) -> Option<i128> {
    let b = s.as_bytes();
    if b.len() < 20
        || b.get(4) != Some(&b'-')
        || b.get(7) != Some(&b'-')
        || !matches!(b.get(10), Some(b'T' | b't'))
        || b.get(13) != Some(&b':')
        || b.get(16) != Some(&b':')
    {
        return None;
    }
    let number = |a, z| {
        let part = s.get(a..z)?;
        if !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        part.parse::<i64>().ok()
    };
    let (year, month, day, hour, minute, second) = (
        number(0, 4)?,
        number(5, 7)?,
        number(8, 10)?,
        number(11, 13)?,
        number(14, 16)?,
        number(17, 19)?,
    );
    let days = match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => return None,
    };
    if day < 1 || day > days || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let mut pos = 19;
    let mut fraction = 0_i64;
    if b.get(pos) == Some(&b'.') {
        pos += 1;
        let start = pos;
        while b.get(pos).is_some_and(u8::is_ascii_digit) {
            pos += 1;
        }
        if pos == start {
            return None;
        }
        for i in 0..9 {
            fraction = fraction * 10
                + b.get(start + i)
                    .filter(|_| start + i < pos)
                    .map_or(0, |c| i64::from(c - b'0'));
        }
        if pos > start + 9 && b[start + 9..pos].iter().any(|b| *b != b'0') {
            fraction += 1;
        }
    }
    let offset = match b.get(pos) {
        Some(b'Z' | b'z') if pos + 1 == b.len() => 0,
        Some(sign @ (b'+' | b'-')) if pos + 6 == b.len() && b[pos + 3] == b':' => {
            let h = number(pos + 1, pos + 3)?;
            let m = number(pos + 4, pos + 6)?;
            if h > 23 || m > 59 {
                return None;
            }
            (h * 60 + m) * 60 * if *sign == b'+' { 1 } else { -1 }
        }
        _ => return None,
    };
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let civil = era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468;
    Some(
        i128::from(civil * 86400 + hour * 3600 + minute * 60 + second - offset) * 1_000_000_000
            + i128::from(fraction),
    )
}
fn timestamp(record: &StoredRecord) -> Option<i128> {
    ["updatedAt", "updated_at", "createdAt", "created_at"]
        .iter()
        .find_map(|k| record.fields.get(*k))
        .and_then(nanos)
}
pub(crate) fn message_timestamp(record: &StoredRecord) -> Option<i128> {
    let field = match string(&record.fields, &["delivery_state"]) {
        Some("ACKNOWLEDGED") => "acknowledged_at",
        Some("FAILED") => "failed_at",
        Some("EXPIRED") => "expired_at",
        Some("WITHDRAWN") => "withdrawn_at",
        _ => return None,
    };
    record
        .fields
        .get(field)
        .or_else(|| record.fields.get("queued_at"))
        .and_then(nanos)
}
pub(crate) fn busy(fields: &BTreeMap<String, JsonValue>, protect: &ProtectSet) -> bool {
    [
        "agentId",
        "agent_id",
        "assignee",
        "assigneeId",
        "from",
        "to",
        "requestedBy",
    ]
    .iter()
    .filter_map(|key| string(fields, &[*key]))
    .any(|id| {
        protect.busy_agent_ids.contains(id)
            || protect
                .busy_agent_ids
                .contains(id.strip_prefix("agent:").unwrap_or(id))
    })
}
fn approval_finished(record: &StoredRecord, now_ns: i128) -> bool {
    if matches!(record.fields.get("standing"), Some(JsonValue::Bool(true))) {
        return false;
    }
    if string(&record.fields, &["decision"]) != Some("APPROVED") {
        return terminal(record, "approvals");
    }
    ["consumedAt", "revokedAt"].iter().any(|key| {
        record
            .fields
            .get(*key)
            .is_some_and(|v| !matches!(v, JsonValue::Null))
    }) || record
        .fields
        .get("expiresAt")
        .and_then(nanos)
        .is_some_and(|expiry| expiry <= now_ns)
}
fn limit(limits: &JsonValue, key: &str, default: u64) -> u64 {
    let JsonValue::Object(root) = limits else {
        return default;
    };
    let retention = match root.get("retention") {
        Some(JsonValue::Object(v)) => v,
        _ => root,
    };
    let host = match retention.get("host") {
        Some(JsonValue::Object(v)) if key == "run_log_days" => v,
        _ => retention,
    };
    match host.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
        Some(JsonValue::Number(JsonNumber::Signed(n))) if *n >= 0 => *n as u64,
        _ => default,
    }
}
pub(crate) fn expiry(record: &StoredRecord) -> Option<i128> {
    record.fields.get("expiresAt").and_then(nanos).or_else(|| {
        match record.fields.get("expiresAtNanos") {
            Some(JsonValue::String(s)) => s.parse::<i128>().ok(),
            _ => None,
        }
    })
}
pub(crate) fn referenced_message(task: &StoredRecord) -> Option<&str> {
    match task.fields.get("directiveSource") {
        Some(JsonValue::Object(source)) => string(source, &["messageId", "sourceId"]),
        _ => None,
    }
}

pub fn prune_project_records(
    store: &crate::st_store::FileStore,
    effective_limits: &JsonValue,
    protect: &ProtectSet,
    now: SystemTime,
    dry_run: bool,
) -> Result<RecordPruneReport, WeftonError> {
    let now_ns = match now.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i128,
        Err(e) => -(e.duration().as_nanos() as i128),
    };
    let tasks = match crate::st_store::sqlite_prune::snapshot(store, "tasks") {
        Ok(tasks) => tasks,
        Err(error) if error.message.contains("retention record limit reached") => {
            let mut report = RecordPruneReport::default();
            for collection in ["tasks", "messages", "approvals", "runtime-probes"] {
                let mut entry = CollectionPruneReport {
                    skipped_reason: Some("open_task_snapshot_over_cap".into()),
                    ..Default::default()
                };
                entry
                    .kept_by_reason
                    .insert("open_task_snapshot_over_cap".into(), 1);
                report.collections.insert(collection.into(), entry);
            }
            return Ok(report);
        }
        Err(error) => return Err(error),
    };
    let open: BTreeSet<_> = tasks
        .iter()
        .filter(|task| !terminal(task, "tasks"))
        .map(|task| task.id.clone())
        .collect();
    let mut protected_tasks = BTreeSet::new();
    for task in tasks.iter().filter(|task| open.contains(&task.id)) {
        if let Some(JsonValue::Array(deps)) = task.fields.get("dependencies") {
            for dep in deps {
                if let JsonValue::String(id) = dep {
                    protected_tasks.insert(id.clone());
                }
            }
        }
    }
    let messages: BTreeSet<_> = tasks
        .iter()
        .filter(|task| open.contains(&task.id))
        .filter_map(referenced_message)
        .map(str::to_owned)
        .collect();
    let mut report = RecordPruneReport::default();
    for (collection, days) in [
        ("messages", limit(effective_limits, "messages_days", 7)),
        ("approvals", limit(effective_limits, "approvals_days", 14)),
        ("runtime-probes", 1),
        ("tasks", limit(effective_limits, "tasks_days", 14)),
    ] {
        let counts = std::cell::RefCell::new(CollectionPruneReport::default());
        let protection_counts = crate::st_store::sqlite_prune::ProtectionCounts::default();
        let selected_count = std::cell::Cell::new(0_usize);
        let batch_exhausted = std::cell::Cell::new(false);
        let guards = vec![("tasks", tasks.as_slice())];

        let live_messages_never_pruned = collection == "messages";
        let ids = crate::st_store::sqlite_prune::prune_guarded(
            store,
            collection,
            &|record| {
                let fields = &record.fields;
                let reason = if protected_fields(fields) {
                    Some("pending_audit")
                } else if busy(fields, protect) {
                    Some("busy_agent")
                } else if string(fields, &["taskId", "task_id"]).is_some_and(|id| open.contains(id))
                    || (collection == "messages" && messages.contains(&record.id))
                    || (collection == "tasks" && protected_tasks.contains(&record.id))
                    || (collection == "tasks"
                        && matches!(fields.get("reviews"), Some(JsonValue::Array(reviews)) if reviews.iter().any(|review| matches!(review, JsonValue::Object(review) if string(review, &["state"]) == Some("PENDING") || string(review, &["verdict"]) == Some("PENDING")))))
                {
                    Some("open_task")
                } else if (collection == "approvals" && !approval_finished(record, now_ns))
                    || !terminal(record, collection)
                {
                    Some("not_terminal")
                } else if collection == "runtime-probes" && string(fields, &["runtime"]).is_none() {
                    Some("no_timestamp")
                } else {
                    let stamp = if collection == "runtime-probes" {
                        expiry(record)
                    } else if collection == "messages" {
                        message_timestamp(record)
                    } else {
                        timestamp(record)
                    };
                    match stamp {
                        None => Some("no_timestamp"),
                        Some(t)
                            if now_ns.saturating_sub(t)
                                <= i128::from(days) * 86_400_000_000_000 =>
                        {
                            Some("within_limit")
                        }
                        _ => None,
                    }
                };
                if let Some(reason) = reason {
                    let mut c = counts.borrow_mut();
                    c.kept += 1;
                    *c.kept_by_reason.entry(reason.into()).or_default() += 1;
                    false
                } else {
                    selected_count.set(selected_count.get() + 1);
                    true
                }
            },
            dry_run || live_messages_never_pruned,
            &guards,
            Some(&protection_counts),
            Some(&batch_exhausted),
        );
        let mut result = counts.into_inner();
        result.batch_exhausted = batch_exhausted.get();
        if protection_counts.pending.get() != 0 {
            result.kept += protection_counts.pending.get();
            *result
                .kept_by_reason
                .entry("pending_audit".into())
                .or_default() += protection_counts.pending.get();
        }
        if protection_counts.open_task.get() != 0 {
            result.kept += protection_counts.open_task.get();
            *result.kept_by_reason.entry("open_task".into()).or_default() +=
                protection_counts.open_task.get();
        }
        if protection_counts.newest.get() != 0 {
            result.kept += protection_counts.newest.get();
            *result
                .kept_by_reason
                .entry("newest_runtime".into())
                .or_default() += protection_counts.newest.get();
        }
        match ids {
            Ok(ids) => {
                result.pruned = ids;
                if live_messages_never_pruned {
                    result.pruned = Vec::new();
                }
            }
            Err(error) if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "audit_pending_sources_unavailable") =>
            {
                result.kept += selected_count.get();
                result
                    .kept_by_reason
                    .insert("unknown_pending".into(), selected_count.get().max(1));
                result.skipped_reason = Some("unknown_pending".into());
            }
            Err(error) => result.error = Some(error),
        }
        report.collections.insert(collection.into(), result);
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::st_store::{FileStoreOptions, open_file_store};
    use std::time::Duration;
    use wefton_state_ports::store::{InsertRecord, StorePort};

    fn text(s: &str) -> JsonValue {
        JsonValue::String(s.into())
    }
    #[test]
    fn dg_db_a1_terminal_wire_values() {
        for (collection, field, states) in [
            ("tasks", "state", &["DONE", "FAILED", "CANCELLED"][..]),
            (
                "messages",
                "delivery_state",
                &["ACKNOWLEDGED", "FAILED", "EXPIRED", "WITHDRAWN"][..],
            ),
            (
                "approvals",
                "decision",
                &["APPROVED", "DENIED", "EXPIRED", "REVOKED"][..],
            ),
        ] {
            let mut row = StoredRecord {
                id: "id".into(),
                version: 1,
                fields: BTreeMap::new(),
            };
            for state in states {
                row.fields.insert(field.into(), text(state));
                assert!(terminal(&row, collection));
            }
            row.fields.insert(field.into(), text("PENDING"));
            assert!(!terminal(&row, collection));
        }
    }
    fn record(store: &dyn StorePort, collection: &str, id: &str, fields: Vec<(&str, JsonValue)>) {
        store
            .insert(
                collection,
                &InsertRecord {
                    id: id.into(),
                    fields: fields.into_iter().map(|(k, v)| (k.into(), v)).collect(),
                },
            )
            .expect("insert");
    }
    #[test]
    fn dg_db_fix1_real_dependencies_messages_and_approvals() {
        let dir = tempfile::Builder::new()
            .prefix("fix 中文 ")
            .tempdir()
            .expect("dir");
        let store = open_file_store(FileStoreOptions {
            dir: dir.path().join("projects").join("p"),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        let old = text("1970-03-22T00:00:00.000Z");
        let now = UNIX_EPOCH + Duration::from_secs(100 * 86400);
        record(
            &store,
            "tasks",
            "dependency",
            vec![("state", text("DONE")), ("updatedAt", old.clone())],
        );
        record(
            &store,
            "tasks",
            "waiter",
            vec![
                ("state", text("PENDING")),
                ("dependencies", JsonValue::Array(vec![text("dependency")])),
            ],
        );
        record(
            &store,
            "tasks",
            "queued-task",
            vec![("state", text("DONE")), ("updatedAt", old.clone())],
        );
        record(
            &store,
            "tasks",
            "review-task",
            vec![("state", text("DONE")), ("updatedAt", old.clone())],
        );
        record(
            &store,
            "tasks",
            "busy-task",
            vec![
                ("state", text("DONE")),
                ("updatedAt", old.clone()),
                ("assignee", text("b")),
            ],
        );
        record(
            &store,
            "review-fix-loops",
            "review",
            vec![("status", text("open")), ("task_id", text("review-task"))],
        );
        record(
            &store,
            "messages",
            "queued",
            vec![
                ("delivery_state", text("QUEUED")),
                ("task_id", text("queued-task")),
                ("queued_at", old.clone()),
            ],
        );
        record(
            &store,
            "messages",
            "closed",
            vec![
                ("delivery_state", text("ACKNOWLEDGED")),
                ("queued_at", old.clone()),
                ("from", text("agent:b")),
            ],
        );
        record(
            &store,
            "messages",
            "prunable",
            vec![
                ("delivery_state", text("ACKNOWLEDGED")),
                ("queued_at", old.clone()),
                ("from", text("other")),
            ],
        );
        record(
            &store,
            "approvals",
            "live",
            vec![
                ("decision", text("APPROVED")),
                ("createdAt", old.clone()),
                ("expiresAt", text("1971-01-01T00:00:00.000Z")),
            ],
        );
        record(
            &store,
            "approvals",
            "used",
            vec![
                ("decision", text("APPROVED")),
                ("createdAt", old.clone()),
                ("expiresAt", text("1971-01-01T00:00:00.000Z")),
                ("consumedAt", old.clone()),
            ],
        );
        record(
            &store,
            "approvals",
            "busy-approval",
            vec![
                ("decision", text("DENIED")),
                ("createdAt", old.clone()),
                ("requestedBy", text("agent:b")),
            ],
        );
        let protect = ProtectSet {
            busy_agent_ids: ["b".into()].into_iter().collect(),
        };
        let report = prune_project_records(
            &store,
            &JsonValue::Object(Default::default()),
            &protect,
            now,
            false,
        )
        .expect("prune");
        assert!(store.get("tasks", "dependency").expect("get").is_some());
        assert!(store.get("tasks", "queued-task").expect("get").is_some());
        assert!(store.get("tasks", "review-task").expect("get").is_some());
        assert!(store.get("tasks", "busy-task").expect("get").is_some());
        assert!(store.get("messages", "closed").expect("get").is_some());

        assert!(store.get("messages", "prunable").expect("get").is_some());
        assert!(report.collections["messages"].pruned.is_empty());
        assert!(store.get("approvals", "live").expect("get").is_some());
        assert!(store.get("approvals", "used").expect("get").is_none());
        assert!(
            store
                .get("approvals", "busy-approval")
                .expect("get")
                .is_some()
        );
        assert_eq!(report.collections["tasks"].kept_by_reason["open_task"], 3);
    }
    #[test]
    fn dg_db_fix1_partial_report_preserves_prior_entries() {
        let dir = tempfile::Builder::new()
            .prefix("partial 中文 ")
            .tempdir()
            .expect("dir");
        let store = open_file_store(FileStoreOptions {
            dir: dir.path().join("projects").join("p"),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        record(
            &store,
            "messages",
            "m",
            vec![
                ("delivery_state", text("ACKNOWLEDGED")),
                ("queued_at", text("1970-03-22T00:00:00.000Z")),
            ],
        );
        let db = crate::st_store::sqlite_engine::open(
            &dir.path().join("projects").join("p"),
            Duration::from_secs(2),
            false,
        )
        .expect("open")
        .expect("db");
        db.execute(
            "INSERT INTO records(collection,id,version,body) VALUES('approvals','bad',1,'{')",
            [],
        )
        .expect("corrupt row");
        let report = prune_project_records(
            &store,
            &JsonValue::Object(Default::default()),
            &ProtectSet::default(),
            UNIX_EPOCH + Duration::from_secs(100 * 86400),
            false,
        )
        .expect("partial report");

        assert!(report.collections["messages"].pruned.is_empty());
        assert!(report.collections["approvals"].error.is_some());
        assert!(store.get("messages", "m").expect("get").is_some());
    }
    #[test]
    fn dg_db_a1_retention_rules() {
        let dir = tempfile::Builder::new()
            .prefix("space 中文 ")
            .tempdir()
            .expect("dir");
        let store = open_file_store(FileStoreOptions {
            dir: dir.path().join("projects").join("p"),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        let now = UNIX_EPOCH + Duration::from_secs(100 * 86400);
        let old = text("1970-03-22T00:00:00.000Z");
        for n in 0..10 {
            record(
                &store,
                "tasks",
                &format!("closed{n}"),
                vec![("state", text("DONE")), ("updatedAt", old.clone())],
            );
        }
        for (n, state) in [
            "PENDING",
            "READY",
            "ASSIGNED",
            "IN_PROGRESS",
            "REPORTED",
            "VERIFIED",
        ]
        .iter()
        .enumerate()
        {
            record(
                &store,
                "tasks",
                &format!("open{n}"),
                vec![("state", text(state)), ("updatedAt", old.clone())],
            );
        }
        record(&store, "tasks", "untimed", vec![("state", text("DONE"))]);
        record(
            &store,
            "tasks",
            "reference",
            vec![
                ("state", text("PENDING")),
                (
                    "directiveSource",
                    JsonValue::Object(BTreeMap::from([(
                        "sourceId".into(),
                        text("reverse-message"),
                    )])),
                ),
            ],
        );
        record(
            &store,
            "messages",
            "reverse-message",
            vec![
                ("delivery_state", text("ACKNOWLEDGED")),
                ("queued_at", old.clone()),
            ],
        );
        record(
            &store,
            "messages",
            "open-message",
            vec![
                ("delivery_state", text("ACKNOWLEDGED")),
                ("task_id", text("open0")),
                ("queued_at", old.clone()),
            ],
        );
        record(
            &store,
            "messages",
            "busy",
            vec![
                ("delivery_state", text("FAILED")),
                ("from", text("a")),
                ("queued_at", old.clone()),
            ],
        );
        record(
            &store,
            "messages",
            "pending",
            vec![
                ("delivery_state", text("FAILED")),
                ("queued_at", old.clone()),
            ],
        );
        let db = crate::st_store::sqlite_engine::open(
            &dir.path().join("projects").join("p"),
            Duration::from_secs(2),
            false,
        )
        .expect("open")
        .expect("db");
        db.execute_batch("UPDATE records SET protected_pending=1 WHERE collection='messages' AND id='pending'; INSERT INTO pending_sources(collection,record_id,batch_key,obligation_key) VALUES('messages','pending','batch','obligation');").expect("pending");
        for n in 0..5 {
            record(
                &store,
                "runtime-probes",
                &format!("p{n}"),
                vec![
                    ("runtime", text("r")),
                    (
                        "expiresAtNanos",
                        text(&((70_i128 + n) * 86400 * 1_000_000_000).to_string()),
                    ),
                    (
                        "observedAtNanos",
                        text(&((69_i128 + n) * 86400 * 1_000_000_000).to_string()),
                    ),
                ],
            );
        }
        let protect = ProtectSet {
            busy_agent_ids: ["a".to_string()].into_iter().collect(),
        };
        let limits = JsonValue::Object(Default::default());
        let dry = prune_project_records(&store, &limits, &protect, now, true).expect("dry");
        assert_eq!(dry.collections["tasks"].pruned.len(), 10);
        assert_eq!(dry.collections["tasks"].kept_by_reason["not_terminal"], 7);
        assert_eq!(dry.collections["tasks"].kept_by_reason["no_timestamp"], 1);
        assert_eq!(dry.collections["messages"].kept_by_reason["open_task"], 2);
        assert_eq!(dry.collections["messages"].kept_by_reason["busy_agent"], 1);
        assert_eq!(
            dry.collections["messages"].kept_by_reason["pending_audit"],
            1
        );
        assert_eq!(dry.collections["runtime-probes"].pruned.len(), 4);
        assert_eq!(store.list("tasks", &|_| true).expect("list").len(), 18);
        let actual = prune_project_records(&store, &limits, &protect, now, false).expect("prune");
        assert_eq!(
            actual.collections["tasks"].pruned,
            dry.collections["tasks"].pruned
        );
        assert_eq!(store.list("tasks", &|_| true).expect("list").len(), 8);
        assert_eq!(parse_time("1970-01-01T01:00:00+01:00"), Some(0));
    }
    #[test]
    fn dg_db_a1_ten_closed_three_open() {
        let dir = tempfile::Builder::new()
            .prefix("three 中文 ")
            .tempdir()
            .expect("dir");
        let store = open_file_store(FileStoreOptions {
            dir: dir.path().join("projects").join("p"),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        let now = UNIX_EPOCH + Duration::from_secs(100 * 86400);
        let old = text("1970-03-22T00:00:00.000Z");
        for n in 0..13 {
            record(
                &store,
                "tasks",
                &format!("t{n}"),
                vec![
                    ("state", text(if n < 10 { "DONE" } else { "PENDING" })),
                    ("updatedAt", old.clone()),
                ],
            );
        }
        let report = prune_project_records(
            &store,
            &JsonValue::Object(Default::default()),
            &ProtectSet::default(),
            now,
            false,
        )
        .expect("prune");
        assert_eq!(report.collections["tasks"].pruned.len(), 10);
        assert_eq!(store.list("tasks", &|_| true).expect("list").len(), 3);
    }
    #[test]
    fn dg_db_fix1_large_project_makes_progress() {
        let dir = tempfile::Builder::new()
            .prefix("large 中文 ")
            .tempdir()
            .expect("dir");
        let path = dir.path().join("projects").join("p");
        let store = open_file_store(FileStoreOptions {
            dir: path.clone(),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        let db = crate::st_store::sqlite_engine::open(&path, Duration::from_secs(2), true)
            .expect("open")
            .expect("db");
        db.execute_batch("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<100001) INSERT INTO records(collection,id,version,body) SELECT 'tasks',printf('t%d',i),1,'{\"state\":\"DONE\",\"updatedAt\":\"1970-03-22T00:00:00.000Z\"}' FROM n;").expect("tasks");
        let limits = JsonValue::Object(Default::default());
        let now = UNIX_EPOCH + Duration::from_secs(100 * 86400);
        let first = prune_project_records(&store, &limits, &ProtectSet::default(), now, false)
            .expect("first");
        let second = prune_project_records(&store, &limits, &ProtectSet::default(), now, false)
            .expect("second");
        assert_eq!(first.collections["tasks"].pruned.len(), 1000);
        assert_eq!(second.collections["tasks"].pruned.len(), 1000);
        assert!(first.collections["tasks"].batch_exhausted);
    }
    #[test]
    fn dg_db_fix1_many_open_tasks_do_not_block_closed_pruning() {
        let dir = tempfile::Builder::new()
            .prefix("many open 中文 ")
            .tempdir()
            .expect("dir");
        let path = dir.path().join("projects").join("p");
        let store = open_file_store(FileStoreOptions {
            dir: path.clone(),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        let db = crate::st_store::sqlite_engine::open(&path, Duration::from_secs(2), true)
            .expect("open")
            .expect("db");
        db.execute_batch("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<100001) INSERT INTO records(collection,id,version,body) SELECT 'tasks',printf('t%d',i),1,'{\"state\":\"PENDING\",\"updatedAt\":\"1970-03-22T00:00:00.000Z\"}' FROM n; INSERT INTO records(collection,id,version,body) VALUES('tasks','done',1,'{\"state\":\"DONE\",\"updatedAt\":\"1970-03-22T00:00:00.000Z\"}');").expect("tasks");
        let limits = JsonValue::Object(Default::default());
        let now = UNIX_EPOCH + Duration::from_secs(100 * 86400);
        for _ in 0..2 {
            let report = prune_project_records(&store, &limits, &ProtectSet::default(), now, false)
                .expect("pass");
            for collection in ["tasks", "messages", "approvals", "runtime-probes"] {
                assert_eq!(
                    report.collections[collection].kept_by_reason["open_task_snapshot_over_cap"],
                    1
                );
                assert!(report.collections[collection].pruned.is_empty());
            }
        }
        assert!(store.get("tasks", "done").expect("get").is_some());
    }
    #[test]
    fn dg_db_fix1_many_expired_probes_advance() {
        let dir = tempfile::Builder::new()
            .prefix("probes 中文 ")
            .tempdir()
            .expect("dir");
        let path = dir.path().join("projects").join("p");
        let store = open_file_store(FileStoreOptions {
            dir: path.clone(),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        let db = crate::st_store::sqlite_engine::open(&path, Duration::from_secs(2), true)
            .expect("open")
            .expect("db");
        db.execute_batch("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<100001) INSERT INTO records(collection,id,version,body) SELECT 'runtime-probes',printf('p%d',i),1,json_object('runtime','r','expiresAtNanos',CAST((70+i%3)*86400*1000000000 AS TEXT),'observedAtNanos',CAST((69+i%3)*86400*1000000000 AS TEXT)) FROM n;").expect("probes");
        let now = UNIX_EPOCH + Duration::from_secs(100 * 86400);
        let limits = JsonValue::Object(Default::default());
        for _ in 0..2 {
            let report = prune_project_records(&store, &limits, &ProtectSet::default(), now, false)
                .expect("pass");
            assert!(!report.collections["runtime-probes"].pruned.is_empty());
        }
    }
    #[test]
    fn dg_db_fix1_malformed_probe_does_not_keep_other_old_rows() {
        let dir = tempfile::Builder::new()
            .prefix("malformed 中文 ")
            .tempdir()
            .expect("dir");
        let store = open_file_store(FileStoreOptions {
            dir: dir.path().join("projects").join("p"),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        for (id, observed, expires) in [
            ("bad", "10", "invalid"),
            ("old", "2", "3"),
            ("new", "4", "5"),
        ] {
            record(
                &store,
                "runtime-probes",
                id,
                vec![
                    ("runtime", text("r")),
                    ("observedAtNanos", text(observed)),
                    ("expiresAtNanos", text(expires)),
                ],
            );
        }
        let report = prune_project_records(
            &store,
            &JsonValue::Object(Default::default()),
            &ProtectSet::default(),
            UNIX_EPOCH + Duration::from_secs(100 * 86400),
            false,
        )
        .expect("prune");
        assert_eq!(report.collections["runtime-probes"].pruned, vec!["old"]);
        assert!(store.get("runtime-probes", "bad").expect("get").is_some());
        assert!(store.get("runtime-probes", "new").expect("get").is_some());
    }
    #[test]
    fn dg_db_fix1_many_queued_messages_keep_referenced_task() {
        let dir = tempfile::Builder::new()
            .prefix("queued 中文 ")
            .tempdir()
            .expect("dir");
        let path = dir.path().join("projects").join("p");
        let store = open_file_store(FileStoreOptions {
            dir: path.clone(),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        for id in ["held", "free"] {
            record(
                &store,
                "tasks",
                id,
                vec![
                    ("state", text("DONE")),
                    ("updatedAt", text("1970-03-22T00:00:00.000Z")),
                ],
            );
        }
        let db = crate::st_store::sqlite_engine::open(&path, Duration::from_secs(2), false)
            .expect("open")
            .expect("db");
        db.execute_batch("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<100001) INSERT INTO records(collection,id,version,body) SELECT 'messages',printf('m%d',i),1,'{\"delivery_state\":\"QUEUED\",\"task_id\":\"held\",\"queued_at\":\"1970-03-22T00:00:00.000Z\"}' FROM n;").expect("messages");
        let report = prune_project_records(
            &store,
            &JsonValue::Object(Default::default()),
            &ProtectSet::default(),
            UNIX_EPOCH + Duration::from_secs(100 * 86400),
            false,
        )
        .expect("report");
        assert_eq!(report.collections["tasks"].pruned, vec!["free"]);
        assert_eq!(report.collections["tasks"].kept_by_reason["open_task"], 1);
        assert!(store.get("tasks", "held").expect("get").is_some());
    }
    #[test]
    fn dg_db_fix1_unknown_pending_is_reported() {
        let dir = tempfile::Builder::new()
            .prefix("unknown 中文 ")
            .tempdir()
            .expect("dir");
        let path = dir.path().join("projects").join("p");
        let store = open_file_store(FileStoreOptions {
            dir: path.clone(),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        for id in ["held", "free"] {
            record(
                &store,
                "tasks",
                id,
                vec![
                    ("state", text("DONE")),
                    ("updatedAt", text("1970-03-22T00:00:00.000Z")),
                ],
            );
        }
        let db = crate::st_store::sqlite_engine::open(&path, Duration::from_secs(2), false)
            .expect("open")
            .expect("db");
        db.execute(
            "UPDATE records SET protected_pending=1 WHERE collection='tasks' AND id='held'",
            [],
        )
        .expect("pending");
        let report = prune_project_records(
            &store,
            &JsonValue::Object(Default::default()),
            &ProtectSet::default(),
            UNIX_EPOCH + Duration::from_secs(100 * 86400),
            false,
        )
        .expect("report");
        assert_eq!(
            report.collections["tasks"].skipped_reason.as_deref(),
            Some("unknown_pending")
        );
        assert_eq!(
            report.collections["tasks"].kept_by_reason["pending_audit"],
            1
        );
        assert_eq!(
            report.collections["tasks"].kept_by_reason["unknown_pending"],
            1
        );
        assert!(store.get("tasks", "free").expect("get").is_some());
    }
}
