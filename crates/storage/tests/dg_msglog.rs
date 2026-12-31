use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{AuditedChange, InsertRecord, StorePort};
use wefton_storage::st_message_archive::{
    MESSAGE_ARCHIVE, archive_hours, maintain_message_archive,
};
use wefton_storage::st_record_retention::ProtectSet;
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn millis(value: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::Signed(value))
}

fn open_project(dir: &tempfile::TempDir) -> FileStore {
    open_file_store(FileStoreOptions {
        dir: dir.path().join("projects").join("p"),
        lock_timeout: Duration::from_secs(2),
        max_cache_bytes: 0,
    })
}

fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(100 * 86400)
}

fn now_millis() -> i64 {
    100 * 86400 * 1000
}

fn limits(pairs: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect::<BTreeMap<String, JsonValue>>(),
    )
}

fn insert(store: &FileStore, collection: &str, id: &str, fields: Vec<(&str, JsonValue)>) {
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields: fields
                    .into_iter()
                    .map(|(key, value)| (key.into(), value))
                    .collect(),
            },
        )
        .expect("insert");
}

fn terminal_fields(state: &str, stamp: JsonValue) -> Vec<(&str, JsonValue)> {
    let settled = match state {
        "ACKNOWLEDGED" => "acknowledged_at",
        "FAILED" => "failed_at",
        "EXPIRED" => "expired_at",
        _ => "withdrawn_at",
    };
    vec![
        ("delivery_state", text(state)),
        (settled, stamp),
        ("queued_at", text("1970-03-22T00:00:00.000Z")),
    ]
}

fn live_ids(store: &FileStore) -> Vec<String> {
    let mut ids: Vec<String> = store
        .list("messages", &|_| true)
        .expect("list")
        .into_iter()
        .map(|record| record.id)
        .collect();
    ids.sort();
    ids
}

fn archived_ids(store: &FileStore) -> Vec<String> {
    let mut ids: Vec<String> = store
        .list(MESSAGE_ARCHIVE, &|_| true)
        .expect("list archive")
        .into_iter()
        .map(|record| record.id)
        .collect();
    ids.sort();
    ids
}

#[test]
fn dg_msglog_old_terminal_moves_and_stays_readable() {
    let dir = tempfile::Builder::new()
        .prefix("archive 中文 ")
        .tempdir()
        .expect("dir");
    let store = open_project(&dir);

    let old = millis(now_millis() - 30 * 3600 * 1000);
    for state in ["ACKNOWLEDGED", "FAILED", "EXPIRED", "WITHDRAWN"] {
        insert(
            &store,
            "messages",
            &format!("old-{state}"),
            terminal_fields(state, old.clone()),
        );
    }
    let report = maintain_message_archive(&store, &limits(vec![]), &ProtectSet::default(), now())
        .expect("maintain");
    assert_eq!(report.moved.len(), 4);
    assert!(report.archive_pruned.is_empty());
    assert!(report.archive_skipped.is_none());
    assert!(live_ids(&store).is_empty());
    assert_eq!(archived_ids(&store).len(), 4);
    for state in ["ACKNOWLEDGED", "FAILED", "EXPIRED", "WITHDRAWN"] {
        let id = format!("old-{state}");
        let found = store.get("messages", &id).expect("get").expect("fallback");
        assert_eq!(found.id, id);
        assert_eq!(
            found.fields.get("delivery_state"),
            Some(&text(state)),
            "{id}"
        );
    }
}

#[test]
fn dg_msglog_recent_terminal_stays() {
    let dir = tempfile::Builder::new()
        .prefix("recent 中文 ")
        .tempdir()
        .expect("dir");
    let store = open_project(&dir);
    insert(
        &store,
        "messages",
        "fresh",
        terminal_fields("ACKNOWLEDGED", millis(now_millis() - 3600 * 1000)),
    );
    let report = maintain_message_archive(&store, &limits(vec![]), &ProtectSet::default(), now())
        .expect("maintain");
    assert!(report.moved.is_empty());
    assert_eq!(live_ids(&store), vec!["fresh".to_string()]);
    assert!(archived_ids(&store).is_empty());
}

#[test]
fn dg_msglog_non_terminal_stays() {
    let dir = tempfile::Builder::new()
        .prefix("live 中文 ")
        .tempdir()
        .expect("dir");
    let store = open_project(&dir);
    let old = text("1970-03-22T00:00:00.000Z");
    for (id, state) in [
        ("queued", "QUEUED"),
        ("routed", "ROUTED"),
        ("injected", "INJECTED"),
    ] {
        insert(
            &store,
            "messages",
            id,
            vec![("delivery_state", text(state)), ("queued_at", old.clone())],
        );
    }
    let report = maintain_message_archive(&store, &limits(vec![]), &ProtectSet::default(), now())
        .expect("maintain");
    assert!(report.moved.is_empty());
    assert_eq!(live_ids(&store).len(), 3);
    assert!(archived_ids(&store).is_empty());
}

#[test]
fn dg_msglog_open_task_reference_stays() {
    let dir = tempfile::Builder::new()
        .prefix("openref 中文 ")
        .tempdir()
        .expect("dir");
    let store = open_project(&dir);
    let old = text("1970-03-22T00:00:00.000Z");
    insert(
        &store,
        "messages",
        "sourced",
        terminal_fields("FAILED", old.clone()),
    );
    insert(
        &store,
        "tasks",
        "open-task",
        vec![
            ("state", text("PENDING")),
            ("updatedAt", old.clone()),
            (
                "directiveSource",
                JsonValue::Object(BTreeMap::from([("messageId".into(), text("sourced"))])),
            ),
        ],
    );
    insert(
        &store,
        "tasks",
        "holder-task",
        vec![("state", text("PENDING")), ("updatedAt", old.clone())],
    );
    insert(&store, "messages", "linked", {
        let mut fields = terminal_fields("WITHDRAWN", old.clone());
        fields.push(("task_id", text("holder-task")));
        fields
    });
    let report = maintain_message_archive(&store, &limits(vec![]), &ProtectSet::default(), now())
        .expect("maintain");
    assert!(report.moved.is_empty(), "{:?}", report.moved);
    assert_eq!(live_ids(&store).len(), 2);
    assert!(archived_ids(&store).is_empty());
}

#[test]
fn dg_msglog_busy_agent_stays() {
    let dir = tempfile::Builder::new()
        .prefix("busy 中文 ")
        .tempdir()
        .expect("dir");
    let store = open_project(&dir);
    let old = text("1970-03-22T00:00:00.000Z");
    let mut fields = terminal_fields("ACKNOWLEDGED", old);
    fields.push(("from", text("agent:b")));
    insert(&store, "messages", "busy-message", fields);
    let protect = ProtectSet {
        busy_agent_ids: ["b".to_string()].into_iter().collect(),
    };
    let report =
        maintain_message_archive(&store, &limits(vec![]), &protect, now()).expect("maintain");
    assert!(report.moved.is_empty());
    assert_eq!(live_ids(&store), vec!["busy-message".to_string()]);
}

#[test]
fn dg_msglog_archive_prunes_after_messages_days() {
    let dir = tempfile::Builder::new()
        .prefix("ageout 中文 ")
        .tempdir()
        .expect("dir");
    let store = open_project(&dir);
    insert(
        &store,
        MESSAGE_ARCHIVE,
        "expired-archive",
        terminal_fields("ACKNOWLEDGED", text("1970-04-03T00:00:00.000Z")),
    );
    insert(
        &store,
        MESSAGE_ARCHIVE,
        "fresh-archive",
        terminal_fields("FAILED", text("1970-04-05T00:00:00.000Z")),
    );
    insert(
        &store,
        "messages",
        "recent-terminal",
        terminal_fields("WITHDRAWN", millis(now_millis() - 30 * 3600 * 1000)),
    );
    let report = maintain_message_archive(&store, &limits(vec![]), &ProtectSet::default(), now())
        .expect("maintain");
    assert_eq!(report.moved, vec!["recent-terminal".to_string()]);
    assert_eq!(report.archive_pruned, vec!["expired-archive".to_string()]);
    assert!(
        store
            .get("messages", "expired-archive")
            .expect("get")
            .is_none()
    );
    assert_eq!(
        archived_ids(&store),
        vec!["fresh-archive".to_string(), "recent-terminal".to_string()]
    );
    let found = store
        .get("messages", "recent-terminal")
        .expect("get")
        .expect("fallback");
    assert_eq!(found.fields.get("delivery_state"), Some(&text("WITHDRAWN")));
}

#[test]
fn dg_msglog_custom_hours_respected() {
    let dir = tempfile::Builder::new()
        .prefix("hours 中文 ")
        .tempdir()
        .expect("dir");
    let store = open_project(&dir);
    insert(
        &store,
        "messages",
        "thirty-hours",
        terminal_fields("ACKNOWLEDGED", millis(now_millis() - 30 * 3600 * 1000)),
    );
    let wide = limits(vec![(
        "message_archive_hours",
        JsonValue::Number(JsonNumber::Signed(48)),
    )]);
    assert_eq!(archive_hours(&wide), 48);
    let report = maintain_message_archive(&store, &wide, &ProtectSet::default(), now())
        .expect("maintain wide");
    assert!(report.moved.is_empty());
    assert_eq!(live_ids(&store), vec!["thirty-hours".to_string()]);
    let nested = JsonValue::Object(BTreeMap::from([(
        "retention".into(),
        JsonValue::Object(BTreeMap::from([(
            "message_archive_hours".into(),
            JsonValue::Number(JsonNumber::Signed(48)),
        )])),
    )]));
    assert_eq!(archive_hours(&nested), 48);
    let report = maintain_message_archive(&store, &limits(vec![]), &ProtectSet::default(), now())
        .expect("maintain default");
    assert_eq!(report.moved, vec!["thirty-hours".to_string()]);
    assert!(live_ids(&store).is_empty());
}

#[test]
fn dg_msglog_fix1_archive_prune_keeps_open_task_reference() {
    let dir = tempfile::Builder::new()
        .prefix("archref 中文 ")
        .tempdir()
        .expect("dir");
    let store = open_project(&dir);
    let old = text("1970-04-01T00:00:00.000Z");
    insert(
        &store,
        MESSAGE_ARCHIVE,
        "referenced",
        terminal_fields("ACKNOWLEDGED", old.clone()),
    );
    insert(
        &store,
        "tasks",
        "open-task",
        vec![
            ("state", text("PENDING")),
            ("updatedAt", old.clone()),
            (
                "directiveSource",
                JsonValue::Object(BTreeMap::from([("messageId".into(), text("referenced"))])),
            ),
        ],
    );
    let report = maintain_message_archive(&store, &limits(vec![]), &ProtectSet::default(), now())
        .expect("maintain");
    assert!(report.moved.is_empty());
    assert!(
        report.archive_pruned.is_empty(),
        "{:?}",
        report.archive_pruned
    );
    assert!(store.get("messages", "referenced").expect("get").is_some());
}

#[test]
fn dg_msglog_fix1_duplicate_archive_id_moves_rest() {
    let dir = tempfile::Builder::new()
        .prefix("duparch 中文 ")
        .tempdir()
        .expect("dir");
    let store = open_project(&dir);
    let old = millis(now_millis() - 30 * 3600 * 1000);
    insert(
        &store,
        "messages",
        "dup-same",
        terminal_fields("ACKNOWLEDGED", old.clone()),
    );
    insert(
        &store,
        MESSAGE_ARCHIVE,
        "dup-same",
        terminal_fields("ACKNOWLEDGED", old.clone()),
    );
    insert(
        &store,
        "messages",
        "dup-other",
        terminal_fields("FAILED", millis(now_millis() - 31 * 3600 * 1000)),
    );
    insert(
        &store,
        MESSAGE_ARCHIVE,
        "dup-other",
        terminal_fields("FAILED", millis(now_millis() - 32 * 3600 * 1000)),
    );
    insert(
        &store,
        "messages",
        "other",
        terminal_fields("WITHDRAWN", old.clone()),
    );
    let report = maintain_message_archive(&store, &limits(vec![]), &ProtectSet::default(), now())
        .expect("maintain");

    let mut moved = report.moved.clone();
    moved.sort();
    assert_eq!(moved, vec!["dup-same".to_string(), "other".to_string()]);
    assert_eq!(report.skipped_conflicts, vec!["dup-other".to_string()]);
    assert_eq!(live_ids(&store), vec!["dup-other".to_string()]);
    for id in ["dup-same", "dup-other", "other"] {
        assert!(store.get("messages", id).expect("get").is_some(), "{id}");
    }
}

// Seed a full archive page in one transaction. A durable commit per row
// makes setup depend on thousands of Windows filesystem flushes.
fn seed_batch(store: &FileStore, count: usize, prefix: &str, fields: Vec<(&str, JsonValue)>) {
    let fields: BTreeMap<String, JsonValue> =
        fields.into_iter().map(|(k, v)| (k.into(), v)).collect();
    let changes: Vec<_> = (0..count)
        .map(|n| AuditedChange::Insert {
            collection: "messages".into(),
            record: InsertRecord {
                id: format!("{prefix}{n:04}"),
                fields: fields.clone(),
            },
        })
        .collect();
    store.commit_batch(&changes).expect("seed messages");
}

fn seed_protected(store: &FileStore, count: usize) {
    let mut fields = terminal_fields("ACKNOWLEDGED", text("1970-03-22T00:00:00.000Z"));
    fields.push(("from", text("agent:b")));
    seed_batch(store, count, "held", fields);
}

#[test]
fn dg_msglog_fix2_protected_batch_does_not_hide_eligible() {
    let dir = tempfile::Builder::new()
        .prefix("shield 中文 ")
        .tempdir()
        .expect("dir");
    let store = open_project(&dir);
    seed_protected(&store, 1000);
    insert(
        &store,
        "messages",
        "eligible",
        terminal_fields("WITHDRAWN", millis(now_millis() - 30 * 3600 * 1000)),
    );
    let protect = ProtectSet {
        busy_agent_ids: ["b".to_string()].into_iter().collect(),
    };
    let report =
        maintain_message_archive(&store, &limits(vec![]), &protect, now()).expect("maintain");
    assert_eq!(report.moved, vec!["eligible".to_string()]);
    assert!(report.archive_pruned.is_empty());
    assert_eq!(live_ids(&store).len(), 1000);
    assert!(store.get("messages", "eligible").expect("get").is_some());
}

#[test]
fn dg_msglog_fix2_missing_database_terminates() {
    let dir = tempfile::Builder::new()
        .prefix("nodb 中文 ")
        .tempdir()
        .expect("dir");
    let store = open_project(&dir);
    let report = maintain_message_archive(&store, &limits(vec![]), &ProtectSet::default(), now())
        .expect("maintain");
    assert!(report.moved.is_empty());
    assert!(report.archive_pruned.is_empty());
    assert!(report.skipped_conflicts.is_empty());
    assert!(report.archive_skipped.is_none());
}

#[test]
fn dg_msglog_fix2_all_protected_terminates() {
    let dir = tempfile::Builder::new()
        .prefix("shieldall 中文 ")
        .tempdir()
        .expect("dir");
    let store = open_project(&dir);
    seed_protected(&store, 1001);
    let protect = ProtectSet {
        busy_agent_ids: ["b".to_string()].into_iter().collect(),
    };
    let report =
        maintain_message_archive(&store, &limits(vec![]), &protect, now()).expect("maintain");
    assert!(report.moved.is_empty());
    assert!(report.archive_pruned.is_empty());
    assert_eq!(live_ids(&store).len(), 1001);
}

#[test]
fn dg_msglog_batch_boundary_and_second_run_noop() {
    let dir = tempfile::Builder::new()
        .prefix("batch 中文 ")
        .tempdir()
        .expect("dir");
    let store = open_project(&dir);
    let old = millis(now_millis() - 30 * 3600 * 1000);
    seed_batch(&store, 1001, "m", terminal_fields("ACKNOWLEDGED", old));
    let report = maintain_message_archive(&store, &limits(vec![]), &ProtectSet::default(), now())
        .expect("maintain");
    assert_eq!(report.moved.len(), 1001);
    assert!(live_ids(&store).is_empty());
    assert_eq!(archived_ids(&store).len(), 1001);
    let again = maintain_message_archive(&store, &limits(vec![]), &ProtectSet::default(), now())
        .expect("maintain again");
    assert!(again.moved.is_empty());
    assert!(again.archive_pruned.is_empty());
    assert!(again.archive_skipped.is_none());
}
