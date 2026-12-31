use super::*;
use std::time::Duration;
use wefton_state_ports::store::StorePort;

#[test]
fn usage_blocked_is_available_in_both_scopes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("scope 測試");
    for dir in [root.clone(), root.join("projects").join("p1")] {
        let store = super::super::open_file_store(super::super::FileStoreOptions {
            dir,
            lock_timeout: Duration::ZERO,
            max_cache_bytes: 0,
        });
        assert_eq!(store.get("usage-blocked", "x").unwrap(), None);
        store
            .insert(
                "usage-blocked",
                &InsertRecord {
                    id: "x".into(),
                    fields: BTreeMap::new(),
                },
            )
            .unwrap();
        assert!(store.get("usage-blocked", "x").unwrap().is_some());
    }
}

// Refusals for dispatch history rows reach the user as errors; they must
// not carry the internal feature name.
#[test]
fn dispatch_history_refusals_name_no_internal_feature() {
    use wefton_state_ports::stall_zero::{EVENTS, decode};
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("projects").join("p1");
    let store = super::super::open_file_store(super::super::FileStoreOptions {
        dir: dir.clone(),
        lock_timeout: Duration::ZERO,
        max_cache_bytes: 0,
    });
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: "t1".into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap();
    let mut db = sqlite_engine::open(&dir, Duration::ZERO, false)
        .unwrap()
        .unwrap();
    let record = StoredRecord {
        id: "e1".into(),
        version: 1,
        fields: BTreeMap::new(),
    };
    let write_error = sqlite_engine::commit_in_transaction(
        &mut db,
        sqlite_engine::Budget::new(Duration::ZERO),
        |tx| write(tx, EVENTS, &record).map(|()| true),
    )
    .unwrap_err();
    let messages = [
        write_error.message,
        refuse_stall_delete(EVENTS).unwrap_err().message,
        decode::<serde_json::Value>(&record).unwrap_err().message,
    ];
    for message in messages {
        assert!(message.contains("dispatch history"), "{message}");
        assert!(!message.to_lowercase().contains("stall"), "{message}");
    }
}

#[test]
fn protected_row_refuses_public_mutations() {
    let root = std::env::temp_dir().join(format!("wefton-sqlite-guard-{}", std::process::id()));
    let dir = root.join("projects").join("p1");
    let store = super::super::open_file_store(super::super::FileStoreOptions {
        dir: dir.clone(),
        lock_timeout: Duration::ZERO,
        max_cache_bytes: 0,
    });
    let input = InsertRecord {
        id: "t1".to_string(),
        fields: BTreeMap::new(),
    };
    match store.insert("tasks", &input) {
        Ok(commit) => assert_eq!(commit.value.version, 1),
        Err(error) => panic!("insert: {error:?}"),
    }
    let mut db = match sqlite_engine::open(&dir, Duration::ZERO, false) {
        Ok(Some(db)) => db,
        Ok(None) => panic!("missing database"),
        Err(error) => panic!("open: {error:?}"),
    };
    let result = sqlite_engine::commit_in_transaction(
        &mut db,
        sqlite_engine::Budget::new(Duration::ZERO),
        |tx| sqlite_engine::set_pending(tx, "tasks", "t1"),
    );
    assert_eq!(result, Ok(true));
    drop(db);
    let expected = protected("t1");
    assert_eq!(
        expected,
        WeftonError {
            code: ErrorCode::IntegrityFailure,
            message: "audit predecessor cannot be verified".to_string(),
            details: BTreeMap::from([(
                "reason".to_string(),
                JsonValue::String("audit_pending_sources_unavailable".to_string()),
            )]),
        }
    );
    assert_eq!(store.insert("tasks", &input), Err(expected.clone()));
    assert_eq!(
        store.update("tasks", "t1", Some(1), &mut |_| Ok(None)),
        Err(expected.clone())
    );
    assert_eq!(store.delete("tasks", "t1", Some(1)), Err(expected.clone()));
    let patches = [VersionedPatch {
        id: "t1".to_string(),
        version: 1,
        patch: BTreeMap::new(),
    }];
    assert_eq!(store.update_many("tasks", &patches), Err(expected));
    let row = match store.get("tasks", "t1") {
        Ok(Some(row)) => row,
        other => panic!("get: {other:?}"),
    };
    assert_eq!(row.version, 1);
    assert_eq!(pending_exists(&store, "tasks", "t1"), Ok(true));
    assert_eq!(
        std::fs::remove_dir_all(root).map_err(|error| error.kind()),
        Ok(())
    );
}
#[test]
fn indexed_predecessor_blocks_only_its_source() {
    let root = std::env::temp_dir().join(format!("wefton-sqlite-index-{}", std::process::id()));
    let dir = root.join("projects").join("p1");
    let store = super::super::open_file_store(super::super::FileStoreOptions {
        dir: dir.clone(),
        lock_timeout: Duration::ZERO,
        max_cache_bytes: 0,
    });
    for id in ["t1", "u1"] {
        let input = InsertRecord {
            id: id.to_string(),
            fields: BTreeMap::new(),
        };
        match store.insert("tasks", &input) {
            Ok(commit) => assert_eq!(commit.value.version, 1),
            Err(error) => panic!("insert: {error:?}"),
        }
    }
    let mut db = match sqlite_engine::open(&dir, Duration::ZERO, false) {
        Ok(Some(db)) => db,
        Ok(None) => panic!("missing database"),
        Err(error) => panic!("open: {error:?}"),
    };
    let result = sqlite_engine::commit_in_transaction(
        &mut db,
        sqlite_engine::Budget::new(Duration::ZERO),
        |tx| {
            assert!(sqlite_engine::set_pending(tx, "tasks", "t1")?);
            for key in ["audit.obligation/6532", "audit.obligation/6531"] {
                tx.execute(
                    "INSERT INTO pending_sources(collection,record_id,batch_key,obligation_key)
                     VALUES('tasks','t1','batch',?1)",
                    [key],
                )
                .map_err(sqlite_engine::sqlite_error)?;
            }
            Ok(())
        },
    );
    assert_eq!(result, Ok(()));
    drop(db);
    let error = match store.delete("tasks", "t1", Some(1)) {
        Ok(_) => panic!("pending delete accepted"),
        Err(error) => error,
    };
    assert_eq!(
        error,
        WeftonError {
            code: ErrorCode::IoError,
            message: "audit predecessor is pending".to_string(),
            details: BTreeMap::from([
                (
                    "reason".to_string(),
                    JsonValue::String("audit_predecessor_pending".to_string())
                ),
                ("committed".to_string(), JsonValue::Bool(false)),
                (
                    "keys".to_string(),
                    JsonValue::Array(vec![
                        JsonValue::String("audit.obligation/6531".to_string()),
                        JsonValue::String("audit.obligation/6532".to_string()),
                    ])
                ),
            ]),
        }
    );
    match store.update("tasks", "u1", Some(1), &mut |_| Ok(None)) {
        Ok(commit) => assert_eq!(commit.value.version, 2),
        Err(error) => panic!("unrelated update: {error:?}"),
    }
    assert_eq!(pending_exists(&store, "tasks", "t1"), Ok(true));
    assert_eq!(pending_exists(&store, "tasks", "u1"), Ok(false));
    assert_eq!(
        std::fs::remove_dir_all(root).map_err(|error| error.kind()),
        Ok(())
    );
}
#[test]
fn production_collection_names_accepted_by_real_store() {
    let root = std::env::temp_dir().join(format!("wefton-prod-names-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let project = super::super::open_file_store(super::super::FileStoreOptions {
        dir: root.join("projects").join("p1"),
        lock_timeout: Duration::ZERO,
        max_cache_bytes: 0,
    });
    let global = super::super::open_file_store(super::super::FileStoreOptions {
        dir: root.clone(),
        lock_timeout: Duration::ZERO,
        max_cache_bytes: 0,
    });
    const NAMES: &[&str] = &[
        "accounting-notices",
        "accounting-receipts",
        "accounting-retention",
        "active_artifact",
        "adoptions",
        "agents",
        "approvals",
        "audit-obligations",
        "background-jobs",
        "budget-attempt-map",
        "budget_reservations",
        "check-copy-holds",
        "context-state",
        "copy-sweep",
        "effect-authorization",
        "gpu-audit-marks",
        "gpu-daily-extends",
        "gpu-grants",
        "gpu-host-dirs",
        "gpu-jobs",
        "gpu-retention-dirs",
        "gpu-window-requests",
        "guidance_heads",
        "guidance_versions",
        "held-quota-read",
        "host-run-records",
        "lifecycle-claims",
        "maintenance-host-failure",
        "maintenance-last-pass",
        "mcp-servers",
        "messages",
        "model-policy",
        "native-leases",
        "native-provenance",
        "native-runtimes",
        "native-versions",
        "native_provenance",
        "native_runtimes",
        "optimizations",
        "plugin-pins",
        "plugin-versions",
        "plugins",
        "projects",
        "quality_events",
        "quality-events",
        "recovery_dispatch_claims",
        "recovery_summary_notices",
        "recovery_work_scope",
        "recovery-work-scope",
        "recovery-dispatch-claims",
        "reply-settlements",
        "review_copy_bindings",
        "review_copy_sequences",
        "review_fix_loops",
        "review_records",
        "review-records",
        "review_packets",
        "review_snapshots",
        "review_sources",
        "rollbacks",
        "runs",
        "runner-audit",
        "runner-child",
        "runner-escalation",
        "runner-pid",
        "runner-quota",
        "runner-running",
        "runner-start-lock",
        "runner-stop",
        "runner-tasks",
        "runner-waiting",
        "runner-wake-failures",
        "runner-wake-uncertain",
        "runtime-holds",
        "runtime-probes",
        "runtime-session-bindings",
        "runtime-sessions",
        "runtime-vendor-pools",
        "runtime-failover-selection",
        "runtime-failover-audit",
        "runtime-failover-notices",
        "session-run-contexts",
        "settled-replies",
        "setup_progress",
        "skill-index",
        "skill-sources",
        "skill-versions",
        "skills",
        "spawn-claim-agents",
        "spawn-claims",
        "startup_choice",
        "tasks",
        "tasks_messages_recovery",
        "turn-contexts",
        "turn-dispatch-evidence",
        "usage-blocked",
        "usage_health",
        "usage_pool_sources",
        "usage-read-bindings",
        "usage-read-projects",
        "verification-check-launches",
        "wefton.native.staged",
    ];
    for name in NAMES {
        let accepted = matches!(project.get(name, "missing"), Ok(None))
            || matches!(global.get(name, "missing"), Ok(None));
        assert!(
            accepted,
            "collection name not accepted by real store: {name}"
        );
    }

    const ALIASED: &[&str] = &[
        "review_packets",
        "review_sources",
        "review_snapshots",
        "native_provenance",
        "native_runtimes",
        "recovery_summary_notices",
        "tasks_messages_recovery",
        "startup_choice",
        "usage_health",
        "usage_pool_sources",
        "setup_progress",
        "active_artifact",
        "wefton.native.staged",
    ];
    for name in ALIASED {
        let input = InsertRecord {
            id: "probe".to_string(),
            fields: BTreeMap::new(),
        };
        let store = if matches!(*name, "native_provenance" | "native_runtimes") {
            &global
        } else {
            &project
        };
        assert!(
            store.insert(name, &input).is_ok(),
            "collection name not accepted by real store insert: {name}"
        );
        assert!(
            matches!(store.get(name, "probe"), Ok(Some(_))),
            "collection name not accepted by real store read-back: {name}"
        );
    }
    let err = match project.get("unknown_alias", "x") {
        Err(error) => error,
        other => panic!("invalid name accepted: {other:?}"),
    };
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(err.message, "invalid collection name: unknown_alias");
    assert_eq!(
        std::fs::remove_dir_all(root).map_err(|error| error.kind()),
        Ok(())
    );
}

#[test]
fn old_gpu_namespace_row_reads_and_deletes() {
    let root = std::env::temp_dir().join(format!("wefton-old-gpu-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let project = super::super::open_file_store(super::super::FileStoreOptions {
        dir: root.join("projects").join("p1"),
        lock_timeout: Duration::ZERO,
        max_cache_bytes: 0,
    });
    let input = InsertRecord {
        id: "grant-1".to_string(),
        fields: BTreeMap::new(),
    };
    let written = match project.insert("gpu-grants", &input) {
        Ok(commit) => commit.value,
        Err(error) => panic!("insert: {error:?}"),
    };
    assert_eq!(written.id, "grant-1");
    assert_eq!(written.version, 1);
    let read = match project.get("gpu-grants", "grant-1") {
        Ok(Some(record)) => record,
        other => panic!("read: {other:?}"),
    };
    assert_eq!(read.id, "grant-1");
    assert_eq!(read.version, 1);
    match project.delete("gpu-grants", "grant-1", Some(1)) {
        Ok(_) => {}
        Err(error) => panic!("delete: {error:?}"),
    }
    assert_eq!(project.get("gpu-grants", "grant-1").unwrap(), None);
    assert_eq!(
        std::fs::remove_dir_all(root).map_err(|error| error.kind()),
        Ok(())
    );
}

#[test]
fn recovery_aliases_round_trip_and_invalid_name_refuses() {
    let root = std::env::temp_dir().join(format!("wefton-recovery-aliases-{}", std::process::id()));
    let store = super::super::open_file_store(super::super::FileStoreOptions {
        dir: root.join("projects").join("p1"),
        lock_timeout: Duration::ZERO,
        max_cache_bytes: 0,
    });
    for (alias, canonical) in [
        ("recovery_work_scope", "recovery-work-scope"),
        ("recovery_dispatch_claims", "recovery-dispatch-claims"),
    ] {
        let input = InsertRecord {
            id: "x".to_string(),
            fields: BTreeMap::new(),
        };
        let written = match store.insert(alias, &input) {
            Ok(commit) => commit.value,
            Err(error) => panic!("insert: {error:?}"),
        };
        assert_eq!(written.id, "x");
        assert_eq!(written.version, 1);
        assert_eq!(written.fields.len(), 0);
        let read = match store.get(canonical, "x") {
            Ok(Some(record)) => record,
            other => panic!("read: {other:?}"),
        };
        assert_eq!(read.id, "x");
        assert_eq!(read.version, 1);
        assert_eq!(read.fields.len(), 0);
    }
    let err = match store.get("unknown_alias", "x") {
        Err(error) => error,
        other => panic!("invalid name accepted: {other:?}"),
    };
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(err.message, "invalid collection name: unknown_alias");
    assert_eq!(err.details.len(), 0);
    assert_eq!(std::fs::remove_dir_all(root).map_err(|e| e.kind()), Ok(()));
}

#[test]
fn recovery_alias_refuses_raw_evidence_before_absence() {
    let root =
        std::env::temp_dir().join(format!("wefton-recovery-evidence-{}", std::process::id()));
    let dir = root.join("projects").join("p1");
    let store = super::super::open_file_store(super::super::FileStoreOptions {
        dir: dir.clone(),
        lock_timeout: Duration::ZERO,
        max_cache_bytes: 0,
    });
    let db = match sqlite_engine::open(&dir, Duration::ZERO, true) {
        Ok(Some(db)) => db,
        other => panic!("open: {other:?}"),
    };
    assert_eq!(
        db.execute("CREATE TABLE recovery_work_scope (id TEXT)", [])
            .ok(),
        Some(0)
    );
    let err = match store.get("recovery_work_scope", "missing") {
        Err(err) => err,
        other => panic!("expected migration refusal: {other:?}"),
    };
    assert_eq!(err.code, ErrorCode::IntegrityFailure);
    assert_eq!(
        err.message,
        "legacy recovery collection evidence requires migration"
    );
    assert_eq!(err.details.len(), 1);
    assert!(
        matches!(err.details.get("reason"), Some(JsonValue::String(reason)) if reason == "recovery_namespace_migration_required")
    );
    let input = InsertRecord {
        id: "new".to_string(),
        fields: BTreeMap::new(),
    };
    let insert = match store.insert("recovery_work_scope", &input) {
        Err(error) => error,
        other => panic!("raw namespace insert accepted: {other:?}"),
    };
    assert_eq!(insert.code, ErrorCode::IntegrityFailure);
    assert_eq!(
        insert.message,
        "legacy recovery collection evidence requires migration"
    );
    assert_eq!(insert.details.len(), 1);
    assert!(
        matches!(insert.details.get("reason"), Some(JsonValue::String(reason)) if reason == "recovery_namespace_migration_required")
    );
    let count: i64 = match db.query_row(
        "SELECT count(*) FROM records WHERE collection='recovery-work-scope'",
        [],
        |row| row.get(0),
    ) {
        Ok(value) => value,
        Err(error) => panic!("count: {error:?}"),
    };
    assert_eq!(count, 0);
    assert_eq!(db.execute("INSERT INTO records(collection,id,version,body) VALUES('recovery-work-scope','x',1,'{}')", []).ok(), Some(1));
    let err = match store.get("recovery-work-scope", "missing") {
        Err(err) => err,
        other => panic!("expected collision: {other:?}"),
    };
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(err.message, "collection alias collision");
    assert_eq!(err.details.len(), 1);
    assert!(
        matches!(err.details.get("reason"), Some(JsonValue::String(reason)) if reason == "collection_alias_collision")
    );
    drop(db);
    assert_eq!(
        std::fs::remove_dir_all(root).map_err(|error| error.kind()),
        Ok(())
    );
}

#[test]
fn legacy_pending_marker_returns_predecessor_key() {
    let root = std::env::temp_dir().join(format!("wefton-marker-evidence-{}", std::process::id()));
    let dir = root.join("projects").join("p1");
    let store = super::super::open_file_store(super::super::FileStoreOptions {
        dir,
        lock_timeout: Duration::ZERO,
        max_cache_bytes: 0,
    });
    let key = "audit.obligation/61";
    let event = JsonValue::Object(BTreeMap::from([
        ("actor".to_string(), JsonValue::String("human".to_string())),
        ("action".to_string(), JsonValue::String("test".to_string())),
        ("scope".to_string(), JsonValue::Null),
        ("correlationId".to_string(), JsonValue::Null),
        (
            "data".to_string(),
            JsonValue::Object(BTreeMap::from([(
                "outboxKey".to_string(),
                JsonValue::String(key.to_string()),
            )])),
        ),
    ]));
    let marker = JsonValue::Object(BTreeMap::from([
        ("key".to_string(), JsonValue::String(key.to_string())),
        (
            "after_seq".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(0)),
        ),
        ("event".to_string(), event),
    ]));
    let input = InsertRecord {
        id: "t1".to_string(),
        fields: BTreeMap::from([("pendingAudit".to_string(), marker)]),
    };
    match store.insert("tasks", &input) {
        Ok(commit) => assert_eq!(commit.value.version, 1),
        Err(error) => panic!("insert: {error:?}"),
    }
    let err = match store.delete("tasks", "t1", Some(1)) {
        Err(error) => error,
        other => panic!("pending delete: {other:?}"),
    };
    assert_eq!(err.code, ErrorCode::IoError);
    assert_eq!(err.message, "audit predecessor is pending");
    assert_eq!(err.details.len(), 3);
    assert!(
        matches!(err.details.get("reason"), Some(JsonValue::String(reason)) if reason == "audit_predecessor_pending")
    );
    assert!(matches!(
        err.details.get("committed"),
        Some(JsonValue::Bool(false))
    ));
    assert!(
        matches!(err.details.get("keys"), Some(JsonValue::Array(keys)) if keys.len() == 1 && matches!(&keys[0], JsonValue::String(value) if value == key))
    );
    assert_eq!(
        std::fs::remove_dir_all(root).map_err(|error| error.kind()),
        Ok(())
    );
}

/// Every kind of write: a seat cannot be put on a task without the commit the
/// work starts from.
#[test]
fn a_seat_is_not_put_on_a_task_without_its_start_commit() {
    use wefton_state_ports::store::AuditedChange;
    let temp = tempfile::tempdir().unwrap();
    let store = super::super::open_file_store(super::super::FileStoreOptions {
        dir: temp.path().join("projects").join("p1"),
        lock_timeout: Duration::ZERO,
        max_cache_bytes: 0,
    });
    let text = |value: &str| JsonValue::String(value.into());
    let commit = "a".repeat(40);
    let record = |id: &str, fields: &[(&str, &str)]| InsertRecord {
        id: id.into(),
        fields: fields
            .iter()
            .map(|(key, value)| ((*key).to_owned(), text(value)))
            .collect(),
    };
    for (id, role) in [("eng", "worker"), ("boss", "leader")] {
        store
            .insert("agents", &record(id, &[("role", role), ("base", &commit)]))
            .unwrap();
    }
    for id in ["open", "batch"] {
        store.insert("tasks", &record(id, &[])).unwrap();
    }
    let refused = |result: Result<(), WeftonError>, way: &str| {
        let error = result.expect_err(way);
        assert!(
            error.message.contains("task_base_missing"),
            "{way}: {error:?}"
        );
    };
    let bare = record("new", &[("assignee", "eng")]);
    refused(store.insert("tasks", &bare).map(|_| ()), "insert");
    refused(
        store
            .update("tasks", "open", None, &mut |row| {
                row.fields.insert("assignee".into(), text("eng"));
                Ok(Some(row.clone()))
            })
            .map(|_| ()),
        "update",
    );
    let insert = AuditedChange::Insert {
        collection: "tasks".into(),
        record: record("other", &[("assignee", "eng")]),
    };
    refused(store.commit_batch(&[insert]).map(|_| ()), "batch insert");
    let mut row = store.get("tasks", "batch").unwrap().unwrap();
    row.fields.insert("assignee".into(), text("eng"));
    let replace = AuditedChange::Replace {
        collection: "tasks".into(),
        record: row,
    };
    refused(store.commit_batch(&[replace]).map(|_| ()), "batch replace");
    // With the commit, for another role, and for a row that had the seat.
    let based = record("based", &[("assignee", "eng"), ("assignedBase", &commit)]);
    store.insert("tasks", &based).unwrap();
    let held = record("held", &[("assignee", "eng"), ("state", "PENDING")]);
    store.insert("tasks", &held).unwrap();
    refused(
        store
            .update("tasks", "held", None, &mut |row| {
                row.fields.insert("state".into(), text("ASSIGNED"));
                Ok(Some(row.clone()))
            })
            .map(|_| ()),
        "first turn without a base",
    );
    store
        .update("tasks", "held", None, &mut |row| {
            row.fields.insert("state".into(), text("CANCELLED"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    store
        .insert("tasks", &record("led", &[("assignee", "boss")]))
        .unwrap();
    store
        .update("tasks", "based", None, &mut |row| {
            row.fields.remove("assignedBase");
            Ok(Some(row.clone()))
        })
        .unwrap();
}

#[test]
fn a_batch_commit_behind_an_expired_gate_writes_nothing() {
    use wefton_foundation::request_gate::Gate;
    use wefton_state_ports::store::AuditedChange;
    let dir = tempfile::tempdir().unwrap();
    let store = crate::st_store::open_file_store(crate::st_store::FileStoreOptions {
        dir: dir.path().join("projects").join("p1"),
        lock_timeout: std::time::Duration::ZERO,
        max_cache_bytes: 0,
    });
    let changes = [AuditedChange::Insert {
        collection: "tasks".into(),
        record: InsertRecord {
            id: "a".into(),
            fields: Default::default(),
        },
    }];
    let gate = Gate::until(std::time::Instant::now());
    assert!(gate.run(|| store.commit_batch(&changes)).is_err());
    assert!(store.get("tasks", "a").unwrap().is_none());
    assert!(!gate.close(), "nothing was let through");
    store.commit_batch(&changes).unwrap();
    assert!(store.get("tasks", "a").unwrap().is_some());
}

fn project_store(dir: &std::path::Path) -> crate::st_store::FileStore {
    crate::st_store::open_file_store(crate::st_store::FileStoreOptions {
        dir: dir.join("projects").join("p1"),
        lock_timeout: Duration::from_secs(30),
        max_cache_bytes: 0,
    })
}

#[test]
fn holdings_open_tasks_use_state_index_and_limit() {
    let temp = tempfile::tempdir().unwrap();
    let store = project_store(temp.path());
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: "seed".into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap();
    let db = rusqlite::Connection::open(temp.path().join("projects/p1/wefton.db")).unwrap();
    db.execute_batch("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<600)
        INSERT INTO records(collection,id,version,body) SELECT 'tasks',printf('done%03d',i),1,'{\"assignee\":\"a\",\"state\":\"DONE\"}' FROM n;
        WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<600)
        INSERT INTO records(collection,id,version,body) SELECT 'tasks',printf('open%03d',i),1,'{\"assignee\":\"a\",\"state\":\"ASSIGNED\"}' FROM n;").unwrap();
    let (rows, truncated) = store.open_tasks_for_agent("a", 512).unwrap();
    assert_eq!(rows.len(), 512);
    assert!(truncated);
    assert!(rows.iter().all(|row| row.id.starts_with("open")));
    let plan: String = db.query_row("EXPLAIN QUERY PLAN SELECT id,version,body FROM records WHERE collection='tasks' AND (CASE WHEN json_valid(body) THEN json_extract(body,'$.assignee') END)=?1 AND (CASE WHEN json_valid(body) THEN json_extract(body,'$.state') END) IN ('PENDING','READY','ASSIGNED','IN_PROGRESS','REPORTED','VERIFIED') ORDER BY (CASE WHEN json_valid(body) THEN json_extract(body,'$.state') END),id LIMIT ?2", rusqlite::params!["a", 513], |row| row.get(3)).unwrap();
    assert!(
        plan.contains("USING INDEX records_open_task_assignee"),
        "{plan}"
    );
}

#[test]
fn holdings_staged_tasks_do_not_scan_closed_records() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("projects/p1/locks")).unwrap();
    let store = project_store(temp.path());
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: "seed".into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap();
    let db = rusqlite::Connection::open(temp.path().join("projects/p1/wefton.db")).unwrap();
    db.execute(
        "INSERT INTO records(collection,id,version,body) VALUES('tasks','unreadable',1,'not-json')",
        [],
    )
    .unwrap();
    store
        .run_project_command("p1", false, None, &mut || {
            store.insert(
                "tasks",
                &InsertRecord {
                    id: "open".into(),
                    fields: [
                        ("assignee".into(), JsonValue::String("a".into())),
                        ("state".into(), JsonValue::String("ASSIGNED".into())),
                    ]
                    .into(),
                },
            )?;
            let (rows, truncated) = store.open_tasks_for_agent("a", 512)?;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].id, "open");
            assert!(!truncated);
            Ok(())
        })
        .unwrap();
}

#[test]
fn holdings_staged_deletions_keep_the_cut_signal() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("projects/p1/locks")).unwrap();
    let store = project_store(temp.path());
    for id in ["a", "b", "c", "d"] {
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: id.into(),
                    fields: [
                        ("assignee".into(), JsonValue::String("seat".into())),
                        ("state".into(), JsonValue::String("ASSIGNED".into())),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
    store
        .run_project_command("p1", false, None, &mut || {
            for id in ["a", "b", "c"] {
                store.update("tasks", id, None, &mut |row| {
                    row.fields
                        .insert("state".into(), JsonValue::String("DONE".into()));
                    Ok(Some(row.clone()))
                })?;
            }
            let (rows, truncated) = store.open_tasks_for_agent("seat", 2)?;
            assert!(rows.is_empty());
            assert!(truncated, "the remaining open task was outside the page");
            Ok(())
        })
        .unwrap();
}

#[test]
fn leader_inbox_bad_reminders_are_kept_and_delivered_once_on_file_store() {
    use wefton_state_ports::leader_inbox::{Notice, enqueue, peek, plan_seen};
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("projects/p1/locks")).unwrap();
    let store = project_store(temp.path());
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: "seed".into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap();
    let db = rusqlite::Connection::open(temp.path().join("projects/p1/wefton.db")).unwrap();
    db.execute(
        "INSERT INTO records(collection,id,version,body) VALUES('tasks','broken',1,'not-json')",
        [],
    )
    .unwrap();
    for id in ["due:tasks:broken:1:warned", "due:tasks", "ordinary"] {
        let change = enqueue(
            &store,
            "p1",
            Notice {
                id: id.into(),
                kind: if id.starts_with("due:") {
                    "deadline_soon"
                } else {
                    "info"
                }
                .into(),
                agent: "worker".into(),
                text: "details".into(),
                at_ms: 1,
            },
        )
        .unwrap();
        store.commit_batch(&[change]).unwrap();
    }
    let (delivered, overflow) = peek(&store, "p1");
    let mut writes = Vec::new();
    plan_seen(
        &store,
        "p1",
        &delivered.iter().collect::<Vec<_>>(),
        overflow,
        &[],
        &mut writes,
    )
    .unwrap();
    assert_eq!(peek(&store, "p1").0, delivered, "planning never consumes");
    store.commit_batch(&writes).unwrap();
    assert_eq!(delivered.len(), 3);
    assert!(delivered.iter().any(|notice| notice.id == "ordinary"));
    assert!(
        delivered
            .iter()
            .any(|notice| notice.id == "due:tasks" && notice.text.contains("Malformed"))
    );
    assert!(
        delivered
            .iter()
            .any(|notice| notice.id.contains("broken") && notice.text.contains("Unreadable"))
    );
    assert!(peek(&store, "p1").0.is_empty());
    assert_eq!(store.list("leader-inbox-bad", &|_| true).unwrap().len(), 2);
}

fn message_fields(key: &str, seq: u64) -> BTreeMap<String, JsonValue> {
    BTreeMap::from([
        (
            "project_id".to_string(),
            JsonValue::String("p1".to_string()),
        ),
        (
            "idempotency_key".to_string(),
            JsonValue::String(key.to_string()),
        ),
        (
            "seq".to_string(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(seq)),
        ),
    ])
}

#[test]
fn find_by_fields_matches_list_and_uses_the_key_index() {
    let temp = tempfile::tempdir().unwrap();
    let store = project_store(temp.path());
    for i in 0..5 {
        store
            .insert(
                "messages",
                &InsertRecord {
                    id: format!("m{i}"),
                    fields: message_fields(&format!("k{}", i % 2), i),
                },
            )
            .unwrap();
    }
    let keyed = store
        .find_by_fields(
            "messages",
            &[("project_id", "p1"), ("idempotency_key", "k1")],
        )
        .unwrap();
    let listed = store
        .list("messages", &|row| {
            matches!(row.fields.get("idempotency_key"), Some(JsonValue::String(k)) if k == "k1")
        })
        .unwrap();
    assert_eq!(
        keyed.iter().map(|r| &r.id).collect::<Vec<_>>(),
        listed.iter().map(|r| &r.id).collect::<Vec<_>>(),
        "the keyed read returns exactly the filtered rows"
    );
    assert_eq!(keyed.len(), 2);
    // Anything outside the safe key charset falls back to a filtered scan
    // and still answers correctly.
    let fallback = store
        .find_by_fields("messages", &[("project_id", "p1"), ("a'b", "x")])
        .unwrap();
    assert!(fallback.is_empty());
    // An unreadable body lands all the same and never matches a keyed
    // read; direct reads still report it.
    let dir = temp.path().join("projects").join("p1");
    let db = rusqlite::Connection::open(dir.join("wefton.db")).unwrap();
    db.execute(
        "INSERT INTO records(collection,id,version,body) VALUES('messages','broken',1,'not-json')",
        [],
    )
    .unwrap();
    let keyed = store
        .find_by_fields(
            "messages",
            &[("project_id", "p1"), ("idempotency_key", "k1")],
        )
        .unwrap();
    assert_eq!(keyed.len(), 2);
    assert!(store.get("messages", "broken").is_err());
    let plan: String = db
        .query_row(
            "EXPLAIN QUERY PLAN SELECT id,version,body FROM records WHERE collection='messages' AND (CASE WHEN json_valid(body) THEN json_extract(body,'$.project_id') END)=? AND (CASE WHEN json_valid(body) THEN json_extract(body,'$.idempotency_key') END)=?",
            ["p1", "k1"],
            |row| {
                let (_, _, _, detail): (i64, i64, i64, String) =
                    (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?);
                Ok(detail)
            },
        )
        .unwrap();
    assert!(
        plan.contains("USING INDEX records_message_key"),
        "the keyed lookup seeks the expression index, got: {plan}"
    );
}

#[test]
fn review_constraints_exist_from_open_and_refuse_plain_dupes() {
    let temp = tempfile::tempdir().unwrap();
    let store = project_store(temp.path());
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: "t".into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    let dir = temp.path().join("projects").join("p1");
    let db = rusqlite::Connection::open(dir.join("wefton.db")).unwrap();
    for name in ["review_delivery", "review_request_run"] {
        let exists: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name=?1)",
                [name],
                |row| row.get(0),
            )
            .unwrap();
        assert!(exists, "the schema step creates {name} at open");
    }
    for name in ["unique_review_wake", "unique_review_rebind"] {
        let exists: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='trigger' AND name=?1)",
                [name],
                |row| row.get(0),
            )
            .unwrap();
        assert!(exists, "the schema step creates {name} at open");
    }
    let delivery = |id: &str| InsertRecord {
        id: id.into(),
        fields: BTreeMap::from([
            ("task".to_string(), JsonValue::String("t".into())),
            (
                "revision".to_string(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
            ),
            ("part".to_string(), JsonValue::String("_single".into())),
            ("reviewer".to_string(), JsonValue::String("r".into())),
            ("request".to_string(), JsonValue::String("q".into())),
        ]),
    };
    store.insert("review-outbox", &delivery("d1")).unwrap();
    let dupe = store.insert("review-outbox", &delivery("d2"));
    assert!(
        dupe.is_err(),
        "the second delivery of one review is refused on a plain insert"
    );
}

#[test]
fn old_store_with_review_dupes_opens_and_names_its_rows() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("projects").join("p1");
    std::fs::create_dir_all(&dir).unwrap();
    // An old (v3) store, built the way the schema step used to: no review
    // indexes, so the duplicates below could be written.
    let db = rusqlite::Connection::open(dir.join("wefton.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE records (
             collection TEXT NOT NULL, id TEXT NOT NULL, version INTEGER NOT NULL,
             body TEXT NOT NULL, protected_pending INTEGER NOT NULL DEFAULT 0,
             PRIMARY KEY (collection, id));
         CREATE INDEX records_pending ON records(collection, protected_pending)
             WHERE protected_pending = 1;
         CREATE INDEX records_collection ON records(collection);
         CREATE TABLE pending_sources (
             collection TEXT NOT NULL, record_id TEXT NOT NULL, batch_key TEXT NOT NULL,
             obligation_key TEXT NOT NULL,
             PRIMARY KEY(collection, record_id, batch_key, obligation_key));
         CREATE INDEX pending_sources_batch ON pending_sources(batch_key, obligation_key);
         PRAGMA user_version = 3;",
    )
    .unwrap();
    for id in ["d1", "d2"] {
        db.execute(
            "INSERT INTO records(collection,id,version,body) VALUES('review-outbox',?1,1,'{\"task\":\"t\",\"revision\":1,\"part\":\"_single\",\"reviewer\":\"r\",\"request\":\"q\"}')",
            [id],
        )
        .unwrap();
    }
    for id in ["run-a", "run-b"] {
        db.execute(
            "INSERT INTO records(collection,id,version,body) VALUES('runs',?1,1,'{\"requestId\":\"review:m1\",\"requestMessageId\":\"m1\"}')",
            [id],
        )
        .unwrap();
    }
    drop(db);
    // Opening migrates and records the violations instead of failing.
    let store = project_store(temp.path());
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: "t".into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    let violations = crate::st_store::review_constraint_violations(&dir).unwrap();
    let named: Vec<(&str, &str, &str)> = violations
        .iter()
        .map(|v| (v.collection.as_str(), v.id.as_str(), v.violated.as_str()))
        .collect();
    assert_eq!(
        named,
        [
            ("review-outbox", "d1", "review_delivery"),
            ("review-outbox", "d2", "review_delivery"),
            ("runs", "run-a", "review_request_run"),
            ("runs", "run-b", "review_request_run"),
        ],
        "the old store opens and names every violating row"
    );
    // The unenforceable unique indexes are skipped; the triggers still
    // gate new writes.
    let db = rusqlite::Connection::open(dir.join("wefton.db")).unwrap();
    for name in ["review_delivery", "review_request_run"] {
        let exists: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name=?1)",
                [name],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!exists, "{name} cannot exist while its duplicates do");
    }
    for name in ["unique_review_wake", "unique_review_rebind"] {
        let exists: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='trigger' AND name=?1)",
                [name],
                |row| row.get(0),
            )
            .unwrap();
        assert!(exists, "{name} still gates new writes");
    }
    let version: i64 = db
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, sqlite_engine::SCHEMA_VERSION);
}

fn v3_store(dir: &std::path::Path) -> rusqlite::Connection {
    std::fs::create_dir_all(dir).unwrap();
    let db = rusqlite::Connection::open(dir.join("wefton.db")).unwrap();
    db.execute_batch(
        "PRAGMA auto_vacuum=INCREMENTAL; PRAGMA journal_mode=WAL;
         CREATE TABLE records (
             collection TEXT NOT NULL, id TEXT NOT NULL, version INTEGER NOT NULL,
             body TEXT NOT NULL, protected_pending INTEGER NOT NULL DEFAULT 0,
             PRIMARY KEY (collection, id));
         CREATE INDEX records_collection ON records(collection);
         PRAGMA user_version = 3;",
    )
    .unwrap();
    db
}

#[test]
fn old_store_with_an_unreadable_review_row_still_opens() {
    for collection in ["runs", "review-outbox"] {
        let temp = tempfile::tempdir().unwrap();
        let db = v3_store(&temp.path().join("projects").join("p1"));
        db.execute(
            "INSERT INTO records(collection,id,version,body) VALUES(?1,'broken',1,'not-json')",
            [collection],
        )
        .unwrap();
        drop(db);
        let opened = project_store(temp.path()).insert(
            "tasks",
            &InsertRecord {
                id: "t".into(),
                fields: Default::default(),
            },
        );
        assert!(opened.is_ok(), "{collection}: {opened:?}");
    }
}

#[test]
fn old_store_counter_below_its_largest_message_is_raised_once() {
    let temp = tempfile::tempdir().unwrap();
    let db = v3_store(&temp.path().join("projects").join("p1"));
    db.execute_batch(
        "INSERT INTO records(collection,id,version,body) VALUES
             ('messages','m',1,'{\"project_id\":\"p1\",\"seq\":9}'),
             ('messages-archive','a',1,'{\"project_id\":\"p1\",\"seq\":12}'),
             ('messages','bad',1,'not-json'),
             ('message-sequences','p1',1,'{\"seq\":4}');",
    )
    .unwrap();
    drop(db);
    let row = project_store(temp.path());
    row.insert(
        "tasks",
        &InsertRecord {
            id: "t".into(),
            fields: Default::default(),
        },
    )
    .unwrap();
    let row = row.get("message-sequences", "p1").unwrap().unwrap();
    assert_eq!(
        row.fields.get("seq"),
        Some(&JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Unsigned(12)
        ))
    );
}

/// The frozen index fields are read by the schema and carried by records: every name
/// in `INDEXED_BODY_FIELDS` appears in an index or trigger below, written records
/// carry them all, and the unique delivery rule fires. A rename on either side fails
/// here instead of silently holding NULLs.
#[test]
fn indexed_body_fields_are_written_and_enforced() {
    let temp = tempfile::tempdir().unwrap();
    let store = project_store(temp.path());
    let text = |value: &str| JsonValue::String(value.to_string());
    store
        .insert(
            "messages",
            &InsertRecord {
                id: "m1".into(),
                fields: BTreeMap::from([
                    ("project_id".to_string(), text("p1")),
                    ("idempotency_key".to_string(), text("k1")),
                ]),
            },
        )
        .unwrap();
    // The message key index is plain (idempotency is enforced in code), so no
    // duplicate refusal here: the null checks below prove the fields are written.
    store
        .insert(
            "review-outbox",
            &InsertRecord {
                id: "r1".into(),
                fields: BTreeMap::from([
                    ("task".to_string(), text("t")),
                    ("revision".to_string(), text("1")),
                    ("part".to_string(), text("p")),
                    ("reviewer".to_string(), text("r")),
                    ("request".to_string(), text("q")),
                ]),
            },
        )
        .unwrap();
    let duplicate = store.insert(
        "review-outbox",
        &InsertRecord {
            id: "r2".into(),
            fields: BTreeMap::from([
                ("task".to_string(), text("t")),
                ("revision".to_string(), text("1")),
                ("part".to_string(), text("p")),
                ("reviewer".to_string(), text("r")),
                ("request".to_string(), text("q")),
            ]),
        },
    );
    assert!(duplicate.is_err(), "review delivery index not enforced");
    store
        .insert(
            "runs",
            &InsertRecord {
                id: "run1".into(),
                fields: BTreeMap::from([
                    ("requestId".to_string(), text("q")),
                    ("requestMessageId".to_string(), text("m")),
                ]),
            },
        )
        .unwrap();
    let dir = temp.path().join("projects").join("p1");
    let db = rusqlite::Connection::open(dir.join("wefton.db")).unwrap();
    let schema: String = db
        .query_row(
            "SELECT group_concat(sql, '\n') FROM sqlite_master WHERE sql IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    for field in crate::st_store::sqlite_engine::INDEXED_BODY_FIELDS {
        assert!(
            schema.contains(&format!("$.{field}")),
            "index field {field} vanished from the schema",
        );
    }
    for (collection, field) in [
        ("messages", "project_id"),
        ("messages", "idempotency_key"),
        ("review-outbox", "task"),
        ("review-outbox", "revision"),
        ("review-outbox", "part"),
        ("review-outbox", "reviewer"),
        ("review-outbox", "request"),
        ("runs", "requestId"),
        ("runs", "requestMessageId"),
    ] {
        let nulls: i64 = db
            .query_row(
                &format!(
                    "SELECT count(*) FROM records WHERE collection = '{collection}' AND json_extract(body, '$.{field}') IS NULL"
                ),
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!((collection, field, nulls), (collection, field, 0));
    }
}
