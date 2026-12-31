use std::collections::BTreeMap;
use std::time::Duration;

use wefton_contracts::platform_records::PlatformScope;
use wefton_contracts::platform_tree_records::WorkIdentity;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_state_ports::store::{AuditedChange, InsertRecord, StorePort, StoredRecord};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

const SCOPE_MESSAGE: &str = "collection requires a different store scope";

fn bind(dir: std::path::PathBuf) -> FileStore {
    open_file_store(FileStoreOptions {
        dir,
        lock_timeout: Duration::ZERO,
        max_cache_bytes: 0,
    })
}

fn stores() -> (tempfile::TempDir, FileStore, FileStore) {
    let root = tempfile::tempdir().unwrap();
    let project = bind(root.path().join("projects").join("p1"));
    let global = bind(root.path().to_path_buf());
    (root, project, global)
}

fn fields(note: &str) -> BTreeMap<String, JsonValue> {
    BTreeMap::from([("note".to_string(), JsonValue::String(note.to_string()))])
}

fn insert_change(collection: &str, id: &str, note: &str) -> AuditedChange {
    AuditedChange::Insert {
        collection: collection.to_string(),
        record: InsertRecord {
            id: id.to_string(),
            fields: fields(note),
        },
    }
}

fn replace_change(collection: &str, id: &str, version: u64, note: &str) -> AuditedChange {
    AuditedChange::Replace {
        collection: collection.to_string(),
        record: StoredRecord {
            id: id.to_string(),
            version,
            fields: fields(note),
        },
    }
}

fn delete_change(collection: &str, id: &str, version: u64) -> AuditedChange {
    AuditedChange::Delete {
        collection: collection.to_string(),
        id: id.to_string(),
        version,
    }
}

fn seed(store: &FileStore, collection: &str, id: &str, note: &str) {
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.to_string(),
                fields: fields(note),
            },
        )
        .unwrap();
}

fn note_of(store: &FileStore, collection: &str, id: &str) -> Option<(u64, JsonValue)> {
    store
        .get(collection, id)
        .unwrap()
        .map(|record| (record.version, record.fields["note"].clone()))
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn unsigned(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

#[test]
fn storefix_batch_commits_insert_replace_delete_together() {
    let (_root, project, _global) = stores();
    seed(&project, "tasks", "b", "old");
    seed(&project, "tasks", "c", "gone");
    project
        .commit_batch(&[
            insert_change("tasks", "a", "new"),
            replace_change("tasks", "b", 1, "changed"),
            delete_change("tasks", "c", 1),
        ])
        .unwrap();
    assert_eq!(note_of(&project, "tasks", "a"), Some((1, text("new"))));
    assert_eq!(note_of(&project, "tasks", "b"), Some((2, text("changed"))));
    assert_eq!(note_of(&project, "tasks", "c"), None);
}

#[test]
fn storefix_batch_failure_writes_nothing() {
    let (_root, project, _global) = stores();
    seed(&project, "tasks", "b", "old");
    seed(&project, "tasks", "d", "keep");

    let stale = project
        .commit_batch(&[
            insert_change("tasks", "a", "new"),
            replace_change("tasks", "b", 5, "changed"),
        ])
        .unwrap_err();
    assert_eq!(stale.code, ErrorCode::Conflict);
    assert_eq!(stale.details["expected"], unsigned(5));
    assert_eq!(stale.details["actual"], unsigned(1));
    assert_eq!(note_of(&project, "tasks", "a"), None);
    assert_eq!(note_of(&project, "tasks", "b"), Some((1, text("old"))));

    let missing = project
        .commit_batch(&[
            insert_change("tasks", "a", "new"),
            replace_change("tasks", "zz", 1, "changed"),
        ])
        .unwrap_err();
    assert_eq!(missing.code, ErrorCode::NotFound);
    assert_eq!(note_of(&project, "tasks", "a"), None);

    let missing_delete = project
        .commit_batch(&[
            insert_change("tasks", "a", "new"),
            delete_change("tasks", "zz", 1),
        ])
        .unwrap_err();
    assert_eq!(missing_delete.code, ErrorCode::NotFound);
    assert_eq!(note_of(&project, "tasks", "a"), None);

    let exists = project
        .commit_batch(&[
            insert_change("tasks", "a", "new"),
            delete_change("tasks", "d", 1),
            insert_change("tasks", "b", "again"),
        ])
        .unwrap_err();
    assert_eq!(exists.code, ErrorCode::Conflict);
    assert_eq!(note_of(&project, "tasks", "a"), None);
    assert_eq!(note_of(&project, "tasks", "d"), Some((1, text("keep"))));
    assert_eq!(note_of(&project, "tasks", "b"), Some((1, text("old"))));
}

#[test]
fn storefix_batch_scope_refusal_writes_nothing() {
    let (_root, project, global) = stores();
    let on_project = project
        .commit_batch(&[
            insert_change("turn-dispatch-evidence", "x", "one"),
            insert_change("projects", "y", "two"),
        ])
        .unwrap_err();
    assert_eq!(on_project.code, ErrorCode::InvalidInput);
    assert_eq!(on_project.message, SCOPE_MESSAGE);
    assert_eq!(note_of(&project, "turn-dispatch-evidence", "x"), None);

    let on_global = global
        .commit_batch(&[
            insert_change("projects", "y", "two"),
            insert_change("turn-dispatch-evidence", "x", "one"),
        ])
        .unwrap_err();
    assert_eq!(on_global.code, ErrorCode::InvalidInput);
    assert_eq!(on_global.message, SCOPE_MESSAGE);
    assert_eq!(note_of(&global, "projects", "y"), None);

    project
        .commit_batch(&[insert_change("turn-dispatch-evidence", "x", "one")])
        .unwrap();
    global
        .commit_batch(&[insert_change("projects", "y", "two")])
        .unwrap();
}

#[test]
fn storefix_batch_revision_conflict_after_success() {
    let (_root, project, _global) = stores();
    seed(&project, "tasks", "b", "old");
    let batch = [replace_change("tasks", "b", 1, "changed")];
    project.commit_batch(&batch).unwrap();
    let again = project.commit_batch(&batch).unwrap_err();
    assert_eq!(again.code, ErrorCode::Conflict);
    assert_eq!(again.details["expected"], unsigned(1));
    assert_eq!(again.details["actual"], unsigned(2));
    assert_eq!(note_of(&project, "tasks", "b"), Some((2, text("changed"))));
}

fn work_identity() -> WorkIdentity {
    WorkIdentity {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req".to_string(),
        scope: PlatformScope {
            os: "linux".to_string(),
            user_identity: "u".to_string(),
            data_dir_identity: "d".to_string(),
            project_id: None,
        },
        reason_code: "reason".to_string(),
        project_id: "p1".to_string(),
        agent_id: "agent".to_string(),
        run_id: "run".to_string(),
        session_id: "session".to_string(),
        turn_id: None,
        attempt_id: "attempt".to_string(),
        request_message_ids: Vec::new(),
        task_ids: Vec::new(),
        runtime_id: "rt".to_string(),
        mode: "m".to_string(),
        context_identity_ref: "ctx".to_string(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    }
}

#[test]
fn storefix_batch_refuses_empty_duplicate_fence_reserved() {
    let (_root, project, _global) = stores();
    let first = insert_change("tasks", "a", "new");

    let empty = project.commit_batch(&[]).unwrap_err();
    assert_eq!(empty.code, ErrorCode::InvalidInput);

    let duplicate = project
        .commit_batch(&[first.clone(), replace_change("tasks", "a", 1, "again")])
        .unwrap_err();
    assert_eq!(duplicate.code, ErrorCode::InvalidInput);

    let fence = project
        .commit_batch(&[
            first.clone(),
            AuditedChange::Fence {
                scope_collection: "tasks".to_string(),
                scope_id: "s".to_string(),
                claim_collection: "tasks".to_string(),
                identity: work_identity(),
            },
        ])
        .unwrap_err();
    assert_eq!(fence.code, ErrorCode::Unsupported);
    assert_eq!(fence.message, "batch commit does not support fences");

    for key in ["id", "version"] {
        let mut reserved = fields("bad");
        reserved.insert(key.to_string(), text("x"));
        for change in [
            AuditedChange::Insert {
                collection: "tasks".to_string(),
                record: InsertRecord {
                    id: "r".to_string(),
                    fields: reserved.clone(),
                },
            },
            AuditedChange::Replace {
                collection: "tasks".to_string(),
                record: StoredRecord {
                    id: "r".to_string(),
                    version: 1,
                    fields: reserved.clone(),
                },
            },
        ] {
            let refused = project.commit_batch(&[first.clone(), change]).unwrap_err();
            assert_eq!(refused.code, ErrorCode::InvalidInput);
            assert_eq!(refused.message, "record fields contain reserved keys");
        }
    }

    let empty_id = project
        .commit_batch(&[first.clone(), insert_change("tasks", "", "no id")])
        .unwrap_err();
    assert_eq!(empty_id.code, ErrorCode::InvalidInput);

    let obligations = project
        .commit_batch(&[first, insert_change("audit-obligations", "o", "x")])
        .unwrap_err();
    assert_eq!(obligations.code, ErrorCode::IntegrityFailure);

    assert_eq!(note_of(&project, "tasks", "a"), None);
    assert!(project.list("tasks", &|_| true).unwrap().is_empty());
}

#[test]
fn storefix_batch_dispatch_evidence_shape() {
    let (_root, project, _global) = stores();
    seed(&project, "turn-dispatch-evidence", "turn-1", "sending");
    let record = project
        .get("turn-dispatch-evidence", "turn-1")
        .unwrap()
        .unwrap();
    let mut next = record.clone();
    next.fields = fields("dispatched");
    project
        .commit_batch(&[AuditedChange::Replace {
            collection: "turn-dispatch-evidence".to_string(),
            record: next,
        }])
        .unwrap();
    let after = project
        .get("turn-dispatch-evidence", "turn-1")
        .unwrap()
        .unwrap();
    assert_eq!(after.version, record.version + 1);
    assert_eq!(after.fields["note"], text("dispatched"));
}
